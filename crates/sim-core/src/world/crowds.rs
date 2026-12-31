//! Who came to each match (`crate::crowds`, spec 07 §5.8).
//!
//! Like the awards, a crowd is derived: it follows from the seed, the calendar and the
//! results, nothing is stored and nothing in play reads it. It reads only what was known at
//! kick-off, so once given it never changes: the season's divisions and fixtures, the league
//! results already in, and what each club's gates and results were in earlier seasons.

use std::collections::{BTreeMap, BTreeSet};

use chrono::Datelike;
use serde::Serialize;

use super::{EventKind, ScheduledEvent, SimInstant, World, WorldError, kickoff, season_of};
use crate::crowds::{self, Country, Ground, Run};
use crate::rng::WorldRng;
use crate::{EventId, Fixture, TeamId, hidden, league};

/// Stream keys: how a club's pull wanders from year to year, and what is left over in a match.
const CROWDS: u16 = 0x0760;
const DRIFT: u16 = 1;
const MATCH: u16 = 2;

/// A match's crowd.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Crowd {
    pub event: EventId,
    pub kickoff: SimInstant,
    pub home: TeamId,
    pub away: TeamId,
    pub home_club: String,
    pub away_club: String,
    /// The round, when it is not a league match.
    pub round: Option<&'static str>,
    /// Whether it was on neither club's ground.
    pub neutral: bool,
    pub ground: String,
    pub capacity: u32,
    pub crowd: u32,
    /// The crowd as a share of the capacity.
    pub fill: f64,
    /// Whether the ground's capacity, or the usual gate the crowd is drawn about, is an
    /// estimate and on none of the sources read.
    pub estimated: bool,
}

/// One of a club's gates, for its best and worst.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gate {
    pub event: EventId,
    pub kickoff: SimInstant,
    pub away_club: String,
    pub crowd: u32,
}

/// A club's league gates in a season.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClubCrowds {
    pub team: TeamId,
    pub club: String,
    pub ground: String,
    pub town: String,
    pub capacity: u32,
    pub capacity_estimated: bool,
    /// The average gate it brought into the career, and the division it was drawn in.
    pub usual: u32,
    pub usual_division: u8,
    pub usual_estimated: bool,
    /// League matches at home so far, their mean crowd and that as a share of the capacity.
    pub matches: u32,
    pub average: f64,
    pub fill: f64,
    /// How many of them left no seat.
    pub full: u32,
    pub best: Option<Gate>,
    pub worst: Option<Gate>,
}

/// A division's crowds, the best supported club first.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrowdsView {
    pub season: u16,
    pub division: u8,
    pub division_name: &'static str,
    pub matches: u32,
    pub total: u64,
    pub average: f64,
    /// Seats taken of all there were.
    pub fill: f64,
    pub clubs: Vec<ClubCrowds>,
}

/// A club's season of crowds: its league gates together, and every match at its ground or
/// with it on a neutral one, in order.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClubCrowdsView {
    pub season: u16,
    pub club: ClubCrowds,
    pub matches: Vec<Crowd>,
}

/// What a season's crowds are drawn from, for one season of one world.
pub(super) struct Season<'w> {
    world: &'w World,
    pub(super) country: &'static Country,
    pub(super) grounds: BTreeMap<TeamId, &'static Ground>,
    /// The seats of each this season, new stands with them.
    pub(super) seats: BTreeMap<TeamId, f64>,
    pub(super) divisions: BTreeMap<TeamId, u8>,
    /// How far each club's pull has wandered since the career opened, as a log.
    pub(super) drift: BTreeMap<TeamId, f64>,
    /// The log of the gate each club usually has this season.
    pub(super) size: BTreeMap<TeamId, f64>,
    /// Who visits each club in the league.
    visitors: BTreeMap<TeamId, Vec<TeamId>>,
    derbies: BTreeSet<(TeamId, TeamId)>,
    /// Each club's league results this season, in points as they came in.
    points: BTreeMap<TeamId, Vec<(SimInstant, u32)>>,
    /// The points and matches of its earlier seasons in this division.
    before: BTreeMap<TeamId, (u32, u32)>,
    /// What each club's ticket prices do to the log of demand, under the tickets rule.
    shift: BTreeMap<TeamId, f64>,
}

