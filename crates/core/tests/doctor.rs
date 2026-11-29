//! `paseka-inbox doctor`: the version checks, the units and sockets checks through their public
//! functions, and the binary on a fake `systemctl` with an unusable config.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;

use common::Scratch;
use paseka_contracts::config::Config;
use paseka_core::doctor::{self, Line};

const INBOX: &str = env!("CARGO_BIN_EXE_paseka-inbox");

fn ok(text: &str) -> Line {
    Line {
        ok: true,
        text: text.to_owned(),
    }
}

fn fail(text: &str) -> Line {
    Line {
        ok: false,
        text: text.to_owned(),
    }
}

#[test]
fn a_kernel_older_than_the_minimum_fails_and_the_minimum_passes() {
    assert_eq!(
        doctor::kernel("6.1.0-x\n"),
        fail("FAIL kernel: 6.1.0-x is older than 6.2, boot a kernel 6.2 or later")
    );
    assert_eq!(doctor::kernel("6.2.0\n"), ok("ok kernel: 6.2.0"));
    assert_eq!(
        doctor::kernel("6.10.3-arch1-1"),
        ok("ok kernel: 6.10.3-arch1-1")
    );
}

#[test]
fn an_unparsable_kernel_release_fails() {
    for release in ["", "garbage", "6", "v6.8.0", "6.x"] {
        let line = doctor::kernel(release);
        assert!(!line.ok, "{release:?} passed: {}", line.text);
        assert!(
            line.text.starts_with("FAIL kernel: no version in "),
            "{}",
            line.text
        );
    }
}

#[test]
fn a_systemd_older_than_the_minimum_fails_and_the_minimum_passes() {
    assert_eq!(
        doctor::systemd("252"),
        fail("FAIL systemd: 252 is older than 253, upgrade systemd to 253 or later")
    );
    assert_eq!(
        doctor::systemd("253 (253.5-1)"),
        ok("ok systemd: 253 (253.5-1)")
    );
    assert_eq!(
        doctor::systemd("systemd 255 (255.4-1ubuntu8)\n+PAM +AUDIT -APPARMOR\n"),
        ok("ok systemd: systemd 255 (255.4-1ubuntu8)")
    );
}

#[test]
fn an_unparsable_systemd_version_fails() {
    for version in ["", "systemd", "systemd 25x (25x)", "two hundred"] {
        let line = doctor::systemd(version);
        assert!(!line.ok, "{version:?} passed: {}", line.text);
        assert!(
            line.text.starts_with("FAIL systemd: no version in "),
            "{}",
            line.text
        );
    }
}

#[test]
fn the_units_check_names_each_enabled_unit_that_is_not_active() {
    let listing = "paseka-inbox.service enabled enabled\n\
                   paseka-night.service static -\n\
                   paseka-night.timer enabled enabled\n\
                   paseka-garden.service disabled enabled\n\
                   other.service enabled enabled\n";
    let enabled = doctor::enabled_units(listing);
    assert_eq!(enabled, ["paseka-inbox.service", "paseka-night.timer"]);
    assert_eq!(
        doctor::units(&enabled, "active\nactive\n"),
        ok("ok units: 2 enabled, all active: paseka-inbox.service, paseka-night.timer")
    );
    assert_eq!(
        doctor::units(&enabled, "failed\nactive\n"),
        fail(
            "FAIL units: enabled but not active: paseka-inbox.service (failed), \
             see systemctl --user status UNIT and journalctl --user -u UNIT"
        )
    );
    assert!(!doctor::units(&enabled, "active\n").ok);
    assert_eq!(
        doctor::units(&[], ""),
        ok("ok units: no paseka user unit is enabled")
    );
}

fn config(dir: &Path, text: &str) -> Config {
    let path = dir.join("paseka.toml");
    fs::write(&path, text).expect("config");
    Config::load(&path).expect("valid config")
}

