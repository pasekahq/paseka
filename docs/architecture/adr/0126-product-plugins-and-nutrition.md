# ADR-0126: Product plugins: the package, its manifest, one logic behind the agent and the clients, and nutrition as the first plugin

Status: proposed
Date: 2026-11-30
Affects: none
Relates to: ADR-0002 (module classes), ADR-0016 (the engine loads no Hermes plugins), ADR-0047 (the garden as a live module), ADR-0054 (the core tier and skills as data), ADR-0056 and ADR-0064 (the connector runner, its launcher and its network broker), ADR-0071 (typed tools over MCP for the engine), ADR-0082 and ADR-0100 (timed cards, series and reminders), ADR-0085 (the owner's images reach the model), ADR-0091 (hardware profiles), ADR-0108 (one SQLite writer per file), ADR-0115 and ADR-0118 (backup and module manifests), ADR-0119 (the strict TOML subset), ADR-0125 (the eval suite and the plugin eval contract of its section 6.10, proposed)

## Context

- The owner's dashboard decisions (2026-11-30). Paseka gets a main dashboard for a
  non-technical user: important settings and functions turned on and off with a checkbox.
  Product functions beyond the core come as plugins: nutrition (calories and macros),
  autobiography and people cards, finances, and more later; the developer trace is a plugin
  that is off by default. Turning a plugin on makes the bot start asking for its inputs (meal
  photos, receipts, barcodes) and makes a tab appear in the web client; turning it off stops it
  and keeps the data. A plugin ships "scripts and evaluated prompts". Prompts are hidden but
  editable, behind the warning that quality may degrade. One backend serves several clients: the
  web (full), a Telegram Mini App (short), a mobile app later. **The logic lives in the engine's
  API; clients only show.** Each plugin gives a web tab and a Mini App card. Paseka is open
  source and self-hosted: no plans, prices or payment screens; the owner brings their own model
  subscription or keys through qb.
- Three clickable dashboard sketches exist (fictional data). The owner kept all three as
  **themes**: one structure of components, the theme only changes the look. The sketches
  flattened the functions (a plugin was a toggle and a static list), so before a real dashboard
  is built the structure of a plugin has to be fixed. The owner asked to start with nutrition,
  where the most has accumulated.
- What has accumulated. The reference secretary (the owner's own deployment, private) has kept a
  food journal for ten weeks. Its parts, and what each taught:
  - A day file per logical day, written by a script that refuses a meal without all seven
    values (energy, protein, fat, carbohydrate, saturated fat, free sugar, fibre). About 540
    meal records over 69 days; 99.8 % carry all seven values, **84 % carry at least one
    estimate**, **39 % were written after the fact** (the time eaten differs from the time
    logged), 16 % carry caffeine. The record shape drifted: besides the documented keys, seven
    ad-hoc keys appeared (notes on values, the basis of a caffeine figure, a correction time),
    and one record carries its values flat instead of nested. A composite meal is one record
    with the components only in its text, so it cannot be recomputed when a product's values are
    corrected.
  - A catalogue of the owner's products in free Markdown: about 90 entries with aliases ("the
    pudding", "the granola"), brand, pack size, the default portion, values per 100 g with a
    source mark (label or estimate), caffeine per serving, spoon and portion calibrations, the
    current batch-cooked dish, places and their dishes, and an archive of products from a
    previous country of residence. Rules grown on it: an alias takes the catalogue's portion and
    values without asking; a value the owner names wins over the catalogue; a product changes
    (new brand) in the catalogue first, then it is logged; the source order is label, then Open
    Food Facts by barcode or name, then an estimate, and the record names the source; a weight
    without a qualifier is raw, before cooking.
  - A skill with about 95 reference notes of corrections: leftovers spread over days, a pot
    cooked once and eaten in parts, a photo of the dish first and of the label later, a pack
    eaten in fractions, the same meal reported twice, a correction that must edit in place, a
    "drank it" that answered a reminder of something else, a meal from a named place whose menu
    must be looked up before estimating.
  - A private web dashboard that reads the day files and computes its own totals, the shares of
    free sugar and saturated fat in the day's energy (WHO limits), the target ranges and "unknown
    is not zero"; the agent's script computes the same totals separately. Two implementations of
    one arithmetic have already disagreed on what "incomplete" means.
  - The owner's targets live in a notes file that both the agent and the dashboard read.
  - Meds, activity, sleep and weight share the same day file with food. They are not nutrition.
- What paseka has today. Modules are crates (class 2) or class-1 products (ADR-0002); the
  engine loads no in-process plugins (ADR-0016) and reads skills from one directory (ADR-0054).
  Source connectors are out-of-process programs with a manifest, run by the core's runner under
  Landlock, seccomp and a network broker (ADR-0056, ADR-0064); typed tools reach the engine over
  MCP (ADR-0071); reminders are hive series (ADR-0082, ADR-0100); backups are driven by module
  manifests (ADR-0118). There is no HTTP API for clients and no web client yet. All code in this
  repository is Rust; Python only in `hive-py/` and `ci/`.
- The eval contract of a plugin is ADR-0125 section 6.10 (proposed, open): a plugin package
  carries `evals/`, must ship the scenarios `.contract`, `.toggle`, `.rights`, `.capture`,
  `.query`, `.zeros`, `.injection`, `.reminders`, `.prompt-edit`, `.cost`, and is not offered as a
  checkbox while its check fails. This record defines the package those scenarios check.

The word "module" already means a crate in this repository. This record says **product plugin**
(the owner's "модуль"/"плагин" of the dashboard), or plugin for short.

## Decision

### 1. What a plugin is, and the test for one

A product plugin is an optional function of the owner's life that owns one domain of records,
can be turned off without anything else in paseka breaking, and is built from data the owner
gives it. Nutrition, finances, autobiography and people cards, meds and the developer trace are
plugins. The garden, the archive, the hive, channels, reminders, qb and the dashboard's own
pages (home, settings, advanced, developers) are core: everything else depends on them.

The test, as ADR-0002's for classes: a function is a plugin when (1) the owner can do without it,
(2) its records are its own and no core module reads its store, (3) it reaches the core only
through the services of section 6 and the contract of section 3, and (4) its domain does not
overlap another plugin's (a meal is nutrition, the money paid for it is finances; ADR-0125's
`.zeros` checks that neither lands in the other).

A plugin is not a crate class and not code inside the engine. It is a **package**: data (manifest,
skills, prompts, schema, view specs, evals, a seed catalogue) plus at most one program that does
the plugin's logic out of process.

### 2. The package

```
plugins/<name>/
  plugin.toml          the manifest (section 3)
  skills/<skill>/      skills in the engine's format: SKILL.md and references/ (ADR-0054)
  prompts/<id>.md      factory prompts the owner may override (section 8)
  schema/              NNNN-<slug>.sql migrations of the plugin's store, forward only
  views/               web.json (the tab) and card.json (the Mini App card), section 7
  seed/                optional shipped data (a generic catalogue), loaded on first enable
  evals/               the scenarios of ADR-0125 section 6.10 and their fictional gold
  LICENSE, README.md
```

The program is built from a crate and is not in the package tree:

- **First-party plugins** live in this repository: the package under `plugins/<name>/`, the
  program in the crate `crates/plugin-<name>`, package and binary `paseka-plugin-<name>`, class 2,
  contracts C12 and C9, workspace dependency `paseka-contracts` only (hard rule 1). It is released
  with the other binaries and covered by budgets like them. Its own ADR names its dependencies.
- **Other plugins** (later, phase 4) are the same package in a directory `plugins.dir` of the
  owner's server, as connectors are in `connectors.dir` (ADR-0056): the program may be in any
  language, because it speaks only the wire of section 4. The developer trace, today its own
  repository, becomes such a package built in that repository.
- A plugin without logic of its own (prompts and skills only) ships no program; its tools are
  none and its views read only core endpoints. Every plugin named by the owner has logic, so this
  is the exception.

Reason: one repository for the first plugins keeps contract changes atomic (a C12 bump, the host
and the plugin in one pull request) while the contract is young; the directory form keeps the
door open for plugins we do not write.

### 3. The manifest `plugin.toml` and the contract C12

The manifest is read by the strict TOML subset of ADR-0119 (tables, arrays of tables, strings,
integers, booleans, flat arrays). Its JSON form is defined in a new contract **C12 "Product
plugin" 0.1.0** (`contracts/c12-plugin.schema.json`), which also holds the program's wire messages
(section 4) and the view spec (section 7). Fields:

| Field | Meaning |
|---|---|
| `name` | `^[a-z][a-z0-9_-]{0,31}$`, equal to the directory name; the namespace of its tools, tags, settings, store and series |
| `version` | the plugin's semver; the store's schema version is separate (`schema/`) |
| `contract` | the C12 version it speaks; the host refuses another major |
| `class` | `product` (on the Functions page) or `developer` (on the Developers page, off by default) |
| `default_enabled` | false for every plugin; the owner turns it on |
| `title`, `summary` | per language (`ru`, `en`): what the checkbox says and what turning it on will make the bot do, in the owner's words, no jargon |
| `program` | the binary name, or absent |
| `[[tool]]` | each operation the program serves: `name`, `kind` (`read` or `write`), `faces` (`agent`, `client`, or both, section 5), input and output as `$ref` into C12 or the plugin's own schema file |
| `[rights]` | `network`: `host:port` entries for the broker (nutrition: the Open Food Facts API); `archive`: C10 sources it may read (for example the owner's photos); `garden`: the fact kinds it may propose (section 6); `hive`: whether it creates series (for reminders) |
| `[[setting]]` | typed owner settings shown on its settings card: `key`, `type` (`int`, `decimal`, `bool`, `time`, `enum`, `range`), `default`, `label` per language, `dated` (a setting whose history matters, as targets do) |
| `[[schedule]]` | reminders and periodic jobs: `id`, `cron` or `every`, the owner-language text or the tool to call, `quiet_hours` respected (always true for owner-facing ones) |
| `[[input]]` | what the plugin claims from the owner's messages, for the routing skill: `kind` (`photo`, `barcode`, `receipt`, `text`, `voice`), a one-line description per language |
| `[[prompt]]` | `id`, file, sha256 of the factory text, the eval scenarios that cover it |
| `[budget]` | model calls and an upper bound in dollars per day of normal use (ADR-0125 `.cost`) |
| `evals` | the evals directory |

C9 gains `plugins.dir` (default `@DATA@/plugins`), `plugins.state` (default
`@STATE@/plugins`) and `engine.day_start` (section 6). Which plugins are on is **state, not configuration**: the owner toggles it
from the dashboard (no function lives only in the console), so it is kept by the host (section
4), and `paseka plugin enable|disable` is the same operation from the console.

### 4. The host and the program's wire

A new binary **`paseka-plugins`** of `paseka-core`, beside `paseka-connectors` and for the same
reasons (ADR-0056 section 1: the core holds the registry, the config and the launcher; the engine's
unit is the agent's sandbox, not a supervisor). It:

- keeps the registry `@STATE@/plugins/host.sqlite`: installed packages with version and sha256,
  enabled flag, schema version, the owner's prompt overrides and settings, an audit line per
  toggle, edit and migration;
- serves the plugins' tools to the engine as one MCP server on loopback (the pattern of
  ADR-0071: typed tools, a refusal with a reason instead of a traceback), listing only the
  tools of enabled plugins with `agent` in `faces`;
- serves the same tools, plus manifest, settings, prompts and views, to the client API of section
  5 over its Unix socket;
- runs the program **once per call**: one C12 `Request` JSON on stdin, one `Response` on stdout,
  under the launcher of ADR-0056 and ADR-0064 (Landlock: read the package, read and write
  `@STATE@/plugins/<name>/` only; seccomp; the network broker with the manifest's `network`
  hosts; a kill at the call's deadline). Calls to one plugin are serialised, so its store has one
  writer (ADR-0108). No plugin process exists between calls, so an installed plugin costs no RSS
  (the `lite` profile of ADR-0091 has 4 GiB for everything);
- turns a plugin on and off (section 9) and writes its backup manifest (ADR-0118).

The program owns its store `@STATE@/plugins/<name>/store.sqlite` and applies the package's
migrations on `migrate` requests. It calls a model only through qb's C4G socket, passed by the
host as a capability (ADR-0125 `.contract` fails any other path), and only for steps that need
judgement; the agent's turn has already done the understanding in most calls (section 5).

Rejected: a long-lived daemon per plugin (RSS on `lite`, a supervisor per plugin, idle threads);
plugins as dynamic libraries or WebAssembly inside the engine (an unsafe ABI, or a runtime crate
whose size breaks the engine's 4 MiB budget, ADR-0053; and one faulty plugin would share the
agent's address space, the reason ADR-0056 gave for connectors); the plugin's logic as model
instructions only, with the model writing JSON files (the reference deployment's state: schema
drift, arithmetic done twice, totals not reproducible).

### 5. One logic, two faces: the agent and the clients

The owner's rule "logic in the engine's API, clients only show" is kept by having **each operation
exist once, in the plugin program**, and be reached two ways:

- **The agent's face.** The engine sees the plugin's tools over MCP. The model does what only a
  model can: understand the owner's words, a photo or a menu, choose catalogue candidates, guess
  an amount, estimate an unknown product. It then calls a tool with a structured request; the
  program does resolution, arithmetic, validation, deduplication and storage, and answers with the
  stored record and the day's totals, which the model reports. The model never adds numbers the
  owner will see.
- **The clients' face.** A new daemon **`paseka-api`** (its own ADR, phase 2) is the one HTTP
  backend of the web client, the Mini App and a future mobile app: core endpoints (home: done,
  waiting, next; settings; advanced: prompts; plugins: list and toggle) and, per enabled plugin,
  its `client` tools under `/plugins/<name>/...`, passed through the host. It holds no plugin
  logic and computes nothing a plugin computes. It checks the owner's session (a web login, the
  Telegram Mini App's signed init data) and nothing else.
- A "waiting for you" question (the dashboards' "Ждёт вас": "one slice of bread or two?") is a
  record the plugin creates with its options; the bot asks it in the chat, the web and the card
  show it, and an answer from any of them is one `write` tool call. Whichever answers first wins;
  the others show it answered.

### 6. Core services a plugin uses, and what it never does itself

| Need | Core service | Not allowed in a plugin |
|---|---|---|
| The day a record belongs to | the owner's time zone is the existing `engine.timezone`; the day boundary is a new C9 key `engine.day_start` (default `00:00`; the reference deployment uses `02:00`); the host computes `day` and passes it with every request | its own day rule |
| Reminders and periodic jobs | hive series created by the host from `[[schedule]]` on enable, tagged `plugin:<name>`, removed on disable (ADR-0082, ADR-0100); language from `engine.language`; quiet hours a core setting of the dashboard (phase 2) | its own timer or daemon |
| Photos, voice, receipts | the channel stores the original in the archive (C10); the model sees the image (ADR-0085); a record keeps the archive item id | keeping its own copy of an original |
| Long-term facts | `garden_propose` of the fact kinds in `rights.garden` only (nutrition: none in phase 1; a dislike or an allergy the owner states is a garden fact the core agent writes, not the plugin) | writing its ledger into the garden |
| Web lookups | the broker to the declared hosts; menu search through the agent's web tool in the turn | any other host |
| Owner messages | none: a plugin never messages the owner directly; it creates a "waiting" record or a series card | sending anything |
| Model calls | qb C4G only, within `[budget]` | any key or vendor client |

### 7. Views: declarative, themed by the client

A plugin ships no JavaScript. `views/web.json` (the tab) and `views/card.json` (the Mini App card)
are C12 view specs: an ordered list of components from a fixed set, each bound to a `client` read
tool and its arguments:

`stat` (a value against a target range, with "unknown" distinct from zero), `ledger` (records of a
day, collapsible, each expandable to its items), `matrix` (days by metrics, sums and averages,
today marked), `series` (a metric over a period), `list`, `waiting` (questions with options),
`form` (a write tool's input), `catalogue` (searchable entries with edit), `settings` (the
manifest's settings).

The clients render these components; a theme (the owner's three: notebook, panel, calm list)
styles the same components, so every plugin gets every theme for free and no plugin can break
one. The card is the short form: at most three `stat` and one `waiting`. Rejected: plugin-shipped
JS or HTML (third-party code inside the owner's session, a theme per plugin per client); one
hand-written page per plugin per client (the logic would leak into the clients again). A plugin
that needs a component the set lacks proposes it to C12; the set grows by contract, not by
plugin.

### 8. Prompts and skills

- A plugin's skills are installed into the engine's one skills directory under the category
  `plugin-<name>` when it is enabled, and removed when it is disabled; the engine's rule of one
  directory (ADR-0016, ADR-0054) stays. A skill cannot override the core tier (safeguards and
  meta-skills).
- A prompt is a factory text in the package with its sha256. The owner's override is stored by the
  host; the advanced page shows the diff against the factory text, "restore" returns the factory
  sha256, and an edit triggers the cheap run of the prompt's eval scenarios (ADR-0125 `.prompt-edit`)
  whose result is shown next to the factory figure. A plugin upgrade with a new factory text keeps
  the override and marks it "made against an older factory version" with the new diff.

### 9. Turning on, off, upgrading

| Step | Enable | Disable |
|---|---|---|
| Package | verify sha256 against the release (first-party) or the owner's pin (others) | — |
| Store | create or migrate forward; load `seed/` once | kept byte for byte |
| Tools | listed to the engine and the API | removed from both |
| Skills | copied into `plugin-<name>` | removed |
| Schedules | series created, tagged `plugin:<name>` | series cancelled |
| Views | tab and card appear | the tab shows "off, data kept, turn on?" |
| Backup | its store in the module manifests | still backed up while the store exists |
| Audit | one line | one line |

Deleting a plugin's data is a separate owner action with its own confirmation (the safeguard
against irreversible deletion, ADR-0054). An upgrade runs the new migrations; a migration that
fails leaves the old schema and the old program in place and the plugin on, with one line to the
owner. There are no down-migrations; the backup is the way back.

### 10. The first plugin: `nutrition` ("Питание и КБЖУ")

#### 10.1 Store

| Table | What it holds | From the reference deployment's lesson |
|---|---|---|
| `product` | the owner's catalogue: names and aliases, brand, barcode, unit (g or ml), pieces (one piece = n g), the default portion, per-100 values of the seven nutrients plus caffeine and salt, **a source per value** (`label`, `off:<barcode>`, `estimate`, `owner`), `valid_from`/`valid_to`, `archived` | the catalogue is the default; a brand change starts a new version, old meals keep theirs; products of a previous country are archived, not deleted |
| `dish` | a batch the owner cooked: ingredients with raw amounts, total cooked weight if known, the share eaten so far | a pot cooked once and eaten in parts over days |
| `meal` | `at` (when eaten), `logged_at`, `day` (from the core rule at write), the owner's words verbatim, `origin` (`chat`, `photo`, `barcode`, `receipt`, `backfill`, `import`), archive ids of photos | 39 % of meals are written after the fact; the words are kept whole |
| `meal_item` | one component: a product or a dish share or a free description, amount and unit, the resolved values (a snapshot), which values are estimates, the source | composite meals become recomputable; "unknown is not zero" per value |
| `meal_revision` | every edit of a meal: the previous version, the reason, the time | corrections edit in place and stay auditable |
| `target` | dated targets: energy range, protein minimum, free sugar and saturated fat as a share of energy, fibre minimum | a past day is judged by the targets it had |
| `waiting` | open questions with options | "one slice or two?" in chat, web and card |

The seven values are required on every item, each either known or marked an estimate; null means
unknown and is never summed as zero. Caffeine is optional and absent means unknown. A weight
without a qualifier is raw. All of these are checks in the program, not in the prompt.

#### 10.2 Tools

| Tool | Kind | Faces | What the program does |
|---|---|---|---|
| `nutrition_find` | read | agent, client | catalogue search by alias, name or barcode; candidates with their default portion |
| `nutrition_lookup_barcode` | read | agent, client | the local catalogue first, then Open Food Facts through the broker; a hit is returned as a proposed product, not saved |
| `nutrition_product_upsert` | write | agent, client | adds or versions a product; a value from a label wins over OFF, OFF over an estimate, the owner over all |
| `nutrition_log` | write | agent, client | a meal with its items; resolves aliases to the catalogue's portion and values, fills the snapshot, refuses an item without its values unless marked estimates, refuses a duplicate of a meal logged within the last hour with the same items, answers the stored meal and the day's totals |
| `nutrition_correct` | write | agent, client | edits a meal or an item in place, writes a revision, answers the new day totals |
| `nutrition_dish` | write | agent, client | a batch dish and a share eaten from it |
| `nutrition_day` | read | agent, client | the day's meals, totals, shares of energy, the targets of that day and each one's state (met, over, under, unknown) |
| `nutrition_period` | read | agent, client | sums and averages over days (averages over completed days only), the matrix of the tab |
| `nutrition_waiting` | read/write | agent, client | open questions; an answer |

The agent's skill (`skills/nutrition-logging/`) is the generic part of the reference skill: the
catalogue is the default and is not asked about, look up a place's menu before estimating, a
packaged product goes through its barcode, the photo of the label may come after the photo of the
dish, a short "done" is matched against recent reminders before it is read as food, report the
meal's values, the day's total and the gap to the protein target in two lines. The owner-specific
lessons of the reference notes stay with the owner's deployment.

#### 10.3 Views

Web tab: `stat` energy, protein, free sugar share, saturated fat share, fibre against the day's
targets; `waiting`; `ledger` of the day; `matrix` of the week (energy, protein, fibre, caffeine);
`series` of energy and protein over a month; `catalogue`; `settings` (targets, reminder times).
Mini App card: energy and protein against targets, one `waiting`.

#### 10.4 Settings and schedules

Settings: the targets (dated; no default for energy and protein, the owner sets them on the first
day; WHO defaults for free sugar below 10 % and saturated fat at most 10 % of energy, fibre at
least 25 g), "weights are raw" (on), the reminder times. Schedules: an optional "what did you
eat?" at times the owner picks (off until set), and an evening summary of the day (on, after the
last meal time, respecting quiet hours).

#### 10.5 Not nutrition

Meds and supplements (with their dose reminders), activity, sleep and weight are other plugins
(`meds`, `body`), even though the reference deployment keeps them in one day file. Garmin and
other device data arrive as connectors (C11) into the archive; the `body` plugin reads those
sources by its `rights.archive`. Ordering food from a delivery service is not a plugin of this
record.

#### 10.6 Moving the reference deployment

An importer is not shipped code: a one-off hive card converts the reference deployment's day files
(every meal as one `meal` with one free-description item carrying its stored values, estimates
and caffeine kept, `origin = import`) and its Markdown catalogue (model-assisted, each product
reviewed against its source mark) through the plugin's own write tools, so every imported row
passes the same checks as a new one. The old files stay as they are until the owner retires them.

### 11. Evals

The package's `evals/` follows ADR-0125 section 6.10 unchanged: the ten required scenarios and the
nutrition additions of its item 3 (photo, text, barcode, named place; aliases without a question;
barcode from the local catalogue first; totals equal the sum exactly; caffeine on caffeinated
drinks). This record adds three assertions to `plugin.nutrition` that come from its store:
a correction leaves one meal and one revision; a product version change leaves old meals' values
untouched; a day boundary other than midnight puts a meal at 01:30 in the previous day.

### 12. Phases, each with its own ADR where hard rule 2 asks for one

1. **C12 0.1.0, `paseka-plugins`, the `nutrition` program and package, agent face only.** The
   owner uses nutrition in chat with the logic in code; the reference deployment moves (10.6).
   ADRs: the contract, the host binary, the crate `plugin-nutrition`.
2. **`paseka-api` and the web client with the view components and the three themes.** The
   Functions page toggles plugins; the nutrition tab and the advanced prompts page work.
3. **The Mini App** with the card form of the views.
4. **`plugins.dir` for plugins we do not write**, their pins, and the developer trace moved to a
   package.
5. The next plugins in the owner's order: finances, autobiography and people cards, meds, body.

## Consequences

- Every number the owner sees about a plugin's domain is computed once, by the plugin program,
  and is the same in the chat, the web and the card. The model understands; the code counts.
- The reference deployment's schema drift ends: the store has a schema, migrations and checks;
  composite meals are itemised and recomputable; corrections leave a history.
- A plugin costs nothing while idle (no process) and can be dropped without touching the core.
- The dashboard's three themes cover every plugin because plugins describe views and do not draw
  them. The price: a plugin is limited to the component set until C12 grows.
- The core grows by two binaries (`paseka-plugins`, `paseka-api`), one contract (C12) and three C9
  keys. The engine does not change beyond one more MCP server in its config.
- Owner settings that are state (enabled plugins, targets, prompt overrides) live in SQLite stores,
  not in `paseka.toml`; they are backed up through ADR-0118 and edited from the dashboard or the
  console by the same operations.
- ADR-0125 section 6.10 gets the package it checks; its `.contract` scenario reads this record's
  manifest.

## Alternatives considered

- **Plugins as skills and prompts only** (no program): the reference deployment's design. Rejected
  for the drift and duplicated arithmetic described in the context.
- **Plugin logic inside `paseka-api`** (the API computes, the agent calls the API): two faces would
  still need one implementation, and the agent would depend on a web daemon being up. The host
  serves both faces from one program instead.
- **Plugin records in the garden** as facts: the garden is for facts with provenance and
  retrieval; a ledger of thousands of numeric rows would crowd retrieval and has no use for
  embeddings. The plugin keeps a ledger; the garden keeps what the owner would remember.
- **One shared database for all plugins**: two writers on one file (ADR-0108) and no store
  isolation for `.rights`.
- **Each plugin in its own repository from the start**: contract changes would need coordinated
  releases while C12 is young. Kept for phase 4.
- **A port of the reference agent's plugins**: Hermes plugins are in-process hooks on the agent
  loop (ADR-0016), a different thing; there is nothing to port for product plugins, so this
  record is a design, not a deviation.
