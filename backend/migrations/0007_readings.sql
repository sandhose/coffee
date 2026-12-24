-- What the machine says about itself in percent, one row per value of a
-- reading. The board sends a reading when a value moved and once per boot;
-- (run, seq) names it, so a retried request collides with what is stored.
CREATE TABLE readings (
  run         INTEGER NOT NULL CHECK (run BETWEEN 0 AND 4294967295),
  seq         INTEGER NOT NULL CHECK (seq BETWEEN 0 AND 4294967295),
  -- cleaning, filter_change or descaling: the share of that service interval
  -- used up, 100 = due.
  kind        TEXT NOT NULL,
  machine     INTEGER NOT NULL CHECK (machine BETWEEN 0 AND 65535),
  -- Unix seconds; NULL when the board's clock was not synced.
  at          INTEGER CHECK (at BETWEEN 0 AND 4294967295),
  value       INTEGER NOT NULL CHECK (value BETWEEN 0 AND 254),
  -- The machine's lifetime brew counter when the value was read.
  total       INTEGER NOT NULL CHECK (total BETWEEN 0 AND 4294967295),
  received_ms INTEGER NOT NULL,
  PRIMARY KEY (run, seq, kind)
) WITHOUT ROWID;

CREATE INDEX readings_received ON readings (received_ms);
