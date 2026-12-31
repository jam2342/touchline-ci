//! UEFA's squad lists in a career with a transfer market (Europe model 2, M8 E4): who is on
//! a club's, and who has to sit out its nights in a league phase and after. Nothing here is
//! saved. A list is read off the squad of the day it went in, the staff's estimates that day
//! and whom the manager leaves out (`World::leave_out`, which holds for this list too).
//!
//! A list goes in on 2 September, whatever the country's own window does, and takes up to
//! three new men by 4 February. August's rounds have none. UEFA's rule against playing for
//! two clubs in a season then has nobody left to stop: a man who moves in January comes in
//! as one of the three, wherever he played in the autumn, and later there is no window.

use std::collections::BTreeSet;

use chrono::{Months, NaiveDate};
use serde::Serialize;

use super::*;
use crate::europe::lists::{self, LIST_A, Man, Training};
use crate::market::{SUB_MARKET, permits};
use crate::matchday::Move;
use crate::world::fifa::Place;
use crate::{MatchdayState, PersonId, Player, Position};

/// The days after the lists' deadlines: 2 September, and 4 February for the newcomers.
const AUTUMN: (u32, u32) = (9, 3);
const FEBRUARY: (u32, u32) = (2, 5);
/// The share of the men raised in the country whom their opening club raised, under 23 and
/// older, by division: 3,410 real players on 9 September 2026 (`data/trace_training.py`).
const OWN: [[f64; 2]; 3] = [[0.54, 0.17], [0.37, 0.06], [0.22, 0.04]];

/// How a man stands on UEFA's list.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum EuropePlace {
    /// On list A.
    Listed,
    /// On list B: young, and at the club for two years.
    Young,
    /// May not play until the next list.
    Out,
}

/// UEFA's list of a club in a league phase.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeList {
    pub competition: &'static str,
    /// When the list in force went in; `None` before the autumn's.
    pub filed: Option<SimInstant>,
    /// When it can next be changed, if it can this season.
    pub due: Option<SimInstant>,
    pub players: usize,
    /// List A's men by where they were trained: at the club, elsewhere in the country, abroad.
    pub trained: [usize; 3],
    /// The most men this squad could list.
    pub places: usize,
}

fn midnight(year: i32, (month, day): (u32, u32)) -> SimInstant {
    crate::world::london_time(year, month, day, 0)
}

fn date(at: SimInstant) -> NaiveDate {
    at.to_london().date()
}

/// The days of a list's life in the season that begins in `year`: from when it holds, and
/// from when its newcomers do.
fn days(year: i32) -> [SimInstant; 2] {
    [midnight(year, AUTUMN), midnight(year + 1, FEBRUARY)]
}

fn months(from: NaiveDate, to: NaiveDate) -> f64 {
    (to - from).num_days().max(0) as f64 * 12.0 / 365.25
}

impl World {
    /// Whether UEFA's lists apply.
    pub(in crate::world) fn lists_in_europe(&self) -> bool {
        self.europe_rule().is_some_and(|(_, model)| model >= 2) && self.registers()
    }

    /// The European match a club kicks off at `at`.
    fn night_at(&self, team: TeamId, at: SimInstant) -> Option<Night> {
        let from = self.calendar.partition_point(|event| kickoff(event.at) < at);
        self.calendar[from..].iter().take_while(|event| kickoff(event.at) == at).find_map(|event| match event.kind {
            EventKind::Fixture(f) if f.home == team || f.away == team => Night::of(event.id),
            _ => None,
        })
    }

    /// The players a list keeps out of a club's match that kicks off at `at`: its league's,
    /// or in Europe UEFA's.
    pub(in crate::world) fn off_list(&self, state: &MatchdayState, team: TeamId, at: SimInstant) -> Vec<PersonId> {
        match self.night_at(team, at).filter(|_| self.lists_in_europe()) {
            None => self.unlisted(state, team, at),
            Some(night) if night.round.is_qualifying() => Vec::new(),
            Some(_) => {
                let list = self.list_in_force(team, at);
                let moves = self.moves_by_person();
                state.players.values()
                    .filter(|p| p.team == team && !list.contains(&p.id) && !self.on_list_b(p, team, at, &moves))
                    .map(|p| p.id).collect()
            }
        }
    }

    /// List A as it stands at `at`, from 3 September on.
    fn list_in_force(&self, team: TeamId, at: SimInstant) -> Arc<BTreeSet<PersonId>> {
        let [autumn, february] = days(season_of(at).into());
        let filed = if at < february { autumn } else { february };
        let held = |world: &World| world.europe.lists.lock().unwrap_or_else(|e| e.into_inner()).get(&(team, filed)).cloned();
        if let Some(list) = held(self) {
            return list;
        }
        let list = Arc::new(self.list_of(team, filed).into_iter().map(|man| man.key).collect::<BTreeSet<_>>());
        // A list still to be sent may change.
        if filed < self.now {
            self.europe.lists.lock().unwrap_or_else(|e| e.into_inner()).insert((team, filed), list.clone());
        }
        list
    }

