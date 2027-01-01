//! The hive's states in the core's manifest (ADR-0118 section 4.4): read from the root keys of
//! `hive.toml`, its store as a rows copy, its data directories unscanned, the card workspaces
//! without their build output, a bad value as a failure line, a module manifest that names the
//! same path first.

mod common;

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use common::{Root, s, stderr, stdout, write};
use paseka_backup::config::{CORE_MANIFEST, Check, CopyMethod, Kind, State, load};
use paseka_backup::pattern::escape;

const BUILD_OUTPUT: [&str; 5] = [
    "**/target",
    "**/node_modules",
    "**/venv",
    "**/.venv",
    "**/__pycache__",
];

fn hive_toml(root: &Root, text: &str) -> PathBuf {
    let path = root.dirs.config.join("paseka/hive.toml");
    write(&path, text);
    path
}

/// A database's file for `plan`, which reads only its first 16 bytes.
fn fake_db(path: &Path) {
    write(path, b"SQLite format 3\0not opened by plan");
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn hive_dir(path: PathBuf, exclude: Vec<String>) -> State {
    State {
        module: "hive".into(),
        path,
        optional: true,
        kind: Kind::Dir {
            exclude,
            follow: false,
            scan_sqlite: false,
        },
        line: None,
    }
}

/// The hive of the tests: its store and workspaces under paseka's state directory, its results
/// with the steward's inside them and its rotation log under the module tree.
struct Hive {
    db: PathBuf,
    workspaces: PathBuf,
    results: PathBuf,
    rotation: PathBuf,
}

fn hive(root: &Root) -> Hive {
    let base = root.dirs.state.join("paseka/hive");
    let hive = Hive {
        db: base.join("hive.db"),
        workspaces: base.join("workspaces"),
        results: root.srv.join("hive/results"),
        rotation: root.srv.join("hive/rotation"),
    };
    hive_toml(
        root,
        &format!(
            "# the hive's config\n\
             db = \"{}\"   # the store\n\
             workspaces = '{}'\n\
             results_dir = \"{}\"\n\
             steward_dir = \"{}\"\n\
             rotation_log = \"{}\"\n\
             inbox = \"{}\"\n\
             note = \"\"\"\n\
             db = \"/srv/example/not-a-root-key.db\"\n\
             \"\"\"\n\n\
             [delivery]\n\
             workspaces = \"/srv/example/not-a-root-key\"\n",
            s(&hive.db),
            s(&hive.workspaces),
            s(&hive.results),
            s(&hive.results.join("steward")),
            s(&hive.rotation.join("rotation.log")),
            s(&root.srv.join("hive/inbox")),
        ),
    );
    hive
}

#[test]
fn the_core_manifest_takes_the_hive_from_the_root_keys_of_hive_toml() {
    let root = Root::new();
    let hive = hive(&root);
    let config = load(&root.dirs).expect("config");
    assert_eq!(config.core_failures, Vec::<String>::new());
    let core = &config.manifests[0];
    assert_eq!(core.file, CORE_MANIFEST);
    assert_eq!(
        core.states[4..],
        [
            State {
                module: "hive".into(),
                path: hive.db.clone(),
                optional: true,
                kind: Kind::Sqlite {
                    copy: CopyMethod::Rows,
                    check: Check::Auto,
                    name: "hive.db".into(),
                    replicate: false,
                },
                line: None,
            },
            hive_dir(hive.workspaces.clone(), strings(&BUILD_OUTPUT)),
            hive_dir(hive.results.clone(), Vec::new()),
            hive_dir(hive.rotation.clone(), Vec::new()),
        ]
    );
    assert_eq!(
        core.states[4].spool_name().as_deref(),
        Some("hive/hive.db.sql")
    );
}

#[test]
fn a_hive_directory_at_a_core_directory_gives_it_its_excludes_and_nested_ones_merge() {
    let root = Root::new();
    let share = root.dirs.home.join(".local/share/paseka");
    let outer = root.srv.join("hive");
    hive_toml(
        &root,
        &format!(
            "workspaces = \"{}\"\nresults_dir = \"{}\"\nsteward_dir = \"{}\"\n",
            s(&share),
            s(&outer.join("results")),
            s(&outer),
        ),
    );
    let config = load(&root.dirs).expect("config");
    let states = &config.manifests[0].states;
    assert_eq!(states.len(), 5, "{states:?}");
    assert_eq!(
        states[2],
        State {
            module: "paseka".into(),
            path: share,
            optional: true,
            kind: Kind::Dir {
                exclude: strings(&BUILD_OUTPUT),
                follow: true,
                scan_sqlite: true,
            },
            line: None,
        }
    );
    assert_eq!(states[4], hive_dir(outer, Vec::new()));
}

#[test]
fn plan_copies_the_store_as_rows_and_walks_no_hive_tree() {
    let root = Root::new();
    let hive = hive(&root);
    fake_db(&hive.db);
    fake_db(&hive.workspaces.join("card-1/app.db"));
    write(&hive.workspaces.join("card-1/target/out.bin"), "build");
    fake_db(&hive.results.join("result.db"));
    let inbox = root.dirs.state.join("paseka/inbox.sqlite3");
    fake_db(&inbox);
    let out = root.run(&["plan"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    let lines = stdout(&out);
    let spool = root.spool();
    let mut expected = vec![
        format!(
            "sqlite hive {} -> {} (rows)",
            s(&hive.db),
            s(&spool.join("hive/hive.db.sql"))
        ),
        format!("dir hive {}", s(&hive.workspaces)),
    ];
    expected.extend(
        BUILD_OUTPUT
            .iter()
            .map(|p| format!("  exclude {}/{p}", escape(&hive.workspaces))),
    );
    expected.push(format!("dir hive {}", s(&hive.results)));
    let at = lines
        .iter()
        .position(|l| *l == expected[0])
        .unwrap_or_else(|| panic!("{} not in {lines:?}", expected[0]));
    assert_eq!(lines[at + 5..at + 5 + expected.len() - 1], expected[1..]);
    assert!(lines.contains(&format!(
        "skipped dir hive {}: it does not exist",
        s(&hive.rotation)
    )));
    let found: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains("sqlite found"))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains(&s(&inbox)));
}

#[test]
fn the_hive_inside_a_linked_core_directory_keeps_its_excludes_under_the_target() {
    let root = Root::new();
    let hive = hive(&root);
    let target = root.srv.join("disk/paseka");
    fake_db(&target.join("inbox.sqlite3"));
    fake_db(&target.join("hive/workspaces/card/index.db"));
    symlink(&target, root.dirs.state.join("paseka")).expect("symlink");
    let out = root.run(&["plan"]);
    let lines = stdout(&out);
    let workspaces = target.join("hive/workspaces");
    assert!(
        lines.contains(&format!(
            "dir hive {} -> {}",
            s(&hive.workspaces),
            s(&workspaces)
        )),
        "{lines:?}"
    );
    assert!(lines.contains(&format!(
        "  exclude {}/{}",
        escape(&workspaces),
        BUILD_OUTPUT[0]
    )));
    let found: Vec<&String> = lines
        .iter()
        .filter(|l| l.contains("sqlite found"))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains(&s(&target.join("inbox.sqlite3"))));
}

