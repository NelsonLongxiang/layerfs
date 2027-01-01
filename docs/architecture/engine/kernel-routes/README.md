# Kernel routes

> **Status:** Current architecture guide for LayerFS 2.0.0; maintained with the source.

How the kernel reaches a mounted Workspace: route-neutral mount ports, then FUSE, a loopback NFSv3 export or the opt-in [native Windows route](#native-windows-via-winfsp).

| | |
| --- | --- |
| Layer | [Engine](../README.md) |
| Crates | `layerfs-vfs` (the mount ports, `ports/`), `layerfs-fuse`, `layerfs-nfs`, `layerfs-winfsp` |
| Source | [`layerfs-vfs/src/ports`](../../../../engine/crates/layerfs-vfs/src/ports), [`layerfs-fuse/src`](../../../../engine/crates/layerfs-fuse/src), [`layerfs-nfs/src`](../../../../engine/crates/layerfs-nfs/src), [pinned fuser fork](fuse.md#fuser-git-dependency) |
| Uses | [Workspace](../workspace/README.md), [Overlay](../overlay/README.md) |
| Used by | [Daemon](../daemon/README.md) |
| Flows | [A Workspace session](../../flows/workspace.md) |

## Picture

```text
 any process that sees the mount (shell, Exec, external executor)
         | ordinary filesystem calls
 +-------v---------------- kernel ---------------------+
 |  FUSE driver (/dev/fuse)    |  NFSv3 client         |
 +-----------------------------+-----------------------+
         |                         | TCP 127.0.0.1:<port>
 +-------v-----------+     +-------v-------------+
 | layerfs-fuse      |     | layerfs-nfs         |
 |  KernelSession    |     |  Server, Kernel     |
 |  (patched fuser)  |     |  (synthetic kernel) |
 |  KernelFilesystem |     |  RPC/XDR/MOUNT      |
 +-------+-----------+     +-------+-------------+
         +-----------+-------------+
 +-------------------v--------------------------------+
 | layerfs-vfs ports                                  |
 |  MountServices -> RequestServices, Fence           |
 |  KernelRead KernelData KernelMutation              |
 |  DirectoryStream            Phase timing           |
 +-------------------+--------------------------------+
                     | impl MountServices for Mounted (daemon)
 +-------------------v--------------------------------+
 | Workspace visits ---> Overlay (own SQLite file)    |
 |      | base reads (never under the Workspace lock) |
 |      v                                             |
 |  Store (committed base)                            |
 +----------------------------------------------------+
```

One engine mount of a Workspace is served by exactly one route. The daemon
chooses it, attaches it and tears it down. The route per platform is the
`kernel` field of [`control/SUPPORT.json`](../../../../control/SUPPORT.json),
generated from [`support.rs`](../../../../control/crates/layerfs-machine/src/table/support.rs):
`"nfs"` for the macOS `host` platform only; `"fuse"` for macOS docker,
apple-container and lima and for Linux `host` and docker; `null` (unsupported)
for every other row, Windows included
([Control: Machines](../../control/machines/README.md)). A daemon launched for
host mode on Linux takes `fuse-user` instead: FUSE mounted for an ordinary
user through `fusermount3` ([FUSE](fuse.md#the-fuse-user-route-fusermountrs)).

## What it does

### Ports (`ports.rs`)

| Item | What it is | Source |
| --- | --- | --- |
| `MountServices` | One mounted Workspace; `request(&Fence)` makes a fresh per-request scope with no provider I/O, no new cache and no whole-Workspace lock | [`mount.rs`](../../../../engine/crates/layerfs-vfs/src/ports/mount.rs) |
| `RequestServices` | What one kernel request may ask. Acquiring calls (`observe_visit`, `read_visit`, `mutate_visit`, `directory_visit`, `publish_cookies`, `base`, `recognize`, `reserve_serial`) are refused once the fence stops; disposal calls (`reply_attempted`, `close_file`, `close_directory`, `forget`) never are | [`mount.rs`](../../../../engine/crates/layerfs-vfs/src/ports/mount.rs) |
| `Fence` | One mount's terminal stop, set once by forced teardown and never cleared; it keeps the mount's `FailedDemands` (count, first and latest cause) | [`mount.rs`](../../../../engine/crates/layerfs-vfs/src/ports/mount.rs) |
| `BaseDemandFailed` | A Store read for one request failed; only `Fence::failed_demand` builds it, so every marker has its record | [`mount.rs`](../../../../engine/crates/layerfs-vfs/src/ports/mount.rs) |
| `ServiceReply<T>` | A value plus the completion receipt; the value drops first | [`mount.rs`](../../../../engine/crates/layerfs-vfs/src/ports/mount.rs) |
| `Mounted` | The daemon's implementation over a `BoundWorkspace`. Each owner job runs in the call, on the receive worker's thread, and its future only carries the answer; the fence is checked before the job, and on entry to and every poll of the wait for a Store reader | [`ports.rs`](../../../../engine/crates/layerfs-daemon/src/ports.rs) |
| `wait` | Runs a port's future on the request's own thread: ready at the first poll, or the thread parks until the waker or the mount's forced stop unparks it. `KernelRead`, `KernelData` and `KernelMutation` call it and return their answer; only an enumeration is a future itself | [`wait.rs`](../../../../engine/crates/layerfs-vfs/src/ports/wait.rs) |

A job already admitted is awaited to its original result even after the fence
stops: a stopped mount starts nothing new and still gives back what it holds.

### Operations (`operations/`)

```text
 LOOKUP/GETATTR/OPEN/OPENDIR   KernelRead::prepare
   loop: observe_visit -> Value(Decided) | Refused | Needs(n): base(); supply; repeat
 READ/READLINK                 KernelData::read
   read_visit -> local window; base() only for inherited bytes
 mutation                      KernelMutation::perform
   reserve_serial (creates) -> recognize (WRITE) -> mutate_visit loop
   Applied{publication} -> reply attempt -> reply_attempted, exactly once
 READDIR                       DirectoryStream
   directory_visit -> window -> kernel takes k -> publish_cookies(k names)
```

| Type or module | Kernel requests | Source |
| --- | --- | --- |
| `KernelRead` | LOOKUP, GETATTR, OPEN, OPENDIR; holds nothing after its visits (a LOOKUP also carries the directory it named, and a refused LOOKUP the directory row its own job read) | [`lookup.rs`](../../../../engine/crates/layerfs-vfs/src/requests/lookup.rs) |
| `KernelData` | READ, READLINK; one reply body: a resident whole file's or a single chunk's slice of the cached body, or bytes the reply owns (a local window, a link target, a multi-part chunked range flattened for the single-slice reply). Dropping it, after the reply or without one, releases the body (layerfs-project#393) | [`read.rs`](../../../../engine/crates/layerfs-vfs/src/requests/read.rs) |
| `KernelMutation` | Every changing request; holds one `Publication` ticket until `replied` | [`mutation.rs`](../../../../engine/crates/layerfs-vfs/src/requests/mutation.rs) |
| `DirectoryStream` | READDIR; only accepted names become valid offsets. A FUSE window lists a few names more than a reply of the mount's size holds: that size and the length of an entry are learned from the last reply (137 names of up to 8 bytes for one page, 109 of 14, 69 of 40), an NFS window up to `PAGE_ROWS` (1,024). After a window of removed names only, the next is twice as large. A listed name of at most 22 bytes is carried in place (`NameBytes`) from the decoded page to its publication. The statement that reads a window's local names reads the kind of each one's inode with it, and the whole row only for a reply with facts; while no capture is open it seeks that row by the active generation, else by the latest one of the view | [`directory.rs`](../../../../engine/crates/layerfs-vfs/src/requests/directory.rs) |
| `create` | CREATE, MKNOD (regular only), MKDIR, SYMLINK; mode masked to `0o7777` | [`create.rs`](../../../../engine/crates/layerfs-vfs/src/requests/create.rs) |
| `write` | WRITE at the kernel's offset (at most `WRITE_WINDOW`); SETATTR of mode, size, mtime; `time` converts any instant of an `i64` second and a nanosecond in `[0, 10^9)` exactly, `(i64::MIN, 0)` included (only FUSE sends times before 1970: NFSv3 seconds are unsigned) | [`write.rs`](../../../../engine/crates/layerfs-vfs/src/requests/write.rs) |
| `link`, `remove`, `rename` | Rename flag `0` replaces, `1` (no-replace) does not, any other is `Invalid` | [`rename.rs`](../../../../engine/crates/layerfs-vfs/src/requests/rename.rs) |
| `flush` | FLUSH, FSYNC, FSYNCDIR: `Synchronize::NotImplemented`; nothing is buffered in the daemon (on a writeback mount the kernel writes its dirty pages out before it would send them) | [`flush.rs`](../../../../engine/crates/layerfs-vfs/src/requests/flush.rs) |
| `unsupported` | xattrs, ACCESS, READDIRPLUS, locks, BMAP, IOCTL, POLL, LSEEK, FALLOCATE, COPY_FILE_RANGE: `Absent::NotImplemented`; FIFOs, sockets, devices and foreign uid/gid: `NotPermitted` | [`unsupported.rs`](../../../../engine/crates/layerfs-vfs/src/requests/unsupported.rs) |

`Declined` is a definite answer with no publication: `Refused(Refusal)`,
`NoSpace`, `Contended` or `TargetTooLong`. Each failure type keeps the
request's identity and what it still owns; `relinquish` ends only a fenced
request or one whose base demand failed. Base reads run between owner
visits, after the visit's receipt dropped, so no request holds the Workspace
lock while it waits on the Store.

### Phase timing (`phase.rs`)

`Phases` keeps one count and one nanosecond total per `Phase`: `ReadVisit`,
`ReadSupply`, `MutateVisit`, `MutateSupply`, `MutateRelease`,
`DirectoryVisit`, `DirectoryFinish`, `Forget`, `CloseDirectory`
([`phase.rs`](../../../../engine/crates/layerfs-vfs/src/requests/phase.rs)).
The running callback's `Phases` sits in a thread-local that only the FUSE
`Timed` guard sets
([`accounting.rs`](../../../../engine/crates/layerfs-fuse/src/request/accounting.rs)),
so NFS calls charge nothing.

### Coherence

```text
 request A (mutation)                 request B (read)
   mutate_visit -> owner job commits publication P_A (ticket T_A)
   reply A composed from P_A          observe_visit after B arrived:
   reply A attempted                  sees P_A if it ran after it
   reply_attempted(T_A)  <- only after A's reply attempt
 kernel drops an attribute reply sampled before a newer inode version
```

| Rule | FUSE | NFS | Source |
| --- | --- | --- | --- |
| Replies come from published state | `published(value, expected)`; `Incoherent::Unpublished` or `Foreign` refuses the reply | Reply only when the published stat names the expected serial; else `NFS3ERR_IO`, mutation retained | [`request/coherence.rs`](../../../../engine/crates/layerfs-fuse/src/request/coherence.rs), [`mutation.rs`](../../../../engine/crates/layerfs-nfs/src/kernel/mutation.rs) |
| Entry and attribute lifetime | `TTL` 60 s; bounds how long the kernel answers alone, never makes an answer correct | `actimeo=60` and close-to-open | [`reply.rs`](../../../../engine/crates/layerfs-fuse/src/request/reply.rs), [`export.rs`](../../../../engine/crates/layerfs-daemon/src/workspace/nfs/export.rs) |
| Page cache on open | `FOPEN_KEEP_CACHE` on, `FOPEN_DIRECT_IO` off (`open_flags`) | client cache | [`request/reply.rs`](../../../../engine/crates/layerfs-fuse/src/request/reply.rs) |
| Ready receipt | Names its route (`Fuse` or `FuseUser`) and the negotiated connection facts | Names the `Nfs` route; connection facts zero, `mount_id` the export's port; `holds_writes` is true, so Status drains first | [`mount.rs`](../../../../engine/crates/layerfs-protocol/src/daemon/mount.rs) |
| WRITE count | Full count or an error, never short | Short only after a later window failed; earlier windows stay published | [`request/coherence.rs`](../../../../engine/crates/layerfs-fuse/src/request/coherence.rs), [`mutation.rs`](../../../../engine/crates/layerfs-nfs/src/kernel/mutation.rs) |
| Inode number | Root is inode 1; any other serial is serial + 1 | `fileid`: the same number, so a git index written through one route matches the other | [`number.rs`](../../../../core/crates/layerfs-content/src/filesystem/name/number.rs) |
| Hard links | Aliases share one serial, so one kernel inode | Aliases share one serial, so one `fileid` | [`link.rs`](../../../../engine/crates/layerfs-vfs/src/requests/link.rs), [`attributes.rs`](../../../../engine/crates/layerfs-nfs/src/protocol/attributes.rs) |
| Ticket release | After the one reply attempt (fuser reports no send result) | After `write_record` returns | [`coherence.rs`](../../../../engine/crates/layerfs-fuse/src/request/coherence.rs), [`server.rs`](../../../../engine/crates/layerfs-nfs/src/server.rs) |
| After a Commit installs a root other than the one shown | `inval_inode` / `inval_entry` per stale serial or name before the answer | Mode-preserving SETATTR refresh through the client, after the answer and best effort (at most 4,096 inodes) | [`invalidate.rs`](../../../../engine/crates/layerfs-daemon/src/workspace/fuse/invalidate.rs); [FUSE](fuse.md), [NFS](nfs.md) |
| Durability of a reply | `FLUSH`/`FSYNC`/`FSYNCDIR` answer `ENOSYS` once; the kernel then reports success and stops sending them | WRITE answers `FILE_SYNC`, meaning published, but the client can hold a finished `write(2)` until the file is closed; the daemon flushes the client before each Commit and status: the flush helper when set, else the export volume's own flush (`sync_volume_np(<dir>, SYNC_VOLUME_WAIT)` on macOS, `sync(2)` elsewhere); a failed flush refuses the Commit as `Failed` at `commit:flush`, and a status says so in `drain` | [`flush.rs`](../../../../engine/crates/layerfs-vfs/src/requests/flush.rs), [`mutation.rs`](../../../../engine/crates/layerfs-nfs/src/procedures/mutation.rs), [`nfs/flush.rs`](../../../../engine/crates/layerfs-daemon/src/workspace/nfs/flush.rs) |

An install of the Workspace's own captured root sends nothing: the tree the
mount shows is unchanged. The overlay is disposable and never synchronized to
stable media.

### Native Windows via WinFsp

This x64 MSVC route runs one dispatcher per live disk. The Windows
[CLI and Node package](../../api/front-ends/README.md#windows-winfsp-preview)
start the [authenticated owner](../../../../engine/crates/layerfs-service/src/listener.rs)
from one trusted installation. The private test entry remains available.
Only control requests cross the per-disk connection.

```text
 Windows client -> drive -> WinFsp -> layerfs-winfsp -> VFS mount ports
                                                             |
 CLI or Node -> controller -> disk owner -> daemon -> Workspace + Store
```

* The [controller](../../../../engine/crates/layerfs-service/src/owner.rs)
  reserves a free drive, starts the matching [disk child](../../../../engine/crates/layerfs-service/src/disk.rs)
  and watches its original process handle. The child runs the dispatcher.
  The data path stays inside that process. Before exposing the first
  writable or deletable handle or changing a name, the adapter signals
  possible edits through the private pipe. A confirmed Commit, including
  an unchanged result, can clear that flag while admission is paused.
* After a confirmed abnormal exit the controller can take over once. It
  checks for queued changes, a complete stream, the original free letter,
  a fresh directory and the exact confirmed Branch snapshot, including its
  head and root. The replacement gets its own engine identity. The client
  keeps its Workspace handle. Open file handles and unpublished bytes do
  not transfer. An ambiguous mutation, occupied name, moved Branch or lost
  controller stops recovery. The controller never replays a call.
* [Entry](../../../../engine/crates/layerfs-service/src/foreground.rs)
  accepts `--winfsp-stdio <absolute Store path>` in a fresh private scratch
  directory. The controller provisions WinFsp and owns both anonymous pipes.
  It sends `LFW1`, a mode byte (0 read only, 1 writable), the 17 Branch ID
  bytes, 32 binding bytes and 32 cursor bytes. Keep keys out of arguments
  and logs. This is internal, single-user test control. It installs no
  system service, listener, Shell extension or general-purpose command host.
* [Disk](../../../../engine/crates/layerfs-daemon/src/workspace/windows.rs)
  opens a private local SQLite Store in Normal mode, binds a fresh Workspace,
  admits its kernel mount, then starts one dispatcher on one checked free
  drive letter. `READY <pid> <drive> <head>` acknowledges startup. A missing
  head prints as `-`. A racing device claim fails without another attempt.
  The disk uses the Store service's bounded immutable object cache
  (SDK_CACHE_BYTES, currently 16 MiB). This admits demand-driven sibling
  reads without scanning a directory or reading file data at mount.
* [Adapter](../../../../engine/crates/layerfs-winfsp/src) forwards real opens,
  bounded reads and writes, EOF changes, create, rename and delete through
  the common ports. Names are case sensitive and case preserving. Directory
  replies resume after a name, obtain dot entries by serial and merge
  inherited attributes with overlay rows. A reply publishes no numeric
  cookies. The disk declares 4 TiB as FUSE and NFS do. Physical capacity
  and write admission are independent of the declared value.
* [Open](../../../../engine/crates/layerfs-winfsp/src/opening.rs) takes
  one live lookup per path component. Each lookup checks its parent.
  The Windows [path visit](../../../../engine/crates/layerfs-overlay/src/kernel/visit.rs)
  decides up to eight components over the same rows. A successful Open
  takes the entire chain in order in the deciding job. A security query
  by name takes no lookup reference. A refusal or a need for base facts
  publishes no part of the chain. Base I/O still runs outside the owner.
  Longer paths use ordinary component visits. A root path uses Getattr.
  A regular file opened solely for metadata or deletion keeps the exact
  chain and the admission visit until Close. It cannot read or write
  data. Directory, data and execute opens require real descriptors.
* On the [private disk](../../../../engine/crates/layerfs-daemon/src/workspace/windows.rs)
  only the callbacks change the view and publication requires quiet
  admission. A [handle](../../../../engine/crates/layerfs-winfsp/src/handles.rs)
  can answer GetFileInfo from its Open after checking mount identity,
  the fence and request admission. Its disk generation must still match
  with no writer in progress. Every mutation advances that generation
  before the engine call and counts as in progress until completion.
  The guard covers aliases and changes through earlier opens. Created
  handles, overlapping mutations, poisoned counters, exhausted generations
  and other hosts require a fresh Getattr. No name or miss is cached.
* [Windows directory coverage](../../../../engine/crates/layerfs-service/tests/winfsp_native.rs)
  uses a live mount with 1,057 names of varying UTF-16 lengths. It
  checks complete enumeration, including a size change during an
  open scan, deletion across buffers, reuse of a name, a rename,
  Commit and remount. The client checks every file and an empty directory.
* Driver file information expires immediately on every writable disk.
  Only the private read-only disk, pinned to a single snapshot for its
  lifetime, permits one second of file information reuse. The security,
  directory reply, volume, stream and extended attribute timeouts remain
  zero. Each [read](../../../../engine/crates/layerfs-winfsp/src/data.rs)
  copies directly from the owned engine window into the driver buffer.
* The [deciding visit](../../../../engine/crates/layerfs-vfs/src/operations/kernel/visit.rs)
  checks the open source and any replacement against the same rows as the
  mutation. A pending deletion checks only. Delete Cleanup guards the
  identity again. Close releases any data or directory descriptor and
  every lookup reference, including on metadata-only handles.
* The driver can skip Cleanup for an unmodified handle. Delete and
  modification callbacks keep their original responsibilities. A program
  such as Git can close a read handle before unmapping its last view.
  The [reader list](../../../../engine/crates/layerfs-winfsp/src/mapped_reads.rs)
  tracks read-only data readers from Open to Close. Once per pending
  name during Commit or unmount,
  the service can open existing file attributes on its original WinFsp
  volume and immediately drop the handle. This gives the driver a final
  cache cleanup after the view disappears. No file data is read, no
  directory walk runs and no lock spans the open. The name never releases
  a descriptor. A live mapping, writer or delayed Close still owns its
  visit and can return Busy within the same admission budget.
* On the private test pipes send one byte per operation. `C` explicitly commits a writable Workspace
  and returns `COMMITTED <id>`, `CURRENT <head>` or `CONFLICT`. A read-only
  disk answers `READONLY`. Commit and `U` (terminal unmount) both require a
  quiet interval through the final Close. `BUSY` keeps the same disk usable.
  Unmount discards uncommitted changes. `CLOSED` requires the dispatcher
  acknowledgement, absent drive mapping, engine revocation, checked close
  and retirement. Losing the controller cannot initiate a Commit. Preserve
  uncertain files and outcomes. Never replay an unacknowledged operation.
* Windows checks [the live overlay](../../../../engine/crates/layerfs-overlay/src/backing/windows.rs)
  before file retirement. Logical close, kernel revocation and the release
  of base readers, captures, operation owners and publication tickets must
  all be established. The file still requires a successful SQLite close
  and identity verification through its original handle. The shared
  cleanup observation reports whether the file is already gone.
* The boundary covers single-user regular files and directories. Windows
  security descriptors, alternate data streams, reparse points, Unix links,
  case folding, install/upgrade, dirty recovery and public distribution remain outside this route.

Build with the official WinFsp x64 SDK import library directory in
`WINFSP_LIB`. The test host needs the matching signed runtime on its DLL
search path, an ordinary user, free drive letters and a fresh private NTFS
directory in `LAYERFS_TEST_NTFS_ROOT`. Set TEMP and TMP inside that root.

```powershell
cargo build --locked -p layerfs-service --features winfsp
cargo test --locked -p layerfs-winfsp -p layerfs-service --features layerfs-service/winfsp --no-run --test winfsp_native --test winfsp_drive --test winfsp_abi
```

[Native cases](../../../../engine/crates/layerfs-service/tests/winfsp_native.rs)
run one at a time under a process-tree deadline of at most 120 seconds.
The `attributes::live_attributes` case holds metadata and directory
handles through changes, checks delete on final Cleanup, and reopens
the committed tree on another disk. The same
[test module](../../../../engine/crates/layerfs-service/tests/winfsp_native/live_attributes.rs)
covers reads across window boundaries, EOF, changes from two existing
writers, short and long paths, and simultaneous old and new snapshots.
Run each staged test executable with `--test-threads=1`. For native cases add
`--ignored --exact <name> --nocapture`. Stage the service beside the native
test. The `ordinary_path` test also needs the adjacent `winfsp-shell.exe`,
built from [the Shell client](../../../../engine/crates/layerfs-service/tests/winfsp_native/shell.cpp)
with MSVC, Unicode source, C++17, shell32, ole32 and uuid. The client issues
file and directory renames through the installed Windows Shell. It does
not inject input. Compare the Rust layout output to
[the C probe](../../../../engine/crates/layerfs-winfsp/tests/abi/winfsp_layout.c)
built against that same WinFsp release.

### Windows session drive comparison

Use a dedicated Windows x64 build in a fresh private NTFS directory under
an ordinary logon. The optional `layerfs-winfsp/session-drive` feature
selects one drive publisher at compile time. It is reserved for an isolated
comparison. The regular `winfsp` build still uses the WinFsp mount point
calls. Do not install the comparison binary in a running host or enable it
in distribution builds. Cargo's `--all-features` also selects this experiment.
For a standard build enable only the usual `winfsp` feature. Stage the two
builds in separate directories and verify the service and test hashes.

The dispatcher creates one temporary, non-inheritable DOS link in its own
logon namespace. Its target comes only from the validated WinFsp volume
name. The existing drive reservation, mask and device-name checks still
apply. `NtCreateSymbolicLinkObject` creates the local name exclusively.
A name conflict, invalid target or mismatched readback fails this attempt.
There is no overwrite, alternative letter or fallback. An existing global
alias is checked before publication. The local link cannot reserve the
global namespace against a simultaneous change by another logon.

The comparison omits the explicit drive arrival notification. Explorer and
other applications can still discover and open the drive. A live reader
continues to block unmount. On startup failure or shutdown the dispatcher
drops only its own link handle. Process exit releases that handle as well.
Loss of the drive letter alone never confirms unmount. Keep an unconfirmed
overlay after a crash. Never disconnect a drive by name to finish a test.

For the comparison, use the same prerequisites as above and an empty
target directory. Build the service and all three test executables first.

```powershell
cargo build --locked -p layerfs-service -p layerfs-winfsp --features layerfs-service/winfsp,layerfs-winfsp/session-drive
cargo test --locked -p layerfs-service -p layerfs-winfsp --features layerfs-service/winfsp,layerfs-winfsp/session-drive --test winfsp_drive --test winfsp_native --test winfsp_abi --no-run
```

Set `LAYERFS_TEST_DRIVE_PROBE` to the absolute path to that build's
`winfsp_drive` test executable. In `winfsp_native`, select
`temporary_drive_owner_exit` and `temporary_drive_active_root` separately
with `--ignored --exact --nocapture --test-threads=1` and a 120 s limit
for each process tree. The first terminates only its own child, checks the
device name and mask, and reads the committed content after remount.
The second holds a real root handle through a Busy response and verifies a
normal release after the reader closes. Both check competing claims from
a separate process.

## Invariants

| Rule | Enforced by |
| --- | --- |
| The kernel decides access: `allow_other,default_permissions` (on `fuse-user` no `allow_other` unless the mount asked for it, `--allow-other`, #1207: only the owner's identity enters; with it, any identity under the mode bits); the library uid filter is off (`SessionACL::All`) | [`mount.rs`](../../../../engine/crates/layerfs-fuse/src/mount.rs), [`attach.rs`](../../../../engine/crates/layerfs-fuse/src/session/attach.rs) |
| Every inode shows the configured command uid and gid; a chown to anything else is `EPERM`; mode bits beyond `0o7777` and special files are refused | [`unsupported.rs`](../../../../engine/crates/layerfs-vfs/src/requests/unsupported.rs), [`create.rs`](../../../../engine/crates/layerfs-vfs/src/requests/create.rs) |
| Stable identity: one serial per inode for the mount's life, across rename, Commit and install; NFS handles are stable per mount and stale across mounts | [`attributes.rs`](../../../../engine/crates/layerfs-fuse/src/attributes.rs), [`handle.rs`](../../../../engine/crates/layerfs-nfs/src/protocol/handle.rs) |
| Exact request ownership: each received unit has one disposition; a failure is retained with its future and inputs, never replayed | [`requests.rs`](../../../../engine/crates/layerfs-fuse/src/dispatch/requests.rs), [`failure.rs`](../../../../engine/crates/layerfs-fuse/src/request/failure.rs) |
| Exact open and lookup ownership: OPEN/OPENDIR record a descriptor in their deciding job, RELEASE/RELEASEDIR/FORGET give it back; a stopped fence never refuses disposal | [`mount.rs`](../../../../engine/crates/layerfs-vfs/src/ports/mount.rs), [`references.rs`](../../../../engine/crates/layerfs-nfs/src/kernel/references.rs) |
| A mutation takes effect at the commit of its one owner job; the reply is built from that job's values and a published mutation is never undone | [`coherence.rs`](../../../../engine/crates/layerfs-fuse/src/request/coherence.rs) |
| READDIR publishes exactly the accepted names as offsets before its reply | [`directory.rs`](../../../../engine/crates/layerfs-vfs/src/requests/directory.rs) |
| Kernel writeback is off by default: `FUSE_WRITEBACK_CACHE` is selected only for a mount attached with `writeback: true` (FUSE only; the NFS route and a kernel without it refuse `Unsupported`). Without it every `write(2)` is published before it returns; with it the kernel holds dirty pages until `close`, `fsync`, `msync` or the daemon's drain before a Commit or status | [`mount.rs`](../../../../engine/crates/layerfs-fuse/src/mount.rs), [`writeback.rs`](../../../../engine/crates/layerfs-daemon/src/workspace/writeback.rs), [FUSE](fuse.md#writeback-mounts) |
| FUSE uses the pinned organization fork directly | [`layerfs-fuse/Cargo.toml`](../../../../engine/crates/layerfs-fuse/Cargo.toml), [`Cargo.lock`](../../../../Cargo.lock), checked by [`check_product_boundary.py`](../../../../tools/check_product_boundary.py); see [FUSE](fuse.md#fuser-git-dependency) |
| Filesystem access needs no Exec registration: any process that sees the mount is served the same way | [`mount.rs`](../../../../engine/crates/layerfs-vfs/src/ports/mount.rs) (no command crosses `RequestServices`), [engine guide](../../../../engine/AGENTS.md) |

## Limits and failures

| Limit or failure | Value or error | Source |
| --- | --- | --- |
| READ and WRITE window | `READ_WINDOW` 128 KiB, `WRITE_WINDOW` 256 KiB; FUSE negotiates `READ_WINDOW` as `max_write`; larger is `EINVAL` | [`types.rs`](../../../../engine/crates/layerfs-overlay/src/contract/types.rs), [`callbacks.rs`](../../../../engine/crates/layerfs-fuse/src/request/callbacks.rs) |
| FUSE input per request | `MAX_INPUT_BYTES` = `READ_WINDOW` + 510; more is `ENOTCONN` | [`disposition.rs`](../../../../engine/crates/layerfs-fuse/src/dispatch/disposition.rs) |
| Name length | 255 bytes; longer is `ENAMETOOLONG` / `NFS3ERR_NAMETOOLONG` | [`callbacks.rs`](../../../../engine/crates/layerfs-fuse/src/request/callbacks.rs), [`mutation.rs`](../../../../engine/crates/layerfs-nfs/src/kernel/mutation.rs) |
| Symlink target | Shorter than one page (FUSE: negotiated page size; NFS: `LINK_PAGE` 4096); else `ENAMETOOLONG` | [`create.rs`](../../../../engine/crates/layerfs-vfs/src/requests/create.rs), [`mutation.rs`](../../../../engine/crates/layerfs-nfs/src/kernel/mutation.rs) |
| Serial allocator contended | `EAGAIN` / `NFS3ERR_JUKEBOX`; nothing created | [`attributes.rs`](../../../../engine/crates/layerfs-fuse/src/attributes.rs), [`mutation.rs`](../../../../engine/crates/layerfs-nfs/src/kernel/mutation.rs) |
| Overlay full | `ENOSPC` / `NFS3ERR_NOSPC`, only for a known rollback | [`mutation.rs`](../../../../engine/crates/layerfs-vfs/src/requests/mutation.rs) |
| Store full when a create needs new inode serials | `ENOSPC` / `NFS3ERR_NOSPC`, only for a known rollback; nothing created, the mount serves on. While its range lasts, a create succeeds | [`ports.rs`](../../../../engine/crates/layerfs-daemon/src/ports.rs) |
| Failed base read of one request | `EIO` for that request; the mount keeps serving; recorded in `FailedDemands` | [`terminal.rs`](../../../../engine/crates/layerfs-fuse/src/request/terminal.rs) |
| Forced teardown | Waiting requests answer `ENOTCONN` | [`terminal.rs`](../../../../engine/crates/layerfs-fuse/src/request/terminal.rs) |
| STATFS / FSSTAT | Fixed declared values (2^30 blocks and files), not capacity | [`inline.rs`](../../../../engine/crates/layerfs-fuse/src/request/inline.rs), [`program.rs`](../../../../engine/crates/layerfs-nfs/src/procedures/program.rs) |
| NFS record and WRITE | `RECORD_LIMIT` 2 MiB per RPC record; `WRITE_LIMIT` 1 MiB per WRITE call | [`rpc.rs`](../../../../engine/crates/layerfs-nfs/src/protocol/rpc.rs), [`mutation.rs`](../../../../engine/crates/layerfs-nfs/src/procedures/mutation.rs) |
| NFS connections | `CONNECTIONS_HELD` 16 per export; one more takes the place of the oldest that has not named the export, else is closed at once | [`server.rs`](../../../../engine/crates/layerfs-nfs/src/server.rs) |
| NFS synthetic kernel | 65,536 lookup references (default), 1,024 file and 256 directory descriptors | [`references.rs`](../../../../engine/crates/layerfs-nfs/src/kernel/references.rs) |
| Application WAL SQLite database in an NFS Workspace (macOS) | First query fails `SQLITE_CANTOPEN` (14); convert to `journal_mode=DELETE` before import | [NFS](nfs.md) |
| FUSE route outside Linux | `attributes`, `mount`, `request` and `session` build on Linux only | [`lib.rs`](../../../../engine/crates/layerfs-fuse/src/lib.rs) |

## Demonstration

```text
 kernel_mount / kernel_coherence   (Linux, /dev/fuse, SYS_ADMIN)
   fixture Store + Branch -> daemon Service -> Mount -> Attach (real FUSE)
   -> ordinary fs calls by child commands (uid 65534), never registered
   -> Unmount (revoke, detach) -> checks
```

| Test or example | Command | Platform | Shows |
| --- | --- | --- | --- |
| [`mount.rs`](../../../../engine/crates/layerfs-daemon/tests/kernel/mount.rs) | `cargo +1.85.1 test --locked -p layerfs-daemon --test kernel mount -- --test-threads=1` | Linux, `/dev/fuse`, `SYS_ADMIN` | The complete root read through ordinary calls with exact modes, times, owners, listings, bytes and link targets; refusals; full drain; two Workspaces mounted independently |
| [`coherence.rs`](../../../../engine/crates/layerfs-daemon/tests/kernel/coherence.rs) | `cargo +1.85.1 test --locked -p layerfs-daemon --test kernel coherence -- --test-threads=1` | Linux, `/dev/fuse`, `SYS_ADMIN` | Shared-mapping stores are published; a LOOKUP racing create, unlink or rename never binds a stale inode; under concurrent append no size or read is behind a returned write and reads never shrink ([sizes in flight](fuse.md#sizes-while-a-write-is-in-flight)) |
| [`remove_dir_all.rs`](../../../../engine/crates/layerfs-daemon/tests/kernel/remove_dir_all.rs) | `cargo +1.85.1 test --locked -p layerfs-daemon --test kernel remove_dir_all -- --nocapture --test-threads=1` | Linux, `/dev/fuse` (`SYS_ADMIN` as root via direct mount, or `fusermount3` as an ordinary user) | High-concurrency `remove_dir_all` of a hardlink-heavy `node_modules/.pnpm` (3,500 packages, 32 removers): no request is retained, the doctor's `broken` stays null and the mount serves on (#1426) |
| [`fuse_user.rs`](../../../../engine/crates/layerfs-daemon/tests/standalone/fuse_user.rs) | `cargo +1.85.1 test --locked -p layerfs-daemon --test fuse_user -- --test-threads=1` | Linux, `/dev/fuse`, `fusermount3` (package `fuse3`); run as an ordinary user, or as root (the daemon and commands then run as `nobody`) | The real daemon on `fuse-user`: an explicit target adopted, served without `allow_other` (root is refused), committed and kept; an `allow_other` attach mounted with it (its mount row carries `allow_other`; run as root, root reads a file under the mode bits) when `/etc/fuse.conf` holds `user_allow_other`, else refused at `attach:allow-other` with its bind released and nothing mounted; the home's folder with writeback; a full target refused before any mount; a bound abort control on every Ready receipt, or a failed Attach with the mount removed and the bind released; another command identity refuses startup; a fake `fusermount3` first on the daemon's `PATH` that stalls is killed at `HELPER_WAIT` and the attach refused with nothing mounted; one that mounts but keeps the device has its mount found in the table and detached once |
| [`explicit_target.rs`](../../../../engine/crates/layerfs-daemon/tests/mounted/explicit_target.rs) | `cargo +1.85.1 test --locked -p layerfs-daemon --test mounted explicit_target -- --test-threads=1` | Linux, `/dev/fuse`, `SYS_ADMIN` | The direct route at an explicit target: a full one refused at `attach:target`, an empty one adopted, served through `allow_other` and kept after unmount; a held target refused to a second Workspace, sequential or racing, with nothing stacked, and freed by the unmount; a tmpfs mount point and a symbolic link refused; a target under a hung (unserved) FUSE mount stalls only its own attach while another attach and an unmount proceed |
| [`daemon.rs`](../../../../engine/crates/layerfs-nfs/tests/export/daemon.rs) `explicit_target` | `cargo +1.85.1 test --locked -p layerfs-nfs --test export explicit_target` | macOS, Linux (recording helpers) | The NFS route at an explicit target: refusals before any helper, adoption, and one Workspace holding a target (sequential, another spelling, racing; freed at unmount) |
| [`daemon.rs`](../../../../engine/crates/layerfs-nfs/tests/export/daemon.rs) `path` | `cargo +1.85.1 test --locked -p layerfs-nfs --test export path` | macOS, Linux (recording helpers) | Each NFS export is mounted by its own random path alone: MNT of `/` or of another export's path is refused, EXPORT lists nothing, and a failed mount helper's report hides the path |
| [`connections.rs`](../../../../engine/crates/layerfs-nfs/tests/export/connections.rs) | `cargo +1.85.1 test --locked -p layerfs-nfs --test export connections` | any (in-process loopback export, no kernel mount) | With every connection taken, a new one takes the place of the oldest that has not named the export (by its path or a handle), and is closed when every one has; a client is served on beside others that keep connecting, a closed connection frees its slot, and a full export stops promptly |
| [`dispatch.rs`](../../../../engine/crates/layerfs-fuse/tests/request/dispatch.rs) | `cargo +1.85.1 test --locked -p layerfs-fuse --test request dispatch` | any (no kernel) | A parked request resumes on its own thread and drain waits for it; a panic keeps its future and another mount stays usable |
| [`wait.rs`](../../../../engine/crates/layerfs-vfs/tests/kernel/wait.rs) | `cargo +1.85.1 test --locked -p layerfs-vfs --test kernel wait` | any | A ready future answers at its first poll; one that is not parks its thread and is polled again there |
| [`protocol.rs`](../../../../engine/crates/layerfs-nfs/tests/export/protocol.rs) | `cargo +1.85.1 test --locked -p layerfs-nfs --test export protocol` | any (no network) | XDR round trips and bounds, fragment joining and `RECORD_LIMIT`, `AUTH_UNIX` headers, handles stable per mount and stale after it |
| [`write.rs`](../../../../engine/crates/layerfs-nfs/tests/standalone/write.rs) | `cargo +1.85.1 test --locked -p layerfs-nfs --test write` | any (in-process loopback export, no kernel mount) | Every changing NFS procedure; tickets released only after the reply; silly renames and AppleDouble names |
| [`view.rs`](../../../../engine/crates/layerfs-nfs/tests/apple_double/view.rs) | `cargo +1.85.1 test --locked -p layerfs-nfs --test apple_double view` | any (in-process loopback export, no kernel mount) | A `._` file the Workspace holds is listed, read, written, replaced and removed as any other file and committed; a new companion still stays in export memory |
| [`refresh.rs`](../../../../engine/crates/layerfs-nfs/tests/export/refresh.rs) | `cargo +1.85.1 test --locked -p layerfs-nfs --test export refresh` | any (in-process loopback export, no kernel mount) | A refresh chmod changes nothing; a user chmod inside the mark window is applied and the refresh chmod after it does not undo it |

Run each under a wall timeout of at most 120 s, each kernel binary alone in a
container with `--device /dev/fuse --cap-add SYS_ADMIN --security-opt
apparmor=unconfined`, as the removed nightly CI lane did.

## Pages

| Page | What it covers |
| --- | --- |
| [FUSE](fuse.md) | Session startup, drain and forced stop, dispatch, requests and replies, mount syscalls, invalidation, and the authorized fuser 0.18.0 patches. |
| [NFS](nfs.md) | The loopback NFSv3 export: server, RPC/XDR, handles, directories, changes, refresh after install, AppleDouble files, mount options and application SQLite on NFS. |
