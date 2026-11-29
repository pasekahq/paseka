# ADR-0114: One command installs paseka for the owner's account, and `engine.bot_name` names the bot

Status: accepted
Date: 2026-11-29
Affects: deploy/bootstrap.sh, deploy/paseka.toml.in, ci/bootstrap_run.py, .github/workflows/ci.yml, README.md, crates/engine, contract:C9

Builds on ADR-0042 section 10 (the release and `deploy/install.sh`) and ADR-0112 (the GitHub
release assets).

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

A POSIX sh script for the owner's account, without root, run from a checkout or read from a pipe
(`curl -fsSL .../deploy/bootstrap.sh | sh`). Its whole body is one function called on the last
line, so a truncated download runs nothing.

- Release: `--tag TAG`, else the newest release of `GET /repos/pasekahq/ulei/releases?per_page=1`,
  prereleases included; none is one error line naming `--release-dir`. The archive must match its
  `.sha256` line before it is unpacked into a temporary directory. `--release-dir DIR` takes an
  unpacked release directory instead. `install.sh --verify` checks `SHA256SUMS` before anything is
  written; `install.sh` then installs. The script copies none of `install.sh`'s logic.
- Its own files: `install.sh`, `deploy/systemd/` and `deploy/paseka.toml.in` come from the script's
  directory when it holds them, else from GitHub's source archive of TAG, which is fetched over
  HTTPS like the script itself. `--release-dir` without a checkout is refused.
- Answers: language, bot token, owner id, bot name, each with a flag. Prompts and answers go
  through `/dev/tty`; the token is read without echo and never printed. The language is asked first
  and picks the default name (`Ботик` for `ru`, `Buzz` for `en`) and the text of a SOUL.md the
  script writes only when none exists. A rerun keeps the current token, id and name by default.
- Files: `paseka.toml` from the one template `deploy/paseka.toml.in`, with the paths of
  `$XDG_STATE_HOME/paseka` and `$XDG_RUNTIME_DIR/paseka` of ADR-0042 section 3 and runbook part
  1.4's key set, and `telegram.token` beside it, both mode 0600. A `paseka.toml` of other bytes is
  kept as `paseka.toml.bak.<UTC time>` before it is replaced.
- Profiles: `minimal` (`paseka-engine`, `paseka-inbox`, `paseka-tg`; the default, or the profile of
  the previous run) and `full` (every user unit `install.sh` installs, the timer-run services
  through their timers; the template's `#full` lines add `[memory]` and `[garden]`). The script
  enables and starts the units of the profile, restarts the enabled ones when a binary, a unit,
  `paseka.toml` or the token changed, and disables those of the other profile. A run that changes
  nothing calls no `systemctl` and says so.
- `bootstrap.record` beside `paseka.toml` keeps the profile, the units the script enabled and the
  unit files `install.sh` reported as `installed` (new, not `replaced` or `unchanged`).
  `--uninstall` disables and stops those units, removes those unit files, the binaries the install
  record names and both records, and keeps `paseka.toml`, the token file and the state directory.
  A slice that was on the host before stays.
- The root-side setup (the account, linger, the engine's system unit, qb) is not part of it.

### 2. `engine.bot_name`

C9 0.20.0 adds the string key `engine.bot_name` (environment `PASEKA_ENGINE_BOT_NAME`). When it
is set, the stable tier of the system prompt carries the line `Your name is <name>.` right after
SOUL.md; unset, the prompt is byte for byte what it was. This is a deviation from the reference
agent's system prompt (`agent/system_prompt.py`, `build_system_prompt_parts`), which has no name
setting: the installer asks for the name and the owner renames the bot in `paseka.toml` without
editing SOUL.md.

### 3. Test

`ci/bootstrap_run.py`, stdlib, in job `release` on that job's release directory: a loopback HTTP
server stands for GitHub and its API (base URLs by `--github`/`--github-api` or
`PASEKA_GITHUB`/`PASEKA_GITHUB_API`), `systemctl` records its calls, HOME is a scratch directory
and no terminal is attached.

## Consequences

- The README's install section starts with the one command; runbook part 1.3 stays the manual path.
- The script fetches its own files from the tag's source archive, which no checksum of the release
  covers; the trust is the same HTTPS fetch as the script's.
- `default_route` and `engine.compression.route` are `main` and `qb.socket` is
  `$XDG_RUNTIME_DIR/qb-gateway/gateway.sock`: the engine runs once the root-side setup provides
  that gateway and route.
