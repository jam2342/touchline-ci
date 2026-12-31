//! Cards and suspensions (spec 08 §5 suspension ledger, spec 06 eligibility; PLAN M4).
//!
//! The v2 engine books and sends players off. Careers created with the discipline rule
//! keep each card on the match's v2 record, and the suspension ledger is a pure function
//! of those cards and the club's league matches in order, as spec 08's `ledger(person,
//! scope, events)`: loading a save rebuilds it, and nothing else is stored.
//!
//! The English rules (2026/27): five cautions by the club's 19th league match bring a
//! one-match ban, ten by its 32nd two matches, and fifteen three. Two cautions in one
//! match are a dismissal (one match) and do not count towards the totals. Denying an
//! obvious goal-scoring opportunity is one match; other straight reds (serious foul play)
//! three. A ban is served by the club's next league matches, whether or not the player
//! would have played, and carries over into the next season. Caution totals start again
//! each season.
//!
//! From model 2 a ban follows the player (`following`): when he moves club with matches
//! still to serve, his new club's league matches serve them, and his old club's no
//! longer count him. Caution totals stay with the club he collected them at. Model 1
//! careers keep serving every ban by the matches of the club that issued it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{PersonId, SimInstant};

pub(crate) mod apart;

/// The discipline model careers are created with. Model 2: bans follow a moved player.
pub const MODEL: u8 = 2;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum CardKind {
    Yellow,
    /// A second caution in the match, and the dismissal that goes with it.
    SecondYellow,
    /// A straight red for denying an obvious goal-scoring opportunity.
    Denial,
    /// Any other straight red (serious foul play).
    Red,
}

impl CardKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Yellow => "yellow card",
            Self::SecondYellow => "second yellow",
            Self::Denial => "red card (denied a goal)",
            Self::Red => "red card",
        }
    }

    pub fn dismissal(self) -> bool {
        self != Self::Yellow
    }

    /// Matches a dismissal costs.
    fn ban(self) -> u8 {
        match self {
            Self::Yellow => 0,
            Self::SecondYellow | Self::Denial => 1,
            Self::Red => 3,
        }
    }
}

/// A card shown in a career match, on the record's clock.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Card {
    pub second: u32,
    pub person: PersonId,
    pub kind: CardKind,
}

/// Caution totals that bring a ban: (cautions, by the club's league match, matches).
const ACCUMULATION: [(u8, u16, u8); 3] = [(5, 19, 1), (10, 32, 2), (15, u16::MAX, 3)];

/// One club's league matches in kick-off order, each with its season and the cards the
/// club's players were shown.
pub(crate) struct ClubMatch<'a> {
    pub kickoff: SimInstant,
    pub season: usize,
    pub cards: &'a [Card],
}

/// Every player of the club with a ban still to serve at `at`, and how many matches.
pub(crate) fn suspended<'a>(
    matches: impl IntoIterator<Item = ClubMatch<'a>>,
    at: SimInstant,
) -> BTreeMap<PersonId, u8> {
    let mut bans: BTreeMap<PersonId, u8> = BTreeMap::new();
    let mut cautions: BTreeMap<PersonId, u8> = BTreeMap::new();
    let (mut season, mut number) = (None, 0_u16);
    for game in matches {
        if game.kickoff >= at {
            break;
        }
        if season != Some(game.season) {
            season = Some(game.season);
            number = 0;
            cautions.clear();
        }
        number += 1;
        // This match serves a match of every ban issued before it.
        for remaining in bans.values_mut() {
            *remaining = remaining.saturating_sub(1);
        }
        issue(&game, number, &mut cautions, |person, ban| *bans.entry(person).or_default() += ban);
    }
    bans.retain(|_, remaining| *remaining > 0);
    bans
}

/// The bans a club's `number`th league match of the season issues, by its cards and the
/// season's caution totals so far, in card order.
fn issue(game: &ClubMatch<'_>, number: u16, cautions: &mut BTreeMap<PersonId, u8>, mut ban: impl FnMut(PersonId, u8)) {
    for card in game.cards {
        if card.kind.dismissal() {
            ban(card.person, card.kind.ban());
            continue;
        }
        // Cautions that led to a dismissal in the same match don't count.
        if game.cards.iter().any(|c| c.person == card.person && c.kind == CardKind::SecondYellow) {
            continue;
        }
        let total = cautions.entry(card.person).or_default();
        *total += 1;
        let matches = league_ban(*total, number);
        if matches > 0 {
            ban(card.person, matches);
        }
    }
}

/// The matches a player's `total`th caution of the season brings in the club's `number`th.
fn league_ban(total: u8, number: u16) -> u8 {
    ACCUMULATION.iter().find(|&&(at_total, by, _)| total == at_total && number <= by).map_or(0, |&(_, _, matches)| matches)
}

/// Every ban a club's league matches issued: the kick-off of the match, the player and
/// how many matches. A match's bans depend only on the matches before it.
pub(crate) fn issued<'a>(matches: impl IntoIterator<Item = ClubMatch<'a>>) -> Vec<(SimInstant, PersonId, u8)> {
    let mut issued = Vec::new();
    let mut cautions: BTreeMap<PersonId, u8> = BTreeMap::new();
    let (mut season, mut number) = (None, 0_u16);
    for game in matches {
        if season != Some(game.season) {
            season = Some(game.season);
            number = 0;
            cautions.clear();
        }
        number += 1;
        issue(&game, number, &mut cautions, |person, matches| issued.push((game.kickoff, person, matches)));
    }
    issued
}

