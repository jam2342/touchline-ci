ALTER TABLE world_clock ADD COLUMN revision INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0);

CREATE TABLE rule_def (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    definition TEXT NOT NULL CHECK (json_valid(definition))
) STRICT;

CREATE TABLE world_command_log (
    id BLOB PRIMARY KEY CHECK (length(id) = 8),
    request TEXT NOT NULL CHECK (json_valid(request)),
    report TEXT NOT NULL CHECK (json_valid(report))
) STRICT, WITHOUT ROWID;

CREATE TABLE world_domain_event (
    seq INTEGER PRIMARY KEY,
    id INTEGER UNIQUE NOT NULL,
    occurred_at INTEGER NOT NULL,
    payload TEXT NOT NULL CHECK (json_valid(payload))
) STRICT;

ALTER TABLE fixture_result RENAME TO fixture_result_v1;
ALTER TABLE world_event_queue RENAME TO world_event_queue_v1;

CREATE TABLE world_event_queue (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    at INTEGER NOT NULL,
    kind TEXT NOT NULL,
    home_team INTEGER,
    away_team INTEGER,
    CHECK (
        (kind IN ('month', 'season_end', 'registration_deadline') AND home_team IS NULL AND away_team IS NULL)
        OR (
            kind = 'fixture' AND home_team IS NOT NULL AND away_team IS NOT NULL
            AND home_team > 0 AND away_team > 0 AND home_team <> away_team
        )
    )
) STRICT;

INSERT INTO world_event_queue SELECT * FROM world_event_queue_v1;

CREATE TABLE fixture_result (
    event_id INTEGER PRIMARY KEY REFERENCES world_event_queue(id),
    home_goals INTEGER NOT NULL CHECK (home_goals BETWEEN 0 AND 255),
    away_goals INTEGER NOT NULL CHECK (away_goals BETWEEN 0 AND 255),
    law_id INTEGER NOT NULL REFERENCES rule_def(id)
) STRICT;
