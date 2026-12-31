//! Player condition and match sharpness at kick-off (spec 04 §5.8, M1 basic form).
//!
//! M1 has no training system, so both quantities are pure functions of a player's saved
//! appearances and injuries. Old careers therefore gain condition without new saved
//! state, and the result cannot depend on how a season was advanced. M4 replaces this
//! with the daily fatigue-debt and load model driven by the weekly microcycle.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, RwLock};

use rayon::prelude::*;

use crate::{
    PersonId, PlayedFixture, SimInstant, TeamId,
    medical::{self, Spell},
    staff::Care,
    rng::WorldRng,
    training,
};

const DAY: f64 = 86_400.0;
/// Fatigue debt carried by every squad player from routine training (spec 04 §5.8 worked
/// numbers: debt at a one-match-week kick-off is about 13-16). *Prior.*
const TRAINING_DEBT: f64 = 13.0;
/// Debt added by 90 minutes (κ·LP at an average chronic load: 0.34 × 100).
const MATCH_DEBT: f64 = 34.0;
/// Half-life of match debt in days (spec 04 §5.8). A full match leaves a player at about
/// 81 after 72 hours, inside the spec's ≥ 80 target and in line with the recovery
/// literature: sprint ability is back by about 72 hours while some strength and soreness
/// markers are not (Silva et al. 2018 meta-analysis). A third match in eight days starts
/// about 5 points lower than a one-match week. Spec 04's ≥ 8 needs the M4 training loads;
/// congestion's measured cost is mostly injury risk rather than performance (Bengtsson et
/// al. 2013; Harper et al.), which `medical` carries through condition.
const HALF_LIFE_DAYS: f64 = 1.2;
const DEBT_SCALE: f64 = 80.0;
/// Sharpness after pre-season, the floor that training maintains, and match gains.
const PRESEASON_SHARPNESS: f64 = 80.0;
const TRAINING_SHARPNESS: f64 = 75.0;
const SHARPNESS_MINUTES: f64 = 360.0;
const IDLE_GRACE_DAYS: f64 = 5.0;
const IDLE_LOSS_PER_DAY: f64 = 0.8;
/// While injured a player cannot train: sharpness falls 0.8 a day to a floor of 20, then
/// rehab and training bring it back towards the training level (spec 04 §5.8, about 1.5%
/// of the gap a day).
const INJURED_FLOOR: f64 = 20.0;
const RETURN_RATE: f64 = 0.985;
/// SD (percentage points) of the staff's condition report: 6·(1 − q_sci) + 1.5 with an
/// average sports-science department (q_sci = 0.5).
const REPORT_NOISE: f64 = 4.5;
const TRAIN: u16 = 0x0402;
const CONDITION_REPORT_NOISE: u16 = 3;

/// A player's state at kick-off. `condition` and `sharpness` are truth (engine input);
/// `reported` is what the club's staff tell the manager and the AI (knowledge).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Readiness {
    pub condition: f64,
    pub sharpness: f64,
    pub reported: f64,
    /// Multiplier on non-contact injury risk from the player's state at kick-off
    /// (`medical::kickoff_load`).
    pub risk: f64,
    /// His own injury risk (training model 3; neutral before it).
    pub profile: medical::Profile,
    /// Confidence's execution shift in skill z (`morale::exec_shift`), set by the
    /// career when the morale rule is on; 0 otherwise.
    pub confidence: f64,
}

impl Readiness {
    /// Fatigue carried into the match, on the latent scale (spec 04 `start_fatigue`).
    pub fn start_fatigue(condition: f64) -> f64 {
        (0.8 * (1.0 - condition / 100.0)).clamp(0.0, 0.6)
    }

    /// Multiplier on in-match fatigue (spec 04 `drain_mult`).
    pub fn drain(condition: f64, sharpness: f64) -> f64 {
        1.0 + 0.9 * (1.0 - condition / 100.0) + 0.25 * (1.0 - sharpness / 100.0)
    }
}

/// Every simulated appearance by kick-off time.
pub(crate) mod apart;

#[derive(Debug, Default)]
pub(crate) struct History {
    season_start: Option<SimInstant>,
    /// Opening kick-offs of later seasons, ascending: pre-season restores sharpness.
    preseasons: Vec<SimInstant>,
    /// With Europe, whose rounds start before the leagues do: the 1 July each season after
    /// the first began on. A match is its season's from then on, not from the leagues' first.
    turns: Vec<SimInstant>,
    appearances: BTreeMap<PersonId, Vec<(SimInstant, u8)>>,
    last_starters: BTreeMap<TeamId, BTreeSet<PersonId>>,
    match_injuries: BTreeMap<PersonId, Vec<Spell>>,
    /// Each side of each match by kick-off and team: its opponent and who played for
    /// it, with minutes.
    lineups: BTreeMap<(SimInstant, TeamId), (TeamId, Vec<(PersonId, u8)>)>,
    /// Each team's kick-offs in `lineups`.
    played_by: BTreeMap<TeamId, BTreeSet<SimInstant>>,
    /// The cards each side's players were shown, for careers that keep them.
    cards: BTreeMap<(SimInstant, TeamId), Vec<crate::discipline::Card>>,
    /// The load model's inputs, for careers with the training rule.
    loads: Option<Box<Loads>>,
    /// Each player's role load factors by match (`RoleLoad`), in careers that keep them.
    roles: BTreeMap<(PersonId, SimInstant), (f64, f64)>,
    /// Each player's training-injury track under the load model, run as far as it has
    /// been asked for. A memo of a pure function of what is recorded: `record` rewinds
    /// the tracks a new match changes.
    tracks: RwLock<BTreeMap<PersonId, Arc<Mutex<Track>>>>,
    /// Fingerprints of what the career's history was built from, with and without the
    /// matches played (`World::history`).
    pub built_from: u64,
    pub built_without: u64,
    /// The same of the matches recorded alone.
    pub built_of: u64,
    /// Matches recorded.
    recorded: usize,
    /// Players created during the career, and when they joined it.
    joined: BTreeMap<PersonId, SimInstant>,
    /// Discipline model 2 (bans follow the player): each player who has changed club,
    /// with each club from the date he joined it, oldest first (`Loads::spells`).
    stints: Option<BTreeMap<PersonId, Vec<(SimInstant, TeamId)>>>,
    /// Model 2's memo of every ban issued so far, by player: the match (kick-off and his
    /// club) and how many matches. `record` clears it.
    issued: std::sync::OnceLock<BTreeMap<PersonId, BTreeMap<(SimInstant, TeamId), u8>>>,
    /// Careers with the cups count cards in each competition apart, and their own memo.
    competitions: Option<Box<apart::Competitions>>,
    apart: std::sync::OnceLock<BTreeMap<PersonId, Vec<crate::discipline::apart::Ban>>>,
    /// Everyone given a ban, under each club he has been at.
    banned: std::sync::OnceLock<BTreeMap<TeamId, Vec<PersonId>>>,
    /// The day after each club's last match of each season (`History::ends`).
    ends: std::sync::OnceLock<BTreeMap<TeamId, Vec<i64>>>,
}

/// A player's days under the load model, run with the training injuries they cause
/// (spec 04 §5.10): each season from pre-season, two weeks before its opening match, to
/// the day after his club's last match. A session adds its hazard
/// (`medical::training_hazard`) and an injury follows when the sum passes an exponential
/// budget, so the draws replay exactly however far the track is asked to run.
#[derive(Clone, Debug, Default)]
struct Track {
    /// The next day to run and the load at its start.
    day: i64,
    load: Option<training::Load>,
    hazard: f64,
    budget: f64,
    count: u64,
    spells: Vec<Spell>,
    /// Training exposure so far.
    exposure: Exposure,
    /// The day `load` has been run to (`day` also steps over the off-season).
    loaded_to: i64,
    /// His club's matches as he saw them, with every minute recorded (`fixtures`), and
    /// his minutes summed in order (`wear`): dropped when a match of his is recorded.
    seen: Option<Arc<Seen>>,
    /// The state at the start of each season reached.
    marks: Vec<Mark>,
}

#[derive(Debug)]
struct Seen {
    fixtures: Vec<training::Played>,
    minutes: Vec<f64>,
}

/// Training exposure: days fit to train, session hours, and hours weighted by the
/// non-contact load.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Exposure {
    pub days: f64,
    pub hours: f64,
    pub loaded: f64,
}

