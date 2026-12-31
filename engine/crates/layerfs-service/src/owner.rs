//! The single parent owns the kernel process handle, control listener,
//! Store and directory pins. A worker owns the actual WinFsp dispatcher.
//! No operation, byte edit or uncertain publication can be replayed.
use crate::{
    disk::Active,
    pipe::{self, Frame},
};
use layerfs_daemon::windows::Start;
use layerfs_history::{BranchSnapshot, CommitOutcome};
use layerfs_os::windows_store::{Directory, Store};
use layerfs_protocol::{
    daemon::winfsp::{Answer, Command, Setup},
    duplex::Connection,
};
use std::{
    io::{self, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::{ChildStdin, ChildStdout, Command as Process, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
        Arc,
    },
    thread,
};

enum Event {
    Request(Box<(Connection, Command, bool)>),
    Exit(io::Result<ExitStatus>),
    ListenerLost,
}

struct Worker {
    input: ChildStdin,
    output: ChildStdout,
    pid: u32,
    changed: bool,
    armed: bool,
    exited: Arc<AtomicBool>,
}

impl Worker {
    fn launch(
        setup: &Setup,
        store: &Path,
        dir: &Path,
        letter: u8,
        tx: SyncSender<Event>,
    ) -> io::Result<Self> {
        let mut child = Process::new(std::env::current_exe()?)
            .arg("--winfsp-disk")
            .arg(store)
            .current_dir(dir)
            .creation_flags(0x0800_0000)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let pid = child.id();
        let mut input = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let output = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        // Keep the exact Child, never reopen a PID. Start watching before
        // handing out the authority to mount anything.
        let exited = Arc::new(AtomicBool::new(false));
        let done = exited.clone();
        thread::Builder::new()
            .name("winfsp-exit".into())
            .spawn(move || {
                let status = child.wait();
                done.store(true, Ordering::Release);
                let _ = tx.send(Event::Exit(status));
            })?;
        // The child gets no private key for the public control socket.
        Setup {
            workspace: setup.workspace,
            branch: setup.branch,
            writable: setup.writable,
            binding: setup.binding,
            cursor: setup.cursor,
            private: [0; 32],
            peer: [0; 32],
        }
        .write(&mut input)?;
        input.write_all(&[letter])?;
        Ok(Self {
            input,
            output,
            pid,
            changed: false,
            armed: true,
            exited,
        })
    }

    fn response(&mut self, setup: &Setup, commit: bool) -> Result<Option<Answer>, ()> {
        loop {
            match pipe::next(&mut self.output).map_err(|_| ())? {
                None => return Ok(None),
                Some(Frame::Packet(bytes)) => {
                    return Answer::decode(&bytes, setup.workspace)
                        .map(Some)
                        .map_err(|_| ())
                }
                Some(Frame::Changed(next)) if next != self.changed && (next || commit) => {
                    self.changed = next
                }
                _ => return Err(()),
            }
        }
    }

    fn exchange(&mut self, setup: &Setup, call: &Command) -> Answer {
        if self.exited.load(Ordering::Acquire) {
            return Answer::Busy;
        }
        let Ok(bytes) = call.encode(setup.workspace) else {
            return Answer::Failed;
        };
        let response = if pipe::send(&mut self.input, &bytes).is_ok() {
            self.response(setup, matches!(call, Command::Commit { .. }))
        } else {
            Ok(None)
        };
        match response {
            Ok(Some(reply)) => reply,
            // A read-only Status racing a confirmed exit never changed the
            // workspace. Don't replay it or veto an otherwise clean exit.
            Ok(None) if matches!(call, Command::Status) => Answer::Busy,
            _ => Answer::Unknown,
        }
    }

    /// Only after Child::wait. A queued dirty byte, a partial frame,
    /// unexpected result or a lost Commit / release vetoes recovery.
    fn clean_exit(&mut self) -> bool {
        self.armed && !self.changed && matches!(pipe::next(&mut self.output), Ok(None))
    }
}

struct Confirmed {
    point: u8,
    base: Box<BranchSnapshot>,
}
impl Confirmed {
    /// Remember the installed Commit, never discover a replacement by name.
    fn saved(&mut self, outcome: &CommitOutcome) -> bool {
        let (head, root) = match outcome {
            CommitOutcome::Committed { record, .. } => {
                if record.stack != self.base.branch.stack
                    || record.base_layer != self.base.branch.base_layer
                {
                    return false;
                }
                (Some(record.id), record.root)
            }
            CommitOutcome::UpToDate { head, root } => (*head, *root),
        };
        self.base.branch.head_commit = head;
        self.base.head_root = head.map(|_| root);
        self.base.effective_root = root;
        true
    }
    fn same(&self, letter: u8, base: &BranchSnapshot) -> bool {
        self.point == letter && *self.base == *base
    }
}

/// The listener belongs to one logical mount. A replacement uses a new
/// engine identity, a new directory and the exact confirmed Branch root.
/// The parent becomes the final disk owner. It never starts a restart loop.
enum Owner {
    Initial(Worker, Confirmed),
    Restored(Box<Active>, Directory),
}

fn visible(answer: Answer, pid: u32, recovered: bool) -> Answer {
    match answer {
        Answer::Ready(letter, base) => Answer::Attached {
            letter,
            base,
            pid,
            recovered,
        },
        other => other,
    }
}

/// The child has already acknowledged final retirement. Verify exit on the
/// original process handle before reporting a normal close to the client.
fn closed(rx: &mpsc::Receiver<Event>, setup: &Setup) -> bool {
    use std::time::{Duration, Instant};
    let until = Instant::now() + Duration::from_secs(5);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(Event::Exit(Ok(status))) => return status.success(),
            Ok(Event::Request(request)) => {
                crate::listener::send(request.0, setup, Answer::Busy);
            }
            _ => return false,
        }
    }
    false
}

