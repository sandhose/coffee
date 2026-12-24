-- One row per Baseline-ring record that carries counters: the machine's
-- lifetime counters at one moment. The primary key is the record prefix, so
-- a replay of the ring collides with what is already stored.
CREATE TABLE snapshots (
  machine     INTEGER NOT NULL CHECK (machine BETWEEN 0 AND 65535),
  boot        INTEGER NOT NULL CHECK (boot BETWEEN 0 AND 65535),
  -- 1: t is a unix minute (TIME_VALID set); 0: t is minutes since boot.
  clock       INTEGER NOT NULL CHECK (clock IN (0, 1)),
  t           INTEGER NOT NULL CHECK (t BETWEEN 0 AND 4294967295),
  total       INTEGER NOT NULL CHECK (total BETWEEN 0 AND 4294967295),
  flags       INTEGER NOT NULL CHECK (flags BETWEEN 0 AND 255),
  -- The board's dating of the record, unix seconds, to the minute.
  at          INTEGER CHECK (at BETWEEN 0 AND 4294967295),
  -- JSON object: product code to lifetime count.
  counters    TEXT NOT NULL,
  -- JSON array of the six maintenance counters, in care code order.
  care        TEXT,
  received_ms INTEGER NOT NULL,
  PRIMARY KEY (machine, boot, clock, t, total)
) WITHOUT ROWID;

-- The last snapshot accepted for a machine: the point in its Baseline ring
-- the board has delivered up to.
CREATE TABLE snapshot_cursors (
  machine     INTEGER PRIMARY KEY CHECK (machine BETWEEN 0 AND 65535),
  boot        INTEGER NOT NULL,
  clock       INTEGER NOT NULL,
  t           INTEGER NOT NULL,
  total       INTEGER NOT NULL,
  updated_ms  INTEGER NOT NULL
);