#[derive(Clone, Copy, Debug)]
struct Mark {
    day: i64,
    sharpness: f64,
    hazard: f64,
    budget: f64,
    count: u64,
    spells: usize,
    exposure: Exposure,
}

/// What the load model reads besides appearances and injuries: every club's fixtures and
/// the workloads its manager set.
#[derive(Debug, Default)]
pub(crate) struct Loads {
    pub schedule: BTreeMap<TeamId, Vec<SimInstant>>,
    pub workloads: BTreeMap<TeamId, Vec<(SimInstant, training::Workload)>>,
    /// With the staff rule: what each club's fitness and medical staff give its players,
    /// from each date, oldest first. A club without a list has average staff.
    pub care: BTreeMap<TeamId, Vec<(SimInstant, Care)>>,
    /// Each player's club now, and for those who have moved, each club from the date he
    /// joined it, oldest first (the first from the start of time).
    pub teams: BTreeMap<PersonId, TeamId>,
    pub spells: BTreeMap<PersonId, Vec<(SimInstant, TeamId)>>,
    /// The training rule's model (`training::MODEL`). Model 1 keeps M1's constant-rate
    /// training injuries and a season burden fixed at the moment asked about. Model 3
    /// adds each player's own risk (`medical::Profile`) and graded rehab loads.
    pub model: u8,
    /// From model 3: each player's hidden susceptibility and his age at `since`.
    pub people: BTreeMap<PersonId, (f64, f64)>,
    pub since: Option<SimInstant>,
    /// With the FA Cup (M4a D5): each season's last league kick-off, the least a club's
    /// training season runs to. A cup tie published later then never reaches back into
    /// training already replayed (a pool club otherwise trains only to its last match).
    pub season_ends: Vec<SimInstant>,
    /// With Europe: the opening match of each season for a club that starts before the
    /// leagues do, in July's qualifying rounds.
    pub early: BTreeMap<TeamId, Vec<SimInstant>>,
}

impl History {
    pub fn new(season_start: Option<SimInstant>) -> Self {
        Self {
            season_start,
            preseasons: Vec::new(),
            turns: Vec::new(),
            appearances: BTreeMap::new(),
            last_starters: BTreeMap::new(),
            match_injuries: BTreeMap::new(),
            lineups: BTreeMap::new(),
            played_by: BTreeMap::new(),
            cards: BTreeMap::new(),
            loads: None,
            roles: BTreeMap::new(),
            tracks: RwLock::new(BTreeMap::new()),
            joined: BTreeMap::new(),
            built_from: 0,
            built_without: 0,
            built_of: 0,
            recorded: 0,
            stints: None,
            issued: std::sync::OnceLock::new(),
            competitions: None,
            apart: std::sync::OnceLock::new(),
            banned: std::sync::OnceLock::new(),
            ends: std::sync::OnceLock::new(),
        }
    }

    /// Discipline model 2: a ban follows a player who changes club (`suspended`).
    /// `stints` are the clubs of every player who has moved, as `Loads::spells`.
    pub(crate) fn with_bans_following(mut self, stints: BTreeMap<PersonId, Vec<(SimInstant, TeamId)>>) -> Self {
        self.stints = Some(stints);
        self
    }

    /// When each player created during the career joined it: nothing happens to him
    /// before then.
    pub(crate) fn with_joined(mut self, joined: BTreeMap<PersonId, SimInstant>) -> Self {
        self.joined = joined;
        self
    }

    /// Use the load model (`training`) for condition and sharpness.
    pub fn with_loads(mut self, loads: Loads) -> Self {
        self.loads = Some(Box::new(loads));
        self
    }

    pub fn loads(&self) -> Option<&Loads> {
        self.loads.as_deref()
    }

    pub(crate) fn with_turns(mut self, turns: Vec<SimInstant>) -> Self {
        self.turns = turns;
        self
    }

    /// How many seasons after the first had begun by a kick-off.
    fn season_at(&self, kickoff: SimInstant) -> usize {
        let starts = if self.turns.is_empty() { &self.preseasons } else { &self.turns };
        starts.iter().filter(|&&start| start <= kickoff).count()
    }

    pub fn with_preseasons(mut self, preseasons: Vec<SimInstant>) -> Self {
        self.preseasons = preseasons;
        self
    }

    /// Record a finished match. Matches must be recorded in kick-off order, after
    /// `with_loads`.
    pub fn record(&mut self, kickoff: SimInstant, played: &PlayedFixture, rng: &WorldRng) {
        self.issued = std::sync::OnceLock::new();
        self.apart = std::sync::OnceLock::new();
        self.banned = std::sync::OnceLock::new();
        self.recorded += 1;
        let teams: BTreeSet<_> = played.appearances.iter().map(|a| a.team).collect();
        for &team in &teams {
            let [starting, _] = played.starting([team, team]);
            self.last_starters.insert(team, starting.into_iter().collect());
        }
        if let [a, b] = teams.iter().copied().collect::<Vec<_>>()[..] {
            for (team, opponent) in [(a, b), (b, a)] {
                let lineup = played.appearances.iter()
                    .filter(|x| x.team == team)
                    .map(|x| (x.person, x.minutes))
                    .collect();
                self.lineups.insert((kickoff, team), (opponent, lineup));
                self.played_by.entry(team).or_default().insert(kickoff);
            }
        }
        if let Some(plans) = played.v2.as_ref().filter(|plans| !plans.cards.is_empty()) {
            let team_of: BTreeMap<_, _> =
                played.appearances.iter().map(|a| (a.person, a.team)).collect();
            for card in &plans.cards {
                if let Some(&team) = team_of.get(&card.person) {
                    self.cards.entry((kickoff, team)).or_default().push(*card);
                }
            }
        }
        if let Some(plans) = played.v2.as_ref() {
            for role in &plans.loads {
                self.roles.insert(
                    (role.person, kickoff),
                    (f64::from(role.lp) / 1000.0, f64::from(role.hs) / 1000.0),
                );
            }
        }
        let tracks = self.tracks.get_mut().unwrap_or_else(|e| e.into_inner());
        let day = training::day_of(kickoff.seconds());
        for appearance in &played.appearances {
            let Some(entry) = tracks.get_mut(&appearance.person) else { continue };
            let track = Arc::get_mut(entry).expect("no query is running").get_mut()
                .unwrap_or_else(|e| e.into_inner());
            track.seen = None;
            if track.day > day {
                match track.marks.iter().rposition(|mark| mark.day <= day) {
                    Some(k) => track.rewind(k),
                    None => {
                        tracks.remove(&appearance.person);
                    }
                }
            }
        }
        for appearance in &played.appearances {
            self.appearances
                .entry(appearance.person)
                .or_default()
                .push((kickoff, appearance.minutes));
        }
        let recovers = self.recovers();
        for injury in &played.injuries {
            let spell = Spell::from_match(kickoff, injury);
            let spell = if recovers { medical::recover(rng, injury.person, spell, self.medics(injury.person, kickoff)) } else { spell };
            self.match_injuries
                .entry(injury.person)
                .or_default()
                .push(spell);
        }
    }

    /// Every injury spell that starts before `at`, from matches and training.
    pub fn spells(&self, person: PersonId, at: SimInstant, rng: &WorldRng) -> Vec<Spell> {
        let matches = self.match_injuries.get(&person).map_or(&[][..], Vec::as_slice);
        let Some(&team) = self.loads.as_deref()
            .filter(|loads| loads.model >= 2)
            .and_then(|loads| loads.teams.get(&person))
        else {
            let start = match (self.season_start, self.joined.get(&person)) {
                (Some(start), Some(&joined)) => Some(start.max(joined)),
                (start, joined) => start.or(joined.copied()),
            };
            return medical::spells(rng, person, start, matches, at);
        };
        let track = self.track(person, team, training::day_of(at.seconds()), rng);
        let track = track.lock().unwrap_or_else(|e| e.into_inner());
        let mut spells: Vec<Spell> = matches.iter()
            .chain(&track.spells)
            .filter(|spell| spell.from < at)
            .copied()
            .collect();
        spells.sort_by_key(|spell| (spell.from, spell.until));
        spells
    }

