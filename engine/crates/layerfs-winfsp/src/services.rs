//! The bridge between WinFsp callbacks and the mount services: the
//! context one mounted file system carries, and the blocking future
//! runner a synchronous WinFsp callback drives.
pub use crate::admission::DrainError;
use layerfs_overlay::KernelMount;
use layerfs_vfs::ports::mount::{Fence, MountServices, RequestServices};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

/// What one mounted Workspace carries into every callback.
pub struct Context {
    pub services: Arc<dyn MountServices>,
    pub fence: Fence,
    /// Exact engine-admitted mount token supplied by the caller.
    pub mount: KernelMount,
    pub(crate) retained: Arc<Retained>,
    pub(crate) admission: crate::admission::Admission,
    pub(crate) volume: Option<String>,
    pub(crate) reads: Arc<crate::mapped_reads::Pending>,
    pub(crate) view: View,
    dispatcher: AtomicU8,
    writable: bool,
    watch: Option<Watch>,
}

/// Called only before a potentially dirty open or name mutation and
/// while publishing at the idle gate. No callback on the data path.
pub type Notify = fn(bool) -> std::io::Result<()>;
struct Watch {
    changed: std::sync::atomic::AtomicBool,
    send: Mutex<Option<Notify>>,
}
impl Watch {
    fn change(&self, next: bool) -> Result<(), ()> {
        if self.changed.load(Ordering::Acquire) == next {
            return Ok(());
        }
        let mut slot = self.send.lock().map_err(|_| ())?;
        if self.changed.load(Ordering::Acquire) == next {
            return Ok(());
        }
        let send = slot.ok_or(())?;
        if send(next).is_err() {
            *slot = None;
            return Err(());
        }
        self.changed.store(next, Ordering::Release);
        Ok(())
    }
}

pub(crate) struct Retained {
    fence: Fence,
    failures: Mutex<Vec<Arc<crate::handles::OpenFailure>>>,
}
impl Retained {
    fn check_clear(&self) -> Result<(), DrainError> {
        if self
            .failures
            .lock()
            .map_err(|_| DrainError::Retained)?
            .is_empty()
        {
            Ok(())
        } else {
            Err(DrainError::Retained)
        }
    }

    pub(crate) fn record(&self, failure: Arc<crate::handles::OpenFailure>) {
        self.fence.stop();
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(failure);
    }
}

/// Admission stays closed during the dirty observation. Dropping the
/// guard before seal leaves the same mount usable.
pub struct UnmountCheck<'a> {
    context: &'a Context,
    pause: crate::admission::Pause<'a>,
}
impl UnmountCheck<'_> {
    /// Only a confirmed install with admission still paused can rearm.
    pub fn published(&self) -> Result<(), DrainError> {
        if let Some(w) = &self.context.watch {
            w.change(false).map_err(|_| DrainError::Retained)?;
        }
        Ok(())
    }

    pub fn seal(self) -> Result<(), DrainError> {
        self.context.retained.check_clear()?;
        if !self.context.serving() {
            return Err(DrainError::Stopped);
        }
        self.pause.seal();
        self.context.fence.stop();
        Ok(())
    }
}

impl Context {
    /// Caller supplies the engine-admitted mount identity; this constructor acquires nothing.
    pub fn new(services: Arc<dyn MountServices>, fence: Fence, mount: KernelMount) -> Self {
        let retained = Arc::new(Retained {
            fence: fence.clone(),
            failures: Mutex::new(Vec::new()),
        });
        Self {
            services,
            fence,
            mount,
            retained,
            admission: Default::default(),
            volume: None,
            reads: Arc::default(),
            view: View::default(),
            dispatcher: AtomicU8::new(0),
            writable: false,
            watch: None,
        }
    }

    /// Host opt-in, never inferred from a caller's access bits.
    pub fn new_writable(
        services: Arc<dyn MountServices>,
        fence: Fence,
        mount: KernelMount,
    ) -> Self {
        Self {
            writable: true,
            ..Self::new(services, fence, mount)
        }
    }
    /// Opt in only for an overlay whose sole writers are this disk's
    /// callbacks. Install and revocation require exclusive admission.
    /// A read-only host must keep the snapshot fixed until unmount.
    pub fn exclusive_view(mut self) -> Self {
        self.view = View(Some(Mutex::default()));
        self
    }