/// A home club as a visitor's crowd sees it.
#[derive(Clone, Copy, Debug)]
pub(super) struct Host {
    /// The log of the demand for a usual league match, and for a cup tie.
    pub(super) league: f64,
    cup: f64,
    /// The mean log size of its league visitors.
    pub(super) visitor: f64,
}

/// What decides a match's crowd: the log of its demand before what its tickets cost, the
/// share of the ground that can be used, and whether it is on neither club's ground.
pub(super) struct Draw {
    pub(super) demand: f64,
    pub(super) room: f64,
    pub(super) neutral: bool,
}

/// The points each side took.
fn points(home: u8, away: u8) -> [u32; 2] {
    match home.cmp(&away) {
        std::cmp::Ordering::Greater => [3, 0],
        std::cmp::Ordering::Equal => [1, 1],
        std::cmp::Ordering::Less => [0, 3],
    }
}

impl<'w> Season<'w> {
    /// `None` in a world whose grounds nobody lists: the four-club test pack.
    fn of(world: &'w World, season: u16) -> Option<Self> {
        let mut this = Self::unpriced(world, season)?;
        this.shift = world.price_shifts(season);
        Some(this)
    }

    /// The season as it would be had no club changed its ticket prices.
    pub(super) fn unpriced(world: &'w World, season: u16) -> Option<Self> {
        let clubs = &world.matchday.as_ref()?.clubs;
        let grounds: BTreeMap<TeamId, &'static Ground> =
            clubs.keys().filter_map(|&team| Some((team, crowds::grounds().get(&team)?))).collect();
        let country = grounds.values().next()?.country;
        let seasons = world.divisions_by_season();
        let opened = *seasons.keys().next()?;
        let played = seasons.get(&season)?;
        // Below the lowest division played is the pool.
        let pool = played.values().max()? + 1;
        let divisions: BTreeMap<TeamId, u8> =
            clubs.keys().map(|&team| (team, played.get(&team).copied().unwrap_or(pool))).collect();
        let drift: BTreeMap<TeamId, f64> =
            grounds.keys().map(|&team| (team, drift(&world.rng, country, team, opened, season))).collect();
        let seats: BTreeMap<TeamId, f64> = grounds.iter().map(|(&team, ground)| {
            (team, f64::from(ground.capacity + world.facilities.added(team.0 as u32, season)))
        }).collect();
        let size = grounds.iter().map(|(&team, ground)| {
            let gate = usual(ground, divisions[&team]) * libm::exp(drift[&team]);
            (team, libm::log(gate.min(seats[&team])))
        }).collect();
        let mut this = Self {
            world, country, derbies: derbies(world, &grounds), grounds, seats, divisions, drift, size,
            visitors: BTreeMap::new(), points: BTreeMap::new(), before: BTreeMap::new(),
            shift: BTreeMap::new(),
        };
        for event in &world.calendar {
            let (EventKind::Fixture(f), Some(division)) = (event.kind, league::division_of(event.id)) else { continue };
            let of = season_of(event.at);
            if of == season {
                this.visitors.entry(f.home).or_default().push(f.away);
            }
            let Some(result) = world.results.get(&event.id).filter(|_| of <= season) else { continue };
            for (team, won) in [f.home, f.away].into_iter().zip(points(result.score.home, result.score.away)) {
                if of == season {
                    this.points.entry(team).or_default().push((event.at, won));
                } else if this.divisions.get(&team) == Some(&division) {
                    let sum = this.before.entry(team).or_default();
                    *sum = (sum.0 + won, sum.1 + 1);
                }
            }
        }
        Some(this)
    }

    /// Who visits a club in the league. A club in the pool plays no league match here; its
    /// visitors are the others there.
    pub(super) fn visitors_of(&self, team: TeamId) -> Vec<TeamId> {
        let division = self.divisions[&team];
        match self.visitors.get(&team) {
            Some(visitors) => visitors.clone(),
            None => self.divisions.iter().filter(|&(&t, &d)| d == division && t != team).map(|(&t, _)| t).collect(),
        }
    }

