//! One service per disk. Read setup from one private pipe, acknowledge a
//! bound loopback port, then await the accredited controller's first Mount.
//! EOF before that operation must never leave a mounted drive behind.
use layerfs_protocol::{
    daemon::winfsp::{Answer, Command, Setup},
    duplex::{self, Connection},
};
use std::sync::atomic::{AtomicBool, Ordering};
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
pub(crate) fn next(
    listener: &TcpListener,
    setup: &Setup,
    deadline: Option<Instant>,
    generation: &AtomicBool,
) -> Result<(Connection, Command, bool), &'static str> {
    loop {
        if deadline.is_some_and(|until| Instant::now() >= until) {
            return Err("launch expired");
        }
        let incoming = if let Some(until) = deadline {
            layerfs_os::process::wait(until, Duration::from_millis(10), || {
                match listener.accept() {
                    Ok(peer) => Ok(Some(peer)),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock
                                | io::ErrorKind::ConnectionAborted
                                | io::ErrorKind::ConnectionReset
                        ) =>
                    {
                        Ok(None)
                    }
                    Err(_) => Err("accept"),
                }
            })?
            .ok_or("launch expired")?
        } else {
            match listener.accept() {
                Ok(peer) => peer,
                // A peer that reset before accept supplied no authenticated call.
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::ConnectionAborted | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    continue
                }
                Err(_) => return Err("accept"),
            }
        };
        match incoming {
            (stream, addr) if addr.ip().is_loopback() => {
                let epoch = generation.load(Ordering::Acquire);
                if let Some((channel, call)) = receive(stream, setup) {
                    return Ok((channel, call, epoch));
                }
            }
            _ => (),
        }
    }
}

pub(crate) fn send(mut channel: Connection, setup: &Setup, answer: Answer) -> bool {
    if let Ok(bytes) = answer.encode(setup.workspace) {
        // Delivery is not part of the disk decision. The client reports an
        // unknown outcome on a lost connection and can use commit.get.
        return channel.send.send(&bytes).is_ok();
    }
    false
}

fn serve(
    listener: TcpListener,
    setup: Setup,
    path: &Path,
    scratch: &Path,
) -> Result<(), &'static str> {
    let until = Instant::now() + START;
    let (channel, Command::Mount, _) =
        next(&listener, &setup, Some(until), &AtomicBool::new(false))?
    else {
        return Err("expected mount");
    };
    if Instant::now() >= until {
        return Err("launch expired");
    }
    listener.set_nonblocking(false).map_err(|_| "accept mode")?;
    crate::owner::serve(listener, setup, path, scratch, channel)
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
    serve(listener, setup, &path, &scratch)
}
