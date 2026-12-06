# ADR-0112: A pushed `v*` tag on `main` becomes a GitHub release built by the workflow `Release`

Status: accepted
Date: 2026-11-28
Affects: .github/workflows/release.yml, .github/workflows/ci.yml, ci/release_assets.sh, ci/release_assets_run.py, docs/dev/runbooks/mvp-pilot-cutover.md, README.md

Amends ADR-0042 section 10 (where a host takes a release from).

## Context

- `ci/release.sh` builds the release on every CI run, and the run keeps it as the artifact
  `ulei-x86_64-unknown-linux-musl`: a zip that keeps no file mode, downloadable only with a GitHub
  login and only while the run's artifacts are kept. A host installed the artifact of a commit.
- On a tagged commit the build identity of ADR-0109 is `<tag>-0-g<sha>`.
- The release directory holds `connectors/test/`, and a GitHub release asset name holds no `/`.

## Decision

### 1. Trigger

`.github/workflows/release.yml` runs on `push` of a tag that matches `v*` and on nothing else: no
branch, pull request, schedule or `workflow_dispatch`.

### 2. Permissions

The workflow's permissions are `contents: read`. Job `build` keeps them. Job `publish`, which needs
`build`, is the only job with `contents: write`; it checks out no code and runs none of the
repository's, and publishes with the runner's preinstalled `gh` and `GITHUB_TOKEN`. Every action is
pinned by full commit SHA with a version comment, and none is new to the repository.

### 3. Guard

Before the build, job `build` refuses with one error annotation titled `release tag` when the tag
names no commit, the checkout is not that commit, the commit is not an ancestor of `main` as
fetched from `origin`, or `git describe --tags --long --dirty` of the checkout is not
`<tag>-0-g<abbrev>` with `<abbrev>` a prefix of the commit (a dirty tree, or another tag of the same
commit that `git describe` prefers). After the build `ulei-engine --version` must answer
`ulei-engine <identity>` with that identity; `ci/release.sh` already requires every binary to
answer `<name> <identity>`.

### 4. Build

`ci/release.sh OUT_DIR REBUILD_DIR` with the whole history, as job `release` of `ci.yml`: the
reproducibility comparison with a build from a clean target directory, the static check and
`deploy/install.sh --verify` (ADR-0042 section 10, ADR-0109). The workflow restores no build cache.

### 5. Assets

`ci/release_assets.sh RELEASE_DIR ASSETS_DIR` writes two assets:

- `ulei-x86_64-unknown-linux-musl.tar.gz`: `SHA256SUMS` and every file it lists, by its relative
  path with its mode, owner 0 and the commit time, in byte order, gzip without name and time, so the
  same release and commit give the same bytes;
- `ulei-x86_64-unknown-linux-musl.tar.gz.sha256`: the archive's `sha256sum` line.

It then copies them into a fresh directory as the download of `docs/dev/runbooks/mvp-pilot-cutover.md`
part 1.3 puts them, and fails with one error annotation naming the step unless the archive's line
passes `sha256sum -c`, and the archive unpacked into a fresh directory passes
`sha256sum -c SHA256SUMS` and `deploy/install.sh --verify`. Job `release` of `ci.yml` runs it on
its release on every pull request and push, so all but the publishing runs before any tag exists;
`ci/release_assets_run.py` in job `architecture` tests it on synthetic releases.

### 6. Publishing

Job `publish` checks the downloaded archive against its line, then runs `gh release create <tag>
--verify-tag --title <tag>` with the two assets and notes that name the identity and hold the
archive's `SHA256SUMS`. A tag that contains `-` (`v0.1.0-alpha`) adds `--prerelease`.

### 7. Install

A host installs a named tag: its two assets, `sha256sum -c` of the archive's line, the archive
unpacked, `sha256sum -c SHA256SUMS`, `deploy/install.sh --verify` and the install, from a checkout
of the tag (runbook part 1.3, README "Release and install"). The CI artifact of a commit stays the
path for a commit without a tag.

## Consequences

- A release's files come from a workflow run of the tagged commit, and its identity names that tag.
- A tag pushed again for an existing release fails `publish`; the release is deleted by hand first.
- The assets are neither signed nor attested: the sha256 line guards the download against
  corruption, not against a changed release.
