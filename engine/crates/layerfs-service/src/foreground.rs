//! Private stage-one control pipe. Setup is fixed-size. No key, credential,
//! or file payload is returned to the controller or printed on failure.
use layerfs_daemon::windows::{Disk, Failure, Publication};
use layerfs_history::{BranchId, CommitId};
use std::io::{self, IsTerminal, Read, Write};
use std::path::PathBuf;

fn stage(failure: Failure) -> &'static str {
    match failure {
        Failure::Failed(cause) => cause,
        Failure::Busy => "busy",
        Failure::Unknown => "unknown outcome",
        Failure::Conflict => "conflict",
    }
}

fn head(id: Option<CommitId>) -> String {
    id.map_or_else(|| "-".into(), |id| id.to_string())
}

fn reply(out: &mut impl Write, answer: &str) -> Result<(), &'static str> {
    writeln!(out, "{answer}")
        .and_then(|_| out.flush())
        .map_err(|_| "lost reply")
}

fn receive<const N: usize>(input: &mut impl Read) -> Result<[u8; N], &'static str> {
    let mut bytes = [0u8; N];
    input
        .read_exact(&mut bytes)
        .map_err(|_| "controller lost")?;
    Ok(bytes)
}

pub fn run() -> Result<(), &'static str> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--winfsp-stdio")) {
        return Err("expected --winfsp-stdio");
    }
    let path = PathBuf::from(args.next().ok_or("missing Store")?);
    let scratch = std::env::current_dir().map_err(|_| "directory")?;
    if args.next().is_some() || !path.is_absolute() || path.starts_with(&scratch) {
        return Err("invalid setup");
    }
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    if input.is_terminal() || output.is_terminal() || receive::<4>(&mut input)? != *b"LFW1" {
        return Err("invalid controller");
    }
    let writable = match receive::<1>(&mut input)? {
        [0] => false,
        [1] => true,
        _ => return Err("mode"),
    };
    let branch = BranchId::from_bytes(receive(&mut input)?).map_err(|_| "Branch")?;
    let binding = receive::<32>(&mut input)?;
    let cursor = receive::<32>(&mut input)?;
    let mut disk =
        Disk::mount(&path, &scratch, &binding, cursor, branch, writable).map_err(stage)?;
    let welcome = format!(
        "READY {} {} {}",
        std::process::id(),
        disk.point(),
        head(disk.head().map_err(stage)?)
    );
    reply(&mut output, &welcome)?;
    loop {
        match receive::<1>(&mut input)? {
            [b'C'] if writable => {
                let answer = match disk.commit() {
                    Ok(Publication::Committed(id)) => format!("COMMITTED {id}"),
                    Ok(Publication::Current(id)) => format!("CURRENT {}", head(id)),
                    Err(Failure::Busy) => "BUSY".into(),
                    Err(Failure::Conflict) => "CONFLICT".into(),
                    Err(Failure::Unknown) => return Err("Commit outcome unknown"),
                    Err(other) => return Err(stage(other)),
                };
                reply(&mut output, &answer)?;
            }
            [b'C'] => reply(&mut output, "READONLY")?,
            [b'U'] => match disk.close().map_err(stage)? {
                Some(held) => {
                    disk = held;
                    reply(&mut output, "BUSY")?;
                }
                None => return reply(&mut output, "CLOSED"),
            },
            _ => return Err("unknown operation"),
        }
    }
}
