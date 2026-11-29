//! `paseka-backup plan` (ADR-0118 sections 2 and 6 step 5) and the command line around it.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Output;

use common::{Root, s, write};
use paseka_backup::pattern::escape;

const DB_HEADER: &[u8] = b"SQLite format 3\0";

fn stdout(out: &Output) -> Vec<String> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_owned)
        .collect()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The four exclude lines of a live database.
fn live(db: &Path, indent: &str) -> Vec<String> {
    ["", "-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| format!("{indent}exclude {}{suffix}", escape(db)))
        .collect()
}

/// A database's file: the header, then bytes no SQLite would open.
fn fake_db(path: &Path) {
    let mut bytes = DB_HEADER.to_vec();
    bytes.extend_from_slice(b"garbage, opening this as a database would fail");
    write(path, bytes);
}

fn found_copy(root: &Root, module: &str, db: &Path) -> PathBuf {
    root.dirs
        .cache
        .join("paseka-backup/spool")
        .join(module)
        .join(".found")
        .join(db.strip_prefix("/").expect("absolute"))
}

/// The module tree of the plan tests and its manifest.
fn example(root: &Root) {
    let srv = &root.srv;
    write(&srv.join("notes/a.txt"), "a");
    fake_db(&srv.join("notes/x.lock"));
    fake_db(&srv.join("notes/cache/c.db"));
    fake_db(&srv.join("notes/sub/__pycache__/p.db"));
    fake_db(&srv.join("notes/sub/found.db"));
    write(&srv.join("notes/sub/plain.txt"), "SQLite format 2");
    fake_db(&srv.join("app.db"));
    write(&srv.join("settings.json"), "{}");
    fake_db(&root.dirs.state.join("paseka/inbox.sqlite3"));
    root.backup_toml(&format!(
        "[[repository]]\nname = \"near\"\nurl = \"{}\"\n\n\
         [[repository]]\nname = \"far\"\nurl = \"rclone:example-remote:bucket/restic\"\ncopy_from = \"near\"\n",
        s(&srv.join("repo"))
    ));
    let srv = s(srv);
    root.manifest(
        "m.toml",
        &format!(
            "[[state]]\nmodule = \"example\"\npath = \"{srv}/notes\"\nkind = \"dir\"\n\
             exclude = [\"*.lock\", \"cache\", \"**/__pycache__\"]\nscan_sqlite = true\n\n\
             [[state]]\nmodule = \"example\"\npath = \"{srv}/app.db\"\nkind = \"sqlite\"\ncheck = \"integrity\"\n\n\
             [[state]]\nmodule = \"example\"\npath = \"{srv}/settings.json\"\nkind = \"file\"\n\n\
             [[state]]\nmodule = \"example\"\npath = \"{srv}/absent.json\"\nkind = \"file\"\noptional = true\n\n\
             [[state]]\nmodule = \"example\"\npath = \"{srv}/vault\"\nkind = \"command\"\nrequires = \"{srv}/notes\"\n\
             argv = [\"{srv}/bin/export\", \"--all\"]\nname = \"vault.tar\"\nmax_mb = 8\ntimeout_s = 60\n\n\
             [[state]]\nmodule = \"example\"\npath = \"{srv}/other\"\nkind = \"command\"\nrequires = \"{srv}/missing\"\n\
             argv = [\"{srv}/bin/other\"]\nname = \"other.out\"\nmax_mb = 1\n\n\
             [[pre]]\nargv = [\"{srv}/bin/prepare\"]\n"
        ),
    );
}

#[test]
fn plan_lists_states_excludes_skips_preparation_repositories_retention_and_dropin_lines() {
    let root = Root::new();
    example(&root);
    let d = &root.dirs;
    let srv = &root.srv;
    let spool = d.cache.join("paseka-backup/spool");
    let inbox = d.state.join("paseka/inbox.sqlite3");
    let found = srv.join("notes/sub/found.db");
    let notes = escape(&srv.join("notes"));
    let mut expected = vec![
        format!("config {}", s(&d.backup_toml())),
        "manifest the core's built-in manifest".to_owned(),
        format!("manifest {}", s(&d.manifest_dir().join("m.toml"))),
        format!("spool {}", s(&spool)),
        format!("dir paseka {}", s(&d.state.join("paseka"))),
        format!(
            "  sqlite found {} -> {} (check auto)",
            s(&inbox),
            s(&found_copy(&root, "paseka", &inbox))
        ),
    ];
    expected.extend(live(&inbox, "    "));
    expected.extend([
        format!("dir paseka {}", s(&d.config.join("paseka"))),
        format!(
            "skipped dir paseka {}: it does not exist",
            s(&d.home.join(".local/share/paseka"))
        ),
        format!(
            "skipped dir qb {}: it does not exist",
            s(&d.home.join(".config/qb"))
        ),
        format!("dir example {}", s(&srv.join("notes"))),
        format!("  exclude {notes}/*.lock"),
        format!("  exclude {notes}/cache"),
        format!("  exclude {notes}/**/__pycache__"),
        format!(
            "  sqlite found {} -> {} (check auto)",
            s(&found),
            s(&found_copy(&root, "example", &found))
        ),
    ]);
    expected.extend(live(&found, "    "));
    expected.push(format!(
        "sqlite example {} -> {} (check integrity)",
        s(&srv.join("app.db")),
        s(&spool.join("example/app.db"))
    ));
    expected.extend(live(&srv.join("app.db"), "  "));
    expected.extend([
        format!("file example {}", s(&srv.join("settings.json"))),
        format!(
            "skipped file example {}: it does not exist",
            s(&srv.join("absent.json"))
        ),
        format!(
            "command example {} -> {} (at most 8 MiB, timeout 60 s): {} --all",
            s(&srv.join("vault")),
            s(&spool.join("example/vault.tar")),
            s(&srv.join("bin/export"))
        ),
        format!(
            "skipped command example {}: {} does not exist",
            s(&srv.join("other")),
            s(&srv.join("missing"))
        ),
        format!("pre {} (timeout 600 s, warn)", s(&srv.join("bin/prepare"))),
        format!("repository near {}", s(&srv.join("repo"))),
        "repository far rclone:example-remote:bucket/restic (copy from near)".to_owned(),
        "retention daily 7, weekly 4, monthly 6, keep tags none, prune on sun".to_owned(),
        format!("ReadWritePaths=-{}", s(srv)),
        format!("ReadWritePaths=-{}", s(&d.config.join("rclone"))),
    ]);
    let out = root.run(&["plan"]);
    assert_eq!((out.status.code(), stderr(&out)), (Some(0), String::new()));
    assert_eq!(stdout(&out), expected);
}

#[test]
fn a_missing_required_state_is_one_stderr_line_and_exit_1_with_the_rest_listed() {
    let root = Root::new();
    root.backup_toml("[backup]\ncore = false\n");
    let srv = &root.srv;
    write(&srv.join("plain"), "not a directory");
    write(&srv.join("present.json"), "{}");
    let srv_text = s(srv);
    root.manifest(
        "m.toml",
        &format!(
            "[[state]]\nmodule = \"example\"\npath = \"{srv_text}/need.json\"\nkind = \"file\"\n\n\
             [[state]]\nmodule = \"example\"\npath = \"{srv_text}/plain\"\nkind = \"dir\"\n\n\
             [[state]]\nmodule = \"example\"\npath = \"{srv_text}/notes\"\nkind = \"sqlite\"\n\n\
             [[state]]\nmodule = \"example\"\npath = \"{srv_text}/present.json\"\nkind = \"file\"\n"
        ),
    );
    fs::create_dir(srv.join("notes")).expect("mkdir");
    let out = root.run(&["plan"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stderr(&out),
        format!(
            "paseka-backup: plan: missing file example {srv_text}/need.json: it does not exist\n\
             paseka-backup: plan: missing dir example {srv_text}/plain: not a directory\n\
             paseka-backup: plan: missing sqlite example {srv_text}/notes: not a regular file\n"
        )
    );
    assert!(
        stdout(&out).contains(&format!("file example {srv_text}/present.json")),
        "{:?}",
        stdout(&out)
    );
}

#[test]
fn follow_resolves_a_symbolic_link_at_the_root_of_a_dir_state() {
    let root = Root::new();
    root.backup_toml("[backup]\ncore = false\n");
    let target = root.srv.join("target");
    write(&target.join("a.txt"), "a");
    let link = root.srv.join("link");
    symlink(&target, &link).expect("symlink");
    let state = |follow: bool| {
        format!(
            "[[state]]\nmodule = \"example\"\npath = \"{}\"\nkind = \"dir\"\nfollow = {follow}\nexclude = [\"a.txt\"]\n",
            s(&link)
        )
    };
    root.manifest("m.toml", &state(true));
    let out = root.run(&["plan"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let lines = stdout(&out);
    let at = lines
        .iter()
        .position(|l| *l == format!("dir example {} -> {}", s(&link), s(&target)))
        .expect("the resolved tree");
    assert_eq!(
        lines[at + 1],
        format!("  exclude {}/a.txt", escape(&target))
    );

    root.manifest("m.toml", &state(false));
    let out = root.run(&["plan"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            format!(
                "paseka-backup: plan: missing dir example {}: not a directory\n",
                s(&link)
            )
        )
    );
}

/// Every file and directory under `dir` with its size, modification time and mode.
fn tree(dir: &Path, into: &mut BTreeMap<PathBuf, (u64, i64, i64, u32)>) {
    for entry in fs::read_dir(dir).expect("read_dir") {
        let path = entry.expect("entry").path();
        let meta = path.symlink_metadata().expect("lstat");
        into.insert(
            path.clone(),
            (meta.len(), meta.mtime(), meta.mtime_nsec(), meta.mode()),
        );
        if meta.is_dir() {
            tree(&path, into);
        }
    }
}

#[test]
fn plan_opens_no_database_runs_no_restic_and_writes_nothing() {
    let root = Root::new();
    example(&root);
    let called = root.path.join("restic-called");
    let restic = root.bin.join("restic");
    write(
        &restic,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", s(&called)),
    );
    fs::set_permissions(&restic, fs::Permissions::from_mode(0o755)).expect("chmod");
    let mut before = BTreeMap::new();
    tree(&root.path, &mut before);

    let out = root.run(&["plan"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let mut after = BTreeMap::new();
    tree(&root.path, &mut after);
    assert_eq!(after, before);
    assert!(!called.exists());
    assert!(!root.dirs.cache.join("paseka-backup").exists());
    for db in [root.srv.join("app.db"), root.srv.join("notes/sub/found.db")] {
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut side = db.clone().into_os_string();
            side.push(suffix);
            assert!(!Path::new(&side).exists(), "{side:?}");
        }
    }
}

#[test]
fn backup_env_refuses_every_command_before_anything_else() {
    let root = Root::new();
    root.backup_toml("[unknown]\n");
    let env = root.dirs.backup_env();
    write(&env, "PASEKA_BACKUP_KEEP_DAILY=7\n");
    let out = root.run(&["plan"]);
    assert_eq!(
        (out.status.code(), stdout(&out), stderr(&out)),
        (
            Some(1),
            Vec::new(),
            format!(
                "paseka-backup: config: {} is the format of ADR-0115; write its values into backup.toml (ADR-0118) and remove it\n",
                s(&env)
            )
        )
    );
}

#[test]
fn version_usage_and_unknown_commands() {
    let root = Root::new();
    let out = root.run(&["--version"]);
    assert_eq!(
        (out.status.code(), stdout(&out)),
        (
            Some(0),
            vec![format!("paseka-backup {}", paseka_contracts::BUILD_VERSION)]
        )
    );
    for args in [
        &[][..],
        &["backup", "extra"],
        &["plan", "extra"],
        &["--bogus"],
    ] {
        let out = root.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty() && stderr(&out).contains("paseka-backup plan"));
    }
}
