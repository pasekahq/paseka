//! The policy file (ADR-0073 section 2): `allowed_uids` and `[[command]]` tables in the TOML
//! subset of `paseka-toml-subset`, and the checks before `serve` trusts it.
//!
//! ```toml
//! allowed_uids = [1000]
//!
//! [[command]]
//! id = "restart-user-unit"
//! argv = ["/usr/bin/systemctl", "--user", "-M", "someone@", "restart", "{arg}"]
//! arg = ["paseka-inbox.service", "paseka-tg.service"]
//! timeout_s = 60
//! max_output_bytes = 65536
//! stdout = "capture"
//! ```

use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use paseka_toml_subset::{Entry, Value};

/// The slot an argument value fills, within one `argv` item.
pub const SLOT: &str = "{arg}";
/// `timeout_s` when the command gives none.
pub const DEFAULT_TIMEOUT_S: u64 = 30;
/// `max_output_bytes` when the command gives none, per stream.
pub const DEFAULT_MAX_OUTPUT: usize = 256 * 1024;
const MAX_TIMEOUT_S: u64 = 3600;
const MAX_OUTPUT: usize = 16 * 1024 * 1024;
const MAX_ID: usize = 64;
/// Symbolic links on the way to a program, the kernel's own limit.
const MAX_LINKS: usize = 40;

/// One allowed command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// Its fixed name, `[a-z0-9-]{1,64}`.
    pub id: String,
    /// Its fixed argv; `argv[0]` is absolute; [`SLOT`] occurs once when `arg` is not empty.
    pub argv: Vec<String>,
    /// The only values the slot may take; empty: the command takes no argument.
    pub arg: Vec<String>,
    /// Seconds until SIGTERM.
    pub timeout_s: u64,
    /// Bytes kept of stdout and of stderr each; of stderr only for [`Stdout::Caller`].
    pub max_output_bytes: usize,
    /// Where the child's stdout goes.
    pub stdout: Stdout,
}

/// The `stdout` key of a command (ADR-0118 section 12.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stdout {
    /// Read by the daemon and sent back after the reply header, at most `max_output_bytes`.
    Capture,
    /// The descriptor the client passed with its request; the daemon never reads it.
    Caller,
}

/// A checked policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    /// Peer uids that may call.
    pub allowed_uids: Vec<u32>,
    /// The commands in file order.
    pub commands: Vec<Command>,
}

/// Why a request does not match the policy; the `refused:` reasons of the audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// No command has this id.
    UnknownCommand,
    /// Missing, extra or unlisted argument.
    BadArgument,
}

impl Refusal {
    /// The reason as the audit and the client name it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownCommand => "unknown_command",
            Self::BadArgument => "bad_argument",
        }
    }
}

impl Policy {
    /// The command `id` with `args` filled in: its argv, timeout and cap.
    ///
    /// # Errors
    /// [`Refusal`] when `id` is unknown or `args` is not exactly one listed value for a command
    /// with `arg`, or not empty for one without.
    pub fn resolve(&self, id: &str, args: &[String]) -> Result<(&Command, Vec<String>), Refusal> {
        let cmd = self
            .commands
            .iter()
            .find(|c| c.id == id)
            .ok_or(Refusal::UnknownCommand)?;
        if cmd.arg.is_empty() {
            if !args.is_empty() {
                return Err(Refusal::BadArgument);
            }
            return Ok((cmd, cmd.argv.clone()));
        }
        let [value] = args else {
            return Err(Refusal::BadArgument);
        };
        if !cmd.arg.iter().any(|a| a == value) {
            return Err(Refusal::BadArgument);
        }
        let filled = cmd
            .argv
            .iter()
            .map(|item| item.replace(SLOT, value))
            .collect();
        Ok((cmd, filled))
    }
}

/// Why the policy is refused: one line for stderr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Reads `path` after [`check_owner`] with `owner`, parses it and checks each command's program
/// with [`check_program`].
///
/// # Errors
/// The first owner, read or syntax fault, or the first program others can replace.
pub fn load(path: &Path, owner: u32) -> Result<Policy, Error> {
    let shown = path.display();
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let file_meta =
        fs::symlink_metadata(path).map_err(|e| Error(format!("policy {shown}: {e}")))?;
    let dir_meta = fs::metadata(dir).map_err(|e| Error(format!("policy {shown}: {e}")))?;
    check_owner(&Stat::of(&file_meta), &Stat::of(&dir_meta), owner)
        .map_err(|why| Error(format!("policy {shown}: {why}")))?;
    let text = fs::read_to_string(path).map_err(|e| Error(format!("policy {shown}: {e}")))?;
    let policy =
        parse(&text).map_err(|(line, why)| Error(format!("policy {shown} line {line}: {why}")))?;
    for Command { id, argv, .. } in &policy.commands {
        check_command(argv, owner).map_err(|why| Error(format!("policy {shown}: {id}: {why}")))?;
    }
    Ok(policy)
}

