//! One Windows drive-letter choice. A snapshot never reserves a DOS name.
use std::io;
use std::sync::atomic::{AtomicU32, Ordering};

static CLAIMS: AtomicU32 = AtomicU32::new(0);

/// A canonical WinFsp point and the corresponding absolute path for file I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DriveLetter(u8);

impl DriveLetter {
    /// A zero mask is a failed GetLogicalDrives, even on an otherwise idle host.
    pub fn from_snapshot(assigned: u32) -> io::Result<Self> {
        if assigned == 0 {
            return Err(io::Error::other("GetLogicalDrives failed"));
        }
        (b'C'..=b'Z')
            .rev()
            .find(|letter| assigned & (1 << (letter - b'A')) == 0)
            .map(Self)
            .ok_or_else(|| io::Error::new(io::ErrorKind::AddrInUse, "no free drive letter"))
    }

    /// Reuse exactly the original letter, including when a higher one is free.
    pub fn original(letter: u8) -> io::Result<Self> {
        if (b'C'..=b'Z').contains(&letter) {
            Ok(Self(letter))
        } else {
            Err(io::ErrorKind::InvalidInput.into())
        }
    }

    pub fn point(self) -> String {
        format!("{}:", char::from(self.0))
    }

    pub fn root(self) -> String {
        format!("{}:\\", char::from(self.0))
    }

    fn bit(self) -> u32 {
        1 << (self.0 - b'A')
    }

    /// Probe only this exact name, including DOS aliases outside the drive mask.
    /// No need to inspect the target string. Even a longer target means occupied.
    pub fn check_unmapped(self) -> io::Result<()> {
        let name = [u16::from(self.0), u16::from(b':'), 0];
        let mut buf = [0u16; 2];
        // SAFETY: name is terminated, and the output count is in UTF-16 units.
        let n = unsafe {
            crate::ffi::QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
        };
        if n == 0 {
            let error = io::Error::last_os_error();
            match error.raw_os_error() {
                Some(2) => return Ok(()), // ERROR_FILE_NOT_FOUND
                Some(122) => {}           // ERROR_INSUFFICIENT_BUFFER
                _ => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            format!("{} is mapped", self.point()),
        ))
    }
}

/// A process-local claim held through dispatcher shutdown and point removal.
/// SetMountPoint remains the actual attempt, with no alternate on failure.
#[derive(Debug)]
pub struct DriveClaim(DriveLetter);

impl DriveClaim {
    pub fn acquire() -> io::Result<Self> {
        let mask = crate::logical_drives();
        if mask == 0 {
            return Err(io::Error::last_os_error());
        }
        let letter = DriveLetter::from_snapshot(mask | CLAIMS.load(Ordering::Acquire))?;
        Self::claim(letter)
    }

    /// The readiness check never reserves a name. Make one claim and
    /// repeat the exact DOS alias check before SetMountPoint.
    pub fn original(letter: DriveLetter) -> io::Result<Self> {
        let mask = crate::logical_drives();
        if mask == 0 {
            return Err(io::Error::last_os_error());
        }
        if mask & letter.bit() != 0 {
            return Err(io::ErrorKind::AddrInUse.into());
        }
        Self::claim(letter)
    }

    fn claim(letter: DriveLetter) -> io::Result<Self> {
        if CLAIMS.fetch_or(letter.bit(), Ordering::AcqRel) & letter.bit() != 0 {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "drive letter claimed",
            ));
        }
        let claim = Self(letter);
        letter.check_unmapped()?;
        Ok(claim)
    }

    pub fn letter(&self) -> DriveLetter {
        self.0
    }
}

impl Drop for DriveClaim {
    fn drop(&mut self) {
        CLAIMS.fetch_and(!self.0.bit(), Ordering::Release);
    }
}
