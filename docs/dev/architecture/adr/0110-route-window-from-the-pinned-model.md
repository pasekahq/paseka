# ADR-0110: The window of a route without a setting is the default of the model qb pins to it

Status: accepted
Date: 2026-11-28
Affects: crates/engine
Amends: ADR-0025 section 3 (the row of `get_model_context_length`: a route without
`context_length` runs no compaction before a step)

## Context

- ADR-0025 gives a route a compaction window only through `engine.routes.<alias>.context_length`.
  A route without it compacts only after a `context_too_long` answer, and its spill budgets keep
  their unknown-window values. A session switched by `/model` or C6 `set_route` to an alias
  without the key therefore runs into the provider's limit first.
- The reference resolves a window in `get_model_context_length` of `agent/model_metadata.py`:
  the config override, then caches and provider probes, then the static table
  `DEFAULT_CONTEXT_LENGTHS` matched by the longest key the lowercase model id contains, then
  `DEFAULT_FALLBACK_CONTEXT`.
- C4G `GET /v1/model/routes` names the model qb pins to an alias (`RouteStatus.model`; absent
  for a ladder route). The engine already reads it for C6 `set_route`.

## Decision

1. The window of a route resolves in this order (`crates/engine/src/window.rs`): the setting
   `engine.routes.<alias>.context_length` or its variable; else the default of the model the
   gateway pins to the alias, by the reference's static table and longest-key lookup; else no
   window, which behaves as ADR-0025 says.
2. `ulei-engine serve` reads the routes once after it binds its socket, writes one stderr line
   naming each alias the gateway lists and the default, compression and night routes with its
   window and source, then the aliases without a window, and keeps the routes. A turn reads them
   again only when that read failed; each C6 `set_route` replaces them with its own read.
   `ulei-engine run` reads them once, only for a route without the setting. A failed read never
   fails a turn: the setting alone decides, and the start line says the gateway was unreachable.
3. The table is the reference's at the pinned version without its nine keys that hold capitals,
   which the reference's match against the lowercase id never reaches.

## Differences from the reference

| Upstream function | Reference | Engine | Why |
|---|---|---|---|
| `get_model_context_length` steps 1 to 7 | persistent cache, endpoint metadata, local server, Anthropic, Copilot, Nous, Codex, models.dev and OpenRouter probes | not ported | Models only through qb (ADR-0009); the engine reaches no provider. |
| `get_model_context_length` step 9 | an unmatched model gets `DEFAULT_FALLBACK_CONTEXT` (256,000) | no window | As ADR-0025: a guessed window compacts a small route too late or a large one too early. |
| `get_model_context_length` | the model is the configured `model.default` | the model qb pins to the alias; a ladder route has none | Only qb knows which model an alias reaches. |

## Consequences

- No contract changes; C4G already names the pinned model.
- A login whose vendor serves a smaller window than the table gives the model, such as a
  200,000-token login of a 1M Claude model, needs the setting on that host.
- A new model family gets a window when the table is ported again from a later reference.
