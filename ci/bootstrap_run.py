"""Test of ``deploy/bootstrap.sh`` on a release directory and a fake GitHub (ADR-0114).

``python3 ci/bootstrap_run.py account|root RELEASE_DIR WORKDIR`` packs RELEASE_DIR into the release
assets with ``ci/release_assets.sh`` and serves them, a source archive of this checkout's
``deploy/`` and the releases listing from a loopback HTTP server that stands for GitHub and its API.

Mode ``account`` runs the script as the current account with a recording ``systemctl`` on PATH, a
scratch HOME and no terminal. It checks ``--user`` and ``--profile system`` refused without root,
a fresh install from the newest release with the script read from a pipe, a piped run from a
directory holding a decoy ``install.sh``, ``paseka.toml.in`` and ``systemd/`` still taking the
tag's source archive, an idempotent second run from ``--release-dir``, a changed bot name rewriting
only ``paseka.toml`` beside its backup, the full profile enabling the rest of the units, reruns
keeping the sections, keys and values the owner added to ``paseka.toml``, a corrupted archive
refused before any write, a repository without a release refused with one line naming
``--release-dir``, an uninstall removing the binaries, the backup script and the units and keeping
the configuration, the token file, the state and a slice
that was there before, and a second uninstall doing nothing.

Mode ``root`` runs the script with ``sudo`` and the real system and user managers, on a throwaway
account it creates: root without ``--user`` refused, then from a pipe with ``--profile system``
the account with its linger on and its manager up, every file of its home its own with the
installer's modes, its user units without the engine's, and the engine's system units with the
drop-in of ``--deny`` and without 40 accepted by ``systemd-analyze verify``; an idempotent rerun;
an uninstall removing the system units, the account install and the linger it turned on while
keeping the account, its home, ``paseka.toml``, the token and the state; a second uninstall doing
nothing.

Every check also requires that no output holds the bot token. Each check's result is one GitHub
annotation; any failed check makes the exit status 1.
"""

from __future__ import annotations

import http.server
import io
import os
import pwd
import subprocess
import sys
import tarfile
import threading
from pathlib import Path
from typing import Callable

from annotations import annotate
from inbox_load import Failure
from install_run import BACKUP, BINS, UNIT_DIR, snapshot

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "deploy/bootstrap.sh"
REPO = "/pasekahq/ulei"
ASSET = "paseka-x86_64-unknown-linux-musl.tar.gz"
TAG = "v0.1.0"
CORRUPT_TAG = "v0.2.0"
TOKEN = "123456789:SyntheticTokenForTheBootstrapTest_x-1"
OWNER = "4242"
MINIMAL = ("paseka-engine.service", "paseka-inbox.service", "paseka-tg.service")
FULL_EXTRA = (
    "paseka-memory.service", "paseka-garden.service", "paseka-connectors.service",
    "paseka-hive-mcp.service", "paseka-uncertain.timer", "paseka-night.timer",
    "paseka-hive-watchdog.timer", "paseka-backup.timer",
)
UNIT_FILES = tuple(sorted(p.name for p in UNIT_DIR.iterdir() if p.is_file()))
PRESENT_SLICE = "hive.slice"
MODES = ("account", "root")
ACCOUNT = "pasekaboot"
SYSTEM_DIR = Path("/etc/systemd/system")
SYSTEM_UNITS = ("paseka-engine.service", "paseka-qb-proxy.socket", "paseka-qb-proxy.service")
DROPIN_DIR = SYSTEM_DIR / "paseka-engine.service.d"
DENY = "-/srv/paseka-synthetic-secret"
CLIENT_DROPINS = tuple(
    f"{unit}.service.d/90-system-engine.conf"
    for unit in ("paseka-inbox", "paseka-tg", "paseka-memory", "paseka-garden", "paseka-night",
                 "paseka-uncertain")
)


class Fake(http.server.BaseHTTPRequestHandler):
    """GitHub's release downloads, source archives and releases listing from ``routes``."""

    routes: dict[str, bytes] = {}
    seen: list[str] = []

    def do_GET(self) -> None:  # noqa: N802 - the handler's name is fixed by http.server
        self.seen.append(self.path)
        body = self.routes.get(self.path)
        if body is None:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_: object) -> None:
        return


