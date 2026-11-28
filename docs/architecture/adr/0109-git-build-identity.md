# ADR-0109: Every released binary carries its git build identity, and `ulei status` names each daemon's (C6 0.15.0)

Status: accepted
Date: 2026-11-28
Affects: crates/contracts, crates/core, crates/engine, crates/channels, crates/memory, crates/garden, crates/garden-embed, crates/hive-mcp, crates/priv, ci/release.sh, ci/units_run.py, .github/workflows/ci.yml, contract:C6, dep:ulei-contracts

Amends ADR-0042 section 10 (what the release embeds and what stays reproducible), ADR-0073
section 1 and ADR-0104 (a dependency of `ulei-priv` and `ulei-garden-embed`), and the status
lines of ADR-0040 section 5 and ADR-0074.

## Context

- Every binary printed the workspace version of `Cargo.toml`, `0.0.1`, for every commit. A host
  whose binaries were replaced one by one could not tell which commit each daemon runs.
- `ulei status` named the version of the inbox (C1 `health`) and of qb only. The engine's C6
  `is_idle` answer carried none, and the `ulei-hive-mcp` probe reads only the status line of an
  unauthenticated answer, so it never holds the server's token.
- `ci/release.sh` builds twice and requires identical `SHA256SUMS` (ADR-0042 section 10), and a
  crate's binary had the same sha256 across commits that did not touch it.
- The repository has no tag yet.

## Decision

### 1. The identity

The build identity is `git describe --tags --long --dirty` of the checkout:
`<tag>-<commits since the tag>-g<short sha>`, with `-dirty` when a tracked file differs from the
commit. On a history without a reachable tag it is `untagged-<commits in the history>-g<short
sha>[-dirty]`, the commit count from `git rev-list --count HEAD`, so both forms have the same four
parts. The short sha is git's abbreviation, at least 7 hex digits. Each of the eleven released
binaries answers `--version` with `<name> <identity>` and exit 0.

### 2. Where it is computed

`ci/release.sh` computes the identity once, before both builds, and exports it as
`ULEI_BUILD_VERSION`. `ulei-contracts` holds `BUILD_VERSION`, the variable's value read with
`option_env!` at compile time, and every binary prints that constant. No crate has a build script
for it: binary packages have none (ADR-0104), and a build script would run git per crate and have
to track the index for the dirty flag.

`ci/release.sh` fails before any build with one annotation
`release: cannot obtain the build identity: <reason>` when the checkout is shallow, when git cannot
describe it, or when a reachable tag exists and `git describe --tags --long --dirty` still fails;
an identity outside the shape `<part>-<digits>-g<hex>[-dirty]` fails the same way. Jobs `release`
and `systemd-units` check out the whole history with its tags.

### 3. A build without the variable

A cargo build without `ULEI_BUILD_VERSION`, inside or outside a git checkout, the test and budget
builds of CI included, prints `<name> unreleased`; an empty value counts as unset. A build that
sets the variable by hand carries that value; `ci/release.sh` is the one place that derives it from
git.

### 4. Rebuilds

rustc records an environment variable read by `option_env!` in the dep-info of the crate that
reads it, and cargo rebuilds that crate when the value changes. A new identity rebuilds
`ulei-contracts` and every crate that depends on it; the same identity reuses the build.

### 5. Reproducibility

The same commit, dirty state and toolchain give the same `SHA256SUMS`; the release job's rebuild
from a clean target directory gets the same identity and must still match byte for byte. A
binary's sha256 now changes on every commit, also for a crate the commit does not touch, because
the identity names the commit. That is the purpose: the bytes of a binary tell which commit it was
built from. The comparison across commits remains available by building both with the same
`ULEI_BUILD_VERSION`, the only input of the release that names the commit.

### 6. What the daemons report

- `ulei-inbox`: C1 `health` `version` is `ulei-inbox <identity>`.
- `ulei-engine`: C6 0.15.0 adds the optional `IdleStatus.version`; the engine sends
  `ulei-engine <identity>` on every `is_idle` answer.
- `ulei-memory`: C10 `health` `version` is `ulei-memory <identity>`.
- `ulei-garden`: C7 `health` `version` is `ulei-garden <identity>`.
- `ulei-web`: every request it sends carries `User-Agent: ulei-web/<identity>`.
- `ulei-hive-mcp`: every HTTP answer carries `Server: ulei-hive-mcp <identity>`, the `401` of an
  unauthenticated request included; `initialize` names `<identity>` as `serverInfo.version`.
- `ulei status` appends ` (<version>)` to the `up` line of the inbox, the engine, `ulei-hive-mcp`
  and qb, taken from that daemon's answer and never from a binary on disk. A daemon whose answer
  names none gets no suffix.

### 7. The release job's notice

`ci/release.sh` runs `--version` of every released binary and writes one notice `versions` with
the eleven lines; a binary that answers anything but `<name> <identity>` is an error annotation
naming it and fails the job. `ci/units_run.py` requires the `hive-mcp` line of `ulei status` to
name the version the installed `ulei-hive-mcp --version` prints.

### 8. Dependencies

`ulei-priv` and `ulei-garden-embed` depend on `ulei-contracts` for `BUILD_VERSION` alone.

## Consequences

- `IdleStatus` is closed, so `ulei-inbox`, which decodes it, and `ulei-engine` deploy together
  for C6 0.15.0, as they do from one release.
- Development binaries print `unreleased`; a reviewer reads the identity of a CI build from the
  `versions` notice of job `release`.
- A host's mixed set of daemons shows in one `ulei status`.