pub(crate) fn serve(
    listener: std::net::TcpListener,
    setup: Setup,
    store: &Path,
    runtime: &Path,
    mount: Connection,
) -> Result<(), &'static str> {
    use crate::listener::send;
    let parent = runtime.parent().ok_or("runtime parent")?;
    let _directory = Directory::check(runtime).map_err(|_| "runtime admission")?;
    let _store = Store::open(store).map_err(|_| "Store admission")?;
    let (point, _slot) = match crate::slot::reserve(runtime, &setup) {
        Ok(slot) => slot,
        Err(_) => {
            send(mount, &setup, Answer::Failed);
            return Err("drive admission");
        }
    };
    let (tx, rx) = mpsc::sync_channel(0);
    let restored = Arc::new(AtomicBool::new(false));
    let generation = restored.clone();
    let requests = tx.clone();
    let auth = Arc::new(setup);
    let setup = auth.clone();
    thread::Builder::new()
        .name("winfsp-listen".into())
        .spawn(move || loop {
            let incoming = crate::listener::next(&listener, &auth, None, &generation);
            let Ok(command) = incoming else {
                let _ = requests.send(Event::ListenerLost);
                break;
            };
            if requests.send(Event::Request(Box::new(command))).is_err() {
                break;
            }
        })
        .map_err(|_| "controller thread")?;
    let mut worker =
        Worker::launch(&setup, store, runtime, point, tx).map_err(|_| "disk launch")?;
    let first = worker
        .response(&setup, false)
        .ok()
        .flatten()
        .unwrap_or(Answer::Unknown);
    let Answer::Ready(letter, base) = first else {
        send(mount, &setup, first);
        return Err("Mount");
    };
    if letter != point || base.branch.id != setup.branch {
        return Err("foreign disk");
    }
    let confirmed = Confirmed {
        point,
        base: base.clone(),
    };
    worker.armed = send(
        mount,
        &setup,
        Answer::Attached {
            letter: point,
            base,
            pid: worker.pid,
            recovered: false,
        },
    );
    let mut owner = Owner::Initial(worker, confirmed);
    loop {
        match rx.recv().map_err(|_| "lost supervision")? {
            Event::ListenerLost => return Err("listener lost"),
            Event::Exit(status) => {
                let Owner::Initial(mut worker, confirmed) = owner else {
                    return Err("unexpected exit");
                };
                let exit = status.map_err(|_| "exit not confirmed")?;
                if exit.success() || !worker.clean_exit() {
                    return Err("original retained");
                }
                drop(worker);
                let path = parent.join("recovered");
                let directory = Directory::create(&path).map_err(|_| "fresh runtime")?;
                let disk = Active::open(
                    store,
                    &path,
                    &setup,
                    Start::Restore(confirmed.point, &confirmed.base),
                )
                .map_err(|_| "original drive or Branch unavailable")?;
                owner = Owner::Restored(Box::new(disk), directory);
                restored.store(true, Ordering::Release);
            }
            Event::Request(request) => {
                let (channel, call, epoch) = *request;
                if epoch != restored.load(Ordering::Acquire) && !matches!(call, Command::Status) {
                    send(channel, &setup, Answer::Busy);
                    continue;
                }
                match &mut owner {
                    Owner::Initial(worker, base) => {
                        let reply = worker.exchange(&setup, &call);
                        match &reply {
                            Answer::Saved(outcome, layer) => {
                                worker.armed &=
                                    *layer == base.base.branch.base_layer && base.saved(outcome);
                            }
                            Answer::Ready(letter, current) => {
                                worker.armed &= base.same(*letter, current)
                            }
                            Answer::Unknown => worker.armed = false,
                            _ => (),
                        }
                        if matches!(reply, Answer::Closed) {
                            let stopped = matches!(call, Command::Unmount) && closed(&rx, &setup);
                            send(
                                channel,
                                &setup,
                                if stopped {
                                    Answer::Closed
                                } else {
                                    Answer::Unknown
                                },
                            );
                            return if stopped {
                                Ok(())
                            } else {
                                Err("release not confirmed")
                            };
                        }
                        let delivered = send(channel, &setup, visible(reply, worker.pid, false));
                        if !delivered && matches!(call, Command::Commit { .. }) {
                            worker.armed = false;
                        }
                    }
                    Owner::Restored(disk, _pin) => {
                        let reply = disk.command(call);
                        send(channel, &setup, visible(reply, std::process::id(), true));
                        if disk.ended() {
                            return Ok(());
                        }
                    }
                }
            }
        }
    }
}
