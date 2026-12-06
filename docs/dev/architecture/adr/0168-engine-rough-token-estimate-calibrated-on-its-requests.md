# ADR-0168: The engine's rough token estimate is calibrated on its own requests and charges thinking

Status: accepted
Date: 2026-12-05
Affects: crates/engine
Amends: ADR-0025 (the row `_estimate_msg_budget_tokens`, `estimate_messages_tokens_rough` of its port table), ADR-0054 (section 5, the unit of the core's ceiling)
Relates to: ADR-0025 (the compressor and its token-budget tail)

## Context

The compressor keeps a verbatim tail of `target_ratio x threshold_tokens` tokens (soft budget
1.5 times that) and measures it with the reference's rough estimate: one token per four
characters, one per CJK character; the tail walk charges a row's content and its tool calls,
not its `thinking` blocks (ADR-0025). On a deployment with the defaults (`target_ratio` 0.2,
`threshold_tokens` 150,000) that is a tail of 30,000 tokens, 45,000 soft.

Measured on the deployment's journal (the C8 usage of every step against the messages it
added, 229 consecutive steps of the owner's sessions on `claude-opus-5-5`, 2026-12-01 to
2026-12-05):

- A step's prompt grows by the previous step's output tokens (factor 0.91) plus the new rows at
  one token per 2.30 characters of their JSON. Split by script: 0.42 tokens per ASCII character
  (2.37 characters a token; tool results, JSON events, code) and 0.59 per other character
  (1.70; Cyrillic). The reference's four characters a token undercounts both by 1.6 to 2.4 times.
- `thinking` blocks stay in every later request of the session at their full output tokens,
  across turns. The engine stores a vendor's thinking as an opaque payload with an empty text
  and a signature; the output a step spends beyond its visible text fits 0.38 tokens per
  signature character. The tail walk charged none of it.
- The live effect, on the session's last threshold compaction before this change: the walk
  stopped at 44,208 rough tokens (the soft budget), while the same rows weigh 86,604 by the
  measured weights; the prompt after compaction was 137,772 tokens against a threshold of
  150,000, so the session compacted again about every seven minutes (404 compactions in a week),
  each rewriting 80,000 to 90,000 tokens of cache.

## Decision

1. `compress::estimate_tokens_rough` counts one token per CJK character (unchanged), two per
   five ASCII characters and three per five other characters, rounded up. It stays a character
   count with no tokenizer; every caller (the tail walks, the rough request count without a
   reading, the no-progress check, the core's ceiling) gets the same unit.
2. The tail walks' row weight (`budget_tokens`) charges the content as the request escapes it
   (its JSON string), plus each `tool_use` and each `thinking` block of an assistant row as sent.
   A thinking block's JSON is its signature, so it weighs about 0.4 tokens per signature
   character, the measured slope.
3. The core's ceiling of ADR-0054 section 5 keeps its size, 1,536 ASCII characters: 615 tokens
   in the new unit (384 at four characters a token). The shipped core measures about 493.

This is a deliberate deviation from the reference module's `estimate_tokens_rough` (four
characters a token, from the OpenAI-era heuristic) and its budget weight; the reference port
table of ADR-0025 is amended accordingly.

## Consequences

- With the defaults the verbatim tail after a compaction is about 30,000 to 45,000 real tokens
  instead of about 87,000, so the prompt after a compaction drops well under the threshold and
  compactions are rarer; the summary covers more of the session.
- A rough count of a request without a reading is about 1.6 times higher than before: a session
  without usage compacts sooner, never later than its real size requires.
- The weights fit Claude's tokenizer on the measured mix; another vendor or a much different mix
  (English prose) is overcounted by up to about a third, which only shortens the tail.

## Alternatives

- A real tokenizer in the engine: a model file and a dependency for a budget that tolerates
  20 % error; rejected.
- Lowering `target_ratio` in the deployment's config: hides the unit error for one mix and one
  model, and leaves the thinking blocks uncharged.
