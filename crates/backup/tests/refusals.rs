//! Every refusal of ADR-0118 sections 4.2 to 4.4 through `paseka-backup plan`: one stderr line
//! `paseka-backup: config: <file> line <n>: <reason>`, nothing on stdout, exit 1.

mod common;

use std::path::Path;

use common::{Root, s, state, write};

/// `plan` refuses with exactly `line` and nothing else.
fn assert_refused(root: &Root, line: &str) {
    let out = root.run(&["plan"]);
    assert_eq!(
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).as_ref(),
            String::from_utf8_lossy(&out.stderr).as_ref(),
        ),
        (
            Some(1),
            "",
            format!("paseka-backup: config: {line}\n").as_str()
        ),
    );
}

/// `backup.toml` holding `text` is refused on line `n` with `reason`.
fn backup_toml_refused(text: &str, n: usize, reason: &str) {
    let root = Root::new();
    let file = root.backup_toml(text);
    assert_refused(&root, &format!("{} line {n}: {reason}", s(&file)));
}

/// A manifest holding `text` is refused on line `n` with `reason`.
fn manifest_refused(text: &str, n: usize, reason: &str) {
    let root = Root::new();
    let file = root.manifest("m.toml", text);
    assert_refused(&root, &format!("{} line {n}: {reason}", s(&file)));
}

const STATE: &str = "[[state]]\nmodule = \"example\"\npath = \"/srv/example/a\"\n";
const DIR_KEYS: &str = "the keys are module, path, kind, optional, exclude, follow, scan_sqlite";
const COMMAND_KEYS: &str =
    "the keys are module, path, kind, optional, argv, name, max_mb, requires, timeout_s";
const BACKUP_TABLES: &str =
    "backup.toml holds [backup], [[repository]], [retention], [replication] and [budget]";
const MANIFEST_TABLES: &str = "a manifest holds [[state]] and [[pre]]";
const REPO: &str = "[[repository]]\nname = \"r\"\n";
const SFTP: &str = "an sftp url is sftp:user@host:/path or sftp:host:/path";

#[test]
fn the_example_with_a_misspelt_key_gives_the_line_of_section_5() {
    let root = Root::new();
    let text = include_str!("fixtures/example.toml").replacen("exclude", "excludes", 1);
    let file = root.manifest("example.toml", &text);
    assert_refused(
        &root,
        &format!(
            "{} line 10: unknown keys for kind=dir: excludes; {DIR_KEYS}",
            s(&file)
        ),
    );
}

#[test]
fn backup_toml_tables_and_keys() {
    let cases: &[(&str, usize, &str)] = &[
        (
            "[extra]\n",
            1,
            &format!("unknown table [extra]; {BACKUP_TABLES}"),
        ),
        (
            "[backup]\n[[extra]]\n",
            2,
            &format!("unknown table [[extra]]; {BACKUP_TABLES}"),
        ),
        (
            "host = \"x\"\n",
            1,
            &format!("unknown keys at the top: host; {BACKUP_TABLES}"),
        ),
        (
            "[[state]]\nkind = \"dir\"\n",
            1,
            "[[state]] belongs in a manifest under backup.d",
        ),
        (
            "[[pre]]\n",
            1,
            "[[pre]] belongs in a manifest under backup.d",
        ),
        ("[[backup]]\n", 1, "[backup] is a table, not [[backup]]"),
        (
            "[retention]\n[[retention]]\n",
            2,
            "retention is both a table and an array of tables",
        ),
        (
            "[repository]\n",
            1,
            "[[repository]] is an array of tables, not [repository]",
        ),
        (
            "[backup]\ncore = true\ntypo = 1\nmore = 2\n",
            3,
            "unknown keys in [backup]: typo, more; the keys are host, password_file, spool, core",
        ),
        (
            "[[repository]]\nname = \"r\"\nurl = \"/srv/example/r\"\nuser = \"x\"\n",
            4,
            "unknown keys in [[repository]]: user; the keys are name, url, ssh_key, copy_from",
        ),
        (
            "[retention]\nkeep_hourly = 1\n",
            2,
            "unknown keys in [retention]: keep_hourly; the keys are keep_daily, keep_weekly, keep_monthly, keep_tags, prune_weekday",
        ),
        ("[[state]\n", 1, "expected ]] after the table name"),
        (
            "[backup]\nhost = 'x'\n",
            2,
            "literal strings are not supported",
        ),
        (
            "[retention]\nkeep_daily = 7.0\n",
            2,
            "floats are not supported",
        ),
    ];
    for &(text, n, reason) in cases {
        backup_toml_refused(text, n, reason);
    }
}

