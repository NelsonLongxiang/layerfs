//! The actual disk owner. Foreground tests keep their own protocol.
//! The original supervised disk and its possible replacement serve the
//! same control decisions, with one explicit publication attempt.
use crate::pipe::{self, Frame};
use layerfs_daemon::windows::{Disk, Failure, Start};
use layerfs_protocol::daemon::winfsp::{Answer, Command, Setup};
use std::{
    io::{self, IsTerminal, Read},
    path::{Path, PathBuf},
};

pub struct Active {
    disk: Option<Disk>,
    writable: bool,
    uncertain: bool,
}

impl Active {
    pub fn open(
        path: &Path,
        runtime: &Path,
        setup: &Setup,
        mode: Start<'_>,
    ) -> Result<Self, Answer> {
        let disk = Disk::attach(
            path,
            runtime,
            &setup.binding,
            setup.cursor,
            setup.branch,
            setup.writable,
            mode,
        )
        .map_err(|err| match err {
            Failure::Failed("dispatcher start") | Failure::Unknown => Answer::Unknown,
            Failure::Busy => Answer::Busy,
            _ => Answer::Failed,
        })?;
        Ok(Self {
            disk: Some(disk),
            writable: setup.writable,
            uncertain: false,
        })
    }
    pub fn ended(&self) -> bool {
        self.disk.is_none()
    }
    pub fn ready(&self) -> Answer {
        let Some(disk) = &self.disk else {
            return Answer::Unknown;
        };
        match disk.binding() {
            Ok(base) => Answer::Ready(disk.point().as_bytes()[0], Box::new(base)),
            Err(_) => Answer::Unknown,
        }
    }
    pub fn command(&mut self, cmd: Command) -> Answer {
        match cmd {
            Command::Status => self.ready(),
            Command::Mount => Answer::Failed,
            _ if self.uncertain => Answer::Unknown,
            Command::Commit { .. } if !self.writable => Answer::ReadOnly,
            Command::Commit {
                caller,
                message,
                attempt,
            } => {
                let Some(disk) = &self.disk else {
                    return Answer::Unknown;
                };
                let Ok(base) = disk.binding() else {
                    return Answer::Failed;
                };
                match disk.publish(caller, message, Some(attempt)) {
                    Ok(value) => Answer::Saved(value, base.branch.base_layer),
                    Err(Failure::Busy) => Answer::Busy,
                    Err(Failure::Conflict) => Answer::Conflict,
                    Err(Failure::Unknown) => {
                        self.uncertain = true;
                        Answer::Unknown
                    }
                    Err(Failure::Failed(_)) => Answer::Failed,
                }
            }
            Command::Unmount => {
                let Some(disk) = self.disk.take() else {
                    return Answer::Unknown;
                };
                match disk.close() {
                    Ok(Some(held)) => {
                        self.disk = Some(held);
                        Answer::Busy
                    }
                    Ok(None) => Answer::Closed,
                    Err(_) => Answer::Unknown,
                }
            }
        }
    }
}

/// An interrupted command or a lost controlling process never triggers
/// implicit Commit or retirement. Dropping the drive stops the dispatcher.
pub fn run() -> Result<(), &'static str> {
    let mut args = std::env::args_os().skip(2);
    let path = PathBuf::from(args.next().ok_or("missing Store")?);
    let runtime = std::env::current_dir().map_err(|_| "runtime")?;
    let input = io::stdin();
    if input.is_terminal()
        || io::stdout().is_terminal()
        || args.next().is_some()
        || !path.is_absolute()
        || path.starts_with(&runtime)
    {
        return Err("private disk setup");
    }
    let mut input = input.lock();
    let setup = Setup::read(&mut input).map_err(|_| "disk setup")?;
    let mut letter = [0];
    input
        .read_exact(&mut letter)
        .map_err(|_| "drive reservation")?;
    let reply = |answer: Answer| -> Result<(), &'static str> {
        let bytes = answer.encode(setup.workspace).map_err(|_| "disk reply")?;
        pipe::send(io::stdout().lock(), &bytes).map_err(|_| "disk output")
    };
    let mut disk = match Active::open(
        &path,
        &runtime,
        &setup,
        Start::Supervised(setup.workspace, pipe::changed, letter[0]),
    ) {
        Ok(disk) => disk,
        Err(failure) => {
            reply(failure)?;
            return Err("disk mount");
        }
    };
    reply(disk.ready())?;
    loop {
        let Some(Frame::Packet(bytes)) = pipe::next(&mut input).map_err(|_| "disk input")? else {
            return Err("controller lost");
        };
        let call = Command::decode(&bytes, setup.workspace).map_err(|_| "disk command")?;
        let result = disk.command(call);
        let closed = matches!(result, Answer::Closed);
        reply(result)?;
        if disk.ended() {
            return if closed {
                Ok(())
            } else {
                Err("uncertain close")
            };
        }
    }
}
