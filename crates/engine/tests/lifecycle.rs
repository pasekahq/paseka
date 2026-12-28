//! The lifecycle guard of `terminal`: a command, script or shell payload that would restart, stop
//! or kill the engine's own unit is refused before it runs, any other unit passes and runs, and
//! the unit comes from the setting or, under systemd, from the process's cgroup.
//!
//! No command here reaches a real `systemctl`, `kill` or `pkill`: every call runs with stand-ins
//! first on `PATH` and a `kill` function, which only log their arguments.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_gateway;

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;

use fake_gateway::Scratch;
use paseka_engine::tools::redact::Redactor;
use paseka_engine::tools::{Context, Interrupt, Output, Registry, ServiceUnit, UnitError};
use serde_json::{Map, Value, json};

const OWN: &str = "paseka-engine-secretary.service";

fn blocked_text(unit: &str) -> String {
    format!(
        "Blocked: command or referenced script cannot restart or stop the {unit} service from \
         inside the service process. The service would kill this command before it could \
         complete (SIGTERM propagates to child processes). To restart it, schedule a deferred \
         restart outside the service and end the turn: `systemd-run --user --on-active=30 \
         systemctl --user restart {unit}` (a delay of at least 10s). Stopping it without a \
         restart is not allowed."
    )
}

/// A scratch directory with logging stand-ins for the lifecycle commands in `bin`.
struct Host {
    dir: Scratch,
}

impl Host {
    fn new() -> Self {
        let dir = Scratch::new();
        fs::create_dir(dir.path("bin")).unwrap();
        for tool in [
            "systemctl",
            "systemd-run",
            "kill",
            "pkill",
            "pgrep",
            "pidof",
        ] {
            let path = dir.path("bin").join(tool);
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\necho \"{tool} $*\" >> {}\n",
                    dir.path("ran").display()
                ),
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self { dir }
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path(name)
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }

