//! An own plugin (ADR-0177 section 12, issue #658): `paseka plugin install` takes a package folder
//! or a tar archive whose program is in the package's `bin/`, records its sha256 and leaves the
//! plugin off; it is listed and turned on, and its program runs from the package, not from the
//! host's directory, also after an upgrade replaced that directory. Installing the same package
//! again changes no file and turns a plugin that is on on again; `paseka plugin remove` removes it with its program. Fictional data only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::packages::settings_in;
use paseka_contracts::generated::c12::Face;
use paseka_core::plugins::install::{self, OWN_DIR};
use paseka_core::plugins::registry::Registry;
use paseka_core::plugins::{Host, Settings};
use serde_json::{Map, json};

const TOML: &str = r#"name = "mine"
version = "0.1.0"
contract = "1.0.0"
class = "product"
default_enabled = false
title_en = "Mine"
summary_en = "A plugin built outside the repository."
program = "paseka-plugin-mine"

[[tool]]
name = "fake_context"
kind = "read"
faces = ["client"]
description_en = "Echoes the request's context."
input = "schema/tools.json#/any"
"#;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = PathBuf::from(format!(
            "/tmp/paseka-plugin-install-{tag}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The package folder `<root>/src/mine`: the manifest, its schema and its program, the tests'
/// scripted plugin copied as `bin/paseka-plugin-mine` (mode 0644, which the install raises).
fn package(root: &Path) -> PathBuf {
    let dir = root.join("src/mine");
    fs::create_dir_all(dir.join("schema")).unwrap();
    fs::create_dir_all(dir.join("bin")).unwrap();
    fs::write(dir.join("plugin.toml"), TOML).unwrap();
    fs::write(
        dir.join("schema/tools.json"),
        r#"{"any": {"type": "object"}}"#,
    )
    .unwrap();
    let program = dir.join("bin/paseka-plugin-mine");
    fs::copy(env!("CARGO_BIN_EXE_paseka-plugin-fake"), &program).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o644)).unwrap();
    dir
}

/// An install of paseka whose binaries are in `<root>/<release>/bin`: the host's own binary and
/// no plugin program.
fn settings(root: &Path, release: &str) -> Settings {
    let bin = root.join(release).join("bin");
    fs::create_dir_all(&bin).unwrap();
    let launcher = bin.join("paseka-plugins");
    fs::copy(env!("CARGO_BIN_EXE_paseka-plugins"), &launcher).unwrap();
    Settings {
        socket: root.join("run/plugins.sock"),
        launcher,
        bin_dir: bin,
        ..settings_in(root)
    }
}

/// The `paseka.toml` of `settings` in `root`, whose state directory is made.
fn write_config(root: &Path, settings: &Settings) -> PathBuf {
    fs::create_dir_all(&settings.state).unwrap();
    let config = root.join("paseka.toml");
    fs::write(
        &config,
        format!(
            "[plugins]\ndir = \"{}\"\nstate = \"{}\"\nsocket = \"{}\"\nenv_file = \"{}\"\n",
            settings.dir.display(),
            settings.state.display(),
            settings.socket.display(),
            settings.env_file.display(),
        ),
    )
    .unwrap();
    config
}

/// `paseka-plugins` of `settings` run with `args` and `config`.
fn cli(settings: &Settings, config: &Path, args: &[&str]) -> Output {
    Command::new(&settings.launcher)
        .args(args)
        .arg("--config")
        .arg(config)
        .env_remove("PASEKA_CONFIG")
        .output()
        .unwrap()
}

fn context(host: &Host) -> serde_json::Value {
    host.call("mine", "fake_context", Map::new(), Face::Client, "en")
        .unwrap()
}