#[test]
fn backup_toml_values() {
    let cases: &[(&str, usize, &str)] = &[
        ("[backup]\nhost = 1\n", 2, "host must be a string"),
        (
            "[backup]\nhost = \"a b\"\n",
            2,
            "host must match [A-Za-z0-9._-]+",
        ),
        ("[backup]\ncore = \"yes\"\n", 2, "core must be a bool"),
        (
            "[backup]\npassword_file = \"key\"\n",
            2,
            "password_file must be absolute or start with ~/",
        ),
        (
            "[backup]\nspool = \"/srv/example/a\\nb\"\n",
            2,
            "spool must not hold a newline or NUL",
        ),
        (
            "[backup]\nspool = \"/var/tmp/spool\"\n",
            2,
            "spool /var/tmp/spool must not be under /tmp or /var/tmp: the unit's PrivateTmp= hides them between runs",
        ),
        (
            "[retention]\nkeep_daily = \"7\"\n",
            2,
            "keep_daily must be an integer",
        ),
        (
            "[retention]\nkeep_tags = \"x\"\n",
            2,
            "keep_tags must be an array of strings",
        ),
        (
            "[retention]\nkeep_tags = [1]\n",
            2,
            "keep_tags must be an array of strings",
        ),
        (
            "[retention]\nkeep_tags = [\"ok\", \"a b\"]\n",
            2,
            "keep_tags entry a b must match [A-Za-z0-9._-]+",
        ),
        (
            "[retention]\nkeep_tags = [\"nightly\"]\n",
            2,
            "keep_tags must not hold nightly",
        ),
        (
            "[retention]\nprune_weekday = \"sunday\"\n",
            2,
            "prune_weekday must be one of mon, tue, wed, thu, fri, sat, sun",
        ),
        (
            "[retention]\nkeep_daily = 0\nkeep_weekly = 0\nkeep_monthly = 0\n",
            1,
            "at least one keep_* must be above 0",
        ),
    ];
    for &(text, n, reason) in cases {
        backup_toml_refused(text, n, reason);
    }
}

