# ADR-0114: One command installs paseka for the owner's account, and `engine.bot_name` names the bot

Status: accepted
Date: 2026-11-29
Affects: deploy/bootstrap.sh, deploy/paseka.toml.in, ci/bootstrap_run.py, .github/workflows/ci.yml, README.md, crates/engine, contract:C9

Builds on ADR-0042 section 10 (the release and `deploy/install.sh`), ADR-0112 (the GitHub
release assets) and ADR-0069 and ADR-0111 (the engine's system unit and `install.sh --system`).

## Context

- An owner install is today the manual steps of runbook `mvp-pilot-cutover.md` parts 1.3 and 1.4:
  download, two checksum checks, `install.sh --verify`, `install.sh`, a hand-edited `paseka.toml`
  and token file, then `systemctl --user`.
- The release holds the binaries only; `install.sh`, the units and any template live in the
  repository.
- No C9 key names the assistant. The reference agent has no such setting either: its name lives
  in SOUL.md, which the owner writes.

## Decision

### 1. `deploy/bootstrap.sh`

A POSIX sh script for the owner's account, run as that account (or as root, section 2), from a
checkout or read from a pipe (`curl -fsSL .../deploy/bootstrap.sh | sh`). Its whole body is one
function called on the last line, so a truncated download runs nothing.

- Release: `--tag TAG`, else the newest release of `GET /repos/pasekahq/ulei/releases?per_page=1`,
  prereleases included; none is one error line naming `--release-dir`. The archive must match its
  `.sha256` line before it is unpacked into a temporary directory. `--release-dir DIR` takes an
  unpacked release directory instead. `install.sh --verify` checks `SHA256SUMS` before anything is
  written; `install.sh` then installs. The script copies none of `install.sh`'s logic.
- Its own files: `install.sh`, `deploy/systemd/` and `deploy/paseka.toml.in` come from the script's
  directory when `$0` names a readable file `bootstrap.sh` beside them, else from GitHub's source
  archive of TAG, which is fetched over HTTPS like the script itself. A shell reading the script
  from a pipe has its own name in `$0`, so a current directory holding such files is never used.
  `--release-dir` without a checkout is refused.
- Answers: language, bot token, owner id, bot name, each with a flag. Prompts and answers go
  through `/dev/tty`; the token is read without echo and never printed. The language is asked first
  and picks the default name (`Ботик` for `ru`, `Buzz` for `en`) and the text of a SOUL.md the
  script writes only when none exists. A rerun keeps the current token, id and name by default.
- Files: `paseka.toml` from the one template `deploy/paseka.toml.in`, with the paths of
  `$XDG_STATE_HOME/paseka` and `$XDG_RUNTIME_DIR/paseka` of ADR-0042 section 3 and runbook part
  1.4's key set, and `telegram.token` beside it, both mode 0600. A rerun starts from the current
  `paseka.toml`: it keeps every line, so every section, key, value and comment the owner wrote,
  replaces only the lines of the keys of the answers (`engine.bot_name`, `engine.owner_session`,
  `telegram.owner_ids`, `telegram.token_file`) and adds the template's keys the file lacks to
  their tables. A table of the template written as a dotted key, an inline table or an array of
  tables, which an added key would duplicate, is refused before any write with one line naming
  them. A `paseka.toml` of other bytes is kept as `paseka.toml.bak.<UTC time>` before it is
  replaced.
- Profiles: `minimal` (`paseka-engine`, `paseka-inbox`, `paseka-tg`; the default, or the profile of
  the previous run) and `full` (every user unit `install.sh` installs, the timer-run services
  through their timers; the template's `#full` lines add `[memory]` and `[garden]`). The script
  enables and starts the units of the profile, restarts the enabled ones when a binary, a unit,
  `paseka.toml` or the token changed, and disables those of the other profile. A run that changes
  nothing calls no `systemctl` and says so.
- `--system-engine`, once root installed the engine's system unit (section 2), leaves
  `paseka-engine.service` out of the profile's units, disabling it when it was enabled, and
  installs the user drop-ins of runbook part 6.3: `user-engine-off.conf` as
  `paseka-engine.service.d/90-system-unit.conf` and `client-no-userns.conf` as
  `<unit>.service.d/90-system-engine.conf` of `paseka-inbox`, `paseka-tg`, `paseka-memory`,
  `paseka-garden`, `paseka-night` and `paseka-uncertain`. A rerun keeps it. Without the system
  unit it is refused.
- `bootstrap.record` beside `paseka.toml` keeps the profile, the engine mode, the units the script
  enabled, and the unit files `install.sh` reported as `installed` (new, not `replaced` or
  `unchanged`) and the drop-ins it installed new. `--uninstall` disables and stops those units,
  removes those unit files and drop-ins (and a drop-in directory left empty), the binaries the
  install record names and both records, and keeps `paseka.toml`, the token file and the state
  directory. A slice that was on the host before stays.
- Run as the account, `--user`, `--profile system`, `--deny` and `--owner-full-access` are refused
  with one line naming the need for root.

### 2. Root mode

Run as root (`curl ... | sudo sh -s -- --user NAME`), the same script sets up the account and runs
the account install of section 1 as that account. Root without `--user` is refused with one line;
nothing installs into root's home.

- The account: `useradd --create-home --user-group` when NAME does not exist, else the existing
  one (not uid 0). Its linger is turned on unless `/var/lib/systemd/linger/NAME` exists, and
  `systemctl start user@<uid>.service` waits for its manager.
- The answers are asked by root, with the account's current `paseka.toml` and token file as the
  defaults, before anything is written. The release, `deploy/` and the token go into a temporary
  directory owned by NAME; root runs nothing from it, so the account cannot change what root
  executes. `install.sh --verify` and then `bootstrap.sh` of that copy run as NAME through
  `runuser` with only `HOME`, `USER`, `LOGNAME`, `SHELL`, `PATH`, `LANG` and
  `XDG_RUNTIME_DIR=/run/user/<uid>`, the answers as flags and the token by `--token-file`: the
  token is on no command line, in no environment and in no output. Every file the account install
  writes is NAME's.
- Profiles `minimal` and `full` are the account's. Profile `system` (runbook part 6.1 case (b), for
  example Ubuntu 24.04) first runs `install.sh --system NAME --params FILE [--owner-full-access]`
  under umask 022, FILE written into the temporary directory from the `--deny PATH` flags
  (`PASEKA_HOST_DENY`) and nothing else, so drop-in 10 only with `--deny`, 30 never, 40 only with
  `--owner-full-access`; then `systemctl daemon-reload` when a file changed, the account install
  with `--profile minimal --system-engine`, and as root `systemctl enable --now
  paseka-engine.service` the first time, or on a change of the system files or of the account
  install the proxy's stop and the restart of `paseka-qb-proxy.socket` and the engine.
- `/var/lib/paseka/bootstrap.NAME.record` (0600) keeps the profile, whether the script turned
  linger on, and the system files and the drop-in directory `install.sh --system` installed new; a
  rerun keeps what it holds. A rerun without `--profile` takes the recorded one; leaving `system`
  for another profile is refused, naming `--uninstall`. `bootstrap.NAME.sh` beside it is the copy
  of the script that installed, which runs the account uninstall.
- `--uninstall` with `--user NAME`: disables and stops the recorded system units, removes the
  recorded files and the drop-in directory when it is empty, runs `bootstrap.NAME.sh --uninstall`
  as NAME in its manager, turns linger off only when the record says the script turned it on, and
  removes the record and the copy. It never removes the account, its home, `paseka.toml`, the token
  or the state, and names what it keeps. Without the record it says there is nothing to uninstall
  and changes nothing.
- qb (its binaries, `qbd`, the gateway and `qb login`) is not part of it.

### 3. `engine.bot_name`

C9 0.20.0 adds the string key `engine.bot_name` (environment `PASEKA_ENGINE_BOT_NAME`). When it
is set, the stable tier of the system prompt carries the line `Your name is <name>.` right after
SOUL.md; unset, the prompt is byte for byte what it was. This is a deviation from the reference
agent's system prompt (`agent/system_prompt.py`, `build_system_prompt_parts`), which has no name
setting: the installer asks for the name and the owner renames the bot in `paseka.toml` without
editing SOUL.md.

### 4. Test

`ci/bootstrap_run.py`, stdlib, with a loopback HTTP server standing for GitHub and its API (base
URLs by `--github`/`--github-api` or `PASEKA_GITHUB`/`PASEKA_GITHUB_API`) and no terminal. Mode
`account` runs in job `release` on that job's release directory: `systemctl` records its calls
and HOME is a scratch directory. Mode `root` runs in job `systemd-units` through `sudo` with the
real managers on a throwaway account it creates.

## Consequences

- The README's install section starts with the one command; runbook part 1.3 stays the manual path.
- The script fetches its own files from the tag's source archive, which no checksum of the release
  covers; the trust is the same HTTPS fetch as the script's.
- `default_route` and `engine.compression.route` are `main` and `qb.socket` is
  `$XDG_RUNTIME_DIR/qb-gateway/gateway.sock`: the engine runs once the root-side setup provides
  that gateway and route.
- In root mode from a pipe, the account install and its uninstall run the `bootstrap.sh` of the
  tag's source archive, so a tag's release installs with that tag's script.
- Profile `system` holds one account per host: the system unit's name is fixed.
