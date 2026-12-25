//! What each club makes of the others' players, in careers with the scouting rule
//! (`crate::scouting`, `planning/m5-scouting-plan.md`).
//!
//! A player's true level is read here and nowhere else in the market: every reading comes
//! back with its reader's bias and error in it. Nothing is stored. The public's error is a
//! draw of the world's, a club's look at a player is a draw for the window, and what the
//! manager's scouts saw follows from his orders and the matches played.

use std::collections::BTreeMap;

use serde::Serialize;

use super::abroad::ABROAD;
use super::market::window;
use super::wages::Standings;
use super::{SimInstant, World, WorldError};
use crate::condition::History;
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::scouting::{self, Peak, Reading, SUB_SCOUT, Scout, Task, View};
use crate::{PersonId, Player, Position, RuleId, TeamId, market};

const DAY: f64 = 86_400.0;
/// The ages whose usual level is worked out one by one: 17 and under to 34 and over.
const AGES: std::ops::RangeInclusive<i32> = 17..=34;

/// What there is to know at one moment.
pub(super) struct Lens {
    at: SimInstant,
    divisions: BTreeMap<TeamId, u8>,
    standings: std::sync::Arc<Standings>,
    /// The clubs by level, best first (`foreign_like`).
    ranked: Vec<TeamId>,
    departments: BTreeMap<TeamId, Vec<Scout>>,
    /// How far players of each of `AGES` stand from their club's level, mean and spread,
    /// over every squad as its own staff see it.
    usual: Vec<(f64, f64)>,
}

/// The mean and spread of the gaps of players within a year and a half of each of `AGES`,
/// or of all of them where there are too few.
fn usual_gaps(players: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let of = |gaps: Vec<f64>| {
        let n = gaps.len().max(1) as f64;
        let mean = gaps.iter().sum::<f64>() / n;
        (mean, (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / n).sqrt().max(0.5))
    };
    let all = of(players.iter().map(|(_, gap)| *gap).collect());
    let clamped = |age: f64| age.clamp(f64::from(*AGES.start()), f64::from(*AGES.end()));
    AGES.map(|age| {
        let near: Vec<f64> = players.iter().filter(|(his, _)| (clamped(*his) - f64::from(age)).abs() < 1.5).map(|(_, gap)| *gap).collect();
        if near.len() < 20 { all } else { of(near) }
    }).collect()
}

