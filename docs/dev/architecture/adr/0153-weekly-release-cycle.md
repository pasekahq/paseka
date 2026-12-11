# ADR-0153: The release cycle of paseka: a weekly Saturday release from a release branch, a monthly minor, one tag for the whole workspace

Status: accepted
Date: 2026-12-01
Affects: none
Amended by: ADR-0173 (amendment of 2026-12-07: no downgrades, so the release gate has no rollback step); the amendment of 2026-12-08 below (the channels stable and nightly, the cut on Thursday, backports only, the canary, the release gate implemented, heavy checks only on release branches, evals by hand only)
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

## Amendment 2026-12-08: channels, the Thursday cut, backports, the canary, the gate in CI

The owner's decisions in chat on 2026-12-08 (msg 18023 to 18029). Where they differ from the
sections above, they replace them; the rest stands.

### Channels: stable and nightly

- **stable**, the default of the install command, is the weekly Saturday release: a plain tag
  `v0.M.P`, published as a release (not a pre-release), which GitHub marks *latest*.
- **nightly** (`--channel nightly`) is the build of `main`: the newest release of any kind,
  pre-releases included. "Newest" is by semver precedence, not by the API's order (creation):
  `deploy/bootstrap.sh` takes the highest version of the first page (30) of the release list,
  because on a Saturday the day's release `v0.M.P` is created after the night's
  `v0.M.(P+1)-nightly` yet is the lower version, and taking the first listed would refuse the
  rerun as a downgrade. Nightly tags are pre-releases on `main`, `v0.M.(P+1)-nightly.YYYYMMDD`: by
  semver they sort after the current release and before the release they lead to, so an install
  that moves from nightly back to stable waits for the next stable release instead of going down.
  Section 2's "no letter suffix" stays for releases and hotfixes; a nightly is never one.
- There is **no channel `alpha`**. Alpha is the product's status (section 9), shown in the README,
  not a channel and, for new tags, not part of the number.
- `deploy/bootstrap.sh` resolves the channel (`--channel`, else the one `bootstrap.channel`
  beside `paseka.toml` records, else stable), writes it to `bootstrap.channel`, and outside a
  checkout refuses to install a channel's newest release when the account already runs a newer one
  (ADR-0173, no downgrades). `--print-tag` prints the tag an install would take. `paseka doctor`
  says when a newer release of the installed channel is out (its `update` line, never a failure).
- **Until the first stable release.** Every release so far is a pre-release `v0.1.0-alpha.N`, so
  GitHub marks none latest. Until there is one, channel stable takes the newest release as nightly
  does and says so on stderr. The first stable release is the first Saturday release under this
  cycle: the tag `v0.1.0` on `release/0.1`, which `release.yml` publishes without `--prerelease`.
  GitHub marks it latest, and from then on the README's command installs it (`v0.1.0` sorts after
  every `v0.1.0-alpha.N`, so every alpha install upgrades to it). Workflow `channels.yml` checks
  daily that main's script installs what GitHub marks latest.

### The week (replaces the days of section 1 and section 4)

- **Thursday:** the release branch `release/0.M` is cut from `main` by a pull request of `main`
  into it, merged with a merge commit (no force push: the commits of the tags before stay on the
  branch). A new minor's branch first starts at the previous release's tag. The pull request runs
  CI (`ci.yml`) and the heavy checks (`assurance.yml`); the push of its merge runs the release gate
  (`release-gate.yml`). A backport is a pull request into the branch too, with the same runs.
- **Thursday to Saturday:** only polish on the branch. A fix lands in `main` first and reaches the
  branch only as a backport (`git cherry-pick -x` of the merged commit); nothing is fixed only on
  the branch. `main` is not frozen: new work keeps landing there and in the nightlies.
- **Saturday:** the release candidate becomes the release: its commit on the branch is tagged
  `v0.M.P` and `release.yml` publishes it, if the gate is green. A candidate is the head of the
  branch, published for the canary as a pre-release `v0.M.P-rc.N` on the branch when a fix lands.
- ADR-0112 section 3 (the tag's commit is on `main`) becomes: the tag's commit is on `main` or on a
  release branch `release/*`; `release.yml` checks it.

### The canary

The canary is the owner's own live secretary (section 4's 5wce), not a test host:

