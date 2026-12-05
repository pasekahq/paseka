//! The databases Litestream replicates (ADR-0118 section 16) through the binary and the fake restic
//! of `tests/common`: which ones, their replicas in `plan` and in `litestream-config`, and a nightly
//! run that neither copies them nor gives restic their files.

mod common;

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use common::{
    ENDPOINT, KEY_ID, Root, S3_SECRET, core, enable, make_db, put_r2_entry, s, state, stderr,
    stdout, write,
};
use paseka_backup::config::AGE_KEY;
use paseka_backup::pattern::escape;
use paseka_backup::plan::REPLICATE_DROPIN;
use paseka_backup::replicate::OFF;

/// The excludes of a replicated database: its live files, then its shadow directory.
fn replicated_excludes(db: &Path) -> Vec<String> {
    let shadow = db.with_file_name(format!(
        ".{}-litestream",
        db.file_name().expect("name").to_string_lossy()
    ));
    let mut out: Vec<String> = ["", "-wal", "-shm", "-journal"]
        .iter()
        .map(|suffix| format!("{}{suffix}", escape(db)))
        .collect();
    out.push(escape(&shadow));
    out
}

#[test]
fn plan_lists_the_core_databases_and_a_replicated_state_with_their_file_replicas_and_copies_the_rest()
 {
    let root = Root::new();
    enable(&root);
    let core = core(&root);
    let app = root.srv.join("app.db");
    make_db(&app, "WAL", 1);
    root.manifest("m.toml", &state(&app, "sqlite", "replicate = true\n"));

    let out = root.run(&["plan"]);

    assert_eq!((out.status.code(), stderr(&out)), (Some(0), String::new()));
    let lines = stdout(&out);
    let replica = root.dirs.data().join("replica");
    let mut expected =
        vec!["replication by Litestream: sync every 1m, snapshot every 168h, kept 504h".to_owned()];
    for (module, db, name) in [
        ("paseka", &core.archive, "memory.archive"),
        ("paseka", &core.journal, "engine.journal"),
        ("example", &app, "app.db"),
    ] {
        expected.push(format!(
            "replicated {module} {} -> file {}",
            s(db),
            s(&replica.join(module).join(name))
        ));
        expected.extend(
            replicated_excludes(db)
                .into_iter()
                .map(|p| format!("  exclude {p}")),
        );
    }
    let at = lines
        .iter()
        .position(|l| l.starts_with("replication by Litestream"))
        .expect("the replication block");
    assert_eq!(lines[at..at + expected.len()], expected[..], "{lines:?}");
    let found: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("  sqlite found ") || l.starts_with("sqlite "))
        .collect();
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with(&format!("  sqlite found {} -> ", s(&core.inbox))));
}

#[test]
fn litestream_config_gives_file_replicas_with_the_settings_and_only_age_references() {
    let root = Root::new();
    let core = core(&root);
    root.backup_toml(
        "[replication]\nenabled = true\nsync_interval = \"10s\"\nsnapshot_interval = \"24h\"\nretention = \"72h\"\ndir = \"~/replicas\"\n",
    );

    let out = root.run(&["litestream-config"]);

    assert_eq!((out.status.code(), stderr(&out)), (Some(0), String::new()));
    let replicas = root.dirs.home.join("replicas/paseka");
    let mut expected = vec![
        "# Written by paseka-backup litestream-config; Litestream fills each variable reference from its environment.".to_owned(),
        "dbs:".to_owned(),
    ];
    for (db, name) in [
        (&core.archive, "memory.archive"),
        (&core.journal, "engine.journal"),
    ] {
        expected.extend([
            format!("  - path: \"{}\"", s(db)),
            "    replicas:".to_owned(),
            "      - type: file".to_owned(),
            format!("        path: \"{}\"", s(&replicas.join(name))),
            "        sync-interval: 10s".to_owned(),
            "        snapshot-interval: 24h".to_owned(),
            "        retention: 72h".to_owned(),
            "        age:".to_owned(),
            "          identities:".to_owned(),
            "            - \"${LITESTREAM_AGE_IDENTITY}\"".to_owned(),
            "          recipients:".to_owned(),
            "            - \"${LITESTREAM_AGE_RECIPIENT}\"".to_owned(),
        ]);
    }
    assert_eq!(stdout(&out), expected);
}

