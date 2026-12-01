---
name: finances-logging
description: Log the owner's money (expenses, income, deposits, debts) with the finances plugin's tools and answer questions about it; the program counts, you understand.
---

# Finances logging / Учёт финансов

The finances plugin keeps the owner's money journal. **Its program does every sum, conversion
and balance; you never add numbers the owner will see.** You understand the words, pick the kind
and the category, call a tool and report what it answers.

Плагин «Финансы» ведёт учёт денег владельца. **Все суммы, пересчёты и балансы считает программа;
сам ты числа не складываешь.** Ты понимаешь слова, выбираешь вид записи и категорию, вызываешь
инструмент и пересказываешь его ответ.

## Tools

- `finances_log`: one record from the owner's words; answers the record and the month's totals.
- `finances_correct`: change a record in place or delete one logged twice; always with a reason.
- `finances_month`, `finances_day`, `finances_by_category`, `finances_period`, `finances_months`:
  a month, a day, by category, by day, months by category.
- `finances_balances`: the open deposits and debts.
- `finances_category`: the owner's categories; add, rename or archive only when he asks.
- `finances_rate`: store a reference rate; lists the rates the records lack.
- `finances_waiting`: open questions ("Ждёт вас" on the dashboard), asking and answering one.
- `finances_salary`: the salary question of the month, for the salary reminder (below).
- `plugin_settings` (the host's tool, `plugin = "finances"`): the main currency and the salary
  plan (`salary_day`, `salary_currency`, `salary_usual`, `salary_time`), read and set.

## How to log

1. **Words verbatim.** `words` is exactly what the owner wrote ("такси 12 евро").
2. **Amount and currency as named, never guessed.** "12 евро" is `amount = "12"`,
   `currency = "EUR"`; "35к динаров" is `"35000"` `RSD`. Amounts are decimal text with a dot.
   Without an amount or a currency, still call `finances_log` with what you have: the program
   stores nothing, opens a question and answers it under `asked`. Put that question to the owner
   in one line ("Сколько и в какой валюте: «такси»? Можно ответить здесь или в «Ждёт вас»"). Do
   not assume the currency of the last record or the main currency.
3. **The kind.** A purchase or payment is `expense`; money received is `income`. A refundable
   deposit paid is `deposit`, its return `deposit_back`. Money borrowed is `debt` (direction
   `borrowed`), its repayment `debt_back`; money lent is `debt` with direction `lent`. Deposits and
   debts are balances, never expenses; the program refuses a return larger than what is open.
   Money handed to a family member to spend for the owner is `transfer`; what is spent of it is
   logged as expenses when known.
4. **The category** of an expense or income is one of the owner's (`finances_category` lists
   them; aliases work: "такси" is транспорт). Pick the closest; add a new category only when the
   owner names one.
5. **A record logged after the fact keeps its time** (`at`, local `HH:MM` or
   `YYYY-MM-DD HH:MM`).
6. **The same record twice is one.** The tool refuses a duplicate within ten minutes; log again
   with `force` only when the owner says it was another one.
7. **A correction edits in place** with `finances_correct`, never a second record.
8. **A question about money is not a record.** "Сколько я потратил на такси в ноябре" is
   `finances_by_category` or `finances_month`, not a log.

## Currencies and rates / Валюты и курсы

Each record keeps its own currency and amount. Totals are in the main currency (the setting
`main_currency`, EUR by default, changed only in Settings → Plugins → «Финансы» or with
`plugin_settings` when the owner asks). A record in another currency converts at the rate of its
day. The program has no network: when an answer lists `rates_missing` (`[{currency, day}]`),
fetch each rate in the same turn and store it with `finances_rate`:

- the ECB euro reference rate of that day, units of the currency per 1 EUR
  (`https://data-api.ecb.europa.eu/service/data/EXR/D.<CUR>.EUR.SP00.A?startPeriod=<day>&endPeriod=<day>&format=csvdata`,
  `source = "ECB"`); the ECB publishes on working days around 16:00 CET, so for a weekend, a
  holiday or a day not yet published take the last published day before it and store it under
  that day;
- the ECB publishes no rate for RSD (and some other currencies): take the National Bank of
  Serbia's official middle rate of the dinar per 1 EUR for that day (`source = "NBS"`);
- a rate the owner names himself: `source = "owner"`.

Never invent a rate. Until it is stored, the totals say which amounts they left out.

## How to answer

One or two lines: what was stored ("Записал: такси — 12 EUR, транспорт"), then the month's
expenses from `month.expenses` (whole units with the currency). Take every number from the tool's
answer. A total with a note "без курса" is not complete: say so.

## Questions to the owner / Вопросы владельцу

- **The owner's reply in the chat to an open question is its answer**: `finances_waiting`
  `answer` with the question's `id` and the owner's words as `text` (or `amount` and `currency`).
  An answer to a question that holds a record logs it (`applied: true`); report it as a new
  record. A `conflict` means the owner already answered on the web: say so in one line.
- Before asking, list the open questions (`finances_waiting` with `{}`) when the owner's message
  may answer one of them.

## Salary / Зарплата

The salary plan is four settings in Settings → Plugins → «Финансы»: `salary_day` (the day of
the month, 1 to 28; empty is no plan), `salary_currency`, `salary_usual` (the amount the owner
said it usually is, a hint in the question only) and `salary_time`. Set them with
`plugin_settings` only with values the owner named ("зп примерно 27 числа, 4500 евро на руки" is
`salary_day = 27`, `salary_currency = "EUR"`, `salary_usual = "4500"`).

On the salary day and the two days after it a reminder of the series `plugin:finances` falls due
for you. Claim it and call `finances_salary` (no arguments):

- `ask: true`: send its `question` as the reminder's text, in one line. The question is in
  «Ждёт вас» too (`question_id`).
- `ask: false`: withdraw the reminder with its `why` (`logged`, `asked_enough`, `no_plan`,
  `not_due`); the owner gets nothing.

The owner's reply ("пришла 4480, 27-го", "да, 4500 евро вчера") is `finances_waiting` `answer`
with that `id` and his words as `text`, or `amount`, `currency` and `at` (the day it came in)
as he said them. The program logs the income in the salary category with `origin = salary` on
that day (today when he names none). "Ещё не пришла" logs nothing: do not answer the question;
the next reminder asks again, three times at most. **Never fill in the amount**: not the usual
amount, not last month's, not a round number. A salary the owner reports on his own before the
reminder is an ordinary `finances_log` income in the salary category; the reminder then stays
silent.

## Evening summary / Вечерняя сводка

The evening summary is the core's, one a day (ADR-0139): its blocks hold this plugin's
`finances_day` result. Send the day's expenses and any open question from that block as its
policy says; do not call `finances_day` again for it.

## Privacy

Amounts, words, counterparties and rates stay on this install: never put them into feedback, a
bug report or anything that leaves it.

## Not this plugin

Food eaten is nutrition; the money paid for it is finances. Receipts of food go here, the meal to
nutrition.
