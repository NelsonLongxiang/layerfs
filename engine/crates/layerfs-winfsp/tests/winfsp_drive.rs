#![cfg(feature = "winfsp")]
//! Device name checks without creating or removing any drive mapping.
#![cfg(windows)]
use layerfs_winfsp::drive::DriveLetter;
use std::io::ErrorKind;

#[test]
fn bad_snapshot_and_exhaustion_never_select_a_letter() {
    assert!(DriveLetter::from_snapshot(0).is_err());
    assert_eq!(
        DriveLetter::from_snapshot(0x03ff_ffff).unwrap_err().kind(),
        ErrorKind::AddrInUse
    );
    assert!(DriveLetter::from_snapshot(0x03ff_fffc).is_err());
}

#[test]
fn winfsp_point_and_file_system_root_are_distinct() {
    for n in b'C'..=b'Z' {
        let mask = 0x03ff_ffff ^ (1 << (n - b'A'));
        let drive = DriveLetter::from_snapshot(mask).unwrap();
        assert_eq!(drive.point(), format!("{}:", char::from(n)));
        assert_eq!(drive.root(), format!("{}:\\", char::from(n)));
        assert!(std::path::Path::new(&drive.root()).is_absolute());
        assert!(!std::path::Path::new(&drive.point()).is_absolute());
    }
    assert_eq!(DriveLetter::from_snapshot(1 << 2).unwrap().point(), "Z:");
}

#[test]
fn a_real_existing_mapping_refuses_even_if_the_snapshot_misses_it() {
    let here = std::env::current_dir().unwrap();
    let Some(std::path::Component::Prefix(prefix)) = here.components().next() else {
        panic!("expected a drive-backed checkout")
    };
    let std::path::Prefix::Disk(n) = prefix.kind() else {
        panic!("expected an ordinary Windows drive")
    };
    let letter =
        DriveLetter::from_snapshot(0x03ff_ffff ^ (1 << (n.to_ascii_uppercase() - b'A'))).unwrap();
    assert_eq!(
        letter.check_unmapped().unwrap_err().kind(),
        ErrorKind::AddrInUse
    );
}

#[test]
fn simultaneous_local_claims_never_publish_or_share_a_device() {
    use layerfs_winfsp::drive::DriveClaim;
    let mask = layerfs_winfsp::logical_drives();
    assert_ne!(mask, 0);
    let free = (!mask & 0x03ff_fffc).count_ones();
    if free == 0 {
        assert_eq!(
            DriveClaim::acquire().unwrap_err().kind(),
            ErrorKind::AddrInUse
        );
        return;
    }
    let first = DriveClaim::acquire().unwrap();
    assert_eq!(first.letter(), DriveLetter::from_snapshot(mask).unwrap());
    if free == 1 {
        assert_eq!(
            DriveClaim::acquire().unwrap_err().kind(),
            ErrorKind::AddrInUse
        );
    } else {
        let second = DriveClaim::acquire().unwrap();
        assert_ne!(first.letter(), second.letter());
        second.letter().check_unmapped().unwrap();
    }
    first.letter().check_unmapped().unwrap();
    assert_eq!(
        DriveClaim::original(first.letter()).unwrap_err().kind(),
        ErrorKind::AddrInUse
    );
}

#[test]
fn restore_rejects_invalid_or_already_claimed_names() {
    use layerfs_winfsp::drive::DriveClaim;
    for letter in [0, b'A', b'B', b'z', b'[', 255] {
        assert_eq!(
            DriveLetter::original(letter).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }
    for letter in b'C'..=b'Z' {
        assert_eq!(
            DriveLetter::original(letter).unwrap().point(),
            format!("{}:", char::from(letter))
        );
    }
    let mask = layerfs_winfsp::logical_drives();
    assert_ne!(mask, 0);
    for n in b'C'..=b'Z' {
        if mask & (1 << (n - b'A')) != 0 {
            assert_eq!(
                DriveClaim::original(DriveLetter::original(n).unwrap())
                    .unwrap_err()
                    .kind(),
                ErrorKind::AddrInUse
            );
        }
    }
}

#[test]
#[ignore = "reads one test letter during an isolated WinFsp owner lifetime test"]
fn observe_claimed_letter() {
    use layerfs_winfsp::drive::DriveClaim;
    let drive = std::env::var("LAYERFS_TEST_LETTER").unwrap();
    let &[letter] = drive.as_bytes() else {
        panic!("invalid test letter")
    };
    let point = DriveLetter::original(letter).unwrap();
    let mask = layerfs_winfsp::logical_drives();
    assert_ne!(mask, 0);
    let mapped = mask & (1 << (letter - b'A')) != 0;
    match std::env::var("LAYERFS_TEST_STATE").unwrap().as_str() {
        "live" => {
            assert!(mapped);
            assert_eq!(
                point.check_unmapped().unwrap_err().kind(),
                ErrorKind::AddrInUse
            );
            assert_eq!(
                DriveClaim::original(point).unwrap_err().kind(),
                ErrorKind::AddrInUse
            );
            println!("LIVE mask=true alias=true competing-claim=refused");
        }
        "gone" => {
            assert!(!mapped);
            point.check_unmapped().unwrap();
            let claim = DriveClaim::original(point).unwrap();
            assert_eq!(claim.letter(), point);
            println!("GONE mask=false alias=false exact-letter-free=true");
        }
        _ => panic!("unknown expectation"),
    }
}
