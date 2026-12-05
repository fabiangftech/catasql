//! The per-connection message loop.
//!
//! pgwire's `process_socket` flushes the socket after many single messages
//! (`BindComplete`, `CommandComplete`, `ReadyForQuery`, …): three `send()`
//! calls for each Bind/Execute/Sync. Like PostgreSQL (which flushes only
//! before it blocks on reading the next command), this loop keeps responses
//! in memory and flushes once, when the client has no more input pending.
//!
//! It is pgwire 0.42's loop (`process_socket_messages!`) with the socket
//! wrapped in [`Corked`]. Keep it in step when upgrading pgwire.

use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use std::time::Duration;

use futures::{FutureExt, SinkExt, StreamExt};
use pgwire::api::{ClientInfo, ErrorHandler, PgWireConnectionState, PgWireServerHandlers};
use pgwire::messages::PgWireFrontendMessage;
use pgwire::tokio::server::{negotiate_tls, process_error, process_message};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_util::codec::{Framed, FramedParts};

use crate::handler::{Handlers, Statement};
use catasql_storage::KvEngine;

/// As in pgwire: a client must finish startup and authentication in time.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
/// Buffered output above this size is written even while corked.
const CORK_LIMIT: usize = 64 * 1024;

/// A writer that holds flushes back while corked.
///
/// Writes always land in `buf`. `poll_flush` writes it out only when
/// uncorked or past [`CORK_LIMIT`]; shutdown always writes it out first.
struct Corked<T> {
    io: T,
    buf: Vec<u8>,
    corked: bool,
}

impl<T: AsyncWrite + Unpin> Corked<T> {
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut written = 0;
        let result = loop {
            if written == self.buf.len() {
                break Poll::Ready(Ok(()));
            }
            match Pin::new(&mut self.io).poll_write(cx, &self.buf[written..]) {
                Poll::Ready(Ok(0)) => break Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                Poll::Ready(Ok(n)) => written += n,
                Poll::Ready(Err(e)) => break Poll::Ready(Err(e)),
                Poll::Pending => break Poll::Pending,
            }
        };
        self.buf.drain(..written);
        ready!(result)?;
        Pin::new(&mut self.io).poll_flush(cx)
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Corked<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Corked<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.get_mut().buf.extend_from_slice(data);
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.corked && this.buf.len() < CORK_LIMIT {
            return Poll::Ready(Ok(()));
        }
        this.poll_drain(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut this.io).poll_shutdown(cx)
    }
}

type Socket<T> = Framed<Corked<T>, pgwire::tokio::server::PgWireMessageServerCodec<Statement>>;

/// Writes out everything buffered (responses and pending frames).
async fn flush<T: AsyncRead + AsyncWrite + Unpin>(socket: &mut Socket<T>) -> io::Result<()> {
    socket.get_mut().corked = false;
    let result = socket.flush().await;
    socket.get_mut().corked = true;
    result.map_err(|e| io::Error::other(e.to_string()))
}

/// Serves one TCP connection until the client leaves.
pub(crate) async fn process<E: KvEngine>(
    tcp: TcpStream,
    handlers: Arc<Handlers<E>>,
) -> io::Result<()> {
    let startup_timeout = tokio::time::sleep(STARTUP_TIMEOUT);
    tokio::pin!(startup_timeout);
    let negotiated = tokio::select! {
        () = &mut startup_timeout => return Ok(()),
        socket = negotiate_tls::<Statement>(tcp, None) => socket?,
    };
    let Some(plain) = negotiated else {
        return Ok(()); // direct TLS, which this server does not offer yet
    };
    let old = plain.into_parts();
    let mut parts = FramedParts::new(
        Corked {
            io: old.io,
            buf: Vec::new(),
            corked: true,
        },
        old.codec,
    );
    parts.read_buf = old.read_buf;
    parts.write_buf = old.write_buf;
    let mut socket: Socket<_> = Framed::from_parts(parts);

    // The concrete handlers: process_message needs the statement type.
    let startup_handler = Arc::clone(&handlers.startup);
    let simple_query_handler = Arc::clone(&handlers.query);
    let extended_query_handler = Arc::clone(&handlers.query);
    let copy_handler = handlers.copy_handler();
    let cancel_handler = handlers.cancel_handler();
    let error_handler = handlers.error_handler();

    loop {
        // A pipelined message is answered without a flush in between.
        let msg = match socket.next().now_or_never() {
            Some(msg) => msg,
            None => {
                flush(&mut socket).await?;
                if matches!(
                    socket.state(),
                    PgWireConnectionState::AwaitingStartup
                        | PgWireConnectionState::AuthenticationInProgress
                ) {
                    tokio::select! {
                        () = &mut startup_timeout => None,
                        msg = socket.next() => msg,
                    }
                } else {
                    socket.next().await
                }
            }
        };
        let Some(Ok(msg)) = msg else { break };
        if matches!(msg, PgWireFrontendMessage::Terminate(_)) {
            break;
        }
        let is_extended_query = match socket.state() {
            PgWireConnectionState::CopyInProgress(is_extended_query) => is_extended_query,
            _ => msg.is_extended_query(),
        };
        let is_cancel_request = matches!(msg, PgWireFrontendMessage::CancelRequest(_));
        if let Err(mut e) = process_message(
            msg,
            &mut socket,
            startup_handler.clone(),
            simple_query_handler.clone(),
            extended_query_handler.clone(),
            copy_handler.clone(),
            cancel_handler.clone(),
        )
        .await
        {
            error_handler.on_error(&socket, &mut e);
            let is_fatal = e.is_fatal();
            process_error(&mut socket, e, is_extended_query).await?;
            if is_fatal {
                break;
            }
        }
        if is_cancel_request {
            break;
        }
    }
    let _ = flush(&mut socket).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn corked_writes_wait_for_uncork_or_shutdown() {
        let (client, server) = tokio::io::duplex(1 << 20);
        let mut corked = Corked {
            io: server,
            buf: Vec::new(),
            corked: true,
        };
        let mut client = client;
        corked.write_all(b"one").await.unwrap();
        corked.flush().await.unwrap();
        let mut got = [0u8; 8];
        assert!(client.read(&mut got).now_or_never().is_none(), "held back");

        corked.corked = false;
        corked.flush().await.unwrap();
        let n = client.read(&mut got).await.unwrap();
        assert_eq!(&got[..n], b"one");

        corked.corked = true;
        corked.write_all(b"two").await.unwrap();
        corked.shutdown().await.unwrap();
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, b"two");
    }

    #[tokio::test]
    async fn large_output_is_written_while_corked() {
        let (mut client, server) = tokio::io::duplex(1 << 20);
        let mut corked = Corked {
            io: server,
            buf: Vec::new(),
            corked: true,
        };
        corked.write_all(&vec![7u8; CORK_LIMIT]).await.unwrap();
        corked.flush().await.unwrap();
        let mut got = vec![0u8; CORK_LIMIT];
        client.read_exact(&mut got).await.unwrap();
    }
}