    pub(super) fn host(&self, team: TeamId) -> Option<Host> {
        let ground = *self.grounds.get(&team)?;
        let division = self.divisions[&team];
        let visitors = self.visitors_of(team);
        let sizes: Vec<f64> = visitors.iter().filter_map(|t| self.size.get(t).copied()).collect();
        let visitor = sizes.iter().sum::<f64>() / sizes.len().max(1) as f64;
        let effects: Vec<f64> = visitors.iter().map(|&away| self.visit(team, away, visitor)).collect();
        // Its usual gate was drawn in the ground it opened with.
        let (gate, seats) = (usual(ground, division), f64::from(ground.capacity));
        let pull = |gate| crowds::pull(gate, seats, self.country.noise(division), &effects) + self.drift[&team];
        Some(Host { league: pull(gate), cup: pull(gate * crowds::CUP), visitor })
    }

    /// What a visitor adds, against the mean of the league's.
    pub(super) fn visit(&self, home: TeamId, away: TeamId, visitor: f64) -> f64 {
        let size = self.size.get(&away).map_or(0.0, |size| size - visitor);
        self.country.visitor * size + if self.derbies.contains(&(home, away)) { crowds::DERBY } else { 0.0 }
    }

    /// The league results a side had at `at`.
    pub(super) fn run(&self, team: TeamId, at: SimInstant) -> Run {
        let known: Vec<u32> = self.points.get(&team).into_iter().flatten()
            .filter(|(end, _)| *end <= at).map(|&(_, won)| won).collect();
        let last = &known[known.len().saturating_sub(3)..];
        Run {
            matches: known.len() as u32,
            points: known.iter().sum(),
            last: (last.len() as u32, last.iter().sum()),
            before: self.before.get(&team).map(|&(points, matches)| f64::from(points) / f64::from(matches)),
        }
    }

    /// What decides the crowd of a match that has kicked off.
    pub(super) fn draw(&self, event: &ScheduledEvent, host: &Host) -> Option<Draw> {
        let EventKind::Fixture(Fixture { home, away }) = event.kind else { return None };
        let at = kickoff(event.at);
        let noise = self.country.noise(self.divisions[&home])
            * hidden::normal(self.world.rng.stream(CROWDS, event.id.0, 0, MATCH), 0);
        let visit = self.visit(home, away, host.visitor);
        let neutral = self.world.knockout_of(event).is_some_and(|tie| tie.neutral);
        let of_day = || self.country.day(at.to_london().weekday()) + self.run(home, at).effect(self.country);
        let (demand, room) = if neutral {
            let both = libm::exp(self.size[&home]) + self.size.get(&away).map_or(0.0, |&size| libm::exp(size));
            (libm::log(crowds::FINAL * both), crowds::SEGREGATED)
        } else if league::division_of(event.id).is_some() {
            (host.league + visit + of_day(), 1.0)
        } else if crate::europe::Night::of(event.id).is_some() {
            (host.league + crowds::EUROPE + self.run(home, at).effect(self.country), 1.0)
        } else if league::is_cup(event.id) {
            (host.cup + visit + of_day(), 1.0)
        } else {
            (host.league + visit + libm::log(crowds::PLAYOFF), crowds::SEGREGATED)
        };
        Some(Draw { demand: demand + noise, room, neutral })
    }

    /// The crowd of a match that has kicked off.
    fn crowd(&self, event: &ScheduledEvent, host: &Host) -> Option<Crowd> {
        let EventKind::Fixture(Fixture { home, away }) = event.kind else { return None };
        let ground = *self.grounds.get(&home)?;
        // A final in Europe is at a ground of neither's, which this knows nothing of.
        if crate::europe::Night::of(event.id).is_some_and(|night| night.round == crate::europe::Round::Final) {
            return None;
        }
        let at = kickoff(event.at);
        let Draw { demand, room, neutral } = self.draw(event, host)?;
        let (name, seats) = if neutral { self.neutral() } else { (ground.name.clone(), self.seats[&home]) };
        let shift = if neutral { 0.0 } else { self.shift.get(&home).copied().unwrap_or(0.0) };
        let crowd = crowds::crowd(demand + shift, room * seats);
        let club = |team| self.world.matchday.as_ref().map_or(String::new(), |state| state.side(team).map_or_else(String::new, |club| club.name.clone()));
        Some(Crowd {
            event: event.id, kickoff: at, home, away, home_club: club(home), away_club: club(away),
            round: self.world.round_of(event.id), neutral, ground: name, capacity: seats as u32, crowd,
            fill: f64::from(crowd) / seats,
            estimated: ground.guessed.contains(&true)
                || neutral && self.grounds.get(&away).is_some_and(|g| g.guessed.contains(&true)),
        })
    }

