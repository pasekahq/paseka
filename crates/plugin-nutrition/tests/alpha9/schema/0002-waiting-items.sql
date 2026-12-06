-- A question the program opens itself about one item of a meal (ADR-0133, amendment of
-- 2026-11-30): the item, the meal's revision when asked (a correction since voids the question's
-- grams), the grams of each option, and what the answer changed.
ALTER TABLE waiting ADD COLUMN item_id INTEGER;
ALTER TABLE waiting ADD COLUMN meal_revision INTEGER;
ALTER TABLE waiting ADD COLUMN grams TEXT NOT NULL DEFAULT '[]';
ALTER TABLE waiting ADD COLUMN applied TEXT;
