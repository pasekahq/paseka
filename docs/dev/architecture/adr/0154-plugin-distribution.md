# ADR-0154: Plugin distribution: an archive per first-party plugin downloaded on enable, and later a plugin index for third-party authors

Status: accepted
Date: 2026-12-01
Affects: none
Amended by: ADR-0177 (section 3: the consent screen and the "Rights" tab; section 4: the own plugin is decided)
Amends: ADR-0129 (section 10, every first-party plugin's tree ships in the release and is installed with it)
Relates to: ADR-0153 (the release cycle and the common tag), ADR-0126 (the plugin package and its manifest), ADR-0129 (C12 and the host `paseka-plugins`), ADR-0151 (C12 0.1.6: the network through the core's broker, the secrets through the stash), ADR-0120 (signed releases)

## Context

- The owner agreed this in chat on 2026-12-01 (msg 15280, 15282, 15284).
- Today `ci/release.sh` puts `paseka-plugins`, every first-party plugin's program and every
  `plugins/<name>/` tree into the one release archive, and `deploy/install.sh` installs them all;
  a plugin is off until the owner turns it on (ADR-0129 section 10). Every new plugin makes every
  install larger, used or not.
- C12 0.1.6 already lets a manifest declare the network hosts (`rights.network`, enforced by the
  core's broker) and the stash secrets (`rights.secrets`) a plugin needs (ADR-0151).

## Decision

### 1. First-party plugins: one archive each, downloaded on enable (done now)

- First-party plugins stay in this repository and are released under the common tag of
  ADR-0153.
- Each is published as its own release archive, beside the core's archive, and is downloaded
  when the user turns it on. Not every plugin goes into one archive: the core package stays
  small.

### 2. Third-party plugins: an index repository (later)

When the first third-party author appears, a separate index repository `pasekahq/plugins-index`
is made, in the style of Homebrew or crates.io:

- one file per plugin: where its source is, its versions, the C12 range it is compatible with,
  the checksum of its archive per platform, and its signature;
- the code and the builds live in the authors' repositories and releases; paseka neither hosts
  nor builds them;
- third-party plugins update on their own schedule, outside the weekly release.

### 3. Security

- The manifest declares the network hosts and the secrets a plugin needs. The user sees them at
  install, and the broker and the stash (C12 0.1.6) enforce them.
- Two tiers: «checked by Paseka» and «community»; the second is installed with a warning.
- A WASM sandbox for untrusted plugins is a possible future step, not part of this decision.

### 4. A personal plugin

A personal plugin («Свой плагин», still under discussion) would install from a local folder,
without the index. It is mentioned here only; nothing about it is decided.

## Consequences

- Now: the release gets per-plugin archives, and enabling a plugin downloads, checks and unpacks
  its archive before the steps of ADR-0129 section 9. The work is part of the release-cycle
  sprint (ADR-0153); this ADR changes no workflow or code.
- Later: the index, its file format and the two tiers come with the first third-party author.

## Amendment of 2026-12-08: the own plugin and the consent (ADR-0177)

- Section 3: the rights are shown on a consent screen before the first enable, optional ones may
  be unticked, a "Rights" tab revokes them without a reinstall, and an update with a new right waits
  for the owner's confirmation (ADR-0177 section 10). `*:443` in `rights.network` is refused by the
  index (ADR-0177 section 4).
- Section 4 is decided by ADR-0177 section 12: `paseka plugin install <folder>`, the program in the
  plugin's folder, the mark "own", the same sandbox, updates outside the releases; one useful to
  others goes to the index under this ADR.
