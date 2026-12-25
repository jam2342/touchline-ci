-- Stored attributes and positions (spec 04 `player_attr`, `position_fam`) for players
-- seeded once from a source such as an EA FC 27 file (spec 04 §5.3, design §B). A
-- generated player has no row: his attributes are derived from the world seed. The record
-- is a `SeededPlayer` as JSON, whose numbers round-trip exactly.
CREATE TABLE player_attr (
    player_id INTEGER PRIMARY KEY REFERENCES player(id),
    record TEXT NOT NULL CHECK (json_valid(record))
) STRICT;
