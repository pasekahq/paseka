//! The policy chain around tool calls and turn ends, and the `state-db-guard` and `wide-walk`
//! policies.

#![allow(missing_docs, clippy::unwrap_used)]

mod fake_gateway;

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use paseka_engine::policy::{
    Chain, Origin, Policy, Sender, StateDbGuard, StopDecision, Verdict, WIDE_WALK_MARK, WideWalk,
};
use paseka_engine::tools::redact::Redactor;
use paseka_engine::tools::{Context, Interrupt, Output, Registry};
use paseka_engine::wire::c4g::{Message, Role, ToolCall};
use serde_json::{Value, json};

const DB: &str = "/srv/agent/state/session.db";

fn tool_call(name: &str, input: Value) -> ToolCall {
    let Value::Object(input) = input else {
        panic!("not an object")
    };
    ToolCall {
        id: "call-1".into(),
        name: name.into(),
        input,
    }
}

/// Records each hook it sees and answers with fixed decisions.
struct Scripted {
    name: &'static str,
    log: Rc<RefCell<Vec<String>>>,
    deny: bool,
    resume: Option<&'static str>,
    suffix: &'static str,
}

impl Scripted {
    fn new(name: &'static str, log: &Rc<RefCell<Vec<String>>>) -> Self {
        Self {
            name,
            log: Rc::clone(log),
            deny: false,
            resume: None,
            suffix: "",
        }
    }
}

