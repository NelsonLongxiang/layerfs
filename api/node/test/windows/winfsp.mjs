// Run on an isolated private NTFS directory with the staged Windows package.
// Every CLI call is a new process. Every SDK call enters the real native addon.
import { strict as assert } from "node:assert";
import { promisify } from "node:util";
import { execFile, spawnSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import {
  closeSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, renameSync, statSync, writeFileSync,
} from "node:fs";
import { dirname, isAbsolute, join } from "node:path";
import { fileURLToPath } from "node:url";
import { setTimeout as sleep } from "node:timers/promises";

const recoveryPlans = [
  "recover","readonly_recovery","lower","again","dirty","dirty_queued",
  "changed_branch","lost_guard","open_writer","dirty_name","occupied","unchanged_recovery",
];
const plan = process.argv[2];
const dir = process.env.LAYERFS_TEST_NTFS_ROOT;
assert.equal(process.platform, "win32");
assert.ok(dir && isAbsolute(dir));
assert.ok([...recoveryPlans,"simultaneous","cli", "sdk", "mixed", "busy", "missing", "parallel", "handoff", "defaults", "missing_sdk"].includes(plan));
assert.equal(readdirSync(dir).length, 0);
const root = join(dir, "layer-root");
mkdirSync(root);
const input = join(dir, "source");
mkdirSync(input);
const original = Buffer.from("existing file\r\nsecond line\r\n");
const changed = Buffer.concat([Buffer.from("WinFsp 读回 " + plan + "\r\n"), randomBytes(8131), Buffer.from([0, 255])]);
const hash = (data) => createHash("sha256").update(data).digest("hex");
const event = (label, fields) => console.log(JSON.stringify({ plan, label, ...fields }));
writeFileSync(join(input, "existing.txt"), original, { flag: "wx" });
const project = "demo/app";
const branch = "task";
const cliPath = process.env.LAYERFS_TEST_CLI ?? fileURLToPath(new URL("./bin/layerfs.exe", import.meta.url));
const cli = (family, call, args, opts = {}) => {
  const words = [family, call, ...args, ...(plan === "defaults" ? [] : ["--detail"]), "--json"];
  for (const [key, value] of Object.entries(opts)) {
    if (value === false) continue;
    words.push("--" + key.replaceAll("_", "-"));
    if (value !== true) words.push(String(value));
  }
  const p = spawnSync(cliPath, words, {
    encoding: "utf8", windowsHide: true, timeout: 22000, env: {
      ...process.env, LAYERFS_ROOT: root, LAYERFS_CALLER: "winfsp-cli",
    },
  });
  if (p.error) throw p.error;
  if (p.status !== 0) {
    if (p.status !== 125) assert.fail([words[0], words[1], p.status, p.stdout, p.stderr].join(" "));
    const refusal = JSON.parse(p.stderr);
    throw Object.assign(new Error(p.stderr), { code: refusal.error });
  }
  return JSON.parse(p.stdout);
};

// Exercise a new SDK process returning its one answer on a captured pipe.
function startInSeparateNode(root, project, branch) {
  const script = [
    'import layerfs from "@layerfs/node";',
    'const client = layerfs.client({ root: process.env.LAYERFS_ROOT });',
    'const [project, branch] = process.argv.slice(1);',
    'const result = await client.workspace.mount(project, branch, { host:true, writable:true, detail:true });',
    'layerfs.close();',
    'console.log(JSON.stringify(result));',
  ].join("\n");
  const response = spawnSync(process.execPath, ["--input-type=module","-e",script,project,branch], {
    cwd: fileURLToPath(new URL("./", import.meta.url)),
    encoding:"utf8", windowsHide:true, timeout:22000,
    env: { ...process.env, LAYERFS_ROOT:root, LAYERFS_CALLER:"winfsp-sdk" },
  });
  if (response.error) throw response.error;
  assert.equal(response.status, 0, response.stderr);
  const result = JSON.parse(response.stdout);
  event("workspace.mount", { who:"separate-node", ...result });
  return result;
}

let sdk;
let client;
if (plan !== "cli" && plan !== "missing") {
  // Exercise the documented, unscoped default client in this isolated process.
  if (plan === "defaults") process.env.LAYERFS_ROOT = root;
  sdk = (await import("@layerfs/node")).default;
  client = sdk.client({ root });
  const list = sdk.table.map(({ family, call }) => family + "." + call);
  assert.deepEqual(list.sort(), [
    "branch.fork", "commit.get", "home.get", "home.init", "project.init", "store.create",
    "workspace.commit", "workspace.mount", "workspace.status", "workspace.unmount",
  ]);
  event("sdk", { node: process.version, calls: list });
}
async function run(who, method, args = [], options = {}) {
  const [f, c] = method.split(".");
  const answer = who === "cli"
    ? cli(f, c, args, options)
    : await client[f][c](...args, { detail: true, caller: "winfsp-sdk", ...options });
  event(method, { who, ...answer });
  return answer;
}

const owner = plan === "sdk" || plan === "busy" || plan === "missing_sdk" ? "sdk" : "cli";
const other = plan === "mixed" || plan === "parallel" ? "sdk" : owner;
const active = (ws) => join(root,"windows-winfsp",ws.slice(5),"runtime");
const mount = async (who, writable = true, name = branch) => {
  const disk = plan === "handoff" && writable
    ? startInSeparateNode(root, project, name)
    : await run(who,"workspace.mount",[project, name],{host:true, writable});
  assert.match(disk.workspace, /^host:[0-9a-f]{64}$/);
  assert.match(disk.path, /^[D-Z]:\\$/);
  assert.equal(disk.outcome, "mounted");
  assert.equal(disk.branch, name);
  assert.equal(disk.project, project);
  assert.equal(disk.read_only, !writable);
  assert.ok(disk.pid > 0);
  assert.ok(statSync(disk.path).isDirectory());
  assert.deepEqual(readdirSync(active(disk.workspace)).filter(x => x.endsWith(".sqlite")).sort(),["1.sqlite","2.sqlite"]);
  return disk;
};
const closed = async (who, disk) => {
  const release = plan === "defaults" && who === "sdk"
    ? await sdk.workspace.unmount(disk.workspace)
    : await run(who, "workspace.unmount", [disk.workspace]);
  assert.equal(release.unmounted, true);
  assert.equal(existsSync(disk.path), false);
  assert.deepEqual(readdirSync(active(disk.workspace)), []);
  // A completed release is not a cached Ready. Wait only for process teardown.
  for (let i=0;i<100;i++) {
    let ended=false;
    try { process.kill(disk.pid, 0); } catch(e) { if(e.code!=="ESRCH")throw e;ended=true; }
    if(ended && (disk.controller_pid === undefined || gone(disk.controller_pid))) { event("closed",{pid:disk.pid,drive:disk.path,overlays:0});return; }
    await sleep(25);
  }
  assert.fail("service remained after release");
};
async function expect(code, fn) {
  await assert.rejects(fn, (error) => {
    if(error.code!==code) throw error;
    event("refused", {code});
    return true;
  });
}

// Fault injection only for a just-created private service in this test installation.
// Keep the verified process handle through termination and exit observation.
function endService(pid, after, service) {
  assert.ok(Number.isSafeInteger(pid) && pid > 0);
  const verify = [
    "$ErrorActionPreference='Stop'",
    "$p = [Diagnostics.Process]::GetProcessById([int]$env:TEST_FSP_PID)",
    "$null = $p.Handle",
    "if ($p.HasExited -or $p.SessionId -ne [Diagnostics.Process]::GetCurrentProcess().SessionId) { throw 'session' }",
    "if ($p.MainModule.FileName -ne $env:TEST_FSP_IMAGE -or $p.ProcessName -ne 'layerfs-service') { throw 'image' }",
    "if ($p.StartTime.ToUniversalTime() -lt [DateTimeOffset]::FromUnixTimeMilliseconds([long]$env:TEST_FSP_SINCE).UtcDateTime) { throw 'start' }",
    "$p.Kill()",
    "if (!$p.WaitForExit(5000)) { throw 'not terminated' }",
    "Write-Output $p.Id",
  ].join("\n");
  const serviceExe = join(service,"layerfs-service.exe");
  const r = spawnSync(join(process.env.SystemRoot,"System32","WindowsPowerShell","v1.0","powershell.exe"),
    ["-NoLogo","-NoProfile","-NonInteractive","-Command",verify], {
      encoding:"utf8", timeout:9500, windowsHide:true,
      env:{...process.env,TEST_FSP_PID:String(pid),TEST_FSP_IMAGE:serviceExe,TEST_FSP_SINCE:String(after)},
    });
  if (r.error) throw r.error;
  assert.equal(r.status, 0, r.stderr);
  assert.equal(Number(r.stdout.trim()), pid);
  event("terminated",{pid});
}

// Observe only physical readiness or confirmed process exit, never repeat
// a failed LayerFS operation. All test processes share the outer job deadline.
async function readyWhen(observe, what) {
  for (let i = 0; i < 320; i++) {
    if (observe()) return;
    await sleep(25);
  }
  assert.fail(what);
}

function gone(pid) {
  try { process.kill(pid, 0); } catch (e) {
    if (e.code !== "ESRCH") throw e;
    return true;
  }
  return false;
}

async function recovery() {
  const bin = dirname(cliPath);
  const since = Date.now();
  // The letter test makes a higher letter available before the loss.
  const higher = plan === "lower" ? await mount("sdk",false) : null;
  const disk = await mount("cli", !["readonly_recovery","lower"].includes(plan));
  const old = active(disk.workspace);
  const files = () => assert.deepEqual(readdirSync(old).sort(), ["1.sqlite","2.sqlite"]);
  const next = join(dirname(old), "recovered");
  const target = join(disk.path,"existing.txt");
  assert.deepEqual(readFileSync(target), original);
  assert.equal(disk.recovered, false);
  const guard = disk.controller_pid;
  assert.ok(guard > 0 && guard !== disk.pid);
  if (higher) {
    assert.ok(higher.path > disk.path);
    await closed("sdk", higher);
  }
  let last = disk.commit;
  let expected = original;
  if (["recover","dirty","dirty_queued","again"].includes(plan)) {
    writeFileSync(target,changed);
    const saved = await run("sdk","workspace.commit",[disk.workspace],{message:"before fault"});
    assert.equal(saved.outcome, "committed");
    last = saved.commit;
    expected = changed;
  }
  if (plan === "dirty" || plan === "dirty_queued") {
    writeFileSync(target,"uncommitted");
    if (plan === "dirty") assert.equal((await run("sdk","workspace.status",[disk.workspace])).commit,last);
  }
  if (plan === "changed_branch") {
    const separate = await mount("sdk",true);
    assert.notEqual(disk.path,separate.path);
    writeFileSync(join(separate.path,"existing.txt"),changed);
    const moved = await run("sdk","workspace.commit",[separate.workspace],{message:"other owner"});
    assert.notEqual(moved.commit,disk.commit);
    await closed("cli",separate);
    assert.deepEqual(readFileSync(target),original);
    last = moved.commit;
    expected = changed;
  }
  if (plan === "dirty_name") {
    const moved = join(disk.path,"moved.txt");
    renameSync(target,moved);
    assert.deepEqual(readFileSync(moved),original);
    assert(!existsSync(target));
  }
  if (plan === "occupied") {
    mkdirSync(next);
    writeFileSync(join(next,"foreign"),"keep",{flag:"wx"});
  }
  if (plan === "unchanged_recovery") {
    closeSync(openSync(target,"r+"));
    const noEdit = await run("cli","workspace.commit",[disk.workspace]);
    assert.equal(noEdit.outcome,"unchanged");
    assert.equal(noEdit.commit,last);
  }
  const held = plan === "open_writer" ? openSync(target,"r+") : undefined;
  endService(plan === "lost_guard" ? guard : disk.pid, since, bin);
  if (held !== undefined) closeSync(held);
  if (["dirty","dirty_queued","changed_branch","lost_guard","open_writer","dirty_name","occupied"].includes(plan)) {
    await readyWhen(() => gone(guard) && gone(disk.pid) && !existsSync(disk.path),"unsafe recovery or stale process");
    files();
    await expect("Unavailable",()=>run("sdk","workspace.status",[disk.workspace]));
    if (plan === "occupied") {
      assert.deepEqual(readdirSync(next),["foreign"]);
      assert.equal(readFileSync(join(next,"foreign"),"utf8"),"keep");
    }
    event("retained",{path:disk.path,serviceAvailable:false,files:2});
  } else {
    // Ordinary file access must succeed without first asking the controller.
    await readyWhen(() => existsSync(join(next,"1.sqlite")) && existsSync(target),"no autonomous recovery");
    assert.deepEqual(readFileSync(target),expected);
    event("direct_read",{path:disk.path,bytes:expected.length,sha256:hash(expected)});
    const current = await run("sdk","workspace.status",[disk.workspace]);
    assert.equal(current.workspace,disk.workspace);
    assert.equal(current.path,disk.path);
    assert.equal(current.pid,guard);
    assert.equal(current.controller_pid,guard);
    assert.equal(current.recovered,true);
    assert.equal(current.read_only,disk.read_only);
    assert.equal(current.commit,last);
    assert.deepEqual(readdirSync(next).sort(),["1.sqlite","2.sqlite"]);
    files();
    if (plan === "again") {
      endService(current.pid,since,bin);
      await readyWhen(()=>!existsSync(disk.path) && gone(guard),"restart loop");
      assert.deepEqual(readdirSync(next).sort(),["1.sqlite","2.sqlite"]);
      await expect("Unavailable",()=>run("cli","workspace.status",[disk.workspace]));
    } else {
      if (disk.read_only) {
        assert.throws(()=>writeFileSync(target,"rejected"),e=>["EACCES","EPERM","EROFS"].includes(e.code));
        await expect("Unsupported",()=>run("cli","workspace.commit",[disk.workspace]));
      } else {
        expected = Buffer.concat([expected,Buffer.from("after recovery")]);
        writeFileSync(target,expected);
        const saved = await run("cli","workspace.commit",[disk.workspace],{message:"after fault"});
        assert.equal(saved.parent,last);
        last = saved.commit;
      }
      const answer = await run("cli","workspace.unmount",[disk.workspace]);
      assert.equal(answer.unmounted,true);
      await readyWhen(()=>gone(guard) && !existsSync(disk.path),"replacement did not close");
      assert.deepEqual(readdirSync(next),[]);
      files();
    }
  }
  // A new, explicit mount must see the last known Commit, never an implicit
  // save of the discarded dirty bytes. Prove this with a separate controller.
  const fresh = await mount("sdk",false);
  assert.notEqual(fresh.workspace,disk.workspace);
  assert.equal(fresh.commit,last);
  assert.deepEqual(readFileSync(join(fresh.path,"existing.txt")),expected);
  await closed("cli",fresh);
  assert.deepEqual(readFileSync(join(input,"existing.txt")),original);
  event("verified",{commit:last,sha256:hash(expected),originalPid:disk.pid,controllerPid:guard,drive:disk.path});
}

const home = await run(owner, "home.init");
const info = await run(owner, "home.get");
assert.equal(info.state, "ready");
assert.equal(info.home, home.home);
const store = await run(owner,"store.create",["demo"]);
assert.equal(store.ok, true);
if (plan !== "defaults") assert.equal(store.profile, "normal");
const init = await run(owner, "project.init", [project, input]);
const fork = await run(owner, "branch.fork", [project, branch]);
assert.equal(init.commit,fork.commit);
async function simultaneous() {
  const runFile = promisify(execFile);
  const launched = await Promise.allSettled(Array.from({length: 4}, () => runFile(cliPath,
    ["workspace","mount",project,branch,"--host","--detail","--json"], {
      encoding:"utf8", windowsHide:true, timeout:22000, env: {
        ...process.env, LAYERFS_ROOT:root, LAYERFS_CALLER:"winfsp-cli",
      },
    }).then(result => JSON.parse(result.stdout))));
  const live = launched.filter(r => r.status === "fulfilled").map(r => r.value);
  const failures = launched.filter(r => r.status === "rejected").map(r => r.reason.stderr);
  event("simultaneous", { paths:live.map(r=>r.path), failures });
  for (const key of ["workspace","path","pid","controller_pid"]) {
    assert.equal(new Set(live.map(r=>r[key])).size,live.length);
  }
  for (const disk of live) {
    assert.equal(disk.read_only,true);
    assert.equal(disk.recovered,false);
    assert.deepEqual(readFileSync(join(disk.path,"existing.txt")),original);
    assert.equal((await run("sdk","workspace.status",[disk.workspace])).pid,disk.pid);
    await closed("cli",disk);
  }
  assert.deepEqual(failures,[]);
  assert.equal(live.length,4);
  event("verified",{drives:live.length});
}

if (plan === "simultaneous") {
  await simultaneous();
} else if (recoveryPlans.includes(plan)) {
  await recovery();
} else if (plan === "missing" || plan === "missing_sdk") {
  await expect("Unavailable", () => mount(owner));
  assert(!existsSync(join(root, "windows-winfsp")));
} else if (plan === "defaults") {
  const version = spawnSync(cliPath, ["--version", "--json"], {
    windowsHide: true, timeout: 5000, encoding: "utf8",
  });
  assert.equal(version.status, 0, version.stderr);
  const build = JSON.parse(version.stdout);
  assert.match(build.commit, /^[a-f0-9]{40}$/);
  assert.deepEqual(build.features, ["winfsp"]);
  assert.deepEqual(Object.keys(build.formats), ["sqlite"]);
  event("version", build);
  // The public quick start uses the standard JSON form and no SDK options
  // beyond host. Inspect separately to verify both service PIDs.
  const start = await run("cli", "workspace.mount", [project, branch], { host: true, writable: true });
  assert.equal(start.read_only, false);
  const inspect = async (disk) => {
    const full = await sdk.workspace.status(disk.workspace, { detail: true });
    assert.equal(full.path, disk.path);
    assert.equal(full.commit, disk.commit);
    assert.ok(full.pid > 0);
    return full;
  };
  const first = await inspect(start);
  const target = join(start.path, "existing.txt");
  assert.deepEqual(readFileSync(target), original);
  writeFileSync(target, changed);
  event("write", { bytes: changed.length, sha256: hash(changed) });
  const saved = await run("cli", "workspace.commit", [start.workspace], { message: "save" });
  assert.match(saved.attempt, /^[a-f0-9]{32}$/);
  assert.notEqual(saved.commit, first.commit);
  await closed("cli", first);
  const record = await sdk.commit.get(project, saved.commit, { detail: true });
  assert.equal(record.commit, saved.commit);
  assert.equal(record.message, "save");
  const again = await sdk.workspace.mount(project, branch, { host: true });
  assert.equal(again.read_only, true);
  assert.equal(again.commit, saved.commit);
  const second = await inspect(again);
  assert.notEqual(second.pid, first.pid);
  assert.notEqual(second.workspace, first.workspace);
  const bytes = readFileSync(join(again.path, "existing.txt"));
  assert.deepEqual(bytes, changed);
  await closed("sdk", second);
  assert.deepEqual(readFileSync(join(input,"existing.txt")), original);
  event("verified", { commit: record.commit, attempt: saved.attempt, sha256: hash(bytes),
    bytes: bytes.length, original: hash(original), first: first.pid, second: second.pid });
} else {
  const disk = await mount(owner);
  const ws = disk.workspace;
  const file = join(disk.path, "existing.txt");
  assert.deepEqual(readFileSync(file),original);
  const before = await run(other,"workspace.status",[ws]);
  assert.equal(before.commit, disk.commit);
  assert.equal(before.pid, disk.pid);
  assert.equal(before.path, disk.path);
  assert.equal(disk.commit,init.commit);
  writeFileSync(file, changed);
  assert.deepEqual(readFileSync(file),changed);
  event("write", {bytes:changed.length,sha256:hash(changed)});
  if(plan === "busy"){
    const held = openSync(file,"r+");
    try {
      await expect("Busy",()=>run(other,"workspace.commit",[ws]));
      await expect("Busy",()=>run(owner,"workspace.unmount",[ws]));
      const status = await run(other,"workspace.status",[ws]);
      assert.equal(status.commit, before.commit);
      assert.equal(status.pid, disk.pid);
    } finally {closeSync(held);}
  }
  if(plan === "parallel"){
    const concurrent = await mount(other,false);
    assert.notEqual(concurrent.workspace,ws);
    assert.notEqual(concurrent.path,disk.path);
    assert.notEqual(concurrent.pid,disk.pid);
    assert.deepEqual(readFileSync(join(concurrent.path,"existing.txt")),original);
    await closed(owner,concurrent);
    assert.deepEqual(readFileSync(file),changed);
  }
  const attempt = randomBytes(16).toString("hex");
  const message = "native " + plan + " 保存";
  const saved = await run(other, "workspace.commit", [ws], { message, attempt });
  assert.equal(saved.outcome,"committed");
  assert.notEqual(saved.commit,before.commit);
  assert.equal(saved.attempt,attempt);
  assert.equal(saved.message,message);
  assert.equal(saved.parent,init.commit);
  const live = await run(owner, "workspace.status", [ws]);
  assert.equal(live.commit,saved.commit);
  assert.equal(live.root,saved.root);
  if(plan === "handoff"){
    const unchanged = await run("sdk","workspace.commit",[ws]);
    assert.equal(unchanged.outcome,"unchanged");
    assert.equal(unchanged.commit,saved.commit);
    assert.match(unchanged.attempt,/^[0-9a-f]{32}$/);
    writeFileSync(file, "discard after the explicit Commit");
    assert.equal(readFileSync(file,"utf8"),"discard after the explicit Commit");
  }
  await closed(other,disk);
  const history = await run(owner,"commit.get",[project],{attempt,branch});
  assert.equal(history.commit,saved.commit);
  assert.equal(history.message,message);
  assert.equal(history.caller,"winfsp-"+other);
  assert.equal(history.root,saved.root);
  const again = await mount(other,false);
  assert.notEqual(again.pid,disk.pid);
  assert.notEqual(again.workspace,ws);
  assert.equal(again.commit,saved.commit);
  assert.equal(again.root,saved.root);
  if(plan === "handoff"){
    await expect("Unavailable",()=>run("sdk","workspace.status",[ws]));
    const liveDisk = await run("sdk","workspace.status",[again.workspace]);
    assert.equal(liveDisk.pid,again.pid);
    assert.equal(liveDisk.commit,saved.commit);
  }
  const reopened = join(again.path,"existing.txt");
  const bytes = readFileSync(reopened);
  assert.deepEqual(bytes,changed);
  assert.throws(()=>writeFileSync(reopened,"rejected"),e=>["EACCES","EPERM","EROFS"].includes(e.code));
  await expect("Unsupported",()=>run(owner,"workspace.commit",[again.workspace]));
  assert.deepEqual(readFileSync(reopened),changed);
  await closed(owner,again);
  assert.deepEqual(readFileSync(join(input,"existing.txt")),original);
  event("verified", {commit:history.commit,attempt,sha256:hash(bytes),bytes:bytes.length,original:hash(original),first:disk.pid,second:again.pid});
}
if(sdk) sdk.close();
event("passed",{});
