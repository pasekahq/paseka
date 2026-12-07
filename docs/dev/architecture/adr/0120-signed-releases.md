# ADR-0120: Releases carry keyless sigstore build provenance; releases published before it are signed after the fact

Status: accepted
Date: 2026-11-29
Affects: .github/workflows/release.yml, .github/workflows/sign-release.yml, docs/dev/runbooks/mvp-pilot-cutover.md, README.md
Amended by: the amendment of 2026-12-07 below (`sign-release.yml` removed; the provenance of section 1 covers every asset).

Amends ADR-0112 (sections 2 and 6, and its consequence that the assets are neither signed nor
attested).

## Context

- A release of ADR-0112 has two assets, the archive `paseka-x86_64-unknown-linux-musl.tar.gz` and
  its sha256 line. The line guards the download against corruption, not against a changed release:
  whoever can replace one asset can replace both.
- OpenSSF Scorecard's `Signed-Releases` check scores the last five releases: 10 for a release with
  an asset ending in `.intoto.jsonl` (provenance), 8 for one with a signature asset
  (`.sigstore.json` among others), 0 for paseka today.
- GitHub Actions gives a job an OIDC identity; sigstore turns it into a short-lived certificate
  naming the workflow file and ref. No key is stored and no secret is needed. qb's releases already
  carry such provenance through `actions/attest`.
- `v0.1.0-alpha` was published with neither.

## Decision

### 1. Provenance of new releases

`release.yml` gets a job `provenance` that needs `publish`, so a failure of it never stops the
release. Its permissions are `contents: write`, `id-token: write`, `attestations: write` and
`artifact-metadata: write`; the workflow's stay `contents: read`, and `build` and `publish` are
unchanged. It downloads the artifact `paseka-release-assets` of job `build`, checks the archive
against its line, attests both assets with `actions/attest` (pinned by full commit SHA, v4.2.2, as
in qb): one sigstore bundle with an SLSA v1 build provenance statement whose subjects are the two
files' digests, recorded in the repository's attestations. The bundle, as one JSON line, is added to
the release with `gh release upload` as `paseka-x86_64-unknown-linux-musl.intoto.jsonl`. The job
attests the bytes the same workflow run built, so the provenance is true.

### 2. Signatures of releases published before

`.github/workflows/sign-release.yml`, `workflow_dispatch` with input `tag` and only from `main`,
signs a release published without signatures. The tag, passed through `env` and never interpolated
into a script, must match `^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$`. The job refuses with one
error annotation a release without both assets, a release that already has
`<asset>.sigstore.json` for either, and an archive that does not match its published line. It signs
each of the two assets keylessly with `cosign sign-blob --yes --bundle <asset>.sigstore.json`
(`sigstore/cosign-installer` pinned by full commit SHA, cosign v3.1.5), verifies each signature with
`cosign verify-blob` against the workflow's identity, and adds the two `.sigstore.json` files with
`gh release upload`. Its permissions are `contents: write` and `id-token: write`.

This workflow did not build those bytes, so it makes no build provenance for them: a signature says
only that this repository's workflow on `main` vouched for the bytes as published. The tag is
protected by the ruleset `release-tags` and never recreated; the workflow adds assets and replaces
none.

### 3. Verification

From the directory of the downloaded assets, a release of section 1 (gh 2.49 or later):

```sh
gh attestation verify paseka-x86_64-unknown-linux-musl.tar.gz --repo pasekahq/paseka \
  --bundle paseka-x86_64-unknown-linux-musl.intoto.jsonl \
  --signer-workflow pasekahq/paseka/.github/workflows/release.yml
```

A release signed by section 2 (cosign 2.4 or later), for each `<asset>` of the two:

```sh
cosign verify-blob --bundle <asset>.sigstore.json \
  --certificate-identity https://github.com/pasekahq/paseka/.github/workflows/sign-release.yml@refs/heads/main \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com <asset>
```

Runbook `mvp-pilot-cutover.md` part 1.3 and README "Release and install" give both.

## Consequences

- A release's provenance names the workflow run of its tag; `gh attestation verify` without
  `--bundle` finds it in the repository's attestations as well.
- `v0.1.0-alpha` and any release published before this change carry signatures, not provenance,
  and Scorecard scores them 8; releases after it score 10.
- `deploy/bootstrap.sh` and `deploy/install.sh` still check only the sha256 lines; verifying a
  signature or provenance is the owner's step.
- A failed `provenance` job leaves a published release without the bundle; it is rerun, or the
  release is signed with `sign-release.yml`.

## Amendment 2026-12-07: `sign-release.yml` removed

The workflow of section 2 ran only by hand, twice, on 2026-11-29: for `v0.1.0-alpha` and
`v0.1.0-alpha.2`. Every release since `v0.1.0-alpha.3` carries the provenance of section 1, and its
`provenance` job has not failed once. Since ADR-0171 that provenance covers all four assets, the
garden's model and its line included, while the workflow signed only the archive and its line.
Rather than extend it to the model, the workflow is removed with its docs: a failed `provenance`
job is rerun (`gh run rerun <run> --failed`), and it attests the bytes its own run built. The two
pre-releases keep their `.sigstore.json` assets; `cosign verify-blob` as in section 3 still checks
them, since it reads the certificate in the bundle, not the workflow file. Both are older than the
baseline v0.1.0-alpha.9 (ADR-0173).
