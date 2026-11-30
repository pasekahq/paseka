# paseka

[![CI](https://github.com/pasekahq/paseka/actions/workflows/ci.yml/badge.svg)](https://github.com/pasekahq/paseka/actions/workflows/ci.yml)
[![OpenSSF Scorecard](https://api.scorecard.dev/projects/github.com/pasekahq/paseka/badge)](https://scorecard.dev/viewer/?uri=github.com/pasekahq/paseka)
[![License: AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-blue)](LICENSE)

`paseka` is the home of a personal agent ecosystem: the pieces around an AI assistant that
should outlive any particular agent runtime. It is a Rust cargo workspace with strict module
boundaries, language-neutral contracts and resource budgets enforced in CI.

**Status:** alpha. Pre-releases are published on the
[releases page](https://github.com/pasekahq/paseka/releases) (static x86_64 musl binaries with
their `SHA256SUMS`); they are for testers who can follow a runbook and read a failing check, not
for general use. Install one as [Release and install](#release-and-install) says. The agent loop
(`paseka-engine`, against qb's model gateway), the Telegram channel (`paseka-channels`) and the owner
inbox (`paseka-core`) make the MVP (see [roadmap](docs/roadmap.md) and [ROADMAP.md](ROADMAP.md));
`paseka-memory` serves the archive store as a daemon; `paseka-hive` and `paseka-glue` are still
empty shells. Code moves in step by step from the existing Python system.

## Modules

| Crate | Purpose |
|---|---|
| `paseka-contracts` | Rust types generated from `contracts/` |
| `paseka-core` | owner inbox and events, module registry, config, notifications, MCP tools, `paseka` CLI, `paseka-connectors` runner of the source connectors |
| `paseka-hive` | task cards executed by agent "heads", acceptance, delivery |
| `paseka-garden` | garden of typed facts about the owner's life and their retrieval ([README](crates/garden/README.md)) |
| `paseka-memory` | archive of raw items of every source and the forest of session summaries made from it (C10) ([README](crates/memory/README.md)) |
| `paseka-runtime-adapters` | bridges to agent runtimes |
| `paseka-channels` | owner channels (Telegram first) |
| `paseka-glue` | bridges to standalone products (quota balancer, A2A gate) |
| `paseka-engine` | own agent loop: tools, sessions; models only through the qb gateway |
| `paseka-connector-test` | source connector over a synthetic source, the test subject of the connector runner (C11) |
| `paseka-connector-mcp-example` | source connector wrapping a ready MCP server's listing tool, the pattern for wrapping one; not released (C11) |
| `paseka-api` | the web dashboard and the clients' API: functions on and off, each plugin's tab drawn from its view spec, settings, prompts; three themes, Russian and English ([below](#the-web-dashboard-paseka-api), ADR-0130) |
| `paseka-priv` | privileged helper: a root daemon that runs a fixed, audited list of root commands for an engine installed with its sandbox, which has no sudo (ADR-0073, ADR-0117) |

Modules never depend on each other; they share only the generated contract types and talk
over the wire. Standalone products (for example [qb](https://github.com/pasekahq/quota-balancer))
live in their own repositories and are pinned in [`ecosystem.lock`](ecosystem.lock).
The current module graph: [docs/architecture/module-map.md](docs/architecture/module-map.md).
Decisions: [docs/architecture/adr/](docs/architecture/adr/).

## Python hive (`hive-py/`)

The task hive that runs today (cards, heads, gate, schedules and series, delivery of results) is
Python in [`hive-py/`](hive-py/) until the Rust hive of step P6 replaces it
([ADR-0068](docs/architecture/adr/0068-python-hive-in-hive-py.md)): the package `hive/`, its CLI and
scripts `scripts/hive*.py`, the tests `tests/hive/`, the neutral texts `texts/` and
`config.example.toml`. Every hive process reads its config from `--config` or `HIVE_CONFIG` and fails
without one; the deployment's own config and texts live outside the repository.

```sh
HIVE_CONFIG=/path/to/config.toml python3 hive-py/scripts/hive.py list
```

[`hive-py/AGENTS.md`](hive-py/AGENTS.md) gives the local test command, the same as the CI job `hive-py`.
The switch of the live hive to `hive-py/` and its rollback: [docs/runbooks/hive-cutover.md](docs/runbooks/hive-cutover.md).

## Contracts

| Id | Contract |
|---|---|
| C1 | event of the owner inbox |
| C2 | MCP tools of the core |
| C3 | card → head → report |
| C4 | qb API (vendored) |
| C4G | qb model gateway (vendored) |
| C5 | A2A gate, owner side |
| C6 | runtime adapter protocol |
| C7 | garden search and proposals |
| C8 | session journal of the engine |
| C9 | `paseka.toml`, the deployment config |
| C10 | archive of raw source items |
| C11 | source connector and its runner |

They are JSON Schema 2020-12 / OpenAPI 3.1 files in [`contracts/`](contracts/), with golden
fixtures and a changelog, so components in any language (including the existing Python
ones) can use them.

## Requirements

- Rust stable with `rustfmt` and `clippy` (MSRV 1.89), target `x86_64-unknown-linux-musl` for
  release binaries.
- Python 3.9+ only to run `ci/broad_check.py` (standard library); CPython 3.12 for `hive-py/`.

## Quick start

```sh
cargo build --workspace
cargo test --workspace
python3 -m ci.broad_check     # fmt, clippy, tests, architecture and contract checks
cargo run -p paseka-core --bin paseka -- contracts
```

Release build and budgets: `ci/budgets.sh` measures the static musl binaries `paseka`,
`paseka-inbox`, `paseka-engine`, `paseka-web` (and its `web-loopback-http` test build), `paseka-tg`,
`paseka-garden`, `paseka-memory`, `paseka-connectors`, the backup `paseka-backup` and the garden's helper `paseka-garden-embed`, and that
helper's glibc build with `onnx`, which is not released. The builds and the call are the last
lines of [AGENTS.md, Commands](AGENTS.md#commands-all-must-pass-before-you-push).

## `paseka status`

```sh
paseka status [--config PATH]
```

It reads `inbox.socket`, `engine.c6_socket`, `engine.owner_session` and `qb.socket` from
`paseka.toml` (the file from `--config`, else `PASEKA_CONFIG`, else `$XDG_CONFIG_HOME/paseka/paseka.toml`,
else `~/.config/paseka/paseka.toml`), probes the inbox, the engine and the qb gateway at once over
their sockets and prints one line per item within 10 s. It opens no database and writes
nothing. The engine's `PASEKA_*` variables are not read, so a unit that sets them can serve other
sockets than the file names.

```text
inbox: up /run/paseka/inbox.sock (paseka-inbox 0.0.1)
queue: pending 0, leased 0, processing 0, deferred 0, uncertain 0, reconciled 0
engine: up /run/paseka/engine.sock
channel: up
session: owner-session idle since 2026-01-01T09:00:00Z, queue 0, route main
last turn: turn-1 completed at 2026-01-01T09:00:00Z
qb: up /run/qb/gateway.sock (1.0.0)
route main: ready vendor-a/model-a
hive-mcp: up 127.0.0.1:8740
```

The last line is `paseka-hive-mcp` (ADR-0074): an unauthenticated request to `hive_mcp.listen`,
else to the engine's `engine.mcp.hive.url` (then ` (engine.mcp.hive.url)` follows the address),
answered `401`; `hive-mcp: not configured` when the file has neither. It never changes the exit
status.

A daemon that is down is its line with the reason, such as `inbox: down <socket>: connect:
Connection refused` or `engine: down <socket>: no answer within 5 s`; the other daemons are still
reported. Every line, its down forms and reasons are in ADR-0040 section 5. Exit 0 when `inbox`,
`engine`, `channel` and `qb` read `up`; 1 when one of them reads `down` or `unknown`; 2 for a
usage error or a config without one of the four keys, with nothing probed.

## `paseka inbox reconcile`

```sh
paseka inbox reconcile ID --outcome reconciled-delivered --note TEXT [--config PATH]
```

The owner closes an owner-inbox event that is `uncertain` although a later turn delivered its
message (ADR-0099). It reads `inbox.socket` from `paseka.toml` (found as for `paseka status`) and asks
the running `paseka-inbox serve` through C1 `reconcile`; it opens no database. Only an `uncertain`
row closes: it becomes `done` with outcome `reconciled-delivered`, and the daemon stores one audit
line (event, outcome, former reason, note, the caller's uid and pid, time) in the same
transaction. The note is 1 to 500 characters, not blank, on one line; it is visible in the
process list, so it never holds a secret. The `uncertain` count of `paseka status` drops by the
closed event and its `queue` line counts the audit lines as `reconciled <n>`.

```text
reconciled hive:card-1:done: done, reconciled-delivered (was expired-processing), by uid 1000 pid 4242 at 2026-01-01T09:00:00Z
```

Exit 0 with that line; 1 with one stderr line when the inbox refused (`404 not_found: event not
found`, `409 conflict: event is pending, not uncertain`, a row already reconciled reads `done
(reconciled-delivered)`) or could not be reached; 2 with one stderr line, nothing sent, for
another outcome, a missing, blank, multi-line or longer note, or an unusable config.

## The web dashboard (`paseka-api`)

`paseka-api.service` serves the dashboard on `api.listen`, loopback `127.0.0.1:8760` by default
(ADR-0130). Sign in with a one-time link, valid ten minutes, printed by the account that runs it:

```sh
systemctl --user enable --now paseka-api.service
paseka-api login          # prints http://127.0.0.1:8760/#/login/<token>
```

From another machine, open an SSH tunnel first (`ssh -L 8760:127.0.0.1:8760 <server>`) and open
the link there. A public address is the owner's choice: a reverse proxy with TLS in front and
`api.url` set to its address, which the link then uses. The session cookie lasts 30 days.

## `paseka-connectors`

```sh
paseka-connectors serve [--config PATH]
paseka-connectors list [--config PATH]
paseka-connectors run NAME [--config PATH]
paseka-connectors reset NAME [--config PATH]
paseka-connectors exec NAME DATA_DIR DIR [--key FILE] [--read PATH]... [--write PATH]...
                     [--landlock-off] [--direct [--port N]...] -- PROGRAM [ARG...]
```

The runner of the source connectors (ADR-0056, contract C11). It reads `connectors.dir`,
`connectors.enabled`, `connectors.state`, `connectors.log`, `connectors.run_dir`,
`connectors.sync_every`, `memory.socket` and the owner's `[connectors.<name>]` from `paseka.toml`.
`serve` reads them once at start, writes its ready line `paseka-connectors: ready: <n> connectors,
sync every <s> s` on stderr once its schedule is set, and runs each connected connector on its
schedule: due at `max(last start + every, not_before)`, at once for one never run or overdue after
downtime, and then once per period, never once per missed period. It calls C10 `sync` at start and
every `sync_every` seconds (default 900); a failed `sync` is one stderr line. Between due times it
sleeps without a wake-up. At most four runs are in flight; a due run without a free slot starts when
one frees. A connector due while its run is in flight, in `serve` or in a `run` of another process,
is recorded with outcome `busy` and no unit: a run holds the `flock` of
`<connectors.state>/<name>/lock`. A connector's `error` with `rate_limited` and `retry_after` puts
its next run off to the end of that run plus `retry_after`; `runner.json` keeps the last start and
that `not_before`, so a restart keeps the schedule. On SIGTERM or SIGINT `serve` stops the units of
its runs with `systemctl --user stop`, writes their records and exits 0; it exits 2 for a config
without its keys. Each enabled name without a valid manifest is one stderr line and is not
scheduled. `list` prints `name transport every Ns` for each enabled name whose directory holds a
valid `connector.json`, and one stderr line for each enabled name that does not (exit 1 then). `run`
starts one run of a connector now as a transient service of the user manager, `systemd-run --user
--wait --pipe --collect --unit=paseka-connector-<name>-<unix time>`, with the seccomp and limit
properties of ADR-0056 section 5.1 (no socket of any family, `MemoryMax=256M`, `TasksMax=64`,
`RuntimeMaxSec=` the manifest's `timeout`); the unit's stdio are the runner's pipes. Before it
starts the unit, the runner listens on its network broker `<connectors.run_dir>/<unit>.sock` (mode
0600, `run_dir` created 0700, at most 107 bytes and no colon) for one connection, which the manager
makes through `OpenFile=` and hands to the connector as fd 3 named `broker`; once connected the
runner unlinks the path. On it each C11 `BrokerRequest` line gets one `BrokerReply` line (ADR-0056
section 5.3): `{"ok": "ip:port"}` with the connected TCP socket attached by `SCM_RIGHTS`, or
`{"error": code}`. Only the `host:port` entries of the manifest's `source.addresses` and the owner's
`allow` are connected, resolved at each request and tried with a 10 s connect timeout per address;
an entry that resolves to a loopback, private, shared (`100.64.0.0/10`), link-local, unspecified
(`0.0.0.0/8`, `::`), multicast, broadcast, reserved (`240.0.0.0/4`) or local NAT64
(`64:ff9b:1::/48`) address, or to an IPv6 address embedding such an IPv4 one (mapped, compatible,
`64:ff9b::/96`, 6to4 `2002::/16`), is `not_allowed` unless the owner's `allow` names it; the 33rd
connection of a run is `limit`; a line that is not a `BrokerRequest`, or longer than 4 KiB, ends the
broker. The broker ends with its run on every outcome, a connect in flight included, and leaves no
file in `run_dir`. Under the owner's `network = "direct"` the unit gets
`RestrictAddressFamilies=AF_INET AF_INET6` instead, and the launcher its `--direct` ports, the ports
of `source.addresses` and `allow`; the broker is still passed. The run hands the connector its C11
`Request`: a `stdio` connector gets it as one stdin line and answers C11 `Line`s; an `mcp` connector
is an MCP server on the same pipes, which the runner initializes (protocol `2025-11-25`, client
`mcp` `0.1.0`, an answered version among ADR-0026's) and calls `tools/call` `paseka_pull` with the
`Request` as arguments, again with each page's `cursor` while `more` is true. An `isError` result is
the connector's `Error`; a server request is answered with JSON-RPC error `-32601`, a notification
ignored. A message that is not JSON-RPC 2.0 or not the answer to the pending id, a JSON-RPC error
answer, a result without a C11 `Page` (or with `isError` an `Error`) as `structuredContent`, another
protocol version or `more: true` with the cursor of the call ends the run `protocol`. After the last
page or an error the runner closes the server's stdin and stops its unit if it still runs 3 s later;
the run keeps its outcome. The run puts every item into the archive as C10 `put` with `source` = the
connector's name, as it reads it, stores the cursor in `<connectors.state>/<name>/runner.json` once
every item before it was answered, appends one C11 `RunRecord` line naming the unit, the Landlock
ABI and, under `direct`, the connect ports Landlock limited (`connect_ports`) to `connectors.log`
(mode 0600) and prints one stderr line ending in `landlock abi <n>` or `landlock off`, and under
`direct` in `direct connect ports [<ports>]` or `direct connect ports not limited`. A run whose unit
`systemd-run` reports with result `timeout` ends `timeout` with the cursors it stored kept; a
`systemd-run` that cannot start the unit ends the run `refused` with code `unit_start_failed`, and a
broker socket that cannot be bound with code `broker`; a run the runner ends early (`protocol`,
`archive`) has its unit stopped through `systemctl --user stop`. A stdout line or an item of an MCP
page over 1 MiB plus 4 KiB is not kept: an item whose top-level `external_id` is readable anywhere
in it counts as `too_large` with that id, and any other such line or item ends the run `protocol`;
an MCP result's `content` is skipped unread. The owner's `read`, `write` and `landlock = "off"` of
`[connectors.<name>]` reach the launcher in its argv; `read` and `write` must be absolute. Exit 0
for outcome `ok`, 1 for any other, 2 for a usage error, a config without its keys or a connector
that is not enabled or has no valid manifest. `reset` clears the stored cursor, so the next run
starts from the beginning of the source; it refuses, exit 1, while a run of the connector is in
flight.

`exec` is the launcher the unit runs, not a command for the owner. It refuses unless
`/proc/self/status` shows `NoNewPrivs: 1` and `Seccomp: 2` and `/proc/self/cgroup` ends in the unit
`paseka-connector-<NAME>-<unix time>.service`. Unless `--landlock-off`, it then restricts itself with
Landlock (ADR-0056 section 5.2): read and execute on `/usr`, `/etc`, `/lib`, `/lib64`, `/bin`,
`/sbin` and `DIR`, read on `/proc`, the random and zero devices and `--read` paths, read and write
on `/dev/null`, read on the `--key` file alone, and every right but execute on `DATA_DIR` and the
`--write` paths; it needs ABI 3 or later and sets the signal and abstract socket scopes from ABI 6.
With `--direct` on ABI 4 or later it also limits TCP connect to the `--port` values
(`LANDLOCK_ACCESS_NET_CONNECT_TCP`); UDP, DNS included, is not limited. A kernel without Landlock or
below ABI 3 refuses with code `landlock` and a reason naming `ENOSYS`, `EOPNOTSUPP` or the ABI seen.
It then writes `paseka-connectors: exec landlock abi <n>`, followed by ` connect <ports>`
(comma-separated, or `none`) when it limits connect ports, or `paseka-connectors: exec landlock off`
on stderr, clears the environment, sets `HOME` and `TMPDIR` to `DATA_DIR`, `PATH=/usr/bin:/bin` and
`LANG=C.UTF-8`, keeps `LISTEN_FDS`, `LISTEN_FDNAMES` and `LISTEN_PID`, and executes the connector in
`DATA_DIR`. A refusal is one stderr line `paseka-connectors: exec refused <code>: <reason>` and exit
125, which the run records as outcome `refused` with that code. A program that is missing, or a link
in `DIR` to one outside the execute paths, fails `execve` after the Landlock line; that refusal has
code `exec_failed`, and the run takes it only as the line right after the Landlock line.

## Release and install

The `release` job of every CI run builds the static `x86_64-unknown-linux-musl` binaries `paseka`,
`paseka-inbox`, `paseka-engine`, `paseka-web`, `paseka-tg`, `paseka-connectors`, `paseka-memory`, `paseka-hive-mcp`,
`paseka-priv`, `paseka-backup`, `paseka-garden` and the garden's embedder helper `paseka-garden-embed` with the encoder
engine (ADR-0075, ADR-0104), and the test connector
`connectors/test/` (its binary `paseka-connector-test` and its `connector.json`, kept in
`deploy/connectors/test/`), twice, the second time from a clean target directory at another path,
and fails unless both builds give the same `SHA256SUMS`, which lists every file by its relative
path, and `deploy/install.sh --verify` accepts the release, so it holds and lists every binary
the installer expects (ADR-0042 section 10, ADR-0056 section 6, ADR-0070, ADR-0075, ADR-0104).

A release is a tag `v*` on `main`. Its push starts the workflow `Release` (ADR-0112), which builds
the same way, refuses a tag whose commit is not on `main` or whose build identity is not
`<tag>-0-g<sha>`, and publishes the GitHub release `<tag>` with two assets:
`paseka-x86_64-unknown-linux-musl.tar.gz` (`SHA256SUMS` and every file it lists, by relative path
with its mode) and its sha256 line `paseka-x86_64-unknown-linux-musl.tar.gz.sha256`; the release notes hold the identity
and `SHA256SUMS`. A tag with a `-` (`v0.1.0-alpha`) is a pre-release. The `release` job of every CI
run makes the same assets and checks them unpacked, so only the publishing differs.

After publishing, the workflow adds keyless sigstore build provenance of both assets as
`paseka-x86_64-unknown-linux-musl.intoto.jsonl` (ADR-0120); a release published before that
carries a signature `<asset>.sigstore.json` of each asset instead, made after the fact by the
workflow `sign-release.yml` (a signature of the bytes as published, not provenance). From the
directory of the downloaded assets:

```sh
gh attestation verify paseka-x86_64-unknown-linux-musl.tar.gz --repo pasekahq/paseka \
  --bundle paseka-x86_64-unknown-linux-musl.intoto.jsonl \
  --signer-workflow pasekahq/paseka/.github/workflows/release.yml
cosign verify-blob --bundle <asset>.sigstore.json \
  --certificate-identity https://github.com/pasekahq/paseka/.github/workflows/sign-release.yml@refs/heads/main \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com <asset>
```

On a fresh Ubuntu 24.04 host, as root, one command installs the newest release for the account
that owns the deployment (`deploy/bootstrap.sh`, ADR-0114); put the account's name for `<account>`
(from an account with sudo, pipe into `sudo sh -s -- --user <account>` instead):

```sh
curl -fsSL https://raw.githubusercontent.com/pasekahq/paseka/main/deploy/bootstrap.sh | sh -s -- --user <account>
```

As the account that owns the deployment, without root, the same script installs only that
account's part:

```sh
curl -fsSL https://raw.githubusercontent.com/pasekahq/paseka/main/deploy/bootstrap.sh | sh
```

Run as the account, it checks the archive against its `.sha256` line, has `deploy/install.sh
--verify` check `SHA256SUMS` before it writes anything, installs through `deploy/install.sh`, asks on the terminal
for the language, the bot token (not echoed, never printed), the owner's Telegram id and the bot's
name (`Ботик` for `ru`, `Buzz` for `en`), writes `paseka.toml` from `deploy/paseka.toml.in`, the
language as `engine.language` in it, and the token file `telegram.token` beside it, both mode 0600, and enables and starts the units of the
profile with `systemctl --user`: `minimal` (the default: `paseka-engine`, `paseka-inbox`,
`paseka-tg`) or `full` (every user unit with the timers; `paseka.toml` then also gets `[memory]`
and `[garden]`, and the backup timer needs the packages `restic` and `sqlite3`). Every answer has a flag for a run without a terminal: `sh -s -- --tag <tag>
--profile full --lang en --token-file <file> --owner-id <id> --bot-name <name>`. To install
something other than a published release, `--release-dir <release-dir>` takes an unpacked release
directory, such as the CI artifact below, from a checkout: `deploy/bootstrap.sh --release-dir <release-dir>`. A second run with the
same answers changes nothing and says so. A rerun keeps every section, key and value of the
current `paseka.toml`, offers its `engine.language` as the language's default, rewrites only the
keys of the answers, adds the template's keys it lacks,
and keeps a replaced file as `paseka.toml.bak.<UTC time>`. `--uninstall` stops and disables the
units it enabled, removes the binaries, units and install record `install.sh` wrote, and keeps
`paseka.toml`, the token file and the state directory. The engine still needs the qb gateway,
which root mode below sets up; without its socket the account install says so in one line.

As root, with `--user <account>`, it creates the account with its home (or takes an existing
one), turns its linger on, starts `user@<uid>.service`, asks the questions itself and runs the account install above as that
account in its own user manager, the token handed over in a file only the account reads. It
refuses, before writing anything, a symbolic link or a file of another owner among the account's
`~/.config`, `~/.config/paseka`, `paseka.toml` and token file. It also sets qb up in qb's own
formats at the pin of `ecosystem.lock` (ADR-0114 section 2): `/usr/local/bin/qb` from the pinned
release artifact after its sha256 check (a qb of that version or higher is kept and named; a
mismatched download is refused before any write), the group `qb-clients` with the account in it,
qbd's units `qbd.socket` and `qbd.service` from qb's source archive at the pin with a minimal
`/etc/qb/qbd.toml` (one vendor, one Claude subscription login, the role of route `main`, the
gateway as a client by `bearer_sha256`), and, as the account, `~/.config/qb/gateway.toml` with
the route `main` that `paseka.toml` names, the qbd bearer and the credential directory (0600 and
0700) and qb's user unit `qb-gateway.service`, enabled. With a terminal it then runs `qb login`
as the account: open the printed URL on any device, sign in with the Claude account of the
subscription and paste the `code#state` the page shows (not echoed). When the credential exists
it skips the login and says so. Without a terminal, or when `qb login` fails because the paste
was skipped or wrong, the install still ends with its summary line and exit 0, after one warning
line that the model is not signed in and the command to paste as root later: it runs `qb login`
as the account with the account's `XDG_RUNTIME_DIR`, which `su - <account>` leaves unset, and
reloads the account's `qb-gateway.service`. A `/etc/qb/qbd.toml` it did not write is refused: it
sets qbd up only where there is none.

The default profile runs the engine in its user unit without a sandbox (ADR-0117): its tools read
and write what the account can and use `sudo` where the account has it, on any host, a fresh
Ubuntu 24.04 included. Pass `--profile system` only with `--sandbox` on a host whose user manager
cannot create namespaces (case (b) of `docs/runbooks/mvp-pilot-cutover.md` part 6.1; on Ubuntu
24.04 `/proc/sys/kernel/apparmor_restrict_unprivileged_userns` reading `1`): the sandbox does not
apply in the user unit there and does in the system unit; without `--sandbox` the system unit
protects nothing the user unit does not. `--profile system` installs instead the engine's system
unit and its qb proxy through `deploy/install.sh --system`, leaves the engine's user unit out with
the user drop-ins of that runbook's part 6.3, and enables the system engine; its output names
profile `system` and the system unit. `--sandbox` installs the engine's sandbox drop-ins, with `--profile system` also
`--deny <path>` for drop-in 10 and `--owner-full-access` for 40. Without root, `--user` and `--profile
system` are refused. `sudo sh -s -- --user <account> --uninstall` removes the system units, qb
binary, qbd files, group and gateway files it installed new, runs the account's uninstall and
turns linger off when it turned it on; it keeps the account, its home, `paseka.toml`, the token,
the state, the qb credentials and a qb or qbd that was there before, and names them. The record
is `/var/lib/paseka/bootstrap.<account>.record` (ADR-0114 section 2).

Verify and install the release `<tag>`, as the account that owns the deployment, from a checkout of
`<tag>` (`docs/runbooks/mvp-pilot-cutover.md` part 1.3):

```sh
gh release download <tag> --repo pasekahq/paseka --dir <download-dir>
(cd <download-dir> && sha256sum -c paseka-x86_64-unknown-linux-musl.tar.gz.sha256)
mkdir <release-dir> && tar -xzf <download-dir>/paseka-x86_64-unknown-linux-musl.tar.gz -C <release-dir>
(cd <release-dir> && sha256sum -c SHA256SUMS)   # compare with the release notes too
<checkout>/deploy/install.sh --verify <release-dir>
<checkout>/deploy/install.sh <release-dir>
```

A commit without a tag installs from its CI run instead: the artifact
`paseka-x86_64-unknown-linux-musl` on the run's summary page (Actions, the `CI` run of `<commit>`,
Artifacts; the download needs a GitHub login) holds the eleven binaries, the `connectors/test/`
tree and `SHA256SUMS`, which is also the `SHA256SUMS` notice of the `release` job, readable without
a login, beside the `toolchain` notice with the `rustc` and `cargo` versions the build used.
`unzip paseka-x86_64-unknown-linux-musl.zip -d <release-dir>` replaces the download, its `.sha256`
check and `tar` above, from a checkout of `<commit>`. `ci/release.sh <out-dir>` in a checkout of a
tag or commit, with that toolchain, its musl target and `musl-tools`, builds the same files and
`SHA256SUMS`.

The script needs no root: it checks every file of `SHA256SUMS` before it copies anything, puts the
binaries into `$HOME/.local/bin` (mode 0755) and the units of `deploy/systemd` into
`$XDG_CONFIG_HOME/systemd/user` (default `$HOME/.config/systemd/user`, mode 0644), and leaves a
file with the same bytes as it is, so a second run changes nothing. It keeps the install record
`$HOME/.local/bin/paseka-install.record` and, before it copies a binary, names the installed ones
replaced outside it (`docs/runbooks/mvp-pilot-cutover.md` part 1.3). It installs no connector and
not `paseka-priv`, whose sum it checks: the privileged helper is installed by the owner as root to
`/usr/local/lib/paseka/` with its system unit and policy (`docs/runbooks/mvp-pilot-cutover.md`
part 5.2, ADR-0073). It
never writes `paseka.toml` or a secret and never calls `systemctl`; it prints the `systemctl --user`
commands to run next. On a failure it exits 1 with one line `install.sh: <step>: <reason>`.
A host whose install still runs under the core's old names (ADR-0113) moves to these names by
[docs/runbooks/host-migration-to-paseka.md](docs/runbooks/host-migration-to-paseka.md).

After the install and `systemctl --user enable --now` of the units (see
[systemd user units](#systemd-user-units)), `paseka doctor [--config PATH]` checks the host in one
run and prints one line per check, `ok <check>: <observed>` or `FAIL <check>: <observed>, <what to
do>`: the kernel is at least 6.2 (`uname -r`), systemd at least 253 (`systemctl --version`), every
enabled paseka user unit is active (`systemctl --user`, naming the others; with `XDG_RUNTIME_DIR`
unset, as `su - <account>` leaves it, through `/run/user/<uid>` when the account owns it, else
`FAIL units` naming that missing directory, the account's user manager not running, and
`loginctl enable-linger`), and so is every
enabled paseka system unit of this install: `--profile system`'s engine and qb proxy socket,
whose engine names this `paseka.toml`, and the root helper `paseka-priv` (a dead one is `system
<unit> (inactive)` with its `systemctl status` and `journalctl -u`), every socket `paseka.toml`
names exists and takes a connection (a socket file left by a dead daemon is `connect: Connection
refused`), the qb gateway answers C4G `health` and the routes the turns run on
(`engine.default_route`, and `engine.compression.route` and `engine.no_ask_guard.route` when set)
are `ready` in its `GET /v1/model/routes` (an unknown or `unavailable` route names the login command
below), and
a login of the account's gateway config `~/.config/qb/gateway.toml` (the one `deploy/bootstrap.sh`
writes) that can serve them has its credential file: qb reads a login that was never signed in
`ready` until the first turn, so on a fresh install before `qb login` the line is `FAIL qb: ...,
route main ready, but the model is not connected: login anthropic-1 has no credential at <path>
(qb login not done), sign the gateway in (...), run as this account: stty -echo; qb login --config
$HOME/.config/qb/gateway.toml anthropic-1 && XDG_RUNTIME_DIR=/run/user/$(id -u) systemctl --user
reload qb-gateway.service; stty echo`, a command to paste as printed into any shell of the account,
`su - <account>` included (doctor only looks the file up, never reads it;
without that gateway config the line says the credential was not checked; ADR-0121), and the bot token answers `getMe` (through `paseka-tg getme` beside it, which prints the bot's name and never the
token). A check that cannot run is a `FAIL` naming why; it exits 0 only when every check is `ok`,
else 1.

To report a fault, `paseka report export [--config PATH] [--out PATH]` collects the engine's event
journal (`engine.events_file`, on in an owner install) into one 0600 file and prints its path. The
journal holds event types, times, durations, counts, error classes and the build version, never
conversation text (ADR-0116); nothing is sent, the owner sends the file by hand.

`<checkout>/deploy/install.sh --connector test --dir <connectors-dir> <release-dir>` checks the
same way and installs the one connector into `<connectors-dir>/test/` (`connector.json` mode 0644,
its binary 0755); a name the release does not hold is refused. Connecting it stays the owner's
`paseka.toml`: `connectors.dir`, `test` in `connectors.enabled`, and `memory.socket`. The runner
puts the items into the archive daemon `paseka-memory`, released and installed with the others.

## Secrets the assistant uses without seeing them

Stash level 1 ([ADR-0128](docs/architecture/adr/0128-stash-level-1.md)) keeps passwords, tokens
and keys out of the chat, the engine's journal and the model's context:

1. Send `/secret` to the bot. It answers with a button `🔐 Add a secret` (`🔐 Добавить секрет`);
   the link works once, for 15 minutes.
2. The button opens a form (a static page on GitHub Pages, `stash.form_url` names another): a
   name such as `github_token`, an optional comment, and the value, multi-line for a key file.
   The value is encrypted on the phone to a one-time key of your server and comes back through
   Telegram, which only carries the ciphertext. The bot answers that the secret is saved.
3. Ask the assistant to use it by name ("push with my github_token"). It writes
   `{{secret:github_token}}` where the value belongs; the value is filled in only when the command
   runs or the file is written, and any value in a tool's output comes back to the model as its
   `{{secret:NAME}}`.

`/secrets` lists the names and comments, `/secret_delete NAME` deletes one. The store is
`$HOME/.local/state/paseka/telegram/stash` (or `stash.dir`): `secrets.json` with every value
encrypted under the key file beside it, both 0600, and backed up with the rest of the state. The
key lies on the same host: this keeps values out of plain-text files, backups read as text, the
chat and the model, but it does not stop root or the assistant itself, which level 1 trusts.

## systemd user units

[`deploy/systemd/`](deploy/systemd) holds the user units `paseka-inbox.service`,
`paseka-engine.service`, `paseka-tg.service` (ADR-0042), `paseka-connectors.service`, the connector
runner's `paseka-connectors serve` (ADR-0056), `paseka-memory.service`, the archive's
`paseka-memory serve` (ADR-0070), `paseka-hive-mcp.service` (ADR-0071) and `paseka-garden.service`, the
garden's `paseka-garden serve` with its embedder helper (ADR-0075), and the oneshot
`paseka-night.service` with its timer `paseka-night.timer`, the night gardener `paseka-engine night`
(ADR-0078), the oneshot `paseka-uncertain.service` with its timer `paseka-uncertain.timer`, the
uncertain alerter `paseka-tg uncertain` (ADR-0097), and the oneshot `paseka-hive-watchdog.service` with
its timer `paseka-hive-watchdog.timer`, the hive's stall watchdog `hive.py watchdog` (ADR-0101), and the
oneshot `paseka-backup.service` with its timer `paseka-backup.timer`, the backup
`paseka-backup backup` (ADR-0118). They run as the account that owns the deployment,
start `paseka-engine` before the inbox and the channel, restart a daemon that exits non-zero, and
allow writes only to these directories, in the layout of ADR-0042 section 3:

| Directory | Holds |
|---|---|
| `<state>/paseka/inbox` | `inbox.root` |
| `<state>/paseka/engine` | `engine.journal`, `engine.terminal_output`, `engine.web_store`, `engine.no_ask_guard.log`, `engine.memory_file`, `engine.user_file`, `engine.skills_dir` |
| `<state>/paseka/telegram` | `telegram.attachments_dir` |
| `<state>/paseka/connectors` | `connectors.state`, `connectors.log` |
| `<state>/paseka/memory` | `memory.archive` |
| `<state>/paseka/garden` | `garden.store`, `garden.core_file` |
| `<state>/paseka/night` | `night.state` |
| `<runtime>/paseka` | `inbox.socket`, `engine.c6_socket`, `memory.socket`, `garden.socket` |
| `<runtime>/paseka-connectors` | `connectors.run_dir` |

`<state>` is `$XDG_STATE_HOME` (default `$HOME/.local/state`), `<runtime>` is `$XDG_RUNTIME_DIR`,
and each unit reads `$XDG_CONFIG_HOME/paseka/paseka.toml` (default `$HOME/.config/paseka/paseka.toml`)
through `PASEKA_CONFIG`. `deploy/install.sh` (see [Release and install](#release-and-install))
puts the binaries into `$HOME/.local/bin` and the units into `$XDG_CONFIG_HOME/systemd/user/`
(default `$HOME/.config/systemd/user/`); then, as that account:

```sh
systemctl --user daemon-reload
systemctl --user enable --now paseka-engine.service paseka-inbox.service paseka-tg.service
~/.local/bin/paseka status
~/.local/bin/paseka doctor
```

A written path outside the table needs its directory in a drop-in
(`systemctl --user edit <unit>`, `ReadWritePaths=<dir>`). The units' mount options need a host
that lets the user manager create unprivileged user namespaces.

`paseka-engine.service` is the exception (ADR-0117): by default it has no sandbox and runs as a
plain process of the account, so the engine's tools read and write what the account can and run
`sudo` where the account's sudoers allows it; paseka writes no sudoers rule. Its sandbox, the
hardening of the other units with `NoNewPrivileges=yes`, `ProtectSystem=strict`, the system call
filter and the writes limited to the table, is the drop-in
[`paseka-engine.service.d/05-sandbox.conf`](deploy/systemd/paseka-engine.service.d/05-sandbox.conf),
which `deploy/install.sh --sandbox <release-dir>` (or `deploy/bootstrap.sh --sandbox`) adds; a run
without `--sandbox` keeps an installed one and names it. With the sandbox root commands go through
`paseka-priv` (`docs/runbooks/mvp-pilot-cutover.md` part 5). The engine's system unit has the same
option: `deploy/install.sh --system <account> [--sandbox ...]` (part 6.3).

`paseka-connectors.service` starts each run as a transient unit of the same manager through
`systemd-run --user`, so it allows `AF_UNIX`, `AF_INET` and `AF_INET6` (the user bus, C10 on
`memory.socket`, the broker's TCP connections). A stop sends SIGTERM to `serve` alone
(`KillMode=mixed`), which stops its runs' units, writes their records and exits 0 within
`TimeoutStopSec=30s`. Once `paseka.toml` has `[connectors]` and `memory.socket`:
`systemctl --user enable --now paseka-connectors.service`.

`paseka-memory.service` allows `AF_UNIX` only (its socket and the engine's C6 socket). It starts
after the engine when both start, and without it too: a failed pull is no failure to start, and
C10 `health` names it. Once `paseka.toml` has `[memory]`:
`systemctl --user enable --now paseka-memory.service`, then restart the engine so its archive tools
reach `memory.socket`. Setting it up and importing the old runtime's history:
[docs/runbooks/memory-archive.md](docs/runbooks/memory-archive.md).

`paseka-garden.service` allows `AF_UNIX` only (its socket and the inbox's) and starts the embedder
helper as its child, inside its limits. It starts without the embedder, its model and ONNX
Runtime: `health` then answers `dense: off` and `search` is lexical. Once `paseka.toml` has
`[garden]`: `systemctl --user enable --now paseka-garden.service`. Enabling it, adding the
embedder and moving from a hand-made unit:
[docs/runbooks/garden-service.md](docs/runbooks/garden-service.md).

`paseka-night.service` runs `paseka-engine night` once: it clears the garden's forget queue, sorts the
seedbed and the history of the archive sources `night.sources` into the garden through the model
on `night.route`, within `night.max_usd` a run, and exits. It allows `AF_UNIX` only (the gateway,
the garden and the archive) and has no `[Install]`; `paseka-night.timer` starts it each night. Once
`paseka.toml` has `[night]`, after a dry run: `systemctl --user enable --now paseka-night.timer`.
[docs/runbooks/night-gardener.md](docs/runbooks/night-gardener.md).

`paseka-uncertain.service` runs `paseka-tg uncertain` once: it asks the owner inbox over C1 for its
`uncertain` events and tells the owner through the bot when one is new, every 24 h while any stay,
and when the inbox cannot be read; it keeps what it told in `<state>/paseka/uncertain`. It has no
`[Install]`; `paseka-uncertain.timer` starts it every 10 minutes and is enabled with the inbox and
the channel.

`paseka-hive-watchdog.service` runs the hive's `hive.py watchdog` once: it sends the hive's overdue
stall alerts through `paseka-tg notify`, checks the stall conditions of the hive config's
`[watchdog]` and publishes an alert for each new one to the owner inbox. The interpreter, `hive.py`
and the hive's config come from `$XDG_CONFIG_HOME/paseka/hive-watchdog.env` (`HIVE_CLI`,
`HIVE_CONFIG`), and a drop-in names the directory of the hive's store in `ReadWritePaths=`. It
allows `AF_UNIX`, `AF_INET` and `AF_INET6` and has no `[Install]`; `paseka-hive-watchdog.timer`
starts it every 5 minutes: [docs/runbooks/mvp-pilot-cutover.md](docs/runbooks/mvp-pilot-cutover.md)
part 7.

`paseka-backup.service` runs the release binary `paseka-backup backup` once (ADR-0118): it reads
`$XDG_CONFIG_HOME/paseka/backup.toml` and the module manifests `backup.d/*.toml` beside it, the
paseka state, config and model directories and qb's directories built in, copies each SQLite
database it finds there with SQLite's online backup API into its spool, reusing an unchanged copy,
and makes one restic snapshot per repository, by default the local repository
`~/.local/share/paseka-backup/repo`, or copies the snapshot of a repository's `copy_from` source,
then applies the retention and checks the repository. It needs the Ubuntu package `restic` 0.16 or
newer and refuses to run while a `backup.env` of ADR-0115 exists. The unit runs at `Nice=19`, idle
IO and `SCHED_BATCH` within `MemoryHigh=2G`, `MemoryMax=3G`, `TasksMax=128` and 8 h, allows
`AF_UNIX`, `AF_INET`, `AF_INET6` and `AF_NETLINK` for remote repositories, writes only the default
repository, the state directory and its cache directory plus the directories of the drop-in
`paseka-backup.service.d/20-paths.conf` whose lines `paseka-backup plan` prints, and has no
`[Install]`; `paseka-backup.timer` starts it each night: `systemctl --user enable --now
paseka-backup.timer`. Setting it up and restoring:
[docs/runbooks/backup-restore.md](docs/runbooks/backup-restore.md).

## Budgets

| | Limit |
|---|---|
| `paseka` CLI binary (static) | ≤ 512 KiB |
| `paseka --version` peak RSS / cold start / syscalls | ≤ 1 MiB / ≤ 3 ms / ≤ 40, no file opens |
| `paseka-inbox` daemon (static) | ≤ 2.5 MiB binary, ≤ 4 MiB peak RSS, ready ≤ 10 ms, 0 wake-ups when idle, publish p99 ≤ 50 ms, ≤ 128 KiB written per event |
| `paseka status` run | 1 file opened (`paseka.toml`), ≤ 4 MiB peak RSS |
| `paseka-engine` (static) | ≤ 4 MiB binary, ≤ 4 MiB peak RSS and 0 wake-ups while `run` waits for the gateway and while `serve` is idle, `session_search` p50 ≤ 20 ms over 100 sessions of 100 messages |
| `paseka-web` helper (static) | ≤ 2 MiB binary, ≤ 80 MiB peak RSS for a `web_extract` reply near the 16 MiB cap |
| `paseka-tg` channel (static) | ≤ 2.5 MiB binary, ≤ 4 MiB peak RSS and 0 wake-ups while blocked in `getUpdates` |
| `paseka-garden` daemon (static) | ≤ 2.5 MiB binary, ≤ 4.25 MiB peak RSS, ready ≤ 10 ms, 0 wake-ups when idle, `pointers` p50 ≤ 10 ms and `search` p50 ≤ 20 ms on 2,000 facts, ≤ 128 KiB written per seedbed write and per processed record |
| `paseka-garden-embed` helper (static, released; its glibc build with `onnx` is not released) | ≤ 2 MiB binary; the glibc build linked only to glibc's own libraries |
| `paseka-backup` (static) | ≤ 2 MiB binary, its own peak RSS ≤ 24 MiB in a run that copies a 64 MiB WAL database |
| `paseka-memory` daemon (static) | ≤ 2.5 MiB binary, ≤ 4 MiB peak RSS, ready ≤ 10 ms, 0 wake-ups when idle, `put` p50 ≤ 10 ms and `search` p50 ≤ 20 ms on 10,000 items, ≤ 128 KiB written per stored `put` |
| `paseka-connectors` daemon (static) | ≤ 2.5 MiB binary, ready ≤ 10 ms, 0 wake-ups with nothing due, ≤ 4 MiB peak RSS after 100 runs and after one MCP page of ten items of 1 MB (1,000,000 bytes) and one of 2 MiB over the cap, ≤ 16 KiB written per run |
| `paseka-api` daemon (static, with the web client) | ≤ 1.5 MiB binary, ≤ 4 MiB peak RSS after 200 requests with answers of 256 KiB, ready ≤ 10 ms, 0 wake-ups when idle |
| each future daemon | ≤ 2.5 MiB binary, ≤ 4 MiB RSS, 0 wake-ups when idle |

## Tooling

`cargo xtask <command>`:

- `arch` — crate-graph boundaries and source rules;
- `gen-contracts [--check]` — generate Rust types from `contracts/`;
- `contracts [--base REV]` — validate schemas and fixtures, compatibility against `REV`;
- `module-map [--check]` — regenerate the module map;
- `adr [--base REV]` — ADR format and "architecture changes need an ADR";
- `check` — all of the above in check mode.

## Contribute

Outside contributions are welcome. The project is built by AI agents with human review; if you have spare tokens, help us finish it.

- Find a task: [`help wanted`](https://github.com/pasekahq/paseka/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22), [`good first issue`](https://github.com/pasekahq/paseka/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22), [`token-heavy`](https://github.com/pasekahq/paseka/issues?q=is%3Aissue+is%3Aopen+label%3Atoken-heavy) (big tasks), or [`help wanted` across pasekahq](https://github.com/issues?q=is%3Aopen+is%3Aissue+org%3Apasekahq+label%3A%22help+wanted%22).
- Every issue says where to start, how to check locally and when it is done; sizes are `size/S`, `size/M`, `size/L`.
- Claim an issue by commenting on it or asking to be assigned (label `claimed`); a claim is released after 14 days without a PR. One issue — one PR.
- Contributions are accepted under AGPL-3.0-only (inbound = outbound, GitHub ToS D.6); there is no CLA and no sign-off is needed. See [CONTRIBUTING.md](CONTRIBUTING.md).
- Plans: the public [ROADMAP](ROADMAP.md) (alpha → beta, with the open issues of each stage); the maintainers' sprint plan is in [docs/roadmap.md](docs/roadmap.md). Tests need no servers of ours: see [Checks in CONTRIBUTING.md](CONTRIBUTING.md#checks).

## License

Copyright (C) 2026 the paseka contributors.

Licensed under the [GNU Affero General Public License v3.0 only](LICENSE) (SPDX: `AGPL-3.0-only`).
If you run a modified `paseka` for users over a network, section 13 asks you to offer them its source.
Third-party notices are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

Contributions are accepted under the same license (inbound = outbound, GitHub ToS D.6); there is no CLA and no sign-off is needed; see [CONTRIBUTING.md](CONTRIBUTING.md).
