# Worked examples (fictional)

- "такси 12 евро" → `finances_log` `{"words": "такси 12 евро", "amount": "12", "currency": "EUR",
  "category": "транспорт", "what": "такси"}`; reply «Записал: такси — 12 EUR (транспорт). За
  месяц расходов: <month.expenses> EUR».
- "такси" → `finances_log` `{"words": "такси", "category": "транспорт"}`: nothing is stored, the
  answer has `asked`; reply with its question. The owner's "12 евро" → `finances_waiting`
  `{"answer": {"id": "<id>", "text": "12 евро"}}`.
- "заплатил 350 залог за электричество" → `finances_log` `{"words": "...", "kind": "deposit",
  "amount": "350", "currency": "EUR", "counterparty": "электросеть"}`; it is not an expense.
- "занял у Ани 200 евро" → `kind = "debt"`, `direction = "borrowed"`, `counterparty = "Аня"`;
  "вернул Ане 200" → `kind = "debt_back"` with the same counterparty.
- "налог 3500 динаров" → `amount = "3500"`, `currency = "RSD"`, category налоги; when the answer
  lists `rates_missing` for RSD, fetch the NBS middle rate of that day and `finances_rate`.
