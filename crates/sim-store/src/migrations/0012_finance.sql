-- Finance (finance plan step F2, `sim_core::finance`). `finance_command` holds every
-- command that changed a career's books, in order: the books are rebuilt from it on load.
-- The other tables are written from the same commands for historical queries, and the
-- integrity check compares them with the rebuilt books. Only careers with the finance
-- rule have rows. Amounts are signed pence (debits positive), days are ISO dates, and
-- a party is its JSON form (`"Staff"`, `{"Sponsor":1}`).
CREATE TABLE finance_command (
    seq INTEGER PRIMARY KEY CHECK (seq >= 0),
    command TEXT NOT NULL
) STRICT;

CREATE TABLE finance_journal (
    id INTEGER PRIMARY KEY CHECK (id >= 0),
    command_seq INTEGER NOT NULL REFERENCES finance_command(seq),
    source_key TEXT NOT NULL UNIQUE,
    club INTEGER NOT NULL,
    currency TEXT NOT NULL,
    effective TEXT NOT NULL,
    period_year INTEGER NOT NULL,
    period_month INTEGER NOT NULL CHECK (period_month BETWEEN 1 AND 12),
    reason TEXT NOT NULL,
    memo TEXT NOT NULL,
    reverses INTEGER REFERENCES finance_journal(id),
    adjustment INTEGER NOT NULL CHECK (adjustment IN (0, 1))
) STRICT;
CREATE INDEX finance_journal_by_period ON finance_journal(club, period_year, period_month);

CREATE TABLE finance_line (
    journal_id INTEGER NOT NULL REFERENCES finance_journal(id),
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    account INTEGER NOT NULL,
    pence INTEGER NOT NULL CHECK (pence <> 0),
    party TEXT,
    player_id INTEGER,
    PRIMARY KEY (journal_id, ordinal)
) STRICT;
CREATE INDEX finance_line_by_account ON finance_line(account);

CREATE TABLE finance_obligation (
    id INTEGER PRIMARY KEY CHECK (id >= 0),
    source_key TEXT NOT NULL UNIQUE,
    club INTEGER NOT NULL,
    side TEXT NOT NULL CHECK (side IN ('receivable', 'payable')),
    kind TEXT NOT NULL,
    account INTEGER NOT NULL,
    party TEXT NOT NULL,
    due TEXT NOT NULL,
    pence INTEGER NOT NULL CHECK (pence > 0),
    raised INTEGER NOT NULL REFERENCES finance_journal(id)
) STRICT;
CREATE INDEX finance_obligation_by_due ON finance_obligation(club, due);

CREATE TABLE finance_movement (
    journal_id INTEGER PRIMARY KEY REFERENCES finance_journal(id),
    obligation_id INTEGER NOT NULL REFERENCES finance_obligation(id),
    kind TEXT NOT NULL CHECK (kind IN ('settlement', 'adjustment')),
    day TEXT NOT NULL,
    pence INTEGER NOT NULL CHECK (pence > 0)
) STRICT;

CREATE TABLE finance_close (
    club INTEGER NOT NULL,
    period_year INTEGER NOT NULL,
    period_month INTEGER NOT NULL CHECK (period_month BETWEEN 1 AND 12),
    last_journal INTEGER REFERENCES finance_journal(id),
    digest TEXT NOT NULL,
    command_seq INTEGER NOT NULL REFERENCES finance_command(seq),
    PRIMARY KEY (club, period_year, period_month)
) STRICT;
