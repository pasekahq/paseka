//! `paseka-backup backup` into several repositories against the fake restic of `tests/common`:
//! `copy_from`, the direct backup instead of a copy, independent repositories and the sftp
//! options (ADR-0118 sections 6 and 8).

mod common;

use std::path::PathBuf;

use common::{KEY, Root, SNAPSHOT, SUMMARY, backup_args, s, state, stderr, stdout, write};

const SSH_OPTIONS: &str = "-o BatchMode=yes -o ConnectTimeout=15 -o ServerAliveInterval=60 \
                           -o StrictHostKeyChecking=accept-new -s sftp";

/// `backup.toml` without the core's manifest holding `repositories`, and one `dir` state.
fn configure(root: &Root, repositories: &str) {
    let notes = root.srv.join("notes");
    write(&notes.join("a.txt"), "a");
    root.backup_toml(&format!("[backup]\ncore = false\n\n{repositories}"));
    root.manifest("m.toml", &state(&notes, "dir", ""));
}

/// A local repository's path under the scratch account.
fn local(root: &Root, name: &str) -> PathBuf {
    root.path.join("repos").join(name)
}

/// A local repository that holds a `config`, with the password file written.
fn existing(root: &Root, name: &str) -> String {
    write(&root.password(), KEY);
    let path = local(root, name);
    write(&path.join("config"), "");
    s(&path)
}

fn repository(name: &str, url: &str, extra: &str) -> String {
    format!("[[repository]]\nname = \"{name}\"\nurl = \"{url}\"\n{extra}\n")
}

/// The argv of one restic call: `--repo url`, then `options`, then `args`.
fn call(url: &str, options: &[String], args: Vec<String>) -> Vec<String> {
    let mut call = vec!["--repo".to_owned(), url.to_owned()];
    call.extend_from_slice(options);
    call.extend(args);
    call
}

