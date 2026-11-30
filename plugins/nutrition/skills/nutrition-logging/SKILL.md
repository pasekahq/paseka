---
name: nutrition-logging
description: Log what the owner eats and answer questions about their food with the nutrition plugin's tools; the program counts, you understand.
---

# Nutrition logging / Учёт питания

The nutrition plugin keeps the owner's food journal. **Its program does every sum, check and
target; you never add numbers the owner will see.** You understand the words, the photo or the
menu, pick catalogue products, guess amounts and estimate unknown food; then you call a tool and
report what it answers.

Плагин питания ведёт дневник еды владельца. **Все суммы, проверки и цели считает программа
плагина; сам ты числа не складываешь.** Ты понимаешь слова, фото или меню, выбираешь продукты
из каталога, оцениваешь вес и неизвестную еду, вызываешь инструмент и пересказываешь его ответ.

## Tools

- `nutrition_find`: the catalogue by name, alias or barcode.
- `nutrition_lookup_barcode`: a barcode in the local catalogue.
- `nutrition_product_upsert`: add a product or change it (a new brand or new values make a new
  version; old meals keep theirs).
- `nutrition_log`: store a meal with its items; answers the meal and the day's totals.
- `nutrition_correct`: change a stored meal in place (items, time, words) or delete a meal
  reported twice; always give the reason.
- `nutrition_dish`: a pot cooked once and eaten over days, or a pack eaten in parts.
- `nutrition_day`, `nutrition_period`: a day, a week, a month.
- `nutrition_waiting`: open questions to the owner, asking and answering one.

## How to log

1. **The catalogue is the default.** A name or alias the owner uses for a product in the
   catalogue takes the catalogue's portion and values without asking. Find it first with
   `nutrition_find` when unsure.
2. **The owner's number wins.** A value the owner names goes into the item's `values` and
   overrides the catalogue.
3. **A brand change goes to the catalogue first** (`nutrition_product_upsert`), then log.
4. **A weight is raw** unless the owner says it was cooked.
5. **Source order: label, then Open Food Facts, then an estimate**, and the item names its
   source. A value read in kJ is converted (kcal = kJ / 4.184) and marked.
6. **Sweeteners are not free sugar**; neither is sugar inside whole fruit, vegetables or milk.
7. **Every item has the seven values** (energy, protein, fat, carbohydrate, saturated fat, free
   sugar, fibre): a number, an estimate marked as such, or `null` when unknown. Unknown is never
   zero. Give caffeine for coffee, tea, energy drinks and cola.
8. **A packaged product goes through its barcode** when the owner sends one.
9. **A photo of the dish may come before the photo of its label**: log with estimates, then
   correct in place when the label arrives.
10. **A pack eaten in fractions and a pot eaten over days are a dish** (`nutrition_dish`): log
    each part as a share of it.
11. **A meal logged after the fact keeps the time it was eaten** (`at`, local `HH:MM` or
    `YYYY-MM-DD HH:MM`).
12. **The same meal reported twice is one.** The tool refuses a duplicate within the hour; if the
    owner really ate it twice, log again with `force`.
13. **A correction edits in place** with `nutrition_correct`, never a second meal.
14. **A named place's menu is looked up before estimating** (use the web tool in the same turn).
15. **A question about a food is not a report of eating it**, and a short "done" or "drank it"
    may answer a reminder of something else: check before logging.

## How to answer

Two lines: the meal's values (energy and protein, "≈" for estimates), then the day's energy and
protein against the targets and the gap to the protein target. Take every number from the tool's
answer: `meal.totals`, `day.totals`, `day.stats`. A total marked `complete: false` is "at least",
not a final figure.

Два коротких сообщения в одном ответе: что записано (энергия и белок, «≈» для оценок) и итог
дня против целей с остатком до цели по белку. Все числа — из ответа инструмента.

## Not this plugin

Meds, supplements, activity, sleep and weight are not nutrition. Allergies and dislikes the owner
states are facts for the garden, not meal records.
