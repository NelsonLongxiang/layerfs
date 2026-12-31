//! One foreground Windows disk. The daemon owns the Workspace. The adapter
//! owns the WinFsp callbacks, admission and the concrete drive claim.
use crate::store::{
    kernel_guard, open::open_store_observed, BindRequest, BoundWorkspace, CommitOptions,
};
use crate::{Mounted, Owner, OwnerConfig};
use layerfs_history::{
    BranchId, BranchSnapshot, CommitAttempt, CommitId, CommitOutcome, WorkspaceId,
};
use layerfs_os::windows_store::{WorkspaceFile, WorkspaceSlot};
use layerfs_overlay::ProfileConfig;
use layerfs_persistence::{PersistenceConfig, SqlitePersistenceProfile};
use layerfs_vfs::ports::mount::Fence;
use layerfs_winfsp::{
    drive::{DriveClaim, DriveLetter},
    mount::{self, StartFailure},
    services::{Context, DrainError, Notify},
};
use std::{path::Path, sync::Arc, time::Duration};

/// A conflict or a live handle leaves the disk available to its caller.
#[derive(Debug)]
pub enum Failure {
    Busy,
    Conflict,
    Unknown,
    Failed(&'static str),
}
use Failure::Failed;

/// Build companion marker checked before launch and again on the setup pipe.
pub const BUILD: &str = concat!("layerfs-winfsp-v3:", env!("LAYERFS_DAEMON_BUILD_IDENTITY"));

/// This is an explicit operation. Close, Flush and disconnect cannot publish.
pub enum Publication {
    Committed(CommitId),
    Current(Option<CommitId>),
}

/// Field order also stops the dispatcher before dropping its dependencies
/// when the foreground controller disappears. Only close can retire a file.
pub struct Disk {
    drive: mount::Mounted,
    claim: DriveClaim,
    bound: Arc<BoundWorkspace>,
    owner: Owner,
    template: WorkspaceFile,
}

fn stopped(err: DrainError) -> Failure {
    match err {
        DrainError::Busy => Failure::Busy,
        DrainError::Stopped | DrainError::Retained => Failed("dispatcher custody"),
    }
}

/// A new supervised disk and a replacement are different engine incarnations.
/// Only the latter must match an already confirmed Branch and DOS name.
pub enum Start<'a> {
    Initial(WorkspaceId),
    Supervised(WorkspaceId, Notify, u8),
    Restore(u8, &'a BranchSnapshot),
}

fn fresh() -> Result<WorkspaceId, Failure> {
    let mut nonce = [0; 32];
    layerfs_os::random::fill(&mut nonce).map_err(|_| Failed("Workspace identity"))?;
    WorkspaceId::from_authority(nonce).map_err(|_| Failed("Workspace ID"))
}

/// Enumerate free names for interprocess admission from one drive mask.
/// The kernel still checks the one reserved name on the actual disk.
pub fn candidates() -> std::io::Result<impl Iterator<Item = u8>> {
    let mask = layerfs_winfsp::logical_drives();
    if mask == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((b'C'..=b'Z')
        .rev()
        .filter(move |c| mask & (1 << (*c - b'A')) == 0))
}

fn original(letter: u8) -> Result<DriveClaim, Failure> {
    let original = DriveLetter::original(letter).map_err(|_| Failed("original letter"))?;
    // Wait only for Windows to finish removing the dead process's name.
    // Never detach a drive or attempt an alternate name.
    layerfs_os::process::wait(
        std::time::Instant::now() + Duration::from_secs(2),
        Duration::from_millis(10),
        || match original.check_unmapped() {
            Ok(()) => Ok(Some(())),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => Ok(None),
            Err(_) => Err(Failed("probe original drive")),
        },
    )?
    .ok_or(Failed("original drive occupied"))?;
    DriveClaim::original(original).map_err(|_| Failed("drive claim"))
}

impl Disk {
    /// Only a private local Store and a fresh, separate, private directory.
    /// The caller sends existing binding material over its own pipe.
    pub fn mount(
        store: &Path,
        scratch: &Path,
        binding: &[u8],
        cursor: [u8; 32],
        branch: BranchId,
        writable: bool,
    ) -> Result<Self, Failure> {
        let workspace = fresh()?;
        Self::mount_identified(store, scratch, binding, cursor, branch, writable, workspace)
    }

