-- Contracts (spec 06 §5.11, `sim_core::contract`): every contract signed in the career, in
-- the order signed (`seq`), opening contracts first. A renewal adds a row; none changes.
-- Wages are whole pounds a week, all in; contracts end on a 30 June.
CREATE TABLE contract (
    seq INTEGER PRIMARY KEY CHECK (seq >= 0),
    player_id INTEGER NOT NULL REFERENCES player(id),
    team_id INTEGER NOT NULL REFERENCES club(id),
    signed_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL CHECK (expires_at > signed_at),
    weekly INTEGER NOT NULL CHECK (weekly > 0)
) STRICT;

-- Players who join the career after it starts (youth intakes, contracts model 2) carry the
-- moment they joined; the opening squads have none.
ALTER TABLE player ADD COLUMN joined_at INTEGER;
