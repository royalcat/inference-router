//! Poll-driven idle deadline shared by the streaming provider clients.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use tokio::time::{Instant, Sleep};

/// Restarts a deadline whenever an upstream chunk arrives.
///
/// The timer is created lazily on the first poll, inside the runtime, and is
/// only meaningful while the response body is being polled. A provider that
/// stops sending bytes trips it; the surrounding stream turns the expiry into
/// an upstream timeout.
pub(crate) struct IdleTimeout {
    timeout: Duration,
    sleep: Option<Pin<Box<Sleep>>>,
}

impl IdleTimeout {
    pub(crate) fn new(timeout: Option<Duration>) -> Self {
        Self {
            timeout: timeout.unwrap_or_default(),
            sleep: None,
        }
    }

    fn enabled(&self) -> bool {
        !self.timeout.is_zero()
    }

    /// Starts or restarts the deadline after a chunk.
    pub(crate) fn reset(&mut self) {
        if !self.enabled() {
            return;
        }
        match self.sleep.as_mut() {
            Some(sleep) => sleep.as_mut().reset(Instant::now() + self.timeout),
            None => self.sleep = Some(Box::pin(tokio::time::sleep(self.timeout))),
        }
    }

    /// Returns `Ready` once no chunk arrived within the timeout.
    pub(crate) fn poll_expired(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        if !self.enabled() {
            return Poll::Pending;
        }
        let sleep = self
            .sleep
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(self.timeout)));
        sleep.as_mut().poll(cx)
    }
}
