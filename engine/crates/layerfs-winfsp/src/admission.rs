//! One gate per WinFsp Context. A lookup owns a visit through its last
//! Forget. A successful Open transfers that same visit to Close.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const CLOSED: usize = usize::MAX;
const CHECKING: usize = CLOSED - 1;

#[derive(Debug, PartialEq, Eq)]
pub enum DrainError {
    Busy,
    Retained,
    Stopped,
}

#[derive(Default)]
struct Gate {
    active: AtomicUsize,
    // At most one waiter can take ownership from the last visit. Only
    // registration and visit release hold this lock, never a service call.
    waiting: Mutex<bool>,
    idle: Condvar,
}

#[derive(Default)]
pub(crate) struct Admission(Arc<Gate>);

pub(crate) struct Visit(Arc<Gate>);

impl Admission {
    pub(crate) fn enter(&self) -> Result<Visit, layerfs_vfs::ports::mount::Fenced> {
        self.0
            .active
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                n.checked_add(1).filter(|&next| next < CHECKING)
            })
            .map(|_| Visit(self.0.clone()))
            .map_err(|_| layerfs_vfs::ports::mount::Fenced)
    }

    pub(crate) fn prepare(&self, within: Duration) -> Result<Pause<'_>, DrainError> {
        let gate = &self.0;
        let mut waiting = gate.waiting.lock().map_err(|_| DrainError::Retained)?;
        if *waiting {
            return Err(DrainError::Busy);
        }
        match gate
            .active
            .compare_exchange(0, CHECKING, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return Ok(Pause(&gate.active)),
            Err(CLOSED) => return Err(DrainError::Stopped),
            Err(CHECKING) => return Err(DrainError::Busy),
            Err(_) if within.is_zero() => return Err(DrainError::Busy),
            Err(_) => *waiting = true,
        }
        // The last release transfers directly to CHECKING. A timeout
        // cancels only this wait, under the same lock as that transfer.
        let (mut waiting, _) = gate
            .idle
            .wait_timeout_while(waiting, within, |pending| *pending)
            .map_err(|_| DrainError::Retained)?;
        if *waiting {
            *waiting = false;
            return Err(DrainError::Busy);
        }
        Ok(Pause(&gate.active))
    }

    pub(crate) fn closed(&self) -> bool {
        self.0.active.load(Ordering::Acquire) == CLOSED
    }
}

impl Drop for Visit {
    fn drop(&mut self) {
        let gate = &self.0;
        let mut waiting = gate.waiting.lock().unwrap_or_else(|e| e.into_inner());
        // An entering visit can increase the count concurrently. No other
        // release can decrease it until this guard drops. Never expose a
        // zero count between the last Close and its waiting dirty check.
        if *waiting
            && gate
                .active
                .compare_exchange(1, CHECKING, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            *waiting = false;
            gate.idle.notify_one();
        } else {
            gate.active.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// Holds exclusive admission after the last visit. A rejected dirty check
/// restores admission without touching the request fence.
pub(crate) struct Pause<'a>(&'a AtomicUsize);

impl Pause<'_> {
    pub(crate) fn seal(&self) {
        self.0.store(CLOSED, Ordering::Release);
    }
}

impl Drop for Pause<'_> {
    fn drop(&mut self) {
        let _ = self
            .0
            .compare_exchange(CHECKING, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}
