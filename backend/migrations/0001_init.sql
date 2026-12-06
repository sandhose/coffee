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
  -- Live-only refinements: seconds within minute t, and brew duration.
  sec         INTEGER CHECK (sec BETWEEN 0 AND 59),
  duration_s  INTEGER CHECK (duration_s BETWEEN 0 AND 65535),
  received_ms INTEGER NOT NULL,
  PRIMARY KEY (machine, boot, clock, t, total, code)
) WITHOUT ROWID;

-- Live-only machine alert and board status transitions, keyed by the board's
-- boot id and a per-boot sequence number.
CREATE TABLE signals (
  boot        INTEGER NOT NULL CHECK (boot BETWEEN 0 AND 65535),
  seq         INTEGER NOT NULL CHECK (seq BETWEEN 0 AND 4294967295),
  machine     INTEGER CHECK (machine BETWEEN 0 AND 65535),
  clock       INTEGER NOT NULL CHECK (clock IN (0, 1)),
  t           INTEGER NOT NULL CHECK (t BETWEEN 0 AND 4294967295),
  sec         INTEGER CHECK (sec BETWEEN 0 AND 59),
  kind        TEXT NOT NULL CHECK (kind IN ('alert', 'status')),
  -- kind = 'alert': bit index in the machine's alert table and its new level.
  bit         INTEGER CHECK (bit BETWEEN 0 AND 63),
  active      INTEGER CHECK (active IN (0, 1)),
  -- kind = 'status': the board's SystemStatus, snake_case.
  status      TEXT,
  received_ms INTEGER NOT NULL,
  PRIMARY KEY (boot, seq),
  CHECK ((kind = 'alert' AND bit IS NOT NULL AND active IS NOT NULL AND status IS NULL)
      OR (kind = 'status' AND status IS NOT NULL AND bit IS NULL AND active IS NULL))
) WITHOUT ROWID;

-- Uptime-to-wall-clock mapping for a boot: unix_minute = unix - up + t for any
-- clock = 0 row of that boot. The first anchor received for a boot is kept.
CREATE TABLE anchors (
  boot        INTEGER PRIMARY KEY CHECK (boot BETWEEN 0 AND 65535),
  up          INTEGER NOT NULL CHECK (up BETWEEN 0 AND 4294967295),
  unix        INTEGER NOT NULL CHECK (unix BETWEEN 0 AND 4294967295),
  received_ms INTEGER NOT NULL
);
