//! Private bootstrap and the wire seen by independent WinFsp callers.
#![cfg(windows)]
use layerfs_history::{BranchId, CommitAttempt, WorkspaceId, MAXIMUM_MESSAGE_BYTES};
use layerfs_protocol::daemon::winfsp::{Answer, Command, Setup};

fn id(value: u8) -> WorkspaceId {
    WorkspaceId::from_authority([value; 32]).unwrap()
}

#[test]
fn setup_checks_identity_version_and_every_required_field() {
    let setup = Setup {
        workspace: id(1),
        branch: BranchId::from_authority([2; 16]),
        writable: true,
        binding: [3; 32],
        cursor: [4; 32],
        private: [5; 32],
        peer: [6; 32],
    };
    let mut bytes = Vec::new();
    setup.write(&mut bytes).unwrap();
    let received = Setup::read(bytes.as_slice()).unwrap();
    assert_eq!(received.workspace, setup.workspace);
    assert_eq!(received.branch, setup.branch);
    assert!(received.writable);
    assert_eq!(received.binding, setup.binding);
    assert_eq!(received.cursor, setup.cursor);
    assert_eq!(received.private, setup.private);
    assert_eq!(received.peer, setup.peer);
    for n in 0..bytes.len() {
        assert!(Setup::read(&bytes[..n]).is_err());
    }
    bytes[3] = b'1';
    assert!(Setup::read(bytes.as_slice()).is_err());
    bytes[3] = b'2';
    bytes[4..36].fill(0);
    assert!(Setup::read(bytes.as_slice()).is_err());
}

#[test]
fn requests_and_receipts_belong_to_one_incarnation() {
    for call in [
        Command::Mount,
        Command::Status,
        Command::Unmount,
        request(None),
        request(Some("")),
        request(Some("保存\nnow")),
    ] {
        let mut bytes = call.encode(id(1)).unwrap();
        assert_eq!(Command::decode(&bytes, id(1)).unwrap(), call);
        assert!(Command::decode(&bytes, id(2)).is_err());
        for end in 0..bytes.len() {
            assert!(Command::decode(&bytes[..end], id(1)).is_err());
        }
        bytes.push(0);
        assert!(Command::decode(&bytes, id(1)).is_err());
    }
    for answer in [
        Answer::Closed,
        Answer::ReadOnly,
        Answer::Busy,
        Answer::Conflict,
        Answer::Failed,
        Answer::Unknown,
    ] {
        let mut bytes = answer.encode(id(1)).unwrap();
        assert_eq!(Answer::decode(&bytes, id(1)).unwrap(), answer);
        assert!(Answer::decode(&bytes, id(2)).is_err());
        assert!(Command::decode(&bytes, id(1)).is_err());
        bytes.push(1);
        assert!(Answer::decode(&bytes, id(1)).is_err());
    }
}

fn request(message: Option<&str>) -> Command {
    Command::Commit {
        attempt: CommitAttempt::from_bytes([5; 16]),
        caller: "unit".to_owned(),
        message: message.map(str::to_owned),
    }
}

#[test]
fn caller_and_message_limits_are_checked_before_sending() {
    let mut call = request(None);
    if let Command::Commit { caller, .. } = &mut call {
        *caller = "bad\ncaller".to_owned();
    }
    assert!(call.encode(id(2)).is_err());
    assert!(request(Some(&"a".repeat(MAXIMUM_MESSAGE_BYTES + 1)))
        .encode(id(2))
        .is_err());
}

#[test]
fn public_disk_requires_a_valid_owner_letter_and_generation() {
    use layerfs_content::ObjectId;
    use layerfs_history::{BranchRecord, BranchSnapshot, HistoryName, LayerId, LayerStackId};
    let root = ObjectId::for_bytes(b"drive");
    let mounted = |letter, pid, recovered| Answer::Attached {
        letter,
        pid,
        recovered,
        base: Box::new(BranchSnapshot {
            branch: BranchRecord {
                forked_from: None,
                id: BranchId::from_authority([7; 16]),
                stack: LayerStackId::from_authority([2; 16]),
                name: HistoryName::new("task").unwrap(),
                base_layer: LayerId::from_bytes([0x32; 33]).unwrap(),
                head_commit: None,
            },
            head_root: None,
            base_root: root,
            effective_root: root,
            scope: ObjectId::for_bytes(b"scope"),
            profile: layerfs_content::filesystem::profile_id(),
        }),
    };
    assert!(mounted(b'B', 1, false).encode(id(1)).is_err());
    assert!(mounted(b'Z', 0, true).encode(id(1)).is_err());
    for restored in [false, true] {
        let receipt = mounted(b'Y', 9, restored);
        let mut bytes = receipt.encode(id(1)).unwrap();
        assert_eq!(Answer::decode(&bytes, id(1)).unwrap(), receipt);
        assert!(Answer::decode(&bytes, id(2)).is_err());
        for end in 0..bytes.len() {
            assert!(Answer::decode(&bytes[..end], id(1)).is_err());
        }
        let offset = Answer::Closed.encode(id(1)).unwrap().len();
        for (slot, invalid) in [(offset, b'y'), (offset + 4, 0), (offset + 5, 2)] {
            let mut malformed = bytes.clone();
            malformed[slot] = invalid;
            assert!(Answer::decode(&malformed, id(1)).is_err());
        }
        bytes.push(0);
        assert!(Answer::decode(&bytes, id(1)).is_err());
    }
}
