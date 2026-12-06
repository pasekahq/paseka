# finances — Финансы

The finances product plugin of paseka (ADR-0142, ADR-0144, ADR-0148). The program
`paseka-plugin-finances` (crate `crates/plugin-finances`) keeps the owner's money journal: records
from the chat with the owner's words, receipt photos with their lines and the assistant's own
orders (one record per receipt, photo or order), kinds and categories, deposits and debts as balances apart
from expenses, rates per 1 EUR stored by the agent, waiting questions. Every number is computed by
the program; the agent and the clients only show it. Money is an integer in minor units with its
ISO 4217 currency.

- `plugin.toml`: the manifest (C12 `Manifest`); the setting `main_currency` (EUR by default) and
  the salary plan `salary_day`, `salary_currency`, `salary_usual`, `salary_time` with its monthly
  schedule `salary` and the tool `finances_salary` (ADR-0150).
- `schema/`: the store's migrations (`NNNN-<slug>.sql`: the first creates the whole schema, a
  later one only goes forward; a store older than the first is refused), the tools' input and
  output schemas (`tools.json`) and the events' payloads (`events.json`).
- `skills/finances-logging/`: the agent's skill, copied into the engine's skills directory under
  `plugin-finances` while the plugin is on.
- `views/`: the web tab and the Mini App card (C12 `View`).
- `seed/categories.json`: the default categories in Russian and English.
- `evals/`: the scenarios of ADR-0142 section 7.

Turn it on in Settings → Plugins or with `paseka plugin enable finances`; turn it off with `paseka
plugin disable finances` (the data is kept).