#[test]
fn a_folder_installs_off_runs_from_the_package_and_survives_an_upgrade() {
    let scratch = Scratch::new("folder");
    let root = &scratch.0;
    let source = package(root);
    let before = settings(root, "release-1");
    assert!(!before.bin_dir.join("paseka-plugin-mine").exists());

    let installed = install::install(&before, &source).unwrap();
    assert!(installed.changed && !installed.replaced);
    let dir = before.dir.join("mine");
    assert_eq!(installed.package.dir, dir);
    let program = dir.join("bin/paseka-plugin-mine");
    assert_eq!(
        fs::metadata(&program).unwrap().permissions().mode() & 0o777,
        0o755
    );
    assert_eq!(
        fs::metadata(dir.join("plugin.toml"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o644
    );
    assert_eq!(
        install::recorded(&before, "mine").unwrap().as_deref(),
        Some(installed.sha256.as_str())
    );
    let lines = install::rights_lines(&installed.package.manifest);
    assert!(lines.contains(&"network: none".to_owned()), "{lines:?}");
    assert!(lines.contains(&"hive series: no".to_owned()), "{lines:?}");

    let host = Host::open(before.clone()).unwrap();
    let entry = host
        .entries("en")
        .into_iter()
        .find(|e| e.name == "mine")
        .unwrap();
    assert!(!entry.enabled && entry.refused.is_none(), "{entry:?}");
    host.enable("mine", "en").unwrap();
    assert_eq!(context(&host)["face"], json!("client"));
    drop(host);

    // The upgrade: a new release's directory, the old one gone.
    fs::remove_dir_all(root.join("release-1")).unwrap();
    let after = settings(root, "release-2");
    let host = Host::open(after.clone()).unwrap();
    assert!(host.enabled("mine"));
    assert_eq!(context(&host)["face"], json!("client"));
    drop(host);

    // The same package again changes nothing.
    let again = install::install(&after, &source).unwrap();
    assert!(!again.changed);
    assert_eq!(again.sha256, installed.sha256);
}

/// Issue 1235, ADR-0177 section 3.
#[test]
fn an_install_says_which_secret_the_stash_lacks_and_how_to_get_it() {
    let scratch = Scratch::new("secrets");
    let root = &scratch.0;
    let settings = settings(root, "one");
    let source = package(root);
    let toml = format!(
        "{TOML}\n[rights]\nsecrets = [\"MINE_KEY\", \"MINE_OTHER\"]\n\n[connector]\n\
         secrets = [\"MINE_KEY\", \"MINE_OTHER\"]\nhosts = [\"api.example.test:443\"]\n\
         guide_en = [\"Open the key page.\", \"Copy the key.\"]\n\
         guide_links = [\"https://example.test/keys\", \"\"]\n"
    );
    fs::write(source.join("plugin.toml"), toml).unwrap();
    let config = write_config(root, &settings);
    let stash = root.join("stash");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}\n[stash]\ndir = \"{}\"\n", stash.display()),
    )
    .unwrap();
    let secret = paseka_stash::Secret {
        name: "MINE_KEY".to_owned(),
        comment: String::new(),
        value: "synthetic".to_owned(),
    };
    paseka_stash::Store::new(&stash).put(&secret, 1).unwrap();

    let out = cli(&settings, &config, &["install", source.to_str().unwrap()]);
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(
        said.contains(
            "\nthe stash has no MINE_OTHER: send /secret MINE_OTHER\n  \
             1. Open the key page. https://example.test/keys\n  2. Copy the key.\n"
        ),
        "{said}"
    );
    assert!(!said.contains("/secret MINE_KEY"), "{said}");
    assert!(!said.contains("synthetic"), "{said}");
}

