//! One authenticated control call per independent frontend invocation.
//! The disk and its Commit state belong to layerfs-service.exe.
mod launch;
pub use launch::set_addon;

use layerfs_history::{BranchId, CommitAttempt, CommitOutcome, WorkspaceId};
use layerfs_home::{
    names::{is_workspace_id, ProjectRef},
    record::token::random,
    reply::{
        events::Events,
        outcome::{refused, unavailable, with_next, Outcome},
        time,
    },
    secret::{windows::ControllerRecords, wipe},
};
use layerfs_protocol::{
    daemon::winfsp::{Answer, Command, Setup},
    duplex,
    sdk::{commit_attempt, hex, unhex, SdkRefusal, SdkValue as Value},
};
use layerfs_store::backend::sqlite;
use std::{
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::Path,
    time::Duration,
};

type Result<T> = std::result::Result<T, SdkRefusal>;

fn invalid() -> SdkRefusal {
    refused(
        "InvalidInput",
        "expected the host:<id> returned by this Windows mount",
    )
}
fn lost() -> SdkRefusal {
    unavailable("cannot authenticate the original WinFsp service for this Workspace")
}
fn unknown() -> SdkRefusal {
    refused("Unknown","WinFsp operation unconfirmed. Preserve this Workspace and check the outcome before continuing")
}

struct Client {
    id: WorkspaceId,
    port: u16,
    pid: u32,
    key: [u8; 32],
    peer: [u8; 32],
    project: String,
    branch: String,
    target: BranchId,
    writable: bool,
}

impl Client {
    fn handle(&self) -> String {
        format!("host:{}", hex(self.id.as_slice()))
    }

    fn save(&self, place: &ControllerRecords) -> Result<()> {
        let record = wipe::Guard::new(
            Value::map([
                ("workspace", Value::text(self.handle())),
                ("port", Value::Int(self.port.into())),
                ("pid", Value::Int(self.pid.into())),
                ("key", Value::text(hex(&self.key))),
                ("peer", Value::text(hex(&self.peer))),
                ("project", Value::text(&self.project)),
                ("branch", Value::text(&self.branch)),
                ("target", Value::text(hex(&self.target.to_bytes()))),
                ("writable", Value::Bool(self.writable)),
            ]),
            true,
        );
        place.save_client(record.get())
    }

    fn open(home: &Path, ws: &str) -> Result<Self> {
        let id = ws
            .strip_prefix("host:")
            .filter(|id| is_workspace_id(id))
            .ok_or_else(invalid)?;
        let place = ControllerRecords::open(home, id)?;
        let guard = place.load()?;
        let record = guard.get();
        let text = |name| record.get_text(name).ok_or_else(lost);
        let bytes = |name| unhex(text(name)?).ok_or_else(lost);
        if text("workspace")? != ws {
            return Err(lost());
        }
        let Some(Value::Bool(writable)) = record.get("writable") else {
            return Err(lost());
        };
        let port = record
            .get_int("port")
            .and_then(|n| u16::try_from(n).ok())
            .filter(|n| *n != 0)
            .ok_or_else(lost)?;
        let pid = record
            .get_int("pid")
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n != 0)
            .ok_or_else(lost)?;
        Ok(Self {
            id: WorkspaceId::from_slice(&unhex(id).ok_or_else(invalid)?).map_err(|_| invalid())?,
            port,
            pid,
            key: bytes("key")?.try_into().map_err(|_| lost())?,
            peer: bytes("peer")?.try_into().map_err(|_| lost())?,
            project: text("project")?.to_owned(),
            branch: text("branch")?.to_owned(),
            target: BranchId::from_slice(&bytes("target")?).map_err(|_| lost())?,
            writable: *writable,
        })
    }

    fn call(&self, cmd: Command) -> Result<Answer> {
        let data = cmd
            .encode(self.id)
            .map_err(|_| refused("InvalidInput", "invalid WinFsp request or Commit metadata"))?;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let stream =
            TcpStream::connect_timeout(&addr, Duration::from_secs(3)).map_err(|_| lost())?;
        stream
            .set_nodelay(true)
            .and_then(|()| stream.set_read_timeout(Some(Duration::from_secs(10))))
            .and_then(|()| stream.set_write_timeout(Some(Duration::from_secs(5))))
            .map_err(|_| lost())?;
        let mut channel = duplex::initiate(stream, &self.key, self.peer).map_err(|_| lost())?;
        // After authentication a legitimate large Commit has no size-based deadline.
        channel.clear_io_waits().map_err(|_| lost())?;
        channel.send.send(&data).map_err(|_| unknown())?;
        match Answer::decode(channel.receive.receive().map_err(|_| unknown())?, self.id)
            .map_err(|_| unknown())?
        {
            Answer::Busy => Err(refused(
                "Busy",
                "the WinFsp disk is busy. Close open handles before Commit or unmount",
            )),
            Answer::ReadOnly => Err(refused("Unsupported", "this drive is read only")),
            Answer::Conflict => Err(refused(
                "Conflict",
                "the Branch moved and the changes could not be merged",
            )),
            Answer::Unknown => Err(unknown()),
            Answer::Failed => Err(unavailable(match cmd {
                Command::Mount => {
                    "WinFsp drive setup failed. Check the driver, free drive letters and Store"
                }
                _ => "WinFsp service declined the requested operation",
            })),
            other => Ok(other),
        }
    }

    fn observe(&self, cmd: Command) -> Outcome {
        let Answer::Attached {
            letter,
            base,
            pid,
            recovered,
        } = self.call(cmd)?
        else {
            return Err(unknown());
        };
        if recovered != (pid == self.pid) {
            return Err(unknown());
        }
        let branch = &base.branch;
        if branch.id != self.target || branch.name.as_str() != self.branch {
            return Err(unknown());
        }
        let node = branch
            .head_commit
            .map(|id| hex(id.as_slice()))
            .unwrap_or_else(|| hex(branch.base_layer.as_slice()));
        Ok(Value::map([
            ("workspace", Value::text(self.handle())),
            ("id", Value::text(hex(self.id.as_slice()))),
            ("path", Value::text(format!("{}:\\", char::from(letter)))),
            ("pid", Value::Int(pid.into())),
            ("controller_pid", Value::Int(self.pid.into())),
            ("recovered", Value::Bool(recovered)),
            ("commit", Value::text(node)),
            ("root", Value::text(hex(base.effective_root.as_bytes()))),
            ("branch", Value::text(&self.branch)),
            ("project", Value::text(&self.project)),
            ("outcome", Value::text("mounted")),
            ("read_only", Value::Bool(!self.writable)),
        ]))
    }
}

