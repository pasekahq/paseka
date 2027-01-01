# Building and publishing a release

How CI builds the release that [`docs/install.md`](../install.md) installs, how the workflow
`Release` publishes it, and how to install a commit that has no tag.

## The build

The `release` job of every CI run builds every static `x86_64-unknown-linux-musl` binary of the
release, the list `BINS` of `ci/release.sh`: the CLI `paseka`, the programs of the units, the
privileged helper `paseka-priv`, the garden's embedder helper `paseka-garden-embed` with the encoder
engine (ADR-0075, ADR-0104), the plugins' host `paseka-plugins` with the first-party plugins'
programs, the dashboard `paseka-api`, the connector runner `paseka-connectors` with its grant
holder `paseka-connectors-https` and the custom connector wrapper `paseka-connector-custom`. Beside
them go the plugin packages of `plugins/`, the hive of `hive-py/` ([Hive](../install.md#hive)) and the
connectors of `CONNECTORS`, each `connectors/<name>/` with its binary `paseka-connector-<name>` and
its `connector.json` of `deploy/connectors/<name>/`: Gmail `gmail` and Calendar `calendar`
(ADR-0191) and the test connector `test`. Job `architecture` fails when a `[[bin]]` of the
workspace is neither released nor listed with why the owner never runs it in `ci/release_bins.py`,
and when the installer's binary lists differ from `BINS`. On a push to
`main` or a manual run it builds twice, the second time from a clean target directory at another
path, and fails unless both builds give the same `SHA256SUMS`, which lists every file by its
relative path. It also fails unless `deploy/install.sh --verify` accepts the release, so the release
holds and lists every binary the installer expects (ADR-0042 section 10, ADR-0056 section 6,
ADR-0070, ADR-0075, ADR-0104).

A release is a tag `v*` on `main` or on a release branch `release/*`. Its push starts the workflow
`Release` (ADR-0112), which builds the same way, refuses a tag whose commit is on neither or whose
build identity is not `<tag>-0-g<sha>`, and a stable tag or a candidate whose tree has no full green
run of `assurance.yml` (job `assurance`), and publishes the GitHub release `<tag>` with four assets:
`paseka-x86_64-unknown-linux-musl.tar.gz` (`SHA256SUMS` and every file it lists, by relative path
with its mode), its sha256 line `paseka-x86_64-unknown-linux-musl.tar.gz.sha256`, the garden's
embedder model `paseka-garden-e5-small.paseka-infer` and its sha256 line
`paseka-garden-e5-small.paseka-infer.sha256` (ADR-0171); the release notes hold the identity,
`SHA256SUMS` and the model's line. A tag with a `-` (`v0.1.0-alpha`, a nightly
`v0.1.1-nightly.20261210`, a candidate `v0.1.1-rc.1`) is a pre-release; a plain `v0.M.P`, the
weekly Saturday release, is a stable one, which GitHub marks latest (ADR-0153). The
`release` job of every CI run makes the same archive and line and checks them unpacked, and job
`model` of the workflow `encoder.yml` builds the model asset on a change of the encoder or the
garden, so only the publishing differs.

## Provenance and the eval metrics

After publishing, the workflow adds keyless sigstore build provenance of every asset in one
bundle (ADR-0120); `docs/install.md` shows how to verify an asset with it.

The first two pre-releases, `v0.1.0-alpha` and `v0.1.0-alpha.2`, came out before the provenance
and carry instead cosign signatures `<asset>.sigstore.json` of the archive and of its line, made
after the fact; both are older than v0.1.0-alpha.9, which an upgrade starts from (ADR-0173).

Also after publishing, job `metrics` (`ci/release_metrics.py`) appends the eval metrics table under
"Eval metrics" to the release notes and attaches the release metrics file
`paseka-evals-release-metrics.json` (ADR-0125). The pinned `./paseka-evals table` builds both from
this release's profile reports, the artifact `evals-fast` of the newest successful `ci.yml` run and
the artifact `evals-long` of the newest successful `assurance.yml` run of the tagged commit or an
ancestor (`ci.yml` runs on a push only to `main`, so a tag on `release/*` takes the run of its
release pull request or of the commit it was cut from), against the metrics file of the previous
release: the newest earlier stable release for a stable tag, the newest earlier release of any kind
for a pre-release. A profile without a report this release keeps its previous figures and shows the
date and release of its last run, and so does one whose newest run is an ancestor's and no newer
than the run in the previous release's file; a line under the table names the date and commit of an
ancestor's run that is taken. A previous release without the file means no comparison. The same job
attaches `paseka-metrics.jsonl` (ADR-0180 section 5 item 4): the `paseka-metric` records of the
newest artifacts `metrics-evals-fast`, `metrics-evals-long`, `metrics-evals-snapshot` and
`metrics-night-replay` of a run of the tagged commit or an ancestor, one record per line (one without a `subject.commit` gets the run's), and the records
of runs outside CI: those of `results/metrics/` in paseka-evals at `ci/paseka-evals.pin` that were
not there at the pin of the previous release (the newest one with a metrics file, so a failed job
loses none) and whose `subject.commit` is the tagged commit or an ancestor. A run merged into
paseka-evals reaches a release only once the pin has moved past it, and after a pre-release goes out
once more with the next stable release; the files the pin held before this rule (up to 2026-12-18)
are in no asset. A line of a CI artifact or of a new or changed paseka-evals file that is no record
of version 1.x fails the job; one in paseka-evals fails that of every release until the pin moves to
a corrected commit; a rerun does not help. With no record at all there is no file. A failure of the
job leaves the notes as published, and the release too unless an upload or the change of the notes
is what failed.

## Installing a commit without a tag

A commit without a tag installs from its CI run instead: the artifact
`paseka-x86_64-unknown-linux-musl` on the run's summary page (Actions, the `CI` run of `<commit>`,
Artifacts; the download needs a GitHub login) holds the release's files and `SHA256SUMS`, which is
also the `SHA256SUMS` notice of the `release` job, readable without a login, beside the `toolchain`
notice with the `rustc` and `cargo` versions the build used.
`unzip paseka-x86_64-unknown-linux-musl.zip -d <release-dir>` replaces the download, its `.sha256`
check and `tar` of the release's install commands in [`docs/install.md`](../install.md), from a checkout of `<commit>`. `ci/release.sh <out-dir>` in a checkout of a
tag or commit, with that toolchain, its musl target and `musl-tools` and without `SOURCE_DATE_EPOCH`
in the environment, builds the same files and `SHA256SUMS`.
