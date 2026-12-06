-- Boot ids restart on power loss and so neither order nor identify a boot:
-- the cursor becomes an explicit per-machine pointer, signals are keyed by a
-- random per-boot run id, and events carry the board's own dating. Tables
-- are recreated rather than altered; they held no data when this was written.
DROP TABLE anchors;
DROP TABLE events;
DROP TABLE signals;

-- One row per Events-ring record (brew or care event). The primary key is the
-- natural id: every column of it comes from the record prefix or its single
-- entry, so a live push and the later replay of the same record collide.
CREATE TABLE events (
  machine     INTEGER NOT NULL CHECK (machine BETWEEN 0 AND 65535),
  boot        INTEGER NOT NULL CHECK (boot BETWEEN 0 AND 65535),
  -- 1: t is a unix minute (TIME_VALID set); 0: t is minutes since boot.
  clock       INTEGER NOT NULL CHECK (clock IN (0, 1)),
  t           INTEGER NOT NULL CHECK (t BETWEEN 0 AND 4294967295),
  total       INTEGER NOT NULL CHECK (total BETWEEN 0 AND 4294967295),
  -- Product code (< 0x80) or care code (0x80 + maintenance kind).
  code        INTEGER NOT NULL CHECK (code BETWEEN 1 AND 255),
  n           INTEGER NOT NULL CHECK (n BETWEEN 1 AND 255),
  flags       INTEGER NOT NULL CHECK (flags BETWEEN 0 AND 255),
  volume_ml   INTEGER CHECK (volume_ml BETWEEN 0 AND 65534),
  strength    INTEGER CHECK (strength BETWEEN 0 AND 254),
  duration_s  INTEGER CHECK (duration_s BETWEEN 0 AND 65535),
  -- The board's dating of the completion, unix seconds; exact = 1 when it is
  -- to the second from a wall-clock stamp, 0 when estimated.
  at          INTEGER CHECK (at BETWEEN 0 AND 4294967295),
  exact       INTEGER CHECK (exact IN (0, 1)),
  received_ms INTEGER NOT NULL,
  PRIMARY KEY (machine, boot, clock, t, total, code),
  CHECK ((at IS NULL) = (exact IS NULL))
) WITHOUT ROWID;

-- The identity of the last event of the last batch accepted for a machine:
-- the point in its ring the board has delivered up to.
CREATE TABLE cursors (
  machine     INTEGER PRIMARY KEY CHECK (machine BETWEEN 0 AND 65535),
  boot        INTEGER NOT NULL,
  clock       INTEGER NOT NULL,
  t           INTEGER NOT NULL,
  total       INTEGER NOT NULL,
  code        INTEGER NOT NULL,
  updated_ms  INTEGER NOT NULL
);

-- Live-only machine alert and board status transitions. run is drawn at
-- random by the board once per boot, so (run, seq) stays unique when boot
-- ids repeat.
CREATE TABLE signals (
  run         INTEGER NOT NULL CHECK (run BETWEEN 0 AND 4294967295),
  seq         INTEGER NOT NULL CHECK (seq BETWEEN 0 AND 4294967295),
  boot        INTEGER NOT NULL CHECK (boot BETWEEN 0 AND 65535),
  machine     INTEGER CHECK (machine BETWEEN 0 AND 65535),
  at          INTEGER CHECK (at BETWEEN 0 AND 4294967295),
  kind        TEXT NOT NULL CHECK (kind IN ('alert', 'status')),
  -- kind = 'alert': bit index in the machine's alert table and its new level.
  bit         INTEGER CHECK (bit BETWEEN 0 AND 63),
  active      INTEGER CHECK (active IN (0, 1)),
  -- kind = 'status': the board's SystemStatus, snake_case.
  status      TEXT,
  received_ms INTEGER NOT NULL,
  PRIMARY KEY (run, seq),
  CHECK ((kind = 'alert' AND bit IS NOT NULL AND active IS NOT NULL AND status IS NULL)
      OR (kind = 'status' AND status IS NOT NULL AND bit IS NULL AND active IS NULL))
) WITHOUT ROWID;
