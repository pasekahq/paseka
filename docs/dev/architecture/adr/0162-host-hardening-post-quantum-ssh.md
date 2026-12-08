# ADR-0162: Host hardening playbook with post-quantum-only ssh

Status: accepted
Date: 2026-12-03
Affects: deploy/ansible, ci/ansible_run.py, deploy/ansible/requirements.lock, .github/workflows/hardening.yml
Relates to: ADR-0114 (`deploy/bootstrap.sh`, which will run it as its first step in a later
change), ADR-0042 section 10 (the install)

## Context

A paseka install lands on a fresh VPS that usually still accepts root and passwords over ssh,
has no firewall and may not install security updates by itself. The owner asked for a ready,
tested base hardening: a firewall, fail2ban, ssh with keys only and without root, automatic
security updates, and every ssh algorithm a post-quantum hybrid, never a classical one alone:

> Только постквантовые гибридные методы.
> (Post-quantum hybrid methods only.)

Hybrid, not pure post-quantum: a break must defeat both the lattice scheme and the classical
curve, because trust in structured lattices (ML-KEM, ML-DSA) in the long run is lower after
recent work on them.

OpenSSH has the key exchange `mlkem768x25519-sha256` since 9.9 and the hybrid signature
`ssh-mldsa44-ed25519` (ML-DSA-44 with Ed25519, both must verify) since 10.6 (2026-10-06; 10.4 had
it as an experiment with a vendor suffix). The distributions people rent VPS with ship older
OpenSSH (December 2026): Ubuntu 24.04 LTS 9.6p1 (no ML-KEM), Ubuntu 26.04 LTS 10.2p1, Debian 13
10.0p1 (trixie-backports 10.3p1). Only Debian testing (forky) and Ubuntu's development series
have 10.6p2.

## Decision

### 1. The playbook

`deploy/ansible/hardening.yml` with the role `deploy/ansible/roles/paseka_hardening`, Ansible's
built-in modules only (no collection), for Ubuntu 24.04 and 26.04 LTS and Debian 13 (and Debian
testing), on x86_64 and aarch64. It changes the host in this order, everything that can be
checked first:

1. **Preflight**, which changes nothing: the distribution, an admin account that is not root,
   exists and may use sudo, and, for the controller probe, an ssh client on the controller of
   OpenSSH 10.6 or newer and an `ssh-mldsa44-ed25519` probe key.
2. **OpenSSH 10.6.** The distribution's package when it is 10.6 or newer; otherwise the pinned
   upstream portable release (`paseka_hardening_openssh_version`, its SHA-256 pinned after the
   release signature was checked against the OpenSSH release key), built on the host into
   `/opt/paseka-openssh/<version>` with PAM. ML-KEM and ML-DSA are OpenSSH's own code (libcrux),
   so the distributions' OpenSSL 3.0 or newer suffices. `paseka_hardening_openssh_source=distro`
   refuses a distribution older than 10.6 instead.
3. **Automatic security updates**: unattended-upgrades with the distribution's security origins,
   reboot off unless asked.
