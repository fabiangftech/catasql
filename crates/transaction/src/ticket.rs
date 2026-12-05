//! [`CommitTicket`]: the pending outcome of a commit handed to the sequencer.
//!
//! A one-shot slot that can be awaited (async servers: the task waits for the
//! group's fsync without holding a thread) or waited on (embedded callers).
//! std only, so the transaction layer stays runtime-agnostic.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll, Waker};

use catasql_core::{Error, Result, SqlState, Timestamp};

enum State {
    Pending(Option<Waker>),
    Done(Result<Timestamp>),
    Taken,
}

struct Slot {
    state: Mutex<State>,
    ready: Condvar,
}

impl Slot {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The sequencer's side: fills the slot once. Dropping it unfilled (the
/// sequencer stopped) resolves the ticket with an I/O error.
pub(crate) struct Reply(Option<Arc<Slot>>);

impl Reply {
    pub(crate) fn send(mut self, outcome: Result<Timestamp>) {
        if let Some(slot) = self.0.take() {
            fill(&slot, outcome);
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(slot) = self.0.take() {
            fill(
                &slot,
                Err(Error::new(
                    SqlState::IO_ERROR,
                    "commit sequencer stopped before replying",
                )),
            );
        }
    }
}

fn fill(slot: &Slot, outcome: Result<Timestamp>) {
    let waker = {
        let mut state = slot.lock();
        match std::mem::replace(&mut *state, State::Done(outcome)) {
            State::Pending(waker) => waker,
            other => {
                *state = other; // already resolved: keep the first outcome
                None
            }
        }
    };
    slot.ready.notify_all();
    if let Some(w) = waker {
        w.wake();
    }
}

/// The outcome of [`Transaction::commit_ticket`](crate::Transaction::commit_ticket):
/// the commit timestamp, `40001` on a conflict, or `58030` if storage failed.
///
/// Await it, or call [`wait`](Self::wait) to block the current thread.
#[must_use = "a commit is only known to be durable once its ticket resolves"]
pub struct CommitTicket(Inner);

enum Inner {
    Ready(Option<Result<Timestamp>>),
    Pending(Arc<Slot>),
}

impl std::fmt::Debug for CommitTicket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommitTicket").finish_non_exhaustive()
    }
}

impl CommitTicket {
    pub(crate) fn ready(outcome: Result<Timestamp>) -> Self {
        Self(Inner::Ready(Some(outcome)))
    }

    pub(crate) fn channel() -> (Reply, Self) {
        let slot = Arc::new(Slot {
            state: Mutex::new(State::Pending(None)),
            ready: Condvar::new(),
        });
        (Reply(Some(Arc::clone(&slot))), Self(Inner::Pending(slot)))
    }

    /// Blocks until the sequencer replies.
    pub fn wait(self) -> Result<Timestamp> {
        match self.0 {
            Inner::Ready(outcome) => outcome.expect("ticket resolved once"),
            Inner::Pending(slot) => {
                let mut state = slot.lock();
                loop {
                    match std::mem::replace(&mut *state, State::Taken) {
                        State::Done(outcome) => return outcome,
                        pending @ State::Pending(_) => {
                            *state = pending;
                            state = slot.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                        State::Taken => panic!("ticket resolved once"),
                    }
                }
            }
        }
    }
}

impl Future for CommitTicket {
    type Output = Result<Timestamp>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match &mut self.get_mut().0 {
            Inner::Ready(outcome) => {
                Poll::Ready(outcome.take().expect("ticket polled after completion"))
            }
            Inner::Pending(slot) => {
                let mut state = slot.lock();
                match std::mem::replace(&mut *state, State::Taken) {
                    State::Done(outcome) => Poll::Ready(outcome),
                    State::Pending(_) => {
                        *state = State::Pending(Some(cx.waker().clone()));
                        Poll::Pending
                    }
                    State::Taken => panic!("ticket polled after completion"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Wake;

    struct Flag(std::sync::atomic::AtomicBool);
    impl Wake for Flag {
        fn wake(self: Arc<Self>) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn wait_across_threads() {
        let (reply, ticket) = CommitTicket::channel();
        let t = std::thread::spawn(move || reply.send(Ok(Timestamp::from_raw(7))));
        assert_eq!(ticket.wait().unwrap(), Timestamp::from_raw(7));
        t.join().unwrap();
    }

    #[test]
    fn poll_registers_waker_and_dropped_reply_errors() {
        let (reply, mut ticket) = CommitTicket::channel();
        let flag = Arc::new(Flag(Default::default()));
        let waker = Waker::from(Arc::clone(&flag));
        let mut cx = Context::from_waker(&waker);
        assert!(Pin::new(&mut ticket).poll(&mut cx).is_pending());
        drop(reply);
        assert!(flag.0.load(std::sync::atomic::Ordering::SeqCst), "woken");
        match Pin::new(&mut ticket).poll(&mut cx) {
            Poll::Ready(Err(e)) => assert_eq!(e.state, SqlState::IO_ERROR),
            _ => panic!("expected the sequencer-stopped error"),
        }
    }

    #[test]
    fn ready_ticket() {
        assert_eq!(
            CommitTicket::ready(Ok(Timestamp::ZERO)).wait().unwrap(),
            Timestamp::ZERO
        );
    }
}