#[test]
fn repositories() {
    let cases: &[(String, usize, &str)] = &[
        (
            "[[repository]]\nurl = \"/srv/example/r\"\n".into(),
            1,
            "name is required",
        ),
        (REPO.into(), 1, "url is required"),
        (
            "[[repository]]\nname = \"r2\"\nurl = \"/srv/example/r\"\n".into(),
            2,
            "repository name r2 is taken by the R2 target of the stash entry CLOUDFLARE_R2_BACKUP",
        ),
        (
            "[[repository]]\nname = \"a b\"\n".into(),
            2,
            "name must match [A-Za-z0-9_-]+",
        ),
        (
            format!("{REPO}url = \"/srv/example/a\"\n{REPO}url = \"/srv/example/b\"\n"),
            5,
            "repository name r is given twice",
        ),
        (
            format!("{REPO}url = \"/srv/example/a b\"\n"),
            3,
            "url must be non-empty without whitespace",
        ),
        (
            format!("{REPO}url = \"s3:example-bucket\"\n"),
            3,
            "url must be an absolute path, ~/path, sftp:[user@]host:/path or rclone:remote:path",
        ),
        (format!("{REPO}url = \"sftp:host\"\n"), 3, SFTP),
        (
            format!("{REPO}url = \"sftp:backup.example.org:srv/example\"\n"),
            3,
            SFTP,
        ),
        (
            format!("{REPO}url = \"sftp:@backup.example.org:/srv/example\"\n"),
            3,
            SFTP,
        ),
        (format!("{REPO}url = \"sftp:u@:/srv/example\"\n"), 3, SFTP),
        (
            format!("{REPO}url = \"sftp:u@h@backup.example.org:/srv/example\"\n"),
            3,
            SFTP,
        ),
        (
            format!("{REPO}url = \"sftp:-oProxyCommand=x:/srv/example\"\n"),
            3,
            SFTP,
        ),
        (
            format!("{REPO}url = \"sftp:u@-oProxyCommand=x:/srv/example\"\n"),
            3,
            SFTP,
        ),
        (
            format!("{REPO}url = \"sftp:-u@backup.example.org:/srv/example\"\n"),
            3,
            SFTP,
        ),
        (
            format!("{REPO}url = \"sftp:u/x@backup.example.org:/srv/example\"\n"),
            3,
            SFTP,
        ),
        (
            format!("{REPO}url = \"sftp:backup.example.org/x:/srv/example\"\n"),
            3,
            SFTP,
        ),
        (
            format!("{REPO}url = \"rclone:\"\n"),
            3,
            "an rclone url is rclone:remote:path",
        ),
        (
            format!("{REPO}url = \"rclone:example-remote:b\"\nssh_key = \"/srv/example/k\"\n"),
            4,
            "ssh_key is only for an sftp: url",
        ),
        (
            format!(
                "{REPO}url = \"sftp:u@backup.example.org:/r\"\nssh_key = \"/srv/example/a key\"\n"
            ),
            4,
            "ssh_key must not hold whitespace",
        ),
    ];
    for (text, n, reason) in cases {
        backup_toml_refused(text, *n, reason);
    }
}

#[test]
fn copy_from_names_an_earlier_direct_repository_and_not_two_sftp_ends() {
    let copy = "copy_from must name an earlier repository without copy_from";
    let cases: &[(&str, usize, &str)] = &[
        (
            "[[repository]]\nname = \"a\"\nurl = \"/srv/example/a\"\ncopy_from = \"b\"\n\
             [[repository]]\nname = \"b\"\nurl = \"/srv/example/b\"\n",
            4,
            copy,
        ),
        (
            "[[repository]]\nname = \"a\"\nurl = \"/srv/example/a\"\n\
             [[repository]]\nname = \"b\"\nurl = \"/srv/example/b\"\ncopy_from = \"a\"\n\
             [[repository]]\nname = \"c\"\nurl = \"/srv/example/c\"\ncopy_from = \"b\"\n",
            11,
            copy,
        ),
        (
            "[[repository]]\nname = \"a\"\nurl = \"sftp:u@backup.example.org:/a\"\n\
             [[repository]]\nname = \"b\"\nurl = \"sftp:u@backup.example.org:/b\"\ncopy_from = \"a\"\n",
            7,
            "copy_from between two sftp: repositories is refused: restic has one sftp.command for both ends",
        ),
        (
            "[[repository]]\nname = \"a\"\nurl = \"sftp:backup.example.org:/a\"\n\
             [[repository]]\nname = \"b\"\nurl = \"sftp:u@backup.example.org:/b\"\ncopy_from = \"a\"\n",
            7,
            "copy_from between two sftp: repositories is refused: restic has one sftp.command for both ends",
        ),
    ];
    for &(text, n, reason) in cases {
        backup_toml_refused(text, n, reason);
    }
}