    /// Attach the exact incarnation selected by the private controller.
    pub fn mount_identified(
        store: &Path,
        scratch: &Path,
        binding: &[u8],
        cursor: [u8; 32],
        branch: BranchId,
        writable: bool,
        workspace: WorkspaceId,
    ) -> Result<Self, Failure> {
        Self::attach(
            store,
            scratch,
            binding,
            cursor,
            branch,
            writable,
            Start::Initial(workspace),
        )
    }

    /// Attach one disk after admission. A restore never opens an old overlay.
    pub fn attach(
        store: &Path,
        scratch: &Path,
        binding: &[u8],
        cursor: [u8; 32],
        branch: BranchId,
        writable: bool,
        mode: Start<'_>,
    ) -> Result<Self, Failure> {
        kernel_guard::check(store).map_err(|_| Failed("Store admission"))?;
        let (workspace, claim) = match mode {
            Start::Supervised(id, _, letter) => {
                let name = DriveLetter::original(letter).map_err(|_| Failed("reserved drive"))?;
                (
                    id,
                    DriveClaim::original(name).map_err(|_| Failed("reserved drive claim"))?,
                )
            }
            Start::Initial(id) => (
                id,
                DriveClaim::acquire().map_err(|_| Failed("drive claim"))?,
            ),
            Start::Restore(letter, _) => (fresh()?, original(letter)?),
        };
        let config = PersistenceConfig::sqlite(store.to_owned())
            .with_sqlite_profile(SqlitePersistenceProfile::Normal);
        // One local Workspace per drive. Use the Store service's bounded
        // immutable cache so directory walks and ordinary reads have the
        // same sibling and sequential read-ahead as local SDK calls.
        let opened = open_store_observed(
            config,
            binding,
            cursor,
            1,
            layerfs_store_service::SDK_CACHE_BYTES,
            Default::default(),
        )
        .map_err(|_| Failed("open Store"))?;
        opened
            .prepare_mounts()
            .map_err(|_| Failed("prepare Store"))?;
        // Only namespace 1 can be bound in this process. Use a separate
        // private slot for the closed template and witness its real identity.
        let path = scratch.join("2.sqlite");
        let slot = WorkspaceSlot::prepare(&path, 2).map_err(|_| Failed("template slot"))?;
        let owner = Owner::start(
            &path,
            ProfileConfig::default(),
            OwnerConfig { namespaces: 1 },
        )
        .map_err(|_| Failed("start overlay owner"))?;
        let template = slot.bind().map_err(|_| Failed("template identity"))?;
        let binding = opened
            .store
            .bind(owner.client(), BindRequest { workspace, branch })
            .map_err(|_| Failed("bind Workspace"))?;
        let bound = Arc::new(binding.workspace);
        if let Start::Restore(_, expected) = mode {
            if bound.snapshot().map_err(|_| Failed("recovery binding"))? != *expected {
                // No kernel request has been admitted to this fresh namespace.
                Self::retire(bound, owner, template)?;
                return Err(Failed("Branch changed"));
            }
        }
        let root = bound
            .operation()
            .map_err(|_| Failed("Workspace operation"))?
            .workspace()
            .base()
            .map_err(|_| Failed("Workspace base"))?
            .root()
            .root_inode()
            .serial();
        let token = owner
            .client()
            .kernel_mount(bound.route(), root)
            .map_err(|_| Failed("kernel admission"))?;
        let ports = Arc::new(Mounted(bound.clone()));
        let context = if writable {
            Context::new_writable(ports, Fence::default(), token)
        } else {
            Context::new(ports, Fence::default(), token)
        };
        // This private Workspace has one disk and no out-of-band
        // mutations. Publication waits for the last Close on that disk.
        let context = context.exclusive_view();
        let context = match mode {
            Start::Supervised(_, notify, _) if writable => context.watch(notify),
            _ => context,
        };
        let drive = match mount::start(&claim, context) {
            Ok(mounted) => mounted,
            Err(StartFailure::BeforeDispatcher(_)) => {
                // No request reached the engine. Settle just this binding.
                owner
                    .client()
                    .kernel_revoke(bound.route(), token)
                    .map_err(|_| Failed("failed start revoke"))?;
                Self::retire(bound, owner, template)?;
                return Err(Failed("drive setup"));
            }
            Err(StartFailure::Dispatcher(_, _)) => return Err(Failed("dispatcher start")),
        };
        Ok(Self {
            drive,
            claim,
            bound,
            owner,
            template,
        })
    }

