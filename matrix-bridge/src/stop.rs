//! The bridge's end when it is told to stop, by SIGTERM or SIGINT.
//!
//! It handles both, as the kernel drops a signal that the first process of a
//! container doesn't: a bridge in one would only end when it is killed. What it is in the middle of is finished
//! first: a post, so that whoever asked knows whether it went, and a
//! delivery with the saving of its place, so that the next bridge doesn't
//! give it again.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{RwLock, RwLockReadGuard};

use crate::bridge::Bridge;
use crate::error::log_err;

/// The longest a stop waits for the calls that are being answered.
const CALLS: Duration = Duration::from_secs(5);
/// The longest it waits for a delivery to be done, and its place saved.
const DELIVERY: Duration = Duration::from_secs(10);

/// Held to read by each call while it is answered, and to write by a stop.
static ANSWERING: RwLock<()> = RwLock::const_new(());

/// The bridge has been told to stop.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// A call is being answered for as long as this is held. Once the bridge
/// stops none is begun, also when those before it are done or given up while a
/// delivery isn't: this never returns, and the bridge ends.
pub async fn answering() -> RwLockReadGuard<'static, ()> {
    let answering = ANSWERING.read().await;
    if STOPPING.load(Ordering::SeqCst) {
        drop(answering);
        std::future::pending::<()>().await;
        unreachable!("what is pending for ever has ended");
    }
    answering
}

/// The signals that stop the bridge.
pub struct Stops {
    term: Signal,
    int: Signal,
}

impl Stops {
    /// From here on they are handled: one that comes before it is waited for
    /// (`told`) is kept until then.
    pub fn handled() -> std::io::Result<Stops> {
        Ok(Stops {
            term: signal(SignalKind::terminate())?,
            int: signal(SignalKind::interrupt())?,
        })
    }

    async fn told(&mut self) -> &'static str {
        tokio::select! {
            _ = self.term.recv() => "SIGTERM",
            _ = self.int.recv() => "SIGINT",
        }
    }

    /// Ends the bridge when it is told to stop.
    pub async fn stop(mut self, bridge: Arc<Bridge>) {
        let name = self.told().await;
        STOPPING.store(true, Ordering::SeqCst);
        log_err(format!("{name}: stopping"));
        let calls = async {
            if tokio::time::timeout(CALLS, ANSWERING.write())
                .await
                .is_err()
            {
                log_err("stopping with a call not answered");
            }
        };
        // Held until the end, so that no other delivery is begun. One that
        // nobody is there to take isn't waited for: its place isn't saved, and
        // the next bridge gives it.
        let delivery = async {
            tokio::select! {
                biased;
                held = bridge.busy.lock() => Some(held),
                () = crate::http::unheard() => None,
                () = tokio::time::sleep(DELIVERY) => {
                    log_err("stopping in a delivery: the next bridge gives it again");
                    None
                }
            }
        };
        let _held = tokio::join!(calls, delivery);
        std::process::exit(0);
    }
}
