-- The board's own readings, from the first heartbeat of each hour. A sample's
-- slot is its hour since the epoch modulo 2160, so the table holds at most 90
-- days; after a long silence a slot can still hold an older one.
CREATE TABLE board_samples (
  slot        INTEGER PRIMARY KEY CHECK (slot BETWEEN 0 AND 2159),
  at_ms       INTEGER NOT NULL,
  run         INTEGER NOT NULL CHECK (run BETWEEN 0 AND 4294967295),
  heap        INTEGER,
  rssi        INTEGER
);
