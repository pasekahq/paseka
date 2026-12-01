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

## Finances («Финансы»)

The plugin `finances` (ADR-0142, ADR-0144, ADR-0148, [`plugins/finances`](../plugins/finances/README.md)) is a
money journal. Tell the assistant what you spent or got ("такси 12 евро"), and it stores the record
with your words, its category and its currency. It never guesses: without an amount or a currency it
stores nothing and asks, and the question also waits under «Ждёт вас». Send a photo of a receipt and
the assistant logs it once with its shop, number and lines (the photo stays in your archive; the
same receipt twice is refused, and a purchase you already named gets the receipt attached). An
order the assistant places for you (food, a taxi) is logged by it once delivered or over, with the
final amount and its lines, marked «заказ секретаря» on the tab. Deposits you paid and debts
are balances («Мне должны», «Я должен»), never expenses. Every record keeps its own currency; the
totals are in the main currency, a setting of the plugin in Settings → Plugins → «Финансы» (EUR by
default), converted at the reference rate of the record's day (the ECB's; for the dinar the
National Bank of Serbia's, since the ECB publishes none), which the assistant fetches and stores.
A total that lacks a rate says which amounts it left out. Its tab shows the month's expenses and
income, the records, the expenses by category, the open deposits and debts, the expenses of each
day over 30 days and six months by category, all in whole units with the currency. Its block in the
evening summary is the day's expenses and open questions. Amounts never leave the install.
The salary (ADR-0149): name its day of the month and currency in Settings → Plugins → «Финансы»
(or tell the assistant), and on that day the assistant asks whether it came in, how much and on
which day; unanswered, it asks again the next day, three times at most, and stops once the salary
is logged. It never writes an amount you did not name, not even the usual one.

## Sport and movement («Спорт и движение»)

The plugin `activity` (ADR-0141, ADR-0147, [`plugins/activity`](../plugins/activity/README.md))
keeps your activity journal with kinds you make yourself: nothing is built in. Tell the assistant
what you did ("сделал 30 отжиманий"), and it stores the entry with your words. A kind you have not
got yet is a question, never a kind: it is created only after your yes, in the chat or under «Ждёт
вас». An amount is never guessed, and the same kind and amount within the hour is taken for a
duplicate unless you say it was another set. Goals are by day or by week (Monday to Sunday); a day
without an entry counts as 0. Kinds and goals are also edited in Settings → Plugins → «Спорт и
движение». Its tab shows one block per goal with what remains, the day's entries, the week by kind
and 30 days per kind; its block in the evening summary is each goal against the day. Devices
(Garmin first) will be optional plugins of their own; the calorie balance is out of scope.
