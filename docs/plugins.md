# Product plugins and the nutrition plugin

A product plugin is a part of the assistant that has its own store, its own tools for the agent
and its own tab in the [web dashboard](dashboard.md). The host, `paseka-plugins.service`
(ADR-0126, ADR-0129, contract C12), runs on the default install: `deploy/bootstrap.sh` enables it
beside the engine, and the engine reaches the tools of the plugins that are on as the MCP server
`plugins`. Plugins themselves are off until you turn them on.

```sh
paseka plugin list
paseka plugin enable nutrition     # its tools reach the bot at its next turn
paseka plugin disable nutrition    # the data is kept
```

The same switch is on the dashboard, in Settings → Plugins, where each plugin also has its own page
with its settings; the search field at the top finds any of them. The keys of the host are the
`[plugins]` table of [`paseka.example.toml`](paseka.example.toml).

## Nutrition (food and КБЖУ)

The plugin `nutrition` (ADR-0133, [`plugins/nutrition`](../plugins/nutrition/README.md)) is a food
journal. You tell the assistant what you ate in the chat, and it writes the meals straight into the
plugin; there is no second place to type them. The program, not the model, computes every number:
calories, protein, fat and carbs, per meal, per day, for the week and for 30 days, against targets
you set. It also keeps dishes cooked once and eaten in parts, a catalogue of products with
versions (the seed catalogue is generic and every value in it an estimate) and the questions it
waits on, for example when it had to guess an amount. Its tab in the dashboard is "Питание и КБЖУ"
(Nutrition) and shows these numbers.

The plugin's schedules are reminder series of the hive: the next ones show under "next" on Home.
One evening summary of the core carries a block from every plugin that is on (ADR-0139). It is off
until you set its time in Settings → General (`summary_time`, `HH:MM` in `engine.timezone`), so
turning a plugin on sends nothing unasked.
