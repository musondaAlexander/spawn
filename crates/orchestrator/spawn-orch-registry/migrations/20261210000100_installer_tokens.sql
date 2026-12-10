-- Multi-use "installer" enrolment tokens, carried by node setup files. A
-- token with max_uses > 1 can only enrol pending nodes (no pre-fill), and
-- stops working after max_uses enrolments or at expiry, whichever is first.
-- used_at / used_by record the most recent use.

ALTER TABLE enroll_tokens ADD COLUMN max_uses INTEGER NOT NULL DEFAULT 1
  CHECK (max_uses BETWEEN 1 AND 1000);
ALTER TABLE enroll_tokens ADD COLUMN uses INTEGER NOT NULL DEFAULT 0
  CHECK (uses >= 0);

UPDATE enroll_tokens SET uses = 1 WHERE used_at IS NOT NULL;

CREATE TRIGGER enroll_tokens_limits_insert BEFORE INSERT ON enroll_tokens
WHEN NEW.uses <> 0 OR (NEW.max_uses > 1 AND NEW.prefill_display_name IS NOT NULL)
BEGIN
  SELECT RAISE(ABORT, 'invalid enrolment token limits');
END;

CREATE TRIGGER enroll_tokens_limits_update BEFORE UPDATE OF uses, max_uses ON enroll_tokens
WHEN NEW.max_uses <> OLD.max_uses OR NEW.uses < OLD.uses OR NEW.uses > NEW.max_uses
BEGIN
  SELECT RAISE(ABORT, 'enrolment token uses only grow, up to max_uses');
END;