/// Discipline model 2: the matches a player who has changed club still has to serve at
/// `at`. `matches` are every league match he could have served or been banned in, in
/// kick-off order, each with whether it was his club's at the time (it serves a match of
/// every ban issued before it) and the bans it issued him (`issued`). The definition the
/// tests hold `History::suspended`'s shortcut to.
#[cfg(test)]
pub(crate) fn following(matches: impl IntoIterator<Item = (SimInstant, bool, u8)>, at: SimInstant) -> u8 {
    let mut remaining = 0_u8;
    for (kickoff, his_club, banned) in matches {
        if kickoff >= at {
            break;
        }
        if his_club {
            remaining = remaining.saturating_sub(1);
        }
        remaining = remaining.saturating_add(banned);
    }
    remaining
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: PersonId = PersonId(7);

    fn card(kind: CardKind) -> Vec<Card> {
        vec![Card { second: 600, person: P, kind }]
    }

    fn ledger(games: &[(usize, Vec<Card>)], before: usize) -> u8 {
        let matches = games.iter().enumerate().map(|(k, (season, cards))| ClubMatch {
            kickoff: SimInstant::from_seconds(k as i64 * 604_800),
            season: *season,
            cards,
        });
        let at = SimInstant::from_seconds(before as i64 * 604_800);
        suspended(matches, at).get(&P).copied().unwrap_or(0)
    }

    #[test]
    fn five_cautions_by_the_nineteenth_match_cost_one() {
        let mut games: Vec<(usize, Vec<Card>)> = (0..19).map(|_| (0, Vec::new())).collect();
        for k in [0, 3, 6, 9, 12] {
            games[k].1 = card(CardKind::Yellow);
        }
        assert_eq!(ledger(&games, 13), 1, "banned for the next match");
        assert_eq!(ledger(&games, 14), 0, "served");
        // The fifth caution in the 20th match brings no ban.
        let mut late: Vec<(usize, Vec<Card>)> = (0..22).map(|_| (0, Vec::new())).collect();
        for k in [0, 3, 6, 9, 19] {
            late[k].1 = card(CardKind::Yellow);
        }
        assert_eq!(ledger(&late, 20), 0);
    }

    #[test]
    fn dismissals_follow_the_tariff_and_carry_over() {
        let mut games: Vec<(usize, Vec<Card>)> = (0..6).map(|_| (0, Vec::new())).collect();
        games[1].1 = card(CardKind::Red);
        assert_eq!(ledger(&games, 2), 3);
        assert_eq!(ledger(&games, 4), 1);
        assert_eq!(ledger(&games, 5), 0);
        games[1].1 = card(CardKind::Denial);
        assert_eq!(ledger(&games, 2), 1);
        assert_eq!(ledger(&games, 3), 0);
        // A red in the last match of a season is served in the next.
        let carried = vec![(0, card(CardKind::Red)), (1, Vec::new()), (1, Vec::new())];
        assert_eq!(ledger(&carried, 1), 3);
        assert_eq!(ledger(&carried, 3), 1);
    }

    #[test]
    fn cautions_that_led_to_a_dismissal_do_not_count() {
        let mut games: Vec<(usize, Vec<Card>)> = (0..10).map(|_| (0, Vec::new())).collect();
        for k in [0, 1, 2, 3] {
            games[k].1 = card(CardKind::Yellow);
        }
        games[4].1 = vec![
            Card { second: 100, person: P, kind: CardKind::Yellow },
            Card { second: 900, person: P, kind: CardKind::SecondYellow },
        ];
        assert_eq!(ledger(&games, 5), 1, "the dismissal only");
        assert_eq!(ledger(&games, 6), 0, "still on four cautions");
        // Totals start again each season.
        let mut seasons: Vec<(usize, Vec<Card>)> = (0..10).map(|k| (k / 5, Vec::new())).collect();
        for k in [0, 1, 2, 5, 6] {
            seasons[k].1 = card(CardKind::Yellow);
        }
        assert_eq!(ledger(&seasons, 7), 0);
    }

    /// Model 2: a red issued at one club, two matches served there, and the last served
    /// by the new club's first match; the old club's later matches no longer count.
    #[test]
    fn a_ban_follows_its_player() {
        const WEEK: i64 = 604_800;
        let at = SimInstant::from_seconds;
        let red = card(CardKind::Red);
        let old = || (0..6).map(|k| ClubMatch { kickoff: at(k * WEEK), season: 0, cards: if k == 1 { &red[..] } else { &[] } });
        assert_eq!(issued(old()), vec![(at(WEEK), P, 3)]);
        // He moves just after the old club's fourth match; the new club plays a day after
        // each of the old club's matches.
        let moved = 3 * WEEK + 1;
        let matches = || (0..6).flat_map(|k| {
            let (old, new) = (k * WEEK, k * WEEK + 86_400);
            [(at(old), old < moved, if k == 1 { 3 } else { 0 }), (at(new), new >= moved, 0)]
        });
        assert_eq!(following(matches(), at(moved)), 1, "two served at the old club");
        assert_eq!(following(matches(), at(4 * WEEK)), 0, "the new club's first match serves the last");
        // Under model 1 the old club's fifth match serves it instead.
        assert_eq!(suspended(old(), at(4 * WEEK)).get(&P), Some(&1));
    }
}
