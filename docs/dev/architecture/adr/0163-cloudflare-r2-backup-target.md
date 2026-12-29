# ADR-0163: Saving the Cloudflare token sets up the R2 backup target

Status: accepted
Date: 2026-12-04
Affects: crates/stash, crates/channels, crates/backup, dep:paseka-stash, Cargo.lock, docs/dev/architecture/module-map.md
Relates to: ADR-0159 (connectors; Q6, section 6 `cloudflare`), ADR-0128 (the stash, /secret),
ADR-0072 (library crates and their users), ADR-0118 (paseka-backup, its repositories, `init` and
`copy_from`), ADR-0155 (English outside the locales)

## Context

ADR-0159 Q6, the owner's answer: one Cloudflare connector with one token, and "Connecting it sets
up the R2 backup target automatically". The token reaches `paseka-tg` through /secret as
`CLOUDFLARE_API_TOKEN`. `paseka-backup` copies each night's snapshot to every repository of
`backup.toml` and knows nothing of the stash. R2 speaks the S3 API, which restic reaches with its
`s3:` backend and the variables `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY`.

Cloudflare's documentation states the facts this decision rests on:

- `GET /client/v4/user/tokens/verify` answers the token's `id` and `status`
  (developers.cloudflare.com/api/resources/user/subresources/tokens/methods/verify/). A token an
  account owns (prefix `cfat_`, Manage Account, Account API Tokens) answers HTTP 401 there and
  verifies at `GET /client/v4/accounts/{account_id}/tokens/verify` with the same `id` and `status`
  (amended 2026-12-04, hotfix: the setup takes the account path for such a token, a user's token
  (`cfut_`) the user path, and a token without a prefix the user path, then on a 4xx the account
  path of its one account).
- `GET /client/v4/accounts` lists the accounts the token reaches, each with `id` and `name`,
  `per_page` at most 50 (developers.cloudflare.com/api/resources/accounts/methods/list/).
- `POST /client/v4/accounts/{account_id}/r2/buckets` with `{"name": ...}` creates a bucket; the
  token needs Workers R2 Storage Write
  (developers.cloudflare.com/api/resources/r2/subresources/buckets/methods/create/). A name that
  already exists in the account is HTTP 409, `BucketConflict`
  (developers.cloudflare.com/r2/api/error-codes/).
- R2's S3 endpoint is `https://<ACCOUNT_ID>.r2.cloudflarestorage.com`, and a user API token's S3
  credentials are the access key id = the token's `id` and the secret access key = the SHA-256 hex
  of the token's value (developers.cloudflare.com/r2/api/tokens/).
- R2's region is `auto`, and `us-east-1`, restic's default, aliases it
  (developers.cloudflare.com/r2/api/s3/api/), so restic needs no region option.

## Decision

