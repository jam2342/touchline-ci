-- Shots record pre-shot chance quality (xG, thousandths) and whether they were on target.
-- Shots saved before schema 6 keep NULL in both columns.
ALTER TABLE match_shot ADD COLUMN xg_milli INTEGER CHECK (xg_milli BETWEEN 1 AND 999);
ALTER TABLE match_shot ADD COLUMN on_target INTEGER CHECK (on_target IN (0, 1));