#[test]
fn manifest_tables_and_pre() {
    let cases: &[(&str, usize, &str)] = &[
        (
            "[[repository]]\n",
            1,
            &format!("unknown table [[repository]]; {MANIFEST_TABLES}"),
        ),
        (
            "[backup]\n",
            1,
            &format!("unknown table [backup]; {MANIFEST_TABLES}"),
        ),
        (
            "[state]\n",
            1,
            "[[state]] is an array of tables, not [state]",
        ),
        (
            "module = \"x\"\n",
            1,
            &format!("unknown keys at the top: module; {MANIFEST_TABLES}"),
        ),
        ("[[pre]]\nargv = []\n", 2, "argv must not be empty"),
        ("[[pre]]\ntimeout_s = 5\n", 1, "argv is required"),
        (
            "[[pre]]\nargv = [\"/bin/true\"]\ntimeout_s = 0\n",
            3,
            "timeout_s must be at least 1",
        ),
        (
            "[[pre]]\nargv = [\"/bin/true\"]\nshell = true\n",
            3,
            "unknown keys in [[pre]]: shell; the keys are argv, timeout_s, fatal",
        ),
        ("[[state]\n", 1, "expected ]] after the table name"),
    ];
    for &(text, n, reason) in cases {
        manifest_refused(text, n, reason);
    }
}

#[test]
fn states_and_their_common_keys() {
    let cases: &[(String, usize, &str)] = &[
        (
            "[[state]]\nmodule = \"X\"\npath = \"/srv/example/a\"\nkind = \"dir\"\n".into(),
            2,
            "module must match [a-z][a-z0-9-]{0,31}",
        ),
        (
            format!(
                "[[state]]\nmodule = \"{}\"\npath = \"/a\"\nkind = \"dir\"\n",
                "m".repeat(33)
            ),
            2,
            "module must match [a-z][a-z0-9-]{0,31}",
        ),
        (
            "[[state]]\nmodule = \"example\"\npath = \"/a\"\n".into(),
            1,
            "kind is required",
        ),
        (
            "[[state]]\npath = \"/srv/example/a\"\nkind = \"file\"\n".into(),
            1,
            "module is required",
        ),
        (
            "[[state]]\nmodule = \"example\"\nkind = \"file\"\n".into(),
            1,
            "path is required",
        ),
        (
            format!("{STATE}kind = \"blob\"\n"),
            4,
            "kind must be one of dir, file, sqlite, command",
        ),
        (format!("{STATE}kind = 1\n"), 4, "kind must be a string"),
        (
            "[[state]]\nmodule = \"example\"\npath = \"rel/a\"\nkind = \"dir\"\n".into(),
            3,
            "path must be absolute or start with ~/",
        ),
        (
            "[[state]]\nmodule = \"example\"\npath = \"/srv/a\\nb\"\nkind = \"file\"\n".into(),
            3,
            "path must not hold a newline or NUL",
        ),
    ];
    for (text, n, reason) in cases {
        manifest_refused(text, *n, reason);
    }
}

#[test]
fn keys_of_dir_and_file() {
    let cases: &[(String, usize, &str)] = &[
        (
            format!("{STATE}kind = \"dir\"\nexclude = [\"../x\"]\n"),
            5,
            "exclude ../x must not hold a .. component",
        ),
        (
            format!("{STATE}kind = \"dir\"\nexclude = [\"a/../x\"]\n"),
            5,
            "exclude a/../x must not hold a .. component",
        ),
        (
            format!("{STATE}kind = \"dir\"\nexclude = [\"/abs\"]\n"),
            5,
            "exclude /abs must be relative to path",
        ),
        (
            format!("{STATE}kind = \"dir\"\nexclude = [\"\"]\n"),
            5,
            "exclude must hold no empty pattern",
        ),
        (
            format!("{STATE}kind = \"dir\"\nexclude = \"x\"\n"),
            5,
            "exclude must be an array of strings",
        ),
        (
            format!("{STATE}kind = \"dir\"\nfollow = 1\n"),
            5,
            "follow must be a bool",
        ),
        (
            format!("{STATE}kind = \"dir\"\nscan_sqlite = \"yes\"\n"),
            5,
            "scan_sqlite must be a bool",
        ),
        (
            format!("{STATE}kind = \"file\"\nexclude = [\"x\"]\n"),
            5,
            "unknown keys for kind=file: exclude; the keys are module, path, kind, optional",
        ),
        (
            format!("{STATE}kind = \"dir\"\noptional = \"yes\"\n"),
            5,
            "optional must be a bool",
        ),
        (
            format!("{STATE}kind = \"dir\"\ntypo = 1\n"),
            5,
            &format!("unknown keys for kind=dir: typo; {DIR_KEYS}"),
        ),
    ];
    for (text, n, reason) in cases {
        manifest_refused(text, *n, reason);
    }
}