    /// A player's training exposure under the load model up to the start of `at`'s day.
    pub fn exposure(&self, person: PersonId, at: SimInstant, rng: &WorldRng) -> Option<Exposure> {
        let &team = self.loads.as_deref().filter(|loads| loads.model >= 2)?.teams.get(&person)?;
        let track = self.track(person, team, training::day_of(at.seconds()), rng);
        Some(track.lock().unwrap_or_else(|e| e.into_inner()).exposure)
    }

    /// The day after each club's last match of each season (`seasons`).
    fn ends(&self, team: TeamId) -> &[i64] {
        self.ends.get_or_init(|| {
            let openings = self.openings();
            let loads = self.loads.as_deref();
            loads.into_iter().flat_map(|loads| &loads.schedule).map(|(&team, schedule)| {
                let mut ends = vec![i64::MIN; openings.len()];
                for &kickoff in schedule {
                    let k = match &self.turns[..] {
                        [] => openings.partition_point(|&opening| opening <= kickoff).saturating_sub(1),
                        _ => self.season_at(kickoff),
                    };
                    if let Some(end) = ends.get_mut(k) {
                        *end = (*end).max(training::day_of(kickoff.seconds()) + 1);
                    }
                }
                for k in 1..ends.len() {
                    ends[k] = ends[k].max(ends[k - 1]);
                }
                (team, ends)
            }).collect()
        }).get(&team).map_or(&[], Vec::as_slice)
    }

    fn openings(&self) -> Vec<SimInstant> {
        self.season_start.iter().chain(&self.preseasons).copied().collect()
    }

    /// Season starts under the load model: two weeks before each opening match. Each
    /// comes with the day after the last day of training that can injure (the day after
    /// the club's last match of that season).
    fn seasons(&self, person: PersonId, team: TeamId) -> Vec<(i64, i64)> {
        let clubs = self.clubs(person);
        let here = self.ends(team);
        self.openings().iter().enumerate().map(|(k, &opening)| {
            // A player who has moved trains to the fixtures of the club he was at as the
            // season opened.
            let ends = clubs.map_or(here, |spells| self.ends(club_on(spells, opening)));
            let start = training::day_of(opening.seconds()) - 14;
            // A club in July's qualifying comes back sooner, but not before the season turns.
            // Whoever is there on 1 July does: a later move changes no day already trained.
            let early = self.loads.as_deref().filter(|loads| !loads.early.is_empty()).and_then(|loads| {
                let turn = *self.turns.get(k.checked_sub(1)?)?;
                let day = SimInstant::from_seconds(turn.seconds() + training::DAY / 2);
                let first = *loads.early.get(&clubs.map_or(team, |spells| club_on(spells, day)))?.get(k)?;
                Some((training::day_of(first.seconds()) - 14).max(training::day_of(turn.seconds()) + 1))
            });
            let start = early.map_or(start, |early| early.min(start));
            let floor = self.loads.as_deref()
                .and_then(|loads| loads.season_ends.get(k))
                .map_or(start, |end| training::day_of(end.seconds()) + 1);
            (start, ends.get(k).copied().unwrap_or(start).max(floor).max(start))
        }).collect()
    }

    /// The club's matches as this player saw them, with minutes from kick-offs before
    /// `at` (or all of them for `None`).
    fn fixtures(&self, person: PersonId, team: TeamId, at: Option<SimInstant>) -> Vec<training::Played> {
        let appearances = self.appearances(person);
        let minutes_at = |kickoff: SimInstant| {
            appearances.binary_search_by_key(&kickoff, |&(k, _)| k)
                .map_or(0, |i| appearances[i].1)
        };
        let schedule_of = |team: TeamId| self.loads.as_deref()
            .and_then(|loads| loads.schedule.get(&team))
            .map_or(&[][..], Vec::as_slice);
        // A player who has moved has each club's fixtures while he was there.
        let schedule: Vec<SimInstant> = match self.clubs(person) {
            Some(spells) => spells.iter().enumerate().flat_map(|(k, &(from, club))| {
                let until = spells.get(k + 1).map(|&(next, _)| next);
                schedule_of(club).iter().copied()
                    .filter(move |&kickoff| kickoff >= from && until.is_none_or(|until| kickoff < until))
            }).collect(),
            None => schedule_of(team).to_vec(),
        };
        schedule
            .iter()
            .map(|&kickoff| {
                let (lp, hs) = self.roles.get(&(person, kickoff)).copied().unwrap_or((1.0, 1.0));
                training::Played {
                    kickoff: kickoff.seconds(),
                    minutes: if at.is_none_or(|at| kickoff < at) { minutes_at(kickoff) } else { 0 },
                    lp,
                    hs,
                }
            })
            .collect()
    }

