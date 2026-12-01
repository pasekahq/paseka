-- The salary of ADR-0142 phase 3 (ADR-0148). Its plan is three settings of the plugin
-- (`salary_day`, `salary_currency`, `salary_time`); this table counts the questions of each month,
-- at most three, and names the open one. No amount is ever stored here.
CREATE TABLE salary_ask (
  month TEXT PRIMARY KEY,
  asks INTEGER NOT NULL CHECK (asks > 0),
  waiting_id INTEGER REFERENCES waiting (id),
  first_at INTEGER NOT NULL,
  last_at INTEGER NOT NULL
);
