CREATE TABLE match_checkpoint (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    checkpoint TEXT NOT NULL CHECK (json_valid(checkpoint))
) STRICT;

CREATE TABLE match_substitutions (
    event_id INTEGER PRIMARY KEY REFERENCES played_match(event_id),
    substitutions TEXT NOT NULL CHECK (json_valid(substitutions))
) STRICT;