    /// Season burden on each day: his minutes in the 365 days before it.
    fn wear(&self, person: PersonId) -> impl Fn(i64) -> f64 + '_ {
        let appearances = self.appearances(person);
        let sums = minute_sums(appearances);
        move |day: i64| wear_on(appearances, &sums, day)
    }

    /// His club's matches with all his minutes, kept on his track until one is recorded.
    fn seen(&self, track: &mut Track, person: PersonId, team: TeamId) -> Arc<Seen> {
        track.seen.get_or_insert_with(|| {
            Arc::new(Seen {
                fixtures: self.fixtures(person, team, None),
                minutes: minute_sums(self.appearances(person)),
            })
        }).clone()
    }

    fn workload(&self, person: PersonId, team: TeamId) -> impl Fn(i64) -> training::Workload + '_ {
        let workloads_of = move |team: TeamId| self.loads.as_deref()
            .and_then(|loads| loads.workloads.get(&team))
            .map_or(&[][..], Vec::as_slice);
        let clubs = self.clubs(person);
        move |t: i64| {
            // A player who has moved trains to the workload of the club he is at that day.
            let team = clubs.map_or(team, |clubs| club_on(clubs, SimInstant::from_seconds(t)));
            workloads_of(team).iter().rev()
                .find(|&&(from, _)| from.seconds() <= t)
                .map_or(training::Workload::Normal, |&(_, w)| w)
        }
    }

    /// The care of the staff at the player's club at `t` (seconds).
    fn care(&self, person: PersonId, team: TeamId) -> impl Fn(i64) -> Care + '_ {
        let loads = self.loads.as_deref().filter(|loads| !loads.care.is_empty());
        let clubs = self.clubs(person);
        move |t: i64| {
            let at = SimInstant::from_seconds(t);
            let team = clubs.map_or(team, |clubs| club_on(clubs, at));
            let list = loads.and_then(|loads| loads.care.get(&team)).map_or(&[][..], Vec::as_slice);
            list.iter().rev().find(|(from, _)| *from <= at).map_or(Care::AVERAGE, |&(_, care)| care)
        }
    }

    /// The medical staff who looked after a player hurt at `at`.
    fn medics(&self, person: PersonId, at: SimInstant) -> medical::Staff {
        let team = self.loads.as_deref().and_then(|loads| loads.teams.get(&person)).copied().unwrap_or(TeamId::NONE);
        self.care(person, team)(at.seconds()).medical
    }

    /// The clubs of a player who has moved, from each date (`Loads::spells`).
    fn clubs(&self, person: PersonId) -> Option<&[(SimInstant, TeamId)]> {
        self.loads.as_deref().and_then(|loads| loads.spells.get(&person)).map(Vec::as_slice)
    }

    /// Whether injured players follow spec 04 §5.12's graded rehab (model 3).
    fn graded(&self) -> bool {
        self.loads.as_deref().is_some_and(|loads| loads.model >= 3)
    }

    /// Whether injuries have setbacks and the staff's clearance (model 4).
    fn recovers(&self) -> bool {
        self.loads.as_deref().is_some_and(|loads| loads.model >= 4)
    }

    /// A player's state at a session at `t` given his spells.
    fn fitness<'a>(&self, spells: impl Iterator<Item = &'a Spell>, t: i64) -> training::Fitness {
        let at = SimInstant::from_seconds(t);
        let Some(spell) = spells.filter(|spell| spell.covers(at)).max_by_key(|spell| spell.until) else {
            return training::Fitness::Fit;
        };
        if !self.graded() {
            return training::Fitness::Out;
        }
        // Rehab runs to the true healing date; a player the staff hold back after it
        // trains in the last phase.
        let length = (spell.healed.seconds() - spell.from.seconds()).max(1) as f64;
        training::Fitness::Rehab(((t - spell.from.seconds()) as f64 / length).min(1.0))
    }

    /// His injury risk at `at` against an average player's: what he was born with, his age
    /// and wear, and what past injuries left. None if he is new here, or before model 3.
    pub(crate) fn medical_risk(&self, person: PersonId, at: SimInstant, rng: &WorldRng) -> Option<f64> {
        self.loads.as_deref().filter(|loads| loads.model >= 3)?.people.get(&person)?;
        let spells = self.spells(person, at, rng);
        let profile = self.profile(person, at, &spells, self.wear(person)(training::day_of(at.seconds())), rng);
        Some(profile.susceptibility * profile.chronic * profile.kinds.iter().sum::<f64>() / profile.kinds.len() as f64)
    }

    /// A player's own injury risk at `at` from his spells so far and that day's season
    /// burden (model 3; neutral before it).
    fn profile(&self, person: PersonId, at: SimInstant, spells: &[Spell], wear: f64, rng: &WorldRng) -> medical::Profile {
        let Some(loads) = self.loads.as_deref().filter(|loads| loads.model >= 3) else {
            return medical::Profile::NEUTRAL;
        };
        let past: Vec<Spell> = spells.iter().filter(|spell| spell.until <= at).copied().collect();
        let sided = medical::sides(rng, person, &past, medical::recurrence_fit(loads.model));
        self.profile_sided(person, at, &sided, wear)
    }

    /// `profile` given the sides of the spells over by `at`.
    fn profile_sided(&self, person: PersonId, at: SimInstant, sided: &[(Spell, usize)], wear: f64) -> medical::Profile {
        let Some(loads) = self.loads.as_deref().filter(|loads| loads.model >= 3) else {
            return medical::Profile::NEUTRAL;
        };
        let (Some(&(susceptibility, age)), Some(since)) = (loads.people.get(&person), loads.since) else {
            return medical::Profile::NEUTRAL;
        };
        let years = (at.seconds() - since.seconds()) as f64 / (365.25 * DAY);
        let profile = medical::profile_from_sides(sided, susceptibility, age + years, wear, at, medical::recurrence_fit(loads.model));
        if self.recovers() {
            medical::Profile { burden: medical::BURDEN_FIT_RECOVERY, ..profile }
        } else {
            profile
        }
    }

    /// The player's track, run through the day before `to_day` (or further).
    fn track(&self, person: PersonId, team: TeamId, to_day: i64, rng: &WorldRng) -> Arc<Mutex<Track>> {
        // Every worker looks here at once, so only a new player's first question waits.
        let known = self.tracks.read().unwrap_or_else(|e| e.into_inner()).get(&person).cloned();
        let entry = known.unwrap_or_else(|| {
            self.tracks.write().unwrap_or_else(|e| e.into_inner()).entry(person).or_default().clone()
        });
        {
            let mut track = entry.lock().unwrap_or_else(|e| e.into_inner());
            if track.day < to_day || track.marks.is_empty() {
                self.extend(&mut track, person, team, to_day, rng);
            }
        }
        entry
    }

    /// Take over the matches an earlier history of the same career recorded, which must be
    /// the ones this one would have.
    pub fn inherit(&mut self, earlier: &mut History) {
        self.appearances = std::mem::take(&mut earlier.appearances);
        self.last_starters = std::mem::take(&mut earlier.last_starters);
        self.match_injuries = std::mem::take(&mut earlier.match_injuries);
        self.lineups = std::mem::take(&mut earlier.lineups);
        self.played_by = std::mem::take(&mut earlier.played_by);
        self.cards = std::mem::take(&mut earlier.cards);
        self.roles = std::mem::take(&mut earlier.roles);
        self.issued = std::mem::take(&mut earlier.issued);
        self.apart = std::mem::take(&mut earlier.apart);
        self.recorded = earlier.recorded;
    }

    /// Take over the tracks of an earlier history of the same career, each back to the
    /// season before what this one sees differently (a transfer, a new cup round, the
    /// next season's fixtures). Both must have recorded the same matches.
    pub fn adopt(&mut self, mut earlier: History) {
        if earlier.recorded != self.recorded {
            return;
        }
        let mut tracks = std::mem::take(earlier.tracks.get_mut().unwrap_or_else(|e| e.into_inner()));
        let (Some(new), Some(old)) = (self.loads.as_deref(), earlier.loads.as_deref()) else {
            return;
        };
        if new.model < 2 || (new.model, new.since) != (old.model, old.since) || self.season_start != earlier.season_start {
            return;
        }
        let mut clubs = BTreeMap::new();
        tracks.retain(|&person, entry| {
            if !new.teams.contains_key(&person)
                || old.people.get(&person) != new.people.get(&person)
                || earlier.joined.get(&person) != self.joined.get(&person)
            {
                return false;
            }
            let Some(day) = self.differs(&earlier, person, &mut clubs) else { return true };
            let Some(track) = Arc::get_mut(entry) else { return false };
            let track = track.get_mut().unwrap_or_else(|e| e.into_inner());
            track.seen = None;
            if track.day > day {
                match track.marks.iter().rposition(|mark| mark.day <= day) {
                    Some(k) => track.rewind(k),
                    None => return false,
                }
            }
            true
        });
        *self.tracks.get_mut().unwrap_or_else(|e| e.into_inner()) = tracks;
    }

    /// The first day a player's training could differ from the one `earlier` saw, `None`
    /// if none does. `clubs` keeps when each club's fixtures or workloads change.
    fn differs(&self, earlier: &History, person: PersonId, clubs: &mut BTreeMap<TeamId, Vec<i64>>) -> Option<i64> {
        let (new, old) = (self.loads.as_deref()?, earlier.loads.as_deref()?);
        let always = SimInstant::from_seconds(i64::MIN / 2);
        let stays = |loads: &Loads| match loads.spells.get(&person) {
            Some(spells) => spells.clone(),
            None => vec![(always, loads.teams.get(&person).copied().unwrap_or(TeamId::NONE))],
        };
        let (now, then) = (stays(new), stays(old));
        let mut first: Option<i64> = None;
        let mut note = |t: i64| first = Some(first.map_or(t, |known| known.min(t)));
        let mut turns: Vec<SimInstant> = now.iter().chain(&then).map(|&(from, _)| from).collect();
        turns.sort_unstable();
        turns.dedup();
        for (k, &from) in turns.iter().enumerate() {
            let club = club_on(&now, from);
            if club != club_on(&then, from) {
                note(from.seconds());
                break;
            }
            let until = turns.get(k + 1).map_or(i64::MAX, |next| next.seconds());
            let changes = clubs.entry(club).or_insert_with(|| changes(new, old, club));
            if let Some(&change) = changes.get(changes.partition_point(|&t| t < from.seconds())).filter(|&&t| t < until) {
                note(change);
                break;
            }
        }
        // The staff look no further ahead than four days (`training::planned`).
        let mut day = first.map(|t| training::day_of(t) - 4);
        let mut note = |t: i64| day = Some(day.map_or(t, |known| known.min(t)));
        let team = |loads: &Loads| loads.teams.get(&person).copied().unwrap_or(TeamId::NONE);
        let (now, then) = (self.seasons(person, team(new)), earlier.seasons(person, team(old)));
        for k in 0..now.len().max(then.len()) {
            match (now.get(k), then.get(k)) {
                (Some(a), Some(b)) if a == b => {}
                (Some(a), Some(b)) if a.0 == b.0 => note(a.1.min(b.1)),
                (Some(a), Some(b)) => note(a.0.min(b.0)),
                (Some(a), None) | (None, Some(a)) => note(a.0),
                (None, None) => unreachable!("one of them is as long as k"),
            }
        }
        day
    }

    /// Run these players' tracks up to `at` side by side, ahead of questions about them
    /// one at a time. Each is a pure function of what is recorded.
    pub fn prepare(&self, people: &[PersonId], at: SimInstant, rng: &WorldRng) {
        let Some(loads) = self.loads.as_deref().filter(|loads| loads.model >= 2) else {
            return;
        };
        let day = training::day_of(at.seconds());
        people.par_iter().for_each(|&person| {
            if let Some(&team) = loads.teams.get(&person) {
                self.track(person, team, day, rng);
            }
        });
    }

    fn extend(&self, track: &mut Track, person: PersonId, team: TeamId, to_day: i64, rng: &WorldRng) {
        let seasons = self.seasons(person, team);
        let Some(&(first, _)) = seasons.first() else {
            return;
        };
        if track.marks.is_empty() {
            *track = Track {
                day: first,
                budget: medical::training_budget(rng, person, 0),
                ..Track::default()
            };
        }
        let matches = self.match_injuries.get(&person).map_or(&[][..], Vec::as_slice);
        let seen = self.seen(track, person, team);
        let fixtures = &seen.fixtures;
        let appearances = self.appearances(person);
        let wear = |day: i64| wear_on(appearances, &seen.minutes, day);
        // The sides of the spells over by the last session, redrawn when another ends.
        let mut sided: (usize, Vec<(Spell, usize)>) = (0, Vec::new());
        let fit = self.loads.as_deref().map_or(0.0, |loads| medical::recurrence_fit(loads.model));
        let workload = self.workload(person, team);
        let care = self.care(person, team);
        let recovery = |t: i64| care(t).recovery;
        let graded = self.graded();
        let recovers = self.recovers();
        loop {
            let k = seasons.partition_point(|&(start, _)| start <= track.day) - 1;
            let (start, end) = seasons[k];
            if track.marks.len() == k {
                let covered = |spell: &Spell| spell.covers(SimInstant::from_seconds(start * training::DAY));
                let sharpness = match &track.load {
                    Some(load) if matches.iter().chain(&track.spells).any(covered) => {
                        load.sharpness.min(training::TRAINING_SHARPNESS)
                    }
                    _ => training::PRESEASON_SHARPNESS,
                };
                track.marks.push(Mark {
                    day: start,
                    sharpness,
                    hazard: track.hazard,
                    budget: track.budget,
                    count: track.count,
                    spells: track.spells.len(),
                    exposure: track.exposure,
                });
                track.load = Some(training::Load::preseason(start * training::DAY, sharpness));
                track.loaded_to = start;
            }
            if track.day >= to_day {
                break;
            }
            if track.day >= end {
                track.day = seasons.get(k + 1).map_or(to_day, |&(next, _)| next.min(to_day));
                continue;
            }
            let until = to_day.min(end);
            let own_last = fixtures.iter()
                .rev()
                .find(|f| f.minutes > 0 && training::day_of(f.kickoff) < track.day)
                .map(|f| f.kickoff);
            let found = RefCell::new(std::mem::take(&mut track.spells));
            let injured = |t: i64| self.fitness(matches.iter().chain(found.borrow().iter()), t);
            let (mut hazard, mut budget, mut count) = (track.hazard, track.budget, track.count);
            let mut exposure = track.exposure;
            let load = training::simulate(
                track.load.expect("a season was started"),
                track.day,
                until * training::DAY,
                fixtures,
                own_last,
                &injured,
                &workload,
                &recovery,
                &wear,
                |day, done| {
                    let at = SimInstant::from_seconds(day * training::DAY + medical::SESSION_SECOND);
                    let profile = if graded && done.volume > 0.0 {
                        let found = found.borrow();
                        let past = || matches.iter().chain(found.iter()).filter(|spell| spell.until <= at);
                        // Spells only join the list, so as many of them are the same ones.
                        let count = past().count();
                        if count != sided.0 {
                            let past: Vec<Spell> = past().copied().collect();
                            sided = (count, medical::sides(rng, person, &past, fit));
                        }
                        self.profile_sided(person, at, &sided.1, wear(day))
                    } else {
                        medical::Profile::NEUTRAL
                    };
                    let (h, load, hours) = medical::training_hazard(&done, &profile);
                    if done.session != training::Session::Rehab {
                        exposure.days += 1.0;
                    }
                    exposure.hours += hours;
                    exposure.loaded += hours * load;
                    hazard += h;
                    if hazard >= budget {
                        let spell = medical::training_spell(rng, person, count, day, load, &profile);
                        let spell = if recovers { medical::recover(rng, person, spell, care(spell.from.seconds()).medical) } else { spell };
                        found.borrow_mut().push(spell);
                        count += 1;
                        hazard = 0.0;
                        budget = medical::training_budget(rng, person, count);
                    }
                },
            );
            track.spells = found.into_inner();
            (track.hazard, track.budget, track.count) = (hazard, budget, count);
            track.exposure = exposure;
            track.load = Some(load);
            track.loaded_to = until;
            track.day = until;
        }
    }

    /// The staff's estimate at `at` of when a player out with `spell` will be cleared
    /// (`medical::estimate`): early, likely and late dates.
    pub fn estimate(&self, person: PersonId, spell: &Spell, at: SimInstant, rng: &WorldRng) -> [SimInstant; 3] {
        medical::estimate(rng, person, spell, at, self.medics(person, spell.from), self.burden())
    }

    /// The staff's diagnosis of a match injury: early, likely and late days out.
    pub fn diagnosis(&self, kickoff: SimInstant, injury: &medical::Injury, rng: &WorldRng) -> [f64; 3] {
        medical::diagnosis(rng, injury.person, injury.kind, injury.days, kickoff, self.medics(injury.person, kickoff), self.burden())
    }

    fn burden(&self) -> f64 {
        medical::burden(self.loads.as_deref().map_or(0, |loads| loads.model))
    }

    /// The injury a player is out with at `at`, if any.
    pub fn injury(&self, person: PersonId, at: SimInstant, rng: &WorldRng) -> Option<Spell> {
        self.spells(person, at, rng).into_iter().find(|spell| spell.covers(at))
    }

    /// Who started the team's latest recorded match.
    pub fn last_starters(&self, team: TeamId) -> BTreeSet<PersonId> {
        self.last_starters.get(&team).cloned().unwrap_or_default()
    }

    /// A team's side of the match it kicked off at `kickoff`: the opponent and who
    /// played for the team, with minutes.
    pub fn lineup(&self, kickoff: SimInstant, team: TeamId) -> Option<&(TeamId, Vec<(PersonId, u8)>)> {
        self.lineups.get(&(kickoff, team))
    }

    /// Players of `team` with a ban still to serve at `at` (`discipline`), and how many
    /// matches. Under discipline model 1 the club's own matches serve the bans its
    /// players were given, even after they leave; from model 2 a ban follows the player.
    pub fn suspended(&self, team: TeamId, at: SimInstant) -> BTreeMap<PersonId, u8> {
        if let Some(competitions) = &self.competitions {
            return self.suspended_apart(competitions, team, at);
        }
        // Start from the latest season's opening with `SERVED` of the club's matches since:
        // they have served every ban before it, and cautions start afresh there. A pool
        // club plays a few cup ties a season, so this can go back years.
        const SERVED: usize = 20;
        let from = self.preseasons.iter().copied()
            .filter(|&start| start < at)
            .filter(|&start| self.played_by.get(&team).is_some_and(|played| played.range(start..at).take(SERVED).count() == SERVED))
            .max()
            .unwrap_or(SimInstant::from_seconds(i64::MIN));
        let mut bans = crate::discipline::suspended(self.club_matches_since(team, from), at);
        let Some(stints) = self.stints.as_ref().filter(|stints| !stints.is_empty()) else {
            return bans;
        };
        // Players who have moved: only his club at `at` lists him, with every ban he was
        // given anywhere served by the matches of the club he was at for each.
        let club_at = |spells: &[(SimInstant, TeamId)], at: SimInstant| {
            spells.iter().rev().find(|(from, _)| *from <= at).map_or(TeamId::NONE, |&(_, club)| club)
        };
        bans.retain(|person, _| !stints.contains_key(person));
        for (&person, issued) in self.issued() {
            let Some(spells) = stints.get(&person).filter(|spells| club_at(spells, at) == team) else { continue };
            let remaining = self.still_to_serve(issued, spells, at);
            if remaining > 0 {
                bans.insert(person, remaining);
            }
        }
        bans
    }

    /// Whether `person`, at `team`, has a ban still to serve at `at`: `suspended` for one
    /// player, from his own bans alone.
    pub(crate) fn is_suspended(&self, person: PersonId, team: TeamId, at: SimInstant) -> bool {
        if let Some(competitions) = &self.competitions {
            return self.is_suspended_apart(competitions, person, team, at);
        }
        let Some(issued) = self.issued().get(&person) else { return false };
        match self.stints.as_ref().and_then(|stints| stints.get(&person)) {
            Some(spells) => {
                spells.iter().rev().find(|(from, _)| *from <= at).is_some_and(|&(_, club)| club == team)
                    && self.still_to_serve(issued, spells, at) > 0
            }
            None => {
                // He has been here all along (or bans stay with the club, model 1).
                let here: BTreeMap<_, _> = issued.iter().filter(|((_, club), _)| *club == team).map(|(&k, &v)| (k, v)).collect();
                self.still_to_serve(&here, &[(SimInstant::from_seconds(i64::MIN), team)], at) > 0
            }
        }
    }

    /// What a player who has changed clubs still has to serve at `at`: the bans he was
    /// `issued`, less his clubs' matches since each. The same as walking every match of
    /// his clubs (`discipline::following`), but over his bans, which are few.
    fn still_to_serve(&self, issued: &BTreeMap<(SimInstant, TeamId), u8>, spells: &[(SimInstant, TeamId)], at: SimInstant) -> u8 {
        let mut remaining = 0_u8;
        let mut since = SimInstant::from_seconds(i64::MIN);
        // His clubs' matches in `[from, to)`, as many as could matter.
        let served = |from: SimInstant, to: SimInstant, most: u8| -> u8 {
            let mut count = 0;
            for (k, &(start, club)) in spells.iter().enumerate() {
                let (start, end) = (start.max(from), spells.get(k + 1).map_or(to, |next| next.0.min(to)));
                if start < end && club != TeamId::NONE {
                    count += self.played_by.get(&club).map_or(0, |played| played.range(start..end).take(usize::from(most)).count());
                }
            }
            count.min(usize::from(most)) as u8
        };
        for (&(kickoff, _), &ban) in issued.range(..(at, TeamId(0))) {
            // The match he was banned in serves a match of the bans before it.
            let after = SimInstant::from_seconds(kickoff.seconds() + 1);
            remaining = (remaining - served(since, after, remaining)).saturating_add(ban);
            since = after;
        }
        remaining - served(since, at, remaining)
    }

    /// `suspended` as defined, walking every match of the career.
    #[cfg(test)]
    pub(crate) fn suspended_by_walk(&self, team: TeamId, at: SimInstant) -> BTreeMap<PersonId, u8> {
        let mut bans = crate::discipline::suspended(self.club_matches(team), at);
        let club_at = |spells: &[(SimInstant, TeamId)], at: SimInstant| {
            spells.iter().rev().find(|(from, _)| *from <= at).map_or(TeamId::NONE, |&(_, club)| club)
        };
        for (&person, spells) in self.stints.iter().flatten() {
            bans.remove(&person);
            let Some(issued) = self.issued().get(&person).filter(|_| club_at(spells, at) == team) else { continue };
            let matches = self.lineups.keys().map(|&(kickoff, club)| {
                (kickoff, club != TeamId::NONE && club_at(spells, kickoff) == club, issued.get(&(kickoff, club)).copied().unwrap_or(0))
            });
            let remaining = crate::discipline::following(matches, at);
            if remaining > 0 {
                bans.insert(person, remaining);
            }
        }
        bans
    }

    /// Every ban issued in the recorded matches, by player (discipline model 2).
    fn issued(&self) -> &BTreeMap<PersonId, BTreeMap<(SimInstant, TeamId), u8>> {
        self.issued.get_or_init(|| {
            let teams: BTreeSet<TeamId> = self.cards.keys().map(|&(_, team)| team).collect();
            let mut issued: BTreeMap<PersonId, BTreeMap<(SimInstant, TeamId), u8>> = BTreeMap::new();
            for team in teams {
                for (kickoff, person, matches) in crate::discipline::issued(self.club_matches(team)) {
                    *issued.entry(person).or_default().entry((kickoff, team)).or_default() += matches;
                }
            }
            issued
        })
    }

    /// A club's league matches in kick-off order, with their seasons and cards.
    fn club_matches(&self, team: TeamId) -> impl Iterator<Item = crate::discipline::ClubMatch<'_>> {
        self.club_matches_since(team, SimInstant::from_seconds(i64::MIN))
    }

    /// How many league matches a club has played since `from`.
    pub(crate) fn league_matches_since(&self, team: TeamId, from: SimInstant) -> usize {
        self.played_by.get(&team).map_or(0, |played| played.range(from..).count())
    }

    fn club_matches_since(&self, team: TeamId, from: SimInstant) -> impl Iterator<Item = crate::discipline::ClubMatch<'_>> {
        self.played_by.get(&team).into_iter().flat_map(move |played| played.range(from..))
            .map(move |&kickoff| crate::discipline::ClubMatch {
                kickoff,
                season: self.season_at(kickoff),
                cards: self.cards.get(&(kickoff, team)).map_or(&[][..], Vec::as_slice),
            })
    }

    /// A club's kick-offs from just after `from` up to `until`, in order.
    pub(crate) fn kickoffs(&self, team: TeamId, from: SimInstant, until: SimInstant) -> impl Iterator<Item = SimInstant> + '_ {
        let after = SimInstant::from_seconds(from.seconds() + 1);
        let span = (after < until).then(|| after..until);
        self.played_by.get(&team).zip(span).into_iter().flat_map(|(played, span)| played.range(span).copied())
    }

    pub fn appearances(&self, person: PersonId) -> &[(SimInstant, u8)] {
        self.appearances.get(&person).map_or(&[], Vec::as_slice)
    }

    /// A player's state at `at`. With the training rule it comes from the load model and
    /// his club's (`team`) fixtures; otherwise from M1's appearance debt.
    pub fn readiness(&self, person: PersonId, team: TeamId, at: SimInstant, rng: &WorldRng) -> Readiness {
        if self.loads.is_some() {
            let load = self.load_at(person, team, at, rng);
            let profile = if self.graded() {
                let spells = self.spells(person, at, rng);
                self.profile(person, at, &spells, self.wear(person)(training::day_of(at.seconds())), rng)
            } else {
                medical::Profile::NEUTRAL
            };
            return Readiness {
                condition: load.condition(),
                sharpness: load.sharpness,
                reported: reported(load.condition(), rng, person, at),
                risk: crate::medical::kickoff_load(load.condition(), Some(load.spike())),
                profile,
                confidence: 0.0,
            };
        }
        let spells = self.spells(person, at, rng);
        let mut debt = TRAINING_DEBT;
        let mut sharpness = PRESEASON_SHARPNESS;
        let mut last = self.season_start;
        let mut preseasons = self.preseasons.iter().copied().filter(|&p| p <= at).peekable();
        // Sharpness up to `until`, restoring it at each pre-season the player is fit for.
        let mut carry = |sharpness: f64, last: &mut Option<SimInstant>, until: SimInstant| {
            let mut sharpness = sharpness;
            while let Some(opening) = preseasons.next_if(|&p| p <= until) {
                sharpness = between(sharpness, *last, opening, &spells);
                if !spells.iter().any(|spell| spell.covers(opening)) {
                    sharpness = sharpness.max(PRESEASON_SHARPNESS);
                }
                *last = Some(opening);
            }
            between(sharpness, *last, until, &spells)
        };
        for &(kickoff, minutes) in self.appearances(person) {
            if kickoff >= at {
                break;
            }
            let minutes = f64::from(minutes);
            debt += MATCH_DEBT * minutes / 90.0 * libm::exp2(-days(kickoff, at) / HALF_LIFE_DAYS);
            sharpness = carry(sharpness, &mut last, kickoff);
            sharpness += (100.0 - sharpness) * (1.0 - libm::exp(-minutes / SHARPNESS_MINUTES));
            last = Some(kickoff);
        }
        let sharpness = carry(sharpness, &mut last, at);
        let condition = 100.0 * (1.0 - debt / (debt + DEBT_SCALE));
        Readiness {
            condition,
            sharpness,
            reported: reported(condition, rng, person, at),
            risk: crate::medical::kickoff_load(condition, None),
            profile: medical::Profile::NEUTRAL,
            confidence: 0.0,
        }
    }

    /// `load` without the days: where the track has kept the load at an earlier day of
    /// this season, run on from there.
    fn load_at(&self, person: PersonId, team: TeamId, at: SimInstant, rng: &WorldRng) -> training::Load {
        if self.loads.as_deref().is_some_and(|loads| loads.model < 2) {
            return self.load_model_1(person, team, at, rng, |_, _| {}).0;
        }
        let day = training::day_of(at.seconds());
        let track = self.track(person, team, day, rng);
        let mut track = track.lock().unwrap_or_else(|e| e.into_inner());
        self.run_load(&mut track, person, team, at, true, |_, _| {}).0
    }

    /// Run the load model for a player of `team` up to `at`; `each` sees every day's
    /// session. Each season starts from pre-season two weeks before its opening match
    /// (sharpness carried down if he is injured then), and the season burden on each day
    /// is his minutes in the 365 days before it.
    pub fn load(
        &self,
        person: PersonId,
        team: TeamId,
        at: SimInstant,
        rng: &WorldRng,
        each: impl FnMut(i64, training::DayLoad),
    ) -> (training::Load, i64) {
        let loads = self.loads.as_deref().expect("the load model needs its inputs");
        if loads.model < 2 {
            return self.load_model_1(person, team, at, rng, each);
        }
        let day = training::day_of(at.seconds());
        let track = self.track(person, team, day, rng);
        let mut track = track.lock().unwrap_or_else(|e| e.into_inner());
        self.run_load(&mut track, person, team, at, false, each)
    }

    /// Run the load up to `at` from the season's pre-season, or with `resume` from as far
    /// as the track has run it. Days before `at`'s own are the same either way.
    fn run_load(
        &self,
        track: &mut Track,
        person: PersonId,
        team: TeamId,
        at: SimInstant,
        resume: bool,
        each: impl FnMut(i64, training::DayLoad),
    ) -> (training::Load, i64) {
        let day = training::day_of(at.seconds());
        let seen = self.seen(track, person, team);
        let (from_day, sharpness) = match track.marks.iter().rev().find(|mark| mark.day <= day) {
            Some(mark) => (mark.day, mark.sharpness),
            None => (day - 14, training::PRESEASON_SHARPNESS),
        };
        let (start_day, start) = match track.load {
            Some(load) if resume && (from_day..=day).contains(&track.loaded_to) => (track.loaded_to, load),
            _ => (from_day, training::Load::preseason(from_day * training::DAY, sharpness)),
        };
        let matches = self.match_injuries.get(&person).map_or(&[][..], Vec::as_slice);
        let spells: Vec<&Spell> = matches.iter().chain(&track.spells).filter(|s| s.from < at).collect();
        // Matches from `at` on have not been played: no minutes in them.
        let unplayed;
        let ahead = seen.fixtures.iter().any(|f| f.kickoff >= at.seconds() && f.minutes > 0);
        let fixtures = if ahead {
            unplayed = self.fixtures(person, team, Some(at));
            &unplayed
        } else {
            &seen.fixtures
        };
        let own_last = fixtures.iter()
            .rev()
            .find(|f| f.minutes > 0 && training::day_of(f.kickoff) < start_day)
            .map(|f| f.kickoff);
        let injured = |t: i64| self.fitness(spells.iter().copied(), t);
        let appearances = self.appearances(person);
        let load = training::simulate(
            start,
            start_day,
            at.seconds(),
            fixtures,
            own_last,
            &injured,
            &self.workload(person, team),
            &|t| self.care(person, team)(t).recovery,
            &|day| wear_on(appearances, &seen.minutes, day),
            each,
        );
        (load, from_day)
    }
}