/// Start only the matching local WinFsp service. Save its per-disk credential
/// before sending Mount, so a lost answer never strands an anonymous owner.
pub fn mount(home: &Path, project: &str, branch: &str, writable: bool) -> Outcome {
    let reference = ProjectRef::parse(project)?;
    let source = sqlite::prepare_mount(home, &reference, branch)?;
    let image = launch::Image::open()?;
    let client = duplex::generate_keypair().map_err(|_| lost())?;
    let server = duplex::generate_keypair().map_err(|_| lost())?;
    let id = WorkspaceId::from_authority(random()?).map_err(|_| lost())?;
    let place = ControllerRecords::create(home, &hex(id.as_slice()))?;
    let _runtime = place.create_runtime()?;
    let (target, binding, cursor) = source.setup();
    let setup = Setup {
        workspace: id,
        branch: target,
        writable,
        binding: binding.try_into().map_err(|_| lost())?,
        cursor: *cursor,
        private: server.private,
        peer: client.public,
    };
    let (pid, port) = image.start(&place, &source, setup)?;
    let owner = Client {
        id,
        port,
        pid,
        key: client.private,
        peer: server.public,
        project: project.to_owned(),
        branch: branch.to_owned(),
        target,
        writable,
    };
    owner.save(&place)?;
    owner
        .observe(Command::Mount)
        .map_err(|why| with_next(why, "workspace", Value::text(owner.handle())))
}

/// Inspect the live disk using fresh authentication, never a cached Ready.
pub fn status(home: &Path, workspace: &str) -> Outcome {
    Client::open(home, workspace)?.observe(Command::Status)
}

/// Only a positive release from this authenticated disk proves terminal close.
pub fn unmount(home: &Path, workspace: &str) -> Outcome {
    let owner = Client::open(home, workspace)?;
    let Answer::Closed = owner.call(Command::Unmount)? else {
        return Err(unknown());
    };
    Ok(Value::map([
        ("workspace", Value::text(workspace)),
        ("outcome", Value::text("unmounted")),
        ("unmounted", Value::Bool(true)),
    ]))
}

/// Publish only an explicit Commit. A lost answer retains the attempt key
/// so a caller can query the existing Store directly with commit.get.
pub fn commit(
    home: &Path,
    events: &mut Events<'_>,
    workspace: &str,
    message: Option<&str>,
    caller: &str,
    attempt: Option<&str>,
) -> Outcome {
    let owner = Client::open(home, workspace)?;
    let attempt = match attempt {
        Some(text) => commit_attempt(text)
            .ok_or_else(|| refused("InvalidInput", "attempt must be 32 hexadecimal digits"))?,
        None => CommitAttempt::from_slice(&random()?[..16]).map_err(|_| lost())?,
    };
    let key = Value::text(hex(attempt.as_slice()));
    events.phase("commit", None, None, vec![("attempt", key.clone())]);
    let result = owner
        .call(Command::Commit {
            attempt,
            caller: caller.to_owned(),
            message: message.map(str::to_owned),
        })
        .map_err(|why| {
            if why.code == "Unknown" {
                with_next(why, "attempt", key.clone())
            } else {
                why
            }
        })?;
    let Answer::Saved(value, base) = result else {
        return Err(with_next(unknown(), "attempt", key));
    };
    let common = |id: String, root: String, unchanged: bool| {
        [
            ("commit", Value::text(id)),
            ("attempt", key),
            ("branch", Value::text(&owner.branch)),
            ("root", Value::text(root)),
            ("unchanged", Value::Bool(unchanged)),
            (
                "outcome",
                Value::text(if unchanged { "unchanged" } else { "committed" }),
            ),
        ]
    };
    match value {
        CommitOutcome::UpToDate { head, root } => Ok(Value::map(common(
            head.map(|id| hex(id.as_slice()))
                .unwrap_or_else(|| hex(base.as_slice())),
            hex(root.as_bytes()),
            true,
        ))),
        CommitOutcome::Committed { record, .. } => {
            let mut value = Value::map(common(
                hex(record.id.as_slice()),
                hex(record.root.as_bytes()),
                false,
            ));
            for (name, v) in [
                ("message", Value::opt_text(record.meta.message)),
                ("created_at", Value::text(time::iso(record.meta.time_ms))),
                ("merged", Value::Bool(record.meta.merged_from.is_some())),
                (
                    "parent",
                    Value::text(
                        record
                            .parent
                            .map(|p| hex(p.as_slice()))
                            .unwrap_or_else(|| hex(record.base_layer.as_slice())),
                    ),
                ),
            ] {
                value = layerfs_home::disk::with_field(value, name, v);
            }
            Ok(value)
        }
    }
}
