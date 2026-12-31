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