impl History {
    /// Training model 1: each season from pre-season (or from the start of an injury that
    /// spans its opening), M1's training injuries, and the season burden from his minutes
    /// in the 365 days before `at`.
    fn load_model_1(
        &self,
        person: PersonId,
        team: TeamId,
        at: SimInstant,
        rng: &WorldRng,
        each: impl FnMut(i64, training::DayLoad),
    ) -> (training::Load, i64) {
        let spells = self.spells(person, at, rng);
        let opening = self.preseasons.iter().copied().filter(|&p| p <= at).max()
            .or(self.season_start)
            .unwrap_or(at)
            .min(at);
        let mut start = opening.seconds() - 14 * training::DAY;
        let mut sharpness = training::PRESEASON_SHARPNESS;
        if let Some(spell) = spells.iter().find(|spell| spell.covers(opening)) {
            start = start.min(spell.from.seconds());
            sharpness = training::TRAINING_SHARPNESS;
        }
        let from_day = training::day_of(start);
        let appearances = self.appearances(person);
        let own_last = appearances.iter().rev()
            .find(|&&(kickoff, minutes)| minutes > 0 && training::day_of(kickoff.seconds()) < from_day)
            .map(|&(kickoff, _)| kickoff.seconds());
        let year = at.seconds() - 365 * training::DAY;
        let minutes: f64 = appearances.iter()
            .filter(|&&(kickoff, _)| kickoff.seconds() >= year && kickoff < at)
            .map(|&(_, minutes)| f64::from(minutes))
            .sum();
        let wear = training::wear(minutes);
        let injured = |t: i64| self.fitness(spells.iter(), t);
        let load = training::simulate(
            training::Load::preseason(from_day * training::DAY, sharpness),
            from_day,
            at.seconds(),
            &self.fixtures(person, team, Some(at)),
            own_last,
            &injured,
            &self.workload(person, team),
            &|t| self.care(person, team)(t).recovery,
            &|_| wear,
            each,
        );
        (load, from_day)
    }
}