#[test]
fn an_archive_installs_a_release_name_is_refused_and_remove_takes_it_away() {
    let scratch = Scratch::new("archive");
    let root = &scratch.0;
    let source = package(root);
    let archive = root.join("mine-0.1.0.tar.gz");
    let made = Command::new("tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(root.join("src"))
        .arg("mine")
        .status()
        .unwrap();
    assert!(made.success());
    let settings = settings(root, "release");
    let config = write_config(root, &settings);
    let cli = |args: &[&str]| cli(&settings, &config, args);
    let text = |out: &Output| String::from_utf8_lossy(&out.stdout).into_owned();
    let archive_arg = archive.to_str().unwrap();

    let out = cli(&["install", archive_arg]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let shown = text(&out);
    assert!(shown.starts_with("installed mine 0.1.0 sha256 "), "{shown}");
    assert!(shown.contains("\n  network: none\n"), "{shown}");
    assert!(shown.contains("paseka plugin enable mine"), "{shown}");
    let sha = install::recorded(&settings, "mine").unwrap().unwrap();
    // The archive and the folder give the same package.
    assert_eq!(
        install::install(&settings, &source).unwrap().sha256,
        sha,
        "the folder's package differs from the archive's"
    );

    let out = cli(&["install", archive_arg]);
    assert!(out.status.success());
    assert!(text(&out).starts_with(&format!("unchanged mine 0.1.0 sha256 {sha} ")));

    let out = cli(&["list"]);
    assert!(text(&out).contains("mine 0.1.0 off Mine"), "{}", text(&out));
    let out = cli(&["enable", "mine"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = cli(&["remove", "mine", "--yes"]);
    assert!(!out.status.success(), "an enabled plugin was removed");
    cli(&["disable", "mine"]);

    let out = cli(&["remove", "mine"]);
    assert!(out.status.success());
    assert!(text(&out).contains("nothing removed"));
    assert!(settings.dir.join("mine/bin/paseka-plugin-mine").is_file());
    let out = cli(&["remove", "mine", "--yes"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text(&out).starts_with("removed mine 0.1.0"),
        "{}",
        text(&out)
    );
    assert!(!settings.dir.join("mine").exists());
    assert!(!settings.state.join(OWN_DIR).join("mine").exists());

    // A package paseka put in place is not an own plugin: neither replaced nor removed.
    let release = settings.dir.join("mine");
    fs::create_dir_all(&release).unwrap();
    fs::copy(source.join("plugin.toml"), release.join("plugin.toml")).unwrap();
    let out = cli(&["install", archive_arg]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not an own plugin"));
    let out = cli(&["remove", "mine", "--yes"]);
    assert!(!out.status.success());
    assert!(release.join("plugin.toml").is_file());
}

/// The package is in place, but the plugin does not run it: the reason on stderr and exit 1.
#[test]
fn an_install_that_cannot_ask_the_host_or_turn_the_plugin_on_again_fails() {
    let scratch = Scratch::new("unasked");
    let root = &scratch.0;
    let source = package(root);
    let settings = settings(root, "release");
    let config = write_config(root, &settings);
    let source_arg = source.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = cli(&settings, &config, args);
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    assert_eq!(run(&["install", source_arg]).0, Some(0));
    let (code, _, err) = run(&["enable", "mine"]);
    assert_eq!(code, Some(0), "{err}");

    // A host that is starting: it holds the registry and does not answer yet.
    let version = |n: &str| {
        let toml = TOML.replace("version = \"0.1.0\"", &format!("version = \"{n}\""));
        fs::write(source.join("plugin.toml"), toml).unwrap();
    };
    version("0.1.1");
    let lock = fs::File::create(settings.state.join("host.lock")).unwrap();
    lock.lock().unwrap();
    let (code, shown, err) = run(&["install", source_arg]);
    drop(lock);
    assert_eq!(code, Some(1), "{shown}{err}");
    assert!(shown.starts_with("updated mine 0.1.1 sha256 "), "{shown}");
    assert!(!shown.contains("it is o"), "{shown}");
    assert!(err.contains("the host holds the registry"), "{err}");

    // The new package's migration fails.
    version("0.1.2");
    fs::write(source.join("bin/paseka-plugin-mine"), "#!/bin/sh\nexit 1\n").unwrap();
    let (code, shown, err) = run(&["install", source_arg]);
    assert_eq!(code, Some(1), "{shown}{err}");
    assert!(shown.starts_with("updated mine 0.1.2 sha256 "), "{shown}");
    assert!(!shown.contains("it is o"), "{shown}");
    assert!(err.contains("turning it on again failed"), "{err}");
}

/// A migration that failed for a passing reason runs when the same install is repeated.
#[test]
fn the_same_install_again_runs_the_migration_that_failed() {
    let scratch = Scratch::new("migrate-again");
    let root = &scratch.0;
    let source = package(root);
    let settings = settings(root, "release");
    let config = write_config(root, &settings);
    let source_arg = source.to_str().unwrap();
    let run = |args: &[&str]| {
        let out = cli(&settings, &config, args);
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    let registered = || {
        let registry = Registry::open(&settings.state.join("host.sqlite")).unwrap();
        let row = registry.plugin("mine").unwrap().unwrap();
        (row.version, row.enabled)
    };
    assert_eq!(run(&["install", source_arg]).0, Some(0));
    assert_eq!(run(&["enable", "mine"]).0, Some(0));

    let toml = TOML.replace("version = \"0.1.0\"", "version = \"0.1.1\"");
    fs::write(source.join("plugin.toml"), toml).unwrap();
    let busy = root.join("busy");
    // Its migration fails while `busy` is there.
    let program = format!(
        "#!/bin/sh\nread -r _\n[ -e '{}' ] && exit 1\n\
         echo '{{\"type\":\"response\",\"ok\":true,\"result\":{{}}}}'\n",
        busy.display()
    );
    fs::write(source.join("bin/paseka-plugin-mine"), program).unwrap();
    fs::write(&busy, "").unwrap();
    for word in ["updated", "unchanged"] {
        let (code, shown, err) = run(&["install", source_arg]);
        assert_eq!(code, Some(1), "{shown}{err}");
        assert!(shown.starts_with(&format!("{word} mine 0.1.1 ")), "{shown}");
        assert!(!shown.contains("it is on"), "{shown}");
        assert!(err.contains("run the same install again"), "{err}");
        assert_eq!(registered(), ("0.1.0".to_owned(), true));
    }

    fs::remove_file(&busy).unwrap();
    let (code, shown, err) = run(&["install", source_arg]);
    assert_eq!(code, Some(0), "{shown}{err}");
    assert!(shown.starts_with("unchanged mine 0.1.1 "), "{shown}");
    assert!(
        shown.contains("it is on and runs this package now"),
        "{shown}"
    );
    assert_eq!(registered(), ("0.1.1".to_owned(), true));
}

#[test]
fn an_archive_or_a_folder_with_a_link_is_refused() {
    let scratch = Scratch::new("unsafe");
    let root = &scratch.0;
    let source = package(root);
    std::os::unix::fs::symlink("/etc/passwd", source.join("schema/link.json")).unwrap();
    let archive = root.join("linked.tar");
    let made = Command::new("tar")
        .arg("-cf")
        .arg(&archive)
        .arg("-C")
        .arg(root.join("src"))
        .arg("mine")
        .status()
        .unwrap();
    assert!(made.success());
    let settings = settings(root, "release");
    let refused = install::install(&settings, &archive).unwrap_err();
    assert!(
        refused.contains("neither a file nor a directory"),
        "{refused}"
    );
    // The folder itself is refused the same way.
    let refused = install::install(&settings, &source).unwrap_err();
    assert!(
        refused.contains("neither a file nor a directory"),
        "{refused}"
    );
    assert!(!settings.dir.join("mine").exists());
}
