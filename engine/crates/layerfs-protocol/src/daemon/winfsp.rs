//! Windows disk control. A fresh authenticated connection carries one operation.
//! The drive and its session keys are per Workspace. No file bytes cross this wire.
use super::{
    caller_is_valid,
    history::{binding, boolean, history, outcome, put_binding, put_outcome},
    MAXIMUM_CALLER_BYTES,
};
use crate::{
    provision::install::ControlError,
    wire::{Reader, Writer},
};
use layerfs_history::{
    BranchId, BranchSnapshot, CommitAttempt, CommitOutcome, LayerId, WorkspaceId,
    MAXIMUM_MESSAGE_BYTES,
};
use std::io::{self, Read, Write};

type Result<T> = std::result::Result<T, ControlError>;
/// One complete record on either private disk pipe or the public channel.
pub const MAX_RECORD: usize = crate::wire::LIMIT;
const REQUEST: &[u8] = b"LFWQ\x02";
const RESPONSE: &[u8] = b"LFWR\x02";

/// Private service bootstrap, sent only on a dedicated pipe before admitting a mount.
pub struct Setup {
    /// One incarnation selected by control.
    pub workspace: WorkspaceId,
    /// Existing task Branch.
    pub branch: BranchId,
    /// Whether to admit mutations.
    pub writable: bool,
    /// Store binding.
    pub binding: [u8; 32],
    /// Store cursor key.
    pub cursor: [u8; 32],
    /// Single-disk responder key.
    pub private: [u8; 32],
    /// Expected initiator public key.
    pub peer: [u8; 32],
}

impl Setup {
    /// Write a single fixed-width setup.
    pub fn write(&self, mut pipe: impl Write) -> io::Result<()> {
        pipe.write_all(b"LFW2")?;
        pipe.write_all(self.workspace.as_slice())?;
        pipe.write_all(&self.branch.to_bytes())?;
        pipe.write_all(&[u8::from(self.writable)])?;
        for field in [&self.binding, &self.cursor, &self.private, &self.peer] {
            pipe.write_all(field)?;
        }
        pipe.flush()
    }
    /// Reject a foreign mode or identity before touching a Store.
    pub fn read(mut pipe: impl Read) -> io::Result<Self> {
        fn field<const N: usize>(pipe: &mut impl Read) -> io::Result<[u8; N]> {
            let mut bytes = [0; N];
            pipe.read_exact(&mut bytes)?;
            Ok(bytes)
        }
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        if field::<4>(&mut pipe)? != *b"LFW2" {
            return Err(invalid());
        }
        Ok(Self {
            workspace: WorkspaceId::from_authority(field(&mut pipe)?).map_err(|_| invalid())?,
            branch: BranchId::from_bytes(field(&mut pipe)?).map_err(|_| invalid())?,
            writable: match field(&mut pipe)? {
                [0] => false,
                [1] => true,
                _ => return Err(invalid()),
            },
            binding: field(&mut pipe)?,
            cursor: field(&mut pipe)?,
            private: field(&mut pipe)?,
            peer: field(&mut pipe)?,
        })
    }
}

/// The sole operations admitted on a local WinFsp service.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Attach only after sealing the controller credential.
    Mount,
    /// Read this disk's binding, without reloading a Branch.
    Status,
    /// Explicit publication with the caller's original lookup identity.
    Commit {
        /// One attempt, never replayed.
        attempt: CommitAttempt,
        /// The call's required attribution.
        caller: String,
        /// Optional message, including an explicitly empty one.
        message: Option<String>,
    },
    /// Terminal release, discarding unpublished changes.
    Unmount,
}

fn check_caller(caller: &str, message: Option<&str>) -> Result<()> {
    if !caller_is_valid(caller) || message.is_some_and(|s| s.len() > MAXIMUM_MESSAGE_BYTES) {
        return Err(ControlError("Commit caller or message"));
    }
    Ok(())
}

impl Command {
    /// Bind the request to the controller's original incarnation.
    pub fn encode(&self, id: WorkspaceId) -> Result<Vec<u8>> {
        let mut out = Writer::new(REQUEST);
        out.put(id.as_slice())?;
        match self {
            Self::Mount => out.byte(1)?,
            Self::Status => out.byte(2)?,
            Self::Commit {
                attempt,
                caller,
                message,
            } => {
                check_caller(caller, message.as_deref())?;
                out.byte(3)?;
                out.put(attempt.as_slice())?;
                out.blob(caller.as_bytes())?;
                out.byte(u8::from(message.is_some()))?;
                if let Some(text) = message {
                    out.blob(text.as_bytes())?;
                }
            }
            Self::Unmount => out.byte(4)?,
        }
        Ok(out.0)
    }
    /// Authenticate the connection separately before using this decoder.
    pub fn decode(bytes: &[u8], id: WorkspaceId) -> Result<Self> {
        let mut input = checked(bytes, REQUEST, id)?;
        let command = match input.byte()? {
            1 => Self::Mount,
            2 => Self::Status,
            3 => {
                let attempt = CommitAttempt::from_bytes(input.array()?);
                let caller = input.text(MAXIMUM_CALLER_BYTES)?;
                let message = boolean(&mut input)?
                    .then(|| input.text(MAXIMUM_MESSAGE_BYTES))
                    .transpose()?;
                check_caller(&caller, message.as_deref())?;
                Self::Commit {
                    attempt,
                    caller,
                    message,
                }
            }
            4 => Self::Unmount,
            _ => return Err(ControlError("disk operation")),
        };
        input.finish()?;
        Ok(command)
    }
}

