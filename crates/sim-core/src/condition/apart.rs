//! Suspensions served in each competition apart (`discipline::apart`), in careers with the
//! domestic cups.

use std::collections::BTreeMap;

use super::History;
use crate::cups::Cards;
use crate::discipline::apart::{self, Ban, Game, Scope};
use crate::{PersonId, SimInstant, TeamId};

/// What each club's matches are, by kick-off, and the country's rule for its cup.
#[derive(Debug)]
pub(crate) struct Competitions {
    pub national: Cards,
    pub games: BTreeMap<TeamId, BTreeMap<SimInstant, (Scope, u8)>>,
}

impl Competitions {
    fn of(&self, team: TeamId, kickoff: SimInstant) -> (Scope, u8) {
        self.games.get(&team).and_then(|games| games.get(&kickoff)).copied().unwrap_or((Scope::League, 0))
    }

    /// The competition of the club's match at `at`, or its next one after.
    fn next(&self, team: TeamId, at: SimInstant) -> Scope {
        self.games.get(&team).and_then(|games| games.range(at..).next()).map_or(Scope::League, |(_, &(scope, _))| scope)
    }
}

impl History {
    pub(crate) fn with_competitions(mut self, competitions: Competitions) -> Self {
        self.competitions = Some(Box::new(competitions));
        self
    }

    /// Every ban given so far in the career, by player, oldest first.
    fn bans_apart(&self, competitions: &Competitions) -> &BTreeMap<PersonId, Vec<Ban>> {
        self.apart.get_or_init(|| {
            let clubs: std::collections::BTreeSet<TeamId> = self.cards.keys().map(|&(_, team)| team).collect();
            let mut bans: BTreeMap<PersonId, Vec<Ban>> = BTreeMap::new();
            for club in clubs {
                let games = self.club_matches(club).map(|game| {
                    let (scope, round) = competitions.of(club, game.kickoff);
                    Game { kickoff: game.kickoff, season: game.season, scope, round, cards: game.cards }
                });
                for (person, ban) in apart::issued(club, competitions.national, games) {
                    bans.entry(person).or_default().push(ban);
                }
            }
            for his in bans.values_mut() {
                his.sort_by_key(|ban| ban.kickoff);
            }
            bans
        })
    }

    /// `History::suspended` with the competitions apart: who may not play for `team` in its
    /// match at `at` (or its next), and how many of the matches that serve it are left. Bans
    /// of different kinds are served side by side, and the longer is given.
    pub(super) fn suspended_apart(&self, competitions: &Competitions, team: TeamId, at: SimInstant) -> BTreeMap<PersonId, u8> {
        let scope = competitions.next(team, at);
        let bans = self.bans_apart(competitions);
        let banned = self.banned.get_or_init(|| {
            let mut banned: BTreeMap<TeamId, Vec<PersonId>> = BTreeMap::new();
            for (&person, his) in bans {
                let clubs: std::collections::BTreeSet<TeamId> = match self.stints.as_ref().and_then(|stints| stints.get(&person)) {
                    Some(spells) => spells.iter().map(|&(_, club)| club).collect(),
                    None => [his[0].club].into(),
                };
                for club in clubs {
                    banned.entry(club).or_default().push(person);
                }
            }
            banned
        });
        banned.get(&team).into_iter().flatten()
            .filter_map(|&person| {
                let left = self.left_apart(competitions, person, &bans[&person], team, at, scope);
                (left > 0).then_some((person, left))
            })
            .collect()
    }

    pub(super) fn is_suspended_apart(&self, competitions: &Competitions, person: PersonId, team: TeamId, at: SimInstant) -> bool {
        self.bans_apart(competitions).get(&person)
            .is_some_and(|bans| self.left_apart(competitions, person, bans, team, at, competitions.next(team, at)) > 0)
    }

    /// The matches a player of `team` still has to sit out at `at` in a competition.
    fn left_apart(&self, competitions: &Competitions, person: PersonId, bans: &[Ban], team: TeamId, at: SimInstant, scope: Scope) -> u8 {
        let spells = match self.stints.as_ref().and_then(|stints| stints.get(&person)) {
            Some(spells) => {
                if spells.iter().rev().find(|(from, _)| *from <= at).is_none_or(|&(_, club)| club != team) {
                    return 0;
                }
                spells.as_slice()
            }
            // He has been here all along.
            None if bans[0].club == team => &[(SimInstant::from_seconds(i64::MIN), team)][..],
            None => return 0,
        };
        // A ban for any domestic match is not one for Europe's.
        let kinds = if scope == Scope::Europe { &[Some(Scope::Europe)][..] } else { &[None, Some(scope)][..] };
        kinds.iter().map(|&only| {
            let mut remaining = 0_u8;
            let mut since = SimInstant::from_seconds(i64::MIN);
            for ban in bans.iter().filter(|ban| ban.only == only && ban.kickoff < at) {
                // The match he was banned in serves a match of the bans before it.
                let after = SimInstant::from_seconds(ban.kickoff.seconds() + 1);
                remaining = (remaining - self.served(competitions, spells, only, since, after, remaining)).saturating_add(ban.matches);
                since = after;
            }
            remaining - self.served(competitions, spells, only, since, at, remaining)
        }).max().unwrap_or(0)
    }

    /// How many matches his clubs played in `[from, to)`, in one competition or any at home, up to
    /// `most`.
    fn served(
        &self, competitions: &Competitions, spells: &[(SimInstant, TeamId)], only: Option<Scope>,
        from: SimInstant, to: SimInstant, most: u8,
    ) -> u8 {
        if most == 0 {
            return 0;
        }
        let mut count = 0;
        for (k, &(start, club)) in spells.iter().enumerate() {
            let (start, end) = (start.max(from), spells.get(k + 1).map_or(to, |next| next.0.min(to)));
            if start < end && club != TeamId::NONE {
                count += self.played_by.get(&club).map_or(0, |played| {
                    played.range(start..end)
                        .filter(|&&kickoff| {
                            let scope = competitions.of(club, kickoff).0;
                            only.map_or(scope != Scope::Europe, |only| scope == only)
                        })
                        .take(usize::from(most)).count()
                });
            }
        }
        count.min(usize::from(most)) as u8
    }
}
