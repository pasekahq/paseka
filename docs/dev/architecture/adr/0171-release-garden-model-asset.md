# ADR-0171: Releases carry the garden's e5-small model, and bootstrap profile full installs it and turns the embedder on

Status: accepted
Date: 2026-12-06
Affects: .github/workflows/release.yml, .github/workflows/encoder.yml, ci/encoder_asset.py, deploy/bootstrap.sh, deploy/paseka.toml.in, ci/bootstrap_run.py, THIRD_PARTY_NOTICES.md, docs/dev/runbooks/garden-service.md
Amends: ADR-0112 (sections 5 and 6), ADR-0114 (sections 1 and 2), ADR-0120 (the attested assets)
Relates to: ADR-0087 (E6c, the content digest; E12a, workflow `encoder.yml`), ADR-0075 (the garden's unit)

## Context

- The garden answers by words only until `[garden.embedder]` names the encoder engine's weight file
  `model.paseka-infer`. The release does not ship it: `docs/dev/runbooks/garden-service.md` step 5
  downloads the pinned fp32 checkpoint (about 470 MB), converts it with the release's helper and
  verifies it by hand. An agent that installs paseka from the README with `deploy/bootstrap.sh`
  never gets there, so a new install searches by words only.
- Workflow `encoder.yml` (path-filtered) already downloads that checkpoint at its pinned revision,
  converts it with `paseka-garden-embed convert` and requires the pinned content digest
  (`ci/encoder_model.py`), and caches the result in Actions.
- The converter is deterministic, and the content digest is the SHA-256 of the whole file with its
  own 32 bytes read as zeros (ADR-0087 E6c): a file whose digest is the pinned one is the pinned
  conversion byte for byte, whichever helper build wrote it.
- The e5-small weight file is 127 294 800 bytes (121.4 MiB). The model, intfloat's
  multilingual-e5-small, is MIT-licensed.
- The pull request jobs of `ci.yml` must stay fast (ADR-0112's job `release` runs on each of them);
  a model download there would undo that.

## Decision

### 1. The asset

`ci/encoder_asset.py OUT ASSETS_DIR [HELPER]` takes `OUT/model/model.paseka-infer`, or, when it is
missing and HELPER is given, first makes it as `encoder_model.py weights e5` does (download at the
pinned revision, every file checked by SHA-256, convert, verify). It refuses a file whose content
digest, computed in Python, is not the pinned one, and writes two files into ASSETS_DIR:

- `paseka-garden-e5-small.paseka-infer`: the weight file;
- `paseka-garden-e5-small.paseka-infer.sha256`: its `sha256sum` line.

It then copies both into a fresh directory and checks them there as a download would: the line
names the asset and matches it, the content digest is the pinned one and, with HELPER, `HELPER
verify` passes it. One notice with the size and the line, or one error annotation and exit 1.

- Job `build` of `release.yml` runs it after `ci/release_assets.sh` with the released helper and an
  empty OUT, so it converts from Hugging Face without any cache (ADR-0112 section 4) into the same
  assets directory; job `publish` checks both sha256 lines and attaches the four assets, and its
  notes name the model, its licence and its notice; job `provenance` checks and attests all four.
  The trigger, the permissions and the actions of ADR-0112 sections 1 and 2 are unchanged.
- Job `model` of `encoder.yml` runs it on its cached model without HELPER and keeps the two files as
  a one-day artifact, so every pull request into `main` and every push to `main` that touches the
  encoder, the garden or `ci/encoder_*.py` builds and checks the asset before any tag exists.
- No job of `ci.yml` downloads or converts the model.

### 2. Bootstrap, profile full

After the questions and before any write, the account install of `deploy/bootstrap.sh` with profile
full and a template that has the embedder's lines (`#embedder`, below) takes the model from:

1. `--model FILE` (new flag): FILE, which must match the line of `FILE.sha256` beside it;
2. else, with a release downloaded by tag, that release's asset: its `.sha256` line first, and the
   asset only when the installed model lacks those bytes, so a rerun downloads it once; the asset
   must match the line;
3. else (`--release-dir`, or a release without the asset: its `.sha256` answers 404, and one line
   says so) only the model already installed. Amended 2026-12-06: paseka has no installs to keep
   compatible, so the bootstrap no longer serves releases from before this decision: a release
   without the asset fails the run at its download like any missing file, and the check for the
   template's `#embedder` lines is gone; `--release-dir` without `--model` keeps item 3.

A file that does not match its line fails the run with one line before anything is written. The
release's helper must then pass `paseka-garden-embed verify` on the file (the digest of its bytes is
the sealed one, and this helper reads its format); a new file that fails it fails the run the same
way, an installed one leaves the embedder off with one line. A verified model is put at
`${XDG_DATA_HOME:-$HOME/.local/share}/paseka/garden/e5-small/model.paseka-infer` (mode 0600, by a
rename) and recorded in `bootstrap.record` like a unit file, so `--uninstall` removes it. Only then
does the template keep its `#embedder` lines:

```toml
[garden.embedder]
enabled = true
helper = "<HOME>/.local/bin/paseka-garden-embed"
model_dir = "<DATA_HOME>/paseka/garden/e5-small"
ort_library = "<DATA_HOME>/paseka/garden/onnxruntime/libonnxruntime.so"
```

`ort_library` is there because the garden requires it while the embedder is on; the released helper
ignores it. The merge of ADR-0114 adds the table to a `paseka.toml` that lacks it and keeps one the
owner wrote, `enabled = false` included. A new model alone restarts the enabled services like a
changed binary. Without a model the run says that the garden searches by words only. Profile
minimal, and the account install beside the system engine, request no model.

### 3. Root mode

With profile full and a release downloaded by tag, root fetches the asset's line after the questions,
and the asset unless the account's model already has those bytes, checks it the same way (a
mismatch fails before the account is touched), moves both files into the account's copy of the
release and deploy files and runs the account install with `--model`. Root's own `--model FILE` is
handed over the same way.

### 4. Test

`ci/bootstrap_run.py` serves the tiny model of `ci/garden_encoder.py`, converted by the release's
helper, as the asset of its fake GitHub. Mode `account` (job `release`) checks a fresh install
downloading, checking, installing and recording it with `[garden.embedder]`, the installed
`paseka-garden` on that `paseka.toml` answering C7 `health` with `dense` `ready`, profile minimal
requesting no model, a model asset of other bytes refused with nothing written, `--model FILE` and
the uninstall (amended 2026-12-06: the case of a release without the asset is gone). Mode `root`
(job `systemd-units`) checks root's handover on a run by tag and the account's
`paseka-garden.service` answering with `dense` `ready`.

## Consequences

- Each release grows by 121.4 MiB, and its tag build by the checkpoint's download and one
  conversion.
- A fresh profile full install downloads 121.4 MiB once: about 10 s at 100 Mbit/s, under a minute at
  20 Mbit/s. The garden then searches by meaning and words, and its worker embeds the facts.
- A host whose model the runbook made at the same path keeps it: it has the release's bytes.
- `THIRD_PARTY_NOTICES.md` carries the model's MIT notice (`e5-small`); the release notes name it.
- A release before this decision has no asset: bootstrap of such a tag installs no model and says
  so; its template has no embedder lines either. Amended 2026-12-06: such a tag fails the run at
  the asset's download (section 2, item 3).