#[test]
fn keys_of_sqlite_and_command() {
    let cases: &[(String, usize, &str)] = &[
        (
            format!("{STATE}kind = \"sqlite\"\nmax_mb = 1\n"),
            5,
            "unknown keys for kind=sqlite: max_mb; the keys are module, path, kind, optional, copy, check, name, replicate",
        ),
        (
            format!("{STATE}kind = \"sqlite\"\ncopy = \"dump\"\n"),
            5,
            "copy must be one of pages, rows",
        ),
        (
            format!("{STATE}kind = \"sqlite\"\ncopy = \"rows\"\ncheck = \"quick\"\n"),
            6,
            "check is for copy = \"pages\"; restore checks the database it builds from a rows copy",
        ),
        (
            format!("{STATE}kind = \"command\"\ncheck = \"quick\"\n"),
            5,
            &format!("unknown keys for kind=command: check; {COMMAND_KEYS}"),
        ),
        (
            format!("{STATE}kind = \"sqlite\"\ncheck = \"fast\"\n"),
            5,
            "check must be one of auto, integrity, quick, none",
        ),
        (
            format!("{STATE}kind = \"sqlite\"\nname = \".hidden\"\n"),
            5,
            "name must be a plain file name: no /, not starting with .",
        ),
        (
            "[[state]]\nmodule = \"example\"\npath = \"/srv/.x.db\"\nkind = \"sqlite\"\n".into(),
            3,
            "name must be a plain file name: no /, not starting with .",
        ),
        (
            format!("{STATE}kind = \"command\"\nargv = [\"x\"]\nmax_mb = 1\n"),
            1,
            "name is required",
        ),
        (
            format!("{STATE}kind = \"command\"\nname = \"n\"\nmax_mb = 1\n"),
            1,
            "argv is required",
        ),
        (
            format!("{STATE}kind = \"command\"\nargv = [\"x\"]\nname = \"n\"\n"),
            1,
            "max_mb is required",
        ),
        (
            format!("{STATE}kind = \"command\"\nargv = [\"x\"]\nname = \"a/b\"\nmax_mb = 1\n"),
            6,
            "name must be a plain file name: no /, not starting with .",
        ),
        (
            format!("{STATE}kind = \"command\"\nargv = [\"x\"]\nname = \"n\"\nmax_mb = 0\n"),
            7,
            "max_mb must be at least 1",
        ),
        (
            format!("{STATE}kind = \"command\"\nargv = [\"x\", \"\"]\nname = \"n\"\nmax_mb = 1\n"),
            5,
            "argv must hold no empty string",
        ),
        (
            format!(
                "{STATE}kind = \"command\"\nargv = [\"x\"]\nname = \"n\"\nmax_mb = 1\ntimeout_s = 0\n"
            ),
            8,
            "timeout_s must be at least 1",
        ),
        (
            format!(
                "{STATE}kind = \"command\"\nargv = [\"x\"]\nname = \"n\"\nmax_mb = 1\nrequires = \"rel\"\n"
            ),
            8,
            "requires must be absolute or start with ~/",
        ),
    ];
    for (text, n, reason) in cases {
        manifest_refused(text, *n, reason);
    }
}