impl Track {
    /// Back to the start of season `k`.
    fn rewind(&mut self, k: usize) {
        let mark = self.marks[k];
        self.marks.truncate(k + 1);
        self.spells.truncate(mark.spells);
        (self.hazard, self.budget, self.count) = (mark.hazard, mark.budget, mark.count);
        self.exposure = mark.exposure;
        self.day = mark.day;
        self.load = Some(training::Load::preseason(mark.day * training::DAY, mark.sharpness));
        self.loaded_to = mark.day;
    }
}

fn minute_sums(appearances: &[(SimInstant, u8)]) -> Vec<f64> {
    let mut sums = Vec::with_capacity(appearances.len() + 1);
    sums.push(0.0);
    for &(_, minutes) in appearances {
        sums.push(sums[sums.len() - 1] + f64::from(minutes));
    }
    sums
}

/// Season burden on `day` from `appearances` and their `minute_sums`.
fn wear_on(appearances: &[(SimInstant, u8)], sums: &[f64], day: i64) -> f64 {
    let before = |t: i64| appearances.partition_point(|&(kickoff, _)| kickoff.seconds() < t);
    training::wear(sums[before(day * training::DAY)] - sums[before((day - 365) * training::DAY)])
}

fn days(from: SimInstant, to: SimInstant) -> f64 {
    (to.seconds() - from.seconds()) as f64 / DAY
}

