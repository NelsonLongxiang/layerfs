//! Hold an old identity across replacement at the same name. Exercise the
//! real owner visit directly, so no scheduling or kernel cache is involved.
use super::{random, Fixture};
use layerfs_content::filesystem::PathName;
use layerfs_daemon::{
    store::{open::open_store_observed, BindRequest},
    Mounted, Owner, OwnerConfig,
};
use layerfs_history::WorkspaceId;
use layerfs_os::windows_store::WorkspaceSlot;
use layerfs_overlay::ProfileConfig;
use layerfs_persistence::{PersistenceConfig, SqlitePersistenceProfile};
use layerfs_vfs::{
    ports::{
        mount::{Fence, MountServices},
        wait::wait,
    },
    requests::{
        remove, write, Declined, KernelMutation, KernelRead, MutationInput, MutationRequest,
    },
    KernelReadOperation, Operation, Refusal,
};
use std::{cell::Cell, fs, sync::Arc, time::SystemTime};

#[test]
#[ignore = "requires an isolated private NTFS test directory"]
fn stale_names() {
    let f = Fixture::create("guard", 1);
    let scratch = f.root.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let path = scratch.join("2.sqlite");
    let slot = WorkspaceSlot::prepare(&path, 2).unwrap();
    let owner = Owner::start(
        &path,
        ProfileConfig::default(),
        OwnerConfig { namespaces: 1 },
    )
    .unwrap();
    let template = slot.bind().unwrap();
    let config =
        PersistenceConfig::sqlite(&f.path).with_sqlite_profile(SqlitePersistenceProfile::Normal);
    let open = open_store_observed(
        config,
        &f.binding,
        f.cursor,
        1,
        64 * 1024,
        Default::default(),
    )
    .unwrap();
    let workspace = WorkspaceId::from_authority(random()).unwrap();
    let bound = Arc::new(
        open.store
            .bind(
                owner.client(),
                BindRequest {
                    workspace,
                    branch: f.branch,
                },
            )
            .unwrap()
            .workspace,
    );
    let root = bound
        .operation()
        .unwrap()
        .workspace()
        .base()
        .unwrap()
        .root()
        .root_inode()
        .serial();
    let route = bound.route();
    let mount = owner.client().kernel_mount(route, root).unwrap();
    {
        let fence = Fence::default();
        let ports = Mounted(bound.clone());
        let id = Cell::new(0u64);
        let next = || {
            id.set(id.get() + 1);
            id.get()
        };
        let name = |s: &str| PathName::new(s).unwrap();
        let lookup = |s: &str| {
            let port = ports.request(&fence).unwrap();
            let op = KernelReadOperation::Lookup {
                parent: root,
                name: name(s),
            };
            let lookup = KernelRead::prepare(port.clone(), mount, next(), root, None, op).unwrap();
            let serial = lookup.value().unwrap().stat.serial;
            lookup.dispose().unwrap();
            drop(wait(port.forget(mount, serial, 1, None)).unwrap());
            serial
        };
        let mutate = |input| {
            let request = MutationRequest {
                mount,
                request: next(),
                protected: root,
                handle: None,
                input,
                open: None,
                now: write::time(SystemTime::now()).unwrap(),
            };
            let answer = KernelMutation::perform(ports.request(&fence).unwrap(), request).unwrap();
            let changed = answer.value().map(|v| v.changed);
            answer.replied().unwrap();
            changed
        };
        let rename = |from: &str, to: &str, replace| Operation::Rename {
            parent: root,
            name: name(from),
            new_parent: root,
            new_name: name(to),
            replace,
            destination_path: None,
        };
        let old = lookup("note.txt");
        let other = lookup("other.txt");
        let third = lookup("third.txt");
        assert_ne!(old, other);
        let guarded = |operation, expected, replacement, check_only| {
            mutate(MutationInput::Guarded {
                operation,
                expected,
                replacement,
                check_only,
            })
        };
        let remove = || remove::unlink(root, name("note.txt"));
        assert_eq!(guarded(remove(), old, None, true), Ok(false));
        assert_eq!(lookup("note.txt"), old);
        assert_eq!(
            mutate(MutationInput::Named(rename("other.txt", "note.txt", true))),
            Ok(true)
        );
        assert_eq!(lookup("note.txt"), other);
        let stale = Err(Declined::Refused(Refusal::Missing));
        assert_eq!(guarded(remove(), old, None, true), stale);
        assert_eq!(guarded(remove(), old, None, false), stale);
        assert_eq!(
            guarded(rename("note.txt", "lost.txt", false), old, None, false),
            stale
        );
        assert_eq!(
            guarded(
                rename("third.txt", "note.txt", true),
                third,
                Some(old),
                false
            ),
            stale
        );
        assert_eq!(lookup("note.txt"), other);
        assert_eq!(lookup("third.txt"), third);
        println!(
            "STALE both source and replacement protected, pending delete checked without removal"
        );
    }
    owner.client().kernel_revoke(route, mount).unwrap();
    bound.close().unwrap();
    drop(bound);
    owner.client().retire_namespace(route.namespace()).unwrap();
    owner.stop().unwrap();
    template.remove_after_close().unwrap();
    assert!(fs::read_dir(&scratch).unwrap().next().is_none());
}
