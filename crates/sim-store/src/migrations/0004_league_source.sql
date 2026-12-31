CREATE TABLE league_source (
    id INTEGER PRIMARY KEY CHECK (id = 1) REFERENCES managed_club(id),
    source TEXT NOT NULL CHECK (json_valid(source))
) STRICT;