/// Sharpness between two matches: time out injured costs it, otherwise it drifts down to
/// the training floor after five days without a match.
fn between(sharpness: f64, last: Option<SimInstant>, at: SimInstant, spells: &[Spell]) -> f64 {
    let Some(from) = last else {
        return sharpness;
    };
    let mut injured = 0.0;
    let mut back = None;
    for spell in spells {
        let start = spell.from.max(from);
        let end = spell.until.min(at);
        if start < end {
            injured += days(start, end);
            back = Some(end);
        }
    }
    let Some(back) = back else {
        return idle(sharpness, last, at);
    };
    let low = (sharpness - IDLE_LOSS_PER_DAY * injured).max(INJURED_FLOOR);
    if low >= TRAINING_SHARPNESS {
        return low;
    }
    TRAINING_SHARPNESS - (TRAINING_SHARPNESS - low) * libm::pow(RETURN_RATE, days(back, at))
}

fn idle(sharpness: f64, last: Option<SimInstant>, at: SimInstant) -> f64 {
    let Some(last) = last else {
        return sharpness;
    };
    let idle_days = (days(last, at) - IDLE_GRACE_DAYS).max(0.0);
    if sharpness > TRAINING_SHARPNESS {
        (sharpness - IDLE_LOSS_PER_DAY * idle_days).max(TRAINING_SHARPNESS)
    } else {
        sharpness
    }
}

/// The staff's condition report: truth plus their daily error.
fn reported(condition: f64, rng: &WorldRng, person: PersonId, at: SimInstant) -> f64 {
    let day = at.seconds().div_euclid(86_400) as u64;
    (condition + REPORT_NOISE * normal(rng, person.0, day)).clamp(0.0, 100.0)
}