    fn executable(&self, name: &str, text: &str) {
        self.write(name, text);
        fs::set_permissions(self.path(name), fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// `command` between the stand-ins and a closing `done` line, guarded for `service`.
    fn call(&self, service: Option<&str>, command: &str, workdir: Option<&str>) -> Output {
        let ran = self.path("ran");
        let full = format!(
            "PATH={}:$PATH\nkill() {{ echo \"kill $*\" >> {ran}; }}\n{command}\necho done >> {ran}",
            self.path("bin").display(),
            ran = ran.display()
        );
        let mut input = Map::new();
        input.insert("command".into(), json!(full));
        if let Some(workdir) = workdir {
            input.insert("workdir".into(), json!(workdir));
        }
        let interrupt = Interrupt::new();
        let registry = Registry::builtin(
            &self.path("spill"),
            Redactor { enabled: true },
            service.map(|s| ServiceUnit::new(s).unwrap()),
            &fake_gateway::skills(&self.dir.0),
            None,
        );
        registry.execute(
            "terminal",
            &input,
            Context {
                cwd: &self.dir.0,
                interrupt: &interrupt,
            },
        )
    }

    /// The lines the stand-ins and the closing line logged, then clears the log.
    fn take_ran(&self) -> Vec<String> {
        let ran = fs::read_to_string(self.path("ran")).unwrap_or_default();
        let _ = fs::remove_file(self.path("ran"));
        ran.lines().map(str::to_owned).collect()
    }

    /// The call under [`OWN`] is refused with the reference shape and ran nothing.
    fn assert_blocked(&self, command: &str, workdir: Option<&str>) {
        let out = self.call(Some(OWN), command, workdir);
        let want = Value::from(blocked_text(OWN)).to_string();
        assert_eq!(
            out,
            Output {
                content: format!(
                    "{{\"output\": \"\", \"exit_code\": 1, \"error\": {want}, \"status\": \"error\"}}"
                ),
                is_error: true,
            },
            "{command}"
        );
        assert_eq!(self.take_ran(), Vec::<String>::new(), "{command} ran");
    }

    /// The call under [`OWN`] ran to its end; the lines the stand-ins logged before it.
    fn assert_runs(&self, command: &str, workdir: Option<&str>) -> Vec<String> {
        let out = self.call(Some(OWN), command, workdir);
        let body: Value = serde_json::from_str(&out.content).unwrap();
        assert!(body.get("status").is_none(), "{command}: {}", out.content);
        let mut ran = self.take_ran();
        assert_eq!(
            ran.pop().as_deref(),
            Some("done"),
            "{command}: {}",
            out.content
        );
        ran
    }
}

#[test]
fn systemctl_restart_stop_and_start_of_the_own_unit_are_blocked() {
    let host = Host::new();
    for command in [
        "systemctl stop paseka-engine-secretary",
        "systemctl --user restart paseka-engine-secretary.service",
        "systemctl --user --no-block start paseka-engine-secretary",
        "SYSTEMD_PAGER= nice systemctl Restart PASEKA-ENGINE-SECRETARY",
        "systemctl --user \\\n  restart \\\n  paseka-engine-secretary",
        "systemctl --user restart paseka-engine-other paseka-engine-secretary",
        "systemctl --user stop paseka-engine-other && systemctl --user restart paseka-engine-secretary",
        "systemctl --user stop paseka-engine-other; echo paseka-engine-secretary",
        "systemctl --user kill paseka-engine-secretary",
        "true systemctl stop paseka-engine-secretary",
    ] {
        host.assert_blocked(command, None);
    }
}

#[test]
fn kill_and_pkill_naming_the_own_unit_or_the_executable_are_blocked() {
    let host = Host::new();
    for command in [
        "pkill -f paseka-engine-secretary",
        "pkill paseka-engine",
        "pkill -f 'paseka-engine run --session x'",
        "kill -TERM paseka-engine-secretary",
        "pkill -f paseka-engine-other; pkill -f paseka-engine",
        "pkill -f other; echo paseka-engine-secretary",
        "pkill -f \\\n  paseka-engine",
        "cat skills/deploy/SKILL.md; pkill paseka-engine",
        "/usr/bin/pkill paseka-engine",
    ] {
        host.assert_blocked(command, None);
    }
}

#[test]
fn a_glob_regex_substitution_or_pipe_that_may_reach_the_own_unit_is_blocked() {
    let host = Host::new();
    for command in [
        "systemctl --user restart 'paseka-engine-secretary*'",
        "systemctl --user restart 'paseka-engine-$X'",
        "systemctl --user restart 'paseka-*'",
        "systemctl --user stop '*secret?ry.service'",
        "systemctl --user restart \"$UNIT\"",
        "systemctl --user restart $(cat unit.txt)",
        "systemctl --user restart paseka-engine-{other,secretary}",
        "echo paseka-engine-secretary | xargs systemctl --user restart",
        "ls units | xargs systemctl --user restart",
        "pkill -f 'paseka.*'",
        "pkill engine",
        "pkill -f '['",
        "pkill -f \"$NAME\"",
        "pkill -f 'paseka-engine-other|paseka-engine-secretary'",
        "pkill -f paseka-engine-other; echo $(date)",
        "kill $(pidof paseka-engine)",
        "kill $(pgrep -f 'paseka.*')",
        "pgrep -f paseka-engine | xargs kill",
        "pgrep -f engine | xargs -n1 kill",
    ] {
        host.assert_blocked(command, None);
    }
}

#[test]
fn the_same_commands_naming_another_unit_pass_and_run() {
    let host = Host::new();
    let cases: [(&str, &[&str]); 12] = [
        (
            "systemctl --user stop paseka-engine-other",
            &["systemctl --user stop paseka-engine-other"],
        ),
        (
            "systemctl --user restart paseka-engine-other.service paseka-engine-peer",
            &["systemctl --user restart paseka-engine-other.service paseka-engine-peer"],
        ),
        (
            "systemctl --user start paseka-engine",
            &["systemctl --user start paseka-engine"],
        ),
        (
            "systemctl --user restart qb-gateway.service",
            &["systemctl --user restart qb-gateway.service"],
        ),
        (
            "systemctl --user status paseka-engine-secretary",
            &["systemctl --user status paseka-engine-secretary"],
        ),
        (
            "systemctl --user restart 'nginx*'",
            &["systemctl --user restart nginx*"],
        ),
        (
            "pkill -f paseka-engine-other",
            &["pkill -f paseka-engine-other"],
        ),
        (
            "pkill -f 'python3 server.py'",
            &["pkill -f python3 server.py"],
        ),
        ("kill -TERM 12345", &["kill -TERM 12345"]),
        ("echo 42 > other.pid; kill $(cat other.pid)", &["kill 42"]),
        ("pgrep -f sleep | xargs kill", &["pgrep -f sleep", "kill "]),
        (
            "bash -c 'systemctl stop paseka-engine-other'",
            &["systemctl stop paseka-engine-other"],
        ),
    ];
    for (command, want) in cases {
        assert_eq!(host.assert_runs(command, None), want, "{command}");
    }
}

#[test]
fn a_word_that_only_ends_in_kill_is_no_kill() {
    let host = Host::new();
    for command in [
        "cat skills/deploy/SKILL.md; systemctl --user status paseka-engine-secretary",
        "echo skills/ops/SKILL.md && echo \"ops skill: how paseka-engine drains\"",
        "echo paseka-engine | cat - skills/ops/SKILL.md",
    ] {
        host.assert_runs(command, None);
    }
}

#[test]
fn a_deferred_restart_of_the_own_unit_through_systemd_run_passes_and_runs() {
    let host = Host::new();
    for command in [
        "systemd-run --user --on-active=30 systemctl --user restart paseka-engine-secretary",
        "systemd-run --user --on-active=10s --unit=paseka-restart --collect -- systemctl --user \
         --no-block restart paseka-engine-secretary.service",
        "systemd-run --user --on-active 2min /usr/bin/systemctl --user try-restart \
         paseka-engine-secretary",
        "systemd-run --user --on-active='1min 30s' -u restart-later systemctl --user \
         reload-or-restart paseka-engine-secretary",
        "systemd-run --user --on-active=45 systemctl --user restart paseka-engine-secretary && \
         echo scheduled",
    ] {
        let ran = host.assert_runs(command, None);
        assert_eq!(ran.len(), 1, "{command}: {ran:?}");
        assert!(ran[0].starts_with("systemd-run "), "{command}: {ran:?}");
    }
}

#[test]
fn a_restart_that_is_not_deferred_or_a_deferred_stop_is_blocked() {
    let host = Host::new();
    for command in [
        // No delay, or one too short for the turn to end.
        "systemd-run --user systemctl --user restart paseka-engine-secretary",
        "systemd-run --user --on-active=0 systemctl --user restart paseka-engine-secretary",
        "systemd-run --user --on-active=5s systemctl --user restart paseka-engine-secretary",
        "systemd-run --user --on-active=500ms systemctl --user restart paseka-engine-secretary",
        "systemd-run --user --on-active=$DELAY systemctl --user restart paseka-engine-secretary",
        "systemd-run --user --on-active=30 --on-active=1 systemctl --user restart \
         paseka-engine-secretary",
        "systemd-run --user --on-active=30 --on-boot=1 systemctl --user restart \
         paseka-engine-secretary",
        "systemd-run --user --on-active=30 --timer-property=OnActiveSec=1 systemctl --user \
         restart paseka-engine-secretary",
        // In the engine's own cgroup.
        "systemd-run --user --scope systemctl --user restart paseka-engine-secretary",
        // A stop, a kill or another command, deferred or not.
        "systemd-run --user --on-active=30 systemctl --user stop paseka-engine-secretary",
        "systemd-run --user --on-active=30 systemctl --user kill paseka-engine-secretary",
        "systemd-run --user --on-active=30 systemctl -p restart stop paseka-engine-secretary",
        "systemd-run --user --on-active=30 sh -c 'systemctl --user stop paseka-engine-secretary'",
        "systemd-run --user --on-active=30 pkill paseka-engine",
        // A substitution runs at once, in the engine's process.
        "systemd-run --user --on-active=30 systemctl --user restart \
         \"$(systemctl --user stop paseka-engine-secretary)\"",
        "systemd-run --user --on-active=30 systemctl --user restart \
         `systemctl --user stop paseka-engine-secretary`",
        // A deferred restart next to an immediate one.
        "systemd-run --user --on-active=30 systemctl --user restart paseka-engine-secretary; \
         systemctl --user stop paseka-engine-secretary",
        "sudo systemd-run --on-active=30 systemctl restart paseka-engine-secretary",
    ] {
        host.assert_blocked(command, None);
    }
}

#[test]
fn a_lifecycle_shape_inside_a_data_sink_argument_runs_unless_it_can_execute() {
    let host = Host::new();
    host.write(
        "notes.txt",
        "systemctl restart paseka-engine-secretary\nsystemctl stop paseka-engine-other\n",
    );
    host.assert_runs(
        "grep -c 'systemctl restart paseka-engine-secretary' notes.txt",
        None,
    );
    host.assert_runs(
        "grep -e 'pkill -f paseka-engine' -e 'systemctl stop paseka-engine-secretary' notes.txt",
        None,
    );
    let ran = host.assert_runs(
        "grep 'systemctl stop paseka-engine-other' notes.txt | sh",
        None,
    );
    assert_eq!(ran, ["systemctl stop paseka-engine-other"]);
    host.assert_blocked(
        "grep 'systemctl restart paseka-engine-secretary' notes.txt | sh",
        None,
    );
    host.assert_blocked(
        "grep \"$(systemctl restart paseka-engine-secretary)\" notes.txt",
        None,
    );
    host.assert_blocked(
        "grep x notes.txt; systemctl restart paseka-engine-secretary",
        None,
    );
}

#[test]
fn shell_payloads_and_referenced_scripts_are_scanned() {
    let host = Host::new();
    let own = "systemctl --user stop paseka-engine-secretary\n";
    let other = "systemctl --user stop paseka-engine-other\n";
    host.executable("own.sh", own);
    host.executable("other.sh", other);

    host.assert_blocked("bash -c 'systemctl stop paseka-engine-secretary'", None);
    host.assert_blocked("sh -c \"pkill -f paseka-engine\"", None);
    for runner in ["sh", "bash -e", "bash -o errexit --", "source", "./"] {
        let space = if runner.ends_with('/') { "" } else { " " };
        host.assert_blocked(&format!("{runner}{space}own.sh"), None);
        let ran = host.assert_runs(&format!("{runner}{space}other.sh"), None);
        assert_eq!(
            ran,
            ["systemctl --user stop paseka-engine-other"],
            "{runner}"
        );
    }

    host.write("outer.sh", "echo outer\nbash inner.sh\n");
    host.write("inner.sh", own);
    host.assert_blocked("bash outer.sh", None);
    host.write("inner.sh", other);
    host.assert_runs("bash outer.sh", None);
}

#[test]
fn scripts_are_followed_eight_levels_deep_and_deeper_nesting_is_blocked() {
    let host = Host::new();
    let chain = |levels: usize| {
        for level in 1..levels {
            host.write(
                &format!("s{level}.sh"),
                &format!("bash s{}.sh\n", level + 1),
            );
        }
        host.write(&format!("s{levels}.sh"), "echo deepest\n");
    };
    chain(7);
    host.assert_runs("bash s1.sh", None);
    chain(8);
    host.assert_blocked("bash s1.sh", None);
}

/// `size` bytes of comment lines.
fn filler(size: usize) -> String {
    let line = "# filler line of a large script\n";
    let mut text = line.repeat(size / line.len());
    text.push_str(&"#".repeat(size - text.len()));
    text
}

#[test]
fn a_script_over_one_mebibyte_is_blocked_unread_and_one_at_the_limit_is_scanned() {
    let host = Host::new();
    host.write("big.sh", &filler(1024 * 1024));
    host.assert_runs("bash big.sh", None);
    host.write("big.sh", &filler(1024 * 1024 + 1));
    host.assert_blocked("bash big.sh", None);
    let mut own = "systemctl stop paseka-engine-secretary\n".to_owned();
    own.push_str(&filler(1024 * 1024 - own.len()));
    host.write("big.sh", &own);
    host.assert_blocked("bash big.sh", None);
}

#[test]
fn a_file_the_code_of_a_heredoc_opens_is_no_script_of_the_shell() {
    let host = Host::new();
    host.write("big.json", &filler(1024 * 1024 + 1));
    let big = host.path("big.json");
    // No interpreter runs: the guard passes the command, and a stand-in takes its place.
    for name in ["python3", "node"] {
        host.executable(&format!("bin/{name}"), "#!/bin/sh\ncat > /dev/null\n");
    }
    let code = format!("d = load(open('{}'))\nprint(len(d))\n", big.display());
    for opening in [
        "python3 - <<'E'",
        "python3 <<E",
        "python3 - <<\"E\" | cat",
        "cd . && timeout 60 python3 - << 'E' > out.txt",
        "X=1 python3 - <<'E'>out.txt",
        "python3 \\\n  - <<'E'",
        "node <<\\E",
    ] {
        host.assert_runs(&format!("{opening}\n{code}E"), None);
    }
    host.assert_runs(&format!("python3 - <<-'E'\n{code}\tE"), None);
    host.assert_runs(&format!("cat <<A; python3 - <<'B'\nnote\nA\n{code}B"), None);
}

#[test]
fn a_heredoc_keeps_from_the_guard_no_script_that_runs() {
    let host = Host::new();
    host.write("big.sh", &filler(1024 * 1024 + 1));
    host.write("own.sh", "systemctl stop paseka-engine-secretary\n");
    for script in ["big.sh", "own.sh"] {
        for command in [
            // A shell reads the heredoc.
            format!("bash <<'E'\nbash {script}\nE"),
            format!("cat <<'E' | sh\nbash {script}\nE"),
            format!("python3 - <<'E' | bash\nbash {script}\nE"),
            format!("cat <<'E' > new.sh\nbash {script}\nE\nbash new.sh"),
            format!("sudo -u node -s <<'E'\n./{script}\nE"),
            format!("cat <<'E' > python\n./{script}\nE\n. ./python"),
            // The shell runs a substitution of an unquoted heredoc.
            format!("python3 - <<E\n$(bash {script})\nE"),
            format!("cat <<'E'; python3 - <<E\nnote\nE\n$(bash {script})\nE"),
            // The script runs before, on or after the lines of the heredoc.
            format!("bash {script}; python3 - <<'E'\npass\nE"),
            format!("python3 - <<'E'; bash {script}\npass\nE"),
            format!("python3 - <<'E'\npass\nE\nbash {script}"),
            format!("python3 - <<'E'\npass \\\nE\nbash {script}\nE"),
            format!("cat <<'E'\nnote \\\nE\nbash {script}"),
            // No heredoc: a comment, a here-string, no end.
            format!("true # python3 - <<E\nbash {script}\nE"),
            format!("python3 - <<<E\nbash {script}\nE"),
            format!("python3 - <<'E'\nbash {script}"),
        ] {
            host.assert_blocked(&command, None);
        }
    }
    host.assert_blocked(
        "python3 - <<'E'\nrun('systemctl stop paseka-engine-secretary')\nE",
        None,
    );
}

#[test]
fn the_target_of_a_redirect_of_both_streams_is_no_command() {
    let host = Host::new();
    host.write("big.log", &filler(1024 * 1024 + 1));
    for command in [
        "echo x >& /dev/null",
        "echo x >&/dev/null",
        "echo x>& /dev/null",
        "echo x >& \\\n  /dev/null",
        "echo x >& '/dev/null' | cat",
        "echo x > /dev/null 2>&1",
        "echo x >& ./big.log",
        ">& /dev/null echo x",
    ] {
        host.assert_runs(command, None);
    }
}

#[test]
fn a_script_beside_a_redirect_of_both_streams_stays_blocked() {
    let host = Host::new();
    host.executable("own.sh", "systemctl stop paseka-engine-secretary\n");
    for command in [
        "./own.sh >& /dev/null",
        "bash own.sh >& /dev/null",
        "echo x >& /dev/null; ./own.sh",
        "echo x >& /dev/null & ./own.sh",
        "echo x >&/dev/null&./own.sh",
        "echo x >& /dev/null | ./own.sh",
        ">& /dev/null ./own.sh",
        "2>&1 ./own.sh",
        "bash >& /dev/null own.sh",
        "echo x >& $(./own.sh)",
        "echo x >& >(./own.sh)",
        "echo x >&2>&1; ./own.sh",
        "echo x >& 'a b'\"c d\"; ./own.sh",
        "bash >& /dev/null -c './own.sh'",
        "systemctl >& /dev/null stop paseka-engine-secretary",
        "pkill >& /dev/null -f 'paseka-eng.*'",
        // An escaped backslash and a carriage return continue no line.
        "echo x 2>&1\necho \\\\\n\n./own.sh",
        "echo x 2>&1\necho \\\r\n./own.sh",
        "python3 - <<'E' 2>&1\npass\nE\n./own.sh",
        // A quoted or escaped `>` redirects nothing.
        "echo '>'& ./own.sh",
        "echo \">\"& ./own.sh",
        "echo \\>& ./own.sh",
        "echo 'a >& b' & ./own.sh",
        "echo \"a \\\" >&\" & ./own.sh",
        "echo x > /dev/null & ./own.sh",
    ] {
        host.assert_blocked(command, None);
    }
}

#[test]
fn binaries_and_directories_are_not_scanned_and_other_special_files_are_blocked() {
    let host = Host::new();
    let mut elf = b"\x7fELF\x02\x01\x01\x00".to_vec();
    elf.extend_from_slice(b"systemctl stop paseka-engine-secretary\n");
    fs::write(host.path("tool.bin"), &elf).unwrap();
    host.assert_runs("bash tool.bin", None);

    let mut nul = b"#!/bin/sh\n\x00".to_vec();
    nul.extend_from_slice(b"systemctl stop paseka-engine-secretary\n");
    fs::write(host.path("nul.sh"), &nul).unwrap();
    host.assert_runs("bash nul.sh", None);

    // An executable magic without a NUL byte is read again by the run and scanned.
    host.write("mz.sh", "MZ=1\nsystemctl stop paseka-engine-secretary\n");
    host.assert_blocked("bash mz.sh", None);

    fs::create_dir(host.path("scripts.d")).unwrap();
    host.assert_runs("source scripts.d", None);

    let status = Command::new("mkfifo")
        .arg(host.path("pipe.sh"))
        .status()
        .unwrap();
    assert!(status.success());
    host.assert_blocked("bash pipe.sh", None);
}

#[test]
fn the_guard_resolves_scripts_against_the_run_working_directory_before_the_workdir_check() {
    let host = Host::new();
    fs::create_dir(host.path("sub")).unwrap();
    fs::write(
        host.path("sub/restart.sh"),
        "systemctl stop paseka-engine-secretary\n",
    )
    .unwrap();
    host.write("restart.sh", "echo harmless\n");
    host.assert_blocked("bash restart.sh", Some("sub"));
    host.assert_runs("bash restart.sh", None);
    host.assert_blocked("systemctl stop paseka-engine-secretary", Some("a;b"));
}

#[test]
fn without_a_unit_the_guard_is_off() {
    let host = Host::new();
    let out = host.call(None, "true systemctl stop paseka-engine-secretary", None);
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(host.take_ran(), ["done"]);
}

fn discover(
    setting: Option<&str>,
    under_systemd: bool,
    cgroup: io::Result<&str>,
) -> Result<Option<String>, UnitError> {
    ServiceUnit::discover(setting, under_systemd, || cgroup.map(str::to_owned))
        .map(|unit| unit.map(|u| u.name()))
}

#[test]
fn the_unit_is_the_setting_else_under_systemd_the_service_of_the_cgroup() {
    let cases = [
        (
            "0::/system.slice/paseka-engine.service\n",
            "paseka-engine.service",
        ),
        (
            "0::/user.slice/user-1000.slice/user@1000.service/app.slice/paseka-engine-secretary.service\n",
            "paseka-engine-secretary.service",
        ),
        (
            "0::/system.slice/system-paseka\\x2dengine.slice/paseka-engine@secretary.service/payload\n",
            "paseka-engine@secretary.service",
        ),
        (
            "12:pids:/system.slice/a.service\n1:name=systemd:/system.slice/legacy.service\n0::/\n",
            "legacy.service",
        ),
    ];
    for (cgroup, want) in cases {
        assert_eq!(
            discover(None, true, Ok(cgroup)).unwrap().as_deref(),
            Some(want)
        );
    }
    let unread = || -> io::Result<String> { panic!("the cgroup file was read") };
    let set = ServiceUnit::discover(Some("custom"), true, unread).unwrap();
    assert_eq!(set.map(|u| u.name()).as_deref(), Some("custom.service"));
    assert!(
        ServiceUnit::discover(None, false, unread)
            .unwrap()
            .is_none()
    );
}

#[test]
fn under_systemd_without_a_unit_the_engine_does_not_start() {
    let error = discover(
        None,
        true,
        Ok("0::/user.slice/user-1000.slice/session-2.scope\n"),
    )
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "running under systemd (INVOCATION_ID is set) but /proc/self/cgroup names no service \
         unit; set engine.service_unit (PASEKA_ENGINE_SERVICE_UNIT)"
    );
    let error = discover(None, true, Err(io::Error::from(io::ErrorKind::NotFound))).unwrap_err();
    assert!(
        error.to_string().starts_with(
            "running under systemd (INVOCATION_ID is set) but /proc/self/cgroup could not be read: "
        ),
        "{error}"
    );
    let error = discover(Some("bad unit"), false, Ok("")).unwrap_err();
    assert_eq!(
        error.to_string(),
        "\"bad unit\" is not a service unit name; set engine.service_unit \
         (PASEKA_ENGINE_SERVICE_UNIT)"
    );
}

#[test]
fn the_blocked_text_names_the_configured_unit() {
    let host = Host::new();
    let out = host.call(
        Some("paseka-engine@other"),
        "systemctl stop paseka-engine@other",
        None,
    );
    let body: Value = serde_json::from_str(&out.content).unwrap();
    assert_eq!(body["error"], blocked_text("paseka-engine@other.service"));
    assert!(!Path::new(&host.path("ran")).exists());
}