impl World {
    /// The scouting rule: when it took effect, and its model.
    pub fn scouting_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Scouting { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Hide the other clubs' players from the start of a new career: they are known by what
    /// the public and each club's scouts have seen. It needs a transfer market.
    pub fn enable_scouting(&mut self) -> Result<(), WorldError> {
        if self.scouting_rule().is_some() {
            return Ok(());
        }
        if self.market_rule().is_none() {
            return Err(WorldError::Finance("scouting needs a transfer market (--transfers)".into()));
        }
        if !self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played.is_empty() {
            return Err(WorldError::Finance("scouting can only be switched on for a new career".into()));
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Scouting { model: scouting::MODEL },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// How the clubs see one another's players at `at`; `None` without the rule.
    pub(super) fn lens(&self, at: SimInstant) -> Option<Lens> {
        self.lens_on(at, |player| player.team)
    }

    /// The same with each player at the club `team` gives, for a day gone by.
    pub(super) fn lens_on(&self, at: SimInstant, team: impl Fn(&Player) -> TeamId) -> Option<Lens> {
        self.scouting_rule()?;
        let standings = self.standings(at)?;
        let divisions = self.divisions_by_season().range(..=super::season_of(at)).next_back()
            .map(|(_, divisions)| divisions.clone()).unwrap_or_default();
        let order = standings.opened();
        let last = order.len().saturating_sub(1).max(1) as f64;
        let departments = order.iter().enumerate().map(|(k, &team)| {
            let rank = k as f64 / last;
            (team, (1..=scouting::heads(rank)).map(|n| Scout::draw(&self.rng, team, n, rank)).collect())
        }).collect();
        let ranked = standings.ranked(self.matchday.as_ref()?.clubs.keys().copied());
        let players: Vec<(f64, f64)> = self.matchday.as_ref()?.players.values().map(|p| (p, team(p)))
            .filter(|(_, club)| *club != TeamId::NONE)
            .map(|(p, club)| (self.age_at(p, at), f64::from(self.estimate_at(p, at)) - standings.level(club)))
            .collect();
        Some(Lens { at, divisions, standings, ranked, departments, usual: usual_gaps(&players) })
    }

    /// What is usual for a player like him at his club.
    fn usual_level(&self, lens: &Lens, player: &Player, age: f64) -> Reading {
        if player.team == ABROAD {
            // Drawn about a club here of the same size (`foreign_lots`), which the public
            // knows him by.
            let home = lens.standings.level(self.foreign_like(player.id, &lens.ranked));
            return Reading::new(home + market::FOREIGN_LEVEL.0, market::FOREIGN_LEVEL.1);
        }
        let (gap, sd) = lens.usual[(age.round() as i32).clamp(*AGES.start(), *AGES.end()) as usize - *AGES.start() as usize];
        Reading::new(lens.standings.level(player.team) + gap, sd)
    }

    /// What the public makes of him.
    fn public_reading(&self, lens: &Lens, history: &History, player: &Player, age: f64) -> Reading {
        let since = |then: SimInstant| (lens.at.seconds() - then.seconds()) as f64 / DAY;
        let abroad = player.team == ABROAD;
        let division = (!abroad).then(|| lens.divisions.get(&player.team).copied().unwrap_or(4));
        // Known from the opening day, or from the day he came.
        let start = player.joined.map_or_else(|| self.scouting_rule().expect("a lens").0, |j| j.at);
        let days = if abroad { 0.0 } else { since(start).max(0.0) };
        let matches = history.appearances(player.id).iter().rev()
            .filter(|(kickoff, _)| *kickoff < lens.at)
            .map(|&(kickoff, minutes)| (since(kickoff), f64::from(minutes)))
            .take_while(|(ago, _)| *ago < 6.0 * 365.25);
        let info = scouting::public_info(division, age - days / 365.25, days, matches);
        let error = crate::hidden::normal(self.rng.stream(SUB_SCOUT, player.id.0, 0, scouting::PUBLIC), 0);
        Reading { value: f64::from(player.ability) + error / info.sqrt(), info }
    }

    /// The public's view of a player: what sets the usual fee for him.
    pub(super) fn public_view(&self, lens: &Lens, history: &History, player: &Player) -> View {
        let age = self.age_at(player, lens.at);
        scouting::view([self.usual_level(lens, player, age), self.public_reading(lens, history, player, age)]).expect("two readings")
    }

    /// `club`'s own view of another club's player in the window of the lens: the public's
    /// and that of the two of its scouts who know his kind best, three matches each.
    pub(super) fn club_view(&self, lens: &Lens, public: View, player: &Player, club: TeamId) -> View {
        let window = window(lens.at);
        let scouts = lens.departments.get(&club).map_or(&[][..], Vec::as_slice);
        let looks = scouting::asked(scouts, player.position).filter_map(|scout| {
            let info = scouting::LOOKS * scout.info(player.position, scouting::FOLLOWED, 90.0);
            let seen = scout.read(&self.rng, player.id, player.position, f64::from(player.ability), info, (scouting::LOOK, window), 0);
            scouting::together([seen], scout.bias_sd(player.position))
        });
        scouting::view(std::iter::once(Reading::new(public.mean, public.sd)).chain(looks)).expect("a reading")
    }
}

/// How far back a scout's notes still count, and the least he must see of a player to have
/// a view of him.
const NOTES: i64 = 3 * 365 * DAY as i64;
const GLIMPSE: u8 = 15;
const WEEK: i64 = 7 * DAY as i64;

/// The other clubs' players through the manager's eyes: under the scouting rule, the
/// public's view and what his own scouts have seen.
pub(super) struct Eyes {
    club: TeamId,
    lens: Lens,
    history: std::sync::Arc<History>,
    sights: BTreeMap<PersonId, Vec<Sight>>,
}

/// One match one of the manager's scouts watched, and whom he went to see.
#[derive(Clone, Debug)]
struct Trip {
    scout: Scout,
    kickoff: SimInstant,
    /// Whose players he watched: one or both sides.
    sides: Vec<TeamId>,
    /// The one player he came for.
    target: Option<PersonId>,
}

/// What one scout made of one player in one match: of his level, then of each part of his
/// game.
pub(super) struct Sight {
    scout: Scout,
    kickoff: SimInstant,
    readings: Vec<Reading>,
}

/// One of the manager's scouts, and what he is doing.
#[derive(Clone, Debug, Serialize)]
pub struct ScoutRow {
    pub scout: Scout,
    pub name: String,
    /// His orders, or none: he goes to a match a week in `cover`.
    pub task: Option<Task>,
    /// Matches watched on those orders.
    pub watched: usize,
    pub cover: u8,
}

/// What the manager knows of a player.
#[derive(Clone, Debug, Serialize)]
pub struct ScoutReport {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    pub position: Position,
    pub place: String,
    pub age: f64,
    /// What the public makes of him, and what the club does.
    pub public: View,
    pub level: View,
    /// His best level still to come, if he plays every week.
    pub peak: Peak,
    /// Each part of his game, in `scouting::skills`' order.
    pub skills: Vec<(&'static str, View)>,
    /// What each scout who has watched him makes of his level, and in how many matches.
    pub scouts: Vec<ScoutOpinion>,
    /// Who sees him differently: two readers, what they differ about, what each makes of
    /// it, and how many standard errors apart they are (`scouting::apart`).
    pub differ: Vec<Difference>,
    /// The scout whose next matches would tell the most, if any would tell much.
    pub next: Option<NextLook>,
}

/// Two readers who do not agree about a player.
#[derive(Clone, Debug, Serialize)]
pub struct Difference {
    pub who: [String; 2],
    pub about: &'static str,
    pub say: [View; 2],
    pub apart: f64,
}

/// What a scout would add by watching a player three times.
#[derive(Clone, Debug, Serialize)]
pub struct NextLook {
    pub number: u8,
    pub name: String,
    /// The error of the club's view afterwards, against `level.sd` now.
    pub sd: f64,
}

/// A player on the manager's shortlist, or one a scout puts forward.
#[derive(Clone, Debug, Serialize)]
pub struct Prospect {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    pub position: Position,
    pub place: String,
    pub age: f64,
    pub level: View,
    pub peak: Peak,
    /// The chance that he is good enough to start here now, and that he ever will be.
    pub starts: f64,
    pub becomes: f64,
    /// What men like him usually go for, his wage, and when his contract ends.
    pub usual: u64,
    pub weekly: u32,
    pub until: String,
    /// The scout who has seen most of him, the matches he saw and the last of them.
    pub scout: Option<ScoutOpinion>,
}

/// A scout puts forward players he has seen in the last ninety days, five at most, who have
/// this chance of being good enough.
const RECENT: i64 = 90 * DAY as i64;
const FIVE: usize = 5;
const WORTH_A_WORD: f64 = 0.25;
/// Up to this age what he may become counts for half.
const PROSPECT: f64 = 21.0;

#[derive(Clone, Debug, Serialize)]
pub struct ScoutOpinion {
    pub number: u8,
    pub name: String,
    pub matches: usize,
    pub last: SimInstant,
    pub level: View,
}

impl World {
    /// `team`'s manager's eyes at `at`, with the scouting rule.
    pub(super) fn eyes(&self, team: TeamId, at: SimInstant) -> Option<Eyes> {
        let (lens, history) = (self.lens(at)?, self.history());
        let sights = self.sights(&lens, &history, team);
        Some(Eyes { club: team, lens, history, sights })
    }

    /// What the public and the manager make of a player at another club.
    pub(super) fn through(&self, eyes: &Eyes, player: &Player) -> (View, View) {
        let public = self.public_view(&eyes.lens, &eyes.history, player);
        let seen = eyes.sights.get(&player.id).map_or(&[][..], Vec::as_slice);
        (public, self.manager_view(&eyes.lens, public, player, seen))
    }

    /// The manager's eyes now, for the lists of other clubs' players; `None` without the
    /// rule or a club.
    pub(super) fn onlooker(&self) -> Option<Eyes> {
        self.scouting_rule()?;
        self.eyes(self.managed_now().ok()?, self.now)
    }

    /// The level a list shows the manager for a player whose own staff say `exact`. Free
    /// agents come on trial, so every club knows them as its own.
    pub(super) fn shown(&self, eyes: Option<&Eyes>, player: &Player, exact: u8) -> u8 {
        match eyes {
            Some(eyes) if player.team != eyes.club && player.team != TeamId::NONE => {
                self.through(eyes, player).1.mean.round().clamp(1.0, 20.0) as u8
            }
            _ => exact,
        }
    }

    fn scouting_now(&self) -> Result<(TeamId, Lens), WorldError> {
        let team = self.managed_now()?;
        let lens = self.lens(self.now).ok_or_else(|| {
            WorldError::InvalidOffer("this career has no scouting (new ... --transfers --scouting)".into())
        })?;
        Ok((team, lens))
    }

    /// The last Monday up to now: the scouts have filed on every match before it.
    fn filed(&self) -> SimInstant {
        super::develop::monday(super::develop::monday_index(self.now))
    }

    /// The divisions with fixtures, for scouts without orders.
    fn played_divisions(lens: &Lens) -> u8 {
        lens.divisions.values().copied().max().unwrap_or(1)
    }

    /// The division a scout covers when he has no orders: they share them out.
    fn cover(lens: &Lens, scout: &Scout) -> u8 {
        (scout.number - 1) % Self::played_divisions(lens) + 1
    }

    /// Every match the scouts of `team` have watched for this manager, newest orders
    /// standing, up to `until`. It follows from his orders and the matches played, so a
    /// reload gives the same trips.
    fn trips(&self, lens: &Lens, history: &History, team: TeamId, until: SimInstant) -> Vec<Trip> {
        let state = self.matchday.as_ref().expect("a career");
        let start = self.scouting_rule().expect("a lens").0
            .max(state.spell_start(self.now))
            .max(SimInstant::from_seconds(self.now.seconds() - NOTES));
        let mut trips = Vec::new();
        // The league matches of each week, by division, for those on general duty.
        let mut weeks: BTreeMap<(i64, u8), Vec<(SimInstant, [TeamId; 2])>> = BTreeMap::new();
        for event in &self.calendar {
            let super::EventKind::Fixture(f) = event.kind else { continue };
            let kickoff = super::kickoff(event.at);
            if kickoff < start || kickoff >= until || !state.played.contains_key(&event.id) || f.home == team || f.away == team {
                continue;
            }
            if let Some(division) = crate::league::division_of(event.id) {
                weeks.entry((super::develop::monday_index(kickoff), division)).or_default().push((kickoff, [f.home, f.away]));
            }
        }
        for scout in lens.departments.get(&team).into_iter().flatten() {
            let orders: Vec<_> = state.scouting.orders.iter().filter(|o| o.scout == scout.number && o.at >= start).collect();
            // On general duty before his first orders, and after each set is done.
            let mut free = start;
            for (k, order) in orders.iter().enumerate() {
                let end = orders.get(k + 1).map_or(until, |next| next.at).min(until);
                self.on_duty(&weeks, scout, Self::cover(lens, scout), free, order.at, &mut trips);
                free = end;
                match order.task {
                    Task::Division { division } => self.on_duty(&weeks, scout, division, order.at, end, &mut trips),
                    Task::Player { matches, .. } | Task::Club { matches, .. } => {
                        let seen = self.followed(history, order.task, order.at, end);
                        if seen.len() == usize::from(matches) {
                            free = seen.last().map_or(order.at, |(kickoff, _)| *kickoff);
                            // The rest of the time to his next orders.
                            self.on_duty(&weeks, scout, Self::cover(lens, scout), free, end, &mut trips);
                            free = end;
                        }
                        let target = if let Task::Player { person, .. } = order.task { Some(person) } else { None };
                        trips.extend(seen.into_iter().map(|(kickoff, side)| Trip { scout: *scout, kickoff, sides: vec![side], target }));
                    }
                }
            }
            self.on_duty(&weeks, scout, Self::cover(lens, scout), free, until, &mut trips);
        }
        trips
    }

    /// The matches an order to follow a player or a club has come to between two moments.
    fn followed(&self, history: &History, task: Task, from: SimInstant, until: SimInstant) -> Vec<(SimInstant, TeamId)> {
        let state = self.matchday.as_ref().expect("a career");
        let ours = |kickoff, side| state.managed_at(kickoff) == Some(side);
        match task {
            Task::Club { team, matches } => history.kickoffs(team, from, until)
                .filter(|&kickoff| !ours(kickoff, team))
                .take(matches.into()).map(|kickoff| (kickoff, team)).collect(),
            Task::Player { person, matches } => {
                let mut clubs: Vec<TeamId> = state.moves.iter().filter(|m| m.person == person).flat_map(|m| [m.from, m.to]).collect();
                clubs.extend(state.players.get(&person).map(|p| p.team));
                clubs.sort_unstable();
                clubs.dedup();
                let mut seen: Vec<(SimInstant, TeamId)> = clubs.into_iter()
                    .flat_map(|club| history.kickoffs(club, from, until).map(move |kickoff| (kickoff, club)))
                    .filter(|&(kickoff, club)| state.team_at(person, kickoff) == club && !ours(kickoff, club))
                    .collect();
                seen.sort_unstable();
                seen.truncate(matches.into());
                seen
            }
            Task::Division { .. } => Vec::new(),
        }
    }

    /// A match a week in one division, for a scout with nobody in particular to watch.
    #[allow(clippy::too_many_arguments)]
    fn on_duty(&self, weeks: &BTreeMap<(i64, u8), Vec<(SimInstant, [TeamId; 2])>>, scout: &Scout, division: u8,
        from: SimInstant, until: SimInstant, trips: &mut Vec<Trip>) {
        if from >= until {
            return;
        }
        for week in super::develop::monday_index(from)..=super::develop::monday_index(until) {
            let Some(matches) = weeks.get(&(week, division)) else { continue };
            // Drawn from the whole week, so new orders in it change nothing already seen.
            let pick = self.rng.stream(SUB_SCOUT, scout.club.0 << 8 | u64::from(scout.number), week as u64, scouting::ROUND).below(0, matches.len());
            let (kickoff, sides) = matches[pick];
            if kickoff > from && kickoff < until {
                trips.push(Trip { scout: *scout, kickoff, sides: sides.to_vec(), target: None });
            }
        }
    }

    /// Everything the manager's scouts have seen of the other clubs' players.
    pub(super) fn sights(&self, lens: &Lens, history: &History, team: TeamId) -> BTreeMap<PersonId, Vec<Sight>> {
        let state = self.matchday.as_ref().expect("a career");
        let mut sights: BTreeMap<PersonId, Vec<Sight>> = BTreeMap::new();
        for trip in self.trips(lens, history, team, self.filed()) {
            let scout = trip.scout;
            let mut watched: Vec<(&Player, u8)> = trip.sides.iter()
                .filter_map(|&side| history.lineup(trip.kickoff, side))
                .flat_map(|(_, lineup)| lineup)
                .filter(|(_, minutes)| *minutes >= GLIMPSE)
                .filter_map(|(id, minutes)| Some((state.players.get(id)?, *minutes)))
                .filter(|(p, _)| trip.target.map_or(p.position == scout.kind, |person| p.id == person))
                .collect();
            watched.sort_by_key(|(p, _)| p.id);
            let attention = (scouting::SHARED / watched.len().max(1) as f64).min(scouting::FOLLOWED);
            for (player, minutes) in watched {
                let info = scout.info(player.position, attention, f64::from(minutes));
                let event = (scouting::MATCH, trip.kickoff.seconds() as u64);
                let readings = self.game_at(player, trip.kickoff).iter().enumerate().map(|(k, &truth)| {
                    let info = if k == 0 { info } else { scouting::PART * info };
                    scout.read(&self.rng, player.id, player.position, f64::from(truth), info, event, k as u32)
                }).collect();
                sights.entry(player.id).or_default().push(Sight { scout, kickoff: trip.kickoff, readings });
            }
        }
        sights
    }

    /// What `seen` says of the `part`th thing there is to read, one reading a scout.
    fn opinions<'a>(&self, lens: &Lens, player: &Player, seen: &'a [Sight], part: usize) -> Vec<(&'a Sight, usize, Reading)> {
        let young = self.age_at(player, lens.at) <= 21.0;
        let mut by_scout: BTreeMap<u8, Vec<&Sight>> = BTreeMap::new();
        for sight in seen {
            by_scout.entry(sight.scout.number).or_default().push(sight);
        }
        by_scout.into_values().filter_map(|mut of| {
            of.sort_by_key(|s| s.kickoff);
            let last = *of.last()?;
            let aged = of.iter().map(|s| {
                s.readings[part].aged((lens.at.seconds() - s.kickoff.seconds()) as f64 / WEEK as f64, young)
            });
            Some((last, of.len(), scouting::together(aged, last.scout.bias_sd(player.position))?))
        }).collect()
    }

    /// The manager's view of another club's player: the public's, and what his scouts saw.
    pub(super) fn manager_view(&self, lens: &Lens, public: View, player: &Player, seen: &[Sight]) -> View {
        let own = self.opinions(lens, player, seen, 0).into_iter().map(|(_, _, reading)| reading);
        scouting::view(std::iter::once(Reading::new(public.mean, public.sd)).chain(own)).expect("a reading")
    }

    /// The names of a club's scouts, by number less one: no two alike.
    fn scout_names(&self, lens: &Lens, team: TeamId) -> Vec<String> {
        let mut names = crate::names::NameGenerator::new(&self.rng, self.home());
        lens.departments[&team].iter().map(|s| names.name(SCOUT_NAMES + (s.club.0 << 8 | u64::from(s.number)))).collect()
    }

    /// The manager's scouts and their orders.
    pub fn scouts(&self) -> Result<Vec<ScoutRow>, WorldError> {
        let (team, lens) = self.scouting_now()?;
        let state = self.matchday.as_ref().expect("a career");
        let (history, start) = (self.history(), state.spell_start(self.now));
        let names = self.scout_names(&lens, team);
        Ok(lens.departments[&team].iter().map(|scout| {
            let order = state.scouting.orders.iter().rev().find(|o| o.scout == scout.number && o.at >= start);
            let watched = order.map_or(0, |o| self.followed(&history, o.task, o.at, self.now).len());
            let done = |task: Task| matches!(task, Task::Player { matches, .. } | Task::Club { matches, .. } if watched >= matches.into());
            ScoutRow {
                scout: *scout,
                name: names[usize::from(scout.number) - 1].clone(),
                task: order.map(|o| o.task).filter(|&task| !done(task)),
                watched,
                cover: Self::cover(&lens, scout),
            }
        }).collect())
    }

    /// Tell one of the manager's scouts what to do from now on.
    pub fn order_scout(&mut self, number: u8, task: Task) -> Result<(), WorldError> {
        let (team, lens) = self.scouting_now()?;
        let refuse = |why: String| Err(WorldError::InvalidOffer(why));
        let heads = lens.departments[&team].len();
        if number == 0 || usize::from(number) > heads {
            return refuse(format!("you have {heads} scouts, numbered from 1"));
        }
        let state = self.matchday.as_ref().expect("a career");
        match task {
            Task::Player { person, .. } => match state.players.get(&person) {
                None => return refuse("no such player in this world".into()),
                Some(p) if p.team == team => return refuse("he is your own player: your coaches see him every day".into()),
                Some(p) if p.team == TeamId::NONE => return refuse("he has no club, so there is no match to see him in".into()),
                Some(_) => {}
            },
            Task::Club { team: other, .. } if other == team || !state.clubs.contains_key(&other) => {
                return refuse("name another club of this world".into());
            }
            Task::Division { division } if division == 0 || division > Self::played_divisions(&lens) => {
                return refuse(format!("divisions 1 to {} are played here", Self::played_divisions(&lens)));
            }
            _ => {}
        }
        if matches!(task, Task::Player { matches, .. } | Task::Club { matches, .. } if !(1..=20).contains(&matches)) {
            return refuse("send him to 1 to 20 matches".into());
        }
        let at = self.now;
        let desk = &mut self.matchday.as_mut().expect("a career").scouting;
        // A second thought on the same day replaces the first.
        desk.orders.retain(|o| !(o.scout == number && o.at == at));
        desk.orders.push(scouting::Order { at, scout: number, task });
        Ok(())
    }

    /// Put a player on the shortlist or take him off.
    pub fn shortlist(&mut self, person: PersonId, on: bool) -> Result<(), WorldError> {
        let (team, _) = self.scouting_now()?;
        let state = self.matchday.as_mut().expect("a career");
        if state.players.get(&person).is_none_or(|p| p.team == team || p.team == TeamId::NONE) {
            return Err(WorldError::InvalidOffer("a shortlist is for other clubs' players".into()));
        }
        state.scouting.listed.push((self.now, person, on));
        Ok(())
    }

    /// Everything the manager knows about another club's player.
    pub fn scout_report(&self, person: PersonId) -> Result<ScoutReport, WorldError> {
        let (team, lens) = self.scouting_now()?;
        let state = self.matchday.as_ref().expect("a career");
        let Some(player) = state.players.get(&person).filter(|p| p.team != team && p.team != TeamId::NONE) else {
            return Err(WorldError::InvalidOffer("a report is on another club's player: yours and those on trial your coaches know".into()));
        };
        let history = self.history();
        let sights = self.sights(&lens, &history, team);
        let seen = sights.get(&person).map_or(&[][..], Vec::as_slice);
        let public = self.public_view(&lens, &history, player);
        let level = self.manager_view(&lens, public, player, seen);
        let age = self.age_at(player, lens.at);
        let place = crate::positions::profile(&self.rng, player).primary;
        let skills = self.parts(&lens, player, seen, place, level);
        let names = self.scout_names(&lens, team);
        let own = self.opinions(&lens, player, seen, 0);
        let next = self.next_look(&lens, public, player, &own, &names).filter(|look| look.sd < 0.9 * level.sd);
        let scouts: Vec<ScoutOpinion> = own.into_iter().map(|o| self.opinion(o, &names)).collect();
        let differ = self.differences(&lens, player, seen, public, &scouts);
        Ok(ScoutReport {
            person,
            name: player.name.clone(),
            club: state.clubs.get(&player.team).map_or_else(|| "-".into(), |c| c.code.clone()),
            position: player.position,
            place: place.code().to_string(),
            age,
            public,
            level,
            peak: scouting::peak(self.development_model(), level, age),
            skills,
            scouts,
            differ,
            next,
        })
    }

    /// Each part of his game: what goes with his level and his place, and what the scouts
    /// saw of it.
    fn parts(&self, lens: &Lens, player: &Player, seen: &[Sight], place: crate::positions::Pos, level: View) -> Vec<(&'static str, View)> {
        scouting::skills(player.position).iter().enumerate().map(|(k, skill)| {
            let own = self.opinions(lens, player, seen, k + 1).into_iter().map(|(_, _, r)| r);
            (skill.name, scouting::view(std::iter::once(skill.usual(place, level)).chain(own)).expect("a reading"))
        }).collect()
    }

    fn opinion(&self, (last, matches, reading): (&Sight, usize, Reading), names: &[String]) -> ScoutOpinion {
        ScoutOpinion {
            number: last.scout.number,
            name: names[usize::from(last.scout.number) - 1].clone(),
            matches,
            last: last.kickoff,
            level: scouting::view([reading]).expect("a reading"),
        }
    }

    /// The scout whose next three matches of a player would leave the club surest of him.
    fn next_look(&self, lens: &Lens, public: View, player: &Player, own: &[(&Sight, usize, Reading)], names: &[String]) -> Option<NextLook> {
        let kind = player.position;
        let known = public.sd.powi(-2) + own.iter().map(|(.., r)| r.info).sum::<f64>();
        lens.departments[&self.managed_club()?].iter().map(|scout| {
            let floor = scout.bias_sd(kind).powi(2);
            let has = own.iter().find(|(s, ..)| s.scout.number == scout.number).map_or(0.0, |(.., r)| r.info);
            // His matches so far without his bias, three more, and the bias again.
            let matches = if has > 0.0 { 1.0 / (1.0 / has - floor) } else { 0.0 };
            let after = 1.0 / (1.0 / (matches + scouting::LOOKS * scout.info(kind, scouting::FOLLOWED, 90.0)) + floor);
            (scout, (known - has + after).sqrt().recip())
        }).min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.number.cmp(&b.0.number)))
            .map(|(scout, sd)| NextLook { number: scout.number, name: names[usize::from(scout.number) - 1].clone(), sd })
    }

    /// Where two readers of a player differ: about his level by a standard error or more,
    /// or about a part of his game by two.
    fn differences(&self, lens: &Lens, player: &Player, seen: &[Sight], public: View, scouts: &[ScoutOpinion]) -> Vec<Difference> {
        let mut found = Vec::new();
        let mut pair = |who: [&str; 2], about, say: [View; 2], least: f64| {
            let apart = scouting::apart(say[0], say[1]);
            if apart.abs() > least {
                found.push(Difference { who: who.map(String::from), about, say, apart });
            }
        };
        for (k, a) in scouts.iter().enumerate() {
            pair([&a.name, "the public"], "ability", [a.level, public], 1.0);
            for b in &scouts[k + 1..] {
                pair([&a.name, &b.name], "ability", [a.level, b.level], 1.0);
            }
        }
        for (part, skill) in scouting::skills(player.position).iter().enumerate() {
            let views: Vec<(u8, View)> = self.opinions(lens, player, seen, part + 1).into_iter()
                .map(|(last, _, r)| (last.scout.number, scouting::view([r]).expect("a reading"))).collect();
            let name = |number| scouts.iter().find(|s| s.number == number).map_or("", |s| s.name.as_str());
            for (k, a) in views.iter().enumerate() {
                for b in &views[k + 1..] {
                    pair([name(a.0), name(b.0)], skill.name, [a.1, b.1], 2.0);
                }
            }
        }
        found.sort_by(|a, b| b.apart.abs().total_cmp(&a.apart.abs()));
        found
    }

    /// The players on the manager's shortlist, in the order he put them there.
    pub fn shortlisted(&self) -> Result<Vec<Prospect>, WorldError> {
        let (team, _) = self.scouting_now()?;
        let state = self.matchday.as_ref().expect("a career");
        let listed = state.scouting.shortlist(state.spell_start(self.now), self.now);
        self.prospects(team, &listed)
    }

    /// Players the scouts put forward: of those each has seen lately, the ones with the best
    /// chance of getting into the side, or in time for the youngest. It reads the club's
    /// views and nothing else.
    pub fn recommended(&self) -> Result<Vec<Prospect>, WorldError> {
        let (team, lens) = self.scouting_now()?;
        let since = SimInstant::from_seconds(self.now.seconds() - RECENT);
        let lately: Vec<PersonId> = self.sights(&lens, &self.history(), team).into_iter()
            .filter(|(_, seen)| seen.iter().any(|s| s.kickoff >= since)).map(|(person, _)| person).collect();
        let worth = |p: &Prospect| if p.age <= PROSPECT { 0.5 * (p.starts + p.becomes) } else { p.starts };
        let mut rows = self.prospects(team, &lately)?;
        rows.retain(|p| worth(p) >= WORTH_A_WORD);
        rows.sort_by(|a, b| worth(b).total_cmp(&worth(a)).then(a.person.cmp(&b.person)));
        let mut said: BTreeMap<u8, usize> = BTreeMap::new();
        rows.retain(|p| {
            let n = said.entry(p.scout.as_ref().map_or(0, |s| s.number)).or_default();
            *n += 1;
            *n <= FIVE
        });
        Ok(rows)
    }

    /// Other clubs' players as the manager's staff would lay them before him.
    fn prospects(&self, team: TeamId, people: &[PersonId]) -> Result<Vec<Prospect>, WorldError> {
        let at = self.now;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let eyes = self.eyes(team, at).expect("a career with scouts");
        let squad: Vec<_> = state.players.values().filter(|p| p.team == team).map(|p| self.man(p, at)).collect();
        let side = self.side(team, &squad, at);
        let names = self.scout_names(&eyes.lens, team);
        Ok(people.iter().filter_map(|person| {
            let player = state.players.get(person).filter(|p| p.team != team && p.team != TeamId::NONE)?;
            let (public, level) = self.through(&eyes, player);
            let (age, need) = (self.age_at(player, at), side.to_start(&self.man(player, at)));
            let seen = eyes.sights.get(person).map_or(&[][..], Vec::as_slice);
            let scout = self.opinions(&eyes.lens, player, seen, 0).into_iter()
                .max_by_key(|(last, matches, _)| (*matches, last.kickoff, std::cmp::Reverse(last.scout.number)))
                .map(|opinion| self.opinion(opinion, &names));
            let contract = self.contract_at(*person, at);
            Some(Prospect {
                person: *person,
                name: player.name.clone(),
                club: state.clubs.get(&player.team).map_or_else(|| "-".into(), |c| c.code.clone()),
                position: player.position,
                place: crate::positions::profile(&self.rng, player).primary.code().to_string(),
                age,
                level,
                peak: scouting::peak(self.development_model(), level, age),
                starts: scouting::good_enough(level, need),
                becomes: scouting::may_become(self.development_model(), level, age, need),
                usual: if contract.is_some() { self.usual_fee_at(player, public.mean, at).round() as u64 } else { 0 },
                weekly: contract.map_or(0, |c| c.weekly),
                until: contract.map_or_else(String::new, |c| crate::contract::last_day(c.expires).to_london().date().to_string()),
                scout,
            })
        }).collect())
    }
}

/// Scouts' names come from their own corner of the name space.
const SCOUT_NAMES: u64 = 0x5C07_0000_0000;

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeMap;