#[test]
fn with_the_r2_entry_each_replica_is_in_its_bucket_under_litestream_with_key_references() {
    let root = Root::new();
    enable(&root);
    let core = core(&root);
    put_r2_entry(&root);

    let plan = root.run(&["plan"]);
    let config = root.run(&["litestream-config"]);

    assert_eq!(
        (plan.status.code(), stderr(&plan)),
        (Some(0), String::new())
    );
    assert!(
        stdout(&plan).contains(&format!(
            "replicated paseka {} -> s3 {ENDPOINT}/paseka-example/litestream/paseka/memory.archive",
            s(&core.archive)
        )),
        "{:?}",
        stdout(&plan)
    );
    assert_eq!(
        (config.status.code(), stderr(&config)),
        (Some(0), String::new())
    );
    let text = String::from_utf8_lossy(&config.stdout).into_owned();
    let first = format!(
        "  - path: \"{}\"\n    replicas:\n      - type: s3\n        endpoint: \"{ENDPOINT}\"\n        \
         bucket: \"paseka-example\"\n        path: \"litestream/paseka/memory.archive\"\n        \
         region: auto\n        force-path-style: true\n        \
         access-key-id: \"${{LITESTREAM_ACCESS_KEY_ID}}\"\n        \
         secret-access-key: \"${{LITESTREAM_SECRET_ACCESS_KEY}}\"\n        sync-interval: 1m\n        \
         snapshot-interval: 168h\n        retention: 504h\n        age:\n          identities:\n            \
         - \"${{LITESTREAM_AGE_IDENTITY}}\"\n          recipients:\n            \
         - \"${{LITESTREAM_AGE_RECIPIENT}}\"\n",
        s(&core.archive)
    );
    assert!(text.contains(&first), "{text}");
    assert!(text.contains("path: \"litestream/paseka/engine.journal\""));
    for secret in [KEY_ID, S3_SECRET] {
        assert!(!text.contains(secret) && !stdout(&plan).join("\n").contains(secret));
    }
}

#[test]
fn litestream_config_without_a_replicated_database_says_so_and_exits_0() {
    let root = Root::new();
    enable(&root);

    let out = root.run(&["litestream-config"]);

    assert_eq!(
        (out.status.code(), stdout(&out), stderr(&out)),
        (
            Some(0),
            vec!["no database is replicated".to_owned()],
            String::new()
        )
    );
}

#[test]
fn litestream_config_fails_on_an_r2_entry_it_cannot_read() {
    let root = Root::new();
    enable(&root);
    core(&root);
    root.put_secret("CLOUDFLARE_R2_BACKUP", "not json");

    let out = root.run(&["litestream-config"]);

    assert_eq!(
        (out.status.code(), stdout(&out), stderr(&out)),
        (
            Some(1),
            Vec::new(),
            "paseka-backup: r2: stash entry CLOUDFLARE_R2_BACKUP: the value is not a JSON object; \
             the repository r2 is left out\n"
                .to_owned()
        )
    );
}

#[test]
fn litestream_config_names_an_r2_target_not_set_up_in_a_comment_as_plan_does() {
    let root = Root::new();
    enable(&root);
    core(&root);
    root.put_secret("CLOUDFLARE_API_TOKEN", "cloudflare-cloudflare-0000");
    let line = "r2: not set up: the stash holds CLOUDFLARE_API_TOKEN without CLOUDFLARE_R2_BACKUP; \
                the bot's answer to /secret CLOUDFLARE_API_TOKEN said why, and saving the token \
                again retries";

    let config = root.run(&["litestream-config"]);
    let plan = root.run(&["plan"]);

    assert_eq!(
        (config.status.code(), stderr(&config)),
        (Some(0), String::new())
    );
    let lines = stdout(&config);
    assert_eq!(lines[1..3], [format!("# {line}"), "dbs:".to_owned()]);
    assert!(lines.contains(&"      - type: file".to_owned()));
    assert!(stdout(&plan).contains(&line.to_owned()));
}

