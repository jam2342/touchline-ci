//! What a career set out to do, judged from what has happened (`crate::challenge`). It is
//! derived on every read; only the rule itself is saved.

use serde::Serialize;

use super::{EventKind, World, WorldError, abroad::ABROAD, season_of};
use crate::challenge::{self, Facts, Kind, Outcome, Why, Year};
use crate::{Decision, RulePayload, SimInstant, TeamId, league};

/// The case the made-up orders are filed under.
const CASE: u32 = 9_001;

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChallengeView {
    pub kind: Kind,
    pub team: TeamId,
    pub club: String,
    pub code: String,
    /// The division the club opened in.
    pub opened: u8,
    pub opened_name: &'static str,
    /// How many seasons there are, and which of them this is, or the last it ran to.
    pub seasons: u16,
    pub season: u16,
    /// The last day of the last of them.
    pub until: String,
    pub outcome: Outcome,
    /// The day it was settled.
    pub at: Option<String>,
    pub why: Option<Why>,
    /// Where the club is in its table now, of how many.
    pub place: Option<(usize, usize)>,
    pub division_name: Option<&'static str>,
}

impl World {
    /// What the career set out to do.
    pub fn challenge_rule(&self) -> Option<Kind> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Challenge { kind, .. } => Some(kind),
            _ => None,
        })
    }

    /// Set a new career its challenge, once everything else about it is chosen.
    pub fn enable_challenge(&mut self, kind: Kind) -> Result<(), WorldError> {
        let team = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.managed;
        let refuse = |what| Err(WorldError::Challenge(what));
        let divisions = self.divisions_by_season();
        let first = divisions.values().next();
        let opened = first.and_then(|clubs| clubs.get(&team)).copied().unwrap_or(1);
        let levels = first.and_then(|clubs| clubs.values().max()).copied().unwrap_or(1);
        if levels == 1 && matches!(kind, Kind::Adrift | Kind::Homegrown) {
            return refuse("a country with more than one division to go down through");
        }
        if opened == 1 && matches!(kind, Kind::Climb | Kind::Cup) {
            return refuse("a club below the top division");
        }
        if kind == Kind::Cup && self.cup_kinds().iter().all(Option::is_none) {
            return refuse("a country's cup");
        }
        if kind == Kind::Thrift && self.market_rule().is_none() {
            return refuse("a transfer market");
        }
        self.enable_rule(RulePayload::Challenge { model: challenge::MODEL, kind })?;
        if let Some(order) = kind.order() {
            // It was appealed before he came, and stands. He could have it lifted otherwise.
            let hour = |k: i64| SimInstant::from_seconds(self.now.seconds() + 86_400 + k * 3_600);
            let course = [Decision::Upheld, order, Decision::Appeal, Decision::Affirm];
            self.install_cases((0..).zip(course).map(|(k, decision)| (hour(k), CASE, team, decision)).collect())?;
        }
        Ok(())
    }

    /// The club's finished seasons since the career began.
    fn challenge_years(&self, team: TeamId) -> Result<Vec<Year>, WorldError> {
        let divisions = self.divisions_by_season();
        let sections = self.sections();
        let games = self.finished();
        let ends = self.calendar.iter().filter(|e| e.kind == EventKind::SeasonEnd).map(|e| e.at);
        let mut years = Vec::new();
        for ends in ends {
            let season = season_of(ends) - 1;
            if !self.season_over(season) {
                break;
            }
            let clubs = match divisions.get(&(season + 1)) {
                Some(next) => next.clone(),
                // The summer is still to come, and what it will bring is settled.
                None => match self.next_divisions() {
                    Ok(next) => (1..).zip(next.tiers).flat_map(|(tier, clubs)| clubs.into_iter().map(move |c| (c, tier))).collect(),
                    Err(_) => divisions.get(&season).cloned().unwrap_or_default(),
                },
            };
            let below = clubs.values().max().map_or(1, |&lowest| lowest + 1);
            let first = match sections.get(&season).and_then(|s| s.iter().find(|(_, clubs)| clubs.contains(&team))) {
                Some((&section, clubs)) => self.table_of(&games, season, section, clubs)?[0].team == team,
                None => false,
            };
            years.push(Year { ends, first, next: clubs.get(&team).copied().unwrap_or(below) });
        }
        Ok(years)
    }

    /// The first fee paid while he had `team`, for a man bought or borrowed.
    fn first_fee(&self, team: TeamId, his: &dyn Fn(SimInstant) -> bool) -> Result<Option<(SimInstant, Why)>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(books) = self.books() else { return Ok(None) };
        let arrivals = state.players.values().filter_map(|p| Some((p.id, p.joined?.at, ABROAD, p.origin())));
        let mut moves: Vec<_> = state.moves.iter().map(|m| (m.person, m.at, m.from, m.to)).chain(arrivals)
            .filter(|&(_, at, _, to)| to == team && at <= self.now && his(at)).collect();
        moves.sort_by_key(|&(person, at, ..)| (at, person));
        Ok(moves.into_iter().find_map(|(person, at, ..)| {
            let day = at.to_london().date();
            let bought = books.deal(&format!("transfer/{}/{day}", person.0)).and_then(|deal| deal.fee().ok());
            let lent = books.lent_on(person.0, day).filter(|loan| loan.from == day).and_then(|loan| Some(loan.fee.as_ref()?.amount));
            let fee = bought.or(lent)?.pence();
            (fee > 0).then(|| (at, Why::Fee { player: state.players[&person].name.clone(), pounds: fee / 100 }))
        }))
    }

    /// The day `team` played in the country's cups with `left` ties or fewer still in the
    /// round, 1 for a final, in a season it spent below the top division, and the cup's name.
    fn cup_run(&self, team: TeamId, left: usize) -> Option<(SimInstant, Why)> {
        let divisions = self.divisions_by_season();
        let below = |season: u16| divisions.get(&season).and_then(|clubs| clubs.get(&team)).is_some_and(|&d| d > 1);
        let cups = self.cup_kinds();
        self.finished().into_iter().filter(|game| [game.fixture.home, game.fixture.away].contains(&team) && below(game.season))
            .find_map(|game| {
                let name = cups.iter().flatten().find(|(kind, _)| *kind == game.kind)?.1;
                let ties = match league::cup_stage(game.id) {
                    Some((round, _)) => 32 >> round,
                    None => usize::from(self.cup_round(game.id)?.1.left),
                };
                (ties <= left).then(|| (game.at, Why::Cup { name: name.into() }))
            })
    }

    /// What `kind` is judged on for a club, over the days its manager is `his`.
    fn challenge_facts(&self, kind: Kind, team: TeamId, his: &dyn Fn(SimInstant) -> bool) -> Result<Facts, WorldError> {
        let cup = if kind == Kind::Cup { self.cup_run(team, 2) } else { None };
        let divisions = self.divisions_by_season();
        Ok(Facts {
            opened: divisions.values().next().and_then(|clubs| clubs.get(&team)).copied().unwrap_or(1),
            years: self.challenge_years(team)?,
            left: None,
            fee: if kind == Kind::Thrift { self.first_fee(team, his)? } else { None },
            cup,
        })
    }

    /// How the career's challenge stands, if it took one.
    pub fn challenge(&self) -> Result<Option<ChallengeView>, WorldError> {
        let Some(kind) = self.challenge_rule() else { return Ok(None) };
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let team = state.managed;
        let first = *self.divisions_by_season().first_key_value().ok_or(WorldError::NoMatchday)?.0;
        let facts = Facts {
            left: state.spells.iter().find(|&&(at, club)| at <= self.now && club != Some(team)).map(|&(at, _)| at),
            ..self.challenge_facts(kind, team, &|at| state.managed_at(at) == Some(team))?
        };
        let settled = challenge::judge(kind, &facts);
        let day = |at: SimInstant| at.to_london().date().to_string();
        // The season's last moment is midnight at the start of 1 July.
        let shown = |at: SimInstant| day(SimInstant::from_seconds(at.seconds() - 1));
        let on = settled.as_ref().map_or(self.now, |&(at, ..)| SimInstant::from_seconds(at.seconds() - 1));
        let season = (season_of(on).saturating_sub(first) + 1).clamp(1, kind.seasons());
        let sections = self.sections();
        let now = sections.last_key_value().and_then(|(&season, sections)| {
            sections.iter().find(|(_, clubs)| clubs.contains(&team)).map(|(&section, clubs)| (season, section, clubs))
        });
        let place = match now {
            Some((season, section, clubs)) => {
                let table = self.table_of(&self.finished(), season, section, clubs)?;
                table.iter().position(|row| row.team == team).map(|k| (k + 1, table.len()))
            }
            None => None,
        };
        Ok(Some(ChallengeView {
            kind,
            team,
            club: self.known_as(team),
            code: state.clubs.get(&team).map_or_else(String::new, |club| club.code.clone()),
            opened: facts.opened,
            opened_name: self.division_name(facts.opened),
            seasons: kind.seasons(),
            season,
            until: format!("{}-06-30", first + kind.seasons()),
            outcome: settled.as_ref().map_or(Outcome::Open, |&(_, outcome, _)| outcome),
            at: settled.as_ref().map(|&(at, ..)| shown(at)),
            why: settled.map(|(.., why)| why),
            place,
            division_name: now.map(|(_, (division, _), _)| self.division_name(division)),
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{Until, WorkerCount};

    /// A career with everything on, as the desktop's are, on the assistant's trades.
    fn whole(pack: &str, seed: u64, team: TeamId) -> World {
        let mut world = crate::world::market::tests::career_in(pack, seed, team);
        world.set_market_assistant(true).unwrap();
        world.enable_scouting().unwrap();
        world.enable_staff().unwrap();
        world.enable_youth().unwrap();
        world.enable_ideas().unwrap();
        world.enable_facilities().unwrap();
        world.enable_cups().unwrap();
        world.enable_europe().unwrap();
        world.enable_board(crate::board::CUPS_MODEL).unwrap();
        world
    }

    /// A division's clubs on the opening day, the strongest first by their best fourteen.
    fn ranked(world: &World, division: u8) -> Vec<TeamId> {
        let mut levels: BTreeMap<TeamId, Vec<u8>> = BTreeMap::new();
        for p in world.matchday().unwrap().players.values() {
            levels.entry(p.team).or_default().push(p.ability);
        }
        let of = |team: TeamId| {
            let mut all = levels[&team].clone();
            all.sort_unstable_by(|a, b| b.cmp(a));
            all.iter().take(14).map(|&a| u32::from(a)).sum::<u32>()
        };
        let divisions = world.divisions_by_season();
        let mut clubs: Vec<TeamId> = divisions.values().next().unwrap().iter().filter(|&(_, &d)| d == division).map(|(&t, _)| t).collect();
        clubs.sort_by_key(|&team| (std::cmp::Reverse(of(team)), team));
        clubs
    }

    /// How hard each challenge is, from what the clubs' own managers do. With no `KIND`, one
    /// career of `SEASONS` (5) from `SEED` in `PACK` says for each quarter of each division,
    /// the strongest first, how many of its clubs would have done each. With `KIND`, that
    /// challenge is played by the assistant at the `CLUB`th strongest club of `DIVISION`.
    #[test]
    #[ignore = "diagnostic: cargo test -p sim-core --release diag_challenges -- --ignored --nocapture"]
    fn diag_challenges() {
        let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        let pack = std::env::var("PACK").unwrap_or_else(|_| "england-3".into());
        let seed = env("SEED", 1);
        let some = crate::league_clubs(&pack).unwrap()[0].id;
        let opening = whole(&pack, seed, some);
        let play = |world: &mut World, season: u64| {
            if season > 0 {
                world.advance(Until::FullTime, WorkerCount::all()).unwrap();
            }
            crate::calibration::play_out(world, WorkerCount::all()).unwrap();
        };
        if let Ok(kind) = std::env::var("KIND") {
            let kind: Kind = kind.parse().unwrap();
            let clubs = ranked(&opening, env("DIVISION", 1) as u8);
            for club in std::env::var("CLUB").unwrap_or("10".into()).split(',') {
                let mut world = whole(&pack, seed, clubs[club.parse::<usize>().unwrap() - 1]);
                world.enable_challenge(kind).unwrap();
                for season in 0..u64::from(kind.seasons()) {
                    play(&mut world, season);
                    let view = world.challenge().unwrap().unwrap();
                    println!("{pack} seed {seed} {} club {club} {}: season {} {:?} {:?} {:?} {:?}", kind.name(), view.code, season + 1,
                        view.outcome, view.why, view.division_name, view.place);
                    if view.outcome != Outcome::Open {
                        break;
                    }
                }
            }
            return;
        }
        let mut world = opening;
        let levels = *world.divisions_by_season().values().next().unwrap().values().max().unwrap();
        let clubs: Vec<Vec<TeamId>> = (1..=levels).map(|d| ranked(&world, d)).collect();
        let mut down = BTreeMap::new();
        for season in 0..env("SEASONS", 5) {
            play(&mut world, season);
            if season == 0 {
                // Who would have stayed up with twelve points fewer: whoever still has more
                // than the best of those who went down.
                for (division, teams) in (1..).zip(&clubs) {
                    let gone: Vec<TeamId> = teams.iter().copied().filter(|&t| world.challenge_years(t).unwrap()[0].next > division).collect();
                    let points: BTreeMap<TeamId, i32> = world.division_table(division).unwrap().iter().map(|r| (r.team, r.points.into())).collect();
                    let bar = gone.iter().map(|t| points[t]).max().unwrap_or(0);
                    for t in teams {
                        down.insert(*t, !gone.contains(t) && points[t] - 12 > bar);
                    }
                }
            }
        }
        for (division, teams) in (1_u8..).zip(&clubs) {
            for (quarter, some) in (1..).zip(teams.chunks(teams.len().div_ceil(4))) {
                let done = |kind: Kind| some.iter().filter(|&&team| {
                    let facts = world.challenge_facts(kind, team, &|_| true).unwrap();
                    challenge::judge(kind, &facts).is_some_and(|(_, outcome, _)| outcome == Outcome::Won)
                }).count();
                let twelve = some.iter().filter(|t| down[t]).count();
                let runs = [8, 4, 2, 1].map(|left| some.iter().filter(|&&team| world.cup_run(team, left).is_some()).count());
                let below = |kind| if division > 1 { done(kind).to_string() } else { "-".into() };
                println!("ROW {pack} {seed} {division} {quarter} of {}: adrift {twelve} climb {} thrift {}, last sixteen, eight, four and two of a cup {runs:?}",
                    some.len(), below(Kind::Climb), done(Kind::Thrift));
            }
        }
    }
}