fn normal(rng: &WorldRng, person: u64, day: u64) -> f64 {
    let first = 1.0 - crate::engine::unit(rng.draw(TRAIN, person, day, CONDITION_REPORT_NOISE, 0));
    let second = crate::engine::unit(rng.draw(TRAIN, person, day, CONDITION_REPORT_NOISE, 1));
    libm::sqrt(-2.0 * libm::log(first)) * libm::cos(std::f64::consts::TAU * second)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Appearance, TeamId};

    fn match_at(day: i64) -> (SimInstant, PlayedFixture) {
        (
            SimInstant::from_seconds(day * 86_400 + 15 * 3_600),
            PlayedFixture {
                appearances: vec![Appearance {
                    person: PersonId(1),
                    team: TeamId(1),
                    minutes: 90,
                }],
                shots: Vec::new(),
                substitutions: Vec::new(),
                injuries: Vec::new(),
                v2: None,
            },
        )
    }

    fn condition_after(days: &[i64], kickoff: i64) -> Readiness {
        let mut history = History::new(Some(SimInstant::from_seconds(0)));
        for &day in days {
            let (at, played) = match_at(day);
            history.record(at, &played, &WorldRng::new(1));
        }
        history.readiness(PersonId(1), TeamId(1), match_at(kickoff).0, &WorldRng::new(1))
    }

    #[test]
    fn condition_follows_the_spec_targets() {
        let rested = condition_after(&[], 10).condition;
        let weekly = condition_after(&[3], 10).condition;
        let congested = condition_after(&[3, 7], 10).condition;
        let after_match = condition_after(&[10], 10).condition;
        assert!((85.0..87.0).contains(&rested), "rested {rested}");
        // Regular starters kick off at 82-90 on a one-match week.
        assert!((82.0..90.0).contains(&weekly), "weekly {weekly}");
        // A third match in eight days starts about 5 points lower (see HALF_LIFE_DAYS).
        let gap = weekly - congested;
        assert!((4.5..8.0).contains(&gap), "congestion gap {gap}");
        // Recovered to at least 80 within 72 hours of a full match (spec 04 target).
        let recovered = condition_after(&[7], 10).condition;
        assert!(recovered >= 80.0, "72h recovery {recovered}");
        assert!(after_match > recovered, "only earlier matches count");
    }

    #[test]
    fn time_out_injured_costs_sharpness_until_training_restores_it() {
        let mut history = History::new(Some(SimInstant::from_seconds(0)));
        let (at, mut played) = match_at(0);
        played.injuries.push(crate::Injury {
            person: PersonId(1),
            second: 600,
            kind: crate::InjuryKind::Hamstring,
            days: 40,
            removed: true,
        });
        history.record(at, &played, &WorldRng::new(1));
        let sharpness = |day: i64| {
            history.readiness(PersonId(1), TeamId(1), match_at(day).0, &WorldRng::new(1)).sharpness
        };
        assert!(history.injury(PersonId(1), match_at(20).0, &WorldRng::new(1)).is_some());
        let back = sharpness(41);
        assert!((45.0..65.0).contains(&back), "on return {back}");
        assert!(sharpness(60) > back + 5.0, "training restores sharpness");
        assert!(sharpness(60) < TRAINING_SHARPNESS);
    }

    #[test]
    fn sharpness_rewards_minutes_and_fades_without_them() {
        let regular = condition_after(&[0, 7, 14, 21], 28).sharpness;
        let idle = condition_after(&[0], 60).sharpness;
        assert!(regular > 86.0, "regular {regular}");
        assert_eq!(idle, TRAINING_SHARPNESS);
        let reported = condition_after(&[], 10);
        assert!((reported.reported - reported.condition).abs() < 20.0);
    }

    /// The load model's training injuries are a pure function of what is recorded: a
    /// season asked about before every match (and once far ahead, which a later match
    /// rewinds) gives the same spells and readiness as one asked only at the end.
    #[test]
    fn training_injuries_replay_however_the_track_is_asked() {
        let team = TeamId(1);
        let kickoffs: Vec<SimInstant> = (0..38).map(|week| match_at(week * 7).0).collect();
        let players: Vec<PersonId> = (1..=30).map(PersonId).collect();
        let played = || PlayedFixture {
            appearances: players[..14].iter().enumerate()
                .map(|(i, &person)| Appearance { person, team, minutes: if i < 11 { 90 } else { 30 } })
                .collect(),
            shots: Vec::new(),
            substitutions: Vec::new(),
            injuries: Vec::new(),
            v2: None,
        };
        let new = || History::new(Some(kickoffs[0])).with_loads(Loads {
            schedule: [(team, kickoffs.clone())].into(),
            workloads: BTreeMap::new(),
            care: BTreeMap::new(),
            teams: players.iter().map(|&person| (person, team)).collect(),
            model: training::MODEL,
            people: players.iter().map(|&person| (person, (1.0 + 0.02 * person.0 as f64, 24.0 + person.0 as f64 / 3.0))).collect(),
            since: Some(kickoffs[0]),
            spells: BTreeMap::new(),
            season_ends: Vec::new(),
            early: BTreeMap::new(),
        });
        let rng = WorldRng::new(7);
        let end = SimInstant::from_seconds(kickoffs[37].seconds() + 7 * 86_400);
        let mut live = new();
        for (week, &kickoff) in kickoffs.iter().enumerate() {
            for &person in &players {
                live.spells(person, kickoff, &rng);
                live.readiness(person, team, kickoff, &rng);
                if week == 10 {
                    live.spells(person, end, &rng);
                }
            }
            live.record(kickoff, &played(), &rng);
        }
        let mut whole = new();
        for &kickoff in &kickoffs {
            whole.record(kickoff, &played(), &rng);
        }
        let mut training = 0;
        for &person in &players {
            let spells = live.spells(person, end, &rng);
            assert_eq!(spells, whole.spells(person, end, &rng));
            assert_eq!(live.readiness(person, team, end, &rng), whole.readiness(person, team, end, &rng));
            // Running on from the track's kept load is running the season again.
            for at in [kickoffs[20], kickoffs[37], end, SimInstant::from_seconds(end.seconds() + 40 * 86_400)] {
                let full = live.load(person, team, at, &rng, |_, _| {}).0;
                assert_eq!(live.load_at(person, team, at, &rng), full);
                assert_eq!(whole.load_at(person, team, at, &rng), full);
            }
            training += spells.iter().filter(|spell| !spell.in_match).count();
            assert!(spells.windows(2).all(|pair| pair[0].until <= pair[1].from));
        }
        // About 220 hours a player-season at 3.4 per 1,000 h: roughly 0.7 each.
        assert!((8..=40).contains(&training), "{training}");
    }
}

/// The club in `spells` (each from its date, oldest first) at `at`.
/// Every moment `team`'s fixtures, workloads or staff's care differ between two histories, ascending.
fn changes(new: &Loads, old: &Loads, team: TeamId) -> Vec<i64> {
    fn apart<T: Ord + Copy>(a: Option<&Vec<T>>, b: Option<&Vec<T>>, at: impl Fn(T) -> SimInstant) -> Vec<i64> {
        let set = |list: Option<&Vec<T>>| list.into_iter().flatten().copied().collect::<BTreeSet<T>>();
        set(a).symmetric_difference(&set(b)).map(|&x| at(x).seconds()).collect()
    }
    let mut out = apart(new.schedule.get(&team), old.schedule.get(&team), |kickoff| kickoff);
    let workloads = |loads: &Loads| loads.workloads.get(&team)
        .map(|set| set.iter().map(|&(from, workload)| (from, workload as u8)).collect::<Vec<_>>());
    out.extend(apart(workloads(new).as_ref(), workloads(old).as_ref(), |(from, _)| from));
    // Either list may run further than the other: what they say of a day both reach decides.
    let care = |loads: &Loads| loads.care.get(&team).cloned().unwrap_or_default();
    let (new, old) = (care(new), care(old));
    let on = |list: &[(SimInstant, Care)], at| list.iter().rev().find(|(from, _)| *from <= at).map(|&(_, care)| care);
    out.extend(new.iter().chain(&old).map(|&(from, _)| from).filter(|&at| on(&new, at) != on(&old, at)).map(|at| at.seconds()));
    out.sort_unstable();
    out
}

fn club_on(spells: &[(SimInstant, TeamId)], at: SimInstant) -> TeamId {
    let k = spells.partition_point(|&(from, _)| from <= at);
    spells[k.saturating_sub(1)].1
}
