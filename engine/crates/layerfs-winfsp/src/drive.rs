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
/// Publication is one attempt, with no alternate on failure.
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
    /// repeat the exact DOS alias check before publication.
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

// Counted UTF-16 strings do not include a terminator. Both buffers stay
// in scope and unchanged until the synchronous create returns.
#[cfg(feature = "session-drive")]
fn counted(buffer: &mut [u16]) -> io::Result<crate::ffi::UNICODE_STRING> {
    let bytes =
        u16::try_from(std::mem::size_of_val(buffer)).map_err(|_| io::ErrorKind::InvalidInput)?;
    Ok(crate::ffi::UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: buffer.as_mut_ptr(),
    })
}

#[cfg(feature = "session-drive")]
impl DriveClaim {
    /// Attach this one validated WinFsp volume in the caller's local DOS
    /// namespace. The owning dispatcher keeps the sole non-inheritable handle.
    pub(crate) fn attach(&self, path: &str) -> io::Result<std::os::windows::io::OwnedHandle> {
        use crate::ffi;
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use std::ptr::null_mut;

        // start passes only the result of mapped_reads::volume on this disk.
        // The target never comes from an application path or an environment variable.
        let device = path
            .strip_prefix(r"\\?\GLOBALROOT")
            .ok_or(io::ErrorKind::InvalidData)?;
        let mut target: Vec<_> = device.encode_utf16().collect();
        let mut name: Vec<_> = format!(r"\??\{}", self.0.point()).encode_utf16().collect();
        let mut object = counted(&mut name)?;
        let destination = counted(&mut target)?;
        let mut attributes = ffi::OBJECT_ATTRIBUTES {
            Length: std::mem::size_of::<ffi::OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: null_mut(),
            ObjectName: &mut object,
            Attributes: 0x40, // OBJ_CASE_INSENSITIVE only. Never OPENIF or PERMANENT.
            SecurityDescriptor: null_mut(),
            SecurityQualityOfService: null_mut(),
        };

        // Check global names as well as local ones. The local create itself
        // is exclusive, even if two owners passed the earlier readiness check.
        self.0.check_unmapped()?;
        let mut raw = null_mut();
        const SYMBOLIC_LINK_QUERY: u32 = 1;
        // SAFETY: the counted names own their exact UTF-16 buffers across the
        // call, all input structures are initialized, and raw is an out slot.
        let status = unsafe {
            ffi::NtCreateSymbolicLinkObject(
                &mut raw,
                SYMBOLIC_LINK_QUERY,
                &mut attributes,
                &destination,
            )
        };
        if status < 0 || raw.is_null() {
            return Err(if status == 0xc000_0035_u32 as i32 {
                io::ErrorKind::AddrInUse.into()
            } else {
                io::Error::other(format!("session drive creation: {status:#x}"))
            });
        }
        // SAFETY: successful create transfers one owned kernel object handle.
        // Drop it even on an unexpected informational status or failed readback.
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        if status != 0 {
            return Err(io::ErrorKind::AddrInUse.into());
        }

        let point: Vec<_> = self
            .0
            .point()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let mut current = [0u16; 256];
        // SAFETY: terminated point and writable output size in UTF-16 units.
        let n = unsafe {
            ffi::QueryDosDeviceW(point.as_ptr(), current.as_mut_ptr(), current.len() as u32)
        } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n <= target.len()
            || n > current.len()
            || current[..target.len()] != target
            || current[target.len()..n].iter().any(|&u| u != 0)
            || crate::logical_drives() & self.0.bit() == 0
        {
            return Err(io::Error::other("unconfirmed session drive"));
        }
        Ok(handle)
    }
}
