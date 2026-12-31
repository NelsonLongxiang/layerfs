//! A mapped reader can close the last user handle before it unmaps.
//! WinFsp's purge on last Cleanup then precedes the final section release.
//! Ask the original volume for a metadata-only cleanup of those names once.
//! Only the driver's actual Close can release the visit, including on error.
use crate::services::DrainError;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::os::windows::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Pending(Mutex<BTreeMap<Arc<str>, usize>>);

/// The path is only a hint for a read-only cache operation. Descriptor
/// identity, lookup release and deletion authority never come from it.
pub(crate) struct Read {
    name: Arc<str>,
    pending: OnceLock<Arc<Pending>>,
}

impl Read {
    pub(crate) fn new(name: &str) -> Self {
        Self {
            name: Arc::from(name),
            pending: OnceLock::new(),
        }
    }

    pub(crate) fn cleanup(&self, list: &Arc<Pending>) {
        self.pending.get_or_init(|| {
            let mut names = list.0.lock().unwrap_or_else(|e| e.into_inner());
            *names.entry(self.name.clone()).or_default() += 1;
            list.clone()
        });
    }
}

impl Drop for Read {
    fn drop(&mut self) {
        if let Some(list) = self.pending.get() {
            let mut names = list.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(remaining) = names.get_mut(&self.name) {
                *remaining -= 1;
                if *remaining == 0 {
                    names.remove(&self.name);
                }
            }
        }
    }
}

/// Accept the local disk's own NT volume name, never a drive-letter alias.
pub(crate) fn volume(raw: &[u16]) -> Option<String> {
    let end = raw.iter().position(|&u| u == 0)?;
    let name = String::from_utf16(&raw[..end]).ok()?;
    let id = name.strip_prefix(r"\Device\Volume{")?.strip_suffix('}')?;
    let mut parts = id.split('-');
    for size in [8, 4, 4, 4, 12] {
        let part = parts.next()?;
        if part.len() != size || !part.bytes().all(|v| v.is_ascii_hexdigit()) {
            return None;
        }
    }
    parts
        .next()
        .is_none()
        .then(|| format!(r"\\?\GLOBALROOT{name}"))
}

fn local_file(name: &str) -> bool {
    name.strip_prefix('\\').is_some_and(|suffix| {
        !suffix.contains(['/', ':', '\0'])
            && suffix.split('\\').all(|p| !matches!(p, "" | "." | ".."))
    })
}

impl Pending {
    pub(crate) fn drain(
        &self,
        volume: Option<&str>,
        within: Duration,
    ) -> Result<Duration, DrainError> {
        let Some(volume) = volume.filter(|_| !within.is_zero()) else {
            return Ok(within);
        };
        let start = Instant::now();
        // Opening the device reenters WinFsp. Hold neither this lock nor the
        // admission lock while the dispatcher processes an attribute request.
        let names: Vec<_> = self
            .0
            .lock()
            .map_err(|_| DrainError::Retained)?
            .keys()
            .cloned()
            .collect();
        for name in names {
            if start.elapsed() >= within {
                return Err(DrainError::Busy);
            }
            if !local_file(&name)
                || !self
                    .0
                    .lock()
                    .map_err(|_| DrainError::Retained)?
                    .contains_key(&name)
            {
                continue;
            }
            // FILE_READ_ATTRIBUTES, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT.
            // A missing name (e.g. a rename) cannot retire an old descriptor.
            // Any surviving owner still blocks the original admission gate.
            let probe = OpenOptions::new()
                .access_mode(0x80)
                .share_mode(7)
                .custom_flags(0x0020_0000)
                .open(format!("{volume}{name}"));
            if probe.is_err() {
                // A failed hint authorizes nothing. Leave all outstanding
                // ownership to the normal Close gate and do no further I/O.
                break;
            }
        }
        within.checked_sub(start.elapsed()).ok_or(DrainError::Busy)
    }
}
