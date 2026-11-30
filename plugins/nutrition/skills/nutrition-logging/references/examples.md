# Worked examples (fictional)

- "съел 150 г гречки и куриную грудку 120 г" → `nutrition_find` "гречка", "куриная грудка";
  `nutrition_log` with `words` verbatim and two items `{"product": "<name>", "amount": 150}` and
  `{"product": "<name>", "amount": 120}`; reply with the meal and the day from the answer.
- "a latte from the café on the corner" → look the café's menu up first; if it has no values,
  log `{"description": "latte 300 ml", "values": {...seven values..., "caffeine_mg": 75},
  "estimate": true}`.
- "the soup I made on Sunday, a bowl" → `nutrition_dish` holds Sunday's pot; log
  `{"dish_id": <id>, "amount": 350}` in grams of the cooked dish, or `{"amount": 0.25,
  "unit": "share"}`.
- "actually it was 200 g, not 150" → `nutrition_correct` of that meal with all its items and
  `reason` "the owner corrected the weight".