#[test]
fn a_hive_tree_that_holds_a_scanned_tree_does_not_stop_its_scan() {
    let root = Root::new();
    hive_toml(
        &root,
        &format!("steward_dir = \"{}\"\n", s(&root.dirs.state)),
    );
    let inbox = root.dirs.state.join("paseka/inbox.sqlite3");
    fake_db(&inbox);
    let out = root.run(&["plan"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(
        stdout(&out)
            .iter()
            .any(|l| l.starts_with(&format!("  sqlite found {} ", s(&inbox)))),
        "{:?}",
        stdout(&out)
    );
}

#[test]
fn a_value_the_core_cannot_take_is_a_failure_line_and_the_rest_is_planned() {
    let root = Root::new();
    let file = hive_toml(
        &root,
        &format!(
            "db = \"hive.db\"\nworkspaces = \"{}\"\nresults_dir = \"/\"\nsteward_dir = [\"{}\"]\n\
             rotation_log = \"{}\\u0041\"\n",
            s(&root.srv.join("ws")),
            s(&root.srv),
            s(&root.srv),
        ),
    );
    let out = root.run(&["plan"]);
    assert_eq!(out.status.code(), Some(1));
    let at =
        |n: usize, reason: &str| format!("paseka-backup: plan: {} line {n}: {reason}", s(&file));
    assert_eq!(
        stderr(&out),
        [
            at(
                1,
                "db must be one absolute path in quotes; the hive's db is not backed up"
            ),
            at(
                3,
                "results_dir: dir / holds the home; name the directories to back up; it is not backed up"
            ),
            at(
                4,
                "steward_dir must be one absolute path in quotes; the hive's steward_dir is not backed up"
            ),
            at(
                5,
                "rotation_log must be one absolute path in quotes; the hive's rotation_log is not backed up"
            ),
        ]
        .map(|l| l + "\n")
        .concat()
    );
    assert!(stdout(&out).contains(&format!(
        "skipped dir hive {}: it does not exist",
        s(&root.srv.join("ws"))
    )));
}

#[test]
fn a_module_manifest_that_names_a_hive_path_keeps_it() {
    let root = Root::new();
    let hive = hive(&root);
    let manifest = format!(
        "[[state]]\nmodule = \"hive\"\npath = \"{}\"\nkind = \"sqlite\"\n\n\
         [[state]]\nmodule = \"hive\"\npath = \"{}\"\nkind = \"dir\"\n",
        s(&hive.db),
        s(&hive.workspaces)
    );
    root.manifest("20-hive.toml", &manifest);
    let config = load(&root.dirs).expect("config");
    let core = &config.manifests[0].states;
    assert_eq!(
        core.iter()
            .filter(|s| s.module == "hive")
            .map(|s| s.path.clone())
            .collect::<Vec<_>>(),
        [hive.results, hive.rotation]
    );
    assert_eq!(config.manifests[1].states.len(), 2);
}

#[test]
fn a_hive_directory_that_holds_the_password_file_is_left_out_with_a_failure_line() {
    let root = Root::new();
    let share = root.dirs.home.join(".local/share");
    let file = hive_toml(&root, &format!("results_dir = \"{}\"\n", s(&share)));
    let config = load(&root.dirs).expect("config");
    assert!(
        config.manifests[0]
            .states
            .iter()
            .all(|s| s.module != "hive")
    );
    assert_eq!(
        config.core_failures,
        [format!(
            "paseka-backup: plan: {}: the hive's directory {} holds the password_file {}; it is not backed up",
            s(&file),
            s(&share),
            s(&share.join("paseka-backup/password"))
        )]
    );
}
