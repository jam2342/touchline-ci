//! League tables (spec 08 §6.5, "League table ranking"): one pure function of a
//! competition's entrants and the results of its own fixtures. The caller chooses the
//! games, so a knockout or another division's match never reaches a table it does not
//! belong to. Order: points, goal difference, goals scored, then club id, the stand-in
//! for play-offs and lots. Spain, Italy and Turkey look at the matches between the level
//! clubs first (`TieBreak`, M4c P4).

use std::collections::BTreeMap;

use crate::{Fixture, Score, Standing, TeamId, WorldError};

/// What separates clubs level on points.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum TieBreak {
    /// Goal difference, then goals scored.
    #[default]
    GoalDifference,
    /// Points, then goal difference, in the matches between the level clubs, once they
    /// have all been played; then as `GoalDifference`.
    HeadToHead,
}

/// League points for one result: three for a win, one for a draw.
pub fn points(scored: u8, conceded: u8) -> u32 {
    match scored.cmp(&conceded) {
        std::cmp::Ordering::Greater => 3,
        std::cmp::Ordering::Equal => 1,
        std::cmp::Ordering::Less => 0,
    }
}

/// The table of `entrants` after `games`, best first. Every entrant has a row, even
/// before its first match; a game involving a club that is not an entrant is an error.
pub fn table(
    entrants: impl IntoIterator<Item = TeamId>,
    games: impl IntoIterator<Item = (Fixture, Score)>,
) -> Result<Vec<Standing>, WorldError> {
    let mut rows: BTreeMap<TeamId, Standing> = entrants
        .into_iter()
        .map(|team| (team, Standing { team, ..Standing::default() }))
        .collect();
    for (fixture, score) in games {
        for (team, scored, conceded) in
            [(fixture.home, score.home, score.away), (fixture.away, score.away, score.home)]
        {
            rows.get_mut(&team)
                .ok_or_else(|| {
                    WorldError::InvalidLeague(format!("club {} is not in this competition", team.0))
                })?
                .record(scored, conceded);
        }
    }
    let mut table: Vec<Standing> = rows.into_values().collect();
    rank(&mut table);
    Ok(table)
}

pub(crate) fn rank(table: &mut [Standing]) {
    table.sort_by_key(|row| {
        (
            std::cmp::Reverse((
                row.points,
                i64::from(row.goals_for) - i64::from(row.goals_against),
                row.goals_for,
            )),
            row.team,
        )
    });
}