    pub fn point(&self) -> String {
        self.claim.letter().point()
    }

    pub fn head(&self) -> Result<Option<CommitId>, Failure> {
        self.binding().map(|base| base.branch.head_commit)
    }

    /// Observe the disk's installed base, without a Branch refresh.
    pub fn binding(&self) -> Result<BranchSnapshot, Failure> {
        self.bound.snapshot().map_err(|_| Failed("head"))
    }

    /// A successful WinFsp Create/Open owns an admission through Close
    /// (including delayed and mapped writes), beyond Cleanup. The same gate
    /// blocks new openings for this capture and install. Busy publishes nothing.
    pub fn commit(&self) -> Result<Publication, Failure> {
        match self.publish("layerfs-service".to_owned(), None, None)? {
            CommitOutcome::Committed { record, .. } => Ok(Publication::Committed(record.id)),
            CommitOutcome::UpToDate { head, .. } => Ok(Publication::Current(head)),
        }
    }

    /// One admission, one capture and the caller's original lookup key.
    pub fn publish(
        &self,
        caller: String,
        message: Option<String>,
        attempt: Option<CommitAttempt>,
    ) -> Result<CommitOutcome, Failure> {
        if !self.drive.context().writable() {
            return Err(Failed("readonly"));
        }
        let pause = self
            .drive
            .context()
            .prepare_unmount_within(Duration::from_secs(2))
            .map_err(stopped)?;
        let options = CommitOptions {
            caller: Some(caller),
            message,
            ..Default::default()
        };
        let outcome = self
            .bound
            .commit_captured_attempt(&options, attempt)
            .map_err(|err| {
                if err.uncertain() || !err.unpublished() {
                    Failure::Unknown
                } else {
                    Failed("Commit")
                }
            })?;
        let history = outcome.history.ok_or(Failure::Conflict)?;
        // No new open can race the clean notification. The last captured
        // Commit is not a checkpoint of any later or uncertain writes.
        pause.published().map_err(|_| Failure::Unknown)?;
        Ok(history)
    }

    /// Stop and verify the original dispatcher and letter before revocation.
    /// A missing acknowledgement or uncertain ownership never authorizes cleanup.
    /// Busy returns the original disk. In particular, dropping a transient
    /// error must never shut down a disk that still has a writer.
    pub fn close(self) -> Result<Option<Self>, Failure> {
        let drain = self
            .drive
            .context()
            .prepare_unmount_within(Duration::from_secs(3))
            .and_then(|check| check.seal());
        if matches!(drain, Err(DrainError::Busy)) {
            return Ok(Some(self));
        }
        drain.map_err(stopped)?;
        let context = self.drive.shutdown();
        if !context.stopped_normally() || !context.retained_failures().is_empty() {
            return Err(Failed("dispatcher stop"));
        }
        self.claim
            .letter()
            .check_unmapped()
            .map_err(|_| Failed("drive release"))?;
        self.owner
            .client()
            .kernel_revoke(self.bound.route(), context.mount)
            .map_err(|_| Failed("kernel revoke"))?;
        drop(context);
        Self::retire(self.bound, self.owner, self.template)?;
        Ok(None)
    }

    fn retire(
        bound: Arc<BoundWorkspace>,
        owner: Owner,
        template: WorkspaceFile,
    ) -> Result<(), Failure> {
        let namespace = bound.route().namespace();
        if bound.broken().is_some() {
            return Err(Failed("broken Workspace"));
        }
        bound.close().map_err(|_| Failed("Workspace close"))?;
        drop(bound);
        owner
            .client()
            .retire_namespace(namespace)
            .map_err(|_| Failed("Workspace retirement"))?;
        owner.stop().map_err(|_| Failed("owner shutdown"))?;
        template
            .remove_after_close()
            .map_err(|_| Failed("template retirement"))
    }
}
