//! The real Windows client here is std::fs. These tests require a provisioned
//! x64 host with WinFsp and a new private directory on local NTFS.
#![cfg(windows)]

#[path = "winfsp_native/live_attributes.rs"]
mod attributes;
#[path = "winfsp_native/git.rs"]
mod git;
#[path = "winfsp_native/guard.rs"]
mod guard;

use layerfs_history::{BranchId, HistoryCatalogConfig, HistoryName, LayerStackId};
use layerfs_persistence::{PersistenceConfig, SqlitePersistenceProfile, StoreSelection};
use layerfs_project::{
    store::{AddRequest, CreateRequest, ProjectApi},
    CommandUser, InitCounters,
};
use layerfs_storage::StoragePolicy;
use layerfs_telemetry::timer::Timing;
use std::{
    fs::{self, File},
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

struct Fixture {
    root: PathBuf,
    source: PathBuf,
    path: PathBuf,
    branch: BranchId,
    binding: [u8; 32],
    cursor: [u8; 32],
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    layerfs_os::random::fill(&mut bytes).unwrap();
    bytes
}

impl Fixture {
    fn create(name: &str, files: usize) -> Self {
        Self::with_files(name, files, |_| {})
    }
    fn with_files(name: &str, files: usize, prepare: impl FnOnce(&std::path::Path)) -> Self {
        let base = PathBuf::from(std::env::var_os("LAYERFS_TEST_NTFS_ROOT").unwrap());
        assert!(base.is_absolute());
        let root = base.join(name);
        fs::create_dir(&root).unwrap();
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        let data = root.join("data");
        fs::create_dir(&data).unwrap();
        let path = data.join("store.sqlite");
        fs::write(source.join("note.txt"), b"imported").unwrap();
        if name == "guard" {
            fs::write(source.join("other.txt"), b"other").unwrap();
            fs::write(source.join("third.txt"), b"third").unwrap();
        }
        fs::create_dir(source.join("nested")).unwrap();
        for i in 0..files {
            fs::write(source.join(format!("nested/{i:04}.bin")), i.to_le_bytes()).unwrap();
        }
        prepare(&source);
        let binding = random();
        let cursor = random();
        let branch = BranchId::from_authority(random());
        let catalog = HistoryCatalogConfig {
            binding_key: binding.to_vec(),
            cursor_key: cursor,
            incarnation: 1,
        };
        let api = ProjectApi::new();
        let selection = || {
            StoreSelection::Sqlite(
                PersistenceConfig::sqlite(&path)
                    .with_sqlite_profile(SqlitePersistenceProfile::Normal),
            )
        };
        let sealed = api
            .create_store(CreateRequest {
                store: selection(),
                policy: StoragePolicy::frozen_default(),
                catalog,
            })
            .unwrap();
        assert_eq!(sealed.profile, SqlitePersistenceProfile::Normal);
        assert_eq!(sealed.path, path);
        let req = AddRequest {
            store: selection(),
            source: source.clone(),
            binding: binding.to_vec(),
            cursor_key: cursor,
            stack: LayerStackId::from_authority(random()),
            stack_name: HistoryName::new("winfsp").unwrap(),
            branch,
            branch_name: HistoryName::new("main").unwrap(),
            scope_seed: random(),
            commands: CommandUser::default(),
            deadline: Instant::now() + Duration::from_secs(25),
        };
        let counters = Arc::new(InitCounters::new());
        let added = Timing::disabled("windows.init", |timer| {
            api.add_project(req, timer, counters.clone())
        })
        .0
        .map_err(|e| e.error)
        .unwrap();
        assert_eq!(added.branch.branch.id, branch);
        println!(
            "IMPORT normal wal files={} sqlite={}",
            counters.read().files,
            added.sqlite_version
        );
        Self {
            root,
            source,
            path,
            branch,
            binding,
            cursor,
        }
    }

    fn start(&self, name: &str, writable: bool) -> Client {
        let scratch = self.root.join(name);
        fs::create_dir(&scratch).unwrap();
        let binary = std::env::current_exe().unwrap();
        let service =
            if binary.parent().and_then(|p| p.file_name()) == Some(std::ffi::OsStr::new("deps")) {
                PathBuf::from(env!("CARGO_BIN_EXE_layerfs-service"))
            } else {
                binary.with_file_name("layerfs-service.exe")
            };
        let mut child = Command::new(service)
            .arg("--winfsp-stdio")
            .arg(&self.path)
            .current_dir(&scratch)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let (tx, lines) = mpsc::channel();
        let stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if tx.send(line.unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut client = Client {
            child,
            lines,
            reader: Some(reader),
            root: PathBuf::new(),
            scratch,
            head: String::new(),
        };
        let mut setup = Vec::from(*b"LFW1");
        setup.push(u8::from(writable));
        setup.extend_from_slice(self.branch.as_slice());
        setup.extend_from_slice(&self.binding);
        setup.extend_from_slice(&self.cursor);
        let ready = client.send(&setup);
        let fields: Vec<_> = ready.split_whitespace().collect();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0], "READY");
        assert_eq!(fields[1], client.child.id().to_string());
        assert_eq!(fields[2].len(), 2);
        assert!(fields[2].as_bytes()[0].is_ascii_uppercase() && fields[2].ends_with(':'));
        client.root = PathBuf::from(format!("{}\\", fields[2]));
        client.head = fields[3].to_owned();
        assert!(client.root.is_dir());
        assert!(client.scratch.join("1.sqlite").is_file());
        client
    }
}