    use super::super::market::tests::{career, career_in, check_deals, london, play_until};
    use super::*;
    use crate::scouting::EIGHTY;
    use crate::{ENGLAND, Until};

    fn scouted(seed: u64) -> World {
        let mut world = career(seed);
        world.enable_scouting().unwrap();
        world
    }

    /// Share of truths in the 80% range, the mean squared error in units of the claimed
    /// variance, and the mean error, over `views` of (truth, view).
    pub(in crate::world) fn honesty(views: &[(f64, View)]) -> (f64, f64, f64) {
        let n = views.len() as f64;
        let within = views.iter().filter(|(truth, v)| (truth - v.mean).abs() < EIGHTY * v.sd).count() as f64;
        let squares: f64 = views.iter().map(|(truth, v)| ((truth - v.mean) / v.sd).powi(2)).sum();
        (within / n, squares / n, views.iter().map(|(truth, v)| v.mean - truth).sum::<f64>() / n)
    }

    /// Every other club's player as the public and as each club sees him.
    fn views(world: &World) -> (Vec<(f64, View)>, BTreeMap<TeamId, Vec<(f64, View)>>) {
        let at = world.now();
        let (lens, history) = (world.lens(at).unwrap(), world.history());
        let state = world.matchday().unwrap();
        let (mut public, mut clubs) = (Vec::new(), BTreeMap::<TeamId, Vec<(f64, View)>>::new());
        for player in state.players.values().filter(|p| p.team != TeamId::NONE) {
            let truth = f64::from(player.ability);
            let known = world.public_view(&lens, &history, player);
            public.push((truth, known));
            for &club in state.clubs.keys().filter(|&&club| club != player.team) {
                clubs.entry(club).or_default().push((truth, world.club_view(&lens, known, player, club)));
            }
        }
        (public, clubs)
    }

