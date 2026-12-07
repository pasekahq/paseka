//! What `paseka_backup::config::load` decodes: the example of ADR-0118 section 5 with the defaults
//! of section 4, `~` and normalised paths, the core's manifest and the order of manifests.

mod common;

use std::os::unix::fs::symlink;
use std::path::PathBuf;

use common::{Root, s, write};
use paseka_backup::Dirs;
use paseka_backup::config::{
    Budget, CORE_MANIFEST, Check, Config, CopyMethod, Inbox, Kind, Manifest, Pre, R2, Replication,
    Repository, Retention, State, Url, load,
};

fn dir_state(module: &str, path: PathBuf) -> State {
    State {
        module: module.into(),
        path,
        optional: true,
        kind: Kind::Dir {
            exclude: Vec::new(),
            follow: false,
            scan_sqlite: true,
        },
        line: None,
    }
}

/// The core's manifest of `root` without a `gateway.toml`.
fn core(root: &Root) -> Manifest {
    let d = &root.dirs;
    Manifest {
        file: CORE_MANIFEST.into(),
        states: vec![
            dir_state("paseka", d.state.join("paseka")),
            dir_state("paseka", d.config.join("paseka")),
            dir_state("paseka", d.home.join(".local/share/paseka")),
            dir_state("qb", d.home.join(".config/qb")),
        ],
        pre: Vec::new(),
    }
}

/// `[replication]` with its defaults and no replicated database.
fn default_replication(d: &Dirs) -> Replication {
    Replication {
        enabled: false,
        sync_interval: "1m".into(),
        snapshot_interval: "168h".into(),
        retention: "504h".into(),
        lag_alert: "20m".into(),
        dir: d.data().join("replica"),
        databases: Vec::new(),
    }
}

