-- What the machine reported about a watched brew's recipe, undecoded (record
-- section 0x09). strength_raw is a half-bean count or a marker, depending on
-- the product, so it must never be read as a strength. target_ml is one cup of
-- a pair or one shot of a doppio, where volume_ml covers the whole product.
ALTER TABLE events ADD COLUMN strength_raw INTEGER CHECK (strength_raw BETWEEN 0 AND 254);
ALTER TABLE events ADD COLUMN target_ml INTEGER CHECK (target_ml BETWEEN 0 AND 65534);