    /// Where a final is played: Wembley, or a ground the size of the top division's middle
    /// one, as no other country's calendar names one.
    fn neutral(&self) -> (String, f64) {
        if self.country.pack == "england" {
            return ("Wembley Stadium".into(), f64::from(crowds::WEMBLEY));
        }
        let mut held: Vec<f64> = self.seats.iter()
            .filter(|(team, _)| self.divisions[*team] == 1).map(|(_, &seats)| seats).collect();
        held.sort_unstable_by(f64::total_cmp);
        ("a neutral ground".into(), held.get(held.len() / 2).copied().unwrap_or(1.0))
    }

    /// A club's league gates together.
    fn club(&self, team: TeamId, crowds: &[Crowd]) -> Option<ClubCrowds> {
        let ground = *self.grounds.get(&team)?;
        let league: Vec<&Crowd> = crowds.iter()
            .filter(|c| c.home == team && league::division_of(c.event).is_some()).collect();
        let gate = |c: &&Crowd| Gate { event: c.event, kickoff: c.kickoff, away_club: c.away_club.clone(), crowd: c.crowd };
        let total: u64 = league.iter().map(|c| u64::from(c.crowd)).sum();
        let average = total as f64 / league.len().max(1) as f64;
        Some(ClubCrowds {
            team,
            club: self.world.matchday.as_ref()?.clubs[&team].name.clone(),
            ground: ground.name.clone(),
            town: ground.town.clone(),
            capacity: self.seats[&team] as u32,
            capacity_estimated: ground.guessed[0],
            usual: ground.gate,
            usual_division: ground.division,
            usual_estimated: ground.guessed[1],
            matches: league.len() as u32,
            average,
            fill: average / self.seats[&team],
            full: league.iter().filter(|c| c.crowd >= c.capacity).count() as u32,
            // The first of equals, so the list never depends on what follows.
            best: league.iter().min_by_key(|c| (std::cmp::Reverse(c.crowd), c.kickoff, c.event)).map(gate),
            worst: league.iter().min_by_key(|c| (c.crowd, c.kickoff, c.event)).map(gate),
        })
    }
}

/// The gate a club would usually have in `division`: the one it came with, no more than its
/// ground holds, and what moving between the two divisions does to it.
fn usual(ground: &Ground, division: u8) -> f64 {
    f64::from(ground.gate.min(ground.capacity)) * libm::exp(ground.country.moved(ground.division, division))
}

/// How far a club's pull has wandered by `season`, as a log: nothing in the season the career
/// opened, then a step a year, of which `KEPT` is left the next.
pub(super) fn drift(rng: &WorldRng, country: &Country, team: TeamId, opened: u16, season: u16) -> f64 {
    let step = |year: u16| country.drift * hidden::normal(rng.stream(CROWDS, team.0, u64::from(year), DRIFT), 0);
    (opened + 1..=season).fold(0.0, |held, year| crowds::KEPT * held + step(year))
}

/// The derbies, both ways round: those listed (`league::derbies`), and the two clubs of a
/// town that has two. Reserve sides have none.
fn derbies(world: &World, grounds: &BTreeMap<TeamId, &'static Ground>) -> BTreeSet<(TeamId, TeamId)> {
    let Some(state) = &world.matchday else { return BTreeSet::new() };
    let second = league::first_teams(&state.clubs);
    let mut towns: BTreeMap<&str, Vec<TeamId>> = BTreeMap::new();
    for (&team, ground) in grounds.iter().filter(|(team, _)| !second.contains_key(team)) {
        towns.entry(&ground.town).or_default().push(team);
    }
    let shared = towns.into_values().filter_map(|clubs| <[TeamId; 2]>::try_from(clubs).ok()).map(|[a, b]| (a, b));
    league::derbies(&state.clubs).into_iter().chain(shared).flat_map(|(a, b)| [(a, b), (b, a)]).collect()
}

impl World {
    /// The derbies of a world, each both ways round.
    pub(super) fn derbies(&self) -> BTreeSet<(TeamId, TeamId)> {
        let clubs = self.matchday.iter().flat_map(|state| state.clubs.keys());
        derbies(self, &clubs.filter_map(|&team| Some((team, crowds::grounds().get(&team)?))).collect())
    }

