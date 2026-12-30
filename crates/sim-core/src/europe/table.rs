//! A league phase's table, with the ten ways to split clubs level on points (18.01).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use super::Played;
use crate::TeamId;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Row {
    pub club: TeamId,
    pub played: u32,
    pub won: u32,
    pub drawn: u32,
    pub lost: u32,
    pub goals_for: u32,
    pub goals_against: u32,
    pub away_goals: u32,
    pub away_wins: u32,
    /// Red card 3, yellow 1, two yellows in a match 3.
    pub cards: u32,
    /// The points, goal difference and goals of the clubs it has met.
    pub opponents: [i32; 3],
    /// Its club coefficient, in thousandths.
    pub coefficient: i64,
}

impl Row {
    pub fn points(&self) -> u32 {
        3 * self.won + self.drawn
    }

    pub fn goal_difference(&self) -> i32 {
        self.goals_for as i32 - self.goals_against as i32
    }

    /// What counts while it is being played, better first.
    fn live(&self) -> Reverse<(u32, i32, u32, u32, u32, u32)> {
        Reverse((self.points(), self.goal_difference(), self.goals_for, self.away_goals, self.won, self.away_wins))
    }

    /// The rest, for the final table.
    fn last(&self) -> (Reverse<[i32; 3]>, u32, Reverse<i64>) {
        (Reverse(self.opponents), self.cards, Reverse(self.coefficient))
    }
}

