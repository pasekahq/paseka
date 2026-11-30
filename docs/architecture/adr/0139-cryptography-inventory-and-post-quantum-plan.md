# ADR-0139: Cryptography inventory, the risk of a broken RSA/ECC, the hybrid post-quantum plan and the rules of crypto-agility

Status: proposed
Date: 2026-11-30
Affects: crates/stash, docs/stash, crates/channels, crates/engine, crates/backup, deploy/bootstrap.sh, deploy/install.sh, .github/workflows/release.yml, lock:qb

## Context

The owner, 2026-11-30: plan for RSA and elliptic curves being broken within three to four months
("do it now, while it is cheap"). The trigger is a rumour of 26 to 30 November that a frontier lab
factored RSA-2048 with AI help. On 2026-11-30 it is unconfirmed: no factors, method or paper are
published, and a real break would prove itself by publishing the two primes. The plan does not
depend on the rumour: NIST IR 8547 (final, 2026-10-27, per secondary reports) deprecates every
quantum-vulnerable public-key algorithm after 2030 and disallows it after 2035, and the
replacements are final standards since August 2024: ML-KEM (FIPS 203), ML-DSA (FIPS 204) and
SLH-DSA (FIPS 205). They run on ordinary hardware.

Two failures are planned for, with different consequences:

- **RSA and ECC fall** (quantum or a classical/AI advance in factoring and discrete logarithms).
  - *Harvest now, decrypt later* (HNDL): everything encrypted under an RSA/ECDH/X25519 key
    exchange and recorded today opens. This damage is accruing now, before any break.
  - *Forgery*: every RSA/ECDSA/Ed25519 signature can be forged from the public key. This hurts
    only from the day of the break, but at once and everywhere: TLS certificates, release
    signatures, SSH logins, tokens.
- **Lattices fall** (a classical advance against ML-KEM/ML-DSA). Hence hybrids, never ML-KEM
  alone, and hash-based signatures where a key must last.

Symmetric cryptography and hashes stay: Grover halves their strength, so 256-bit keys and SHA-256
or better keep a 128-bit margin.

## Inventory (2026-11-30)

Read from main of every pasekahq repository (`git grep`, `Cargo.lock`, `pyproject.toml`, the
ADRs), the hosts of the owner's deployment (`ssh -V`, `sshd -T`, `tailscale version`) and live TLS
probes (a Node 24 / OpenSSL 3.5.8 client offering only X25519MLKEM768, then only X25519, to each
endpoint). "Exposed" names the failure of the Context that hits the item.

### Public-key cryptography (exposed)

