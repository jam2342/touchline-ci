CREATE TABLE club (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    name TEXT NOT NULL,
    short_name TEXT NOT NULL,
    code TEXT NOT NULL UNIQUE
) STRICT;

CREATE TABLE managed_club (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    club_id INTEGER NOT NULL REFERENCES club(id)
) STRICT;

CREATE TABLE player (
    id INTEGER PRIMARY KEY CHECK (id > 0),
    team_id INTEGER NOT NULL REFERENCES club(id),
    name TEXT NOT NULL,
    position TEXT NOT NULL CHECK (position IN ('GK', 'DEF', 'MID', 'FWD')),
    ability INTEGER NOT NULL CHECK (ability BETWEEN 1 AND 20),
    estimate INTEGER NOT NULL CHECK (estimate BETWEEN 1 AND 20),
    estimated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE team_sheet (
    event_id INTEGER PRIMARY KEY REFERENCES world_event_queue(id),
    submitted_at INTEGER NOT NULL,
    lineup TEXT NOT NULL CHECK (json_valid(lineup))
) STRICT;

CREATE TABLE played_match (
    event_id INTEGER PRIMARY KEY REFERENCES fixture_result(event_id)
) STRICT;

CREATE TABLE match_appearance (
    event_id INTEGER NOT NULL REFERENCES played_match(event_id),
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    person_id INTEGER NOT NULL REFERENCES player(id),
    team_id INTEGER NOT NULL REFERENCES club(id),
    minutes INTEGER NOT NULL CHECK (minutes BETWEEN 1 AND 120),
    PRIMARY KEY (event_id, ordinal),
    UNIQUE (event_id, person_id)
) STRICT, WITHOUT ROWID;

CREATE TABLE match_shot (
    event_id INTEGER NOT NULL REFERENCES played_match(event_id),
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    second INTEGER NOT NULL CHECK (second >= 0),
    team_id INTEGER NOT NULL REFERENCES club(id),
    shooter INTEGER NOT NULL,
    goal INTEGER NOT NULL CHECK (goal IN (0, 1)),
    PRIMARY KEY (event_id, ordinal),
    FOREIGN KEY (event_id, shooter) REFERENCES match_appearance(event_id, person_id)
) STRICT, WITHOUT ROWID;