struct Client {
    child: Child,
    lines: mpsc::Receiver<String>,
    reader: Option<std::thread::JoinHandle<()>>,
    root: PathBuf,
    scratch: PathBuf,
    head: String,
}

impl Client {
    fn send(&mut self, bytes: &[u8]) -> String {
        let pipe = self.child.stdin.as_mut().unwrap();
        pipe.write_all(bytes).unwrap();
        pipe.flush().unwrap();
        let line = self.lines.recv_timeout(Duration::from_secs(22)).unwrap();
        println!("{line}");
        line
    }
    fn close(mut self) {
        assert_eq!(self.send(b"U"), "CLOSED");
        self.exited(true);
        assert!(fs::read_dir(&self.scratch).unwrap().next().is_none());
        println!("RELEASED drive and both overlay files");
    }

    fn exited(&mut self, success: bool) {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert_eq!(status.success(), success);
                break;
            }
            assert!(Instant::now() < until, "service did not exit");
            std::thread::sleep(Duration::from_millis(10));
        }
        self.reader.take().unwrap().join().unwrap();
        assert!(!self.root.try_exists().unwrap());
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.child.stdin.take();
        if self.child.try_wait().is_ok_and(|s| s.is_none()) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn verify_tree(client: &Client, files: usize, note: &[u8]) {
    assert_eq!(fs::read(client.root.join("note.txt")).unwrap(), note);
    let entries = fs::read_dir(client.root.join("nested")).unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for entry in entries {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        let i: usize = name.strip_suffix(".bin").unwrap().parse().unwrap();
        assert!(i < files && seen.insert(i));
        assert_eq!(name, format!("{i:04}.bin"));
        assert_eq!(fs::read(entry.path()).unwrap(), i.to_le_bytes());
    }
    assert_eq!(seen.len(), files);
    println!("READBACK {} imported files", files + 1);
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn readonly() {
    let fixture = Fixture::create("readonly", 5);
    let mut client = fixture.start("ro", false);
    verify_tree(&client, 5, b"imported");
    assert_eq!(fs::read_dir(&client.root).unwrap().count(), 2);
    assert!(fs::write(client.root.join("new"), b"denied").is_err());
    assert!(fs::rename(client.root.join("note.txt"), client.root.join("moved")).is_err());
    assert!(fs::remove_file(client.root.join("note.txt")).is_err());
    assert_eq!(client.send(b"C"), "READONLY");
    verify_tree(&client, 5, b"imported");
    client.close();
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn writable_names() {
    let fixture = Fixture::create("names", 2);
    let client = fixture.start("rw", true);
    let disk = &client.root;
    fs::create_dir(disk.join("from")).unwrap();
    fs::write(disk.join("from/before.txt"), b"before").unwrap();
    fs::write(disk.join("from/before.txt"), b"now").unwrap();
    fs::rename(disk.join("from/before.txt"), disk.join("from/改名.txt")).unwrap();
    assert!(!disk.join("from/before.txt").try_exists().unwrap());
    assert_eq!(fs::read(disk.join("from/改名.txt")).unwrap(), b"now");
    fs::rename(disk.join("from"), disk.join("after")).unwrap();
    assert!(fs::remove_dir(disk.join("after")).is_err());
    fs::rename(disk.join("after/改名.txt"), disk.join("moved.txt")).unwrap();
    assert_eq!(fs::read(disk.join("moved.txt")).unwrap(), b"now");
    fs::remove_dir(disk.join("after")).unwrap();
    fs::write(disk.join("target.txt"), b"replace").unwrap();
    fs::rename(disk.join("moved.txt"), disk.join("target.txt")).unwrap();
    assert_eq!(fs::read(disk.join("target.txt")).unwrap(), b"now");
    fs::remove_file(disk.join("target.txt")).unwrap();
    assert!(!disk.join("target.txt").try_exists().unwrap());
    println!("NAMES create truncate rename unicode directory move replace delete");
    client.close();
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn commit_restart() {
    let fixture = Fixture::create("commit", 520);
    let mut client = fixture.start("write", true);
    let pid = client.child.id();
    verify_tree(&client, 520, b"imported");
    let body: Vec<u8> = (0..70_169).map(|i| (i % 251) as u8).collect();
    let disk = client.root.clone();
    fs::write(disk.join("note.txt"), b"new").unwrap();
    fs::create_dir(disk.join("stage")).unwrap();
    fs::write(disk.join("stage/data.old"), &body).unwrap();
    fs::rename(disk.join("stage/data.old"), disk.join("stage/data.bin")).unwrap();
    fs::rename(disk.join("stage"), disk.join("saved")).unwrap();
    fs::write(disk.join("deleted.txt"), b"not present").unwrap();
    fs::remove_file(disk.join("deleted.txt")).unwrap();
    let id = client
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    assert_ne!(id, client.head);
    assert_eq!(fs::read(disk.join("saved/data.bin")).unwrap(), body);
    assert_eq!(client.send(b"C"), format!("CURRENT {id}"));
    fs::write(disk.join("uncommitted.txt"), b"must not publish").unwrap();
    client.close();
    let read = fixture.start("reopen", false);
    assert_ne!(read.child.id(), pid);
    assert_eq!(read.head, id);
    verify_tree(&read, 520, b"new");
    assert_eq!(fs::read(read.root.join("saved/data.bin")).unwrap(), body);
    for missing in ["stage", "saved/data.old", "deleted.txt", "uncommitted.txt"] {
        assert!(!read.root.join(missing).try_exists().unwrap(), "{missing}");
    }
    assert_eq!(fs::read_dir(&read.root).unwrap().count(), 3);
    assert_eq!(fs::read_dir(read.root.join("saved")).unwrap().count(), 1);
    assert_eq!(
        fs::read(fixture.source.join("note.txt")).unwrap(),
        b"imported"
    );
    println!("RESTORED 70169 bytes + rename + delete, uncommitted absent");
    read.close();
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn live_writer() {
    let fixture = Fixture::create("held", 1);
    let mut client = fixture.start("first", true);
    let mut file = File::create(client.root.join("open.bin")).unwrap();
    file.write_all(b"held").unwrap();
    assert_eq!(client.send(b"C"), "BUSY");
    assert_eq!(client.send(b"U"), "BUSY");
    assert!(client.scratch.join("1.sqlite").is_file());
    file.write_all(b" after busy").unwrap();
    drop(file);
    let id = client
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    client.close();
    let read = fixture.start("second", false);
    assert_eq!(read.head, id);
    assert_eq!(
        fs::read(read.root.join("open.bin")).unwrap(),
        b"held after busy"
    );
    read.close();
}

#[test]
#[ignore = "requires WinFsp, private NTFS and the adjacent Shell test client"]
fn ordinary_path() {
    let fixture = Fixture::create("ordinary", 3);
    let mut client = fixture.start("serve", true);
    let disk = client.root.clone();
    fs::create_dir(disk.join("shell-before")).unwrap();
    fs::write(disk.join("shell-before/from.txt"), b"shell").unwrap();
    let helper = std::env::current_exe()
        .unwrap()
        .with_file_name("winfsp-shell.exe");
    let status = Command::new(helper)
        .arg(&disk)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "stock Shell client {status:?}");
    let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let status = Command::new(powershell)
        .args([
            "-NoLogo",
            "-NonInteractive",
            "-NoProfile",
            "-Command",
            r#"$ErrorActionPreference='Stop'
              Rename-Item -LiteralPath (Join-Path $env:TEST_DISK 'note.txt') -NewName 'by-ps.txt'
              Rename-Item -LiteralPath (Join-Path $env:TEST_DISK 'nested') -NewName 'folder'"#,
        ])
        .env("TEST_DISK", &disk)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "Rename-Item {status:?}");
    fs::remove_file(disk.join("folder/0001.bin")).unwrap();
    let verify = |client: &Client| {
        let root = &client.root;
        assert_eq!(fs::read(root.join("by-ps.txt")).unwrap(), b"imported");
        assert_eq!(
            fs::read(root.join("shell-after/after-改.txt")).unwrap(),
            b"shell"
        );
        assert_eq!(
            fs::read(root.join("folder/0002.bin")).unwrap(),
            2usize.to_le_bytes()
        );
        assert_eq!(fs::read_dir(root.join("folder")).unwrap().count(), 2);
        for missing in [
            "shell-before",
            "shell-after/from.txt",
            "note.txt",
            "nested",
            "folder/0001.bin",
        ] {
            assert!(!root.join(missing).try_exists().unwrap(), "{missing}");
        }
    };
    verify(&client);
    let id = client
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    client.close();
    let reopened = fixture.start("remount", false);
    assert_eq!(id, reopened.head);
    verify(&reopened);
    assert_eq!(
        fs::read(fixture.source.join("nested/0001.bin")).unwrap(),
        1usize.to_le_bytes()
    );
    println!("SHELL and Rename-Item, imported deletion survived Commit");
    reopened.close();
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn further_commit() {
    use std::io::{Seek, SeekFrom};
    let fixture = Fixture::create("more", 4);
    let mut client = fixture.start("working", true);
    let path = client.root.join("note.txt");
    let mut expect = b"imported".to_vec();
    let tail: Vec<u8> = (0..1_052_173).map(|i| (i % 233) as u8).collect();
    {
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(&tail).unwrap();
        expect.extend_from_slice(&tail);
    }
    assert_eq!(fs::read(&path).unwrap(), expect);
    let first = client
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    assert_eq!(fs::read(&path).unwrap(), expect);
    {
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_len(5001).unwrap();
        expect.truncate(5001);
        file.seek(SeekFrom::Start(65537)).unwrap();
        file.write_all(b"published").unwrap();
        expect.resize(65537, 0);
        expect.extend_from_slice(b"published");
    }
    assert_eq!(fs::read(&path).unwrap(), expect);
    let second = client
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    assert_ne!(first, second);
    assert_eq!(client.send(b"C"), format!("CURRENT {second}"));
    client.close();
    let reopened = fixture.start("remount", false);
    assert_eq!(reopened.head, second);
    assert_eq!(fs::read(reopened.root.join("note.txt")).unwrap(), expect);
    println!("MULTI append, short truncate, sparse gap and two distinct Commits");
    reopened.close();
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn mapped_view() {
    let fixture = Fixture::create("mapped", 1);
    let mut client = fixture.start("writing", true);
    let path = client.root.join("mapped.bin");
    let mut expect = vec![0x3cu8; 65539];
    fs::write(&path, &expect).unwrap();
    let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let status=Command::new(powershell)
        .args(["-NoLogo","-NonInteractive","-NoProfile","-Command",
            r#"$ErrorActionPreference='Stop'
              $map=[System.IO.MemoryMappedFiles.MemoryMappedFile]::CreateFromFile($env:TEST_FILE,[System.IO.FileMode]::Open)
              try {
                 $view=$map.CreateViewAccessor()
                 try {
                     $view.Write(65538, [byte]0x75)
                     $view.Write(4096, [byte]0x53)
                     $view.Flush()
                 } finally { $view.Dispose() }
              } finally { $map.Dispose() }"#])
        .env("TEST_FILE",&path).stdin(Stdio::null()).status().unwrap();
    assert!(status.success(), "mapped writer {status:?}");
    expect[65538] = 0x75;
    expect[4096] = 0x53;
    let verify = |client: &Client| {
        let actual = fs::read(client.root.join("mapped.bin")).unwrap();
        assert_eq!(actual.len(), expect.len());
        assert_eq!(actual.iter().zip(&expect).position(|(a, b)| a != b), None);
    };
    verify(&client);
    let id = client
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    client.close();
    let reopened = fixture.start("verify", false);
    assert_eq!(reopened.head, id);
    verify(&reopened);
    println!("MAPPED last partial page persisted without extending EOF");
    reopened.close();
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn early_eof() {
    let fixture = Fixture::create("disconnected", 1);
    let mut client = fixture.start("original", true);
    let path = client.root.join("note.txt");
    fs::write(&path, b"published").unwrap();
    let id = client
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    fs::write(&path, b"after commit").unwrap();
    client.child.stdin.take();
    client.exited(false);
    for name in ["1.sqlite", "2.sqlite"] {
        assert!(client.scratch.join(name).is_file());
    }
    let next = fixture.start("independent", false);
    assert_eq!(next.head, id);
    assert_eq!(fs::read(next.root.join("note.txt")).unwrap(), b"published");
    next.close();
    println!("LOST controller, disk gone, original files retained, no implicit Commit");
}

#[test]
#[ignore = "requires two free letters, private local NTFS and WinFsp"]
fn two_drives() {
    let first = Fixture::create("a", 2);
    let second = Fixture::create("b", 1);
    let a = first.start("rw", true);
    let mut b = second.start("rw", true);
    assert_ne!(a.root, b.root);
    assert_ne!(a.child.id(), b.child.id());
    fs::write(a.root.join("note.txt"), b"A").unwrap();
    assert_eq!(fs::read(b.root.join("note.txt")).unwrap(), b"imported");
    fs::write(b.root.join("note.txt"), b"B").unwrap();
    assert_eq!(fs::read(a.root.join("note.txt")).unwrap(), b"A");
    a.close();
    assert_eq!(fs::read(b.root.join("note.txt")).unwrap(), b"B");
    let saved = b.send(b"C").strip_prefix("COMMITTED ").unwrap().to_owned();
    b.close();
    let x = first.start("reopen", false);
    let y = second.start("reopen", false);
    assert_ne!(x.root, y.root);
    assert_eq!(y.head, saved);
    verify_tree(&x, 2, b"imported");
    verify_tree(&y, 1, b"B");
    y.close();
    x.close();
    println!("TWO independent Stores, separate letters, both release orders");
}

// The public cleanup observation now reports physical absence. Windows still
// checks the live Overlay before authorizing its own checked file retirement.
#[test]
#[ignore = "requires an isolated private NTFS test directory"]
fn retirement_requires_last_owner() {
    use layerfs_os::windows_store::WorkspaceSlot;
    use layerfs_overlay::{Overlay, ProfileConfig};
    let base = PathBuf::from(std::env::var_os("LAYERFS_TEST_NTFS_ROOT").unwrap());
    assert!(base.is_absolute());
    let root = base.join("retirement");
    fs::create_dir(&root).unwrap();
    for n in 1..=3 {
        let path = root.join(format!("{n}.sqlite"));
        let slot = WorkspaceSlot::prepare(&path, n).unwrap();
        let db = Overlay::create(&path, ProfileConfig::default()).unwrap();
        let file = slot.bind().unwrap();
        assert!(db.ready_for_file_close().is_err());
        db.open_workspace([7; 32]).unwrap();
        assert!(!db.ready_for_file_close().unwrap());
        match n {
            1 => {
                let mount = db.create_kernel_mount_named(1, true).unwrap();
                db.close().unwrap();
                assert!(!db.ready_for_file_close().unwrap());
                db.revoke_kernel_mount(mount).unwrap();
            }
            2 => {
                let source = db.acquire_base_source(2).unwrap();
                db.close().unwrap();
                assert!(!db.ready_for_file_close().unwrap());
                db.release_base_source(source).unwrap();
            }
            _ => {
                let request = db.acquire_operation(3).unwrap();
                db.close().unwrap();
                assert!(!db.ready_for_file_close().unwrap());
                db.release_operation(request).unwrap();
            }
        }
        assert!(db.ready_for_file_close().unwrap());
        assert!(path.is_file());
        db.close_database().unwrap();
        assert!(path.is_file());
        file.remove_after_close().unwrap();
        assert!(!path.try_exists().unwrap());
    }
    assert!(fs::read_dir(&root).unwrap().next().is_none());
}

/// Cross both the engine window and many Windows buffers with mixed
/// UTF-16 lengths. A deleted run may span entire intermediate windows.
#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn directory_windows() {
    use std::collections::BTreeMap;
    use std::path::Path;

    fn check(root: &Path, expected: &BTreeMap<String, Vec<u8>>) {
        let mut seen = BTreeMap::new();
        for entry in fs::read_dir(root.join("nested")).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let data = &expected[&name];
            assert!(entry.file_type().unwrap().is_file());
            assert_eq!(entry.metadata().unwrap().len(), data.len() as u64);
            let content = fs::read(entry.path()).unwrap();
            assert_eq!(&content, data);
            assert!(seen.insert(name, content).is_none());
        }
        assert_eq!(&seen, expected);
        assert!(fs::read_dir(root.join("empty")).unwrap().next().is_none());
    }

    let name = |i: usize| format!("{i:04}-{}", "界🪟".repeat(i % 19));
    let mut expected = BTreeMap::new();
    let fixture = Fixture::with_files("windows", 0, |source| {
        fs::create_dir(source.join("empty")).unwrap();
        for i in 0..1057 {
            let key = name(i);
            let data = vec![(i % 251) as u8; i % 37];
            fs::write(source.join("nested").join(&key), &data).unwrap();
            expected.insert(key, data);
        }
    });
    let mut disk = fixture.start("writer", true);
    check(&disk.root, &expected);
    let path = disk.root.join("nested");
    // Keep the enumeration open across a completed write. The target
    // lives well past the first Windows buffer in the same engine page.
    let mut partial = fs::read_dir(&path).unwrap();
    let first = partial.next().unwrap().unwrap();
    let target = name(950);
    assert_ne!(first.file_name().to_str().unwrap(), target);
    let changed = vec![7; 761];
    fs::write(path.join(&target), &changed).unwrap();
    expected.insert(target.clone(), changed);
    let mut hits = 0;
    for entry in partial {
        let entry = entry.unwrap();
        if entry.file_name().to_str().unwrap() == target {
            assert_eq!(entry.metadata().unwrap().len(), 761);
            hits += 1;
        }
    }
    assert_eq!(hits, 1);
    println!("WINDOWS live continuation saw the new length");
    for i in 200..360 {
        let key = name(i);
        fs::remove_file(path.join(&key)).unwrap();
        assert!(expected.remove(&key).is_some());
    }
    let key = name(277);
    fs::write(path.join(&key), b"replaced").unwrap();
    expected.insert(key, b"replaced".to_vec());
    fs::rename(path.join(name(700)), path.join("end")).unwrap();
    let moved = expected.remove(&name(700)).unwrap();
    expected.insert("end".to_owned(), moved);
    check(&disk.root, &expected);
    let id = disk
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    disk.close();
    let reopened = fixture.start("reopen", false);
    assert_eq!(reopened.head, id);
    check(&reopened.root, &expected);
    reopened.close();
    println!("WINDOWS 1057 entries, 160 removed, reused name, rename, commit, reopen");
}

fn check_test_letter(root: &std::path::Path, state: &str) {
    let name = root.to_str().unwrap();
    assert!(name.len() == 3 && name.ends_with(":\\"));
    let probe = PathBuf::from(std::env::var_os("LAYERFS_TEST_DRIVE_PROBE").unwrap());
    assert!(probe.is_absolute());
    let check = Command::new(probe)
        .args([
            "--ignored",
            "--exact",
            "observe_claimed_letter",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("LAYERFS_TEST_LETTER", &name[..1])
        .env("LAYERFS_TEST_STATE", state)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let output = String::from_utf8(check.stdout).unwrap();
    assert!(
        check.status.success() && output.contains("1 passed"),
        "{output}"
    );
    assert!(output.contains(if state == "live" {
        "competing-claim=refused"
    } else {
        "exact-letter-free=true"
    }));
    println!("{output}");
}

#[test]
#[ignore = "isolated NTFS, ordinary logon, WinFsp and the drive test executable"]
fn temporary_drive_owner_exit() {
    let fixture = Fixture::create("owner-exit", 3);
    let mut owner = fixture.start("only-child", true);
    let root = owner.root.clone();
    check_test_letter(&root, "live");
    fs::write(root.join("note.txt"), b"stored before exit").unwrap();
    let saved = owner
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    let reader = File::open(root.join("note.txt")).unwrap();
    // Only terminate the direct child this fixture owns, never by PID or name.
    owner.child.kill().unwrap();
    owner.exited(false);
    check_test_letter(&root, "gone");
    drop(reader);
    assert!(owner.scratch.join("1.sqlite").is_file());
    println!("LOST owner exited, letter gone, unconfirmed overlay preserved");
    let fresh = fixture.start("fresh", false);
    assert_eq!(fresh.root, root);
    assert_eq!(fresh.head, saved);
    verify_tree(&fresh, 3, b"stored before exit");
    fresh.close();
    check_test_letter(&root, "gone");
}

#[test]
#[ignore = "isolated NTFS, ordinary logon, WinFsp and the drive test executable"]
fn temporary_drive_active_root() {
    use std::os::windows::fs::OpenOptionsExt;
    let fixture = Fixture::create("held-root", 1);
    let mut disk = fixture.start("hold", true);
    let root = disk.root.clone();
    let reader = fs::OpenOptions::new()
        .read(true)
        .custom_flags(0x0200_0000)
        .open(&root)
        .unwrap();
    assert_eq!(disk.send(b"U"), "BUSY");
    check_test_letter(&root, "live");
    assert!(reader.metadata().unwrap().is_dir());
    verify_tree(&disk, 1, b"imported");
    drop(reader);
    disk.close();
    check_test_letter(&root, "gone");
}
