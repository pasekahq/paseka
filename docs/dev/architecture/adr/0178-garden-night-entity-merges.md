# ADR-0178: The night merges entities of the garden that are one, judged by the model, reversibly

Status: accepted
Date: 2026-12-10
Affects: crates/garden, crates/engine, contract:C7, .github/workflows/gen.yml
Relates to: ADR-0046 (section 2, the edge resolves names and never picks one of two entities), ADR-0078 (the night gardener and its stages), ADR-0096 (the judge of new facts, its supersede rule, `reconcile_review` and `reconcile_undo`), ADR-0044 (the store and its schema)

## Context

The edge resolves a candidate's entity by its name and creates a new entity when none matches
(ADR-0046 section 2). One person or place then lives in the garden under two or more entities: a
diminutive and the full name, a Latin and a Cyrillic spelling, an inflected form, a typo. Their
facts are split, so search, the core profile and the judge of new facts (ADR-0096) each see half
of them. On 2026-12-10 the owner asked that the garden find such entities and merge them by
itself, with the merges listed and reversible, as the judge of new facts does.

The store already merges and unmerges (schema 18): `Store::merge_entities` writes a journal row
that `Store::unmerge` reverses, and `merge_verdicts` keeps every verdict on a pair.

## Decision

1. **Candidates** (built). `merge::candidates` pairs entities of one kind, people, places and
   items, that are not merged away: every token of the shorter of two of their names or aliases
   matches a distinct token of the other (equal, equal transliteration, equal Russian stem, one
   full given name of the word list, or the edge's one-edit rule), or one is among the nearest
   entities of the other by the mean vector of its current facts under the embedder's model.
   Name pairs come first, then pairs with more current facts. A pair with any verdict is never
   offered again. Namesakes with other surnames are not paired.

2. **The judge** (built, `crates/engine/src/night/merge_judge.rs`). A model sees both sides of a
   pair, name, aliases and at most 20 newest current facts each, and answers `same`, `different`
   or `unsure` with a one-line reason. The prompt's version is `merge-v1`; the judge's label is
   the model id and that version.

3. **Applying a verdict** (built, C7 `merge_take` and `merge_done`). `merge_take` reads only: the
   candidates outside the judged pairs, with the dense signal of the model of the daemon's ready
   helper (none while no helper is ready), each side with at most 20 current non-secret facts,
   newest first. `merge_done` checks every item before it applies any: an unknown entity is
   `not_found`; a pair of one entity, of two kinds, or with an empty reason is `invalid_request`.
   Then each item is one unit of work:
   - a pair with an entity merged away is `stale`, and nothing is recorded;
   - every other verdict is a row of `merge_verdicts` with the judge, the reason and the prompt
     version, the last word of the judge's label;
   - `different` and `unsure` are `recorded`;
   - `same` merges into the entity with more current facts, on a tie the smaller id, with the
     origin `night`, the judge and the reason, and is `merged` with the journal row and the
     survivor;
   - a merge the store refuses because both entities hold current facts of one attribute over
     overlapping validity resolves each such pair first by the supersede rule of the judge of new
     facts (ADR-0096 section 2): the higher source rank wins, then the later `valid_from`, then the
     later recording, then the survivor's fact. Stage d and this path call one function for the
     rule. The loser is retracted as stage d retracts it, kept outside the winner's valid interval,
     with a `reconcile_judgement` row (relation and outcome `supersedes`, basis `lexical`, a note
     naming the merge), so `reconcile_review` lists it and `reconcile_undo` reverses it; an undo
     writes the fact back on the entity its own entity was merged into. The merge is then retried
     once. A second refusal is `refused` with the store's message, and the retractions stay.
   A `merge_done` that merged or retracted renders the core profile and wakes the worker. The
   daemon's binary budget is 2,883,584 B, since these methods link the merge code into it.

4. **The journal and unmerge** (built, schema 18). Every merge is a journal row with what an
   unmerge needs; an unmerge makes `from` live again with its names, facts and references and
   records the verdict `different` of the judge `owner` on the pair, so it is not offered again.

5. **The owner's review** (built). C7 `merge_review` lists the merges, newest first, in pages of
   at most 50 (`before`, `next`), each a `MergeChange` with both entities' ids and stored names,
   `by`, the judge, the reason, `state` `applied` or `undone` and `undone_at`; `merge_undo`
   reverses one through `Store::unmerge` with `by` `owner` and answers it as it now stands. An
   agent reads the list with the engine's tool `garden_review` and `list: merges`, beside the
   judge's changes of ADR-0096 (`list: changes`, the default), only when the owner asks; no
   agent tool undoes a merge.

6. **The night stage** (built, stage e, `crates/engine/src/night/stages/merge.rs`).
   `paseka-engine night` runs it after stage d: it takes pages of `merge_take`, has the judge
   decide them in calls of at most 10 pairs and hands every verdict to `merge_done`. It spends up
   to `night.judge_max_usd` of its own, counted apart from stage d's and from `night.max_usd`.

7. **A one-off pass** (built, `paseka-engine merge-pass`). It runs stage e's walk once against
   the garden its config names, meant for a copy of the store, with a report of every pair: a
   dry run, the default, judges and sends no `merge_done`; `--apply` also applies the verdicts.
   It spends up to `night.judge_max_usd`, counted apart.

8. **Nothing is pushed to the owner.** No C1 event and no message: merges are listed only on the
   owner's request. The counters a later card adds to `health` are anonymous: no names, no texts,
   no ids.

9. **Regeneration on pipeline branches.** Workflow `gen.yml` also runs `cargo xtask adr-index`
   after the module map, and a push that changes an ADR triggers it, so a worker never writes the
   ADR index by hand.

## Consequences

- The garden decides nothing about names by itself: every merge follows a judge's `same`, and
  every merge and retraction it makes is listed and reversible.
- A merge refused twice leaves its retractions in place, each reversible on its own; the pair is
  not offered again, as every judged pair.
- C7 0.15.0 gains the two methods, an additive change. No schema change of the store.