    /// Whether a match has kicked off, so its crowd is in.
    fn kicked_off(&self, event: &ScheduledEvent) -> bool {
        matches!(event.kind, EventKind::Fixture(_))
            && (self.results.contains_key(&event.id) || kickoff(event.at) <= self.now)
    }

    /// How many came to a match; `None` before it kicks off, and in a world whose grounds
    /// are not listed.
    pub fn crowd_of(&self, event: EventId) -> Option<Crowd> {
        let event = self.calendar.iter().find(|e| e.id == event && self.kicked_off(e))?;
        let EventKind::Fixture(Fixture { home, .. }) = event.kind else { return None };
        let season = Season::of(self, season_of(event.at))?;
        season.crowd(event, &season.host(home)?)
    }

    /// The crowds of the season's matches `wanted` picks, in the calendar's order.
    fn crowds_of(&self, season: &Season, year: u16, wanted: impl Fn(EventId, Fixture) -> bool) -> Vec<Crowd> {
        let mut hosts = BTreeMap::new();
        self.calendar.iter().filter(|e| season_of(e.at) == year && self.kicked_off(e)).filter_map(|event| {
            let EventKind::Fixture(fixture) = event.kind else { return None };
            if !wanted(event.id, fixture) {
                return None;
            }
            let host = hosts.entry(fixture.home).or_insert_with(|| season.host(fixture.home));
            season.crowd(event, host.as_ref()?)
        }).collect()
    }

    /// The last season in which a match `wanted` picks has kicked off, or this one.
    fn last_with(&self, wanted: impl Fn(EventId, Fixture) -> bool) -> u16 {
        let last = self.calendar.iter().rev().find(|e| {
            self.kicked_off(e) && matches!(e.kind, EventKind::Fixture(f) if wanted(e.id, f))
        });
        season_of(last.map_or(self.now, |e| e.at))
    }

    fn crowd_season(&self, season: u16) -> Result<Season<'_>, WorldError> {
        Season::of(self, season).ok_or(WorldError::NoCrowds)
    }

    /// A division's crowds in `season`, by the year it starts: the last it played in by
    /// default.
    pub fn crowds(&self, season: Option<u16>, division: u8) -> Result<CrowdsView, WorldError> {
        let wanted = |id, _| league::division_of(id) == Some(division);
        let year = season.unwrap_or_else(|| self.last_with(wanted));
        let season = self.crowd_season(year)?;
        let crowds = self.crowds_of(&season, year, wanted);
        let mut clubs: Vec<ClubCrowds> = season.divisions.iter()
            .filter(|&(team, &d)| d == division && season.visitors.contains_key(team))
            .filter_map(|(&team, _)| season.club(team, &crowds)).collect();
        clubs.sort_by(|a, b| b.average.total_cmp(&a.average).then(a.team.cmp(&b.team)));
        let total: u64 = crowds.iter().map(|c| u64::from(c.crowd)).sum();
        let seats: u64 = crowds.iter().map(|c| u64::from(c.capacity)).sum();
        Ok(CrowdsView {
            season: year,
            division,
            division_name: self.division_name(division),
            matches: crowds.len() as u32,
            total,
            average: total as f64 / crowds.len().max(1) as f64,
            fill: total as f64 / seats.max(1) as f64,
            clubs,
        })
    }

    /// The crowds of `club` (a code; the managed club by default) in `season`, the last it
    /// played in by default.
    pub fn club_crowds(&self, club: Option<&str>, season: Option<u16>) -> Result<ClubCrowdsView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let team = match club {
            None => state.managed_at(self.now).unwrap_or(state.managed),
            Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))
                .ok_or_else(|| WorldError::UnknownClub(code.to_string()))?
                .id,
        };
        self.crowds_at(team, season)
    }

    fn crowds_at(&self, team: TeamId, season: Option<u16>) -> Result<ClubCrowdsView, WorldError> {
        let wanted = |_, f: Fixture| f.home == team || f.away == team;
        let year = season.unwrap_or_else(|| self.last_with(wanted));
        let season = self.crowd_season(year)?;
        let mut matches = self.crowds_of(&season, year, wanted);
        matches.retain(|c| c.home == team || c.neutral);
        let club = season.club(team, &matches).ok_or(WorldError::NoCrowds)?;
        Ok(ClubCrowdsView { season: year, club, matches })
    }
}

#[cfg(test)]
mod tests;
