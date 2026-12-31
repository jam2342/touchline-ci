//! Cards counted in each competition apart, in careers with the domestic cups (M8,
//! `planning/m8-cups-plan.md`, sources in `planning/rules/cups.md`): the league, the FA Cup
//! and the national cup each have their own cautions, and a ban for them is served in the
//! competition that gave it. A dismissal is served in any domestic match in England and
//! France and in its own competition elsewhere. France's cup and league share one count.
//!
//! Careers without the cups keep the single ledger of `discipline`.

use std::collections::BTreeMap;

use super::{Card, CardKind, league_ban};
use crate::cups::{Cards, Reds};
use crate::europe::Round;
use crate::{PersonId, SimInstant, TeamId};

/// The competitions a country's clubs play in. Playoffs count with the league.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum Scope {
    League,
    FaCup,
    National,
    /// Any of UEFA's competitions, whose bans no domestic match serves.
    Europe,
}

/// The FA Cup's cautions, as the EFL Cup's: two bring a match, and they are forgotten after
/// the quarter-finals.
const FA_CUP: Cards = Cards { cautions: Some(2), wiped_after: 3, reds: Reds::AnyMatch };

/// UEFA's cautions (rules/uefa.md, art. 63): the third, fifth and seventh bring a match before
/// the league phase, and the fourth, sixth and eighth from it on. They are forgotten after
/// August's play-offs and after the quarter-finals.
fn europe_ban(total: u8, round: u8) -> u8 {
    let first = if round < Round::League as u8 { 3 } else { 4 };
    u8::from(total >= first && (total - first).is_multiple_of(2))
}

/// The part of a European season whose cautions go together.
fn europe_part(round: u8) -> u8 {
    u8::from(round >= Round::League as u8) + u8::from(round > Round::Quarter as u8)
}

/// A club's match: what it was, the round of a cup, and the cards its players were shown.
pub(crate) struct Game<'a> {
    pub kickoff: SimInstant,
    pub season: usize,
    pub scope: Scope,
    pub round: u8,
    pub cards: &'a [Card],
}

/// A ban a player was given at a club: the match, how many, and the only competition whose
/// matches serve it (any domestic match without one).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Ban {
    pub kickoff: SimInstant,
    pub club: TeamId,
    pub matches: u8,
    pub only: Option<Scope>,
}

