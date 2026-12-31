//! Git for Windows maps the index and loose objects. Its handles can reach
//! Cleanup before their sections disappear and before WinFsp sends Close.
use super::Fixture;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

struct Git {
    exe: PathBuf,
    private: PathBuf,
}

impl Git {
    fn run(&self, directory: &Path, args: &[&str]) {
        let mut cmd = Command::new(&self.exe);
        cmd.env_clear();
        for name in ["SystemRoot", "WINDIR", "COMSPEC", "PATH", "PATHEXT"] {
            if let Some(value) = std::env::var_os(name) {
                cmd.env(name, value);
            }
        }
        // Never inherit a repository, index, hook or user configuration.
        let safe = directory.to_str().unwrap().replace('\\', "/");
        let output = cmd
            .current_dir(directory)
            .env("HOME", &self.private)
            .env("TEMP", &self.private)
            .env("TMP", &self.private)
            .env("GIT_TEMPLATE_DIR", self.private.join("template"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "NUL")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_CEILING_DIRECTORIES", &self.private)
            .args([
                "-c",
                &format!("safe.directory={safe}"),
                "-c",
                "core.autocrlf=false",
            ])
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
    }
}

#[test]
#[ignore = "requires private NTFS, WinFsp and LAYERFS_TEST_GIT naming Git for Windows"]
fn status_then_publish() {
    let exe = PathBuf::from(std::env::var_os("LAYERFS_TEST_GIT").unwrap());
    assert!(exe.is_absolute() && exe.is_file());
    let private = PathBuf::from(std::env::var_os("LAYERFS_TEST_NTFS_ROOT").unwrap());
    assert!(private.is_absolute());
    let git = Git { exe, private };
    fs::create_dir(git.private.join("template")).unwrap();
    let fixture = Fixture::with_files("git", 17, |source| {
        git.run(source, &["init", "-q"]);
        git.run(source, &["add", "--all", "."]);
        git.run(source, &["commit", "-qm", "fixture"]);
    });

    let mut disk = fixture.start("edit", true);
    git.run(&disk.root, &["status", "--porcelain"]);
    fs::write(disk.root.join("published"), b"after Git").unwrap();
    let id = disk
        .send(b"C")
        .strip_prefix("COMMITTED ")
        .unwrap()
        .to_owned();
    disk.close();

    let read = fixture.start("verify", false);
    assert_eq!(read.head, id);
    assert_eq!(fs::read(read.root.join("published")).unwrap(), b"after Git");
    git.run(
        &read.root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=no",
        ],
    );
    read.close();
}

#[test]
#[ignore = "requires an isolated private NTFS test directory and WinFsp"]
fn live_reader() {
    use std::io::Read;
    let fixture = Fixture::create("reader", 2);
    let mut disk = fixture.start("held", true);
    let first = fs::File::open(disk.root.join("note.txt")).unwrap();
    let mut held = fs::File::open(disk.root.join("note.txt")).unwrap();
    assert_eq!(disk.send(b"C"), "BUSY");
    drop(first);
    assert_eq!(disk.send(b"U"), "BUSY");
    let mut bytes = Vec::new();
    held.read_to_end(&mut bytes).unwrap();
    assert_eq!(bytes, b"imported");
    drop(held);
    disk.close();
}
