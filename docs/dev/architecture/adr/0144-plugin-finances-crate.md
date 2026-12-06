# ADR-0144: The crate `plugin-finances`, the program of the finances plugin (phase 1)

Status: proposed
Date: 2026-12-01
Affects: crates/plugin-finances, dep:paseka-contracts, dep:serde, dep:serde_json, dep:rusqlite, plugins/finances, contract:C12, crates/api, Cargo.toml, Cargo.lock, ci/release.sh, ci/budgets.sh, deploy/install.sh, docs/dev/architecture/module-map.md
Relates to: ADR-0142 (the finances plugin, its phases and the owner's answers), ADR-0133 (the
nutrition crate, the pattern), ADR-0129 (C12 and the host), ADR-0130 (paseka-api and the web
client), ADR-0139 (one evening summary), ADR-0127 (what never leaves the install)

## Context

ADR-0142 makes "Finances" a product plugin and asks for its program as the crate
`crates/plugin-finances`, with a record like ADR-0133. Its phase 1 is the store, the categories,
the records from the chat, the web tab and the block of the evening summary. The owner's answers
(2026-12-01, msg 15140 and 15142) settle the open questions phase 1 depends on: both
visualisations (by category and over time), deposits and debts as balances in the module, no
budgets, and a main currency that is a plugin setting, EUR by default, with every record keeping
its own currency and amount and the totals converted at the ECB rate of the record's day.

## Decision

1. **The crate.** `crates/plugin-finances`, package and binary `paseka-plugin-finances`, class 2,
   contracts C12. Dependencies: `paseka-contracts`, `serde`, `serde_json`, `rusqlite` with bundled
   SQLite, as ADR-0133. No network client: the plugin has no network (ADR-0142 section 5).
2. **The package** `plugins/finances/`: `plugin.toml`, `schema/0001-init.sql` and
   `schema/tools.json`, `skills/finances-logging/`, `views/web.json` and `views/card.json`,
   `seed/categories.json` and `evals/`. As with nutrition, nothing of the package is compiled in.
3. **Money.** An amount is an integer in the minor units of its ISO 4217 currency (the exponent
   from the ISO 4217 list, published 2026-09-17, compiled in: 0 for JPY, 3 for KWD, 2 for EUR and
   RSD). The tools take an amount as decimal text (`"12"`, `"12.50"`, `"12,5"`) or a JSON number,
   read as its decimal text, never through a float; more decimals than the currency has, zero,
   a negative amount or an unknown code are refused. Sums are exact per currency.
4. **Kinds.** `expense` and `income` are summed. `deposit` and `deposit_back` (a deposit the
   owner paid and gets back) and `debt` and `debt_back` (with `direction` `borrowed`, the owner
   owes, the default, or `lent`, the owner is owed) are balances per counterparty and currency,
   open while not returned, never in a sum of expenses or income. `transfer` (money moved to the
   owner's own account or a family member who spends it for him) is listed and summed nowhere:
   what is spent of it is logged as expenses.
5. **The store** `store.sqlite`: `category` (the owner's categories, `expense` or `income`, with
   aliases; seeded once from `seed/categories.json` in the install's language), `txn` (the record
   of ADR-0142 section 2 with `amount_minor`, `currency`, `at`, `local_at`, `day`, the owner's
   `words` verbatim, `origin`, `source_ref`, a revision counter and a soft delete), `txn_item`
   (the lines of a receipt or an order), `txn_revision` (the previous version of each corrected
   or deleted record), `rate` (a currency's reference rate per 1 EUR for a day, as decimal text,
   with its source) and `waiting`. `income_plan` comes with phase 3 in its own migration.
6. **A missing amount or currency is a question.** `finances_log` without an amount or a
   currency stores no record: it opens a question in `waiting` with the record's draft («Сколько
   и в какой валюте: «такси»?», or for a missing currency the options `12 EUR`, `12 RSD`, ... of
   the main currency and the currencies of the last 90 days) and answers `asked`. The first
   answer, an option from the web or the owner's reply from the chat (an option, a text such as
   `12 евро`, or `amount` and `currency`), logs the record from the draft once; a later one is
   `conflict`.
