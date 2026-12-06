-- Built-in kinds (ADR-0152): "Steps" and "Running" are the plugin's own, each marked by its `builtin`
-- key (`steps`, `running`). A source's steps or runs file into them without a question; the owner
-- can also turn "Steps" on by hand. Every other kind stays the owner's own (ADR-0141 section 2).
ALTER TABLE kind ADD COLUMN builtin TEXT;
CREATE UNIQUE INDEX kind_builtin ON kind (builtin) WHERE builtin IS NOT NULL;

-- A source entry keeps its device type and its record (data), so a type the owner files elsewhere
-- in Settings moves its entries with it.
ALTER TABLE entry ADD COLUMN device_type TEXT;
ALTER TABLE entry ADD COLUMN source_data TEXT;
CREATE INDEX entry_source_type ON entry (device_type) WHERE device_type IS NOT NULL;

-- `source_pending` also keeps the records of a type the owner chose not to record, so a later
-- change of mind in Settings files them; the question counts the records of its type.
CREATE INDEX source_pending_type ON source_pending (source, device_type, day);
