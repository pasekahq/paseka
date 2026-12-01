# Modules

Status: alpha. The agent loop (`paseka-engine`, against qb's model gateway), the Telegram channel
(`paseka-channels`) and the owner inbox (`paseka-core`) make the MVP (see the [roadmap](roadmap.md) and
[ROADMAP.md](../ROADMAP.md)); `paseka-memory` serves the archive store as a daemon; `paseka-hive` and
`paseka-glue` are still empty shells. Code moves in step by step from the existing Python system.

| Crate | Purpose |
|---|---|
| `paseka-contracts` | Rust types generated from `contracts/` |
| `paseka-core` | owner inbox and events, module registry, config, notifications, MCP tools, `paseka` CLI, `paseka-connectors` runner of the source connectors |
| `paseka-hive` | task cards executed by agent "heads", acceptance, delivery |
| `paseka-garden` | garden of typed facts about the owner's life and their retrieval ([README](../crates/garden/README.md)) |
| `paseka-memory` | archive of raw items of every source and the forest of session summaries made from it (C10) ([README](../crates/memory/README.md)) |
| `paseka-runtime-adapters` | bridges to agent runtimes |
| `paseka-channels` | owner channels (Telegram first) |
| `paseka-glue` | bridges to standalone products (quota balancer, A2A gate) |
| `paseka-engine` | own agent loop: tools, sessions; models only through the qb gateway |
| `paseka-connector-test` | source connector over a synthetic source, the test subject of the connector runner (C11) |
| `paseka-connector-mcp-example` | source connector wrapping a ready MCP server's listing tool, the pattern for wrapping one; not released (C11) |
| `paseka-api` | the web dashboard and the clients' API: functions on and off, each plugin's tab drawn from its view spec, settings, prompts; three themes, Russian and English ([details](dashboard.md), ADR-0130) |
| `paseka-plugins` | the host of the product plugins: turns one on and off, runs its store and tools, and gives the engine its tools over MCP (part of `paseka-core`; [details](plugins.md), ADR-0126, ADR-0129) |
| `paseka-plugin-nutrition` | the first plugin, the food journal with calories, protein, fat and carbs ([details](plugins.md), ADR-0133) |
| `paseka-plugin-garmin` | Garmin (optional, off by default): steps and workouts from the owner's Garmin watch through Garmin's Personal API with the owner's own key saved with /secret, imported into "Sport and movement" without doubles ([details](plugins.md), ADR-0151) |
| `paseka-plugin-activity` | "Sport and movement": the owner's own kinds of activity and goals by day or week, entries from the chat, an empty day 0 ([details](plugins.md), ADR-0147) |
| `paseka-plugin-finances` | the money journal "Finances": expenses and income from the chat with categories, deposits and debts as balances, totals in the main currency ([details](plugins.md), ADR-0144) |
| `paseka-feedback` | signals of an unhappy owner, local insights, the statistics batch and bug reports that leave only after the owner's yes ([details](feedback.md), ADR-0127) |
| `paseka-intake` | the project's own intake of approved reports; not run by an owner ([details](feedback.md), ADR-0137) |
| `paseka-stash` | the owner's secrets: the one-time form protocol and the encrypted store ([details](secrets.md), ADR-0128) |
| `paseka-priv` | privileged helper: a root daemon that runs a fixed, audited list of root commands for an engine installed with its sandbox, which has no sudo (ADR-0073, ADR-0117) |

Modules never depend on each other; they share only the generated contract types and talk
over the wire. Standalone products (for example [qb](https://github.com/pasekahq/quota-balancer))
live in their own repositories and are pinned in [`ecosystem.lock`](../ecosystem.lock).
The current module graph: [docs/architecture/module-map.md](architecture/module-map.md).
Decisions: [docs/architecture/adr/](architecture/adr/).