    /// The claimed errors are the real ones, for the public and for the clubs, on the
    /// opening day and a year on; and clubs with better scouts know more.
    #[test]
    #[ignore = "slow: cargo test --release -p sim-core the_views_are_honest -- --ignored"]
    fn the_views_are_honest() {
        for seed in 1..=2 {
            let mut world = scouted(seed);
            for year in 0..2 {
                let (public, clubs) = views(&world);
                let all: Vec<(f64, View)> = clubs.values().flatten().copied().collect();
                let ((within, squares, off), (w, s, o)) = (honesty(&public), honesty(&all));
                println!("seed {seed} year {year}: public {within:.3} {squares:.3} {off:+.3}, clubs {w:.3} {s:.3} {o:+.3}");
                assert!((within - 0.8).abs() < 0.05 && (w - 0.8).abs() < 0.05, "{within} {w}");
                assert!((squares - 1.0).abs() < 0.2 && (s - 1.0).abs() < 0.2, "{squares} {s}");
                assert!(off.abs() < 0.2 && o.abs() < 0.2, "{off} {o}");
                // What each club's own scouts would tell it of whoever they have seen, and
                // of each part of his game.
                let (lens, history, state) = (world.lens(world.now()).unwrap(), world.history(), world.matchday().unwrap());
                let (mut levels, mut parts) = (Vec::new(), Vec::new());
                for &team in state.clubs.keys() {
                    for (person, seen) in world.sights(&lens, &history, team) {
                        let player = &state.players[&person];
                        if player.team == team || player.team == TeamId::NONE {
                            continue;
                        }
                        let level = world.manager_view(&lens, world.public_view(&lens, &history, player), player, &seen);
                        let place = crate::positions::profile(&world.rng, player).primary;
                        levels.push((f64::from(player.ability), level));
                        let game = world.game_at(player, world.now());
                        parts.extend(world.parts(&lens, player, &seen, place, level).into_iter().enumerate().map(|(k, (_, v))| (f64::from(game[k + 1]), v)));
                    }
                }
                if year > 0 {
                    for (what, views) in [("seen", &levels), ("parts", &parts)] {
                        let (w, s, o) = honesty(views);
                        println!("  {what}: {} views {w:.3} {s:.3} {o:+.3}", views.len());
                        assert!((w - 0.8).abs() < 0.05 && (s - 1.0).abs() < 0.2 && o.abs() < 0.25, "{what} {w} {s} {o}");
                    }
                }
                let error = |team: &TeamId| {
                    let views = &clubs[team];
                    (views.iter().map(|(truth, v)| (v.mean - truth).powi(2)).sum::<f64>() / views.len() as f64).sqrt()
                };
                let order = world.standings(world.now()).unwrap().opened();
                let mean = |teams: &[TeamId]| teams.iter().map(error).sum::<f64>() / teams.len() as f64;
                let (best, worst) = (mean(&order[..15]), mean(&order[order.len() - 15..]));
                println!("  errors {best:.3} at the fifteen biggest, {worst:.3} at the smallest");
                assert!(best < worst);
                play_until(&mut world, london(2027 + year, 7, 20), Until::FullTime);
                check_deals(&world);
            }
        }
    }

