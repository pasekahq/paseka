# ADR-0153: The release cycle of paseka: a weekly Saturday release from a release branch, a monthly minor, one tag for the whole workspace

Status: accepted
Date: 2026-12-01
Affects: none
Amended by: ADR-0173 (amendment of 2026-12-07: no downgrades, so the release gate has no rollback step)
Amends: ADR-0112 (section 3, the tag's commit is an ancestor of `main`; section 6, a tag with `-` is a pre-release), ADR-0125 (section 3, when the `live` run runs)
Relates to: ADR-0154 (plugin distribution), ADR-0003 and `ecosystem.lock` (qb pinned as a class-1 product), ADR-0128 (`pasekahq/paseka-stash`), ADR-0129 (the C12 contract and its version range), ADR-0120 (signed releases), ADR-0068 section 5 (a compatibility promise kept by additive changes), ADR-0074 and `deploy/rollback.sh` (the rollback)

## Context

- The owner agreed this cycle in chat on 2026-12-01 (msg 15280, 15282, 15284), then fixed the
  weekday (msg 15286), when `alpha` ends (msg 15288) and the first scheduled release (msg 15293).
  It continues what he set on 2026-11-29 (msg 14466): changes pile up on `main` without a product
  build and test for each, and the release is the point where the version is built, evaluated
  and bumped.
- Today: a pushed `v*` tag on `main` becomes a GitHub release (ADR-0112), signed with keyless
  provenance (ADR-0120). Releases so far are `v0.1.0-alpha` to `v0.1.0-alpha.5`, cut by hand as
  needed. Every pull request runs the CI of `ci.yml`; the evals of ADR-0125 run by hand. The
  owner's own install (host 5wce) follows `main`.
- Heavy checks and builds run only in CI, never on 5wce (msg 15203).

## Decision

### 1. A weekly release on Saturday

- **Friday morning (EET, Europe/Nicosia):** the full run of the heavy checks plus the evals of
  section 3 on `main`. Friday is left to fix what it finds.
- After that run a release branch `release/0.M` is cut from `main`. Only fixes go into the
  branch. `main` keeps taking features: there is no freeze of `main`.
- **Saturday morning:** the release, if the gate of section 6 is all green. The owner works full
  time and wants the weekend to sort out problems calmly; that is why the day is Saturday.
- The first scheduled release under this cycle is **Saturday 2026-12-05**. Until then work goes on
  in small steps with at most one or two version bumps. Implementing the cycle (the CI jobs, the
  scheduled runs, the eval map, the release-branch guard) is a separate sprint starting
  2026-12-03, not this ADR.

### 2. Version numbers

- **One tag for all of paseka:** the engine, the plugins of this repository, the dashboard and
  the Hive. It is one cargo workspace and one CI build, so it has one version.
- **Weekly release:** the next patch, `0.M.P` → `0.M.(P+1)`.
- **Monthly release:** the next minor, `0.M.P` → `0.(M+1).0`, once a month, after the full eval
  set of section 3.
- **Hotfix:** the next patch, outside the schedule (section 5).
- **No letter suffix.** A number such as `0.2.1-a` is a semver pre-release, and a pre-release
  sorts *before* its release: `0.2.1-a < 0.2.1`. Updaters, cargo and GitHub would take such a
  hotfix for an older version than the release it fixes. A hotfix is therefore always a plain
  next patch. The same rule is why the release numbers carry no `-alpha.N` either: today's
  `v0.1.0-alpha.5` sorts before `v0.1.0`.
- **Separate repositories keep their own semver:** qb (`pasekahq/quota-balancer`, pinned in
  `ecosystem.lock`) and `pasekahq/paseka-stash`. Paseka pins them and bumps the pins only in the
  weekly window, so a pin change is tested by the Friday run like any other change.
- **Compatibility between the parts is the contract versions** (C6, C12 and the others of
  `docs/dev/contracts.md`), not the release number. A breaking contract change ships only in a
  monthly release.

### 3. Evals in CI

- **Weekly (Friday):** only the eval scenarios of the blocks the week touched. This needs a map
  from each eval scenario (ADR-0125 section 4) to the crates and paths it covers; the run takes
  the paths changed since the previous release and selects the scenarios mapped to them.
- **Monthly:** the full eval set; after it the minor number goes up (section 2).
- Evals on the owner's subscription token spend his Max quota (ADR-0125 measures one point of the
  weekly quota). The quota of the weekly and of the monthly run is measured before either is
  scheduled.

### 4. 5wce is the canary

The owner's own install, 5wce, gets the release candidate on the day of the heavy run (Friday) as
the first user. Until now 5wce followed `main`; from the first release under this cycle it
follows the release candidates and releases instead.

### 5. Hotfixes and support

- A hotfix ships only when key functionality is broken (the owner's example: Anthropic changes
  its protocol and everyone with Anthropic in qb is down) or for security.
- Only the latest release is supported. A hotfix goes into the latest release's branch only, as
  its next patch; nothing is backported to older releases.

### 6. The release gate

On a fresh disposable VM (BitLaunch, as the VM runs of ADR-0125 section 2):

1. a clean install by the README;
2. an upgrade from the previous release, with its database migrations;
3. a rollback to the previous release.

If any of these is not green the release moves to the next week. There is no rushed release.

### 7. Release notes

The release notes are generated from the pull requests merged into the release.

### 8. Secrets in CI

The Claude setup token and the BitLaunch key live in a protected GitHub environment. Only manual
(`workflow_dispatch`) or scheduled runs on release branches use it. It is never available to a
pull request from a fork and never reachable through `pull_request_target`.

### 9. When `alpha` ends

Paseka's alpha status (README, «Status: alpha») ends after testing with the first 3–4 real users.
The target date is about 2027-01-01, but the condition is the tests with real users, not the date.

## Consequences

- ADR-0112 section 3 requires the tag's commit to be an ancestor of `main`; a release tagged on
  `release/0.M` (and a hotfix) is not always one. The implementation sprint changes the guard to
  the release branch; until then the rule of ADR-0112 stands.
- ADR-0112 section 6 marks a tag with `-` as a pre-release. Plain numbers make that rule unused
  for new releases: the alpha status is not part of the number. How a release is marked while it
  lasts is a detail of the implementation sprint.
- The `live` run of ADR-0125 ("before a release") becomes the Friday run: a selected subset
  weekly, the full set monthly.
- CI gains a scheduled Friday run, a release-branch workflow, the eval map, the VM gate and the
  protected environment. They are built in the sprint from 2026-12-03; this ADR changes no
  workflow or code.
- There are no open questions left in this ADR.
