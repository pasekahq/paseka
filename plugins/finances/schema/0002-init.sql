-- The finances store (ADR-0142 section 2, ADR-0144 section 5). Money is an integer in the minor
-- units of its ISO 4217 currency; deposits and debts are balances, never expenses. One file
-- creates the store of this release (ADR-0175); a store of an earlier one is refused.

CREATE TABLE category (
  id INTEGER PRIMARY KEY,
  key TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('expense', 'income')),
  aliases TEXT NOT NULL DEFAULT '[]',
  position INTEGER NOT NULL DEFAULT 0,
  archived INTEGER NOT NULL DEFAULT 0,
  origin TEXT NOT NULL,
  created_at INTEGER NOT NULL
);

CREATE TABLE txn (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('expense', 'income', 'deposit', 'deposit_back', 'debt',
                                     'debt_back', 'transfer')),
  direction TEXT CHECK (direction IN ('borrowed', 'lent')),
  amount_minor INTEGER NOT NULL CHECK (amount_minor > 0),
  currency TEXT NOT NULL,
  at INTEGER NOT NULL,
  local_at TEXT NOT NULL,
  day TEXT NOT NULL,
  category_id INTEGER REFERENCES category (id),
  counterparty TEXT,
  what TEXT,
  words TEXT NOT NULL,
  origin TEXT NOT NULL,
  source_ref TEXT,
  photo_ref TEXT,
  created_at INTEGER NOT NULL,
  revision INTEGER NOT NULL DEFAULT 1,
  deleted INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX txn_day ON txn (day);

CREATE TABLE txn_item (
  id INTEGER PRIMARY KEY,
  txn_id INTEGER NOT NULL REFERENCES txn (id),
  position INTEGER NOT NULL,
  name TEXT NOT NULL,
  quantity TEXT,
  amount_minor INTEGER
);
CREATE INDEX txn_item_txn ON txn_item (txn_id);

CREATE TABLE txn_revision (
  id INTEGER PRIMARY KEY,
  txn_id INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  at INTEGER NOT NULL,
  reason TEXT NOT NULL,
  previous TEXT NOT NULL
);

-- A currency's units per 1 EUR on a day, as decimal text, with where it comes from.
CREATE TABLE rate (
  day TEXT NOT NULL,
  currency TEXT NOT NULL,
  per_eur TEXT NOT NULL,
  source TEXT NOT NULL,
  stored_at INTEGER NOT NULL,
  PRIMARY KEY (day, currency)
);

-- Open questions; `draft` is the record a missing amount or currency held back.
CREATE TABLE waiting (
  id INTEGER PRIMARY KEY,
  created_at INTEGER NOT NULL,
  question TEXT NOT NULL,
  options TEXT NOT NULL DEFAULT '[]',
  draft TEXT,
  txn_id INTEGER,
  answer TEXT,
  answered_at INTEGER
);

-- The salary of ADR-0142 phase 3 (ADR-0150). Its plan is three settings of the plugin
-- (`salary_day`, `salary_currency`, `salary_time`); this table counts the questions of each month,
-- at most three, and names the open one. No amount is ever stored here.
CREATE TABLE salary_ask (
  month TEXT PRIMARY KEY,
  asks INTEGER NOT NULL CHECK (asks > 0),
  waiting_id INTEGER REFERENCES waiting (id),
  first_at INTEGER NOT NULL,
  last_at INTEGER NOT NULL
);