- **Saturday to Thursday:** every night at about 04:00 local time it takes a restic snapshot of
  the install (`paseka-backup`, docs/runbooks/backup-restore.md), updates to the newest nightly
  (`deploy/bootstrap.sh --channel nightly`), then runs `paseka doctor`. A red doctor restores the
  install from that snapshot (the same runbook) and the morning report says what failed; a green
  one keeps the update and says which release it runs.
- **Thursday to Saturday:** it runs the release candidate of the branch (`--tag v0.M.P-rc.N`) and
  updates only when a fix lands in the candidate, with the same snapshot, doctor and restore.
- **Saturday:** the candidate becomes the release, and the canary is on it; from the next night it
  follows nightly again.

The procedure is in `RELEASING.md` of `pasekahq/.github`. The nightly build, the Thursday cut,
the candidates, the backports and the canary are automated as the section "Automation" below says.

### Heavy checks and evals (replaces section 3)

- Fuzzing, mutation testing and the sanitizers (`assurance.yml`) run in CI only for release
  branches: on each pull request into `release/*` (the cut and each backport) and on demand; no
  longer weekly on `main`. A pull request rather than the push, so a run of the release branch
  itself never restores a cache (zizmor's cache-poisoning rule).
- Evals are not run by CI at all, only by hand (`judge-eval.yml` keeps only `workflow_dispatch`;
  the evals of ADR-0125 stay manual). The eval map, the weekly selected subset and the monthly full
  set of section 3 become what the maintainer runs by hand before a release; the monthly minor
  still follows the full set. Section 8's secrets serve these manual runs only. The eval profiles
  without a model, `fast` and `long`, run in CI (ADR-0125, amendment of 2026-12-11).

### The release gate (section 6, as ADR-0173 left it)

On a fresh GitHub-hosted runner VM per job, with GitHub, the Bot API and the model vendor faked on
loopback around the real release assets (their digests as GitHub lists them):

1. the clean install of the previous release (the newest stable, or while there is none the newest
   release) by the README's command, with `paseka doctor` passing (`release-gate.yml`, job
   `install`), and of each published release right after it is published (`release.yml`, job
   `installed`);
2. the upgrade of an install of that previous release in place to the branch's build, its data
   kept and `paseka doctor` passing (`release-gate.yml`, job `upgrade`), beside the upgrade from the
   compatibility baseline v0.1.0-alpha.9 of every pull request (`ci.yml`, job `upgrade`).

`ci/upgrade_run.py` runs both (`--from TAG`, `--install-only`). A disposable VM outside GitHub
(section 6's BitLaunch) is not needed for these steps.

### Release notes (section 7)

The release description opens with the changelog of the commits since the previous tag
(git-cliff) and lists the products `ecosystem.lock` pins at the tag with their versions (qb today;
the gate and ummanu once they are pinned), then the checksums in a collapsed block.

### Automation (2026-12-08)

The owner's decisions of 2026-12-08 (msg 18023 to 18031, 18055): the cycle runs by itself; the maintainer
only merges the cut and the backports and tags the Saturday release.

**Version numbers.** `ci/release_cycle.py` derives every number from the tags, with unit tests in
`ci/test_release_cycle.py`:

- A *release* is a plain tag `v0.M.P`; a *candidate* is `v0.M.P-rc.N`, *open* while `v0.M.P` does
  not exist. Every other pre-release (`-alpha.N`, `-nightly.YYYYMMDD`) is a build of `main`.
- The release `main` leads to is the patch after the highest version that is released or has a
  candidate. Before the first cut there is neither, and it is the highest core version of any tag,
  `0.1.0` of the alphas: the first nightly is `v0.1.0-nightly.YYYYMMDD`, after every
  `v0.1.0-alpha.N` and before `v0.1.0-rc.1` and `v0.1.0`.
- So the Thursday cut moves the nightlies on: once `v0.1.0-rc.1` exists, `main` leads to `0.1.1`
  and the next nightly is `v0.1.1-nightly.YYYYMMDD`, after every candidate of the week, and the
  canary's move from the nightly of Thursday to the week's candidate and back to Sunday's nightly
  never goes down by semver. This is the formula `v0.M.(P+1)-nightly` above, with `0.M.P` the
  highest version released *or cut*, not only released; without the "cut", the nightlies of Friday
  and Saturday would sort before the week's candidate (`v0.1.0-nightly.20261211` <
  `v0.1.0-rc.1`), a downgrade for an install that took the candidate.
