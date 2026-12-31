//! The driver can ask for the same metadata several times in one open.
use super::Fixture;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn live_attributes() {
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    let image = Fixture::with_files("attributes", 0, |tree| {
        let src = tree.join("section");
        fs::create_dir(&src).unwrap();
        for i in 0u8..128 {
            fs::write(src.join(format!("f{i}")), vec![i; usize::from(i) + 1]).unwrap();
        }
    });
    let mut owner = image.start("writer", true);
    let path = owner.root.join("section");
    let here = path.join("f1");
    assert_eq!(fs::read_dir(&path).unwrap().count(), 128);

    // A metadata open participates in admission even with no data rights.
    let mut attributes = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .open(&here)
        .unwrap();
    assert!(attributes.read(&mut [0]).is_err());
    assert_eq!(attributes.metadata().unwrap().len(), 2);
    assert_eq!(owner.send(b"C"), "BUSY");
    {
        let mut output = OpenOptions::new().append(true).open(&here).unwrap();
        output.write_all(b"more").unwrap();
        assert_eq!(attributes.metadata().unwrap().len(), 6);
        assert_eq!(fs::metadata(&here).unwrap().len(), 6);
    }
    OpenOptions::new()
        .write(true)
        .open(&here)
        .unwrap()
        .set_len(1)
        .unwrap();
    assert_eq!(attributes.metadata().unwrap().len(), 1);
    assert_eq!(fs::read(&here).unwrap(), [1]);
    drop(attributes);
    assert!(fs::metadata(here.join("child")).is_err());

    // Delete may run at the final Cleanup on a different handle. This one
    // has no access to the file data but keeps the original lookup alive.
    let note = owner.root.join("note.txt");
    let hold = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .open(&note)
        .unwrap();
    fs::remove_file(&note).unwrap();
    assert_eq!(hold.metadata().unwrap().len(), 8);
    drop(hold);
    assert!(!note.try_exists().unwrap());

    // Directory mtime must be current on an already open handle even for
    // successive changes inside a single driver timer tick.
    let held = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(&path)
        .unwrap();
    let same_time = || {
        assert_eq!(
            held.metadata().unwrap().modified().unwrap(),
            fs::metadata(&path).unwrap().modified().unwrap()
        )
    };
    same_time();
    for i in 0..12 {
        let a = path.join(format!("a{i}"));
        let b = path.join(format!("b{i}"));
        fs::create_dir(&a).unwrap();
        same_time();
        fs::rename(&a, &b).unwrap();
        same_time();
        fs::remove_dir(&b).unwrap();
        same_time();
    }
    drop(held);
    assert_eq!(fs::read_dir(&path).unwrap().count(), 128);
    fs::rename(path.join("f2"), &here).unwrap();
    assert_eq!(fs::read(&here).unwrap(), [2, 2, 2]);
    assert!(!path.join("f2").try_exists().unwrap());
    fs::remove_file(&here).unwrap();
    fs::create_dir(&here).unwrap();
    assert!(fs::metadata(&here).unwrap().is_dir());
    let moved = owner.root.join("moved");
    assert_eq!(fs::read_dir(&path).unwrap().count(), 127);
    fs::rename(&path, &moved).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(!here.try_exists().unwrap());
    assert!(File::open(&here).is_err());
    let head = owner.send(b"C");
    assert!(head.starts_with("COMMITTED "), "{head}");
    owner.close();
    let fresh = image.start("after", false);
    assert_eq!(head, format!("COMMITTED {}", fresh.head));
    assert_eq!(fs::read_dir(fresh.root.join("section")).unwrap().count(), 0);
    assert!(fs::metadata(fresh.root.join("moved/f1")).unwrap().is_dir());
    assert_eq!(
        fs::read(fresh.root.join("moved/f127")).unwrap(),
        vec![127; 128]
    );
    assert!(!fresh.root.join("note.txt").try_exists().unwrap());
    assert_eq!(
        fs::read(image.source.join("note.txt")).unwrap(),
        b"imported"
    );
    fresh.close();
}

