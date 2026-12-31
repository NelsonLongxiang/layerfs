//! One service per disk. Read setup from one private pipe, acknowledge a
//! bound loopback port, then await the accredited controller's first Mount.
//! EOF before that operation must never leave a mounted drive behind.
use layerfs_daemon::windows::{Disk, Failure};
use layerfs_protocol::{
    daemon::winfsp::{Answer, Command, Setup},
    duplex::{self, Connection},
};
use std::{
    io::{self, IsTerminal, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const START: Duration = Duration::from_secs(12);
const PEER: Duration = Duration::from_secs(3);

fn receive(stream: TcpStream, setup: &Setup) -> Option<(Connection, Command)> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(PEER)).ok()?;
    stream.set_write_timeout(Some(PEER)).ok()?;
    stream.set_nodelay(true).ok()?;
    let mut channel = duplex::accept(stream, &setup.private, setup.peer).ok()?;
    let call = Command::decode(channel.receive.receive().ok()?, setup.workspace).ok()?;
    Some((channel, call))
}

/// Ignore an unauthenticated peer. Never repeat a received command, including
/// when the authenticated peer went away before its reply could be written.
fn next(
    listener: &TcpListener,
    setup: &Setup,
    deadline: Option<Instant>,
) -> Result<(Connection, Command), &'static str> {
    loop {
        if deadline.is_some_and(|until| Instant::now() >= until) {
            return Err("launch expired");
        }
        let incoming = if let Some(until) = deadline {
            layerfs_os::process::wait(until, Duration::from_millis(10), || {
                match listener.accept() {
                    Ok(peer) => Ok(Some(peer)),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                    Err(_) => Err("accept"),
                }
            })?
            .ok_or("launch expired")?
        } else {
            listener.accept().map_err(|_| "accept")?
        };
        match incoming {
            (stream, addr) if addr.ip().is_loopback() => {
                if let Some(call) = receive(stream, setup) {
                    return Ok(call);
                }
            }
            _ => (),
        }
    }
}

fn send(mut channel: Connection, setup: &Setup, answer: Answer) {
    if let Ok(bytes) = answer.encode(setup.workspace) {
        // Delivery is not part of the disk decision. The client reports an
        // unknown outcome on a lost connection and can use commit.get.
        let _ = channel.send.send(&bytes);
    }
}

fn ready(disk: &Disk) -> Answer {
    match disk.binding() {
        Ok(base) => Answer::Ready(disk.point().as_bytes()[0], Box::new(base)),
        Err(_) => Answer::Unknown,
    }
}

fn serve(
    listener: TcpListener,
    setup: &Setup,
    path: &Path,
    scratch: &Path,
) -> Result<(), &'static str> {
    let until = Instant::now() + START;
    let (channel, Command::Mount) = next(&listener, setup, Some(until))? else {
        return Err("expected mount");
    };
    if Instant::now() >= until {
        return Err("launch expired");
    }
    listener.set_nonblocking(false).map_err(|_| "accept mode")?;
    let mut disk = match Disk::mount_identified(
        path,
        scratch,
        &setup.binding,
        setup.cursor,
        setup.branch,
        setup.writable,
        setup.workspace,
    ) {
        Ok(disk) => disk,
        Err(error) => {
            send(
                channel,
                setup,
                match error {
                    Failure::Failed("dispatcher start") | Failure::Unknown => Answer::Unknown,
                    Failure::Busy => Answer::Busy,
                    _ => Answer::Failed,
                },
            );
            return Err("mount");
        }
    };
    send(channel, setup, ready(&disk));
    let mut uncertain = false;
    loop {
        let (channel, call) = next(&listener, setup, None)?;
        let result = match call {
            Command::Status => ready(&disk),
            Command::Mount => Answer::Failed,
            _ if uncertain => Answer::Unknown,
            Command::Commit { .. } if !setup.writable => Answer::ReadOnly,
            Command::Commit {
                caller,
                message,
                attempt,
            } => {
                let Ok(base) = disk.binding() else {
                    send(channel, setup, Answer::Failed);
                    continue;
                };
                match disk.publish(caller, message, Some(attempt)) {
                    Ok(value) => Answer::Saved(value, base.branch.base_layer),
                    Err(Failure::Busy) => Answer::Busy,
                    Err(Failure::Conflict) => Answer::Conflict,
                    Err(Failure::Unknown) => {
                        uncertain = true;
                        Answer::Unknown
                    }
                    Err(Failure::Failed(_)) => Answer::Failed,
                }
            }
            Command::Unmount => match disk.close() {
                Ok(Some(held)) => {
                    disk = held;
                    Answer::Busy
                }
                Ok(None) => {
                    drop(listener);
                    send(channel, setup, Answer::Closed);
                    return Ok(());
                }
                Err(_) => {
                    send(channel, setup, Answer::Unknown);
                    return Err("release unconfirmed");
                }
            },
        };
        send(channel, setup, result);
    }
}

pub fn run() -> Result<(), &'static str> {
    let mut args = std::env::args_os().skip(2);
    let path = PathBuf::from(args.next().ok_or("missing Store")?);
    let scratch = std::env::current_dir().map_err(|_| "runtime")?;
    let input = io::stdin();
    let output = io::stdout();
    if input.is_terminal()
        || output.is_terminal()
        || args.next().is_some()
        || !path.is_absolute()
        || path.starts_with(&scratch)
    {
        return Err("controller setup");
    }
    let setup = Setup::read(input.lock()).map_err(|_| "invalid setup")?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| "listen")?;
    listener.set_nonblocking(true).map_err(|_| "accept mode")?;
    let port = listener.local_addr().map_err(|_| "port")?.port();
    let mut out = output.lock();
    out.write_all(layerfs_daemon::windows::BUILD.as_bytes())
        .and_then(|()| out.write_all(&port.to_be_bytes()))
        .and_then(|()| out.flush())
        .map_err(|_| "controller lost")?;
    drop(out);
    serve(listener, &setup, &path, &scratch)
}
