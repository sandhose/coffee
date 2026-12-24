-- When the board was last heard from, by the machine it named. run, heap and
-- rssi come from the last heartbeat; run is NULL until one has arrived.
CREATE TABLE contacts (
  machine     INTEGER PRIMARY KEY CHECK (machine BETWEEN 0 AND 65535),
  last_ms     INTEGER NOT NULL,
  run         INTEGER CHECK (run BETWEEN 0 AND 4294967295),
  heap        INTEGER,
  rssi        INTEGER
);

-- Times the board was not heard from for longer than its heartbeats allow.
-- machine is the one it named when contact resumed.
CREATE TABLE outages (
  machine     INTEGER NOT NULL CHECK (machine BETWEEN 0 AND 65535),
  from_ms     INTEGER NOT NULL,
  to_ms       INTEGER NOT NULL CHECK (to_ms > from_ms),
  PRIMARY KEY (machine, from_ms)
) WITHOUT ROWID;

-- The firmware behind each board run; signals carry the same run id.
CREATE TABLE board_runs (
  run         INTEGER PRIMARY KEY CHECK (run BETWEEN 0 AND 4294967295),
  boot        INTEGER CHECK (boot BETWEEN 0 AND 65535),
  fw          TEXT,
  started_ms  INTEGER
);