/// The table after these matches, best first. `clubs` are all 36 with their coefficients, in
/// the order to use if every criterion is level (UEFA has none left: seeding order will do).
/// Until it is `finished`, clubs level on the first six figures share a place in UEFA's own
/// table; here they stand in that order.
pub fn table(clubs: &[(TeamId, i64)], matches: &[(TeamId, TeamId, Played)], finished: bool) -> Vec<Row> {
    let at: BTreeMap<TeamId, usize> = clubs.iter().enumerate().map(|(i, c)| (c.0, i)).collect();
    let mut rows: Vec<Row> =
        clubs.iter().map(|&(club, coefficient)| Row { club, coefficient, ..Row::default() }).collect();
    for (home, away, result) in matches {
        for (side, club) in [home, away].into_iter().enumerate() {
            let (own, other) = (u32::from(result.goals[side]), u32::from(result.goals[1 - side]));
            let row = &mut rows[at[club]];
            row.played += 1;
            row.won += u32::from(own > other);
            row.drawn += u32::from(own == other);
            row.lost += u32::from(own < other);
            row.goals_for += own;
            row.goals_against += other;
            row.cards += u32::from(result.cards[side]);
            if side == 1 {
                row.away_goals += own;
                row.away_wins += u32::from(own > other);
            }
        }
    }
    let sums: Vec<[i32; 3]> =
        rows.iter().map(|r| [r.points() as i32, r.goal_difference(), r.goals_for as i32]).collect();
    for (home, away, _) in matches {
        let (home, away) = (at[home], at[away]);
        for k in 0..3 {
            rows[home].opponents[k] += sums[away][k];
            rows[away].opponents[k] += sums[home][k];
        }
    }
    if finished {
        rows.sort_by_key(|r| (r.live(), r.last()));
    } else {
        rows.sort_by_key(Row::live);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::super::facts::{facts, runs};
    use super::super::{Competition, coefficients};
    use super::*;

    /// The six finished tables, rebuilt in order from their 792 results, with each club's
    /// coefficient as the last word.
    #[test]
    fn the_six_finished_tables_come_out_in_order() {
        let facts = facts();
        for (year, phases) in &facts.phases {
            for (competition, phase) in Competition::ALL.into_iter().zip(phases) {
                // Worst first, so that a table left as it was given could not pass.
                let clubs: Vec<_> = phase.clubs.iter().rev().map(|&c| (c, 0)).collect();
                let rows = table(&clubs, &phase.league, true);
                let order: Vec<TeamId> = rows.iter().map(|r| r.club).collect();
                assert_eq!(order, phase.clubs, "{year} {}", competition.name());
                let n = competition.matchdays() as u32;
                assert!(rows.iter().all(|r| r.played == n && r.won + r.drawn + r.lost == n));
                assert_eq!(rows.iter().map(Row::goal_difference).sum::<i32>(), 0);
            }
        }
    }

    /// Worked example 5: Real Madrid 11th and Bayern 12th in 2024/25 on away wins, 2 to 1,
    /// after points, goal difference, goals, away goals and wins were all level.
    #[test]
    fn away_wins_split_real_madrid_and_bayern() {
        let facts = facts();
        let phase = &facts.phases[&2024][0];
        let clubs: Vec<_> = phase.clubs.iter().rev().map(|&c| (c, 0)).collect();
        let rows = table(&clubs, &phase.league, false);
        let (real, bayern) = (&rows[10], &rows[11]);
        assert_eq!([real.club, bayern.club], [facts.names["Real Madrid"], facts.names["Bayern Munich"]]);
        for row in [real, bayern] {
            assert_eq!((row.points(), row.goal_difference(), row.goals_for, row.away_goals, row.won), (15, 8, 20, 6, 5));
        }
        assert_eq!((real.away_wins, bayern.away_wins), (2, 1));
    }

    /// How the 210 neighbours of the six tables were split: 86 by points, 94 by goal
    /// difference, 27 by goals, 2 by away goals and 1 by away wins (rules/uefa.md).
    #[test]
    fn neighbours_are_split_as_counted() {
        let mut split = [0; 6];
        for phase in facts().phases.values().flatten() {
            let clubs: Vec<_> = phase.clubs.iter().map(|&c| (c, 0)).collect();
            for pair in table(&clubs, &phase.league, true).windows(2) {
                let figures = |r: &Row| {
                    [r.points() as i32, r.goal_difference(), r.goals_for as i32, r.away_goals as i32, r.won as i32, r.away_wins as i32]
                };
                let (a, b) = (figures(&pair[0]), figures(&pair[1]));
                split[(0..6).find(|&i| a[i] != b[i]).expect("none was level on all six")] += 1;
            }
        }
        assert_eq!(split, [86, 94, 27, 2, 0, 1]);
    }

    /// The later criteria, each reached only when all before it are level, on made-up clubs.
    /// 1 and 2 both beat a club 1–0 at home and lose 0–1 away; what is left are the clubs they
    /// met, then cards, then the coefficient.
    #[test]
    fn opponents_then_cards_then_the_coefficient() {
        let id = |n: u64| TeamId(n);
        let mut clubs: Vec<_> = (1..=6).map(|n| (id(n), 1_000)).collect();
        let score = Played::score;
        let level = [
            (id(1), id(3), score(1, 0)), (id(4), id(1), score(1, 0)),
            (id(2), id(5), score(1, 0)), (id(6), id(2), score(1, 0)),
        ];
        let place = |clubs: &[(TeamId, i64)], matches: &[(TeamId, TeamId, Played)], club: u64| {
            table(clubs, matches, true).iter().position(|r| r.club == id(club)).unwrap()
        };
        // Everything level but the order given.
        assert!(place(&clubs, &level, 1) < place(&clubs, &level, 2));
        clubs[1].1 = 1_001;
        assert!(place(&clubs, &level, 2) < place(&clubs, &level, 1), "the better coefficient");
        let mut booked = level;
        booked[2].2.cards = [1, 0];
        assert!(place(&clubs, &booked, 1) < place(&clubs, &booked, 2), "fewer cards come before it");
        // 4 beats 3 as well: 1's opponents then have 3 more points between them.
        let mut tougher = booked.to_vec();
        tougher[0].2.cards = [2, 0];
        tougher.push((id(4), id(3), score(1, 0)));
        assert!(place(&clubs, &tougher, 1) < place(&clubs, &tougher, 2), "opponents' points before cards");
    }

    /// The bonus for a place, added up by hand: 12 + 11.75 + … + 6.25 is 24 terms of mean
    /// 9.125, 219, and 12 clubs at 6 make 291; 6 down to 0.25 is 75; 4 to 2 in nine steps is
    /// 27 and 1.875 to 0.125 in fifteen is 15, 42.
    #[test]
    fn place_bonuses_add_up() {
        let sum = |c| (0..36).map(|p| coefficients::place_bonus(c, p)).sum::<i64>();
        assert_eq!(Competition::ALL.map(sum), [291_000, 75_000, 42_000]);
        assert!(runs(2024).len() == 236 && runs(2025).len() == 236);
    }
}