4. **Firewall**: an nftables table `inet paseka_filter` of its own, loaded by
   `paseka-firewall.service`, replaced atomically and never flushing other tables (fail2ban's,
   Docker's): inbound dropped but loopback, replies, ICMP, DHCP replies, ssh and the listed ports.
   Until sshd has switched it also keeps the port Ansible came in on.
5. **fail2ban**: the sshd jail on the journal of `ssh.service` (aggressive mode, nftables bans),
   its filter also matching `sshd-session` and `sshd-auth`.
6. **sshd, last.** sshd reads its own config `/etc/ssh/paseka/sshd_config` through a drop-in of
   `ssh.service`; the distribution's `/etc/ssh/sshd_config` stays as it is, so the package's own
   upgrades and config test keep working. `KexAlgorithms mlkem768x25519-sha256`,
   `HostKeyAlgorithms`, `PubkeyAcceptedAlgorithms`, `CASignatureAlgorithms` and
   `HostbasedAcceptedAlgorithms` `ssh-mldsa44-ed25519` with that host key only,
   `WarnWeakCrypto yes`, `PermitRootLogin no`, public keys only, AEAD ciphers with 256-bit keys.
   `sntrup761x25519-sha512` only by a variable: every client that can use an ML-DSA key has
   ML-KEM. Ubuntu's `ssh.socket` is disabled and masked, so `ssh.service` binds the port itself.

### 2. No lockout

Before the live sshd changes, a temporary sshd with exactly the new settings runs on a probe port
(a transient unit with a time limit), and the admin account must log in to it with its
post-quantum key: from the controller through the current ssh connection (`-W` to loopback, no
port opened), straight to the probe port, or, with `paseka_hardening_probe=manual`, by the owner
from their own computer while the run waits (for a run on the server itself). The login runs a
fixed command that leaves a marker on the host. Without it the run stops, saying so, and nothing
of sshd has changed. After the switch the live sshd must negotiate the hybrids on loopback and
let the controller in; a failure there puts the previous files and units back. Sessions survive
the restart (`KillMode=process`).

### 3. Tests

`ci/ansible_run.py` runs the playbook over real ssh against a systemd container of each image,
with the controller's ssh built from the same pin, in workflow `hardening.yml` on
`ubuntu:24.04`, `ubuntu:26.04` and `debian:trixie`, each on `ubuntu-24.04` and
`ubuntu-24.04-arm`, and `debian:testing` (distribution OpenSSH, informational): the refusals,
the lockout guard, the first run over a classic key, the post-quantum login with ML-KEM and
ML-DSA negotiated, the refusal of every classic key exchange, host key type and user key, of
root and passwords and of the runner's OpenSSH 9.6, `sshd -T`, the firewall, fail2ban banning,
updates, idempotence (a second run changes nothing) and the manual probe. ansible-core is pinned
with hashes in `deploy/ansible/requirements.lock`. The workflow is path-filtered and weekly, not a
required check.

### 4. Not in this change

`deploy/bootstrap.sh` and `deploy/install.sh` are not touched. Running the playbook as the
default first step of bootstrap, with a flag to skip it, is a later small change after the
release of 2026-12-05.

## Consequences

- The backport is not updated by apt. The pin is the update: a new OpenSSH release means a new
  version and SHA-256 in the role's defaults and a rerun; once the distribution ships 10.6 or
  newer, `auto` switches to it on the next run. The build needs a compiler and a few `-dev`
  packages on the host and about two minutes.
- Every ssh client of the host needs OpenSSH 10.6 or newer and an `ssh-mldsa44-ed25519` key;
  older clients, PuTTY and most mobile apps cannot connect until they support it.
- Local forwarding (`ssh -L`, `ssh -W`) stays allowed; the role's own probe uses it. Remote,
  agent and X11 forwarding are off.

## Amendment 2026-12-08: the dashboard's public address

The install's owners are not technical: an ssh tunnel to the dashboard's loopback address is
not something they can keep open. The role gets an option, off by default,
`paseka_hardening_dashboard_public`, that gives `paseka-api` a public HTTPS address. It does
this with Caddy, the distribution's package, rather than a reverse proxy of our own or a role
from Galaxy, so it adds no pin or lock and gets the distribution's updates. The address is the
owner's own name or, with no account anywhere, `<the host's IPv4 with dashes>.sslip.io`. Caddy
gets and renews the certificate (ACME) and passes the Host header unchanged, so `paseka-api`'s
check of its `api.url` stays the guard of the address. The firewall opens TCP 80 and 443 only
while the option is on. A run without it stops and disables a Caddy that serves the role's
Caddyfile. No task reloads systemd: Caddy's unit comes with its package, and the role enables it
with `--no-reload`. The install guide for agents makes the option its default and keeps the
tunnel as a note for technical owners who want no public address. Tailscale Funnel stays the
alternative for a host already on Tailscale.

What is public is the sign-in page. The API refuses every request without a session. A session
comes only from a one-time login token (32 random bytes, ten minutes, given only in the owner's
private chat or by `paseka-api login`). Its cookie is HttpOnly, Secure and SameSite=Strict
(ADR-0130).

CI (`ci/ansible_run.py`, scenario `dashboard`) runs the option on every image for
`<box address>.sslip.io` with Caddy's internal CA, since ACME cannot reach a CI container. In
front of it is the `paseka-api` built from the checkout. From the runner, a link of
`paseka-api login` must load over verified TLS, give the session cookie with those attributes,
and work only once. A rerun must change nothing, and a run without the option must close 443.