#[test]
fn a_dir_of_root_or_of_a_path_holding_the_home_is_refused() {
    let root = Root::new();
    let parent = root.dirs.home.parent().expect("parent");
    for (path, shown) in [
        ("/".to_owned(), "/".to_owned()),
        ("~".to_owned(), s(&root.dirs.home)),
        (s(parent), s(parent)),
    ] {
        let file = root.manifest(
            "m.toml",
            &format!("[[state]]\nmodule = \"example\"\npath = \"{path}\"\nkind = \"dir\"\n"),
        );
        assert_refused(
            &root,
            &format!(
                "{} line 3: dir {shown} holds the home; name the directories to back up",
                s(&file)
            ),
        );
    }
}

#[test]
fn core_modules_are_refused_under_backup_d_while_core_is_true() {
    for module in ["paseka", "qb"] {
        manifest_refused(
            &format!(
                "[[state]]\nmodule = \"{module}\"\npath = \"/srv/example/a\"\nkind = \"dir\"\n"
            ),
            2,
            &format!(
                "module {module} belongs to the core's built-in manifest; set core = false in [backup] of backup.toml to name its states here"
            ),
        );
    }
}

#[test]
fn a_path_twice_across_manifests_names_both_files() {
    let root = Root::new();
    let first = root.manifest("a.toml", &state(Path::new("/srv/example/a"), "dir", ""));
    let second = root.manifest(
        "b.toml",
        &format!(
            "{}{}",
            state(Path::new("/srv/example/b"), "file", ""),
            state(Path::new("/srv/example/a/"), "file", "")
        ),
    );
    assert_refused(
        &root,
        &format!(
            "{} line 5: duplicate state path /srv/example/a, also in {} line 1",
            s(&second),
            s(&first)
        ),
    );
}

#[test]
fn a_path_twice_in_one_manifest_or_beside_the_core_is_refused() {
    let root = Root::new();
    let file = root.manifest(
        "m.toml",
        &format!(
            "{}{}",
            state(Path::new("/srv/example/a"), "dir", ""),
            state(Path::new("/srv/example/a"), "file", "")
        ),
    );
    assert_refused(
        &root,
        &format!(
            "{} line 5: duplicate state path /srv/example/a, also in {} line 1",
            s(&file),
            s(&file)
        ),
    );

    let root = Root::new();
    let qb = root.dirs.home.join(".config/qb");
    let file = root.manifest("m.toml", &state(&qb, "dir", ""));
    assert_refused(
        &root,
        &format!(
            "{} line 1: duplicate state path {}, also in the core's built-in manifest",
            s(&file),
            s(&qb)
        ),
    );
}

#[test]
fn a_spool_name_twice_is_refused() {
    manifest_refused(
        &format!(
            "{}{}",
            state(Path::new("/srv/example/a/x.db"), "sqlite", ""),
            state(Path::new("/srv/example/b/x.db"), "sqlite", "")
        ),
        5,
        "duplicate spool name example/x.db",
    );
    manifest_refused(
        &format!(
            "{}name = \"x.db\"\n{}argv = [\"/bin/true\"]\nname = \"x.db\"\nmax_mb = 1\n",
            state(Path::new("/srv/example/a.db"), "sqlite", ""),
            state(Path::new("/srv/example/x"), "command", "")
        ),
        6,
        "duplicate spool name example/x.db",
    );
}