- The monthly minor is the maintainer's choice, made by running the cut by hand with `minor`:
  `0.(M+1).0` on a new branch `release/0.(M+1)`.

**Nightly** (`nightly.yml`, daily at 23:17 UTC). The newest of `main`'s last 30 commits whose CI
run of its push to `main` passed is tagged `v<upcoming>-nightly.<date in Europe/Nicosia>`, unless
a tag `v*` names it or a later commit of `main` (`main` did not change since).

**The Thursday cut** (`cut.yml`, Thursday 05:23 UTC, after the canary's night). The version is
the open candidate's, else the release `main` leads to. Its branch `release/0.M` is created at the
newest release tag when it does not exist (at the newest tag while there is no release). The run
then opens the pull request of `main` into it, `release: cut 0.M.P`, unless `main` is already in
the branch or the pull request is open. The maintainer merges it with a merge commit.

**Candidates** (`release-gate.yml`, job `candidate`). After the gate's `install` and `upgrade`
pass on a push to `release/0.M`, the branch's head is tagged as its next candidate `v0.M.P-rc.N`
(the open candidate's version, else the patch after the branch's newest release, else `0.M.0`),
unless a tag names it already or the branch moved on. A candidate is thus never a head the gate
failed.

**Backports** (`backport.yml`). The label `backport` on a pull request merged into `main`, put on
before or after the merge, cherry-picks its commit (`-x`; a merge commit against its first parent,
a rebase merge commit by commit) onto the current release branch, the `release/0.M` of the highest
`M`, as `backport/<number>-to-0.M`, and opens the pull request `backport: <title> (#<number>)` into
it. A conflict, an empty pick or a refused push opens an issue instead and says so on the original
pull request. A pull request from a fork gets a read-only token on its events, so the maintainer
runs the workflow by hand with its number. The bot is a short script of the workflow, not an
action from the marketplace: it needs `git` and `gh` only, and keeps the rules above in one place.

**Tokens.** Everything runs with the workflow's own token, no app key or personal token in the
repository's secrets. A tag, a branch or a pull request made with that token starts no workflow,
so each run starts what the event would have: `release.yml` at the new tag (it accepts
`workflow_dispatch` at a tag `v*` and refuses any other ref), and `ci.yml` and `assurance.yml` at
a backport branch (a cut's head is `main`'s commit, whose `ci.yml` checks come from its push; the
cut starts `assurance.yml` at `main`). The checks of such a run are on the head commit, which the
pull request shows. The pull requests need the setting "Allow GitHub Actions to create and approve
pull requests" of the organization and the repository; no ruleset requires an approval, so the
approving half of the setting grants nothing more.

**The canary** (`deploy/canary/paseka-canary.py`, `docs/runbooks/canary.md`). A script with a
user timer at about 04:00 and a report timer at about 08:00, kept in this repository as an option
of every install, off by default and never installed by `deploy/bootstrap.sh`: any owner may run
their install as a canary, the script is checked in CI on a disposable install (`canary.yml`,
`ci/canary_run.py`: a red night restored from its snapshot, a green night kept, the report
published), and it carries no path or name of the maintainer's host; `canary.toml` beside
`paseka.toml` holds what differs. It is Python of the standard library, not shell, because it reads
TOML and JSON and signs the inbox event as the backup does (ADR-0176). Its days: the nightly
(GitHub's newest release that is no candidate) but on `candidate_days`, Friday and Saturday by
default, when it takes the open candidate; the Thursday run at 04:00 comes before the cut and takes
the nightly. A candidate made by a backport outside those days is not taken, since it lacks the
commits of `main` the nightly before it has. The snapshot is tagged `canary` (restic's
`--keep-tag` matches whole tags, so `canary-*` cannot be kept by a pattern) and the run's own
`canary-<local time>`, by which the run finds it again (a change of tags gives a snapshot a new id);
a green update gives the older `canary` snapshots back to the retention. The morning report is a
`task_result` event signed with the inbox's `producer.key`, published only after a night that
updated, restored or failed; no new event kind is needed.