/// The repositories of the example of section 5.
fn example_repositories(d: &Dirs) -> Vec<Repository> {
    vec![
        Repository {
            name: "offsite".into(),
            url: Url::Sftp {
                url: "sftp:backup@backup.example.org:/srv/example/restic".into(),
                target: "backup@backup.example.org".into(),
            },
            ssh_key: Some(d.home.join(".ssh/backup_example")),
            copy_from: None,
            line: Some(6),
        },
        Repository {
            name: "bucket".into(),
            url: Url::Rclone("rclone:example-remote:example-bucket/restic".into()),
            ssh_key: None,
            copy_from: Some("offsite".into()),
            line: Some(11),
        },
    ]
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn the_example_decodes_with_the_defaults_of_section_4() {
    let root = Root::new();
    let file = root.backup_toml(include_str!("fixtures/backup.toml"));
    let manifest = root.manifest("example.toml", include_str!("fixtures/example.toml"));
    let d = &root.dirs;
    let srv = PathBuf::from("/srv/example");
    let expected = Config {
        file,
        present: true,
        host: "example-host".into(),
        password_file: d.home.join(".local/share/paseka-backup/password"),
        spool: d.cache.join("paseka-backup/spool"),
        core: true,
        repositories: example_repositories(d),
        retention: Retention {
            keep_daily: 7,
            keep_weekly: 4,
            keep_monthly: 6,
            keep_tags: strings(&["final-2026"]),
            prune_weekday: "sun".into(),
        },
        manifests: vec![
            core(&root),
            Manifest {
                file: manifest.display().to_string(),
                states: vec![
                    State {
                        module: "example".into(),
                        path: srv.join("notes"),
                        optional: false,
                        kind: Kind::Dir {
                            exclude: strings(&["*.lock", "index", "**/__pycache__"]),
                            follow: false,
                            scan_sqlite: false,
                        },
                        line: Some(6),
                    },
                    State {
                        module: "example".into(),
                        path: srv.join("app.db"),
                        optional: false,
                        kind: Kind::Sqlite {
                            copy: CopyMethod::Pages,
                            check: Check::Quick,
                            name: "app.db".into(),
                            replicate: false,
                        },
                        line: Some(17),
                    },
                    State {
                        module: "example".into(),
                        path: srv.join("settings.json"),
                        optional: true,
                        kind: Kind::File,
                        line: Some(23),
                    },
                    State {
                        module: "example".into(),
                        path: srv.join("vault"),
                        optional: false,
                        kind: Kind::Command {
                            argv: strings(&[
                                "/usr/local/lib/paseka/paseka-priv",
                                "run",
                                "example-vault-export",
                            ]),
                            name: "vault.tar.age".into(),
                            max_mb: 64,
                            requires: Some(srv.join("vault")),
                            timeout_s: 1800,
                        },
                        line: Some(29),
                    },
                ],
                pre: vec![Pre {
                    argv: strings(&["/srv/example/bin/dump-database"]),
                    timeout_s: 900,
                    fatal: true,
                }],
            },
        ],
        r2: R2::Absent,
        replication: default_replication(d),
        core_failures: Vec::new(),
        budget: Budget::default(),
    };
    assert_eq!(load(&root.dirs), Ok(expected));
}

#[test]
fn a_budget_reads_where_its_warning_goes_from_paseka_toml() {
    let root = Root::new();
    root.backup_toml(
        "[budget]\nmax_added_packed = 300\nmax_files_new = 20000\nmax_duration = \"30m\"\n",
    );
    let config = load(&root.dirs).expect("a budget");
    assert_eq!(
        config.budget,
        Budget {
            max_added_packed: Some(300),
            max_files_new: Some(20000),
            max_duration: Some("30m".into()),
            inbox: Some(Err(format!("{} does not exist", s(&root.dirs.paseka_toml)))),
        }
    );
    write(
        &root.dirs.paseka_toml,
        "[inbox]\nroot = \"/srv/example/inbox\"\n",
    );
    let config = load(&root.dirs).expect("a budget");
    assert_eq!(
        config.budget.inbox,
        Some(Err(format!(
            "{} names no inbox.socket",
            s(&root.dirs.paseka_toml)
        )))
    );
    write(
        &root.dirs.paseka_toml,
        "[inbox]\nroot = \"/srv/example/inbox\"\nsocket = \"/run/example/inbox.sock\"\n",
    );
    let config = load(&root.dirs).expect("a budget");
    assert_eq!(
        config.budget.inbox,
        Some(Ok(Inbox {
            root: "/srv/example/inbox".into(),
            socket: "/run/example/inbox.sock".into(),
        }))
    );
}

#[test]
fn without_a_limit_paseka_toml_is_not_read_for_the_inbox() {
    let root = Root::new();
    root.backup_toml("[budget]\n");
    let config = load(&root.dirs).expect("an empty budget");
    assert_eq!(config.budget, Budget::default());
}

#[test]
fn without_backup_toml_every_key_has_its_default_and_the_core_manifest_is_all() {
    let root = Root::new();
    let config = load(&root.dirs).expect("defaults");
    assert!(!config.present);
    assert_eq!(config.host, "paseka");
    assert!(config.core);
    assert_eq!(
        config.repositories,
        vec![Repository {
            name: "local".into(),
            url: Url::Local(root.dirs.home.join(".local/share/paseka-backup/repo")),
            ssh_key: None,
            copy_from: None,
            line: None,
        }]
    );
    assert_eq!(
        config.retention,
        Retention {
            keep_daily: 7,
            keep_weekly: 4,
            keep_monthly: 6,
            keep_tags: Vec::new(),
            prune_weekday: "sun".into(),
        }
    );
    assert_eq!(config.manifests, vec![core(&root)]);
}

#[test]
fn tilde_expands_paths_normalise_and_kind_defaults_apply() {
    let root = Root::new();
    root.backup_toml(
        "[backup]\nspool = \"~/spool/./x/../y\"\npassword_file = \"~/keys/password\"\n\n\
         [[repository]]\nname = \"far\"\nurl = \"sftp:backup@backup.example.org:/srv/example/r\"\nssh_key = \"~/keys/ssh\"\n\n\
         [[repository]]\nname = \"near\"\nurl = \"~/repo\"\ncopy_from = \"far\"\n",
    );
    root.manifest(
        "m.toml",
        "[[state]]\nmodule = \"example\"\npath = \"~/state//example/\"\nkind = \"dir\"\n\
         exclude = [\"engine/journal.sqlite3*\"]\noptional = true\n\n\
         [[state]]\nmodule = \"secretary\"\npath = \"/srv/example/x.db\"\nkind = \"sqlite\"\n\n\
         [[state]]\nmodule = \"secretary\"\npath = \"/srv/example/dump\"\nkind = \"command\"\n\
         argv = [\"/srv/example/bin/dump\"]\nname = \"dump.sql\"\nmax_mb = 1\n\n\
         [[pre]]\nargv = [\"/srv/example/bin/prepare\", \"--now\"]\n",
    );
    let home = &root.dirs.home;
    let config = load(&root.dirs).expect("config");
    assert_eq!(config.spool, home.join("spool/y"));
    assert_eq!(config.password_file, home.join("keys/password"));
    assert_eq!(config.repositories[0].ssh_key, Some(home.join("keys/ssh")));
    assert_eq!(config.repositories[1].url, Url::Local(home.join("repo")));
    let manifest = &config.manifests[1];
    let [dir, db, command] = manifest.states.as_slice() else {
        panic!("three states: {manifest:?}");
    };
    assert_eq!(dir.path, home.join("state/example"));
    assert!(dir.optional);
    assert_eq!(
        dir.kind,
        Kind::Dir {
            exclude: strings(&["engine/journal.sqlite3*"]),
            follow: false,
            scan_sqlite: false,
        }
    );
    assert!(!db.optional);
    assert_eq!(
        db.kind,
        Kind::Sqlite {
            copy: CopyMethod::Pages,
            check: Check::Auto,
            name: "x.db".into(),
            replicate: false,
        }
    );
    assert_eq!(db.spool_name().as_deref(), Some("secretary/x.db"));
    let Kind::Command { timeout_s, .. } = command.kind else {
        panic!("a command: {command:?}");
    };
    assert_eq!(timeout_s, 1800);
    assert_eq!(
        manifest.pre,
        vec![Pre {
            argv: strings(&["/srv/example/bin/prepare", "--now"]),
            timeout_s: 600,
            fatal: false,
        }]
    );
}

#[test]
fn an_sftp_url_names_user_and_host_or_a_host_alias_of_sshs_config() {
    let root = Root::new();
    root.backup_toml(
        "[[repository]]\nname = \"user\"\nurl = \"sftp:backup@backup.example.org:/srv/example/u\"\n\n\
         [[repository]]\nname = \"alias\"\nurl = \"sftp:backup.example.org:/srv/example/a\"\n",
    );
    let config = load(&root.dirs).expect("config");
    let urls: Vec<&Url> = config.repositories.iter().map(|r| &r.url).collect();
    assert_eq!(
        urls,
        [
            &Url::Sftp {
                url: "sftp:backup@backup.example.org:/srv/example/u".into(),
                target: "backup@backup.example.org".into(),
            },
            &Url::Sftp {
                url: "sftp:backup.example.org:/srv/example/a".into(),
                target: "backup.example.org".into(),
            },
        ]
    );
}

#[test]
fn the_core_manifest_takes_the_xdg_dirs_and_the_directories_gateway_toml_names() {
    let root = Root::new();
    let srv = &root.srv;
    write(
        &root.dirs.home.join(".config/qb/gateway.toml"),
        format!(
            "# qb's own file, wider TOML than the subset\nlisten = {{ socket = \"x\" }}\n\
             qbd_bearer_file = \"{qb}/bearer\"\n[routes.main]\nfile = \"{a}/spend.json\"  # spend\n\
             audit_file=\"{a}/inner/audit.jsonl\"\ncredentials = \"{b}/creds\"\ntoken_file = \"{b}/token\"\n\
             grace_file = \"{c}/grace\"\nother = \"/elsewhere/x\"\n",
            qb = root.dirs.home.join(".config/qb/data").display(),
            a = srv.join("qb-a").display(),
            b = srv.join("qb-b/sub").display(),
            c = srv.join("qb-b").display(),
        ),
    );
    let config = load(&root.dirs).expect("config");
    let mut expected = core(&root);
    expected.states.push(dir_state("qb", srv.join("qb-a")));
    expected.states.push(dir_state("qb", srv.join("qb-b")));
    assert_eq!(config.manifests, vec![expected]);
}

#[test]
fn core_false_leaves_the_core_manifest_out_and_frees_its_modules() {
    let root = Root::new();
    root.backup_toml("[backup]\ncore = false\n");
    root.manifest(
        "core.toml",
        "[[state]]\nmodule = \"paseka\"\npath = \"/srv/example/paseka\"\nkind = \"dir\"\n\n\
         [[state]]\nmodule = \"qb\"\npath = \"/srv/example/qb\"\nkind = \"dir\"\n",
    );
    let config = load(&root.dirs).expect("config");
    assert!(!config.core);
    let modules: Vec<&str> = config
        .manifests
        .iter()
        .flat_map(|m| &m.states)
        .map(|s| s.module.as_str())
        .collect();
    assert_eq!(modules, ["paseka", "qb"]);
}

#[test]
fn manifests_are_read_in_byte_order_of_their_names_through_symbolic_links() {
    let root = Root::new();
    let state = |name: &str| {
        format!(
            "[[state]]\nmodule = \"example\"\npath = \"/srv/example/{name}\"\nkind = \"file\"\n"
        )
    };
    root.manifest("b.toml", &state("b"));
    root.manifest("B.toml", &state("upper-b"));
    root.manifest("a.toml", &state("a"));
    root.manifest("notes.txt", "not a manifest");
    let kept = root.srv.join("module/backup.toml");
    write(&kept, state("linked"));
    symlink(&kept, root.dirs.manifest_dir().join("c.toml")).expect("symlink");
    let config = load(&root.dirs).expect("config");
    let paths: Vec<String> = config.manifests[1..]
        .iter()
        .map(|m| m.states[0].path.display().to_string())
        .collect();
    assert_eq!(
        paths,
        [
            "/srv/example/upper-b",
            "/srv/example/a",
            "/srv/example/b",
            "/srv/example/linked"
        ]
    );
}