#[test]
fn the_backups_own_files_may_not_lie_under_a_dir_state() {
    let root = Root::new();
    let manifest = root.manifest("m.toml", &state(Path::new("/srv/example"), "dir", ""));
    let file = root.backup_toml("[backup]\npassword_file = \"/srv/example/key\"\n");
    assert_refused(
        &root,
        &format!(
            "{} line 2: password_file /srv/example/key lies under the dir state /srv/example of {} line 1",
            s(&file),
            s(&manifest)
        ),
    );
    let file = root.backup_toml("[backup]\nspool = \"/srv/example/spool\"\n");
    assert_refused(
        &root,
        &format!(
            "{} line 2: spool /srv/example/spool lies under the dir state /srv/example of {} line 1",
            s(&file),
            s(&manifest)
        ),
    );
    let file = root.backup_toml("[[repository]]\nname = \"near\"\nurl = \"/srv/example/repo\"\n");
    assert_refused(
        &root,
        &format!(
            "{} line 3: repository near /srv/example/repo lies under the dir state /srv/example of {} line 1",
            s(&file),
            s(&manifest)
        ),
    );
}

#[test]
fn a_default_own_path_under_a_dir_state_is_refused_at_that_state() {
    let root = Root::new();
    let share = root.dirs.home.join(".local/share");
    let manifest = root.manifest("m.toml", &state(&share, "dir", ""));
    assert_refused(
        &root,
        &format!(
            "{} line 1: the default password_file {} lies under the dir state {}",
            s(&manifest),
            s(&root.password()),
            s(&share)
        ),
    );
}

