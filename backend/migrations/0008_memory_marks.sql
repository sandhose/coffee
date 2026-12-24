-- The board's memory low-water marks since it booted, in bytes, from the last
-- heartbeat: free heap, and main stack never used. NULL from firmware that
-- does not send them.
ALTER TABLE contacts ADD COLUMN heap_min INTEGER;
ALTER TABLE contacts ADD COLUMN stack_min INTEGER;
