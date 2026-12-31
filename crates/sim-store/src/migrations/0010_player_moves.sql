-- Dated squad membership (spec 06 §4's registration spells, M4 form). A player's row keeps
-- the club he started the career at; each later change of club is a move, in time order
-- (`seq`), and reading replays them. A move to no club (`to_team` NULL) leaves him a free
-- agent. Matches already played read the squads of their kick-off from these rows.
CREATE TABLE player_move (
    seq INTEGER PRIMARY KEY CHECK (seq >= 0),
    player_id INTEGER NOT NULL REFERENCES player(id),
    at INTEGER NOT NULL,
    from_team INTEGER REFERENCES club(id),
    to_team INTEGER REFERENCES club(id)
) STRICT;