    /// Install the private owner notification before admitting any callback.
    pub fn watch(mut self, send: Notify) -> Self {
        self.watch = Some(Watch {
            changed: false.into(),
            send: Mutex::new(Some(send)),
        });
        self
    }
    /// The descriptor can be dirtied by a mapping before its first Write.
    /// Hold the active visit until the owner has evidence of that risk.
    pub(crate) fn before_change(&self) -> Result<(), crate::ffi::NTSTATUS> {
        if let Some(w) = &self.watch {
            w.change(true)
                .map_err(|_| crate::ffi::STATUS_IO_DEVICE_ERROR)?;
        }
        Ok(())
    }

    pub fn writable(&self) -> bool {
        self.writable
    }

    /// Wait for already submitted callbacks (including delayed Close) before
    /// the single idle-to-checking transition. Admission stays open during
    /// the wait. Live owners at the deadline keep the mount usable.
    pub fn prepare_unmount_within(
        &self,
        within: std::time::Duration,
    ) -> Result<UnmountCheck<'_>, DrainError> {
        self.retained.check_clear()?;
        if !self.serving() {
            return Err(DrainError::Stopped);
        }
        let remaining = self.reads.drain(self.volume.as_deref(), within)?;
        let pause = self.admission.prepare(remaining)?;
        self.retained.check_clear()?;
        Ok(UnmountCheck {
            context: self,
            pause,
        })
    }

    pub(crate) fn dispatcher_stopped(&self, normally: bool) {
        // An early, abnormal or duplicate stop cannot certify a normal shutdown.
        let normal = normally && self.admission.closed();
        if !normal
            || self
                .dispatcher
                .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            self.dispatcher.store(2, Ordering::Release);
        }
        self.fence.stop();
    }

    /// The last WinFsp callback acknowledged the requested stop after admission closed.
    pub fn stopped_normally(&self) -> bool {
        self.dispatcher.load(Ordering::Acquire) == 1
    }

    pub fn serving(&self) -> bool {
        self.dispatcher.load(Ordering::Acquire) == 0 && !self.fence.stopped()
    }
    pub fn next_request(&self) -> Result<u64, layerfs_vfs::ports::mount::ServiceError> {
        static REQUEST: AtomicU64 = AtomicU64::new(1);
        REQUEST
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| Box::new(std::io::Error::other("kernel request identity exhausted")) as _)
    }
    /// Unknown or failed disposal stops new requests; retain exact custody, never replay it.
    pub(crate) fn retain(&self, failure: Arc<crate::handles::OpenFailure>) {
        self.retained.record(failure);
    }
    pub fn retained_failures(&self) -> Vec<Arc<crate::handles::OpenFailure>> {
        self.retained
            .failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub(crate) fn acquire(
        &self,
    ) -> Result<Arc<dyn RequestServices>, layerfs_vfs::ports::mount::ServiceError> {
        if self.fence.stopped() {
            return Err(Box::new(layerfs_vfs::ports::mount::Fenced));
        }
        self.services.request(&self.fence)
    }
}

pub(crate) use layerfs_vfs::ports::wait::wait as block_on;

/// An Open observation is reusable only on the same live handle and
/// while no mutation has overlapped or followed it. The counter covers
/// the disk, so an alias, parent change or different writer also invalidates it.
#[derive(Default)]
pub(crate) struct View(Option<Mutex<Revision>>);

#[derive(Default)]
struct Revision {
    generation: u64,
    writers: usize,
}
pub(crate) struct Change<'a>(&'a Mutex<Revision>);

impl View {
    pub(crate) fn generation(&self) -> Option<u64> {
        let state = self.0.as_ref()?.lock().ok()?;
        (state.writers == 0 && state.generation != u64::MAX).then_some(state.generation)
    }

    // This lock orders only the two counters, never an engine call.
    // A poisoned lock or saturated generation disables reuse indefinitely.
    pub(crate) fn changing(&self) -> Option<Change<'_>> {
        let lock = self.0.as_ref()?;
        let mut state = lock.lock().ok()?;
        state.generation = state.generation.saturating_add(1);
        state.writers += 1;
        Some(Change(lock))
    }
}
impl Drop for Change<'_> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.writers -= 1;
        }
    }
}
