# paseka roadmap: alpha → beta

This is the public roadmap for outside contributors. It shows the stages from today's
alpha to a beta and the open issues that move each stage forward. The detailed sprint
plan of the maintainers (sprints U1–U5, pilot and cutover) is in [docs/roadmap.md](docs/roadmap.md).

All issues below have the `help wanted` label unless marked *needs decision*. Each issue says
where to start, how to check your change locally and when it is done. To take one, see
[Contribute](README.md#contribute).

## Where we are: alpha pre-releases

The MVP slice is built and piloted: the agent loop (`paseka-engine`) against qb's model
gateway, the Telegram channel (`paseka-channels`) and the owner inbox delivery (`paseka-core`).
Alpha pre-releases are published from CI on the
[releases page](https://github.com/pasekahq/paseka/releases), for testers who can follow a
runbook, not for general use; [Release and install](README.md#release-and-install) says how to
install one. Stage 1 below is not done until all of its criteria are met.

## Stage 1: alpha (first pre-release, `v0.1.0-alpha`)

Goal: a CI you can trust and docs that match the code, so that a newcomer can build, test and
change paseka without asking anyone.

Done when:

- the MVP pilot and cutover are finished (maintainers);
- the first musl pre-release is published from CI (done: `v0.1.0-alpha`);
- CI on `main` is green without reruns for two weeks, and a full run takes about 8 minutes;
- the contract tooling (`xtask contracts`, `xtask arch`) catches the known gaps;
- the README and ADRs agree with the code.

Issues:

**Flaky tests**
- [#333](https://github.com/pasekahq/paseka/issues/333) e2e `/stop` test should check the whole process group
- [#334](https://github.com/pasekahq/paseka/issues/334) wall-clock-bound tests fail under load: inject a clock or wait on events
- [#335](https://github.com/pasekahq/paseka/issues/335) core test `stale_socket_is_replaced` races
- [#336](https://github.com/pasekahq/paseka/issues/336) channels inbox hold test flakes under load
- [#337](https://github.com/pasekahq/paseka/issues/337) garden restart race on the dense check (*needs decision*)
- [#338](https://github.com/pasekahq/paseka/issues/338) core deliver lease test races the consumer's first step (good first issue)
- [#339](https://github.com/pasekahq/paseka/issues/339) inject a clock into `deliver::Consumer`
- [#340](https://github.com/pasekahq/paseka/issues/340) `deliver.rs` upper wall-clock bounds fail on loaded runners
- [#341](https://github.com/pasekahq/paseka/issues/341) CI test job red on a tree that passed minutes earlier

**CI speed**
- [#342](https://github.com/pasekahq/paseka/issues/342) split the serial budgets job into parallel parts
- [#343](https://github.com/pasekahq/paseka/issues/343) re-measure a noisy budget inside `ci/budgets.sh`
- [#344](https://github.com/pasekahq/paseka/issues/344) docs-only PRs run only the fast checks

**Contract and architecture tooling**
- [#354](https://github.com/pasekahq/paseka/issues/354) `xtask contracts compat` misses an added `allOf` / `if-then`
- [#355](https://github.com/pasekahq/paseka/issues/355) contract ids sort wrongly (good first issue)
- [#356](https://github.com/pasekahq/paseka/issues/356) refuse inline tables in C9 TOML instances
- [#357](https://github.com/pasekahq/paseka/issues/357) `xtask arch`: admission check for the test lock file and license ids

**Docs**
- [#360](https://github.com/pasekahq/paseka/issues/360) docs tail after Garden v1 (good first issue)
- [#361](https://github.com/pasekahq/paseka/issues/361) doc nits: heading spacing, crate description, MB vs MiB (good first issue)
- [#362](https://github.com/pasekahq/paseka/issues/362) ADR-0001 rule 5: stale list of CI tools (good first issue)
- [#363](https://github.com/pasekahq/paseka/issues/363) ADR-0031 Consequences is out of date (good first issue)
- [#364](https://github.com/pasekahq/paseka/issues/364) `paseka status` docs

## Stage 2: beta

Goal: the assistant on paseka does everything the reference implementation does, the code has
no duplicated plumbing, and the storage holds up under load.

Done when:

- the remaining behaviour of the reference implementation is ported;
- shared wire, HTTP and query helpers live in one place;
- SQLite hot paths have no full scans and the garden night run is within its budget;
- the first beta release is published.

Issues:

**Parity with the reference implementation**
- [#345](https://github.com/pasekahq/paseka/issues/345) `paseka-engine`: continue a reply cut by the output limit, port the repetition guard
- [#346](https://github.com/pasekahq/paseka/issues/346) `paseka-engine` web tools: non-UTF-8 settings paths, result cap for `web_extract`
- [#347](https://github.com/pasekahq/paseka/issues/347) `paseka-tg`: redact secrets in provider failures before they reach the chat (*needs decision*)
- [#348](https://github.com/pasekahq/paseka/issues/348) `agent::text` joins text blocks with `""` instead of `"\n"` (good first issue)

**Refactoring**
- [#349](https://github.com/pasekahq/paseka/issues/349) move the duplicated UDS HTTP/1.1 framing and base64 into `paseka-contracts`
- [#350](https://github.com/pasekahq/paseka/issues/350) one HTTP/1.1 head parser for `core::serve` and `core::c6`
- [#351](https://github.com/pasekahq/paseka/issues/351) one FTS5 query sanitizer for engine and memory
- [#352](https://github.com/pasekahq/paseka/issues/352) garden tests: one shared module for the fake clock and scratch dir (good first issue)
- [#353](https://github.com/pasekahq/paseka/issues/353) `paseka-channels`: one command-word split helper, checked arithmetic (good first issue)

**Storage and performance**
- [#358](https://github.com/pasekahq/paseka/issues/358) SQLite IO profile: WAL, batch commits, `EXPLAIN` tests for hot queries
- [#359](https://github.com/pasekahq/paseka/issues/359) `paseka-garden`: one read-write SQLite connection per process
- [#365](https://github.com/pasekahq/paseka/issues/365) garden night is 4.2x slower on a crowded entity; `budgets.sh` passes a missing key

**Features**
- [#366](https://github.com/pasekahq/paseka/issues/366) hive ladder: name a model family, resolve it to the newest model at launch
- [#367](https://github.com/pasekahq/paseka/issues/367) STT vocabulary that grows with the user's consent

## Related repositories

- [pasekahq/quota-balancer](https://github.com/pasekahq/quota-balancer) (qb): the model gateway paseka talks to. [Open issues](https://github.com/pasekahq/quota-balancer/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22).
- [pasekahq/ummanu](https://github.com/pasekahq/ummanu): the task board and sprints. [Open issues](https://github.com/pasekahq/ummanu/issues?q=is%3Aissue+is%3Aopen+label%3A%22help+wanted%22).
- All `help wanted` issues across pasekahq: [search](https://github.com/issues?q=is%3Aopen+is%3Aissue+org%3Apasekahq+label%3A%22help+wanted%22).