/// The excludes restic got in the last backup call.
fn last_excludes(root: &Root) -> Vec<String> {
    let n = (1..=root.restic_calls().len())
        .rev()
        .find(|n| root.calls.join(format!("excludes-{n}")).exists())
        .expect("a backup call");
    root.recorded_lines("excludes", n)
}

#[test]
fn a_run_neither_copies_a_replicated_database_nor_gives_restic_its_files_and_drops_its_old_copy() {
    let root = Root::new();
    enable(&root);
    root.initialised();
    let core = core(&root);
    let toml = fs::read_to_string(&root.dirs.paseka_toml).expect("paseka.toml");
    fs::remove_file(&root.dirs.paseka_toml).expect("rm");
    let first = root.run(&["backup"]);
    assert_eq!(first.status.code(), Some(0), "{}", stderr(&first));
    let found = |db: &Path| {
        root.spool()
            .join("paseka/.found")
            .join(db.strip_prefix("/").expect("absolute"))
    };
    assert!(found(&core.archive).is_file());
    write(&root.dirs.paseka_toml, toml);

    let out = root.run(&["backup"]);

    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    assert!(!found(&core.archive).exists() && !found(&core.journal).exists());
    assert!(found(&core.inbox).is_file());
    let files: Vec<String> = root
        .last_files_from()
        .into_iter()
        .filter(|f| f.contains("/.found/"))
        .collect();
    assert_eq!(files, [s(&found(&core.inbox))]);
    let excludes = last_excludes(&root);
    for db in [&core.archive, &core.journal] {
        for pattern in replicated_excludes(db) {
            assert!(excludes.contains(&pattern), "{pattern} not in {excludes:?}");
        }
    }
}

#[test]
fn a_replicated_path_in_paseka_toml_that_is_relative_or_holds_a_dollar_is_refused() {
    for (value, reason) in [
        (
            "memory.archive",
            "memory.archive must be an absolute path to be replicated",
        ),
        (
            "/srv/example/$HOME/archive",
            "memory.archive must not hold $ to be replicated: Litestream expands $ in its config",
        ),
    ] {
        let root = Root::new();
        enable(&root);
        write(
            &root.dirs.paseka_toml,
            format!("[memory]\narchive = \"{value}\"\n"),
        );

        let out = root.run(&["plan"]);

        assert_eq!(
            (out.status.code(), stdout(&out), stderr(&out)),
            (
                Some(1),
                Vec::new(),
                format!(
                    "paseka-backup: config: {} line 2: {reason}\n",
                    s(&root.dirs.paseka_toml)
                )
            )
        );
    }
}

#[test]
fn a_database_replicated_twice_is_refused_at_its_second_state() {
    let root = Root::new();
    enable(&root);
    let core = core(&root);
    let file = root.manifest(
        "m.toml",
        &state(
            &core.archive,
            "sqlite",
            "name = \"archive\"\nreplicate = true\n",
        ),
    );

    let out = root.run(&["plan"]);

    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            format!(
                "paseka-backup: config: {} line 1: the database {} is replicated twice, also as \
                 paseka/memory.archive of {} line 5\n",
                s(&file),
                s(&core.archive),
                s(&root.dirs.paseka_toml)
            )
        )
    );
}

#[test]
fn a_paseka_toml_that_cannot_be_decoded_is_one_config_line() {
    let root = Root::new();
    enable(&root);
    write(&root.dirs.paseka_toml, "[memory]\narchive = 7\n");

    let out = root.run(&["litestream-config"]);

    assert_eq!(
        (out.status.code(), stdout(&out), stderr(&out)),
        (
            Some(1),
            Vec::new(),
            format!(
                "paseka-backup: config: {} line 2: memory.archive must be a string\n",
                s(&root.dirs.paseka_toml)
            )
        )
    );
}

#[test]
fn with_replication_off_a_run_copies_the_core_databases_for_restic_and_both_commands_say_it_is_off()
{
    let root = Root::new();
    root.initialised();
    let core = core(&root);

    let out = root.run(&["backup"]);
    let plan = root.run(&["plan"]);
    let config = root.run(&["litestream-config"]);

    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    let copy = |db: &Path| {
        root.spool()
            .join("paseka/.found")
            .join(db.strip_prefix("/").expect("absolute"))
    };
    let files = root.last_files_from();
    for db in [&core.archive, &core.journal] {
        assert!(copy(db).is_file(), "{db:?}");
        assert!(files.contains(&s(&copy(db))), "{files:?}");
    }
    assert!(
        stdout(&plan).contains(&OFF.to_owned()),
        "{:?}",
        stdout(&plan)
    );
    assert_eq!(
        (config.status.code(), stdout(&config), stderr(&config)),
        (Some(0), vec![OFF.to_owned()], String::new())
    );
}