/// What [`check_owner`] looks at of a file or directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stat {
    /// Owner uid.
    pub uid: u32,
    /// Mode bits with the file type.
    pub mode: u32,
    /// Whether it is a regular file.
    pub regular: bool,
    /// Whether it is a directory.
    pub dir: bool,
}

impl Stat {
    fn of(meta: &fs::Metadata) -> Self {
        let kind = meta.file_type();
        Self {
            uid: meta.uid(),
            mode: meta.mode(),
            regular: kind.is_file() && !kind.is_symlink() && !kind.is_socket(),
            dir: kind.is_dir(),
        }
    }
}

/// The policy file must be a regular file and it and its directory owned by `owner` (the
/// daemon's own euid, root in the unit) and not writable by group or others.
///
/// # Errors
/// The fault, without the path.
pub fn check_owner(file: &Stat, dir: &Stat, owner: u32) -> Result<(), String> {
    if !file.regular {
        return Err("not a regular file".into());
    }
    if !dir.dir {
        return Err("its directory is not a directory".into());
    }
    for (what, st) in [("the file", file), ("its directory", dir)] {
        if st.uid != owner {
            return Err(format!("{what} is owned by uid {}, not {owner}", st.uid));
        }
        closed(what, st)?;
    }
    Ok(())
}

/// Refuses `what` when group or others can write it.
fn closed(what: &str, st: &Stat) -> Result<(), String> {
    if st.mode & 0o022 == 0 {
        return Ok(());
    }
    Err(format!(
        "{what} is writable by group or others (mode {:04o})",
        st.mode & 0o7777
    ))
}

/// What one component of a program's path is, itself and not what a link leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Component {
    /// A symbolic link of this uid to this target.
    Link(u32, PathBuf),
    /// Anything else.
    Other(Stat),
}

fn look(path: &Path) -> io::Result<Component> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_symlink() {
        return Ok(Component::Link(meta.uid(), fs::read_link(path)?));
    }
    Ok(Component::Other(Stat::of(&meta)))
}

/// [`check_program`] of `argv[0]` on the host's own files.
///
/// # Errors
/// The program with the component at fault and why.
pub fn check_command(argv: &[String], owner: u32) -> Result<(), String> {
    let program = argv.first().map_or("", String::as_str);
    check_program(Path::new(program), owner, &look)
        .map_err(|why| format!("argv[0] {program:?}: {why}"))
}

/// Whether only root and `owner` (the daemon's own euid, root in the unit) can change what running
/// `program` starts. Every directory on the way to it, every symbolic link followed there and the
/// file itself, all read by `look`, must be theirs, and no directory and not the file writable by
/// group or others; while that holds, nobody else can change it later. A path that does not exist
/// passes when that holds as far as it exists: only they can create the rest, and until then the
/// command answers `exec_failed`. What they put there may be another account's, so the check runs
/// at the start of the daemon and again before each run.
///
/// # Errors
/// The first component at fault and why.
pub fn check_program(
    program: &Path,
    owner: u32,
    look: &dyn Fn(&Path) -> io::Result<Component>,
) -> Result<(), String> {
    // What is left of the path, the next component last.
    let mut left: Vec<PathBuf> = Vec::new();
    let push = |left: &mut Vec<PathBuf>, path: &Path| {
        left.extend(
            path.components()
                .rev()
                .map(|c| PathBuf::from(c.as_os_str())),
        );
    };
    push(&mut left, program);
    // Resolved so far, without a link in it.
    let mut at = PathBuf::from("/");
    let mut links = 0;
    let mut regular = false;
    while let Some(next) = left.pop() {
        if next == Path::new("..") {
            at.pop();
            continue;
        }
        // The root component replaces the path, any other is added to it.
        let path = at.join(&next);
        let shown = path.display();
        let found = match look(&path) {
            Ok(found) => found,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Once it exists, `..` would lead on to a place this walk has not seen.
                return if left.iter().any(|c| c == Path::new("..")) {
                    Err(format!("{shown} does not exist"))
                } else {
                    Ok(())
                };
            }
            Err(e) => return Err(format!("{shown}: {e}")),
        };
        let uid = match &found {
            Component::Link(uid, _) => *uid,
            Component::Other(st) => st.uid,
        };
        if uid != 0 && uid != owner {
            return Err(format!("{shown} is owned by uid {uid}, not root"));
        }
        match found {
            Component::Link(_, target) => {
                links += 1;
                if links > MAX_LINKS {
                    return Err(format!("{shown}: too many symbolic links"));
                }
                push(&mut left, &target);
            }
            Component::Other(st) => {
                closed(&shown.to_string(), &st)?;
                if !st.dir && !left.is_empty() {
                    return Err(format!("{shown} is not a directory"));
                }
                if st.regular && st.mode & 0o111 == 0 {
                    return Err(format!("{shown} is not executable"));
                }
                regular = st.regular;
                at = path;
            }
        }
    }
    if regular {
        Ok(())
    } else {
        Err(format!("{} is not a regular file", at.display()))
    }
}

