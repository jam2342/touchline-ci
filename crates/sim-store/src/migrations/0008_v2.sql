-- The match engine each season of the managed league plays (PLAN §2), by the year it
-- starts. Seasons without a row play v1, as every season did before schema 8.
CREATE TABLE season_engine (
    edition INTEGER PRIMARY KEY CHECK (edition BETWEEN 1900 AND 9999),
    engine TEXT NOT NULL CHECK (engine IN ('v1', 'v2'))
) STRICT;

-- The managed club's plan for v2 matches (formation and instructions).
CREATE TABLE managed_plan (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    plan TEXT NOT NULL CHECK (json_valid(plan))
) STRICT;

-- The plans a v2 match kicked off with and the changes made at stops. With the line-ups
-- and substitutions this replays the match, for the viewer.
CREATE TABLE match_plans (
    event_id INTEGER PRIMARY KEY REFERENCES played_match(event_id),
    plans TEXT NOT NULL CHECK (json_valid(plans))
) STRICT;