#[test]
fn a_gateway_toml_value_that_is_not_one_absolute_path_in_quotes_is_refused_naming_its_line() {
    let root = Root::new();
    let gateway = root.dirs.home.join(".config/qb/gateway.toml");
    for (value, reason) in [
        (
            "/srv/example/qb/spend",
            "spend_file must be one absolute path in double quotes",
        ),
        (
            "\"spend\"",
            "spend_file must be one absolute path in double quotes",
        ),
        (
            "\"/srv/a\" \"/srv/b\"",
            "spend_file must be one absolute path in double quotes",
        ),
        (
            "[\"/srv/a\"]",
            "spend_file must be one absolute path in double quotes",
        ),
    ] {
        write(&gateway, format!("[gateway]\nspend_file = {value}\n"));
        assert_refused(&root, &format!("{} line 2: {reason}", s(&gateway)));
    }
    write(&gateway, "\n\ngrace_file = \"/grace\"\n");
    assert_refused(
        &root,
        &format!(
            "{} line 3: grace_file names /grace: dir / holds the home; name the directories to back up",
            s(&gateway)
        ),
    );
    root.backup_toml("[backup]\ncore = false\n");
    let out = root.run(&["plan"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
}

#[test]
fn an_unreadable_backup_toml_is_one_line() {
    let root = Root::new();
    let file = root.dirs.backup_toml();
    std::fs::create_dir_all(&file).expect("a directory in its place");
    let out = root.run(&["plan"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr.starts_with(&format!("paseka-backup: config: {}: ", s(&file)))
            && stderr.lines().count() == 1,
        "{stderr}"
    );
}

#[test]
fn replication_table_and_keys() {
    let durations = "must be a whole number above 0 of s, m or h, such as 1m";
    let cases: &[(&str, usize, String)] = &[
        (
            "[[replication]]\n",
            1,
            "[replication] is a table, not [[replication]]".into(),
        ),
        (
            "[replication]\nsync_every = \"1m\"\n",
            2,
            "unknown keys in [replication]: sync_every; the keys are enabled, sync_interval, \
             snapshot_interval, retention, lag_alert, dir"
                .into(),
        ),
        (
            "[replication]\nenabled = \"yes\"\n",
            2,
            "enabled must be a bool".into(),
        ),
        (
            "[replication]\nsync_interval = \"1 minute\"\n",
            2,
            format!("sync_interval {durations}"),
        ),
        (
            "[replication]\nsnapshot_interval = 168\n",
            2,
            "snapshot_interval must be a string".into(),
        ),
        (
            "[replication]\nretention = \"0h\"\n",
            2,
            format!("retention {durations}"),
        ),
        (
            "[replication]\nlag_alert = \"20 min\"\n",
            2,
            format!("lag_alert {durations}"),
        ),
        (
            "[replication]\nlag_alert = \"0m\"\n",
            2,
            format!("lag_alert {durations}"),
        ),
        (
            "[replication]\nlag_alert = 20\n",
            2,
            "lag_alert must be a string".into(),
        ),
        (
            "[replication]\ndir = \"replicas\"\n",
            2,
            "dir must be absolute or start with ~/".into(),
        ),
        (
            "[replication]\ndir = \"/srv/example/$HOME\"\n",
            2,
            "dir must not hold $: Litestream expands $ in its config".into(),
        ),
    ];
    for (text, n, reason) in cases {
        backup_toml_refused(text, *n, reason);
    }
}

#[test]
fn budget_table_and_keys() {
    let cases: &[(&str, usize, &str)] = &[
        ("[[budget]]\n", 1, "[budget] is a table, not [[budget]]"),
        (
            "[budget]\nmax_added = 300\n",
            2,
            "unknown keys in [budget]: max_added; the keys are max_added_packed, max_files_new, \
             max_duration",
        ),
        (
            "[budget]\nmax_added_packed = 0\n",
            2,
            "max_added_packed must be at least 1",
        ),
        (
            "[budget]\nmax_added_packed = \"300MiB\"\n",
            2,
            "max_added_packed must be an integer",
        ),
        (
            "[budget]\nmax_files_new = 0\n",
            2,
            "max_files_new must be at least 1",
        ),
        (
            "[budget]\nmax_duration = \"30 min\"\n",
            2,
            "max_duration must be a whole number above 0 of s, m or h, such as 30m",
        ),
        (
            "[budget]\nmax_duration = 1800\n",
            2,
            "max_duration must be a string",
        ),
    ];
    for (text, n, reason) in cases {
        backup_toml_refused(text, *n, reason);
    }
}

#[test]
fn replicate_is_a_bool_of_sqlite_only_without_a_dollar() {
    let cases: &[(String, usize, String)] = &[
        (
            format!("{STATE}kind = \"dir\"\nreplicate = true\n"),
            5,
            format!("unknown keys for kind=dir: replicate; {DIR_KEYS}"),
        ),
        (
            format!("{STATE}kind = \"sqlite\"\nreplicate = \"yes\"\n"),
            5,
            "replicate must be a bool".into(),
        ),
        (
            format!("{STATE}kind = \"sqlite\"\nname = \"a$b\"\nreplicate = true\n"),
            6,
            "a replicated database's path and name must not hold $: Litestream expands $ in its \
             config"
                .into(),
        ),
    ];
    for (text, n, reason) in cases {
        manifest_refused(text, *n, reason);
    }
}

#[test]
fn the_replication_dir_under_a_dir_state_is_refused_only_when_a_database_is_replicated() {
    let root = Root::new();
    let notes = root.srv.join("notes");
    std::fs::create_dir_all(&notes).expect("mkdir");
    let replica = format!("dir = \"{}\"\n", s(&notes.join("replica")));
    root.manifest("m.toml", &state(&notes, "dir", ""));
    root.backup_toml(&format!("[backup]\ncore = false\n[replication]\n{replica}"));
    assert_eq!(root.run(&["plan"]).status.code(), Some(0));
    root.backup_toml(&format!(
        "[backup]\ncore = false\n[replication]\nenabled = true\n{replica}"
    ));
    assert_eq!(root.run(&["plan"]).status.code(), Some(0));

    let app = root.srv.join("app.db");
    let manifest = root.manifest(
        "m.toml",
        &format!(
            "{}{}",
            state(&notes, "dir", ""),
            state(&app, "sqlite", "replicate = true\n")
        ),
    );
    assert_refused(
        &root,
        &format!(
            "{} line 5: replication dir {} lies under the dir state {} of {} line 1",
            s(&root.dirs.backup_toml()),
            s(&notes.join("replica")),
            s(&notes),
            s(&manifest)
        ),
    );
}