/// Parses and checks the policy text; the error is the line number and why.
///
/// # Errors
/// The first refused line, or line 0 for a fault of the whole file.
pub fn parse(text: &str) -> Result<Policy, (usize, String)> {
    let doc = paseka_toml_subset::parse(text).map_err(|e| (e.line, e.reason))?;
    let mut uids: Option<Vec<u64>> = None;
    for Entry { key, value, line } in doc.root {
        if key != "allowed_uids" {
            return Err((line, format!("unknown key {key}")));
        }
        match value {
            Value::Ints(v) => uids = Some(v),
            Value::Strs(v) if v.is_empty() => uids = Some(Vec::new()),
            _ => return Err((line, "allowed_uids must be a list of integers".into())),
        }
    }
    let allowed_uids = uids
        .ok_or((0, "allowed_uids is missing".to_owned()))?
        .into_iter()
        .map(u32::try_from)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| (0, "a uid is out of range".to_owned()))?;
    if allowed_uids.is_empty() {
        return Err((0, "allowed_uids is empty".into()));
    }
    let mut commands: Vec<Command> = Vec::new();
    for table in doc.tables {
        let n = table.line;
        if table.name != "command" || !table.array {
            return Err((n, "the only table is [[command]]".into()));
        }
        let cmd = command(table.entries).map_err(|e| (n, e))?;
        if commands.iter().any(|c| c.id == cmd.id) {
            return Err((n, format!("duplicate id {}", cmd.id)));
        }
        commands.push(cmd);
    }
    if commands.is_empty() {
        return Err((0, "no [[command]]".into()));
    }
    Ok(Policy {
        allowed_uids,
        commands,
    })
}