impl Policy for Scripted {
    fn name(&self) -> &'static str {
        self.name
    }

    fn pre_tool(&mut self, _call: &ToolCall, _cwd: &Path) -> Verdict {
        self.log.borrow_mut().push(format!("{}:pre", self.name));
        if self.deny {
            Verdict::Deny("not now".into())
        } else {
            Verdict::Allow
        }
    }

    fn post_tool(&mut self, _call: &ToolCall, output: &mut Output) {
        self.log.borrow_mut().push(format!("{}:post", self.name));
        output.content.push_str(self.suffix);
    }

    fn on_stop(&mut self, _turn: &Message, _interrupt: &Interrupt) -> StopDecision {
        self.log.borrow_mut().push(format!("{}:stop", self.name));
        self.resume
            .map_or(StopDecision::Stop, |m| StopDecision::Continue(m.into()))
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paseka-policy-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn first_denial_wins_and_the_tool_does_not_run() {
    let dir = scratch("deny");
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut first = Scripted::new("first", &log);
    first.deny = true;
    let mut chain = Chain::new(vec![
        Box::new(first),
        Box::new(Scripted::new("second", &log)),
    ]);
    let interrupt = Interrupt::new();
    let out = chain.run_tool(
        &Registry::builtin(
            &dir,
            Redactor { enabled: true },
            None,
            &fake_gateway::skills(&dir),
            None,
        ),
        &tool_call("terminal", json!({"command": "touch ran"})),
        Context {
            cwd: &dir,
            interrupt: &interrupt,
        },
    );
    assert_eq!(out, Output::error("denied by policy first: not now"));
    assert_eq!(*log.borrow(), ["first:pre"]);
    assert!(!dir.join("ran").exists());
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_denied_call_of_another_tool_ends_the_run_of_repeated_searches() {
    let dir = scratch("deny-repeats");
    fs::write(dir.join("f.txt"), "needle\n").unwrap();
    let tools = Registry::builtin(
        &dir.join("spill"),
        Redactor { enabled: true },
        None,
        &fake_gateway::skills(&dir.join("spill")),
        None,
    );
    let mut chain = Chain::new(vec![Box::new(guard())]);
    let interrupt = Interrupt::new();
    let ctx = Context {
        cwd: &dir,
        interrupt: &interrupt,
    };
    let search = tool_call("search_files", json!({"pattern": "needle"}));
    let warned = |chain: &mut Chain| {
        let out = chain.run_tool(&tools, &search, ctx);
        assert!(!out.is_error, "{out:?}");
        out.content.contains("_warning")
    };
    assert!(!warned(&mut chain));
    assert!(!warned(&mut chain));
    let denied = chain.run_tool(
        &tools,
        &tool_call("terminal", json!({"command": format!("sqlite3 {DB}")})),
        ctx,
    );
    assert!(
        denied.is_error && denied.content.contains("denied by policy state-db-guard"),
        "{denied:?}"
    );
    assert!(!warned(&mut chain));
    assert!(!warned(&mut chain));
    assert!(warned(&mut chain));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn every_policy_amends_the_output_of_a_call_that_ran() {
    let dir = scratch("amend");
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut first = Scripted::new("first", &log);
    first.suffix = " +first";
    let mut second = Scripted::new("second", &log);
    second.suffix = " +second";
    let mut chain = Chain::new(vec![Box::new(first), Box::new(second)]);
    let interrupt = Interrupt::new();
    let out = chain.run_tool(
        &Registry::builtin(
            &dir,
            Redactor { enabled: true },
            None,
            &fake_gateway::skills(&dir),
            None,
        ),
        &tool_call("terminal", json!({"command": "printf hi"})),
        Context {
            cwd: &dir,
            interrupt: &interrupt,
        },
    );
    assert_eq!(
        out,
        Output::ok(r#"{"output": "hi", "exit_code": 0, "error": null} +first +second"#)
    );
    assert_eq!(
        *log.borrow(),
        ["first:pre", "second:pre", "first:post", "second:post"]
    );
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn first_request_to_continue_wins_at_stop() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let turn = Message {
        role: Role::Assistant,
        content: Vec::new(),
    };
    let interrupt = Interrupt::new();
    let mut quiet = Chain::new(vec![Box::new(Scripted::new("a", &log))]);
    assert_eq!(quiet.on_stop(&turn, &interrupt), StopDecision::Stop);

    let mut b = Scripted::new("b", &log);
    b.resume = Some("keep going");
    let mut c = Scripted::new("c", &log);
    c.resume = Some("other");
    let mut chain = Chain::new(vec![
        Box::new(Scripted::new("a", &log)),
        Box::new(b),
        Box::new(c),
    ]);
    log.borrow_mut().clear();
    assert_eq!(
        chain.on_stop(&turn, &interrupt),
        StopDecision::Continue("keep going".into())
    );
    assert_eq!(*log.borrow(), ["a:stop", "b:stop"]);
}

#[test]
fn only_an_owner_input_on_the_named_main_channel_is_a_top_level_owner_turn() {
    let main = Some("main-chat");
    let cases = [
        (
            Sender::Owner,
            Some("main-chat"),
            main,
            Origin::TopLevelOwner,
        ),
        (Sender::Owner, Some("side-chat"), main, Origin::Other),
        (Sender::Owner, None, main, Origin::Other),
        (Sender::Event, Some("main-chat"), main, Origin::Other),
        (Sender::Owner, Some("main-chat"), None, Origin::Other),
        (Sender::Owner, None, None, Origin::Other),
    ];
    for (sender, channel, main, want) in cases {
        assert_eq!(
            Origin::of(sender, channel, main),
            want,
            "{sender:?} {channel:?} {main:?}"
        );
    }
}

fn guard() -> StateDbGuard {
    StateDbGuard::new(PathBuf::from(DB)).unwrap()
}

fn terminal(command: &str) -> Verdict {
    guard().pre_tool(
        &tool_call("terminal", json!({"command": command})),
        Path::new("/work"),
    )
}

fn assert_denied(verdict: &Verdict, context: &str) {
    match verdict {
        Verdict::Deny(reason) => assert!(reason.contains(DB), "{context}: {reason}"),
        other => panic!("{context}: {other:?}"),
    }
}

#[test]
fn guard_rejects_a_relative_path() {
    assert!(StateDbGuard::new(PathBuf::from("session.db")).is_err());
}

#[test]
fn guard_denies_opening_the_database_through_sqlite() {
    let commands = [
        format!("sqlite3 {DB} .tables"),
        "cd /srv/agent/state && sqlite3 session.db 'select 1'".to_owned(),
        format!("sqlite3 -readonly \"{DB}\""),
        format!("python3 -c \"import sqlite3; sqlite3.connect('{DB}')\""),
        "perl -MDBI -e 'DBI->connect(\"dbi:SQLite:dbname=session.db\")'".to_owned(),
        format!("cp {DB} /tmp/copy.db; sqlite3 {DB}"),
        format!("ls {DB} && sqlite3 {DB}-wal"),
        format!("echo .dump | sqlite3 {DB}"),
        "DB=session.db; sqlite3 \"$DB\"".to_owned(),
        format!("ls \"$(sqlite3 {DB} .dump)\""),
        "sqlite3 /srv/agent/state/*.db".to_owned(),
        "sqlite3 /srv/agent/state/session.{db,bak} .tables".to_owned(),
        "sqlite3 /srv/agent/state/{session,other}.db".to_owned(),
        format!("cp /tmp/backup.db {DB}"),
        format!("ls > {DB}"),
        format!("sqlite3 '{DB}"),
        format!("ls {DB} | xargs sqlite3"),
        "timeout 5 sqlite3 /srv/agent/state/*.db .tables".to_owned(),
        "nice sqlite3 $(ls /srv/agent/state/*.db)".to_owned(),
        "find /srv -name '*.db' -exec sqlite3 {} .tables ';'".to_owned(),
        format!("cp {DB} /tmp/copy.db && sqlite3 /tmp/copy.db .tables"),
        format!("cp -l {DB} /tmp/x.db; sqlite3 /tmp/x.db .tables"),
        format!("cp -l {DB} /tmp/x.db"),
        format!("cp -s {DB} /tmp/x.db"),
        format!("cp --link {DB} /tmp/x.db"),
        format!("cp --symbolic-link {DB} /tmp/x.db"),
        format!("cp -al {DB} /tmp/x.db"),
        format!("cp -pv {DB} /tmp/x.db"),
        format!("cp -t /tmp {DB}"),
        "cp /backup/session.db /srv/agent/state/".to_owned(),
        "cp -p /backup/session.db-wal /backup/notes.txt /srv/agent/state/".to_owned(),
    ];
    for command in &commands {
        assert_denied(&terminal(command), command);
    }
}

#[test]
fn guard_allows_copy_inspect_and_unrelated_sqlite() {
    let commands = [
        format!("cp {DB} /tmp/copy.db"),
        format!("ls -l {DB}"),
        format!("stat {DB}"),
        format!("du -h {DB}"),
        format!("sha256sum {DB} {DB}-wal"),
        "sqlite3 /tmp/other.db .tables".to_owned(),
        "sqlite3 session.db.bak .tables".to_owned(),
        format!("cp -p -v --preserve=timestamps {DB} /tmp/copy.db"),
        format!("cp {DB} /tmp/"),
        format!("ls -l {DB} 2>/dev/null"),
        "timeout 5 sqlite3 /tmp/other.db .tables".to_owned(),
        "python3 -c 'import sqlite3; sqlite3.connect(\"/tmp/other.db\")'".to_owned(),
        "sqlite3 '/tmp/{a,b}.db' .tables".to_owned(),
        "sqlite3 /tmp/\\{a,b\\}.db .tables".to_owned(),
        "sqlite3 /tmp/other.db \"select '{}'\"".to_owned(),
        "grep -rn sqlite src".to_owned(),
        "git status".to_owned(),
    ];
    for command in &commands {
        assert_eq!(terminal(command), Verdict::Allow, "{command}");
    }
}

#[test]
fn guard_names_the_sqlite_word_when_a_mention_hides_operands() {
    let Verdict::Deny(reason) = terminal("ls /usr/lib/libsqlite3*") else {
        panic!("a glob next to a sqlite mention must stay denied")
    };
    assert!(
        reason.contains("mentions sqlite in `/usr/lib/libsqlite3*`"),
        "{reason}"
    );
    assert!(!reason.contains("runs sqlite"), "{reason}");
}

#[test]
fn guard_allows_copy_then_sqlite_on_the_copy_in_two_calls() {
    let mut guard = guard();
    let cwd = Path::new("/work");
    for command in [
        format!("cp {DB} /tmp/copy.db"),
        "sqlite3 /tmp/copy.db .tables".to_owned(),
    ] {
        let call = tool_call("terminal", json!({"command": command}));
        assert_eq!(guard.pre_tool(&call, cwd), Verdict::Allow, "{command}");
    }
}

#[test]
fn guard_denies_writing_the_database() {
    let cwd = Path::new("/srv/agent/state");
    let cases = [
        ("write_file", json!({"path": DB, "content": ""})),
        (
            "write_file",
            json!({"path": format!("{DB}-journal"), "content": ""}),
        ),
        (
            "patch",
            json!({"path": "session.db", "old_string": "a", "new_string": "b"}),
        ),
        (
            "patch",
            json!({"path": "../state/./session.db", "old_string": "a", "new_string": "b"}),
        ),
    ];
    for (tool, input) in cases {
        let verdict = guard().pre_tool(&tool_call(tool, input.clone()), cwd);
        assert!(matches!(verdict, Verdict::Deny(_)), "{tool} {input}");
    }
    let other = tool_call("write_file", json!({"path": "notes.db", "content": ""}));
    assert_eq!(guard().pre_tool(&other, cwd), Verdict::Allow);
    let read = tool_call("read_file", json!({"path": DB}));
    assert_eq!(guard().pre_tool(&read, cwd), Verdict::Allow);
}

#[test]
fn guard_denies_writing_the_database_through_a_symlinked_directory() {
    let dir = scratch("link");
    fs::create_dir_all(dir.join("real")).unwrap();
    std::os::unix::fs::symlink(dir.join("real"), dir.join("alias")).unwrap();
    let mut guard = StateDbGuard::new(dir.join("real/session.db")).unwrap();
    let call = tool_call(
        "write_file",
        json!({"path": "alias/session.db", "content": ""}),
    );
    assert!(matches!(guard.pre_tool(&call, &dir), Verdict::Deny(_)));
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn guard_denies_copying_a_database_named_file_into_its_directory() {
    let dir = scratch("copy-into");
    fs::create_dir_all(dir.join("real")).unwrap();
    fs::create_dir_all(dir.join("backup")).unwrap();
    std::os::unix::fs::symlink(dir.join("real"), dir.join("alias")).unwrap();
    let real = dir.join("real");
    let mut guard = StateDbGuard::new(real.join("session.db")).unwrap();
    let mut run = |command: &str, cwd: &Path| {
        guard.pre_tool(&tool_call("terminal", json!({"command": command})), cwd)
    };
    for (command, cwd) in [
        ("cp backup/session.db real", dir.as_path()),
        ("cp backup/session.db alias", dir.as_path()),
        ("cp -p backup/session.db-journal real/", dir.as_path()),
        ("cp ../backup/session.db .", real.as_path()),
    ] {
        assert!(
            matches!(run(command, cwd), Verdict::Deny(_)),
            "{command} in {}",
            cwd.display()
        );
    }
    for (command, cwd) in [
        ("cp real/session.db backup", dir.as_path()),
        ("cp real/session.db backup/copy.db", dir.as_path()),
    ] {
        assert_eq!(run(command, cwd), Verdict::Allow, "{command}");
    }
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn guard_denies_writing_the_database_through_a_file_symlink() {
    let dir = scratch("file-link");
    fs::create_dir_all(dir.join("real")).unwrap();
    fs::write(dir.join("real/session.db"), "").unwrap();
    fs::write(dir.join("real/session.db-wal"), "").unwrap();
    std::os::unix::fs::symlink(dir.join("real/session.db"), dir.join("notes.txt")).unwrap();
    std::os::unix::fs::symlink(dir.join("real/session.db-wal"), dir.join("log.txt")).unwrap();
    // Nothing is there yet, but a write through the link would make it.
    std::os::unix::fs::symlink("real/session.db-shm", dir.join("new.txt")).unwrap();
    std::os::unix::fs::symlink("new.txt", dir.join("newer.txt")).unwrap();
    fs::write(dir.join("plain.txt"), "").unwrap();
    let mut guard = StateDbGuard::new(dir.join("real/session.db")).unwrap();
    for (tool, input) in [
        ("write_file", json!({"path": "notes.txt", "content": ""})),
        ("write_file", json!({"path": "newer.txt", "content": ""})),
        (
            "patch",
            json!({"path": "log.txt", "old_string": "a", "new_string": "b"}),
        ),
        (
            "patch",
            json!({"mode": "patch", "patch": "*** Update File: plain.txt\n@@\n+x\n*** Add File: new.txt\n+x\n"}),
        ),
        (
            "patch",
            json!({"mode": "patch", "patch": "*** Move File: plain.txt -> real/session.db-journal\n"}),
        ),
    ] {
        let verdict = guard.pre_tool(&tool_call(tool, input.clone()), &dir);
        assert!(matches!(verdict, Verdict::Deny(_)), "{tool} {input}");
    }
    let patch = json!({"mode": "patch", "patch": "*** Update File: plain.txt\n@@\n+x\n"});
    assert_eq!(
        guard.pre_tool(&tool_call("patch", patch), &dir),
        Verdict::Allow
    );
    let plain = tool_call("write_file", json!({"path": "plain.txt", "content": ""}));
    assert_eq!(guard.pre_tool(&plain, &dir), Verdict::Allow);
    fs::remove_dir_all(&dir).unwrap();
}

// Commands under `/home` are built from [`PEOPLE`]: the source lint reads that path prefix as a
// personal path.
const PEOPLE: &str = "/home";
const AGENT_HOME: &str = "/srv/people/agent";

/// Whether `command`, run in a project folder, is refused as a walk of a whole home or disk;
/// `HOMES` in it is [`PEOPLE`].
fn wide(command: &str) -> bool {
    wide_in(command, "/srv/project")
}

fn wide_in(command: &str, cwd: &str) -> bool {
    let command = command.replace("HOMES", PEOPLE);
    let call = tool_call("terminal", json!({"command": command}));
    match WideWalk::new(Some(AGENT_HOME.into())).pre_tool(&call, Path::new(cwd)) {
        Verdict::Allow => false,
        Verdict::Deny(reason) => {
            assert!(reason.contains(WIDE_WALK_MARK), "{command}: {reason}");
            true
        }
        other @ Verdict::Synthetic(_) => panic!("{command}: {other:?}"),
    }
}

#[test]
fn a_walk_of_the_whole_home_or_disk_is_refused() {
    let passed: Vec<&str> = [
        "find / -name '*.db' -not -path '/proc/*' 2>/dev/null",
        "find ~ -name x",
        "find -L $HOME -name x",
        "find \"${HOME}/\" -name x",
        "find /srv/people/agent -maxdepth 7 -name node",
        "find HOMES/alex /tmp -xdev -type f -size +20M",
        "find /srv/people/../people/agent/ -name x",
        "sudo -n du -xh --max-depth=1 / 2>/dev/null",
        "nice -n 19 ionice -c3 du -xm -d 2 HOMES/alex",
        "timeout 35 du -sm /srv/x ~ | sort -n",
        "du -sh ~/* $HOME/.[!.]*",
        "du -sh /*",
        "grep -rnI needle HOMES/alex --include=*.py",
        "grep -r --include '*.md' -e needle -A 3 ~",
        "grep -Rl needle /",
        "rg -n needle ~",
        "fd -e pdf . ~",
        "ls -laR ~",
        "ls --recursive /",
        "tree ~",
        "cd ~ && find . -name x",
        "cd / && du -sh",
        "cd && grep -rn needle",
        "ls /srv; if true; then find / -name x; fi",
        "N=$(find / -name node -type f 2>/dev/null | head -1); echo $N",
        "echo \"at $(find / -name node)\"",
        "for p in $(find HOMES -name x); do echo $p; done",
        "bash -lc 'cd /srv && find / -name x'",
        "ssh -o BatchMode=yes agent@host 'sudo -n find / -xdev -iname x'",
        "ssh agent@host find / -name x",
        "ssh agent@host 'grep -r needle .'",
        "ssh agent@host \"sudo bash -c 'du -sh /'\"",
    ]
    .into_iter()
    .filter(|command| !wide(command))
    .collect();
    assert!(passed.is_empty(), "not refused: {passed:?}");
    assert!(wide_in("find . -name x", AGENT_HOME));
    assert!(wide_in("grep -rn needle", "/"));
}

#[test]
fn a_search_in_a_folder_a_shallow_look_and_a_marked_walk_run() {
    let refused: Vec<&str> = [
        "find . -name x",
        "find ~/projects -name x",
        "find HOMES/alex/projects -name '*.rs'",
        "find /tmp /var/log -name '*.log'",
        "find ~ -maxdepth 3 -name .git",
        "find / -maxdepth 1",
        "tree -L 2 ~",
        "fd --max-depth=2 needle ~",
        "du -sh $HOME/.cache ~/projects/*",
        "du -sh",
        "grep -rn needle src",
        "grep -rn / src",
        "grep -rn -m 1 / src",
        "grep -rne ~ src",
        "grep needle ~/notes.md",
        "grep -n / /etc/fstab",
        "cat x | rg /",
        "ls -la ~ /",
        "ls -R src",
        "df -h /",
        "echo find / -name x",
        "git log --grep find /",
        "D=/srv/x; find $D -name x",
        "cd ~/projects && find . -name x",
        "cd \"$D\" && find . -name x",
        "ssh agent@host 'find /srv/app -name x'",
        "find / -name x # whole-tree",
        "ssh agent@host 'du -xh /' # whole-tree",
        "echo 'unterminated",
    ]
    .into_iter()
    .filter(|command| wide(command))
    .collect();
    assert!(refused.is_empty(), "refused: {refused:?}");
}

#[test]
fn the_working_directory_of_the_call_counts_and_other_tools_pass() {
    let policy = |name: &str, input: Value| {
        WideWalk::new(Some(AGENT_HOME.into()))
            .pre_tool(&tool_call(name, input), Path::new("/srv/project"))
    };
    let walk = json!({"command": "find . -name x", "workdir": "~"});
    assert!(matches!(policy("terminal", walk), Verdict::Deny(_)));
    let folder = json!({"command": "find . -name x", "workdir": "~/projects"});
    assert_eq!(policy("terminal", folder), Verdict::Allow);
    let other = json!({"command": "find / -name x"});
    assert_eq!(policy("write_file", other), Verdict::Allow);
}