| # | Where | Primitive | Purpose | Exposed | Priority |
|---|---|---|---|---|---|
| 1 | `crates/stash` form v1 (ADR-0128), page `docs/stash/` | ECDH P-256 (ring, WebCrypto) + HKDF-SHA256 + AES-256-GCM | the owner's secrets typed in the Mini App, sealed to a one-time server key and carried by Telegram `sendData` | HNDL: Telegram keeps the sealed payload and saw the server key in the link; P-256 broken = every secret ever sent | **P1** |
| 2 | `paseka-tg`, `paseka-web` (ADR-0015): ureq 3.5 + rustls 0.23.46 + ring 0.17.14 | TLS 1.3 key exchange X25519/P-256/P-384; WebPKI certificates (webpki-roots 1.0.12) | Telegram Bot API, Exa, web fetch | HNDL of the traffic; forgery of server certificates. `api.telegram.org` and `api.exa.ai` accept X25519MLKEM768; ring cannot offer it | P2 (Telegram itself is RSA/DH, row 14) |
| 3 | qb (pasekahq/quota-balancer), same stack | TLS key exchange | every model request: the whole conversation, OAuth refreshes | HNDL of all conversations. `api.anthropic.com`, `api.openai.com`, `chatgpt.com` accept X25519MLKEM768 | **P1, step 1 of this ADR** |
| 4 | Releases (ADR-0112, ADR-0120), `deploy/bootstrap.sh`, `install.sh` | sha256 lines fetched with the archive; keyless sigstore (Fulcio ECDSA P-256 certificates, GitHub OIDC RS256); `curl` with OpenSSL 3.0.13 (no ML-KEM) | integrity and origin of what every host installs and updates to | **Forgery**: with ECDSA/RSA broken, a forged certificate for `github.com`/`githubusercontent.com` serves a changed archive with its matching sha256 line; sigstore bundles and GitHub tokens forge too. `github.com` and `codeload.github.com` refuse X25519MLKEM768; `raw`/`objects`/`release-assets.githubusercontent.com` accept it | **P0** |
| 5 | qb releases (`actions/attest`), `ecosystem.lock` | sigstore provenance; qb pinned by commit and sha256 in this repository | the qb binary hosts install | forgery as row 4, but the pin is a hash in a reviewed file, so a changed qb artifact is refused | P2 |
| 6 | paseka-gate (`crates/paseka-core/src/token.rs`, `initdata.rs`) | Ed25519 JWS (`alg` pinned to EdDSA; `none`/`HS256` refused); tenant keys with a `next_key_sha256` pre-commitment; Telegram initData Ed25519 or bot-token HMAC-SHA256; gate-to-gate HTTPS | mandates, peer identity, consent evidence | forgery at verification time; the hash pre-commitment of the next key survives a break of the current one | P2 |
| 7 | paseka-stash (design only, ADRs Proposed) | phone X25519 key, HPKE base mode wraps of item keys; offline recovery age X25519; Bitwarden protocol (RSA-2048 organisation keys, AES-256-CBC+HMAC, Argon2id) | the product whose adversary is the agent itself | HNDL by design: the host keeps ciphertext wrapped to X25519, and the adversary of ADR-0003 may copy it for later | **P1, cheapest now (no code yet)** |
| 8 | ADR-0057 (external backups, not built: no `age` crate in `Cargo.lock`) | age with ssh-ed25519/X25519 recipients | off-host copies | HNDL of the whole backup once it leaves the host | P1 before it is built |
| 9 | The owner's two hosts: OpenSSH 9.6p1, Ubuntu 24.04 | KEX `sntrup761x25519-sha512@openssh.com` negotiated (hybrid PQ); classical KEX still allowed; host and user keys Ed25519 | administration, git, tunnels to the dashboard (ADR-0130) | HNDL: none for sessions that negotiate sntrup761. Forgery: user public keys are public. The key GitHub publishes for the owner (`github.com/<login>.keys`) also logs in to an owner account on one host and as root and the service account on the other: with Ed25519 broken that public key is root | **P0 (no code)** |
| 10 | Tailscale 1.104.5 on a host | WireGuard, Curve25519, no PSK | phone ADB and other tailnet traffic | HNDL of anything not encrypted again inside (Tailscale: "not post-quantum secure", PSK provisioning planned, no date) | P2 |
| 11 | The deployment's own keychain (sops 3.13.3 + age, recipient X25519, in its git repository) and its age-encrypted vault backup | X25519 wraps the data key; values AES-256-GCM | runtime tokens of the deployment | HNDL: the ciphertext is in git history. A new recipient does not reseal old commits; only rotating the values does | **P1 (outside pasekahq)** |
| 12 | Vaultwarden 1.37.5 (the deployment's password store today) | Bitwarden protocol as row 7, loopback TLS with a local CA | the owner's passwords | HNDL only if its database leaks; Bitwarden's protocol is upstream's to migrate | P3 |
| 13 | GitHub: git over HTTPS/SSH, `gh` tokens, Actions OIDC | `github.com` classical TLS only (probed) | code, CI, releases | forgery as row 4 | P0 with row 4 |
| 14 | Telegram MTProto 2.0 (out of our hands) | RSA-2048 server key, DH-2048 | every message to and from the bot | HNDL of the owner's whole chat with the bot at Telegram's side. This bounds rows 1 and 2: the stash form is the one Telegram path where our own crypto decides | — |

### Symmetric cryptography and hashes (not exposed; keep)

| Where | Primitive | Purpose |
|---|---|---|
| `crates/stash` store at rest | AES-256-GCM, 32-byte key file, AAD with the name | the owner's secrets on disk (ADR-0128 section 4) |
| `crates/core` inbox packets, `crates/garden` miss producer key | HMAC-SHA256 | authenticity of local packets and garden misses |
| `crates/api` sessions and one-time logins | 128+-bit random tokens, stored as SHA-256 | dashboard login |
| `crates/backup`, restic 0.16+ (ADR-0115, ADR-0118) | AES-256-CTR + Poly1305-AES, scrypt key from a random password file | local backups |
| ummanu `secret_store.py` | scrypt + HKDF-SHA256 + ChaCha20-Poly1305 (`cryptography` ≥ 41) | ummanu's secrets |
| paseka-devtrace `auth.py` | SHA-256 of codes, `hmac.compare_digest` | devtrace login codes |
| paseka-gate PIN (grill 2026-11-19) | Argon2id hash | the owner's PIN |
| everywhere | SHA-256 (sha2 0.10/0.11, ring) | content ids, ETags, plugin and release pins, restore tests, `ecosystem.lock`, the feedback batch hash (ADR-0127) |
| ADR-0127 feedback | 128 random bits install id rotated every 90 days; no keys | identity of a batch; the upload's TLS is row 2 |

Git object ids are SHA-1 with collision detection on GitHub; that is a classical collision issue, not
a quantum one, and is left to git's SHA-256 transition.

## Decision

### 1. Rules of crypto-agility (every new or changed use of cryptography)

1. **Symmetric where it can be.** AEAD AES-256-GCM or ChaCha20-Poly1305, MAC HMAC-SHA-256, hash
   SHA-256 or SHA-3, password KDF Argon2id or scrypt, 256-bit keys only. A secret shared ahead
   (a key file, a password, a token) beats a key exchange whenever both ends already hold it.
2. **Public keys only as hybrids.**
   - Key exchange and encryption to a key: X25519 + ML-KEM-768 joined so the result holds while
     either holds: X25519MLKEM768 in TLS 1.3, X-Wing or the same pair for HPKE, age
     `mlkem768x25519` recipients (age 1.3.0 and later) for files.
   - Signatures: Ed25519 + ML-DSA-65 together (both verified), or SLH-DSA (FIPS 205) alone or
     with Ed25519 where signatures are rare and the key lives for years (release signing): its
     security rests on hashes only, the hedge against a lattice break.
   - ML-KEM or ML-DSA alone is not allowed.
3. **One version, one suite.** Every format or protocol that carries cryptography starts with a
   version (or algorithm id) number; a version fixes its algorithms with no negotiation inside it
   and no algorithm chosen by the sender outside an allowlist (as paseka-gate pins `alg`). A new
   suite is a new version: writers write the newest, readers accept the newest and the one before
   it for a stated window, then drop it. Changing an algorithm is then one change of a version
   constant and its code path, not a migration of every caller.
4. **Long-lived identity keys pre-commit to their successor** by hash (paseka-gate's
   `next_key_sha256`), so a future key, possibly of a new suite, can take over even if the current
   one is broken.
5. **Implementations.** Rust: rustls with ring, or RustCrypto crates; no OpenSSL (`deny.toml`).
   ML-KEM from RustCrypto `ml-kem` 0.3.4 or later (0.3.3 removed a secret-indexed lookup, 0.3.4
   hardened equality tests; `ctutils` 0.4.4 or later, RUSTSEC-2026-0385) until rustls offers the
   hybrid over ring or a pure-Rust provider. JavaScript: the WebCrypto ML-KEM of the WICG "Modern
   Algorithms" draft is in Chrome developer testing only (2026), so a page uses a pinned,
   vendored `@noble/post-quantum` (0.7.x, self-audited) or a wasm build of `ml-kem`, chosen in the
   ADR of that page.
6. **The inventory is this record.** A change that adds or replaces a cryptographic primitive,
   crate or format version updates the tables above in the same pull request.

### 2. Plan, in order of risk

Each step is its own pull request with its own ADR where it changes a crate, a dependency or a
format; none is deployed to a live host without the owner's word.

| Step | What | Repository | State |
|---|---|---|---|
| 1 | X25519MLKEM768 on every outbound TLS connection of qb (row 3): a hybrid `SupportedKxGroup` over ring + `ml-kem`, X25519 share sent alongside | quota-balancer, its ADR 0002 | pull request pasekahq/quota-balancer#110; hosts get it with the next qb release and the `ecosystem.lock` bump |
| 2 | Owner's access (row 9): separate SSH keys for server logins from the key GitHub publishes; restrict `KexAlgorithms` to `sntrup761x25519-sha512@openssh.com` (and `mlkem768x25519-sha256` once OpenSSH is 9.9 or later) after checking every client the owner uses | hosts | needs the owner |
| 3 | Own release signature (rows 4, 13): sign `SHA256SUMS` with SLH-DSA-SHA2-128s and Ed25519; the public keys pinned in `deploy/bootstrap.sh`, `deploy/install.sh` and the installed `paseka`, which verifies every update before it unpacks; sigstore provenance stays beside it. Open question for the owner: where the signing key lives (an offline machine of the owner, or a GitHub Actions secret, which a takeover of the account would reach) | paseka, quota-balancer | ADR to write |
| 4 | Stash form v2 (row 1): P-256 ECDH + ML-KEM-768 combined in the HKDF input (`v=2`); the page carries the ML-KEM half; the value limit falls from 2048 to about 1 KiB because the ciphertext of ML-KEM-768 takes 1,451 of the 4,096 bytes `sendData` carries; v1 links stop being issued, v1 payloads are read for the 15 minutes a link lives. The page is served from `main` by GitHub Pages, so merging it deploys it | paseka | ADR to write; deploy needs the owner's word |
| 5 | Same TLS group for `paseka-tg` and `paseka-web` (row 2), as a library crate, within the binaries' budgets (ADR-0132 left `paseka-tg` little room) | paseka | after step 1 has run in production |
| 6 | paseka-stash design (row 7): HPKE KEM X-Wing (or ML-KEM-768 + X25519) for the phone wraps, age `mlkem768x25519` for the offline recovery key | paseka-stash | amend its ADR-0006/0012 before code |
| 7 | ADR-0057 (row 8): external backups only to `mlkem768x25519` or passphrase (scrypt) recipients | paseka | amend before it is built |
| 8 | The deployment's keychain and vault backup (row 11): add an age `mlkem768x25519` recipient, drop the X25519 one, then rotate the values that matter (bot token, API keys, GitHub token) since git history keeps the old wraps. sops 3.13.3 on the host encrypts to such a recipient (checked 2026-11-30 with a throwaway key) | the deployment | outside pasekahq |
| 9 | paseka-gate protocol v2 (row 6): an envelope `alg` for Ed25519 + ML-DSA-65; `next_key_sha256` commits to a hybrid key | paseka-gate | ADR to write |
| 10 | Tailscale (row 10): nothing sensitive in clear over the tailnet; wait for Tailscale's PSK provisioning | hosts | standing rule |

### 3. If a break is confirmed

When factors of an RSA-2048 challenge, or a recovered key of a real elliptic-curve system, are
published: stop auto-updates and installs that rest on rows 4 and 13 alone until step 3 is in;
rotate every secret that ever crossed a classical-only channel (Telegram, the stash form v1,
GitHub, git history of the keychain); take the GitHub-published SSH key off every server; treat
sigstore and WebPKI as unauthenticated.

## Consequences

- The plan's steps are ranked by what an attacker gains: forgery of what every host installs
  (rows 4, 9, 13) first, then the recorded data whose value lasts (rows 1, 3, 7, 8, 11).
- Rows 2 and 14 bound each other: as long as the owner talks to the bot through Telegram, the
  chat is exposed at Telegram's side whatever our TLS does; the stash form and qb's model traffic
  are where our own cryptography decides.
- Hybrids double the code of each public-key use and grow messages (ML-KEM-768: 1,184-byte key,
  1,088-byte ciphertext; ML-DSA-65: 3,309-byte signature; SLH-DSA-SHA2-128s: 7,856-byte
  signature), which is why release signing takes SLH-DSA (rare, large is fine) and interactive
  paths take ML-KEM/ML-DSA.
- Status `proposed` until the owner accepts the rules of section 1 and the order of section 2.
