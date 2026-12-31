//! One ordered private pipe. A change marker is emitted before the first
//! writable handle or mutation escapes each idle Commit gate. It never
//! shares the authenticated socket and cannot be supplied by a client.
use layerfs_protocol::daemon::winfsp::MAX_RECORD;
use std::io::{self, Read, Write};

pub enum Frame {
    Changed(bool),
    Packet(Vec<u8>),
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

/// Two reserved lengths outside the nonempty control record range.
pub fn changed(dirty: bool) -> io::Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(&if dirty { 0u16 } else { u16::MAX }.to_be_bytes())?;
    out.flush()
}

pub fn send(mut out: impl Write, data: &[u8]) -> io::Result<()> {
    if data.is_empty() || data.len() > MAX_RECORD {
        return Err(invalid());
    }
    out.write_all(&(data.len() as u16).to_be_bytes())?;
    out.write_all(data)?;
    out.flush()
}

/// EOF is evidence only at the start of a frame. A partial marker,
/// unsupported size or torn decision cannot certify a clean shutdown.
pub fn next(mut stream: impl Read) -> io::Result<Option<Frame>> {
    let mut bytes = [0; 2];
    if stream.read(&mut bytes[..1])? == 0 {
        return Ok(None);
    }
    stream.read_exact(&mut bytes[1..])?;
    match u16::from_be_bytes(bytes) {
        0 => Ok(Some(Frame::Changed(true))),
        u16::MAX => Ok(Some(Frame::Changed(false))),
        len if usize::from(len) <= MAX_RECORD => {
            let mut data = vec![0; usize::from(len)];
            stream.read_exact(&mut data)?;
            Ok(Some(Frame::Packet(data)))
        }
        _ => Err(invalid()),
    }
}
