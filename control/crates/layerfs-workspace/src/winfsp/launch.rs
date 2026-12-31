//! Select only the adjacent Windows service in the trusted installation.
//! No process search, shell, PID adoption or alternate filesystem route.
use super::{unavailable, Result};
use layerfs_home::secret::windows::ControllerRecords;
use layerfs_protocol::daemon::{winfsp::Setup, DaemonBuild};
use layerfs_store::backend::sqlite::MountSource;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, OnceLock},
    thread,
    time::Duration,
};

static ADDON: OnceLock<PathBuf> = OnceLock::new();

/// The Node loader supplies the actual addon path once at module load.
/// Never look for the companion next to an embedding application's runtime.
pub fn set_addon(path: &Path) -> bool {
    path.is_absolute()
        && path.extension().is_some_and(|e| e == "node")
        && ADDON.get_or_init(|| path.to_owned()) == path
}

pub(super) struct Image {
    path: PathBuf,
    bin: PathBuf,
    stamp: String,
    _pin: File,
    _dll: File,
}

fn pin(path: &Path) -> Result<File> {
    let missing =
        || unavailable("install the matching layerfs-service.exe and the x64 WinFsp runtime");
    let file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(0x0020_0000)
        .open(path)
        .map_err(|_| missing())?;
    let meta = file.metadata().map_err(|_| missing())?;
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
        return Err(missing());
    }
    Ok(file)
}

impl Image {
    pub(super) fn open() -> Result<Self> {
        let missing =
            || unavailable("the adjacent layerfs-service.exe does not match this Windows build");
        let app = match ADDON.get() {
            Some(module) => module.clone(),
            None => std::env::current_exe().map_err(|_| missing())?,
        };
        let path = app.with_file_name("layerfs-service.exe");
        let commit = option_env!("LAYERFS_BUILD_COMMIT").ok_or_else(missing)?;
        let state = match option_env!("LAYERFS_BUILD_DIRTY") {
            Some("true") => "dirty",
            Some("false") => "clean",
            _ => return Err(missing()),
        };
        let identity = format!("{commit}:{state}");
        if DaemonBuild::commit_of(&identity).is_none() {
            return Err(missing());
        }
        let stamp = format!("layerfs-winfsp-v3:{identity}");
        let mut file = pin(&path)?;
        // A compatibility check, not a substitute for a trusted installation.
        let mut buffer = [0; 32768];
        let mut carry = 0;
        loop {
            let n = file.read(&mut buffer[carry..]).map_err(|_| missing())?;
            if n == 0 {
                return Err(missing());
            }
            let end = carry + n;
            if buffer[..end]
                .windows(stamp.len())
                .any(|w| w == stamp.as_bytes())
            {
                break;
            }
            carry = end.min(stamp.len() - 1);
            buffer.copy_within(end - carry..end, 0);
        }
        let bin = PathBuf::from(
            std::env::var_os("ProgramFiles(x86)")
                .ok_or_else(|| unavailable("missing Windows ProgramFiles(x86)"))?,
        )
        .join(r"WinFsp\bin");
        if !bin.is_absolute() || bin.as_os_str().to_string_lossy().contains(';') {
            return Err(unavailable("invalid WinFsp installation path"));
        }
        let dll = pin(&bin.join("winfsp-x64.dll"))?;
        Ok(Self {
            path,
            stamp,
            bin,
            _pin: file,
            _dll: dll,
        })
    }

    /// A missing port or build echo occurs before the sole Mount request.
    /// The child expires without ever creating a disk if setup is abandoned.
    pub(super) fn start(
        &self,
        place: &ControllerRecords,
        source: &MountSource,
        setup: Setup,
    ) -> Result<(u32, u16)> {
        let failed =
            || unavailable("could not start the installed WinFsp service in this Windows session");
        let mut child = Command::new(&self.path)
            .arg("--winfsp-control")
            .arg(source.path())
            .current_dir(place.runtime())
            .env("PATH", &self.bin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000)
            .spawn()
            .map_err(|_| failed())?;
        let mut stdout = child.stdout.take().ok_or_else(failed)?;
        let input = child.stdin.take().ok_or_else(failed)?;
        let pid = child.id();
        let stamp = self.stamp.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("winfsp-ready".into())
            .spawn(move || {
                let ready = || -> io::Result<u16> {
                    setup.write(input)?;
                    let mut echo = vec![0; stamp.len()];
                    stdout.read_exact(&mut echo)?;
                    if echo != stamp.as_bytes() {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    let mut bytes = [0; 2];
                    stdout.read_exact(&mut bytes)?;
                    Ok(u16::from_be_bytes(bytes))
                };
                let _ = tx.send(ready());
            })
            .map_err(|_| failed())?;
        let port = rx
            .recv_timeout(Duration::from_secs(12))
            .map_err(|_| failed())?
            .map_err(|_| failed())?;
        if port == 0 || child.try_wait().map_err(|_| failed())?.is_some() {
            return Err(failed());
        }
        Ok((pid, port))
    }
}
