-- A device is its node ID (design doc §12.2; ADR 0173).
--
-- `devices.id` now holds the device's node ID — its endpoint's Ed25519 public
-- key, lowercase hex — instead of a random id the client made up, and every
-- request about a device is signed with that key. A license holds a fixed
-- number of devices and one more is refused, so nothing is displaced any more.
--
-- No broker was ever deployed, so no token was ever issued: the rows of the
-- old shape are dropped rather than carried over, and so are the tokens that
-- named them.

DELETE FROM issued_tokens;
DELETE FROM devices;
ALTER TABLE devices DROP COLUMN displaced_at;
