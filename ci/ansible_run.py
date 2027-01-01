#!/usr/bin/env python3
"""Stdlib test of the host hardening playbook `deploy/ansible/hardening.yml` (ADR-0162) on one
distribution image in a systemd container, driven over real ssh like an owner's first run.

`client DIR` builds the pinned OpenSSH release (the role's defaults) into DIR: the controller's
ssh and ssh-keygen, OpenSSH 10.6 or newer as the role requires of the owner's computer.

`run --image IMAGE --openssh DIR --ansible BIN --api BIN [--backport yes|no]`, in order, each a
check:
  refused   the role stops before any change (changed=0) with its own line for a controller ssh
            older than 10.6, a classic probe key, root as the admin account, an account
            without sudo, one with sudo for one command only and one that sudo asks for a
            password it does not have; an account with a password passes that check;
  lockout   a probe login that sshd refuses (the controller's private key does not match the
            .pub beside it) stops the run before the live sshd changes: no drop-in, no probe
            sshd left, and the classic login still works;
  first     the default run (probe through the current connection) over a classic key: the
            backport built (or not, on a distribution with OpenSSH 10.6), sshd switched;
  crash     systemd's merged config holds the role's drop-in, CrashReboot=yes before systemd 256
            and CrashAction=reboot from 256, and PID 1 logged no warning about it;
  toolchain the build packages the role installed for the backport are gone again, and those on
            the host before it (zlib1g-dev and its libc6-dev from the image) stay, still marked
            manual;
  pq        the post-quantum login works with ML-KEM and ML-DSA negotiated; a classic key
            exchange, sntrup761, a classic host key type, a classic user key, root, password and
            keyboard-interactive, and the runner's own older ssh are each refused; sshd -T shows
            exactly the hybrid lists, WarnWeakCrypto, no root and no passwords; ssh.socket
            masked; the firewall passes ssh and the listed port and drops another, its unit
            enabled and active; fail2ban's sshd jail runs; unattended-upgrades is on and its dry
            run passes;
  idempotent a second run over the post-quantum key changes nothing;
  dashboard the public dashboard on synthetic data: a run with paseka_hardening_dashboard_public
            for <box address with dashes>.sslip.io (Caddy's own CA instead of ACME, which cannot
            reach the box) opens 80 and 443 and runs Caddy; paseka-api (the build of this
            checkout, --api) on 127.0.0.1:8760 with api.url that address prints a https sign-in
            link; from the runner, by sslip.io's DNS, HTTP redirects to HTTPS, the page loads over
            verified TLS, the API refuses without a session, the link's token gives a session
            cookie (HttpOnly, Secure, SameSite=Strict, 30 days) that the API accepts, and the
            token works only once; a rerun changes nothing; a run without the option stops Caddy
            and closes 443;
  upgrade   a reinstall of openssh-server, which runs its maintainer scripts as an upgrade from
            the installed version does (deb-systemd-helper's unmask and enable of ssh.socket, a
            daemon-reload, a restart), leaves ssh.socket masked, inactive and with the same links,
            and ssh.service on the role's sshd with the post-quantum login working;
  stray     an sshd that systemd does not track holds the ssh port (what a restart of
            ssh.service by needrestart in the middle of a run left on a fresh Ubuntu VPS): the
            next run ends it, and ssh.service binds the port again;
  jump      a changed sshd setting on a host that only a jump host reaches (a second box of the
            image; the host's name resolves only there): the probe and the login after the switch
            both go through it, so the run finishes without a rollback, and the login is a new one
            although the connection's options name a control socket;
  manual    a changed sshd setting with the manual probe: the run waits until a login on the
            probe port (opened in the firewall for it) comes, then switches; a rerun changes
            nothing;
  ban       repeated logins of an unknown account get the runner's address banned by fail2ban
            through nftables;
  reloads   after every run above: no reload or reexecution of systemd while ssh.service had a
            main process, other than by dpkg's maintainer scripts: the role's margin around the
            reload that froze PID 1 of systemd 255, one that made sshd.service, a name
            cloud-init's units had loaded, an alias of the running ssh.service. Every systemctl
            call in the box goes through a tracer bind-mounted over systemctl that logs the
            caller's PID, ssh.service's main PID at the call and whether dpkg runs it; a
            reloading verb and every reload PID 1 logs with its client's PID are judged by
            that. The first run's sshd switch must show up as reloads with ssh.service
            stopped, and at the end a daemon-reload under the running ssh.service must be caught.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

from annotations import annotate

ROOT = Path(__file__).resolve().parent.parent
PLAYBOOK = ROOT / "deploy/ansible/hardening.yml"
DEFAULTS = ROOT / "deploy/ansible/roles/paseka_hardening/defaults/main.yml"
ADMIN = "admin"
PROBE_PORT = 22022
OPEN_PORT = 8443
API_PORT = 8760
CADDY_ROOT = "/var/lib/caddy/.local/share/caddy/pki/authorities/local/root.crt"
CLOSED_PORT = 8081
CRASH_DROPIN = "/etc/systemd/system.conf.d/50-paseka-crash-reboot.conf"
BUILD_LIST = "/usr/local/src/paseka-openssh/build-packages"
TRACE_DIR = "/usr/local/lib/paseka-ci"
TRACE_LOG = "/run/paseka-ci/systemctl.log"
# systemctl reloads the system manager after these verbs unless given --no-reload; daemon-reload
# and daemon-reexec always do.
RELOAD_VERBS = frozenset({"enable", "disable", "reenable", "preset", "preset-all", "mask", "unmask",
                          "link", "revert", "add-wants", "add-requires", "set-default", "edit"})
# PID 1 logs every reload and reexecution with its client: "Reloading requested from client PID
# 1234 ('systemctl') (unit session-3.scope)..." in systemd 255, "Reload requested ..." and
# "Reexecution requested ..." from 257.
RELOAD_LINE = re.compile(r"(Reloading|Reload|Reexecuting|Reexecution) requested from (?:client PID (\d+)|unknown client)")
# Bind-mounted over systemctl in the box. exec keeps the PID, so the logged PID is the client PID
# systemd logs for a reload. One line per call: PID, ssh.service's MainPID, 1 when dpkg runs it,
# the arguments; tab-separated.
TRACER = """\
#!/bin/sh
# ci/ansible_run.py: logs each systemctl call, then runs the real one.
bin=@TRACE_DIR@/bin
main=$("$bin/systemctl" show -p MainPID --value ssh.service 2>/dev/null) || main=
dpkg=0
p=$$
while [ "${p:-0}" -gt 1 ] 2>/dev/null; do
  comm=
  read -r comm 2>/dev/null < "/proc/$p/comm" || break
  if [ "$comm" = dpkg ]; then dpkg=1; break; fi
  pp=
  while read -r key value; do
    if [ "$key" = PPid: ]; then pp=$value; break; fi
  done 2>/dev/null < "/proc/$p/status"
  p=$pp