fn copy_args(root: &Root, from: &str) -> Vec<String> {
    [
        "copy",
        "--from-repo",
        from,
        "--from-password-file",
        &s(&root.password()),
        SNAPSHOT,
        "--retry-lock",
        "10m",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn sftp(target: &str, key: Option<&str>) -> Vec<String> {
    let key = key
        .map(|key| format!(" -i {key} -o IdentitiesOnly=yes"))
        .unwrap_or_default();
    vec![
        "-o".to_owned(),
        format!("sftp.command=ssh {target}{key} {SSH_OPTIONS}"),
    ]
}

fn version() -> Vec<String> {
    vec!["version".to_owned()]
}

#[test]
fn a_repository_naming_copy_from_gets_a_copy_of_its_sources_new_snapshot_and_the_disk_is_read_once()
{
    let root = Root::new();
    let a = existing(&root, "a");
    let b = existing(&root, "b");
    configure(
        &root,
        &[
            repository("a", &a, ""),
            repository("b", &b, "copy_from = \"a\""),
        ]
        .concat(),
    );
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    assert_eq!(
        root.restic_calls(),
        [
            version(),
            call(&a, &[], backup_args(&root, "paseka")),
            call(&b, &[], copy_args(&root, &a)),
        ]
    );
    assert!(root.calls.join("files-from-2").exists());
    assert!(!root.calls.join("files-from-3").exists());
    let lines = stdout(&out);
    assert!(lines.contains(&format!("backup a: {SUMMARY}")), "{lines:?}");
    assert!(lines.contains(&format!("copy b: snapshot {SNAPSHOT} of a")));
    assert!(lines.contains(&"copy b restic: snapshot fedcba98 saved".to_owned()));
    assert!(
        !lines.iter().any(|l| l.starts_with("warning:")),
        "{lines:?}"
    );
}

#[test]
fn first_use_initialises_a_copying_repository_with_its_sources_chunker_parameters() {
    let root = Root::new();
    let a = s(&local(&root, "a"));
    let b = s(&local(&root, "b"));
    configure(
        &root,
        &[
            repository("a", &a, ""),
            repository("b", &b, "copy_from = \"a\""),
        ]
        .concat(),
    );
    let out = root.run(&["backup"]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    let password = s(&root.password());
    assert_eq!(
        root.restic_calls(),
        [
            version(),
            call(&a, &[], vec!["init".to_owned()]),
            call(&a, &[], backup_args(&root, "paseka")),
            call(
                &b,
                &[],
                [
                    "init",
                    "--from-repo",
                    &a,
                    "--from-password-file",
                    &password,
                    "--copy-chunker-params",
                ]
                .map(str::to_owned)
                .to_vec()
            ),
            call(&b, &[], copy_args(&root, &a)),
        ]
    );
}

#[test]
fn a_failed_copy_gives_that_repository_a_direct_backup_with_one_warning_line() {
    let root = Root::new();
    let a = existing(&root, "a");
    let b = existing(&root, "b");
    configure(
        &root,
        &[
            repository("a", &a, ""),
            repository("b", &b, "copy_from = \"a\""),
        ]
        .concat(),
    );
    let out = root.run_with(&["backup"], &[("FAKE_RESTIC_FAIL_COPY", "1")]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    assert_eq!(
        root.restic_calls(),
        [
            version(),
            call(&a, &[], backup_args(&root, "paseka")),
            call(&b, &[], copy_args(&root, &a)),
            call(&b, &[], backup_args(&root, "paseka")),
        ]
    );
    let lines = stdout(&out);
    let warnings: Vec<&String> = lines.iter().filter(|l| l.starts_with("warning:")).collect();
    assert_eq!(
        warnings,
        ["warning: copy b: restic exited 1; a direct backup instead"]
    );
    assert!(lines.contains(&"copy b restic: Fatal: unable to open source repository".to_owned()));
    assert!(lines.contains(&format!("backup b: {SUMMARY}")), "{lines:?}");
}

#[test]
fn a_source_without_a_new_snapshot_gives_its_copy_a_direct_backup_and_fails_the_run() {
    let root = Root::new();
    let a = existing(&root, "a");
    let b = existing(&root, "b");
    configure(
        &root,
        &[
            repository("a", &a, ""),
            repository("b", &b, "copy_from = \"a\""),
        ]
        .concat(),
    );
    let out = root.run_with(&["backup"], &[("FAKE_RESTIC_FAIL_REPOS", &a)]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            "paseka-backup: backup: a: restic exited 1\n".to_owned()
        )
    );
    assert_eq!(
        root.restic_calls(),
        [
            version(),
            call(&a, &[], backup_args(&root, "paseka")),
            call(&b, &[], backup_args(&root, "paseka")),
        ]
    );
    let lines = stdout(&out);
    let warnings: Vec<&String> = lines.iter().filter(|l| l.starts_with("warning:")).collect();
    assert_eq!(
        warnings,
        ["warning: copy b: a got no new snapshot this run; a direct backup instead"]
    );
    assert!(lines.contains(&format!("backup b: {SUMMARY}")), "{lines:?}");
}

#[test]
fn a_failed_repository_fails_the_run_and_the_next_is_still_backed_up() {
    let root = Root::new();
    let a = existing(&root, "a");
    let b = existing(&root, "b");
    let c = existing(&root, "c");
    configure(
        &root,
        &[
            repository("a", &a, ""),
            repository("b", &b, ""),
            repository("c", &c, ""),
        ]
        .concat(),
    );
    let out = root.run_with(&["backup"], &[("FAKE_RESTIC_FAIL_REPOS", &b)]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (
            Some(1),
            "paseka-backup: backup: b: restic exited 1\n".to_owned()
        )
    );
    assert_eq!(
        root.restic_calls(),
        [
            version(),
            call(&a, &[], backup_args(&root, "paseka")),
            call(&b, &[], backup_args(&root, "paseka")),
            call(&c, &[], backup_args(&root, "paseka")),
        ]
    );
    let lines = stdout(&out);
    assert!(lines.contains(&format!("backup a: {SUMMARY}")));
    assert!(lines.contains(&format!("backup c: {SUMMARY}")));
    assert!(
        lines.last().is_some_and(|l| l.contains(" s, 1 failures, ")),
        "{lines:?}"
    );
}

#[test]
fn sftp_repositories_get_ssh_in_batch_mode_with_their_key_and_a_copy_the_options_of_its_sftp_end() {
    let root = Root::new();
    let near = existing(&root, "a");
    let mirror = existing(&root, "d");
    let keyed = "sftp:backup@backup.example.org:/srv/example/b";
    let alias_url = "sftp:backup.example.org:/srv/example/c";
    let rclone = "rclone:example-remote:example-bucket/e";
    configure(
        &root,
        &[
            repository("a", &near, ""),
            repository("b", keyed, "ssh_key = \"~/keys/b\"\ncopy_from = \"a\""),
            repository("c", alias_url, ""),
            repository("d", &mirror, "copy_from = \"c\""),
            repository("e", rclone, ""),
        ]
        .concat(),
    );
    let out = root.run(&["backup"]);
    assert_eq!(
        (out.status.code(), stderr(&out)),
        (Some(0), String::new()),
        "{:?}",
        stdout(&out)
    );
    let key = s(&root.dirs.home.join("keys/b"));
    let alias = sftp("backup.example.org", None);
    assert_eq!(
        root.restic_calls(),
        [
            version(),
            call(&near, &[], backup_args(&root, "paseka")),
            call(
                keyed,
                &sftp("backup@backup.example.org", Some(&key)),
                copy_args(&root, &near)
            ),
            call(alias_url, &alias, backup_args(&root, "paseka")),
            call(&mirror, &alias, copy_args(&root, alias_url)),
            call(rclone, &[], backup_args(&root, "paseka")),
        ]
    );
}