/// Every ban a club's matches gave, in order. `national` is the country's rule for its cup.
pub(crate) fn issued<'a>(club: TeamId, national: Cards, games: impl IntoIterator<Item = Game<'a>>) -> Vec<(PersonId, Ban)> {
    let mut bans = Vec::new();
    let mut season = None;
    // League matches so far this season, and each player's cautions in each competition.
    let mut number = 0_u16;
    let mut cautions: BTreeMap<(Scope, PersonId), u8> = BTreeMap::new();
    let mut part = 0;
    for game in games {
        if season != Some(game.season) {
            season = Some(game.season);
            number = 0;
            cautions.clear();
        }
        if game.scope == Scope::Europe {
            if part != europe_part(game.round) {
                part = europe_part(game.round);
                cautions.retain(|(scope, _), _| *scope != Scope::Europe);
            }
            for card in game.cards {
                let matches = if card.kind.dismissal() {
                    card.kind.ban()
                } else if game.cards.iter().any(|c| c.person == card.person && c.kind == CardKind::SecondYellow) {
                    0
                } else {
                    let total = cautions.entry((Scope::Europe, card.person)).or_default();
                    *total += 1;
                    europe_ban(*total, game.round)
                };
                if matches > 0 {
                    bans.push((card.person, Ban { kickoff: game.kickoff, club, matches, only: Some(Scope::Europe) }));
                }
            }
            continue;
        }
        let rule = if game.scope == Scope::FaCup { FA_CUP } else { national };
        // The competition whose count this match adds to.
        let count = if game.scope != Scope::League && rule.cautions.is_none() { Scope::League } else { game.scope };
        let shared = national.cautions.is_none();
        if count == Scope::League {
            number += 1;
        }
        let served = |scope: Scope, any: bool| if any { None } else { Some(scope) };
        for card in game.cards {
            if card.kind.dismissal() {
                bans.push((card.person, Ban {
                    kickoff: game.kickoff, club, matches: card.kind.ban(), only: served(game.scope, rule.reds == Reds::AnyMatch),
                }));
                continue;
            }
            // Cautions that led to a dismissal in the same match don't count.
            if game.cards.iter().any(|c| c.person == card.person && c.kind == CardKind::SecondYellow) {
                continue;
            }
            if count != Scope::League && game.round > rule.wiped_after {
                continue;
            }
            let total = cautions.entry((count, card.person)).or_default();
            *total += 1;
            let matches = match rule.cautions.filter(|_| count != Scope::League) {
                Some(needed) if *total == needed => {
                    *total = 0;
                    1
                }
                Some(_) => 0,
                None => league_ban(*total, number),
            };
            if matches > 0 {
                bans.push((card.person, Ban { kickoff: game.kickoff, club, matches, only: served(count, shared) }));
            }
        }
    }
    bans
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: PersonId = PersonId(7);
    const CLUB: TeamId = TeamId(1);

    fn run(national: Cards, games: &[(Scope, u8, &[CardKind])]) -> Vec<(usize, u8, Option<Scope>)> {
        let cards: Vec<Vec<Card>> = games.iter()
            .map(|(_, _, kinds)| kinds.iter().map(|&kind| Card { second: 60, person: P, kind }).collect()).collect();
        issued(CLUB, national, games.iter().zip(&cards).enumerate().map(|(k, ((scope, round, _), cards))| Game {
            kickoff: SimInstant::from_seconds(k as i64), season: 0, scope: *scope, round: *round, cards,
        })).into_iter().map(|(_, ban)| (ban.kickoff.seconds() as usize, ban.matches, ban.only)).collect()
    }

    fn cards(pack: &str) -> Cards {
        crate::cups::of(pack).unwrap().cards
    }

    const Y: &[CardKind] = &[CardKind::Yellow];
    const RED: &[CardKind] = &[CardKind::Red];
    use Scope::{FaCup, League, National};

    /// England: four in the league, one in each cup are three separate counts and no ban;
    /// the second in the EFL Cup is one match there, and the fifth in the league one there.
    #[test]
    fn each_competition_counts_its_own_cautions() {
        let games = [(League, 0, Y), (League, 0, Y), (League, 0, Y), (League, 0, Y), (National, 2, Y), (FaCup, 0, Y),
            (National, 3, Y), (League, 0, Y), (National, 4, Y)];
        assert_eq!(run(cards(crate::ENGLAND), &games), [(6, 1, Some(National)), (7, 1, Some(League))]);
    }

    /// The count is forgotten after the round the rules name: a caution in Italy's last 32
    /// (round 2) counts and one in its last 16 does not, and Germany's fifth, in the
    /// semi-final (round 4), costs nobody the final.
    #[test]
    fn cautions_are_forgotten_before_the_last_rounds() {
        assert_eq!(run(cards(crate::ITALY), &[(National, 1, Y), (National, 2, Y)]), [(1, 1, Some(National))]);
        assert_eq!(run(cards(crate::ITALY), &[(National, 2, Y), (National, 3, Y), (National, 4, Y)]), []);
        let four = [(National, 0, Y), (National, 1, Y), (National, 2, Y), (National, 3, Y), (National, 4, Y)];
        assert_eq!(run(cards(crate::GERMANY), &four), []);
    }

    /// A straight red is three matches: any in England and France, the same competition's in
    /// Germany, Spain, Italy and Turkey.
    #[test]
    fn a_red_card_reaches_as_far_as_the_country_says() {
        for (pack, only) in [(crate::ENGLAND, None), (crate::FRANCE, None), (crate::GERMANY, Some(National)),
            (crate::SPAIN, Some(National)), (crate::ITALY, Some(National)), (crate::TURKEY, Some(National))] {
            assert_eq!(run(cards(pack), &[(National, 2, RED)]), [(0, 3, only)], "{pack}");
        }
        assert_eq!(run(cards(crate::GERMANY), &[(League, 0, RED)]), [(0, 3, Some(League))]);
    }

    /// UEFA's: the third in August's rounds is a ban and the fifth, they are forgotten at the
    /// league phase, where the fourth is one and the sixth, and forgotten again for the
    /// semi-finals. A domestic count goes on beside them, and a red is served in Europe.
    #[test]
    fn europe_counts_apart_and_forgets_twice() {
        use crate::europe::Round::{Final, League as Phase, PlayOff, Q2, Q3, Quarter, Semi, Sixteen};
        let night = |round: crate::europe::Round, cards| (Scope::Europe, round as u8, cards);
        let august = [night(Q2, Y), night(Q2, Y), (League, 0, Y), night(Q3, Y), night(Q3, Y), night(PlayOff, Y), night(PlayOff, Y)];
        let one = |k, matches| (k, matches, Some(Scope::Europe));
        assert_eq!(run(cards(crate::TURKEY), &august), [one(3, 1), one(5, 1)]);
        let year = [night(PlayOff, Y), night(PlayOff, Y), night(Phase, Y), night(Phase, Y), night(Phase, Y), night(Phase, Y),
            night(Sixteen, Y), night(Quarter, Y), night(Semi, Y), night(Semi, Y), night(Final, RED)];
        assert_eq!(run(cards(crate::ENGLAND), &year), [one(5, 1), one(7, 1), one(10, 3)]);
    }

    /// France's fifth caution counts wherever the five came, and any match serves it.
    #[test]
    fn france_has_one_count() {
        let games = [(League, 0, Y), (National, 1, Y), (League, 0, Y), (National, 2, Y), (League, 0, Y)];
        assert_eq!(run(cards(crate::FRANCE), &games), [(4, 1, None)]);
    }
}
