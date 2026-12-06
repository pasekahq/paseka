-- The nutrition store (ADR-0126 section 11.1, ADR-0133). Values are JSON objects keyed by
-- nutrient (energy_kcal, protein_g, fat_g, carbs_g, sat_fat_g, free_sugar_g, fibre_g,
-- caffeine_mg, salt_g); null is unknown. One file creates the store of this release (ADR-0175); a
-- store of an earlier one is refused.

CREATE TABLE product (
  id INTEGER PRIMARY KEY,
  key TEXT NOT NULL,
  version INTEGER NOT NULL,
  name TEXT NOT NULL,
  aliases TEXT NOT NULL DEFAULT '[]',
  brand TEXT,
  barcode TEXT,
  unit TEXT NOT NULL DEFAULT 'g' CHECK (unit IN ('g', 'ml')),
  piece_g REAL,
  portion REAL,
  per_100 TEXT NOT NULL,
  sources TEXT NOT NULL DEFAULT '{}',
  valid_from INTEGER NOT NULL,
  valid_to INTEGER,
  archived INTEGER NOT NULL DEFAULT 0,
  origin TEXT NOT NULL DEFAULT 'owner',
  UNIQUE (key, version)
);
CREATE INDEX product_barcode ON product (barcode);

CREATE TABLE dish (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  day TEXT NOT NULL,
  ingredients TEXT NOT NULL,
  totals TEXT NOT NULL,
  estimates TEXT NOT NULL DEFAULT '[]',
  cooked_g REAL,
  eaten_share REAL NOT NULL DEFAULT 0,
  closed INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE meal (
  id INTEGER PRIMARY KEY,
  at INTEGER NOT NULL,
  local_at TEXT NOT NULL,
  logged_at INTEGER NOT NULL,
  day TEXT NOT NULL,
  words TEXT NOT NULL,
  origin TEXT NOT NULL,
  archive_ids TEXT NOT NULL DEFAULT '[]',
  fingerprint TEXT NOT NULL,
  revision INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX meal_day ON meal (day);

CREATE TABLE meal_item (
  id INTEGER PRIMARY KEY,
  meal_id INTEGER NOT NULL REFERENCES meal (id) ON DELETE CASCADE,
  pos INTEGER NOT NULL,
  product_id INTEGER REFERENCES product (id),
  dish_id INTEGER REFERENCES dish (id),
  description TEXT NOT NULL,
  amount REAL,
  unit TEXT,
  grams REAL,
  share REAL,
  nutrients TEXT NOT NULL,
  estimates TEXT NOT NULL DEFAULT '[]',
  source TEXT NOT NULL
);
CREATE INDEX meal_item_meal ON meal_item (meal_id);

CREATE TABLE meal_revision (
  id INTEGER PRIMARY KEY,
  meal_id INTEGER NOT NULL,
  revision INTEGER NOT NULL,
  at INTEGER NOT NULL,
  reason TEXT NOT NULL,
  previous TEXT NOT NULL
);

-- Open questions. One the program opens itself about one item of a meal (ADR-0133, amendment of
-- 2026-11-30) names the item, the meal's revision when asked (a correction since voids the
-- question's grams), the grams of each option, and what the answer changed.
CREATE TABLE waiting (
  id INTEGER PRIMARY KEY,
  created_at INTEGER NOT NULL,
  question TEXT NOT NULL,
  options TEXT NOT NULL DEFAULT '[]',
  meal_id INTEGER,
  answer TEXT,
  answered_at INTEGER,
  item_id INTEGER,
  meal_revision INTEGER,
  grams TEXT NOT NULL DEFAULT '[]',
  applied TEXT
);

CREATE TABLE day_summary (
  day TEXT PRIMARY KEY,
  totals TEXT NOT NULL,
  complete INTEGER NOT NULL,
  targets TEXT NOT NULL,
  expenditure TEXT,
  closed_at INTEGER NOT NULL,
  event_id TEXT NOT NULL
);

CREATE TABLE event_seen (
  event_id TEXT PRIMARY KEY,
  at INTEGER NOT NULL,
  result TEXT NOT NULL
);
