//! Help for the Windows WinFsp table.

/// Describe a Windows call family.
pub fn family(family: &str) -> Option<&'static str> {
    Some(match family {
        "commit" => "inspect published history in a native project",
        "store" => "private SQLite Stores on this Windows host",
        "project" => "local projects in a native Windows Store",
        "branch" => "fork a task Branch in a native project",
        "home" => "create or inspect this computer's LayerFS home",
        "workspace" => "mount a WinFsp drive on this Windows host",
        _ => return None,
    })
}

/// Describe an argument or flag in the Windows table.
pub fn arg(call: &str, name: &str) -> Option<&'static str> {
    Some(match (call, name) {
        ("store.create", "name") => "name for a new local NTFS Store",
        ("project.init" | "branch.fork" | "commit.get", "project") => {
            "a local project written as <store>/<project>"
        }
        ("project.init", "folder") => "absolute path to a local NTFS directory",
        ("project.init", "timeout") => "time limit in milliseconds, default 3600000",
        ("branch.fork", "name") => "name of the new task Branch",
        ("branch.fork", "from") => "source Branch or Commit, default main",
        ("branch.fork", "at") => "a Commit in the source history",
        ("workspace.mount", "project") => "a native Windows project, <store>/<project>",
        ("workspace.mount", "branch") => "a task Branch such as work, separate from main",
        ("workspace.mount", "host") => "mount a local WinFsp drive",
        ("workspace.mount", "writable") => "allow changes on this disk, read only by default",
        ("commit.get", "commit") => "a Commit id or a prefix of at least eight hex digits",
        ("commit.get", "branch") => "require the Commit in this Branch history",
        ("commit.get" | "workspace.commit", "attempt") => {
            "one Commit attempt, 32 hexadecimal digits"
        }
        ("workspace.commit", "message") => "the Commit message",
        (_, "workspace") => "the exact host:<id> returned by this mount",
        _ => return None,
    })
}

/// Use the handle returned by mount for subsequent commands.
pub fn example(call: &str) -> Option<&'static str> {
    Some(match call {
        "commit.get" => "layerfs commit get shop/web --attempt 021d7f9c6e7a4a68a0855e399ec15fbb --detail --json --caller example",
        "store.create" => "layerfs store create shop --caller example",
        "project.init" => r"layerfs project init shop/web D:\empty --caller example",
        "branch.fork" => "layerfs branch fork shop/web work --caller example",
        "home.init" => "layerfs home init --caller example",
        "home.get" => "layerfs home get --caller example",
        "workspace.mount" => "layerfs workspace mount shop/web work --host --writable --json --caller example",
        "workspace.status" => "layerfs workspace status $ws --json --caller example",
        "workspace.commit" => "layerfs workspace commit $ws --message save --json --caller example",
        "workspace.unmount" => "layerfs workspace unmount $ws --json --caller example",
        _ => return None,
    })
}