def source_archive() -> bytes:
    """The source archive GitHub serves for a tag: this checkout's ``deploy/`` under one
    top-level directory."""
    buffer = io.BytesIO()
    with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
        archive.add(ROOT / "deploy", arcname="paseka-0.1.0/deploy")
    return buffer.getvalue()


def assets(release: Path, work: Path) -> tuple[bytes, bytes]:
    """The archive and its ``.sha256`` line, packed by ``ci/release_assets.sh``."""
    out = work / "assets"
    done = subprocess.run([str(ROOT / "ci/release_assets.sh"), str(release), str(out)],
                          capture_output=True, text=True, check=False, timeout=300)
    if done.returncode != 0:
        raise Failure(f"ci/release_assets.sh exit {done.returncode}: {done.stdout}{done.stderr}")
    return (out / ASSET).read_bytes(), (out / f"{ASSET}.sha256").read_bytes()


class Run:
    """``deploy/bootstrap.sh`` runs under a scratch HOME with a recording ``systemctl``, a temporary
    directory outside HOME and no controlling terminal."""

    def __init__(self, work: Path, base: str) -> None:
        self.work = work
        self.base = base
        self.tools = work / "tools"
        self.tools.mkdir()
        self.log = work / "systemctl.log"
        systemctl = self.tools / "systemctl"
        systemctl.write_text('#!/bin/sh\nprintf \'%s\\n\' "$*" >> "$SYSTEMCTL_LOG"\n', encoding="utf-8")
        systemctl.chmod(0o755)
        self.tmp = work / "tmp"
        self.tmp.mkdir()
        self.runtime = work / "runtime"
        self.runtime.mkdir(mode=0o700)
        self.token_file = work / "token"
        self.token_file.write_text(TOKEN + "\n", encoding="utf-8")

    def calls(self) -> list[str]:
        if not self.log.exists():
            return []
        return self.log.read_text(encoding="utf-8").splitlines()

    def __call__(self, home: Path, args: tuple[str, ...], piped: bool = False,
                 env: dict[str, str] | None = None,
                 cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
        environ = {
            "HOME": str(home), "PATH": f"{self.tools}:{os.environ['PATH']}", "LANG": "C.UTF-8",
            "TMPDIR": str(self.tmp), "XDG_RUNTIME_DIR": str(self.runtime),
            "PASEKA_GITHUB": self.base, "PASEKA_GITHUB_API": self.base,
            "SYSTEMCTL_LOG": str(self.log),
        }
        environ.update(env or {})
        if piped:
            if cwd is None:
                cwd = self.work / "cwd"
                cwd.mkdir(exist_ok=True)
            with SCRIPT.open("rb") as script:
                done = subprocess.run(["sh", "-s", "--", *args], stdin=script, cwd=cwd,
                                      env=environ, capture_output=True, check=False,
                                      timeout=300, start_new_session=True)
        else:
            done = subprocess.run(["sh", str(SCRIPT), *args], stdin=subprocess.DEVNULL, cwd=ROOT,
                                  env=environ, capture_output=True, check=False, timeout=300,
                                  start_new_session=True)
        result = decoded(done)
        leftover = sorted(p.name for p in self.tmp.iterdir())
        if leftover:
            raise Failure(f"the run left {leftover} in its temporary directory")
        return result


def decoded(done: subprocess.CompletedProcess[bytes]) -> subprocess.CompletedProcess[str]:
    """``done`` with its output as text; a Failure when the output holds the bot token."""
    result = subprocess.CompletedProcess(done.args, done.returncode,
                                         done.stdout.decode("utf-8", "replace"),
                                         done.stderr.decode("utf-8", "replace"))
    if TOKEN.split(":")[1] in result.stdout + result.stderr:
        raise Failure("the output holds the bot token")
    return result


def check(title: str, body: Callable[[], str]) -> bool:
    try:
        message = body()
    except (Failure, OSError, subprocess.SubprocessError) as e:
        annotate("error", title, str(e))
        return False
    annotate("notice", title, message)
    return True


def ok(done: subprocess.CompletedProcess[str]) -> None:
    if done.returncode != 0:
        raise Failure(f"exit {done.returncode}: {done.stderr.strip()} (stdout: {done.stdout[-1500:]})")


def refused(done: subprocess.CompletedProcess[str], *words: str) -> str:
    """The one stderr line of a run that exits 1, holding ``words``."""
    lines = done.stderr.strip().splitlines()
    if done.returncode != 1 or len(lines) != 1 or not all(w in lines[0] for w in words):
        raise Failure(f"want exit 1 with one stderr line naming {words}, got exit "
                      f"{done.returncode}: {done.stderr!r}")
    return lines[0]


def mode(path: Path) -> int:
    return path.stat().st_mode & 0o7777


def changed(before: dict, after: dict) -> list[str]:
    return sorted(k for k in before.keys() | after.keys() if before.get(k) != after.get(k))


RELEASES = f'[{{"tag_name": "{TAG}", "prerelease": true}}]'.encode()


def serve(release: Path, work: Path) -> tuple[http.server.ThreadingHTTPServer, str]:
    """The fake GitHub with the assets of ``release`` and this checkout's source archive."""
    archive, line = assets(release, work)
    corrupt = bytearray(archive)
    corrupt[len(corrupt) // 2] ^= 0xFF
    Fake.routes = {
        f"/repos{REPO}/releases?per_page=1": RELEASES,
        f"{REPO}/releases/download/{TAG}/{ASSET}": archive,
        f"{REPO}/releases/download/{TAG}/{ASSET}.sha256": line,
        f"{REPO}/releases/download/{CORRUPT_TAG}/{ASSET}": bytes(corrupt),
        f"{REPO}/releases/download/{CORRUPT_TAG}/{ASSET}.sha256": line,
        f"{REPO}/archive/refs/tags/{TAG}.tar.gz": source_archive(),
    }
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Fake)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server, f"http://127.0.0.1:{server.server_address[1]}"


def run(release: Path, work: Path) -> bool:
    work.mkdir(parents=True, exist_ok=True)
    server, base = serve(release, work)
    bootstrap = Run(work, base)
    home = work / "home"
    unitdir = home / ".config/systemd/user"
    confdir = home / ".config/paseka"
    toml = confdir / "paseka.toml"
    token = confdir / "telegram.token"
    statedir = home / ".local/state/paseka"
    bindir = home / ".local/bin"
    answers = ("--lang", "en", "--token-file", str(bootstrap.token_file), "--owner-id", OWNER)

    def config_lines() -> set[str]:
        return set(toml.read_text(encoding="utf-8").splitlines())

    def new_calls(before: int) -> list[str]:
        return bootstrap.calls()[before:]

    def fresh() -> str:
        unitdir.mkdir(parents=True)
        (unitdir / PRESENT_SLICE).write_bytes((UNIT_DIR / PRESENT_SLICE).read_bytes())
        done = bootstrap(home, answers, piped=True)
        ok(done)
        for bin_name in (*BINS, BACKUP):
            if mode(bindir / bin_name) != 0o755:
                raise Failure(f"{bin_name} has mode {mode(bindir / bin_name):o}")
        for unit in UNIT_FILES:
            if mode(unitdir / unit) != 0o644:
                raise Failure(f"{unit} is missing or has another mode than 0644")
        if not (bindir / "paseka-install.record").is_file():
            raise Failure("no install record")
        for path in (toml, token):
            if mode(path) != 0o600:
                raise Failure(f"{path} has mode {mode(path):o}, not 600")
        if token.read_text(encoding="utf-8") != TOKEN + "\n":
            raise Failure("the token file does not hold the token")
        lines = config_lines()
        want = {'bot_name = "Buzz"', f'owner_ids = "{OWNER}"', f'token_file = "{token}"',
                f'owner_session = "agent:main:telegram:dm:{OWNER}"',
                f'root = "{statedir}/inbox"', f'socket = "{bootstrap.runtime}/paseka/inbox.sock"'}
        if not want <= lines:
            raise Failure(f"paseka.toml lacks {sorted(want - lines)}")
        if "[memory]" in lines or any("@" in x for x in lines if not x.startswith("#")):
            raise Failure("paseka.toml of the minimal profile has [memory] or a placeholder")
        for path in (statedir / "engine/brain/SOUL.md", statedir / "inbox/ENABLED"):
            if not path.is_file():
                raise Failure(f"no {path}")
        want_calls = ["--user daemon-reload", "--user enable --now " + " ".join(MINIMAL)]
        if bootstrap.calls() != want_calls:
            raise Failure(f"systemctl calls {bootstrap.calls()}, want {want_calls}")
        source = f"{REPO}/archive/refs/tags/{TAG}.tar.gz"
        if f"/repos{REPO}/releases?per_page=1" not in Fake.seen or source not in Fake.seen:
            raise Failure(f"the fake GitHub saw {Fake.seen}")
        if f"checked {ASSET} of {TAG} against its .sha256" not in done.stdout:
            raise Failure("the output does not say the archive was checked")
        return (f"from a pipe, newest release {TAG} and deploy/ from its source archive: "
                f"{len(BINS)} binaries and {BACKUP} 0755, {len(UNIT_FILES)} units 0644, paseka.toml and the "
                f"token file 0600 with bot Buzz and owner {OWNER}; systemctl: {want_calls}")

    def without_root() -> str:
        empty = work / "home-refused"
        empty.mkdir()
        messages = []
        for args in (("--user", ACCOUNT, *answers), ("--profile", "system", *answers)):
            done = bootstrap(empty, args)
            messages.append(refused(done, "account", args[0], "root"))
        if any(empty.iterdir()) or bootstrap.calls():
            raise Failure("a refused run wrote into HOME or called systemctl")
        return f"without root: {messages}"

    def decoy() -> str:
        decoy_home, cwd = work / "home-decoy", work / "decoy"
        decoy_home.mkdir()
        (cwd / "systemd").mkdir(parents=True)
        marker = work / "decoy-ran"
        (cwd / "install.sh").write_text(f"#!/bin/sh\ntouch {marker}\nexit 1\n", encoding="utf-8")
        (cwd / "paseka.toml.in").write_text("decoy = @BROKEN@\n", encoding="utf-8")
        source = f"{REPO}/archive/refs/tags/{TAG}.tar.gz"
        fetched = Fake.seen.count(source)
        ok(bootstrap(decoy_home, answers, piped=True, cwd=cwd))
        if marker.exists():
            raise Failure("the piped run ran the decoy install.sh of its current directory")
        if Fake.seen.count(source) != fetched + 1:
            raise Failure("the piped run did not fetch the tag's source archive")
        lines = set((decoy_home / ".config/paseka/paseka.toml").read_text(encoding="utf-8").splitlines())
        if "decoy = " in "\n".join(lines) or 'bot_name = "Buzz"' not in lines:
            raise Failure("paseka.toml is not the source archive's template")
        return ("from a pipe in a directory holding a decoy install.sh, paseka.toml.in and "
                "systemd/: the tag's source archive fetched, the decoy never run")

    def owner_kept() -> str:
        text = toml.read_text(encoding="utf-8")
        if "deliver = true\n" not in text or f'owner_ids = "{OWNER}"\n' not in text:
            raise Failure("paseka.toml lacks deliver = true or owner_ids")
        edited = text.replace("deliver = true\n", "deliver = false\n").replace(
            f'owner_ids = "{OWNER}"\n', f'owner_ids = "{OWNER}"\npoll_timeout = 30\n')
        edited += '\n[connectors]\nenabled = ["test"]\n'
        toml.write_text(edited, encoding="utf-8")
        before, calls = snapshot(home), len(bootstrap.calls())
        done = bootstrap(home, ("--release-dir", str(release)))
        ok(done)
        if "nothing changed" not in done.stdout or new_calls(calls) or changed(before, snapshot(home)):
            raise Failure(f"a rerun without answers changed {changed(before, snapshot(home))}, "
                          f"called {new_calls(calls)}: {done.stdout[-800:]}")
        backups = set(confdir.glob("paseka.toml.bak.*"))
        done = bootstrap(home, ("--release-dir", str(release), "--owner-id", "4343"))
        ok(done)
        lines = config_lines()
        want = {'owner_ids = "4343"', 'owner_session = "agent:main:telegram:dm:4343"',
                "deliver = false", "poll_timeout = 30", "[connectors]", 'enabled = ["test"]',
                "[memory]", 'bot_name = "Ботик"'}
        if not want <= lines or f'owner_ids = "{OWNER}"' in lines:
            raise Failure(f"paseka.toml lacks {sorted(want - lines)} or keeps the old owner id")
        made = sorted(set(confdir.glob("paseka.toml.bak.*")) - backups)
        if len(made) != 1 or made[0].read_text(encoding="utf-8") != edited:
            raise Failure(f"want one new backup with the owner's file, got {made}")
        services = [u for u in (*MINIMAL, *FULL_EXTRA) if u.endswith(".service")]
        restart = ["--user restart " + " ".join(services)]
        if new_calls(calls) != restart:
            raise Failure(f"systemctl calls {new_calls(calls)}, want {restart}")
        return ("[connectors], telegram.poll_timeout and inbox.deliver = false of the owner kept by a "
                "rerun without answers (nothing changed) and by one with another owner id, which "
                f"rewrites only owner_ids and owner_session; {restart}")

    def again() -> str:
        before, calls = snapshot(home), len(bootstrap.calls())
        done = bootstrap(home, ("--release-dir", str(release), *answers))
        ok(done)
        if "nothing changed" not in done.stdout:
            raise Failure(f"the output does not say nothing changed: {done.stdout[-800:]}")
        if new_calls(calls) or changed(before, snapshot(home)):
            raise Failure(f"calls {new_calls(calls)}, changed {changed(before, snapshot(home))}")
        return "--release-dir with the same answers: no file written, no systemctl call, says so"

    def renamed() -> str:
        before, calls = snapshot(home), len(bootstrap.calls())
        previous = toml.read_bytes()
        done = bootstrap(home, ("--tag", TAG, "--lang", "ru", "--bot-name", "Ботик",
                                "--token-file", str(bootstrap.token_file), "--owner-id", OWNER))
        ok(done)
        backups = sorted(confdir.glob("paseka.toml.bak.*"))
        if len(backups) != 1 or backups[0].read_bytes() != previous or mode(backups[0]) != 0o600:
            raise Failure(f"want one backup of mode 0600 with the previous bytes, got {backups}")
        rel = str(backups[0].relative_to(home))
        diff = changed(before, snapshot(home))
        if diff != sorted([str(toml.relative_to(home)), rel]):
            raise Failure(f"the run changed {diff}")
        if 'bot_name = "Ботик"' not in config_lines():
            raise Failure("paseka.toml does not name the bot Ботик")
        want = ["--user restart " + " ".join(MINIMAL)]
        if new_calls(calls) != want:
            raise Failure(f"systemctl calls {new_calls(calls)}, want {want}")
        return f"--tag {TAG}, bot Ботик: only paseka.toml rewritten, the previous kept as {rel}; {want}"

    def full() -> str:
        calls = len(bootstrap.calls())
        done = bootstrap(home, ("--release-dir", str(release), "--profile", "full"))
        ok(done)
        lines = config_lines()
        if not {"[memory]", "[garden]", 'bot_name = "Ботик"', f'owner_ids = "{OWNER}"'} <= lines:
            raise Failure("paseka.toml of the full profile lacks [memory], [garden] or the answers")
        want = ["--user enable --now " + " ".join(FULL_EXTRA), "--user restart " + " ".join(MINIMAL)]
        if new_calls(calls) != want:
            raise Failure(f"systemctl calls {new_calls(calls)}, want {want}")
        return f"--profile full without answers keeps them and adds [memory] and [garden]; {want}"

    def corrupted() -> str:
        before, calls = snapshot(home), len(bootstrap.calls())
        done = bootstrap(home, ("--tag", CORRUPT_TAG, *answers))
        message = refused(done, "download", ASSET, ".sha256")
        if new_calls(calls) or changed(before, snapshot(home)):
            raise Failure(f"calls {new_calls(calls)}, changed {changed(before, snapshot(home))}")
        return f"{CORRUPT_TAG}: {message!r}; no file written, no systemctl call"

    def no_release() -> str:
        empty = work / "home-empty"
        empty.mkdir()
        calls = len(bootstrap.calls())
        Fake.routes[f"/repos{REPO}/releases?per_page=1"] = b"[]"
        try:
            done = bootstrap(empty, ("--github-api", base, *answers),
                             env={"PASEKA_GITHUB_API": "http://127.0.0.1:9"})
        finally:
            Fake.routes[f"/repos{REPO}/releases?per_page=1"] = RELEASES
        message = refused(done, "release", "--release-dir")
        if any(empty.iterdir()) or new_calls(calls):
            raise Failure("the refused run wrote into HOME or called systemctl")
        return f"an empty releases listing: {message!r}"

    def uninstall() -> str:
        calls = len(bootstrap.calls())
        done = bootstrap(home, ("--uninstall",))
        ok(done)
        want = ["--user disable --now " + " ".join((*MINIMAL, *FULL_EXTRA)), "--user daemon-reload"]
        if new_calls(calls) != want:
            raise Failure(f"systemctl calls {new_calls(calls)}, want {want}")
        left = [b for b in (*BINS, BACKUP) if (bindir / b).exists()]
        left += [u for u in UNIT_FILES if u != PRESENT_SLICE and (unitdir / u).exists()]
        for path in (bindir / "paseka-install.record", confdir / "bootstrap.record"):
            if path.exists():
                left.append(str(path))
        if left:
            raise Failure(f"the uninstall left {left}")
        if not (unitdir / PRESENT_SLICE).is_file():
            raise Failure(f"the uninstall removed {PRESENT_SLICE}, which was there before")
        for path in (toml, token, statedir):
            if not path.exists() or f"kept {path}" not in done.stdout:
                raise Failure(f"{path} is not kept and named")
        return (f"{want}; binaries, units and both records removed; {PRESENT_SLICE} of before, "
                "paseka.toml, the token file and the state directory kept and named")

    def uninstall_again() -> str:
        before, calls = snapshot(home), len(bootstrap.calls())
        done = bootstrap(home, ("--uninstall",))
        ok(done)
        if "nothing to uninstall" not in done.stdout:
            raise Failure(f"the output does not say so: {done.stdout}")
        if new_calls(calls) or changed(before, snapshot(home)):
            raise Failure("the second uninstall called systemctl or changed a file")
        return "a second uninstall says there is nothing to uninstall and changes nothing"

    try:
        results = [
            check("bootstrap without root", without_root),
            check("bootstrap fresh install", fresh),
            check("bootstrap piped beside decoys", decoy),
            check("bootstrap idempotent", again),
            check("bootstrap changed bot name", renamed),
            check("bootstrap full profile", full),
            check("bootstrap keeps the owner's paseka.toml", owner_kept),
            check("bootstrap corrupted asset", corrupted),
            check("bootstrap no release", no_release),
            check("bootstrap uninstall", uninstall),
            check("bootstrap uninstall again", uninstall_again),
        ]
    finally:
        server.shutdown()
    return all(results)


def sudo(*command: str, stdin: bytes | None = None,
         cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    """``command`` as root, without a terminal; a Failure when its output holds the bot token."""
    return decoded(subprocess.run(["sudo", "-n", *command], input=stdin, cwd=cwd,
                                  capture_output=True, check=False, timeout=300,
                                  start_new_session=True))


def entries(*paths: str) -> dict[str, str]:
    """Every entry under ``paths``, read as root, by path: owner uid, mode, type, size and mtime."""
    done = sudo("find", *paths, "-mindepth", "1", "-printf", "%p %U %m %y %s %T@\n")
    if done.returncode != 0:
        raise Failure(f"sudo find {paths}: exit {done.returncode} {done.stderr.strip()}")
    return dict(line.split(" ", 1) for line in done.stdout.splitlines())


def run_root(release: Path, work: Path) -> bool:
    work.mkdir(parents=True, exist_ok=True)
    try:
        pwd.getpwnam(ACCOUNT)
    except KeyError:
        pass
    else:
        raise Failure(f"the account {ACCOUNT} exists before the test")
    server, base = serve(release, work)
    token_file = work / "token"
    token_file.write_text(TOKEN + "\n", encoding="utf-8")
    cwd = work / "cwd"
    cwd.mkdir()
    rrecord = Path(f"/var/lib/paseka/bootstrap.{ACCOUNT}.record")
    linger = Path(f"/var/lib/systemd/linger/{ACCOUNT}")
    github = ("--github", base, "--github-api", base)
    found: dict[str, str] = {}

    def account() -> tuple[int, Path]:
        entry = pwd.getpwnam(ACCOUNT)
        return entry.pw_uid, Path(entry.pw_dir)

    def installed_files() -> dict[str, str]:
        """The installer's files and links, without directories, whose mtime install.sh's
        temporary files change."""
        _, home = account()
        system = [str(SYSTEM_DIR / u) for u in SYSTEM_UNITS if (SYSTEM_DIR / u).exists()]
        listed = entries(f"{home}/.local/bin", f"{home}/.config", "/var/lib/paseka",
                         *([str(DROPIN_DIR)] if DROPIN_DIR.exists() else []))
        listed = {k: v for k, v in listed.items() if v.split()[2] != "d"}
        listed.update({path: str((Path(path).stat().st_mtime_ns, Path(path).stat().st_size))
                       for path in system})
        return listed

    def no_user() -> str:
        done = sudo("sh", str(SCRIPT), "--tag", TAG, *github, "--lang", "en", "--token-file",
                    str(token_file), "--owner-id", OWNER)
        message = refused(done, "account", "--user")
        try:
            pwd.getpwnam(ACCOUNT)
        except KeyError:
            return f"root without --user: {message!r}"
        raise Failure("the refused run created the account")

    def system() -> str:
        done = sudo("sh", "-s", "--", "--user", ACCOUNT, "--profile", "system", "--deny", DENY,
                    *github, "--lang", "en", "--token-file", str(token_file), "--owner-id", OWNER,
                    stdin=SCRIPT.read_bytes(), cwd=cwd)
        ok(done)
        uid, home = account()
        if not home.is_dir() or not linger.exists():
            raise Failure(f"no home {home} or linger off")
        active = subprocess.run(["systemctl", "is-active", f"user@{uid}.service"],
                                capture_output=True, text=True, check=False, timeout=30)
        if active.stdout.strip() != "active":
            raise Failure(f"user@{uid}.service is {active.stdout.strip()}")
        listed = entries(str(home))
        foreign = sorted(p for p, v in listed.items() if v.split()[0] != str(uid))
        if foreign:
            raise Failure(f"not owned by {ACCOUNT}: {foreign[:5]}")
        modes = {f"{home}/.local/bin/{b}": "755" for b in (*BINS, BACKUP)}
        modes.update({f"{home}/.config/systemd/user/{u}": "644" for u in UNIT_FILES})
        modes.update({f"{home}/.config/systemd/user/{d}": "644" for d in CLIENT_DROPINS})
        modes[f"{home}/.config/systemd/user/paseka-engine.service.d/90-system-unit.conf"] = "644"
        modes[f"{home}/.config/paseka/paseka.toml"] = "600"
        modes[f"{home}/.config/paseka/telegram.token"] = "600"
        wrong = sorted(p for p, m in modes.items() if listed.get(p, "- -").split()[1] != m)
        if wrong:
            raise Failure(f"missing or of another mode than the installer's: {wrong[:5]}")
        units = subprocess.run(
            ["sudo", "-n", "runuser", "-u", ACCOUNT, "--", "env", f"XDG_RUNTIME_DIR=/run/user/{uid}",
             "systemctl", "--user", "is-enabled", *MINIMAL],
            capture_output=True, text=True, check=False, timeout=30,
        ).stdout.split()
        if units != ["disabled", "enabled", "enabled"]:
            raise Failure(f"systemctl --user is-enabled {MINIMAL}: {units}")
        dropins = sorted(p.name for p in DROPIN_DIR.iterdir())
        if not all((SYSTEM_DIR / u).is_file() for u in SYSTEM_UNITS) or \
                dropins != ["10-host.conf", "20-home-allowlist.conf"]:
            raise Failure(f"system units {SYSTEM_UNITS} not all in place, drop-ins {dropins}")
        verified = sudo("systemd-analyze", "verify", str(SYSTEM_DIR / "paseka-engine.service"),
                        str(SYSTEM_DIR / "paseka-qb-proxy.service"))
        named = [x for x in (verified.stdout + verified.stderr).splitlines() if "paseka-" in x]
        if verified.returncode != 0 or named:
            raise Failure(f"systemd-analyze verify: exit {verified.returncode}: {named}")
        enabled = subprocess.run(["systemctl", "is-enabled", "paseka-engine.service"],
                                 capture_output=True, text=True, check=False, timeout=30)
        if enabled.stdout.strip() != "enabled":
            raise Failure(f"the system paseka-engine.service is {enabled.stdout.strip()}")
        found.update(installed_files())
        return (f"from a pipe, --profile system: {ACCOUNT} uid {uid} with home {home}, linger on, "
                f"user@{uid}.service active, {len(listed)} entries of the home its own, binaries "
                "0755, units and drop-ins 0644, paseka.toml and the token 0600; user units "
                f"{dict(zip(MINIMAL, units))}; system units with drop-ins {dropins} accepted by "
                "systemd-analyze verify, paseka-engine.service enabled")

    def again() -> str:
        done = sudo("sh", str(SCRIPT), "--user", ACCOUNT, "--release-dir", str(release))
        ok(done)
        for line in ("nothing changed in /etc/systemd/system", "nothing changed: ",
                     "systemctl as root: no call"):
            if line not in done.stdout:
                raise Failure(f"the rerun does not say {line!r}: {done.stdout[-1500:]}")
        after = installed_files()
        diff = sorted(k for k in found.keys() | after.keys() if found.get(k) != after.get(k))
        if diff:
            raise Failure(f"the rerun changed {diff[:5]}")
        return "a rerun without answers from --release-dir: no file written, no systemctl call, says so"

    def uninstall() -> str:
        uid, home = account()
        done = sudo("sh", str(SCRIPT), "--user", ACCOUNT, "--uninstall")
        ok(done)
        left = [str(SYSTEM_DIR / u) for u in SYSTEM_UNITS if (SYSTEM_DIR / u).exists()]
        left += [str(p) for p in (DROPIN_DIR, linger, rrecord) if p.exists()]
        listed = entries(str(home))
        left += sorted(p for p in listed if p.startswith(f"{home}/.local/bin/paseka") or (
            p.startswith(f"{home}/.config/systemd/user/paseka") and listed[p].split()[2] == "f"))
        if left:
            raise Failure(f"the uninstall left {left[:5]}")
        keep = (f"{home}/.config/paseka/paseka.toml", f"{home}/.config/paseka/telegram.token",
                f"{home}/.local/state/paseka")
        for path in keep:
            if path not in listed or f"kept {path}" not in done.stdout:
                raise Failure(f"{path} is not kept and named")
        named = f"kept the account {ACCOUNT} and its home {home}"
        if named not in done.stdout or "turned linger off" not in done.stdout:
            raise Failure(f"the output lacks {named!r} or the linger: {done.stdout[-1500:]}")
        if account() != (uid, home) or not home.is_dir():
            raise Failure("the uninstall changed the account or its home")
        return ("system units, drop-ins, the account install, the root record and the linger it "
                "turned on removed; the account, its home, paseka.toml, the token and the state "
                "kept and named")

    def uninstall_again() -> str:
        _, home = account()
        before = entries(str(home))
        done = sudo("sh", str(SCRIPT), "--user", ACCOUNT, "--uninstall")
        ok(done)
        if "nothing to uninstall" not in done.stdout or entries(str(home)) != before:
            raise Failure(f"the second uninstall changed the home or does not say so: {done.stdout}")
        return "a second uninstall says there is nothing to uninstall and changes nothing"

    try:
        results = [check("bootstrap as root without --user", no_user)]
        if check("bootstrap as root, profile system", system):
            results += [
                check("bootstrap as root, idempotent", again),
                check("bootstrap as root, uninstall", uninstall),
                check("bootstrap as root, uninstall again", uninstall_again),
            ]
        else:
            results.append(False)
    finally:
        if rrecord.exists():
            sudo("sh", str(SCRIPT), "--user", ACCOUNT, "--uninstall")
        server.shutdown()
    return all(results)


def main(argv: list[str]) -> int:
    if len(argv) != 3 or argv[0] not in MODES:
        print("usage: bootstrap_run.py account|root RELEASE_DIR WORKDIR", file=sys.stderr)
        return 2
    test = run if argv[0] == "account" else run_root
    try:
        return 0 if test(Path(argv[1]).resolve(), Path(argv[2]).resolve()) else 1
    except Failure as e:
        annotate("error", f"bootstrap {argv[0]} setup", str(e))
        return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