/// Rank a table by its competition's rule. `games` are the ones it was made from.
pub(crate) fn rank_by(table: &mut [Standing], games: &[(Fixture, Score)], rule: TieBreak) {
    rank(table);
    if rule == TieBreak::GoalDifference {
        return;
    }
    let mut first = 0;
    while first < table.len() {
        let level = table[first..].iter().take_while(|row| row.points == table[first].points).count();
        if level > 1 {
            let tied = &mut table[first..first + level];
            let mut own: BTreeMap<TeamId, Standing> =
                tied.iter().map(|row| (row.team, Standing { team: row.team, ..Standing::default() })).collect();
            let mut met = 0;
            for (fixture, score) in games {
                if own.contains_key(&fixture.home) && own.contains_key(&fixture.away) {
                    own.get_mut(&fixture.home).expect("checked").record(score.home, score.away);
                    own.get_mut(&fixture.away).expect("checked").record(score.away, score.home);
                    met += 1;
                }
            }
            if met == level * (level - 1) {
                // Stable, so clubs still level keep the order of `rank`.
                tied.sort_by_key(|row| {
                    let own = &own[&row.team];
                    std::cmp::Reverse((own.points, i64::from(own.goals_for) - i64::from(own.goals_against)))
                });
            }
        }
        first += level;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three clubs level on points: their own matches put them in the reverse of their
    /// goal-difference order, but only once every one of those has been played.
    #[test]
    fn a_three_way_tie_is_settled_by_the_clubs_own_matches() {
        let mut games = vec![
            game(3, 2, 1, 0), game(2, 3, 0, 0), // 3 beats 2
            game(2, 1, 1, 0), game(1, 2, 0, 0), // 2 beats 1
            game(3, 1, 1, 0), game(1, 3, 0, 0), // 3 beats 1
        ];
        // Club 4's results give the three a goal-difference order of 1, 2, 3.
        games.extend([game(1, 4, 5, 0), game(4, 1, 0, 5), game(2, 4, 3, 0), game(4, 2, 1, 1), game(3, 4, 0, 0), game(4, 3, 1, 1)]);
        let mut table = table((1..5).map(TeamId), games.clone()).unwrap();
        for row in &mut table[..] {
            if row.team != TeamId(4) {
                row.points = 8;
            }
        }
        let order = |table: &[Standing]| table.iter().map(|row| row.team.0).collect::<Vec<_>>();
        rank_by(&mut table, &games, TieBreak::GoalDifference);
        assert_eq!(order(&table), [1, 2, 3, 4]);
        rank_by(&mut table, &games, TieBreak::HeadToHead);
        assert_eq!(order(&table), [3, 2, 1, 4]);
        rank_by(&mut table, &games[1..], TieBreak::HeadToHead);
        assert_eq!(order(&table), [1, 2, 3, 4], "a match between them is still to come");
    }

    #[test]
    fn a_two_way_tie_goes_to_the_aggregate_between_them() {
        let games = [game(1, 2, 1, 0), game(2, 1, 3, 1), game(1, 3, 9, 0), game(2, 3, 1, 0), game(3, 1, 0, 0), game(3, 2, 0, 0)];
        let mut rows = table((1..4).map(TeamId), games).unwrap();
        assert_eq!((rows[0].team, rows[0].points, rows[1].points), (TeamId(1), 7, 7));
        rank_by(&mut rows, &games, TieBreak::HeadToHead);
        assert_eq!(rows[0].team, TeamId(2), "3-2 over the two matches");
    }

    fn game(home: u64, away: u64, h: u8, a: u8) -> (Fixture, Score) {
        (Fixture { home: TeamId(home), away: TeamId(away) }, Score { home: h, away: a })
    }

    #[test]
    fn orders_by_points_then_goal_difference_then_goals() {
        // 1 and 2 both win once and lose once; 1 has the better goal difference.
        // 3 and 4 draw twice; 3 scores more.
        let games = [
            game(1, 2, 3, 0), game(2, 1, 1, 0),
            game(3, 4, 2, 2), game(4, 3, 0, 0),
        ];
        let rows = table([1, 2, 3, 4].map(TeamId), games).unwrap();
        let order: Vec<u64> = rows.iter().map(|r| r.team.0).collect();
        assert_eq!(order, [1, 2, 3, 4]);
        assert_eq!((rows[0].points, rows[0].won, rows[0].lost), (3, 1, 1));
        assert_eq!((rows[2].points, rows[2].drawn, rows[2].goals_for), (2, 2, 2));
    }

    #[test]
    fn two_divisions_keep_their_own_tables() {
        let top = [game(1, 2, 1, 0), game(2, 1, 2, 2)];
        let second = [game(11, 12, 0, 4), game(13, 11, 1, 1)];
        let first = table([1, 2].map(TeamId), top).unwrap();
        let below = table([11, 12, 13].map(TeamId), second).unwrap();
        assert_eq!(first.iter().map(|r| r.played).sum::<u32>(), 4);
        assert_eq!(below.iter().map(|r| r.team.0).collect::<Vec<_>>(), [12, 13, 11]);
        // A match from the other division, or a cup tie against an outsider, is refused.
        assert!(table([1, 2].map(TeamId), [game(1, 12, 1, 0)]).is_err());
    }

    #[test]
    fn an_entrant_without_a_match_has_a_row() {
        let rows = table([1, 2, 3].map(TeamId), [game(1, 2, 0, 1)]).unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!((rows[1].team, rows[1].played), (TeamId(3), 0));
    }
}
