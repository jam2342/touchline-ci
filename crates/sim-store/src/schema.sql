CREATE TABLE world_meta (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    seed BLOB NOT NULL CHECK (length(seed) = 8),
    rng_alg_id INTEGER NOT NULL
) STRICT;

CREATE TABLE world_clock (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    now INTEGER NOT NULL
) STRICT;

CREATE TABLE world_event_queue (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    home_team INTEGER,
    away_team INTEGER,
    CHECK (
        (kind IN ('month', 'season_end') AND home_team IS NULL AND away_team IS NULL)
        OR (
            kind = 'fixture' AND home_team IS NOT NULL AND away_team IS NOT NULL
            AND home_team > 0 AND away_team > 0 AND home_team <> away_team
        )
    )
) STRICT;

CREATE TABLE fixture_result (
    event_id INTEGER PRIMARY KEY REFERENCES world_event_queue(id),
    home_goals INTEGER NOT NULL CHECK (home_goals BETWEEN 0 AND 255),
    away_goals INTEGER NOT NULL CHECK (away_goals BETWEEN 0 AND 255)
) STRICT;
