-- Injuries suffered in matches, in time order (spec 04 §5.10-§5.11, M1 basic form).
-- Training injuries are derived from the seed and these rows, as condition is derived
-- from appearances, so they need no table.
CREATE TABLE match_injuries (
    event_id INTEGER PRIMARY KEY REFERENCES played_match(event_id),
    injuries TEXT NOT NULL CHECK (json_valid(injuries))
) STRICT;