#[test]
fn with_replication_on_and_no_r2_entry_restic_reads_the_file_replica_directory() {
    let root = Root::new();
    enable(&root);
    root.initialised();
    core(&root);
    let replica = root.dirs.data().join("replica");
    write(
        &replica.join("paseka/memory.archive/generations/0a/wal/00000000.wal.lz4"),
        "encrypted segment",
    );

    let plan = root.run(&["plan"]);
    let out = root.run(&["backup"]);

    assert!(
        stdout(&plan).contains(&format!("replica dir {} -> restic", s(&replica))),
        "{:?}",
        stdout(&plan)
    );
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    assert!(root.last_files_from().contains(&s(&replica)));
}

#[test]
fn with_replication_off_a_replicate_state_is_copied_listed_and_kept_like_any_other() {
    let root = Root::new();
    root.initialised();
    let app = root.srv.join("app.db");
    make_db(&app, "WAL", 1);
    root.without_core("", &state(&app, "sqlite", "replicate = true\n"));
    let copy = root.spool().join("example/app.db");

    let plan = root.run(&["plan"]);
    let first = root.run(&["backup"]);
    let before = fs::metadata(&copy).expect("the copy");
    let second = root.run(&["backup"]);

    assert_eq!(
        (plan.status.code(), stderr(&plan)),
        (Some(0), String::new())
    );
    let lines = stdout(&plan);
    assert!(
        lines.contains(&format!(
            "sqlite example {} -> {} (check auto)",
            s(&app),
            s(&copy)
        )),
        "{lines:?}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.starts_with("replicat"))
            .collect::<Vec<_>>(),
        [&OFF.to_owned()]
    );
    for out in [&first, &second] {
        assert_eq!(
            (out.status.code(), stderr(out)),
            (Some(0), String::new()),
            "{:?}",
            stdout(out)
        );
    }
    let after = fs::metadata(&copy).expect("the copy");
    assert_eq!(
        (after.ino(), after.mtime(), after.mtime_nsec()),
        (before.ino(), before.mtime(), before.mtime_nsec())
    );
    assert!(root.last_files_from().contains(&s(&copy)));
}

#[test]
fn plan_names_the_replicate_units_dropin_lines_outside_its_writable_dirs_and_whether_the_age_key_exists()
 {
    let root = Root::new();
    let replicas = root.path.join("replicas");
    root.backup_toml(&format!(
        "[replication]\nenabled = true\ndir = \"{}\"\n",
        s(&replicas)
    ));
    core(&root);
    let app = root.srv.join("app/app.db");
    make_db(&app, "WAL", 1);
    root.manifest("m.toml", &state(&app, "sqlite", "replicate = true\n"));
    let key = root.dirs.data().join(AGE_KEY);

    let before = root.run(&["plan"]);
    write(&key, "synthetic");
    let after = root.run(&["plan"]);

    assert_eq!(
        (before.status.code(), stderr(&before)),
        (Some(0), String::new())
    );
    let dropin: Vec<String> = stdout(&before)
        .into_iter()
        .filter(|l| l.starts_with(REPLICATE_DROPIN))
        .collect();
    assert_eq!(
        dropin,
        [
            format!(
                "{REPLICATE_DROPIN} ReadWritePaths=-{}",
                s(&root.srv.join("app"))
            ),
            format!("{REPLICATE_DROPIN} ReadWritePaths=-{}", s(&replicas)),
        ]
    );
    let line = |out: &std::process::Output| {
        stdout(out)
            .into_iter()
            .filter(|l| l.starts_with("age key "))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        line(&before),
        [format!(
            "age key {}: it does not exist; paseka-backup init writes it",
            s(&key)
        )]
    );
    assert_eq!(line(&after), [format!("age key {}", s(&key))]);
}