7. **Conversion.** The main currency is the plugin setting `main_currency` (an `enum`, default
   `EUR`), set only in Settings → Plugins → "Finances". A record in another currency converts at
   the rate stored for its day, or the latest stored within the seven days before it (the ECB
   publishes on working days only), per record, rounded half away from zero in the main
   currency's minor units. The program has no network: the agent fetches the rate and stores it
   with `finances_rate`, and a tool whose total misses a rate names it under `rates_missing`.
   The ECB publishes no rate for some currencies the owner uses (RSD among them: its daily list
   of 2026-11-30 has 30 currencies, and the data API answers 404 for `D.RSD.EUR.SP00.A`); for
   those the skill takes the issuing central bank's official middle rate per 1 EUR (for RSD the
   National Bank of Serbia's) and the rate keeps its `source`. A total without a rate never
   guesses: it sums the converted part and says which amounts in which currency it left out.
8. **What the tab shows.** Every total the owner sees is in whole units of the main currency
   with its code (the owner: «суммы целыми с валютой»); the exact minor units are in the tools'
   answers for the agent. The web view: stats of the month of the chosen day (expenses, income,
   «Мне должны», «Я должен»), "Waiting for you", the month's ledger, the month's expenses by category,
   the open deposits and debts, a series of daily expenses over 30 days and a matrix of six
   months by category. The evening summary block is `finances_day`: the day's expenses and the
   open questions.
9. **Two additions to the client, one to C12.** C12 0.1.2 (additive): `Stat.note`, an optional
   line a client shows under a stat's value in place of its target (the period, or the part not
   converted), since a money stat has no target. The web client's `stat` renderer shows it, its
   `ledger` renderer shows a record's `detail` line and its day when it is not the chosen day,
   and its `list` renderer draws an item's `share` (0 to 1) as a bar, so the months by category
   read at a glance without a new component.
10. **Privacy.** Amounts, words, counterparties and rates never leave the install: the feedback's
   outward projection keeps no tool argument and names an MCP tool only `mcp` (ADR-0127); a test
   of `paseka-feedback` holds a finances call with a canary amount to that.

11. **The import of the assistant's ledger (ADR-0142 section 6, phase 4).** `finances_import`
   (agent face only) reads the ledger lines `- YYYY-MM-DD | kind | amount | category | what |
   words` with the same checks as `finances_log`, `origin = import`, and `source_ref` the FNV-1a
   hash of the line, so a line is never imported twice. A bare amount takes `default_currency`
   (the ledger's header names it; the main currency otherwise). A record's time is the first
   `HH:MM` of its `what`, else 12:00 of its day. A deposit or a debt needs its counterparty from
   `fixes` by line number; a category the owner does not have is mapped with `categories`. A
   record like one already in the store on its day (same kind, amount and currency, not an
   import) is held out as a possible duplicate unless forced. Without `confirm` the whole import
   runs in a transaction that is rolled back: the preview lists the records, their kinds with
   totals per currency, the currencies, every line it could not read with the reason, and a
   digest of exactly what would be written. With `confirm` the same run commits only when its
   digest is the one the owner saw; else `conflict` and nothing is written. Freezing the ledger
   in the notes is the agent's step after the write (the skill), since the program never sees
   the notes.

## Phase-1 limits

- Receipts and the assistant's own orders (phase 2), the salary plan and its question (phase 3)
  are later changes; the import of the assistant's ledger (phase 4) is item 11. The `origin` values of
  those sources are accepted already, so a receipt logged by hand keeps its lines.
- A rate is stored by the agent; no rate is fetched by the program or the host.

## Consequences

- Every number of the owner's money is computed by this program; the agent and the clients only
  show it.
- A schema change is a new migration file and a test, never an edit of an old one.
- The salary (about the 27th, the owner's answer) waits for phase 3; nothing of it is in the
  package, since an amount is the owner's data, not a default.