    /// The list a club sends in on `filed`, the best men first.
    fn list_of(&self, team: TeamId, filed: SimInstant) -> Vec<Man<PersonId>> {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let moves = self.moves_by_person();
        let mut men: Vec<(bool, u8, &Player)> = state.players.values()
            .filter(|p| state.team_at(p.id, filed) == team && !self.on_list_b(p, team, filed, &moves))
            .map(|p| (state.market.left_out(p.id, filed), self.estimate_at(p, filed), p))
            .collect();
        men.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)).then(a.2.id.cmp(&b.2.id)));
        let men: Vec<Man<PersonId>> = men.into_iter().map(|(_, _, p)| Man {
            key: p.id,
            training: self.trained_at(p, team, filed, &moves),
            keeper: p.position == Position::Goalkeeper,
        }).collect();
        let [autumn, february] = days(season_of(filed).into());
        if filed < february {
            return lists::pick(&LIST_A, &men);
        }
        let held = self.list_in_force(team, autumn);
        lists::refresh(&LIST_A, &men, |id| held.contains(&id))
    }

    /// His months with `team` between his fifteenth birthday and the end of the season he
    /// turned 21 in, by `at`. A loan counts for the borrower.
    fn months_at(&self, player: &Player, team: TeamId, at: SimInstant, moves: &BTreeMap<PersonId, Vec<Move>>) -> f64 {
        let born = date(self.born(player));
        let aged = |years: u32| born.checked_add_months(Months::new(12 * years)).expect("a date");
        let last = midnight(i32::from(season_of(crate::calendar::instant(aged(21).and_hms_opt(12, 0, 0).expect("a time")))) + 1, (7, 1));
        let (from, to) = (aged(15), date(at.min(last)));
        let stays = self.stays(player, moves.get(&player.id).map_or(&[], Vec::as_slice));
        let ends = stays.iter().skip(1).map(|&(day, _)| day).chain([NaiveDate::MAX]);
        let here: f64 = stays.iter().zip(ends).filter(|((_, place), _)| *place == Some(Place::Club(team)))
            .map(|((start, _), end)| months((*start).max(from), end.min(to))).sum();
        if player.joined.is_some() || player.origin() != team {
            return here;
        }
        // The career names his opening club only from its first day.
        let opened = date(self.opened());
        here + match player.seeded.as_ref().and_then(|seeded| seeded.trained).and_then(|trained| trained.own) {
            Some(own) => f64::from(own),
            None if self.raised_by_opening_club(player) => months(from, opened.min(to)),
            None => 0.0,
        }
    }

    /// Whether a player of the opening squads came up at the club he opened at, where nobody
    /// has traced it: drawn, among the men raised here.
    fn raised_by_opening_club(&self, player: &Player) -> bool {
        let young = self.age_at(player, self.opened()) < 23.0;
        let division = usize::from(self.division_in(season_of(self.opened()), player.origin())).clamp(1, OWN.len());
        self.raised_here(player)
            && self.rng.stream(SUB_MARKET, player.id.0, 0, permits::OWN).unit(0) < OWN[division - 1][usize::from(!young)]
    }

    fn trained_at(&self, player: &Player, team: TeamId, at: SimInstant, moves: &BTreeMap<PersonId, Vec<Move>>) -> Training {
        if self.months_at(player, team, at, moves) >= lists::TRAINED_MONTHS {
            Training::Club
        } else if self.homegrown(player, at) {
            Training::Country
        } else {
            Training::Neither
        }
    }

    /// List B: born since 1 January of the year 21 before the season's, and two years at the
    /// club since he was 15 (*simplified*: UEFA asks that nothing broke them).
    fn on_list_b(&self, player: &Player, team: TeamId, at: SimInstant, moves: &BTreeMap<PersonId, Vec<Move>>) -> bool {
        self.born_in(player) >= i32::from(season_of(at)) - lists::YOUNG
            && self.months_at(player, team, at, moves) >= lists::YOUNG_MONTHS
    }

    /// UEFA's list of a club in or bound for a league phase, as it stands or as it would go
    /// in today, with each man's place.
    pub(in crate::world) fn europe_list(&self, team: TeamId) -> Result<Option<(EuropeList, BTreeMap<PersonId, EuropePlace>)>, WorldError> {
        if !self.lists_in_europe() {
            return Ok(None);
        }
        let Some(&competition) = self.european_league_clubs(self.now)?.get(&(team.0 as u32)) else { return Ok(None) };
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let [autumn, february] = days(season_of(self.now).into());
        let filed = [february, autumn].into_iter().find(|&day| day <= self.now);
        let list = match filed {
            Some(day) => self.list_of(team, day),
            None => self.list_of(team, self.now),
        };
        let moves = self.moves_by_person();
        let on: BTreeSet<PersonId> = list.iter().map(|man| man.key).collect();
        let mut trained = [0; 3];
        list.iter().filter(|man| state.players[&man.key].team == team).for_each(|man| trained[man.training as usize] += 1);
        let places: BTreeMap<PersonId, EuropePlace> = state.players.values().filter(|p| p.team == team).map(|p| {
            let place = if on.contains(&p.id) { EuropePlace::Listed } else if self.on_list_b(p, team, self.now, &moves) { EuropePlace::Young } else { EuropePlace::Out };
            (p.id, place)
        }).collect();
        let mut squad = [0; 3];
        state.players.values().filter(|p| p.team == team && places[&p.id] != EuropePlace::Young)
            .for_each(|p| squad[self.trained_at(p, team, self.now, &moves) as usize] += 1);
        Ok(Some((EuropeList {
            competition: competition.name(),
            filed,
            due: [autumn, february].into_iter().find(|&day| day > self.now),
            players: trained.iter().sum(),
            trained,
            places: LIST_A.most(squad),
        }, places)))
    }

    /// Whether his club trained him, for the squad list's page.
    pub(in crate::world) fn club_trained(&self, player: &Player, team: TeamId, moves: &BTreeMap<PersonId, Vec<Move>>) -> bool {
        self.months_at(player, team, self.now, moves) >= lists::TRAINED_MONTHS
    }

}

#[cfg(test)]
#[path = "lists_tests.rs"]
mod tests;
