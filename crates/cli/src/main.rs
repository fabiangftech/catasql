//! `catasql`: command-line client. For now it only has `ping`, used by the
//! Docker health check; the interactive shell arrives with `catasql-client`.
//!
//! `catasql ping [--host H] [--port P]` sends a PostgreSQL `SSLRequest` and
//! exits 0 if the server answers like a PostgreSQL server.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

const SSL_REQUEST_CODE: u32 = 80_877_103;

fn usage() -> ! {
    eprintln!("usage: catasql ping [--host HOST] [--port PORT]\n       catasql --version");
    std::process::exit(2);
}

fn ping(host: &str, port: u16) -> Result<(), String> {
    let timeout = Duration::from_secs(3);
    let addr = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("cannot resolve {host}: {e}"))?
        .next()
        .ok_or_else(|| format!("cannot resolve {host}"))?;
    let mut stream =
        TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("{addr}: {e}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    let mut request = Vec::with_capacity(8);
    request.extend_from_slice(&8u32.to_be_bytes());
    request.extend_from_slice(&SSL_REQUEST_CODE.to_be_bytes());
    stream.write_all(&request).map_err(|e| e.to_string())?;
    let mut answer = [0u8; 1];
    stream
        .read_exact(&mut answer)
        .map_err(|e| format!("no answer: {e}"))?;
    match answer[0] {
        b'S' | b'N' => Ok(()),
        other => Err(format!("unexpected answer byte {other:#04x}")),
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--version" | "-V") => println!("catasql {}", catasql_core::VERSION),
        Some("ping") => {
            let mut host = std::env::var("CATASQL_HOST").unwrap_or_else(|_| "127.0.0.1".into());
            let mut port: u16 = 5432;
            while let Some(flag) = args.next() {
                let value = args.next().unwrap_or_else(|| usage());
                match flag.as_str() {
                    "--host" | "-h" => host = value,
                    "--port" | "-p" => port = value.parse().unwrap_or_else(|_| usage()),
                    _ => usage(),
                }
            }
            match ping(&host, port) {
                Ok(()) => println!("ok"),
                Err(e) => {
                    eprintln!("catasql ping: {e}");
                    std::process::exit(1);
                }
            }
        }
        _ => usage(),
    }
}
