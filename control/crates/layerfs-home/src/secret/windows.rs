//! A private NTFS directory holding a current-user Windows credential.
//! An unverified file never supplies a control endpoint or a capability.
use crate::{disk, json, names::is_workspace_id, reply::outcome::refused, secret::wipe};
use layerfs_os::{
    windows_credential,
    windows_store::{Directory, Record},
};
use layerfs_protocol::sdk::{SdkRefusal, SdkValue};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, SdkRefusal>;

fn invalid() -> SdkRefusal {
    refused(
        "InvalidInput",
        "expected the native host Workspace id returned by mount",
    )
}

fn unavailable() -> SdkRefusal {
    refused(
        "Unavailable",
        "cannot verify the private Windows controller record for this user and Home",
    )
}

fn private(error: io::Error) -> SdkRefusal {
    if error.kind() == io::ErrorKind::NotFound {
        refused(
            "NotFound",
            "no local Windows controller record for this Workspace",
        )
    } else {
        unavailable()
    }
}

/// Pinned controller records for one Windows Home and Workspace.
pub struct ControllerRecords {
    path: PathBuf,
    scope: String,
    _pin: Directory,
}

impl ControllerRecords {
    /// Create a new owner before launch. Never adopt an existing directory.
    pub fn create(home: &Path, id: &str) -> Result<Self> {
        Self::at(home, id, true)
    }

    /// Locate a previously recorded owner without creating any directories.
    pub fn open(home: &Path, id: &str) -> Result<Self> {
        Self::at(home, id, false)
    }

    /// The dedicated sibling directory owned by this launch.
    pub fn runtime(&self) -> PathBuf {
        self.path.join("runtime")
    }

    /// Create the unique private runtime and keep its verified chain pinned.
    pub fn create_runtime(&self) -> Result<Directory> {
        Directory::create(&self.runtime()).map_err(private)
    }
    /// Persist this credential before the first operation is admitted.
    pub fn save_client(&self, client: &SdkValue) -> Result<()> {
        self.save(CLIENT, client)
    }
    /// Return only an authenticated record.
    pub fn load(&self) -> Result<wipe::Guard> {
        self.read(CLIENT).map(|value| wipe::Guard::new(value, true))
    }

    fn at(home: &Path, id: &str, create: bool) -> Result<Self> {
        if !is_workspace_id(id) {
            return Err(invalid());
        }
        let root = home.parent().ok_or_else(unavailable)?;
        let _root = Directory::check(root).map_err(private)?;
        let _home = Directory::check(home).map_err(private)?;
        let file = disk::opened(home)?;
        if disk::root::home_in(root) != home || file.layout != disk::LAYOUT_VERSION {
            return Err(unavailable());
        }
        let parent = root.join("windows-winfsp");
        if create {
            match fs::create_dir(&parent) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err(unavailable()),
            }
        }
        let _parent = Directory::check(&parent).map_err(private)?;
        let path = parent.join(id);
        let pin = if create {
            Directory::create(&path)
        } else {
            Directory::check(&path)
        }
        .map_err(private)?;
        let scope = format!("winfsp-v1\0{}\0{id}\0", file.id);
        Ok(Self {
            path,
            scope,
            _pin: pin,
        })
    }

    fn save(&self, name: &str, data: &SdkValue) -> Result<()> {
        let path = self.path.join(name);
        let scope = format!("{}{name}", self.scope);
        let bytes = windows_credential::seal(json::print(data).into_bytes(), scope.as_bytes())
            .map_err(|_| unavailable())?;
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .custom_flags(0x0020_0000)
            .open(&path)
            .map_err(|_| unavailable())?;
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| unavailable())?;
        drop(file);
        let _held = Record::pin(&path).map_err(|_| unavailable())?;
        if fs::read(&path).map_err(|_| unavailable())? != bytes {
            return Err(unavailable());
        }
        Ok(())
    }

    fn read(&self, name: &str) -> Result<SdkValue> {
        let path = self.path.join(name);
        let _held = Record::pin(&path).map_err(private)?;
        // Only bounded offer, registration and control data go here.
        // Reject a substituted data file before allocating a buffer for it.
        if fs::metadata(&path).map_err(private)?.len() > 64 * 1024 {
            return Err(unavailable());
        }
        let scope = format!("{}{name}", self.scope);
        decode(fs::read(&path).map_err(private)?, &scope)
    }
}

fn decode(bytes: Vec<u8>, scope: &str) -> Result<SdkValue> {
    let data = windows_credential::open(bytes, scope.as_bytes()).map_err(|_| unavailable())?;
    let value = std::str::from_utf8(&data)
        .ok()
        .and_then(|text| json::parse(text).ok());
    wipe::bytes(data);
    value.ok_or_else(unavailable)
}

const CLIENT: &str = "client.dpapi";