fn command(entries: Vec<Entry>) -> Result<Command, String> {
    let mut id = None;
    let mut argv = None;
    let mut arg = Vec::new();
    let mut timeout_s = DEFAULT_TIMEOUT_S;
    let mut max_output_bytes = DEFAULT_MAX_OUTPUT;
    let mut stdout = Stdout::Capture;
    for Entry { key, value, .. } in entries {
        match (key.as_str(), value) {
            ("id", Value::Str(s)) => id = Some(s),
            ("argv", Value::Strs(v)) => argv = Some(v),
            ("arg", Value::Strs(v)) => arg = v,
            ("timeout_s", Value::Int(t)) if (1..=MAX_TIMEOUT_S).contains(&t) => timeout_s = t,
            ("max_output_bytes", Value::Int(m)) => {
                max_output_bytes = usize::try_from(m)
                    .ok()
                    .filter(|m| (1..=MAX_OUTPUT).contains(m))
                    .ok_or(format!("max_output_bytes must be 1 to {MAX_OUTPUT}"))?;
            }
            ("stdout", Value::Str(s)) if s == "capture" => stdout = Stdout::Capture,
            ("stdout", Value::Str(s)) if s == "caller" => stdout = Stdout::Caller,
            ("stdout", _) => return Err(r#"stdout must be "capture" or "caller""#.into()),
            ("id" | "argv" | "arg" | "timeout_s" | "max_output_bytes", _) => {
                return Err(format!(
                    "{key} has the wrong kind or range (id a string, argv and arg lists of strings, timeout_s 1 to {MAX_TIMEOUT_S})"
                ));
            }
            _ => return Err(format!("unknown key {key}")),
        }
    }
    let id = id.ok_or("id is missing")?;
    let id_ok = !id.is_empty()
        && id.len() <= MAX_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !id_ok {
        return Err(format!("id {id:?} is not [a-z0-9-]{{1,{MAX_ID}}}"));
    }
    let argv = argv.ok_or(format!("{id}: argv is missing"))?;
    let Some(program) = argv.first() else {
        return Err(format!("{id}: argv is empty"));
    };
    if !program.starts_with('/') {
        return Err(format!("{id}: argv[0] {program:?} is not an absolute path"));
    }
    if program.contains(SLOT) {
        return Err(format!("{id}: argv[0] holds {SLOT}"));
    }
    for item in argv.iter().chain(&arg) {
        if let Some(p) = placeholder(item) {
            return Err(format!("{id}: placeholder {p} left; fill it in"));
        }
    }
    let slots: usize = argv.iter().map(|a| a.matches(SLOT).count()).sum();
    if arg.is_empty() && slots != 0 {
        return Err(format!("{id}: argv holds {SLOT} but arg lists no value"));
    }
    if !arg.is_empty() && slots != 1 {
        return Err(format!(
            "{id}: with arg, argv must hold {SLOT} exactly once"
        ));
    }
    for value in &arg {
        if value.is_empty() || value.starts_with('-') || value.contains(SLOT) {
            return Err(format!(
                "{id}: arg value {value:?} is empty, starts with - or holds {SLOT}"
            ));
        }
    }
    Ok(Command {
        id,
        argv,
        arg,
        timeout_s,
        max_output_bytes,
        stdout,
    })
}

/// A `<UPPER_CASE>` placeholder of the shipped example left in `s`.
fn placeholder(s: &str) -> Option<&str> {
    let start = s.find('<')?;
    let len = s[start..].find('>')?;
    let name = &s[start + 1..start + len];
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
        .then(|| &s[start..=start + len])
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
# a comment
allowed_uids = [1000, 1001]

[[command]]
id = "echo"
argv = ["/bin/echo", "a\tb"]  # trailing comment

[[command]]
id = "status"
argv = ["/usr/bin/systemctl", "is-active", "{arg}"]
arg = ["a.service", "b.service"]
timeout_s = 5
max_output_bytes = 100

[[command]]
id = "export"
argv = ["/bin/cat", "/srv/export"]
stdout = "caller"
"#;

    fn err(text: &str) -> String {
        parse(text).expect_err("refused").1
    }

    /// A path, with `f` before it for a file, its uid, its mode and a link's target, else empty.
    type Part = (&'static str, u32, u32, &'static str);

    /// Checks `program` for the daemon of uid 0 in a tree of `parts`.
    fn program(program: &str, parts: &[Part]) -> Result<(), String> {
        program_of(0, program, parts)
    }

    fn program_of(owner: u32, program: &str, parts: &[Part]) -> Result<(), String> {
        let look = |path: &Path| {
            let part = parts
                .iter()
                .find(|p| Path::new(p.0.trim_start_matches('f')) == path);
            let &(name, uid, mode, target) =
                part.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
            if !target.is_empty() {
                return Ok(Component::Link(uid, target.into()));
            }
            let regular = name.starts_with('f');
            Ok(Component::Other(Stat {
                uid,
                mode,
                regular,
                dir: !regular,
            }))
        };
        check_program(Path::new(program), owner, &look)
    }

    #[test]
    fn a_program_only_root_can_replace_passes_through_its_links() {
        let parts = [
            ("/", 0, 0o755, ""),
            ("/bin", 0, 0o777, "usr/bin"),
            ("/usr", 0, 0o755, ""),
            ("/usr/bin", 0, 0o755, ""),
            ("f/usr/bin/tool", 0, 0o755, ""),
            ("/usr/bin/other", 0, 0o777, "../bin/./tool"),
            ("/usr/bin/far", 0, 0o777, "/bin/other"),
        ];
        for path in ["/usr/bin/tool", "/bin/tool", "/bin/other", "/bin/far"] {
            assert_eq!(program(path, &parts), Ok(()), "{path}");
        }
        // Nothing there yet, and only root can put it there.
        assert_eq!(program("/usr/bin/later", &parts), Ok(()));
        assert_eq!(program("/opt/tool/run", &parts), Ok(()));
        // Where this one leads is known only once the missing directory is there.
        assert_eq!(
            program("/opt/tool/../../usr/bin/tool", &parts),
            Err("/opt does not exist".to_owned())
        );
        // A daemon that is not root's trusts its own files too, and nobody else's.
        let own = [("/", 0, 0o755, ""), ("f/tool", 1000, 0o755, "")];
        assert_eq!(program_of(1000, "/tool", &own), Ok(()));
        assert!(program_of(1001, "/tool", &own).is_err());
    }

    #[test]
    fn a_program_another_account_can_replace_is_refused_with_the_component() {
        let cases: [(&[Part], &str); 7] = [
            (
                &[("f/opt/tool", 1000, 0o755, "")],
                "/opt/tool is owned by uid 1000, not root",
            ),
            (
                &[("f/opt/tool", 0, 0o775, "")],
                "/opt/tool is writable by group or others (mode 0775)",
            ),
            (
                &[("/opt/tool", 1000, 0o777, "/usr/tool")],
                "/opt/tool is owned by uid 1000, not root",
            ),
            // The link is root's, what it leads through is not.
            (
                &[
                    ("/opt/tool", 0, 0o777, "/srv/me/tool"),
                    ("/srv", 0, 0o755, ""),
                    ("/srv/me", 1000, 0o755, ""),
                ],
                "/srv/me is owned by uid 1000, not root",
            ),
            // Neither the path as written nor the final one names the directory of the second link.
            (
                &[
                    ("/opt/tool", 0, 0o777, "/srv/link"),
                    ("/srv", 0, 0o777, ""),
                    ("/srv/link", 0, 0o777, "/opt/real"),
                    ("f/opt/real", 0, 0o755, ""),
                ],
                "/srv is writable by group or others (mode 0777)",
            ),
            // Not there, but another account can put it there.
            (
                &[
                    ("/opt/tool", 0, 0o777, "/srv/tool"),
                    ("/srv", 0, 0o1777, ""),
                ],
                "/srv is writable by group or others (mode 1777)",
            ),
            (
                &[("/opt/tool", 0, 0o777, "tool")],
                "/opt/tool: too many symbolic links",
            ),
        ];
        for (parts, why) in cases {
            let mut all = vec![("/", 0, 0o755, ""), ("/opt", 0, 0o755, "")];
            all.extend(parts);
            assert_eq!(program("/opt/tool", &all), Err(why.to_owned()));
        }
    }

    #[test]
    fn a_link_is_seen_itself_and_not_as_what_it_leads_to() {
        let dir = std::env::temp_dir().join(format!("paseka-priv-look-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("directory");
        let link = dir.join("link");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink("some/where", &link).expect("symlink");
        let uid = fs::symlink_metadata(&link).expect("link").uid();
        let found = look(&link).expect("looks");
        assert_eq!(found, Component::Link(uid, "some/where".into()));
        let Component::Other(st) = look(&dir).expect("looks") else {
            panic!("a directory is no link");
        };
        assert!(st.dir && !st.regular);
        fs::remove_dir_all(&dir).expect("removed");
    }

    #[test]
    fn a_program_is_an_executable_regular_file() {
        let parts = [
            ("/", 0, 0o755, ""),
            ("/etc", 0, 0o755, ""),
            ("f/etc/hosts", 0, 0o644, ""),
            ("f/etc/run", 0, 0o755, ""),
        ];
        for (path, why) in [
            ("/etc", "/etc is not a regular file"),
            ("/etc/..", "/ is not a regular file"),
            ("/etc/hosts", "/etc/hosts is not executable"),
            ("/etc/run/x", "/etc/run is not a directory"),
        ] {
            assert_eq!(program(path, &parts), Err(why.to_owned()));
        }
    }

    fn with_cmd(body: &str) -> String {
        format!("allowed_uids = [1]\n[[command]]\n{body}\n")
    }

    #[test]
    fn parses_the_subset() {
        let p = parse(GOOD).expect("parses");
        assert_eq!(p.allowed_uids, [1000, 1001]);
        assert_eq!(p.commands[0].argv, ["/bin/echo", "a\tb"]);
        assert_eq!(p.commands[0].timeout_s, DEFAULT_TIMEOUT_S);
        assert_eq!(p.commands[0].max_output_bytes, DEFAULT_MAX_OUTPUT);
        assert_eq!(p.commands[1].arg, ["a.service", "b.service"]);
        assert_eq!(p.commands[1].timeout_s, 5);
        assert_eq!(p.commands[1].max_output_bytes, 100);
        let stdout: Vec<Stdout> = p.commands.iter().map(|c| c.stdout).collect();
        assert_eq!(stdout, [Stdout::Capture, Stdout::Capture, Stdout::Caller]);
        let explicit = parse(&with_cmd(
            "id = \"a\"\nargv = [\"/a\"]\nstdout = \"capture\"",
        ));
        assert_eq!(
            explicit.expect("parses").commands[0].stdout,
            Stdout::Capture
        );
    }

    #[test]
    fn resolves_ids_and_arguments() {
        let p = parse(GOOD).expect("parses");
        let (_, argv) = p.resolve("echo", &[]).expect("echo");
        assert_eq!(argv, ["/bin/echo", "a\tb"]);
        let (_, argv) = p.resolve("status", &["b.service".into()]).expect("status");
        assert_eq!(argv, ["/usr/bin/systemctl", "is-active", "b.service"]);
        assert_eq!(p.resolve("nope", &[]).err(), Some(Refusal::UnknownCommand));
        // An argument to a command without one, a missing, an unlisted and an extra argument.
        assert_eq!(
            p.resolve("echo", &["x".into()]).err(),
            Some(Refusal::BadArgument)
        );
        assert_eq!(p.resolve("status", &[]).err(), Some(Refusal::BadArgument));
        assert_eq!(
            p.resolve("status", &["c.service".into()]).err(),
            Some(Refusal::BadArgument)
        );
        assert_eq!(
            p.resolve("status", &["a.service".into(), "b.service".into()])
                .err(),
            Some(Refusal::BadArgument)
        );
        assert_eq!(
            p.resolve("status", &["a.service; reboot".into()]).err(),
            Some(Refusal::BadArgument)
        );
    }

    #[test]
    fn refuses_bad_policies() {
        assert!(err("[[command]]\nid = \"a\"\nargv = [\"/a\"]\n").contains("allowed_uids"));
        assert!(
            err("allowed_uids = []\n[[command]]\nid = \"a\"\nargv = [\"/a\"]").contains("empty")
        );
        assert!(err("allowed_uids = [1]\n").contains("no [[command]]"));
        assert!(err("allowed_uids = [1]\nfoo = 1\n").contains("unknown key"));
        assert!(err("allowed_uids = [1]\n[cmd]\n").contains("[[command]]"));
        assert!(err(&with_cmd("id = \"a\"\nargv = [\"bin/a\"]")).contains("absolute"));
        assert!(err(&with_cmd("id = \"a\"\nargv = []")).contains("empty"));
        assert!(err(&with_cmd("id = \"A\"\nargv = [\"/a\"]")).contains("[a-z0-9-]"));
        assert!(err(&with_cmd("argv = [\"/a\"]")).contains("id is missing"));
        assert!(err(&with_cmd("id = \"a\"\nargv = [\"/a\", \"{arg}\"]")).contains("arg lists no"));
        assert!(
            err(&with_cmd("id = \"a\"\nargv = [\"/a\"]\narg = [\"x\"]")).contains("exactly once")
        );
        assert!(
            err(&with_cmd(
                "id = \"a\"\nargv = [\"/a\", \"{arg}\"]\narg = [\"-x\"]"
            ))
            .contains("starts with -")
        );
        assert!(
            err(&with_cmd("id = \"a\"\nargv = [\"/a\", \"<PASEKA_USER>@\"]"))
                .contains("placeholder")
        );
        assert!(err(&with_cmd("id = \"a\"\nargv = [\"/a\"]\ntimeout_s = 0")).contains("range"));
        assert!(
            err(&with_cmd(
                "id = \"a\"\nargv = [\"/a\"]\nmax_output_bytes = 0"
            ))
            .contains("1 to")
        );
        assert!(err(&with_cmd("id = \"a\"\nargv = [\"/a\"]\nshell = 1")).contains("unknown key"));
        assert!(
            err(&with_cmd("id = \"a\"\nargv = [\"/a\"]\ntimeout_s = 1.5"))
                .contains("floats are not supported")
        );
        for bad in ["\"file\"", "\"Caller\"", "1", "[\"caller\"]"] {
            let text = with_cmd(&format!("id = \"a\"\nargv = [\"/a\"]\nstdout = {bad}"));
            assert_eq!(
                parse(&text).expect_err(bad),
                (2, r#"stdout must be "capture" or "caller""#.to_owned())
            );
        }
        assert!(err(&with_cmd("id = \"a\"\nid = \"b\"")).contains("duplicate key"));
        assert!(err(&with_cmd("id = \"a\"\nargv = [\"/a\", 1]")).contains("mixes"));
        assert!(err(&with_cmd("id = \"a\"\nargv = [\"/a\\q\"]")).contains("escape"));
        assert!(err(&with_cmd("id = \"a\"\nargv = [\"/a\"")).contains("unterminated"));
        let twice = format!(
            "{}[[command]]\nid = \"a\"\nargv = [\"/b\"]\n",
            with_cmd("id = \"a\"\nargv = [\"/a\"]")
        );
        assert!(err(&twice).contains("duplicate id"));
        assert!(
            err("allowed_uids = [99999999999]\n[[command]]\nid = \"a\"\nargv = [\"/a\"]")
                .contains("range")
        );
    }

    fn stat(uid: u32, mode: u32, dir: bool) -> Stat {
        Stat {
            uid,
            mode,
            regular: !dir,
            dir,
        }
    }

    #[test]
    fn owner_check() {
        let dir = stat(0, 0o40_755, true);
        assert_eq!(check_owner(&stat(0, 0o100_644, false), &dir, 0), Ok(()));
        assert!(
            check_owner(&stat(1000, 0o100_644, false), &dir, 0)
                .expect_err("not root")
                .contains("owned by uid 1000")
        );
        assert!(
            check_owner(&stat(0, 0o100_664, false), &dir, 0)
                .expect_err("group writable")
                .contains("writable")
        );
        assert!(
            check_owner(&stat(0, 0o100_646, false), &dir, 0)
                .expect_err("other writable")
                .contains("writable")
        );
        assert!(
            check_owner(&stat(0, 0o100_644, false), &stat(1000, 0o40_755, true), 0)
                .expect_err("dir not root")
                .contains("its directory is owned")
        );
        assert!(
            check_owner(&stat(0, 0o100_644, false), &stat(0, 0o41_777, true), 0)
                .expect_err("dir writable")
                .contains("its directory is writable")
        );
        assert!(
            check_owner(&stat(0, 0o40_755, true), &dir, 0)
                .expect_err("a directory")
                .contains("regular")
        );
        // The daemon's own uid is the owner it asks for: a test as a normal user passes.
        assert_eq!(
            check_owner(
                &stat(1000, 0o100_600, false),
                &stat(1000, 0o40_700, true),
                1000
            ),
            Ok(())
        );
    }

    #[test]
    fn only_a_list_of_integers_names_the_uids() {
        assert_eq!(
            parse("allowed_uids = [\"1000\"]\n"),
            Err((1, "allowed_uids must be a list of integers".to_owned()))
        );
    }

    #[test]
    fn a_table_of_another_kind_or_name_is_refused() {
        for header in ["[command]", "[[cmd]]"] {
            let text = format!("allowed_uids = [1]\n{header}\nid = \"a\"\nargv = [\"/a\"]\n");
            assert_eq!(
                parse(&text),
                Err((2, "the only table is [[command]]".to_owned())),
                "{header}"
            );
        }
    }

    #[test]
    fn a_placeholder_is_named_whole_and_other_angle_brackets_pass() {
        let argv = |item: &str| with_cmd(&format!("id = \"a\"\nargv = [\"/a\", \"{item}\"]"));
        assert_eq!(
            err(&argv("x<PASEKA_USER>@")),
            "a: placeholder <PASEKA_USER> left; fill it in"
        );
        for item in ["<b>", "<>", "a < b"] {
            let policy = parse(&argv(item)).expect("parses");
            assert_eq!(policy.commands[0].argv[1], item);
        }
    }

    #[test]
    fn max_output_bytes_goes_up_to_16_mib() {
        let limited = |bytes: usize| {
            parse(&with_cmd(&format!(
                "id = \"a\"\nargv = [\"/a\"]\nmax_output_bytes = {bytes}"
            )))
        };
        let policy = limited(16_777_216).expect("parses");
        assert_eq!(policy.commands[0].max_output_bytes, 16_777_216);
        assert_eq!(
            limited(16_777_217),
            Err((2, "max_output_bytes must be 1 to 16777216".to_owned()))
        );
    }
}