done
line="$$\t${main:-?}\t$dpkg"
for arg in "$@"; do line="$line\t$arg"; done
printf '%s\\n' "$line" 2>/dev/null >> @TRACE_LOG@
name=${0##*/}
[ -e "$bin/$name" ] || name=systemctl
exec "$bin/$name" "$@"
""".replace("@TRACE_DIR@", TRACE_DIR).replace("@TRACE_LOG@", TRACE_LOG)
# The role's build dependencies and some of what they pull in; zlib1g-dev and libc6-dev come with
# the image, so they were on the host before the role.
TOOLCHAIN = ("build-essential", "gcc", "g++", "make", "dpkg-dev", "pkg-config", "libssl-dev",
             "libpam0g-dev", "zlib1g-dev", "libc6-dev")
DOCKERFILE = """\
ARG IMAGE
FROM ${IMAGE}
ENV container=docker DEBIAN_FRONTEND=noninteractive
RUN apt-get update \\
 && apt-get install -y --no-install-recommends systemd systemd-sysv dbus openssh-server sudo \\
    python3 python3-apt iproute2 ca-certificates zlib1g-dev \\
 && apt-get clean && rm -rf /var/lib/apt/lists/*
RUN useradd -m -s /bin/bash -G sudo admin && usermod -p '*' admin \\
 && useradd -m -s /bin/bash nosudo && usermod -p '*' nosudo \\
 && useradd -m -s /bin/bash onecommand && usermod -p '*' onecommand \\
 && useradd -m -s /bin/bash -G sudo locked && usermod -p '*' locked \\
 && useradd -m -s /bin/bash -G sudo haspassword && echo haspassword:paseka-ci | chpasswd \\
 && echo 'admin ALL=(ALL) NOPASSWD:ALL' > /etc/sudoers.d/admin \\
 && echo 'onecommand ALL=(ALL) NOPASSWD:/usr/bin/true' > /etc/sudoers.d/onecommand \\
 && chmod 0440 /etc/sudoers.d/admin /etc/sudoers.d/onecommand
STOPSIGNAL SIGRTMIN+3
CMD ["/sbin/init"]
"""


class Failure(Exception):
    pass


def pins() -> tuple[str, str, str]:
    """The role's OpenSSH version, SHA-256 and URL template from its defaults."""
    text = DEFAULTS.read_text()

    def value(key: str) -> str:
        m = re.search(rf'^{key}:\s*"?([^"\n]+)"?\s*$', text, re.M)
        if not m:
            raise Failure(f"{DEFAULTS}: no {key}")
        return m.group(1).strip()

    version = value("paseka_hardening_openssh_version")
    url = value("paseka_hardening_openssh_url").replace(
        "{{ paseka_hardening_openssh_version }}", version
    )
    return version, value("paseka_hardening_openssh_sha256"), url


def sh(argv: list[str], timeout: float = 120, check: bool = True, **kw) -> subprocess.CompletedProcess:
    p = subprocess.run(argv, capture_output=True, text=True, timeout=timeout, **kw)
    if check and p.returncode != 0:
        raise Failure(f"{' '.join(argv[:6])}: exit {p.returncode}: {(p.stderr or p.stdout)[-1500:]}")
    return p


def build_client(out: Path) -> None:
    version, sha256, url = pins()
    work = Path(tempfile.mkdtemp(prefix="openssh-src-"))
    tarball = work / f"openssh-{version}.tar.gz"
    with urllib.request.urlopen(url, timeout=120) as r:
        tarball.write_bytes(r.read())
    got = hashlib.sha256(tarball.read_bytes()).hexdigest()
    if got != sha256:
        raise Failure(f"{url}: sha256 {got}, the role pins {sha256}")
    sh(["tar", "xzf", str(tarball), "-C", str(work)])
    src = work / f"openssh-{version}"
    sh(["./configure", "--without-zlib-version-check"], timeout=600, cwd=src)
    sh(["make", f"-j{os.cpu_count() or 2}", "ssh", "ssh-keygen"], timeout=1200, cwd=src)
    out.mkdir(parents=True, exist_ok=True)
    for name in ("ssh", "ssh-keygen"):
        shutil.copy2(src / name, out / name)
    v = sh([str(out / "ssh"), "-V"]).stderr.strip()
    annotate("notice", "client", f"built {v} from {url} (sha256 {sha256})")


class Box:
    """One systemd container of the image under test."""

    def __init__(self, image: str, name: str) -> None:
        self.name = name
        tag = f"paseka-hardening-test:{re.sub(r'[^a-z0-9.]+', '-', image)}"
        sh(
            ["docker", "build", "--build-arg", f"IMAGE={image}", "-t", tag, "-"],
            timeout=900,
            input=DOCKERFILE,
        )
        sh(["docker", "rm", "-f", name], check=False)
        sh(
            [
                "docker", "run", "-d", "--name", name, "--hostname", "paseka-test",
                "--privileged", "--cgroupns=host", "-v", "/sys/fs/cgroup:/sys/fs/cgroup:rw",
                "--tmpfs", "/run:rw,exec,mode=755", "--tmpfs", "/run/lock", tag,
            ]
        )
        info = json.loads(sh(["docker", "inspect", name]).stdout)[0]["NetworkSettings"]
        self.ip = info["IPAddress"] or next(iter(info["Networks"].values()))["IPAddress"]
        self.gateway = info["Gateway"] or next(iter(info["Networks"].values()))["Gateway"]
        deadline = time.time() + 120
        while time.time() < deadline:
            state = self.run("systemctl is-system-running", check=False).stdout.strip()
            if state in ("running", "degraded"):
                break
            time.sleep(2)
        else:
            raise Failure(f"{image}: systemd did not come up ({state})")
        self.run("systemctl start ssh.socket 2>/dev/null || systemctl start ssh.service")
        wait_port(self.ip, 22)

    def run(self, script: str, check: bool = True, timeout: float = 300) -> subprocess.CompletedProcess:
        return sh(["docker", "exec", self.name, "sh", "-c", script], check=check, timeout=timeout)

    def put(self, path: str, text: str, owner: str = "root", mode: str = "0600") -> None:
        sh(
            ["docker", "exec", "-i", self.name, "sh", "-c",
             f"install -d -o {owner} -m 0700 \"$(dirname {path})\" && cat > {path} "
             f"&& chown {owner}: {path} && chmod {mode} {path}"],
            input=text,
        )

    def remove(self) -> None:
        sh(["docker", "rm", "-f", self.name], check=False)


def reloads_manager(args: list[str]) -> bool:
    """Whether systemctl with these arguments reloads the system manager."""
    if any(a in ("--user", "--global", "--help", "-h") or a.startswith("--root") for a in args):
        return False
    if "daemon-reload" in args or "daemon-reexec" in args:
        return True
    return "--no-reload" not in args and any(a in RELOAD_VERBS for a in args)


def wait_port(host: str, port: int, timeout: float = 60) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        if reachable(host, port, 2):
            return
        time.sleep(1)
    raise Failure(f"{host}:{port} did not open")


def reachable(host: str, port: int, timeout: float) -> bool:
    try:
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except OSError:
        return False


class Suite:
    def __init__(self, args: argparse.Namespace) -> None:
        self.image = args.image
        self.client = Path(args.openssh).resolve()
        self.ssh = str(self.client / "ssh")
        self.ansible = Path(args.ansible).resolve() / "ansible-playbook"
        self.expect_backport = args.backport == "yes"
        self.api = Path(args.api).resolve()
        self.tmp = Path(tempfile.mkdtemp(prefix="hardening-"))
        self.passed: list[str] = []
        self.version = pins()[0]
        keygen = str(self.client / "ssh-keygen")
        for name, kind in (("classic", "ed25519"), ("pq", "mldsa44-ed25519")):
            sh([keygen, "-q", "-t", kind, "-N", "", "-C", f"ci-{name}", "-f", str(self.tmp / name)])
        self.box = Box(self.image, "paseka-hardening")
        self.classic_pub = (self.tmp / "classic.pub").read_text().strip()
        self.pq_pub = (self.tmp / "pq.pub").read_text().strip()
        # The admin account comes in with a classic key, as on a fresh VPS; root has both keys so
        # that its refusal is by PermitRootLogin, not by a missing key.
        self.box.put(f"/home/{ADMIN}/.ssh/authorized_keys", self.classic_pub + "\n", owner=ADMIN)
        self.box.put("/root/.ssh/authorized_keys", f"{self.classic_pub}\n{self.pq_pub}\n")
        self.toolchain_before = self.installed(TOOLCHAIN)
        if "zlib1g-dev" not in self.toolchain_before:
            raise Failure(f"the image has no zlib1g-dev: {sorted(self.toolchain_before)}")
        self.trace: dict[str, list[str]] = {}
        self.trace_lines = 0
        self.flagged: set[str] = set()
        self.cursor = ""
        self.last_reloads: dict = {}
        self.reload_totals = {"stopped": 0, "dpkg": 0}
        self.trace_systemctl()

    # -- helpers -------------------------------------------------------------------------------

    def ok(self, name: str, detail: str) -> None:
        self.passed.append(f"{name}: {detail}")
        print(f"ok {name}: {detail}", flush=True)

    def playbook(self, name: str, key: str, extra: dict, timeout: float = 1800, background: bool = False,
                 host: str | None = None, ssh_args: str = ""):
        inventory = self.tmp / "inventory.ini"
        inventory.write_text(
            "[hosts]\n"
            f"target ansible_host={host or self.box.ip} ansible_user={ADMIN} "
            f"ansible_ssh_private_key_file={self.tmp / key} ansible_ssh_executable={self.ssh} "
            "ansible_ssh_common_args='-F none -o StrictHostKeyChecking=no "
            f"-o UserKnownHostsFile=/dev/null {ssh_args}' ansible_ssh_transfer_method=piped "
            "ansible_pipelining=true ansible_python_interpreter=/usr/bin/python3\n"
        )
        variables = {
            "paseka_hardening_probe_private_key": str(self.tmp / "pq"),
            "paseka_hardening_controller_ssh": self.ssh,
            "paseka_hardening_tcp_ports": [OPEN_PORT],
            "paseka_hardening_probe_port": PROBE_PORT,
            # The refusals below are deliberate; sshd's own penalties must not refuse the runner.
            "paseka_hardening_ssh_penalty_exempt": [f"{self.box.gateway}/32"],
            **extra,
        }
        (self.tmp / "vars.json").write_text(json.dumps(variables))
        control = Path(tempfile.mkdtemp(prefix="cp-", dir=self.tmp))
        env = {
            **os.environ,
            "ANSIBLE_NOCOLOR": "1",
            "ANSIBLE_HOST_KEY_CHECKING": "False",
            # A control master of an earlier run (another key, maybe the old sshd) is never reused.
            "ANSIBLE_SSH_CONTROL_PATH_DIR": str(control),
            "ANSIBLE_SSH_ARGS": "-o ControlMaster=auto -o ControlPersist=60s",
        }
        argv = [str(self.ansible), "-i", str(inventory), str(PLAYBOOK), "-e", f"@{self.tmp / 'vars.json'}"]
        if background:
            return subprocess.Popen(argv, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        p = subprocess.run(argv, env=env, capture_output=True, text=True, timeout=timeout)
        self.check_reloads(name, p.stdout + p.stderr)
        return p.returncode, p.stdout + p.stderr

    @staticmethod
    def recap(output: str) -> dict[str, int]:
        m = re.search(r"^target\s*:\s*(.*)$", output, re.M)
        if not m:
            raise Failure(f"no play recap in:\n{output[-3000:]}")
        return {k: int(v) for k, v in re.findall(r"(\w+)=(\d+)", m.group(1))}

    def expect_refusal(self, name: str, key: str, extra: dict, line: str) -> None:
        rc, out = self.playbook(name, key, extra)
        recap = self.recap(out)
        if rc == 0 or line not in " ".join(out.split()):
            raise Failure(f"{name}: expected a refusal with {line!r}, exit {rc}:\n{out[-4000:]}")
        if recap.get("changed", 0) != 0:
            raise Failure(f"{name}: the refusal changed the host: {recap}\n{out[-4000:]}")
        self.ok(name, f"refused before any change: {line}")

    def known_hosts(self, alias: str) -> str:
        pub = self.box.run("cat /etc/ssh/ssh_host_mldsa44_ed25519_key.pub").stdout.split()
        path = self.tmp / f"known_hosts.{alias}"
        path.write_text(f"{alias} {pub[0]} {pub[1]}\n")
        return str(path)

    def login(self, *opts: str, key: str = "pq", user: str = ADMIN, port: int = 22,
              ssh: str | None = None, verbose: bool = False, command: str = "true"):
        argv = [ssh or self.ssh, "-F", "none", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15",
                "-o", "StrictHostKeyChecking=yes", "-o", f"UserKnownHostsFile={self.known_hosts('box')}",
                "-o", "GlobalKnownHostsFile=/dev/null", "-o", "HostKeyAlias=box",
                "-o", "IdentitiesOnly=yes", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=2",
                "-i", str(self.tmp / key), "-p", str(port)]
        if verbose:
            argv.append("-v")
        argv += [*opts, f"{user}@{self.box.ip}", command]
        return sh(argv, check=False, timeout=60)

    def refused(self, name: str, needle: str, *opts: str, **kw) -> None:
        p = self.login(*opts, **kw)
        if p.returncode == 0 or needle not in p.stderr:
            raise Failure(f"{name}: expected {needle!r}, exit {p.returncode}: {p.stderr[-1500:]}")
        self.ok(name, needle)

    def sshd(self) -> str:
        prefix = f"/opt/paseka-openssh/{self.version}/sbin/sshd"
        return prefix if self.expect_backport else "/usr/sbin/sshd"

    def installed(self, names: tuple[str, ...]) -> set[str]:
        out = self.box.run("dpkg-query -W -f='${db:Status-Status} ${Package}\\n' "
                           + " ".join(names) + " 2>/dev/null", check=False).stdout
        return {f[1] for f in (line.split() for line in out.splitlines()) if len(f) == 2 and f[0] == "installed"}

    def hold_apt(self) -> None:
        """apt's timers off and their jobs done, as the role holds them, for a scenario that runs apt."""
        self.box.run("systemctl stop apt-daily.timer apt-daily-upgrade.timer; "
                     "while systemctl is-active apt-daily.service apt-daily-upgrade.service "
                     "| grep -q -x -E 'active|activating|deactivating|reloading'; do sleep 5; done",
                     timeout=1800)

    def trace_systemctl(self) -> None:
        """From here on every systemctl call in the box goes through TRACER: a bind mount over the
        binary also catches calls by its full path and the multi-call names (reboot, ...)."""
        sh(["docker", "exec", "-i", self.box.name, "sh", "-c",
            f"install -d -m 0755 {TRACE_DIR}/bin && cat > {TRACE_DIR}/systemctl-trace "
            f"&& chmod 0755 {TRACE_DIR}/systemctl-trace"], input=TRACER)
        self.box.run(
            'set -e; real=$(readlink -f "$(command -v systemctl)"); '
            f'cp "$real" {TRACE_DIR}/bin/systemctl; '
            f"for name in halt poweroff reboot shutdown telinit runlevel; do ln -sf systemctl {TRACE_DIR}/bin/$name; done; "
            f"{TRACE_DIR}/bin/systemctl --version >/dev/null; "
            f"install -d -m 1777 {os.path.dirname(TRACE_LOG)}; : > {TRACE_LOG}; chmod 0666 {TRACE_LOG}; "
            f'mount --bind {TRACE_DIR}/systemctl-trace "$real"; systemctl --version >/dev/null')
        logged = self.box.run(f"cat {TRACE_LOG}").stdout
        if "\t--version" not in logged:
            raise Failure(f"the systemctl tracer logged nothing: {logged!r}")
        last = [line for line in self.box.run("journalctl -q -n 1 -o json --no-pager").stdout.splitlines()
                if line.startswith("{")]
        self.cursor = json.loads(last[-1])["__CURSOR"] if last else ""

    def reloads(self) -> dict:
        """The reloads of systemd since the last call: the reloading systemctl calls of the trace,
        and every reload PID 1 logged, matched to the call by its client PID. A reload by dpkg (a
        maintainer script) or with ssh.service stopped is fine; any other is a problem."""
        lines = self.box.run(f"tail -n +{self.trace_lines + 1} {TRACE_LOG}").stdout.split("\n")[:-1]
        self.trace_lines += len(lines)
        calls = []
        for line in lines:
            fields = line.split("\t")
            if len(fields) >= 3 and fields[0].isdigit():
                self.trace[fields[0]] = fields
                calls.append(fields)
        problems: list[tuple[str, str]] = []
        for pid, main, dpkg, *args in calls:
            if reloads_manager(args) and dpkg != "1" and main != "0":
                self.flagged.add(pid)
                problems.append((pid, f"systemctl {' '.join(args)} (pid {pid}) while ssh.service had main PID {main}"))
        after = f" --after-cursor={shlex.quote(self.cursor)}" if self.cursor else ""
        journal = self.box.run(f"journalctl -q --no-pager -o json _PID=1{after}").stdout
        stopped = by_dpkg = 0
        seen: set[str] = set()
        for line in journal.splitlines():
            if not line.startswith("{"):
                continue
            entry = json.loads(line)
            self.cursor = entry.get("__CURSOR", self.cursor)
            message = entry.get("MESSAGE")
            m = RELOAD_LINE.match(message) if isinstance(message, str) else None
            if not m:
                continue
            call = self.trace.get(m.group(2) or "")
            if call is None:
                problems.append(("", f"PID 1 logged {message!r}, and no traced systemctl call has that PID"))
                continue
            seen.add(call[0])
            if call[2] == "1":
                by_dpkg += 1
            elif call[1] == "0":
                stopped += 1
            elif call[0] not in self.flagged:
                self.flagged.add(call[0])
                problems.append((call[0], f"systemctl {' '.join(call[3:])} (pid {call[0]}) reloaded systemd while "
                                          f"ssh.service had main PID {call[1]}"))
        under_sshd = sum(1 for call in calls if call[1] not in ("0", "?"))
        return {"problems": problems, "seen": seen, "stopped": stopped, "dpkg": by_dpkg, "under_sshd": under_sshd}

    def check_reloads(self, name: str, output: str = "") -> None:
        r = self.reloads()
        if r["problems"]:
            raise Failure(f"{name}: systemd reloaded while ssh.service had a main process, not by dpkg:\n  "
                          + "\n  ".join(text for _, text in r["problems"]) + (f"\n{output[-4000:]}" if output else ""))
        self.last_reloads = r
        self.reload_totals["stopped"] += r["stopped"]
        self.reload_totals["dpkg"] += r["dpkg"]

    # -- scenarios -----------------------------------------------------------------------------

    def refused_runs(self) -> None:
        self.expect_refusal("refused-old-client", "classic",
                            {"paseka_hardening_controller_ssh": "/usr/bin/ssh"},
                            "cannot use ssh-mldsa44-ed25519 keys")
        self.expect_refusal("refused-classic-key", "classic",
                            {"paseka_hardening_probe_private_key": str(self.tmp / "classic")},
                            "is a ssh-ed25519 key")
        self.expect_refusal("refused-root", "classic", {"paseka_hardening_admin_user": "root"},
                            "root will not be allowed to log in over ssh")
        self.expect_refusal("refused-no-sudo", "classic", {"paseka_hardening_admin_user": "nosudo"},
                            "nosudo may not use sudo")
        self.expect_refusal("refused-one-command", "classic", {"paseka_hardening_admin_user": "onecommand"},
                            "onecommand may use sudo only for some commands")
        self.expect_refusal("refused-no-password", "classic", {"paseka_hardening_admin_user": "locked"},
                            "locked cannot use sudo")
        # An account with a password passes the sudo checks: the run stops at the check after them.
        self.expect_refusal("refused-allow-users", "classic",
                            {"paseka_hardening_admin_user": "haspassword", "paseka_hardening_ssh_allow_users": [ADMIN]},
                            "paseka_hardening_ssh_allow_users must hold haspassword")

    def lockout(self) -> None:
        # The controller's private key does not match the .pub beside it (the owner copied the
        # wrong file): the role authorizes the .pub, the probe login with the key is refused.
        keygen = str(self.client / "ssh-keygen")
        sh([keygen, "-q", "-t", "mldsa44-ed25519", "-N", "", "-C", "ci-wrong", "-f", str(self.tmp / "wrong")])
        shutil.copy2(self.tmp / "pq.pub", self.tmp / "wrong.pub")
        rc, out = self.playbook("lockout", "classic", {"paseka_hardening_probe_private_key": str(self.tmp / "wrong")})
        flat = " ".join(out.split())
        if rc == 0 or "STOPPED, NOTHING CHANGED IN SSHD" not in flat:
            raise Failure(f"lockout: expected the probe to stop the run, exit {rc}:\n{out[-5000:]}")
        if self.box.run("test -e /etc/systemd/system/ssh.service.d/50-paseka-pq.conf", check=False).returncode == 0:
            raise Failure("lockout: the drop-in was installed although the probe failed")
        if self.box.run("systemctl is-active paseka-sshd-probe.service", check=False).stdout.strip() == "active":
            raise Failure("lockout: the probe sshd is still running")
        p = sh([self.ssh, "-F", "none", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no",
                "-o", "UserKnownHostsFile=/dev/null", "-o", "IdentitiesOnly=yes",
                "-i", str(self.tmp / "classic"), f"{ADMIN}@{self.box.ip}", "true"], check=False)
        if p.returncode != 0:
            raise Failure(f"lockout: the old sshd no longer lets the classic key in: {p.stderr[-1500:]}")
        self.ok("lockout", "a refused probe login stopped the run; live sshd unchanged, classic login still works")

    def first(self) -> None:
        rc, out = self.playbook("first", "classic", {})
        if rc != 0:
            raise Failure(f"first: exit {rc}:\n{out[-8000:]}")
        recap = self.recap(out)
        built = self.box.run(f"test -x /opt/paseka-openssh/{self.version}/sbin/sshd", check=False).returncode == 0
        if built != self.expect_backport:
            raise Failure(f"first: backport built {built}, expected {self.expect_backport}")
        self.ok("first", f"exit 0, changed={recap.get('changed')}, backport {'built' if built else 'not needed'}")
        # The switch reloads systemd with ssh.service stopped, and the role's other systemctl calls
        # ran while it had a main process: without both in the trace the reload check proves nothing.
        r = self.last_reloads
        if r["stopped"] < 1 or r["under_sshd"] < 1:
            raise Failure(f"first: the trace shows {r['stopped']} reloads with ssh.service stopped (the switch) and "
                          f"{r['under_sshd']} calls while it had a main process; both must be there")

    def crash(self) -> None:
        version = self.box.run("systemctl show --property=Version --value").stdout.strip()
        m = re.match(r"\d+", version)
        if not m:
            raise Failure(f"crash: no version in {version!r}")
        want = "CrashAction=reboot" if int(m.group(0)) >= 256 else "CrashReboot=yes"
        merged = self.box.run("systemd-analyze cat-config systemd/system.conf").stdout
        if f"# {CRASH_DROPIN}" not in merged or want not in merged.splitlines():
            raise Failure(f"crash: {want} from {CRASH_DROPIN} not in systemd's config:\n{merged[-3000:]}")
        # The run reloaded systemd since it wrote the file (the switch); a key systemd does not
        # know is logged by PID 1 with the file's name.
        logged = self.box.run(f"journalctl -b --no-pager -o cat _PID=1 2>/dev/null | grep -F {CRASH_DROPIN} || true").stdout
        if logged.strip():
            raise Failure(f"crash: systemd warned about {CRASH_DROPIN}: {logged.strip()}")
        self.ok("crash", f"systemd {version}: {want} in {CRASH_DROPIN}, no warning from PID 1")

    def toolchain(self) -> None:
        listed = self.box.run(f"cat {BUILD_LIST}", check=False)
        if listed.returncode == 0:
            raise Failure(f"toolchain: {BUILD_LIST} is still there: {listed.stdout.split()}")
        after = self.installed(TOOLCHAIN)
        if after != self.toolchain_before:
            raise Failure(f"toolchain: installed before the role {sorted(self.toolchain_before)}, after {sorted(after)}")
        manual = self.box.run("apt-mark showmanual zlib1g-dev").stdout.split()
        if manual != ["zlib1g-dev"]:
            raise Failure(f"toolchain: zlib1g-dev is no longer marked manual: {manual}")
        what = "the build packages the role installed are gone" if self.expect_backport else "no build"
        self.ok("toolchain", f"{what}; installed before and still: {', '.join(sorted(after))}")

    def pq(self) -> None:
        # The runner's own address must not get banned by the refusals below; the ban scenario
        # takes this back.
        self.box.run(f"fail2ban-client set sshd addignoreip {self.box.gateway}")
        p = self.login(verbose=True, command="echo pq-ok")
        if p.returncode != 0 or "pq-ok" not in p.stdout:
            raise Failure(f"pq-login: exit {p.returncode}: {p.stderr[-2000:]}")
        for needle in ("kex: algorithm: mlkem768x25519-sha256", "kex: host key algorithm: ssh-mldsa44-ed25519",
                       "Server accepts key: " + str(self.tmp / "pq") + " MLDSA44-ED25519"):
            if needle not in p.stderr:
                raise Failure(f"pq-login: {needle!r} not in the client's log: {p.stderr[-3000:]}")
        self.ok("pq-login", "mlkem768x25519-sha256, ssh-mldsa44-ed25519 host and user key")
        self.refused("refused-classic-kex", "no matching key exchange method",
                     "-o", "KexAlgorithms=curve25519-sha256,ecdh-sha2-nistp256,diffie-hellman-group14-sha256")
        self.refused("refused-sntrup", "no matching key exchange method",
                     "-o", "KexAlgorithms=sntrup761x25519-sha512,sntrup761x25519-sha512@openssh.com")
        self.refused("refused-classic-hostkey", "no matching host key type",
                     "-o", "HostKeyAlgorithms=ssh-ed25519,ecdsa-sha2-nistp256,rsa-sha2-512")
        self.refused("refused-classic-userkey", "Permission denied (publickey)", key="classic")
        self.refused("refused-root", "Permission denied (publickey)", user="root")
        self.refused("refused-password", "Permission denied (publickey)",
                     "-o", "PubkeyAuthentication=no",
                     "-o", "PreferredAuthentications=password,keyboard-interactive")
        old = shutil.which("ssh", path="/usr/bin")
        if old:
            p = sh([old, "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
                    f"{ADMIN}@{self.box.ip}", "true"], check=False, timeout=60)
            version = sh([old, "-V"]).stderr.strip()
            if p.returncode == 0 or "no matching" not in p.stderr:
                raise Failure(f"refused-old-client: {version}: exit {p.returncode}: {p.stderr[-1000:]}")
            self.ok("refused-old-client", f"{version}: {p.stderr.strip().splitlines()[-1]}")
        conf = self.box.run(f"{self.sshd()} -T -f /etc/ssh/paseka/sshd_config").stdout
        want = {
            "kexalgorithms": "mlkem768x25519-sha256",
            "hostkeyalgorithms": "ssh-mldsa44-ed25519",
            "pubkeyacceptedalgorithms": "ssh-mldsa44-ed25519",
            "casignaturealgorithms": "ssh-mldsa44-ed25519",
            "hostbasedacceptedalgorithms": "ssh-mldsa44-ed25519",
            "warnweakcrypto": "true",
            "permitrootlogin": "no",
            "passwordauthentication": "no",
            "kbdinteractiveauthentication": "no",
            "authenticationmethods": "publickey",
        }
        # OpenSSH 10.4 and newer print the directives in mixed case.
        got = {k.lower(): v for k, v in (line.split(" ", 1) for line in conf.splitlines() if " " in line)}
        bad = {k: got.get(k) for k, v in want.items() if got.get(k) != v}
        if bad:
            raise Failure(f"sshd -T: {bad}")
        self.ok("sshd-T", ", ".join(f"{k} {v}" for k, v in want.items()))
        units = self.box.run("systemctl is-active ssh.service; systemctl is-enabled ssh.socket 2>/dev/null || echo absent; "
                             "systemctl show -p ExecStart --value ssh.service").stdout
        if not units.startswith("active\n") or units.split("\n")[1] not in ("masked", "absent") or self.sshd() not in units:
            raise Failure(f"units: {units}")
        self.ok("units", f"ssh.service active on {self.sshd()}, ssh.socket {units.split(chr(10))[1]}")
        self.box.run(f"cd /tmp && (nohup python3 -m http.server {OPEN_PORT} >/dev/null 2>&1 &) "
                     f"&& (nohup python3 -m http.server {CLOSED_PORT} >/dev/null 2>&1 &)")
        self.box.run(f"for i in $(seq 50); do ss -Htln | grep -q ':{CLOSED_PORT} ' && exit 0; sleep 0.2; done; exit 1")
        if not reachable(self.box.ip, OPEN_PORT, 5) or reachable(self.box.ip, CLOSED_PORT, 3):
            raise Failure("firewall: the listed port is not open or the other one is not dropped")
        self.box.run("nft list table inet paseka_filter >/dev/null && systemctl is-enabled paseka-firewall.service "
                     "&& systemctl is-active paseka-firewall.service")
        self.ok("firewall", f"port {OPEN_PORT} open, {CLOSED_PORT} dropped, ssh open, paseka-firewall enabled and active")
        jail = self.box.run("fail2ban-client status sshd").stdout
        if "Currently banned" not in jail:
            raise Failure(f"fail2ban: {jail}")
        self.ok("fail2ban", "jail sshd running")
        dump = self.box.run("apt-config dump").stdout
        for line in ('APT::Periodic::Unattended-Upgrade "1";', 'APT::Periodic::Update-Package-Lists "1";'):
            if line not in dump:
                raise Failure(f"updates: {line} not in apt-config dump")
        self.box.run("systemctl is-enabled apt-daily-upgrade.timer apt-daily.timer")
        # apt.yml stops them for the run; the end of the run starts them again.
        self.box.run("systemctl is-active apt-daily-upgrade.timer apt-daily.timer")
        self.box.run("unattended-upgrade --dry-run", timeout=600)
        self.ok("updates", "periodic update and unattended upgrade on, timers enabled, dry run passes")

    def max_auth_tries(self, name: str, want: int) -> str:
        got = self.box.run(f"{self.sshd()} -T -f /etc/ssh/paseka/sshd_config | grep -i '^maxauthtries '").stdout.strip().lower()
        if got != f"maxauthtries {want}":
            raise Failure(f"{name}: {got}")
        return got

    def idempotent(self, name: str, extra: dict) -> None:
        rc, out = self.playbook(name, "pq", extra)
        recap = self.recap(out)
        if rc != 0 or recap.get("changed", -1) != 0:
            changed = re.findall(r"^changed: \[target\].*$|^TASK \[(.*)\]", out, re.M)
            raise Failure(f"{name}: exit {rc}, recap {recap}:\n{out[-6000:]}\n{changed}")
        self.ok(name, f"second run over the post-quantum key: {recap}")

    def dashboard(self) -> None:
        domain = f"{self.box.ip.replace('.', '-')}.sslip.io"
        url = f"https://{domain}"
        extra = {"paseka_hardening_dashboard_public": True, "paseka_hardening_dashboard_domain": domain,
                 "paseka_hardening_dashboard_tls": "internal"}
        rc, out = self.playbook("dashboard", "pq", extra)
        if rc != 0 or f"public address is {url}" not in " ".join(out.split()):
            raise Failure(f"dashboard: exit {rc}, or the run did not name {url}:\n{out[-8000:]}")
        self.box.run("systemctl is-active caddy.service && systemctl is-enabled caddy.service")
        self.ok("dashboard-run", f"Caddy active and enabled for {domain}, the run names {url}")

        # paseka-api as the admin account, as the install runs it, on synthetic config and state.
        sh(["docker", "cp", str(self.api), f"{self.box.name}:/usr/local/bin/paseka-api"])
        work = f"/home/{ADMIN}/paseka-ci"
        self.box.put(f"{work}/paseka.toml", f'[api]\nlisten = "127.0.0.1:{API_PORT}"\nurl = "{url}"\n', owner=ADMIN)
        api = (f"runuser -u {ADMIN} -- env HOME=/home/{ADMIN} PASEKA_API_STATE={work}/state "
               f"/usr/local/bin/paseka-api")
        self.box.run(f"chmod 0755 /usr/local/bin/paseka-api && cd / && "
                     f"(nohup {api} serve --config {work}/paseka.toml >/tmp/paseka-api.log 2>&1 &)")
        self.box.run(f"for i in $(seq 100); do ss -Htln | grep -q '127.0.0.1:{API_PORT} ' && exit 0; sleep 0.2; done; "
                     "cat /tmp/paseka-api.log; exit 1")
        if reachable(self.box.ip, API_PORT, 3):
            raise Failure(f"dashboard: paseka-api's port {API_PORT} answers from outside the box")

        def link() -> str:
            printed = self.box.run(f"{api} login --config {work}/paseka.toml").stdout.strip()
            m = re.fullmatch(re.escape(url) + r"/#/login/([0-9a-f]{64})", printed)
            if not m:
                raise Failure(f"dashboard: paseka-api login printed {printed!r}, not a link to {url}")
            return m.group(1)

        token = link()
        self.ok("dashboard-link", f"paseka-api login prints {url}/#/login/<64 hex digits>")

        # Caddy's own CA, made when it starts; the runner trusts only it for this check.
        deadline = time.time() + 60
        while self.box.run(f"test -s {CADDY_ROOT}", check=False).returncode != 0:
            if time.time() > deadline:
                raise Failure(f"dashboard: no {CADDY_ROOT}: {self.box.run('journalctl -u caddy -n 40 --no-pager').stdout}")
            time.sleep(1)
        ca = self.tmp / "caddy-root.crt"
        ca.write_text(self.box.run(f"cat {CADDY_ROOT}").stdout)
        try:
            resolved = {a[4][0] for a in socket.getaddrinfo(domain, 443, socket.AF_INET)}
        except OSError:
            resolved = set()
        if self.box.ip in resolved:
            resolve: list[str] = []
            how = f"sslip.io resolves {domain} to {self.box.ip}"
        else:
            resolve = ["--resolve", f"{domain}:443:{self.box.ip}", "--resolve", f"{domain}:80:{self.box.ip}"]
            how = f"sslip.io did not resolve {domain} here ({sorted(resolved)}); curl --resolve used instead"
            annotate("warning", "dashboard", how)

        def curl(*args: str) -> tuple[int, str, str]:
            """Status, headers and body of one request from the runner."""
            heads = self.tmp / "heads"
            p = sh(["curl", "-sS", "--max-time", "20", "--cacert", str(ca), *resolve, "-D", str(heads),
                    "-o", "-", "-w", "\n%{http_code}", *args], check=False, timeout=60)
            if p.returncode != 0:
                return 0, "", p.stderr
            body, _, code = p.stdout.rpartition("\n")
            return int(code), heads.read_text(), body

        deadline = time.time() + 90
        while (got := curl(f"{url}/"))[0] != 200:
            if time.time() > deadline:
                raise Failure(f"dashboard: {url}/ answered {got[0]}: {got[2][-1500:]}\n"
                              + self.box.run("journalctl -u caddy -n 60 --no-pager").stdout)
            time.sleep(2)
        if "<html" not in got[2].lower():
            raise Failure(f"dashboard: {url}/ is not the dashboard's page: {got[2][:300]!r}")
        self.ok("dashboard-tls", f"{url}/ loads over TLS verified against Caddy's CA; {how}")
        code, heads, _ = curl(f"http://{domain}/")
        if code not in (301, 302, 307, 308) or f"location: {url}/" not in heads.lower():
            raise Failure(f"dashboard: http://{domain}/ answered {code}, not a redirect to {url}/:\n{heads}")
        self.ok("dashboard-redirect", f"http://{domain}/ answers {code} to {url}/")

        code, _, body = curl(f"{url}/api/session")
        if code != 401:
            raise Failure(f"dashboard: /api/session without a session answered {code}: {body[:300]}")
        login = ("-X", "POST", "-H", "Content-Type: application/json", "-H", f"Origin: {url}",
                 "--data", json.dumps({"token": token}), f"{url}/api/login")
        code, heads, body = curl(*login)
        cookie = re.search(r"^set-cookie:\s*(paseka_session=[0-9a-f]+);(.*)$", heads, re.I | re.M)
        if code != 204 or not cookie:
            raise Failure(f"dashboard: the login answered {code}: {heads}{body[:300]}")
        attrs = {a.strip().lower() for a in cookie.group(2).split(";")}
        want = {"path=/", "httponly", "samesite=strict", "secure", "max-age=2592000"}
        if not want <= attrs:
            raise Failure(f"dashboard: the session cookie lacks {sorted(want - attrs)}: {cookie.group(0)}")
        code, _, body = curl("-H", f"Cookie: {cookie.group(1)}", f"{url}/api/session")
        if code != 200:
            raise Failure(f"dashboard: /api/session with the session answered {code}: {body[:300]}")
        code, _, body = curl(*login)
        if code != 401 or "login_refused" not in body:
            raise Failure(f"dashboard: the spent token answered {code}: {body[:300]}")
        self.ok("dashboard-session", "the link's token gives a session cookie (HttpOnly, Secure, SameSite=Strict, "
                                     "30 days) that /api/session accepts; without it 401; the token works once")

        self.idempotent("idempotent-dashboard", extra)
        rc, out = self.playbook("dashboard-off", "pq", {})
        if rc != 0:
            raise Failure(f"dashboard-off: exit {rc}:\n{out[-8000:]}")
        state = self.box.run("systemctl is-active caddy.service; systemctl is-enabled caddy.service", check=False).stdout.split()
        if state[:2] != ["inactive", "disabled"] or reachable(self.box.ip, 443, 3):
            raise Failure(f"dashboard-off: caddy {state}, or 443 still answers")
        self.box.run("pkill -x paseka-api || true")
        self.ok("dashboard-off", "a run without the option stopped and disabled Caddy; 443 is closed")

    def upgrade(self) -> None:
        # The role's own reading of ssh.socket (sshd.yml): absent when the distribution has none.
        state = ("if systemctl cat ssh.socket >/dev/null 2>&1; then systemctl is-enabled ssh.socket || true; "
                 "else echo absent; fi")
        links = "find /etc/systemd/system -name ssh.socket -printf '%p -> %l\\n' | sort"
        socket_before = self.box.run(state).stdout.strip()
        links_before = self.box.run(links).stdout
        self.hold_apt()
        try:
            # A newer openssh-server in the archive by now makes it a real upgrade; fine as well.
            p = self.box.run("apt-get update -q >/dev/null && DEBIAN_FRONTEND=noninteractive apt-get install -y -q "
                             "--reinstall -o Dpkg::Options::=--force-confold openssh-server 2>&1", timeout=900)
        finally:
            self.box.run("systemctl start apt-daily.timer apt-daily-upgrade.timer")
        if "Setting up openssh-server" not in p.stdout:
            raise Failure(f"upgrade: openssh-server's maintainer scripts did not run:\n{p.stdout[-3000:]}")
        socket = self.box.run(state).stdout.strip()
        active = self.box.run("systemctl is-active ssh.socket || true").stdout.strip()
        links_after = self.box.run(links).stdout
        if socket != socket_before or socket not in ("masked", "absent") or active == "active" \
                or links_after != links_before:
            raise Failure(f"upgrade: ssh.socket {socket_before} -> {socket}, {active}; links before:\n"
                          f"{links_before}after:\n{links_after}{p.stdout[-3000:]}")
        wait_port(self.box.ip, 22)
        deadline = time.time() + 30
        while (unit := self.box.run("systemctl is-active ssh.service || true").stdout.strip()) != "active":
            if time.time() > deadline:
                raise Failure(f"upgrade: ssh.service {unit} after the reinstall")
            time.sleep(1)
        if self.sshd() not in self.box.run("systemctl show -p ExecStart --value ssh.service").stdout:
            raise Failure("upgrade: ssh.service no longer runs the role's sshd")
        login = self.login(command="echo pq-ok")
        if login.returncode != 0 or "pq-ok" not in login.stdout:
            raise Failure(f"upgrade: post-quantum login exit {login.returncode}: {login.stderr[-1500:]}")
        version = self.box.run("dpkg-query -W -f='${Version}' openssh-server").stdout.strip()
        self.check_reloads("upgrade")
        self.ok("upgrade", f"openssh-server {version} reinstalled, its scripts ran: ssh.socket still {socket}, "
                           f"{active}, same links; ssh.service on {self.sshd()}, post-quantum login works")

    def stray(self) -> None:
        sshd = self.sshd()
        self.box.run(f"systemctl stop ssh.service && {sshd} -f /etc/ssh/paseka/sshd_config")
        wait_port(self.box.ip, 22)
        rc, out = self.playbook("stray", "pq", {})
        if rc != 0:
            raise Failure(f"stray: exit {rc}:\n{out[-8000:]}")
        main_pid = self.box.run("systemctl show -p MainPID --value ssh.service").stdout.strip()
        held = self.box.run("ss -Hltnp 'sport = :22'").stdout
        if main_pid in ("", "0") or f"pid={main_pid}," not in held:
            raise Failure(f"stray: port 22 is not held by ssh.service (MainPID {main_pid}): {held}")
        if self.login().returncode != 0:
            raise Failure("stray: no post-quantum login after the run")
        self.ok("stray", f"the untracked sshd was ended; ssh.service (pid {main_pid}) holds port 22")

    def jump(self) -> None:
        hop = Box(self.image, "paseka-hardening-jump")
        try:
            hop.put(f"/home/{ADMIN}/.ssh/authorized_keys", self.classic_pub + "\n", owner=ADMIN)
            hop.run(f"echo '{self.box.ip} paseka-target' >> /etc/hosts")
            proxy = (f"{self.ssh} -F none -i {self.tmp / 'classic'} -o BatchMode=yes -o StrictHostKeyChecking=no "
                     f"-o UserKnownHostsFile=/dev/null -W %h:%p {ADMIN}@{hop.ip}")
            rc, out = self.playbook("jump", "pq", {"paseka_hardening_ssh_max_auth_tries": 5},
                                    host="paseka-target", ssh_args=f'-S {self.tmp / "mux"} -o ProxyCommand="{proxy}"')
        finally:
            hop.remove()
        if rc != 0:
            raise Failure(f"jump: exit {rc}:\n{out[-8000:]}")
        self.max_auth_tries("jump", 5)
        logins = self.box.run("journalctl -q --no-pager -o cat _SYSTEMD_INVOCATION_ID="
                              "$(systemctl show -p InvocationID --value ssh.service)").stdout
        if f"Accepted publickey for {ADMIN} " not in logins:
            raise Failure(f"jump: the switched sshd was never logged in to:\n{logins[-3000:]}")
        if self.login().returncode != 0:
            raise Failure("jump: no post-quantum login after the switch")
        self.ok("jump", "sshd switched on a host that only a jump host reaches, no rollback")

    def manual(self) -> None:
        extra = {"paseka_hardening_probe": "manual", "paseka_hardening_admin_pubkeys": [self.pq_pub],
                 "paseka_hardening_ssh_max_auth_tries": 4}
        proc = self.playbook("manual", "pq", extra, background=True)
        deadline = time.time() + 600
        try:
            while time.time() < deadline:
                state = self.box.run("systemctl is-active paseka-sshd-probe.service", check=False).stdout.strip()
                if state == "active" and reachable(self.box.ip, PROBE_PORT, 2):
                    break
                if proc.poll() is not None:
                    raise Failure(f"manual: the run ended before the probe: {proc.stdout.read()[-5000:]}")
                time.sleep(2)
            else:
                raise Failure("manual: no probe sshd on the probe port")
            p = self.login(port=PROBE_PORT, command="true")
            if p.returncode != 0 or "paseka-pq-probe-ok" not in p.stdout:
                raise Failure(f"manual: probe login exit {p.returncode}: {p.stderr[-1500:]}")
            out, _ = proc.communicate(timeout=600)
        finally:
            if proc.poll() is None:
                proc.kill()
        self.check_reloads("manual", out)
        if proc.returncode != 0:
            raise Failure(f"manual: exit {proc.returncode}:\n{out[-6000:]}")
        got = self.max_auth_tries("manual", 4)
        if self.login().returncode != 0:
            raise Failure("manual: no post-quantum login after the switch")
        self.ok("manual", f"waited for the owner's login on port {PROBE_PORT} (opened for it), then switched: {got}")
        self.idempotent("idempotent-manual", extra)

    def ban(self) -> None:
        self.box.run(f"fail2ban-client set sshd delignoreip {self.box.gateway}")
        deadline = time.time() + 120
        while True:
            status = self.box.run("fail2ban-client status sshd").stdout
            if self.box.gateway in status:
                break
            if time.time() > deadline:
                raise Failure(f"ban: {self.box.gateway} not banned: {status}")
            # A login under way when the ban lands hangs (its packets are dropped); that is fine.
            try:
                self.login(user="nosuchuser")
            except subprocess.TimeoutExpired:
                pass
        if reachable(self.box.ip, 22, 3) and self.login().returncode == 0:
            raise Failure("ban: the banned address still logs in")
        self.box.run("fail2ban-client unban --all")
        self.ok("ban", f"{self.box.gateway} banned after failed logins of an unknown account, then unbanned")

    def reload_check(self) -> None:
        """The check catches what it is for: a daemon-reload from outside dpkg while ssh.service runs,
        in the trace and in PID 1's journal. Last, so nothing runs after it."""
        self.check_reloads("ban")
        totals = dict(self.reload_totals)
        self.box.run("systemctl daemon-reload")
        problems: list[tuple[str, str]] = []
        seen: set[str] = set()
        deadline = time.time() + 30
        while True:
            r = self.reloads()
            problems += r["problems"]
            seen |= r["seen"]
            if (problems and problems[0][0] in seen) or time.time() > deadline:
                break
            time.sleep(1)
        pids = {pid for pid, _ in problems}
        if len(pids) != 1 or self.trace.get(next(iter(pids)), [])[3:] != ["daemon-reload"] or not pids <= seen:
            raise Failure(f"reload-check: a daemon-reload under the running ssh.service was not caught in both the "
                          f"trace and the journal: {problems}, journal saw {sorted(seen)}")
        self.ok("reload-check", f"the role's runs reloaded systemd {totals['stopped']} times with ssh.service stopped "
                                f"and never while it ran; dpkg's maintainer scripts {totals['dpkg']} times; a "
                                f"daemon-reload under the running ssh.service is caught: {problems[0][1]}")

    def main(self) -> None:
        try:
            self.refused_runs()
            self.lockout()
            self.first()
            self.crash()
            self.toolchain()
            self.pq()
            self.idempotent("idempotent", {})
            self.dashboard()
            self.upgrade()
            self.stray()
            self.jump()
            self.manual()
            self.ban()
            self.reload_check()
        finally:
            if self.passed:
                annotate("notice", f"hardening {self.image}: {len(self.passed)} checks", "\n".join(self.passed))
            if os.environ.get("KEEP_BOX") != "1":
                self.box.remove()


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("client")
    c.add_argument("out")
    r = sub.add_parser("run")
    r.add_argument("--image", required=True)
    r.add_argument("--openssh", required=True)
    r.add_argument("--ansible", required=True)
    r.add_argument("--backport", choices=["yes", "no"], default="yes")
    r.add_argument("--api", required=True, help="a paseka-api binary for the box's architecture")
    args = ap.parse_args()
    try:
        if args.cmd == "client":
            build_client(Path(args.out))
        else:
            Suite(args).main()
    except (Failure, subprocess.TimeoutExpired) as e:
        # The whole text (a playbook's output) goes to the log; the annotation gets its first line.
        print(str(e), flush=True)
        annotate("error", f"hardening {getattr(args, 'image', 'client')}", str(e).splitlines()[0][:500])
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