fn checked<'a>(bytes: &'a [u8], magic: &[u8], id: WorkspaceId) -> Result<Reader<'a>> {
    let mut input = Reader::new(bytes, magic)?;
    if input.take(id.as_slice().len())? != id.as_slice() {
        return Err(ControlError("disk identity"));
    }
    Ok(input)
}

/// A kernel-ready drive, a publication, or a definite release or refusal.
#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    /// Drive letter and exact Workspace base.
    Ready(u8, Box<BranchSnapshot>),
    /// Published status. Only the supervisor can identify the disk process.
    Attached {
        /// The original drive letter.
        letter: u8,
        /// The current installed snapshot.
        base: Box<BranchSnapshot>,
        /// Actual owner of the WinFsp dispatcher, never a kill capability.
        pid: u32,
        /// A fresh disk bound to the same committed state after a confirmed exit.
        recovered: bool,
    },
    /// Original result with the base Layer for an unchanged fresh fork.
    Saved(CommitOutcome, LayerId),
    /// The kernel drive and both overlay files have been released.
    Closed,
    /// The original Workspace remains active.
    Busy,
    /// Writes were never enabled for this Workspace.
    ReadOnly,
    /// No new Commit, merge conflicts remain in the Workspace.
    Conflict,
    /// Publication or terminal custody is uncertain.
    Unknown,
    /// The requested operation failed before publication.
    Failed,
}

impl Answer {
    /// Encode the original decision using the daemon's shared history codec.
    pub fn encode(&self, id: WorkspaceId) -> Result<Vec<u8>> {
        let mut out = Writer::new(RESPONSE);
        out.put(id.as_slice())?;
        match self {
            Self::Ready(letter, base) => {
                out.byte(1)?;
                out.byte(*letter)?;
                put_binding(&mut out, base)?;
            }
            Self::Saved(value, base) => {
                out.byte(2)?;
                out.put(base.as_slice())?;
                put_outcome(&mut out, value)?;
            }
            Self::Closed => out.byte(3)?,
            Self::Busy => out.byte(4)?,
            Self::ReadOnly => out.byte(5)?,
            Self::Conflict => out.byte(6)?,
            Self::Unknown => out.byte(7)?,
            Self::Failed => out.byte(8)?,
            Self::Attached {
                letter,
                base,
                pid,
                recovered,
            } => {
                if *pid == 0 || !(b'C'..=b'Z').contains(letter) {
                    return Err(ControlError("disk owner"));
                }
                out.byte(9)?;
                out.byte(*letter)?;
                out.put(&pid.to_be_bytes())?;
                out.byte(u8::from(*recovered))?;
                put_binding(&mut out, base)?;
            }
        }
        Ok(out.0)
    }

    /// Refuse stale incarnations, malformed letters and trailing bytes.
    pub fn decode(bytes: &[u8], id: WorkspaceId) -> Result<Self> {
        let mut input = checked(bytes, RESPONSE, id)?;
        let result = match input.byte()? {
            1 => {
                let letter = input.byte()?;
                if !letter.is_ascii_uppercase() {
                    return Err(ControlError("drive letter"));
                }
                Self::Ready(letter, Box::new(binding(&mut input)?))
            }
            2 => {
                let base = history(LayerId::from_bytes(input.array()?))?;
                Self::Saved(outcome(&mut input)?, base)
            }
            3 => Self::Closed,
            4 => Self::Busy,
            5 => Self::ReadOnly,
            6 => Self::Conflict,
            7 => Self::Unknown,
            8 => Self::Failed,
            9 => {
                let letter = input.byte()?;
                let pid = u32::from_be_bytes(input.array()?);
                if pid == 0 || !(b'C'..=b'Z').contains(&letter) {
                    return Err(ControlError("disk owner"));
                }
                let recovered = boolean(&mut input)?;
                let base = Box::new(binding(&mut input)?);
                Self::Attached {
                    letter,
                    pid,
                    recovered,
                    base,
                }
            }
            _ => return Err(ControlError("disk result")),
        };
        input.finish()?;
        Ok(result)
    }
}
