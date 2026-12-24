-- PROGRESS byte 4 in the first sample of a watched brew, undecoded: the second
-- strength byte. On single products it is thought to be the strength stored in
-- the machine's recipe, which strength_raw leaves when somebody turns the knob.
ALTER TABLE events ADD COLUMN strength2_raw INTEGER CHECK (strength2_raw BETWEEN 0 AND 254);