// The writer is already open when the observer is acquired. Invalidating
// only on write-capable Open would leave this observer with the old size.
#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn read_and_resize() {
    use std::io::{Seek, SeekFrom};
    let bytes: Vec<_> = (0..(2 * layerfs_overlay::READ_WINDOW + 83))
        .map(|i| (i % 251) as u8)
        .collect();
    let image = Fixture::with_files("read-resize", 0, |source| {
        fs::write(source.join("data.bin"), &bytes).unwrap();
        fs::write(source.join("empty"), []).unwrap();
    });
    let mut disk = image.start("editing", true);
    let file = disk.root.join("data.bin");
    assert_eq!(fs::read(&file).unwrap(), bytes);
    assert!(fs::read(disk.root.join("empty")).unwrap().is_empty());
    let mut writer = OpenOptions::new().write(true).open(&file).unwrap();
    let mut reader = File::open(&file).unwrap();
    assert_eq!(reader.metadata().unwrap().len(), bytes.len() as u64);
    let mut end = [0; 83];
    reader.seek(SeekFrom::End(-83)).unwrap();
    reader.read_exact(&mut end).unwrap();
    assert_eq!(end, bytes[bytes.len() - 83..]);
    assert_eq!(reader.read(&mut end).unwrap(), 0);
    writer.set_len(7).unwrap();
    assert_eq!(reader.metadata().unwrap().len(), 7);
    writer.seek(SeekFrom::Start(7)).unwrap();
    writer.write_all(b"changed").unwrap();
    writer.flush().unwrap();
    assert_eq!(reader.metadata().unwrap().len(), 14);
    let expected = [&bytes[..7], b"changed"].concat();
    reader.rewind().unwrap();
    let mut seen = Vec::new();
    reader.read_to_end(&mut seen).unwrap();
    assert_eq!(seen, expected);
    drop(writer);
    assert_eq!(disk.send(b"C"), "BUSY");
    drop(reader);
    let committed = disk.send(b"C");
    assert!(committed.starts_with("COMMITTED "), "{committed}");
    disk.close();
    let next = image.start("inspect", false);
    assert_eq!(committed, format!("COMMITTED {}", next.head));
    assert_eq!(fs::read(next.root.join("data.bin")).unwrap(), expected);
    next.close();
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn paths_and_snapshots() {
    // Each path includes the final name. The last two exceed the probe
    // window and must use the same answers through ordinary lookups.
    let parents: Vec<_> = [1, 2, 8, 9, 16]
        .map(|depth| (1..depth).fold(std::path::PathBuf::new(), |p, i| p.join(format!("d{i}"))))
        .into_iter()
        .collect();
    let image = Fixture::with_files("paths-snapshot", 0, |source| {
        for parent in &parents {
            let dir = source.join(parent);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("old-雪.bin"), b"base").unwrap();
        }
    });
    let snapshot = image.start("snapshot", false);
    let mut writer = image.start("changing", true);
    assert_ne!(snapshot.root, writer.root);
    assert_eq!(snapshot.head, writer.head);
    for p in &parents {
        let original = snapshot.root.join(p).join("old-雪.bin");
        let dir = writer.root.join(p);
        let old = dir.join("old-雪.bin");
        let new = dir.join("new-雪.bin");
        let present = |p: &std::path::Path, val: &[u8]| {
            assert_eq!(fs::metadata(p).unwrap().len(), val.len() as u64);
            assert_eq!(fs::read(p).unwrap(), val);
        };
        let absent = |p: &std::path::Path| {
            assert_eq!(
                fs::metadata(p).unwrap_err().kind(),
                std::io::ErrorKind::NotFound
            );
            assert!(File::open(p).is_err());
        };
        present(&original, b"base");
        assert!(OpenOptions::new().write(true).open(&original).is_err());
        present(&old, b"base");
        assert!(fs::metadata(old.join("child")).is_err());
        absent(&new);
        fs::write(&new, b"draft").unwrap();
        present(&new, b"draft");
        fs::remove_file(&new).unwrap();
        absent(&new);
        fs::rename(&old, &new).unwrap();
        absent(&old);
        present(&new, b"base");
        fs::write(&old, b"replacement").unwrap();
        present(&old, b"replacement");
        present(&original, b"base");
    }
    let id = writer.send(b"C");
    assert!(id.starts_with("COMMITTED "), "{id}");
    writer.close();
    let latest = image.start("latest", false);
    assert_eq!(id, format!("COMMITTED {}", latest.head));
    assert_ne!(latest.root, snapshot.root);
    for p in &parents {
        let old = p.join("old-雪.bin");
        let new = p.join("new-雪.bin");
        assert_eq!(fs::metadata(snapshot.root.join(&old)).unwrap().len(), 4);
        assert_eq!(fs::read(snapshot.root.join(&old)).unwrap(), b"base");
        assert!(!snapshot.root.join(&new).try_exists().unwrap());
        assert_eq!(fs::metadata(latest.root.join(&old)).unwrap().len(), 11);
        assert_eq!(fs::read(latest.root.join(&old)).unwrap(), b"replacement");
        assert_eq!(fs::read(latest.root.join(new)).unwrap(), b"base");
    }
    latest.close();
    snapshot.close();
}

// Keep both write-capable opens alive before observing either file.
// A completed mutation on a second dispatcher must invalidate the
// observation even if another writer has not yet finished.
#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn concurrent_sizes() {
    let names = ["tree/to/a", "tree/to/b"];
    let image = Fixture::with_files("overlap", 0, |root| {
        fs::create_dir_all(root.join("tree/to")).unwrap();
        for name in names {
            fs::write(root.join(name), b"original").unwrap();
        }
    });
    let mut disk = image.start("writing", true);
    let paths = names.map(|n| disk.root.join(n));
    let outputs = paths
        .each_ref()
        .map(|p| OpenOptions::new().write(true).open(p).unwrap());
    let mut lengths = [8, 8];
    for n in 1..=8 {
        let readers = paths.each_ref().map(|p| File::open(p).unwrap());
        for (reader, old) in readers.iter().zip(lengths) {
            assert_eq!(reader.metadata().unwrap().len(), old);
        }
        lengths = if n % 2 == 1 {
            [4096 + n, 2048 + n]
        } else {
            [n, n + 1]
        };
        std::thread::scope(|scope| {
            let peer = scope.spawn(|| outputs[1].set_len(lengths[1]).unwrap());
            outputs[0].set_len(lengths[0]).unwrap();
            assert_eq!(readers[0].metadata().unwrap().len(), lengths[0]);
            peer.join().unwrap();
        });
        for ((reader, path), size) in readers.iter().zip(&paths).zip(lengths) {
            assert_eq!(reader.metadata().unwrap().len(), size);
            assert_eq!(fs::metadata(path).unwrap().len(), size);
        }
    }
    drop(outputs);
    let id = disk.send(b"C");
    assert!(id.starts_with("COMMITTED "), "{id}");
    disk.close();
    let next = image.start("checked", false);
    assert_eq!(id, format!("COMMITTED {}", next.head));
    for (name, size) in names.into_iter().zip(lengths) {
        assert_eq!(fs::metadata(next.root.join(name)).unwrap().len(), size);
    }
    next.close();
}