1. Setup on save. When /secret saves or replaces `CLOUDFLARE_API_TOKEN`, `paseka-tg` runs the
   setup after the store's write and before it answers, on the loop thread, with the agent and the
   loopback test switch of the connector check (ADR-0159 section 6), each call bounded the same way
   and the token only in its `Authorization: Bearer` header:
   - it verifies the token and takes its `id`;
   - it lists the accounts (`per_page=50`); exactly one is required. With none it says so; with
     more it names them and tells the owner to limit the token to one account;
   - it creates the bucket of section 3; 2xx and 409 are success, 403 reads "the token lacks
     Account -> Workers R2 Storage -> Edit", another status names it;
   - it saves the stash entry `CLOUDFLARE_R2_BACKUP` (section 3).
   The token stays saved whatever the outcome, and the connector check is unchanged. A failed setup
   leaves the entry of an earlier token as it is and its line names the bucket that stays (amended
   2026-12-29, #896; before, it deleted the entry): the bucket's name is nowhere else, and keys that
   no longer work fail the nightly run, which the owner hears of. Deleting `CLOUDFLARE_API_TOKEN`
   with `/secret_delete` deletes `CLOUDFLARE_R2_BACKUP` too.
2. One line of outcome. The answer to the form adds one line, "R2 backups: bucket `<bucket>`
   ready" or "R2 backups not set up: `<reason>`", in `engine.language` or the owner's language;
   the Russian lives in the locale file `crates/channels/src/tg/r2.ru.txt` (ADR-0155). The system
   event to the engine carries the same line and never a value; a log line names no value.
3. Bucket and entry. The bucket is the one the entry already names (amended 2026-12-29, #896), so
   that a host restored under another hostname goes on in its old bucket. A token of another account
   than the entry's endpoint is refused before the bucket call, with a line naming the bucket:
   otherwise an empty bucket of the same name would be made there. To start anew in another account
   the owner deletes the entry with `/secret_delete CLOUDFLARE_R2_BACKUP` first. An entry that
   cannot be read stops the setup with a line saying so, since its bucket is not known. Without an entry
   the bucket is `paseka-<host>`: the machine's hostname from
   `/proc/sys/kernel/hostname`, lowercased, every character outside `[a-z0-9-]` turned into `-`,
   the name cut to 63 characters and a trailing `-` dropped, which R2 refuses. The entry's comment
   is "R2 backup target, set up from CLOUDFLARE_API_TOKEN"; its value is the JSON object
   `{"endpoint", "bucket", "access_key_id", "secret_access_key"}` with the endpoint of the account,
   the token's id and the SHA-256 hex of its value. The module `r2` of `paseka-stash` holds the
   names, the bucket rule, the derivation and the one encoder and decoder of the value; its users
   are `paseka-tg`, which writes it, and `paseka-backup`, which reads it and sets its bucket (section 5).
4. The repository `r2`. `paseka-stash` gains the user `paseka-backup` (ADR-0072).
   `paseka-backup` finds `paseka.toml` as every module does (`PASEKA_CONFIG`, else under the config
   home), takes its `stash.dir`, else the stash's default under the state home, also without a
   `paseka.toml`, and reads `CLOUDFLARE_R2_BACKUP` there. When it holds the entry, the
   configuration gains a last repository `r2`: url `s3:<endpoint>/<bucket>`, `copy_from` the first
   repository.
   - Its keys reach restic only in the environment of that repository's commands
     (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`), never in argv, output or the plan.
   - `backup.toml` may not name a repository `r2`: one config line says the name is taken by the R2
     target.
   - `plan` lists it as `repository r2 <url> (copy from <first>) (from the stash entry
     CLOUDFLARE_R2_BACKUP)`; with the token in the stash but no entry it prints one line saying the
     target is not set up and that the bot's answer to /secret said why.
   - `backup` gives it the probe-then-init step of `init` (`restic cat config`, then, when the
     probe fails, `restic init` with its source's chunker parameters as for any copy target), then
     copies the first repository's new snapshot to it, with the direct backup, retention and check
     of ADR-0118 as for any repository. First use (ADR-0118 section 8) counts it as new.
   - A stash or entry that cannot be read is one failure line `paseka-backup: r2: stash entry
     CLOUDFLARE_R2_BACKUP: <reason>; the repository r2 is left out` in `plan`, `backup` and `init`;
     the other repositories still run and the exit status is 1.
   - Without the entry and the token nothing changes.
5. The bucket of another host (amended 2026-12-29, #896). `paseka-backup r2-bucket BUCKET` puts
   `BUCKET` into the entry and keeps its endpoint and keys, for a new host that has the token but
   not the old host's stash. It refuses a name that is not 3 to 63 of `[a-z0-9-]` with no `-` at
   either end, the rule the entry is read by, and a stash without the entry. It calls nothing: it
   says that the host which still backs up into the bucket must be stopped first and names the
   check, `paseka-backup snapshots r2`. With it `paseka-backup` writes the stash. Its read and its
   write are two calls of the store, so it is not for a moment when the bot saves the token.

## Consequences

- The owner sends one token and the nightly backup reaches R2 with nothing else to do; a token that
  cannot do it says why in the bot's answer and in `plan`.
- `paseka-backup` links `ring` through `paseka-stash` to open the entry; its size budget (ADR-0118
  section 13) is measured by `ci/budgets.sh` as before.
- The S3 secret key is the hash of the token: replacing or rolling the token changes it, and the
  setup on save writes the new one.

## Left out

- Restoring from R2 beyond what `restore` does for any repository.
- Several Cloudflare accounts, a bucket lifecycle, retention on R2's side.
- Typed Cloudflare tools and the token's expiry warning.