#[test]
fn the_sockets_check_passes_only_when_every_named_path_is_a_socket() {
    let dir = Scratch::new();
    let sock = |name: &str| dir.0.join(name);
    let _held: Vec<UnixListener> = ["c1", "c6", "qb", "mem"]
        .iter()
        .map(|name| UnixListener::bind(sock(name)).expect("bind"))
        .collect();
    let all = config(
        &dir.0,
        &format!(
            "[inbox]\nsocket = \"{}\"\n\n[engine]\nc6_socket = \"{}\"\n\n\
             [qb]\nsocket = \"{}\"\n\n[memory]\nsocket = \"{}\"\n",
            sock("c1").display(),
            sock("c6").display(),
            sock("qb").display(),
            sock("mem").display()
        ),
    );
    assert_eq!(
        doctor::sockets(&all),
        ok("ok sockets: inbox.socket, engine.c6_socket, qb.socket, memory.socket are sockets")
    );

    fs::write(sock("file"), "").expect("file");
    let broken = config(
        &dir.0,
        &format!(
            "[inbox]\nsocket = \"{}\"\n\n[engine]\nc6_socket = \"{}\"\n",
            sock("c1").display(),
            sock("file").display(),
        ),
    );
    let line = doctor::sockets(&broken);
    assert_eq!(
        line,
        fail(&format!(
            "FAIL sockets: engine.c6_socket {} is not a socket; missing qb.socket, \
             start the daemon that binds each or fix the key in {}",
            sock("file").display(),
            dir.0.join("paseka.toml").display()
        ))
    );

    let gone = config(
        &dir.0,
        &format!(
            "[inbox]\nsocket = \"{}\"\n\n[engine]\nc6_socket = \"{}\"\n\n[qb]\nsocket = \"{}\"\n",
            sock("c1").display(),
            sock("c6").display(),
            sock("absent").display()
        ),
    );
    let line = doctor::sockets(&gone);
    assert!(!line.ok);
    assert!(
        line.text.starts_with(&format!(
            "FAIL sockets: qb.socket {}: No such file or directory, ",
            sock("absent").display()
        )),
        "{}",
        line.text
    );
}

#[test]
fn the_binary_prints_every_check_and_exits_1_when_one_cannot_run() {
    let dir = Scratch::new();
    let bin = dir.0.join("bin");
    fs::create_dir(&bin).expect("bin");
    let systemctl = bin.join("systemctl");
    fs::write(
        &systemctl,
        "#!/bin/sh\n\
         case \"$*\" in\n\
         --version) echo 'systemd 255 (255.4-1)'; echo '+PAM' ;;\n\
         '--user list-unit-files --no-legend --no-pager')\n\
           echo 'paseka-inbox.service enabled enabled'; echo 'paseka-tg.service enabled enabled' ;;\n\
         '--user is-active paseka-inbox.service paseka-tg.service')\n\
           echo active; echo failed; exit 3 ;;\n\
         *) echo \"unexpected: $*\" >&2; exit 64 ;;\n\
         esac\n",
    )
    .expect("fake systemctl");
    fs::set_permissions(&systemctl, fs::Permissions::from_mode(0o755)).expect("chmod");
    let missing = dir.0.join("missing.toml");

    let output = Command::new(INBOX)
        .args(["doctor", "--config"])
        .arg(&missing)
        .env("PATH", &bin)
        .output()
        .expect("run doctor");

    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 6, "{stdout}");
    assert!(
        lines[0].starts_with("FAIL kernel: uname -r: uname: No such file or directory, "),
        "{}",
        lines[0]
    );
    assert_eq!(lines[1], "ok systemd: systemd 255 (255.4-1)");
    assert_eq!(
        lines[2],
        "FAIL units: enabled but not active: paseka-tg.service (failed), \
         see systemctl --user status UNIT and journalctl --user -u UNIT"
    );
    let missing = missing.display().to_string();
    for (line, check) in lines[3..5].iter().zip(["sockets", "qb"]) {
        assert!(line.starts_with(&format!("FAIL {check}: ")), "{line}");
        assert!(line.contains(&missing), "{line}");
    }
    assert!(lines[5].starts_with("FAIL bot: "), "{}", lines[5]);
}