    /// Three months of orders. Nobody is in two places on a day or at his own club's match;
    /// orders are done to the number and he goes back to his division; nothing is filed
    /// before the Monday; and a scout who has seen a man narrows the view of him, though
    /// never past his own bias.
    #[test]
    #[ignore = "a third of a season: cargo test --release -p sim-core scouts_ -- --ignored"]
    fn scouts_go_where_they_are_sent() {
        let mut world = career(3);
        assert!(world.scouts().unwrap_err().to_string().contains("--scouting"));
        world.enable_scouting().unwrap();
        let state = world.matchday().unwrap();
        let ours = state.managed;
        let star = |team| state.players.values().filter(|p| p.team == team && p.position == Position::Defender).max_by_key(|p| (p.estimate, p.id)).unwrap().id;
        let clubs: Vec<TeamId> = state.clubs.keys().copied().filter(|&c| c != ours).collect();
        let (person, own) = (star(clubs[0]), star(ours));
        let start = world.now();
        world.order_scout(1, Task::Player { person, matches: 5 }).unwrap();
        world.order_scout(2, Task::Club { team: clubs[1], matches: 4 }).unwrap();
        assert!(world.order_scout(1, Task::Player { person: own, matches: 5 }).is_err());
        assert!(world.order_scout(99, Task::Division { division: 1 }).is_err());
        assert!(world.order_scout(1, Task::Division { division: 9 }).is_err());
        assert!(world.order_scout(1, Task::Club { team: ours, matches: 2 }).is_err());
        assert!(world.order_scout(1, Task::Club { team: clubs[0], matches: 0 }).is_err());
        assert!(world.scout_report(own).is_err());
        let before = world.scout_report(person).unwrap();
        assert!(before.scouts.is_empty());
        assert!((before.level.mean - before.public.mean).abs() < 1e-9 && (before.level.sd - before.public.sd).abs() < 1e-9);
        play_until(&mut world, london(2026, 11, 20), Until::FullTime);
        let (lens, history) = (world.lens(world.now()).unwrap(), world.history());
        let state = world.matchday().unwrap();
        let trips = world.trips(&lens, &history, ours, world.filed());
        let mut days = std::collections::BTreeSet::new();
        for trip in &trips {
            assert!(days.insert((trip.scout.number, trip.kickoff.to_london().date())), "{trip:?} is his second that day");
            assert!(trip.kickoff > start && trip.kickoff < world.filed());
            assert!(!trip.sides.contains(&ours));
            assert!(trip.sides.iter().all(|&side| history.lineup(trip.kickoff, side).is_some()), "{trip:?} was never played");
        }
        let by = |n: u8| trips.iter().filter(move |t| t.scout.number == n);
        assert_eq!(by(1).filter(|t| t.target == Some(person)).count(), 5);
        assert_eq!(by(2).filter(|t| t.sides == [clubs[1]] && t.target.is_none()).count(), 4);
        for n in 1..=2 {
            let ordered = |t: &&Trip| t.sides.len() == 1;
            let (last, free) = (by(n).filter(ordered).map(|t| t.kickoff).max().unwrap(), by(n).filter(|t| t.sides.len() == 2).map(|t| t.kickoff).min().unwrap());
            assert!(free > last, "scout {n} was elsewhere before he had finished");
        }
        assert!(world.scouts().unwrap().iter().take(2).all(|row| row.task.is_none()));
        // The third was told nothing: a match in every week his division played.
        let weeks: std::collections::BTreeSet<i64> = world.calendar.iter()
            .filter(|e| matches!(e.kind, super::super::EventKind::Fixture(_)) && crate::league::division_of(e.id) == Some(1))
            .map(|e| super::super::kickoff(e.at)).filter(|&at| at > start && at < world.filed())
            .map(super::super::develop::monday_index).collect();
        assert!(weeks.len() >= 6);
        assert_eq!(by(3).map(|t| super::super::develop::monday_index(t.kickoff)).collect::<std::collections::BTreeSet<_>>(), weeks);
        assert_eq!(by(3).count(), weeks.len());
        let after = world.scout_report(person).unwrap();
        let his = after.scouts.iter().find(|s| s.number == 1).expect("scout 1 has seen him");
        let played = by(1).filter(|t| t.target.is_some())
            .filter(|t| history.lineup(t.kickoff, t.sides[0]).unwrap().1.iter().any(|(id, minutes)| *id == person && *minutes >= GLIMPSE)).count();
        assert!(his.matches >= played && his.matches > 0);
        let scout = lens.departments[&ours][0];
        assert!(his.level.sd > scout.bias_sd(Position::Defender));
        assert!(after.level.sd < after.public.sd);
        // Whoever nobody has seen is known as the public knows him.
        let sights = world.sights(&lens, &history, ours);
        let unseen = state.players.values().find(|p| p.team != ours && p.team != TeamId::NONE && !sights.contains_key(&p.id)).unwrap();
        let report = world.scout_report(unseen.id).unwrap();
        assert!((report.level.sd - report.public.sd).abs() < 1e-9 && report.next.is_some());
        // Whom they put forward: seen lately, five a scout at most, and none of ours.
        let rows = world.recommended().unwrap();
        println!("{} put forward", rows.len());
        assert!(!rows.is_empty() && rows.len() <= FIVE * lens.departments[&ours].len());
        assert!(rows.iter().all(|r| sights.contains_key(&r.person) && r.becomes > r.starts - 1e-9 && state.players[&r.person].team != ours));
        // Everyone has one name wherever he is named.
        let named: BTreeMap<u8, String> = world.scouts().unwrap().into_iter().map(|row| (row.scout.number, row.name)).collect();
        assert_eq!(named.values().collect::<std::collections::BTreeSet<_>>().len(), named.len());
        assert!(rows.iter().filter_map(|r| r.scout.as_ref()).chain(&after.scouts).all(|s| named[&s.number] == s.name));
        let chosen = rows[0].person;
        world.shortlist(chosen, true).unwrap();
        world.shortlist(person, true).unwrap();
        world.shortlist(chosen, false).unwrap();
        assert_eq!(world.shortlisted().unwrap().iter().map(|r| r.person).collect::<Vec<_>>(), [person]);
    }

    /// Twenty 25-year-olds half a point and a point and a half over their clubs' level are
    /// one over it, give or take a half; ages with nobody take the whole squad's.
    #[test]
    fn a_players_age_says_where_he_usually_stands() {
        let players: Vec<(f64, f64)> = (0..20).map(|k| (25.0, if k % 2 == 0 { 0.5 } else { 1.5 })).collect();
        let gaps = usual_gaps(&players);
        assert_eq!(gaps.len(), 18);
        assert!(gaps.iter().all(|&(mean, sd)| mean == 1.0 && sd == 0.5));
        let mixed: Vec<(f64, f64)> = players.into_iter().chain((0..20).map(|_| (17.0, -5.0))).collect();
        let gaps = usual_gaps(&mixed);
        assert_eq!((gaps[0], gaps[8]), ((-5.0, 0.5), (1.0, 0.5)));
        assert_eq!(gaps[17].0, -2.0);
    }

    /// How far each part of a player's game stands from what his level and place say, on
    /// the opening day and after `SEASONS` (2): the spreads of `scouting::skills`.
    #[test]
    #[ignore = "diagnostic: cargo test -p sim-core --release diag_scouting_skills -- --ignored --nocapture"]
    fn diag_scouting_skills() {
        let mut world = scouted(1);
        for season in 0..=2 {
            if season > 0 {
                play_until(&mut world, london(2026 + season, 7, 20), Until::FullTime);
            }
            let mut gaps: BTreeMap<(bool, usize), Vec<f64>> = BTreeMap::new();
            for p in world.matchday().unwrap().players.values() {
                let place = crate::positions::profile(&world.rng, p).primary;
                let game = world.game_at(p, world.now());
                for (k, skill) in scouting::skills(p.position).iter().enumerate() {
                    let usual = skill.usual(place, View { mean: f64::from(p.ability), sd: 0.0 });
                    gaps.entry((p.position == Position::Goalkeeper, k)).or_default().push(f64::from(game[k + 1]) - usual.value);
                }
            }
            println!("season {season}");
            for ((keeper, k), gaps) in gaps {
                let n = gaps.len() as f64;
                let mean = gaps.iter().sum::<f64>() / n;
                let sd = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / n).sqrt();
                let kind = if keeper { Position::Goalkeeper } else { Position::Defender };
                println!("  {:<24} {mean:+.2} ± {sd:.2}", scouting::skills(kind)[k].name);
            }
        }
    }

    /// How far above today a player's best level is still to come, in points, if he plays
    /// every week to 35: his own hidden traits, and `seed`'s luck.
    pub(in crate::world) fn still_to_come(hidden: &crate::hidden::Simulated, attributes: &mut crate::attributes::Attributes, place: crate::positions::Pos, age: f64, person: PersonId, seed: u64) -> f64 {
        use crate::development::{self, Noise, Quality, Week};
        let base = development::ability(attributes);
        let mut best = 0.0f64;
        for week in 0..(52.18 * (35.0 - age).max(1.0)) as u32 {
            let now = age + f64::from(week) / 52.18;
            development::develop(super::super::develop::MODEL, hidden, attributes, place, &Week {
                age: now,
                quality: Quality::uniform(0.9),
                exposure: 0.8,
                season: development::season_factor(seed, person, week / 52, now),
                severe_injuries: 0,
            }, Noise::Seeded { seed, person, week: week.into() });
            best = best.max(3.0 * (development::ability(attributes) - base) / crate::v2::skills::BASE_SPREAD);
        }
        best
    }

    /// The bands of what players may become hold half of them: everybody on the opening
    /// day as the public knows him, played out as a regular with his own hidden traits,
    /// over all ages and in each part of a career.
    #[test]
    #[ignore = "slow: cargo test --release -p sim-core the_peaks_are_honest -- --ignored"]
    fn the_peaks_are_honest() {
        use rayon::prelude::*;
        let world = scouted(4);
        let (lens, history) = (world.lens(world.now()).unwrap(), world.history());
        let players: Vec<&Player> = world.matchday().unwrap().players.values().filter(|p| p.team != TeamId::NONE).collect();
        let rows: Vec<(f64, bool, bool)> = players.par_iter().flat_map_iter(|player| {
            let (_, _, record, age) = world.record_of(player, None);
            let peak = scouting::peak(world.development_model(), world.public_view(&lens, &history, player), age);
            let hidden = record.simulated.as_deref().unwrap().clone();
            (0..3u64).map(move |luck| {
                let best = f64::from(player.ability) + still_to_come(&hidden, &mut record.attributes.clone(), record.primary, age, player.id, 77 + luck);
                (age, (peak.low..=peak.high).contains(&best), best < peak.middle)
            })
        }).collect();
        for (from, to, slack) in [(15.0, 45.0, 0.05), (15.0, 20.0, 0.08), (20.0, 23.0, 0.08), (23.0, 27.0, 0.08), (27.0, 45.0, 0.08)] {
            let of: Vec<_> = rows.iter().filter(|r| (from..to).contains(&r.0)).collect();
            let share = |f: &dyn Fn(&(f64, bool, bool)) -> bool| of.iter().filter(|r| f(r)).count() as f64 / of.len() as f64;
            let (within, below) = (share(&|r| r.1), share(&|r| r.2));
            println!("{from}-{to}: {} players, {within:.3} in the band, {below:.3} under the middle", of.len() / 3);
            assert!((within - 0.5).abs() < slack && (below - 0.5).abs() < slack, "{from}-{to}");
        }
    }

    /// The pull (the slope of what is to come on the points above the usual man) and the
    /// middles of eight equal parts of what is left of it.
    pub(in crate::world) fn to_come_row(of: &[(f64, f64)]) -> String {
        let n = of.len() as f64;
        let (x, y) = (of.iter().map(|r| r.0).sum::<f64>() / n, of.iter().map(|r| r.1).sum::<f64>() / n);
        let pull = -of.iter().map(|r| (r.0 - x) * (r.1 - y)).sum::<f64>() / of.iter().map(|r| (r.0 - x).powi(2)).sum::<f64>();
        let mut left: Vec<f64> = of.iter().map(|r| (r.1 + pull * r.0).max(0.0)).collect();
        left.sort_by(f64::total_cmp);
        let row: Vec<String> = (0..8).map(|k| format!("{:.2}", left[left.len() * (2 * k + 1) / 16])).collect();
        format!("pull {pull:.3} [{}]", row.join(", "))
    }

    /// How much a regular still has to come: his best level from today to 35 less today's,
    /// in points, by age, played out week by week with a starter's minutes. The middles
    /// of eight equal parts are what `scouting::GROWTH` is fitted on. `SEED`.
    #[test]
    #[ignore = "diagnostic: cargo test -p sim-core --release diag_scouting_growth -- --ignored --nocapture"]
    fn diag_scouting_growth() {
        use rayon::prelude::*;
        let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        let world = scouted(env("SEED", 1));
        let players: Vec<Player> = world.matchday().unwrap().players.values().cloned().collect();
        // Everybody at every age, as many points from the usual man of it as he is from the
        // usual man of his own.
        let params = crate::development::Params::of(super::super::develop::MODEL);
        let usual = crate::development::usual_level;
        let rows: Vec<(u32, f64, f64)> = (0..players.len() * 19).into_par_iter().map(|k| {
            let (mut player, age) = (players[k % players.len()].clone(), 16 + (k / players.len()) as u32);
            let years = f64::from(age);
            let above = f64::from(player.ability) - usual(world.start_age(&player));
            player.ability = (usual(years) + above).round().clamp(1.0, 20.0) as u8;
            let (_, _, record, _) = world.record_of(&player, None);
            let mut attributes = record.attributes.clone();
            let mut hidden = crate::hidden::Simulated::draw(world.seed + 1000 * u64::from(age), player.id, Some(years), record.primary, &attributes);
            hidden.in_units(&attributes, params.unit);
            let above = f64::from(player.ability) - usual(years);
            hidden.lift(&attributes, -params.regress * above * crate::v2::skills::BASE_SPREAD / 3.0);
            (age, above, still_to_come(&hidden, &mut attributes, record.primary, years, player.id, world.seed + u64::from(age)))
        }).collect();
        for age in 16..=34 {
            let of: Vec<(f64, f64)> = rows.iter().filter(|r| r.0 == age).map(|r| (r.1, r.2)).collect();
            println!("  {age}: {}", to_come_row(&of));
        }
    }

    /// How players sit about their club's level, by age, on the opening day and after
    /// `SEASONS` (3) with a market, which `usual_gaps` follows. `PACK`.
    #[test]
    #[ignore = "diagnostic: cargo test -p sim-core --release diag_scouting_priors -- --ignored --nocapture"]
    fn diag_scouting_priors() {
        let seasons: i32 = std::env::var("SEASONS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        let pack = std::env::var("PACK").unwrap_or_else(|_| ENGLAND.into());
        let first = crate::league_clubs(&pack).unwrap()[0].id;
        let mut world = career_in(&pack, 1, first);
        world.enable_scouting().unwrap();
        for season in 0..=seasons {
            if season > 0 {
                play_until(&mut world, london(2026 + season, 7, 20), Until::FullTime);
            }
            let at = world.now();
            let lens = world.lens(at).unwrap();
            let mut ages: BTreeMap<u32, Vec<f64>> = BTreeMap::new();
            for p in world.matchday().unwrap().players.values().filter(|p| p.team != TeamId::NONE) {
                let gap = f64::from(p.ability) - lens.standings.level(p.team);
                ages.entry((world.age_at(p, at) as u32).clamp(17, 34)).or_default().push(gap);
            }
            println!("season {season}");
            for (age, gaps) in ages {
                let n = gaps.len() as f64;
                let mean = gaps.iter().sum::<f64>() / n;
                let sd = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / n).sqrt();
                println!("  {age}: {n:4} players {mean:+.2} ± {sd:.2}");
            }
        }
    }
}
