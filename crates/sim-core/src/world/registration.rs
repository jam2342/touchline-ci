//! Squad lists, homegrown players and work permits (market model 5,
//! `planning/m5-market-plan.md`, step T6). Nothing here is stored but the manager's own
//! choices: a player's country, when he came to the country, his list place and his
//! endorsement are read off the seed, his moves and his matches each time.

use crate::fmath::Exact as _;
use std::collections::{BTreeMap, BTreeSet};

use chrono::Datelike;
use serde::Serialize;

use super::abroad::ABROAD;
use super::contracts::next_review;
use super::european::lists::{EuropeList, EuropePlace};
use super::{EventKind, SimInstant, World, WorldError, season_of};
use crate::attributes::{SeedProvenance, Trained};
use crate::condition::History;
use crate::contract;
use crate::market::country::{self, Country};
use crate::market::permits::{self, Finish, Limits, Permit, Record, Run};
use crate::market::{Reply, SUB_MARKET};
use crate::{MatchdayState, PersonId, Player, Position, TeamId};

const DAY: i64 = 86_400;
const YEAR: f64 = 365.25 * DAY as f64;
/// The age a boy an academy brings up is first registered, for the homegrown count.
const BOY: f64 = 12.0;

/// One of a club's players, as the league's list and the FA have him.
#[derive(Clone, Debug, Serialize)]
pub struct RegisteredRow {
    pub person: PersonId,
    pub name: String,
    pub position: Position,
    pub age: f64,
    pub estimate: u8,
    pub nation: String,
    pub homegrown: bool,
    /// Too young to need a place on the list.
    pub free: bool,
    /// On the list, or free to play without one.
    pub listed: bool,
    /// The manager leaves him out if anyone must be.
    pub left_out: bool,
    /// Holds one of the club's places for players short of an endorsement.
    pub place: bool,
    pub loaned: bool,
    /// Three years at this club between 15 and 21, which UEFA's list asks of four.
    pub club_trained: bool,
    /// His place on UEFA's list, at a club in one of its league phases.
    pub europe: Option<EuropePlace>,
}

/// A club's squad list, as it stands or as it would be sent in.
#[derive(Clone, Debug, Serialize)]
pub struct RegistrationView {
    pub club: String,
    pub division: Option<u8>,
    pub limits: Limits,
    /// When the list in force was sent in; `None` before the season's first.
    pub filed: Option<SimInstant>,
    /// When the next is due.
    pub due: SimInstant,
    pub players: usize,
    pub others: usize,
    /// The club's places for players short of an endorsement, and those taken.
    pub places: u8,
    pub taken: usize,
    /// The share of last season's league minutes its English players had.
    pub english: Option<f64>,
    /// The country's own players in the squad, those trained there, and those from outside
    /// the European Union and its agreements.
    pub nation: &'static str,
    pub natives: usize,
    pub trained: usize,
    pub outsiders: usize,
    /// The list's players of other countries, and those of them born since 1 January of the
    /// year 23 before the season's.
    pub foreigners: usize,
    pub young: usize,
    /// The players from outside who came from abroad this season, and the most who may; none
    /// where no league here limits them.
    pub arrivals: Option<(usize, usize)>,
    /// The fewest natives and homegrown players it must keep: the league's, or what it
    /// opened with if that was fewer.
    pub keeps: (usize, usize),
    /// Whether players here need work permits.
    pub permits: bool,
    /// UEFA's list, for a club in one of its league phases.
    pub europe: Option<EuropeList>,
    pub rows: Vec<RegisteredRow>,
}

/// What it would take to register another club's player here.
#[derive(Clone, Debug, Serialize)]
pub struct PapersRow {
    pub nation: String,
    pub homegrown: bool,
    pub permit: Permit,
    /// Whether the club may sign him, and has a place for him on its list.
    pub allowed: bool,
    pub listed: bool,
}

/// What a club has room to register.
#[derive(Clone, Copy, Debug)]
pub(super) struct Room {
    /// Its league's list, for the season it is in.
    limits: Limits,
    season: u16,
    /// Places left on it.
    players: usize,
    others: usize,
    outsiders: usize,
    /// Its own country's players and its homegrown ones, over or under the fewest it needs.
    natives: isize,
    trained: isize,
    /// The players of other countries on the list, and the young ones among them.
    foreigners: usize,
    young: usize,
    /// The outsiders who may still come from abroad this season, and which countries' one
    /// player beyond them has come.
    arrivals: usize,
    most: usize,
    extras: [bool; 2],
    /// Free places for players short of an endorsement.
    pub places: usize,
    /// The players over the list's places: all, those who are not homegrown and outsiders.
    over: [usize; 3],
}

/// The players a club may lose where its league asks for none.
const FREE: isize = isize::MAX / 2;

impl Room {
    /// No rule applies.
    pub const OPEN: Room = Room {
        limits: country::NO_LIST, season: 0, players: usize::MAX, others: usize::MAX, outsiders: usize::MAX, natives: FREE, trained: FREE,
        foreigners: 0, young: 0, arrivals: usize::MAX, most: usize::MAX, extras: [false; 2], places: usize::MAX,
        over: [0; 3],
    };

    /// Whether he needs a place on the list here.
    fn senior(&self, papers: &Papers) -> bool {
        self.limits.needs_place(self.season, papers.born, papers.native)
    }

    fn is_young(&self, papers: &Papers) -> bool {
        papers.born >= i32::from(self.season) - permits::YOUNG
    }

    /// Whether his coming from abroad uses his country's own place.
    fn extra(&self, papers: &Papers) -> Option<usize> {
        papers.arrives.flatten().filter(|&k| !self.extras[k])
    }

    /// What is left once he has signed.
    pub fn take(&mut self, papers: &Papers) {
        let senior = self.senior(papers);
        self.players = self.players.saturating_sub(usize::from(senior));
        self.others = self.others.saturating_sub(usize::from(senior && !papers.homegrown));
        if senior && !papers.native {
            self.foreigners += 1;
            self.young += usize::from(self.is_young(papers));
        }
        match self.extra(papers) {
            Some(k) => self.extras[k] = true,
            None => self.arrivals = self.arrivals.saturating_sub(usize::from(papers.arrives.is_some())),
        }
        self.outsiders = self.outsiders.saturating_sub(usize::from(papers.outsider));
        self.natives += isize::from(papers.native);
        self.trained += isize::from(papers.homegrown);
        self.places = self.places.saturating_sub(usize::from(matches!(papers.permit, Permit::Place(_))));
    }

    /// What there would be if one of the club's own were not on its list.
    pub fn without(mut self, papers: &Papers) -> Room {
        let senior = self.senior(papers);
        let mut gone = |left: &mut usize, k: usize, one: bool| {
            if one && self.over[k] > 0 {
                self.over[k] -= 1;
            } else {
                *left = left.saturating_add(usize::from(one));
            }
        };
        gone(&mut self.players, 0, senior);
        gone(&mut self.others, 1, senior && !papers.homegrown);
        gone(&mut self.outsiders, 2, papers.outsider);
        if senior && !papers.native {
            self.foreigners = self.foreigners.saturating_sub(1);
            self.young = self.young.saturating_sub(usize::from(self.is_young(papers)));
        }
        self
    }

    /// Whether the club may sign him and play him.
    pub fn takes(&self, papers: &Papers) -> bool {
        self.lists(papers) && papers.permit.allows(self.places)
    }

    /// Whether the list has a place for a player.
    pub fn lists(&self, papers: &Papers) -> bool {
        let listed = self.players > 0
            && (papers.homegrown || self.others > 0)
            && (papers.native || self.limits.takes_foreigner(self.foreigners, self.young, self.is_young(papers)));
        (!self.senior(papers) || listed)
            && self.may_come(papers)
            && (!papers.outsider || self.outsiders > 0)
            && (papers.native || self.natives >= 0)
            && (papers.homegrown || self.trained >= 0)
    }

    /// Whether the season's arrivals from abroad leave him a place.
    fn may_come(&self, papers: &Papers) -> bool {
        papers.arrives.is_none() || self.arrivals > 0 || self.extra(papers).is_some()
    }

    /// Whether the club can let a player go and keep the natives and homegrown players its
    /// league asks for.
    pub fn spares(&self, papers: &Papers) -> bool {
        (!papers.native || self.natives > 0) && (!papers.homegrown || self.trained > 0)
    }
}

/// What a new club would need to register a player.
#[derive(Clone, Copy, Debug)]
pub(super) struct Papers {
    /// The year he was born.
    pub born: i32,
    pub homegrown: bool,
    /// One of the country's own, or from outside the Union and its agreements.
    pub native: bool,
    pub outsider: bool,
    /// Set if he is an outsider who would come from abroad, where the leagues here limit
    /// those, with the place in `Country::extras` of his country.
    pub arrives: Option<Option<usize>>,
    pub permit: Permit,
}

impl Papers {
    pub const NONE: Papers = Papers { born: i32::MAX, homegrown: true, native: true, outsider: false, arrives: None, permit: Permit::Free };
}

fn london(year: i32, month: u32, day: u32) -> SimInstant {
    crate::calendar::instant(chrono::NaiveDate::from_ymd_opt(year, month, day).and_then(|d| d.and_hms_opt(0, 0, 0)).expect("a date"))
}

/// When the squad list in force at `at` was sent in: once the summer window has shut, at
/// each January review, and when that window shuts. Nobody needs a place in July or August.
fn filed(at: SimInstant) -> Option<SimInstant> {
    let day = at.to_london().date();
    match day.month() {
        7 | 8 => None,
        9..=12 => Some(london(day.year(), 9, 1)),
        2..=6 => Some(london(day.year(), 2, 1)),
        _ => {
            let mut latest = london(day.year() - 1, 9, 1);
            let mut review = next_review(SimInstant::from_seconds(london(day.year(), 1, 1).seconds() - 1));
            while review <= at {
                latest = review;
                review = next_review(review);
            }
            Some(latest)
        }
    }
}

/// When a club next sends one in.
fn due(at: SimInstant) -> SimInstant {
    let day = at.to_london().date();
    match day.month() {
        2..=8 => london(day.year(), 9, 1),
        9..=12 => next_review(SimInstant::from_seconds(london(day.year() + 1, 1, 1).seconds() - 1)),
        _ => next_review(at).min(london(day.year(), 2, 1)),
    }
}

/// Whether a player came from a club abroad (`World::foreign_lots`), by his id.
pub(super) fn from_abroad(person: PersonId) -> bool {
    contract::joined_from_outside(person) == Some(true) && (person.0 >> 8) & 0xffff >= ABROAD.0
}

impl World {
    /// Whether squad lists and work permits apply here.
    pub(super) fn registers(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 5)
    }

    /// The country `person` came up in, if he joined during the career: his club's if he
    /// came from abroad, and from market model 6 this one for everyone else. Before it a
    /// graduate's country was drawn like an opening squad's, two thirds of them foreign.
    pub(super) fn came_from(&self, person: PersonId) -> Option<&'static str> {
        if from_abroad(person) {
            return self.registers().then(|| self.country_abroad(person));
        }
        (self.balanced() && contract::joined_from_outside(person).is_some()).then(|| self.country().nation)
    }

    /// The country world this is, outside England.
    pub(super) fn home(&self) -> Option<&'static crate::names::Home> {
        self.matchday.as_ref().and_then(|state| crate::league::home(&state.clubs))
    }

    /// What the leagues of this world let their clubs register and borrow.
    pub(super) fn country(&self) -> &'static Country {
        self.home().map_or(&country::ENGLAND, |home| country::of(home.nation).expect("a market has its country's rules"))
    }

    /// What a player costs in this country against one of the same standing in England. Before
    /// market model 7 every country paid England's prices.
    pub(super) fn price(&self) -> f64 {
        if self.market_rule().is_some_and(|(_, model)| model >= 7) { self.country().price } else { 1.0 }
    }

    /// `Country::free_abroad` for the career's model.
    pub(super) fn free_abroad(&self) -> f64 {
        if self.country_fits() { self.country().free_abroad_12 } else { self.country().free_abroad }
    }

    /// `Country::level_abroad`, nothing before market model 12.
    pub(super) fn level_abroad(&self) -> f64 {
        if self.country_fits() { self.country().level_abroad } else { 0.0 }
    }

    /// How many seasons a deal here is for (`contract::renewal_seasons`), shorter in some
    /// countries from market model 12.
    pub(super) fn seasons(&self, age: f64, unit: f64) -> u16 {
        let shorter = if self.country_fits() { self.country().shorter } else { 0 };
        contract::renewal_seasons(age, unit).saturating_sub(shorter).max(1)
    }

    /// Each club's division in the season of `at`, for `heard_of`; nothing before market
    /// model 12, whose clubs first look by division.
    pub(super) fn neighbourhood(&self, at: SimInstant) -> BTreeMap<TeamId, u8> {
        if !self.country_fits() {
            return BTreeMap::new();
        }
        let divisions = self.divisions_by_season().remove(&super::season_of(at)).unwrap_or_default();
        let pool = divisions.values().max().map_or(1, |lowest| lowest + 1);
        let state = self.matchday.as_ref().expect("a career with contracts");
        state.clubs.keys().map(|&team| (team, divisions.get(&team).copied().unwrap_or(pool))).collect()
    }

    /// How much less a club hears of a player at `seller` the further apart their divisions
    /// are, to buy him or, with `loan`, to borrow him.
    pub(super) fn heard_of(divisions: &BTreeMap<TeamId, u8>, seller: TeamId, buyer: TeamId, loan: bool) -> f64 {
        let (Some(from), Some(to)) = (divisions.get(&seller), divisions.get(&buyer)) else { return 1.0 };
        (if loan { crate::market::HEARD_LOANS } else { crate::market::HEARD })[usize::from(from.abs_diff(*to)).min(3)]
    }

    /// Whether the men on offer from abroad are fitted to each country (model 12).
    fn country_fits(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 12)
    }

    /// `Country::abroad`, or England's before market model 7.
    pub(super) fn abroad_pays(&self) -> (f64, f64) {
        if self.country_fits() {
            (self.country().asks_12, self.country().abroad.1)
        } else if self.market_rule().is_some_and(|(_, model)| model >= 7) { self.country().abroad } else { country::ENGLAND.abroad }
    }

    /// Whether boards put money the club can spare to use on 1 September.
    pub fn boards_spend_spare(&self) -> bool {
        self.balanced()
    }

    /// Whether home-grown joiners and the clubs' spare money follow market model 6.
    pub(super) fn balanced(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 6)
    }

    /// The country he plays for.
    pub(super) fn nation<'a>(&self, player: &'a Player) -> &'a str {
        // Development keeps a record of generated players too.
        match player.seeded.as_ref().filter(|seeded| !matches!(seeded.seed, SeedProvenance::Generated { .. })) {
            Some(seeded) => seeded.nation.as_deref().unwrap_or(self.home().map_or("ENG", |home| home.nation)),
            None => crate::names::nation(&self.rng, self.home(), player.id.0, self.came_from(player.id)),
        }
    }

    /// Whether he counts at `at` as a player from outside the Union and its agreements: not
    /// once he has been here long enough to be a citizen, where that comes early.
    pub(super) fn outsider(&self, player: &Player, at: SimInstant) -> bool {
        let (country, nation) = (self.country(), self.nation(player));
        country.is_outsider(nation)
            && country.citizen_after(nation).is_none_or(|years| ((at.seconds() - self.arrived(player).seconds()) as f64) < years * YEAR)
    }

    pub(super) fn born(&self, player: &Player) -> SimInstant {
        SimInstant::from_seconds(self.opened().seconds() - (self.start_age(player) * YEAR) as i64)
    }

    pub(super) fn born_in(&self, player: &Player) -> i32 {
        self.born(player).to_london().date().year()
    }

    /// When the career's contracts began.
    pub(super) fn opened(&self) -> SimInstant {
        self.contracts_rule().expect("a market has contracts").0
    }

    /// A real player's time here before the career, where his article gives it.
    fn trained(&self, player: &Player) -> Option<Trained> {
        player.seeded.as_ref()?.trained
    }

    /// When his stay with this country's clubs began (England's and Wales's together). Everyone an academy here brought
    /// up has been here since he was a boy. The rest of the opening squads came when their
    /// articles say; for the others it is drawn: as men, or as boys more often the lower
    /// the club.
    fn arrived(&self, player: &Player) -> SimInstant {
        let born = self.born(player);
        let aged = |age: f64| SimInstant::from_seconds(born.seconds() + (age * YEAR) as i64);
        if from_abroad(player.id) {
            return player.joined.expect("he came").at;
        }
        if let Some(trained) = self.trained(player) {
            return SimInstant::from_seconds(self.opened().seconds() - (f64::from(trained.stay) * YEAR / 12.0) as i64);
        }
        let nation = self.nation(player);
        let country = self.country();
        if player.joined.is_some() || country.own.contains(&nation) {
            return aged(BOY);
        }
        let draw = self.rng.stream(SUB_MARKET, player.id.0, 0, permits::ARRIVAL);
        let level = f64::from(self.estimate_at(player, self.opened()));
        let boy = if country.neighbours.contains(&nation) { 0.6 } else { (0.65 - 0.08 * (level - 8.0)).clamp(0.2, 0.65) };
        let then = self.start_age(player);
        if draw.unit(0) < boy || then <= 17.5 { aged(BOY) } else { aged(17.0 + (then - 17.0) * draw.unit(1)) }
    }

    /// Whether he has been with clubs here since he was fifteen or younger.
    pub(super) fn raised_here(&self, player: &Player) -> bool {
        self.arrived(player).seconds() <= self.born(player).seconds() + (15.0 * YEAR) as i64
    }

    /// When a player of the opening squads was last with clubs of another country before the
    /// career, if he was from the year he turned 12 in. The rest of his youth was here: a
    /// native's article may only start with his second club, so he left as a man if at all.
    pub(super) fn away(&self, player: &Player) -> Option<(chrono::NaiveDate, chrono::NaiveDate)> {
        let aged = |age: f64| SimInstant::from_seconds(self.born(player).seconds() + (age * YEAR) as i64);
        let native = self.country().own.contains(&self.nation(player));
        let arrived = self.arrived(player);
        let day = |at: SimInstant| at.to_london().date();
        (arrived > aged(if native { 18.0 } else { BOY }))
            .then(|| (if native { day(aged(18.0)) } else { chrono::NaiveDate::MIN }, day(arrived)))
    }

    /// Whether he has been with this country's clubs for three years by the end of the season
    /// he turned 21 in, from whatever age counts there.
    pub(super) fn homegrown(&self, player: &Player, at: SimInstant) -> bool {
        let born = self.born(player);
        let turned = SimInstant::from_seconds(born.seconds() + (21.0 * YEAR) as i64);
        let last = london(i32::from(season_of(turned)) + 1, 7, 1).min(at);
        let months = |from: SimInstant| (last.seconds() - from.seconds()) as f64 / (YEAR / 12.0);
        let held = match self.trained(player) {
            Some(trained) => f64::from(trained.before21) + months(self.opened()).max(0.0),
            None => {
                let counts = SimInstant::from_seconds(born.seconds() + (self.country().trained_from * YEAR) as i64);
                months(self.arrived(player).max(counts))
            }
        };
        held >= permits::HOMEGROWN_MONTHS
    }

    /// Whether he is too old to play without a place on a list with these limits.
    pub(super) fn senior(&self, player: &Player, at: SimInstant, limits: &Limits) -> bool {
        // Most lists ask the same age of everyone, and his country takes a draw to read.
        let native = limits.free == limits.foreign_free || self.is_native(player);
        self.born(player) < london(limits.free_from(season_of(at), native), 1, 1)
    }

    fn is_native(&self, player: &Player) -> bool {
        self.nation(player) == self.country().nation
    }

    /// Whether he counts as young among the foreigners on a list.
    fn is_young(&self, player: &Player, at: SimInstant) -> bool {
        self.born(player) >= london(i32::from(season_of(at)) - permits::YOUNG, 1, 1)
    }

    /// Which place in `Country::extras` is his country's.
    fn extra(&self, player: &Player) -> Option<usize> {
        self.country().extras.iter().position(|nations| nations.contains(&self.nation(player)))
    }

    /// The outsiders each club brought from abroad since 1 July: how many used the season's
    /// places, and which countries' own place is gone.
    fn arrivals(&self, at: SimInstant) -> BTreeMap<TeamId, (usize, [bool; 2])> {
        let mut came: BTreeMap<TeamId, (usize, [bool; 2])> = BTreeMap::new();
        let country = self.country();
        if !country.limits_arrivals() {
            return came;
        }
        let state = self.matchday.as_ref().expect("a career with contracts");
        for player in state.players.values().filter(|p| from_abroad(p.id) && country.is_outsider(self.nation(p))) {
            let joined = player.joined.expect("he came").at;
            if joined > at || season_of(joined) != season_of(at) {
                continue;
            }
            let club = came.entry(state.team_at(player.id, joined)).or_default();
            match self.extra(player).filter(|&k| !club.1[k]) {
                Some(k) => club.1[k] = true,
                None => club.0 += 1,
            }
        }
        came
    }

    /// Each club's outsiders who did not come from abroad this season.
    fn settled_outsiders(&self, at: SimInstant) -> BTreeMap<TeamId, usize> {
        let mut held = BTreeMap::new();
        let country = self.country();
        if country.limits_arrivals() {
            let state = self.matchday.as_ref().expect("a career with contracts");
            for player in state.players.values().filter(|p| p.team != TeamId::NONE && country.is_outsider(self.nation(p))) {
                if !(from_abroad(player.id) && season_of(player.joined.expect("he came").at) == season_of(at)) {
                    *held.entry(player.team).or_default() += 1;
                }
            }
        }
        held
    }

    /// The division a club plays in, by its first league match of the season.
    pub(super) fn played_in(&self, season: u16, team: TeamId) -> Option<u8> {
        let from = london(i32::from(season), 7, 1);
        let first = self.calendar.partition_point(|event| event.at < from);
        let mut opened = None;
        for event in &self.calendar[first..] {
            let EventKind::Fixture(f) = event.kind else { continue };
            let Some(division) = crate::league::division_of(event.id) else { continue };
            // Everyone has played by October.
            if event.at.seconds() - opened.get_or_insert(event.at).seconds() > 60 * DAY {
                break;
            }
            if f.home == team || f.away == team {
                return Some(division);
            }
        }
        None
    }

    /// `played_in`, with the pool's clubs in a division just below the rest.
    pub(super) fn division_in(&self, season: u16, team: TeamId) -> u8 {
        let clubs = &self.matchday.as_ref().expect("a career with contracts").clubs;
        self.played_in(season, team).unwrap_or(crate::league::english_tiers(clubs) + 1)
    }

    /// The players of `team` its squad list leaves out at `at`, of the squads in `state`.
    pub(super) fn unlisted(&self, state: &MatchdayState, team: TeamId, at: SimInstant) -> Vec<PersonId> {
        let Some(sent) = filed(at).filter(|_| self.registers()) else { return Vec::new() };
        let country = self.country();
        let outsider = |p: &Player| self.outsider(p, sent);
        let small = country.smallest();
        let limited = small.outsiders < usize::MAX;
        let seniors: Vec<&Player> =
            state.players.values().filter(|p| p.team == team && (self.senior(p, at, &small) || limited && outsider(p))).collect();
        // Most squads fit any division's list.
        let foreign = small.foreigners < usize::MAX;
        if seniors.len() <= small.others
            && (!limited || seniors.iter().filter(|p| outsider(p)).count() <= small.outsiders)
            && (!foreign || (0..small.foreigners.max(1)).contains(&seniors.iter().filter(|p| !self.is_native(p)).count()))
        {
            return Vec::new();
        }
        let limits = country.list(self.division_in(season_of(at), team));
        // The list was picked from the squad of its day, the manager's own choices last;
        // whoever has come since has what places there are.
        let whole = self.matchday.as_ref().unwrap_or(state);
        let mut order: Vec<(bool, bool, u8, &Player)> = seniors.into_iter()
            .map(|p| {
                let here = whole.team_at(p.id, sent) == team;
                (!here, whole.market.left_out(p.id, sent), self.estimate_at(p, sent), p)
            })
            .collect();
        order.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then(b.2.cmp(&a.2)).then(a.3.id.cmp(&b.3.id)));
        let order = keepers_first(order, |(late, _, _, p)| !late && p.position == Position::Goalkeeper);
        let (mut players, mut others, mut outsiders, mut out) = (0, 0, 0, Vec::new());
        let (mut foreigners, mut young) = (0, 0);
        for (_, _, _, player) in order {
            let (homegrown, outside) = (self.homegrown(player, sent), outsider(player));
            let senior = self.senior(player, at, &limits);
            let abroad = foreign && senior && !self.is_native(player);
            let fresh = abroad && self.is_young(player, at);
            let listed = !senior
                || players < limits.players && (homegrown || others < limits.others) && (!abroad || limits.takes_foreigner(foreigners, young, fresh));
            if listed && (!outside || outsiders < limits.outsiders) {
                players += usize::from(senior);
                others += usize::from(senior && !homegrown);
                outsiders += usize::from(outside);
                foreigners += usize::from(abroad);
                young += usize::from(fresh);
            } else {
                out.push(player.id);
            }
        }
        out
    }

    /// Whether he may play here without an endorsement at `at`: British, Irish, or settled;
    /// anyone where the leagues ask for none.
    fn settled_here(&self, player: &Player, at: SimInstant) -> bool {
        let country = self.country();
        !country.permits || country.neighbours.contains(&self.nation(player)) || (at.seconds() - self.arrived(player).seconds()) as f64 >= permits::SETTLED_YEARS * YEAR
    }

    /// Whether he could take one of a club's places for players short of an endorsement:
    /// born since 1 January of the year 23 before the season's, and he has played some
    /// senior football or for his country's youth sides.
    fn promising(&self, player: &Player, at: SimInstant, minutes: f64) -> bool {
        self.born(player) >= london(i32::from(season_of(at)) - 23, 1, 1)
            && (minutes >= 0.12 || self.rng.stream(SUB_MARKET, player.id.0, 0, permits::RECORD).unit(5) < 0.7)
    }

    fn caps(&self, player: &Player, level: f64, at: SimInstant) -> f64 {
        let noise = crate::hidden::normal(self.rng.stream(SUB_MARKET, player.id.0, 0, permits::CAPS), 0);
        permits::caps(self.nation(player), level, self.age_at(player, at), noise)
    }

    fn hearing(&self, person: PersonId, at: SimInstant) -> f64 {
        self.rng.stream(SUB_MARKET, person.0, super::market::window(at), permits::PANEL).unit(0)
    }

    /// The share of the league minutes a player had at a club nobody here watches.
    fn drawn_minutes(&self, player: &Player) -> f64 {
        1.0 - 0.75 * self.rng.stream(SUB_MARKET, player.id.0, 0, permits::RECORD).unit(0).exact_powf(1.4)
    }

    /// The endorsement a player at a club abroad would get at `at`. His last season is
    /// drawn about his level: the better he is for his league, the more he played and the
    /// higher his club finished.
    fn permit_abroad(&self, player: &Player, at: SimInstant) -> Permit {
        let country = self.country();
        if !country.permits || country.neighbours.contains(&self.nation(player)) {
            return Permit::Free;
        }
        let joined = player.joined.expect("he joins with his first deal");
        let level = f64::from(joined.estimate);
        let draw = self.rng.stream(SUB_MARKET, player.id.0, 0, permits::RECORD);
        let place = self.country_abroad(player.id);
        let band = permits::band_abroad(place, level);
        let age = self.age_at(player, at);
        let minutes = self.drawn_minutes(player) * if age < 20.0 { 0.55 } else { 1.0 };
        let typical = [14.0, 14.0, 12.0, 11.0, 10.5, 10.0, 8.0][band];
        let finish = match draw.unit(1) + 0.06 * (level - typical) {
            u if u > 0.95 => Finish::Champions,
            u if u > 0.80 => Finish::TopCompetition,
            u if u > 0.75 => Finish::TopQualifiers,
            u if u > 0.65 => Finish::SecondCompetition,
            u if u > 0.60 => Finish::SecondQualifiers,
            u if u > 0.12 => Finish::MidTable,
            _ => Finish::Relegated,
        };
        // Clubs that finish high played in the same competitions the year before.
        let top = match (finish, band) {
            (Finish::Champions | Finish::TopCompetition, 1) => Some(1),
            (Finish::Champions | Finish::TopCompetition, 2..=4) => Some(2),
            (Finish::SecondCompetition, 1..=2) => Some(2),
            _ => None,
        };
        let continental = top.filter(|_| draw.unit(2) < 0.7).map(|competition| {
            let went = match draw.unit(3) {
                u if u < 0.55 => Run::Groups,
                u if u < 0.75 => Run::Last32,
                u if u < 0.88 => Run::Last16,
                u if u < 0.95 => Run::QuarterFinal,
                u if u < 0.98 => Run::SemiFinal,
                _ => Run::Final,
            };
            (competition, went, minutes * 0.9)
        });
        let record = Record { ranking: permits::ranking(self.nation(player)), caps: self.caps(player, level, at), band, minutes, finish, continental };
        Permit::of(&record, self.hearing(player.id, at), self.promising(player, at, minutes))
    }

    /// The endorsement a player here would get to join another English club at `at`, from
    /// the minutes he has had at `team` in the year before.
    fn permit_here(&self, player: &Player, team: TeamId, at: SimInstant, history: &History) -> Permit {
        if self.settled_here(player, at) {
            return Permit::Free;
        }
        let from = SimInstant::from_seconds(at.seconds() - YEAR as i64);
        // Nobody sees the pool's matches, so his minutes there are drawn.
        let minutes = if history.league_matches_since(team, from) == history.league_matches_since(team, at) {
            self.drawn_minutes(player)
        } else {
            Self::share(history, player.id, team, from, at)
        };
        let division = self.division_in(season_of(SimInstant::from_seconds(at.seconds() - 60 * DAY)), team);
        let record = Record {
            ranking: permits::ranking(self.nation(player)),
            caps: self.caps(player, f64::from(self.estimate_at(player, at)), at),
            band: permits::band(division),
            minutes,
            finish: Finish::MidTable,
            continental: None,
        };
        Permit::of(&record, self.hearing(player.id, at), self.promising(player, at, minutes))
    }

    /// His share of a club's minutes in `[from, to)`.
    fn share(history: &History, person: PersonId, team: TeamId, from: SimInstant, to: SimInstant) -> f64 {
        let matches = history.league_matches_since(team, from) - history.league_matches_since(team, to);
        let minutes: f64 = history.appearances(person).iter().filter(|(kickoff, _)| (from..to).contains(kickoff)).map(|&(_, m)| f64::from(m)).sum();
        if matches == 0 { 0.0 } else { (minutes / (90.0 * matches as f64)).min(1.0) }
    }

    /// What `player` needs to join another club at `at`: `team` is the one he is at, or was.
    pub(super) fn papers(&self, player: &Player, team: TeamId, at: SimInstant, history: &History) -> Papers {
        if !self.registers() {
            return Papers::NONE;
        }
        let permit = if team == ABROAD { self.permit_abroad(player, at) } else { self.permit_here(player, team, at, history) };
        let (country, nation) = (self.country(), self.nation(player));
        Papers {
            born: self.born_in(player),
            homegrown: self.homegrown(player, at),
            native: nation == country.nation,
            outsider: self.outsider(player, at),
            arrives: (team == ABROAD && country.limits_arrivals() && country.is_outsider(nation)).then(|| self.extra(player)),
            permit,
        }
    }

    pub(super) fn papers_row(&self, player: &Player, papers: &Papers, room: &Room) -> Option<PapersRow> {
        self.registers().then(|| PapersRow {
            nation: self.nation(player).to_string(),
            homegrown: papers.homegrown,
            permit: papers.permit,
            allowed: papers.permit.allows(room.places) && room.may_come(papers),
            listed: room.lists(papers),
        })
    }

    /// The answer to the manager's move for a player he may not employ.
    pub(super) fn no_permit(&self, at: SimInstant, team: TeamId, papers: &Papers, history: &History) -> Option<Reply> {
        if papers.arrives.is_some() {
            let room = self.rooms(at, history)[&team];
            if !room.may_come(papers) {
                return Some(Reply::Arrivals { most: room.most });
            }
        }
        let (Permit::No(points) | Permit::Place(points)) = papers.permit else { return None };
        // Another signing today may have taken the last place.
        (!papers.permit.allows(self.rooms(at, history)[&team].places)).then_some(Reply::Permit { points })
    }

    /// `papers` for a free agent, who left his last club.
    pub(super) fn free_papers(&self, player: &Player, at: SimInstant, history: &History) -> Papers {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let last = state.moves.iter().rev().find(|m| m.person == player.id && m.from != TeamId::NONE).map_or(player.origin(), |m| m.from);
        self.papers(player, last, at, history)
    }

    /// The points of a free agent who may not work for `team`.
    pub(super) fn barred_from_work(&self, player: &Player, team: TeamId, at: SimInstant) -> Option<u8> {
        if !self.registers() {
            return None;
        }
        let history = self.history();
        match self.no_permit(at, team, &self.free_papers(player, at, &history), &history) {
            Some(Reply::Permit { points }) => Some(points),
            _ => None,
        }
    }

    /// Whether he holds one of his club's places at `at`: he signed short of an
    /// endorsement, and has not earned one since (a year's football, or the points at a
    /// later anniversary).
    fn holds_place(&self, player: &Player, at: SimInstant, history: &History) -> bool {
        if self.settled_here(player, at) {
            return false;
        }
        let state = self.matchday.as_ref().expect("a career with contracts");
        let books = self.books().expect("a market has books");
        // His last signing: not a loan, nor the way back from one.
        let on_loan = |m: &crate::matchday::Move| {
            let day = m.at.to_london().date();
            books.loans_of(m.person.0).iter().any(|l| l.loan.from == day || l.ended == Some(day))
        };
        let signed = state.moves.iter().rev().find(|m| m.person == player.id && m.at <= at && m.to != TeamId::NONE && !on_loan(m));
        let (since, permit) = match signed {
            Some(m) => {
                let from = if m.from != TeamId::NONE { m.from } else {
                    state.moves.iter().rev().find(|was| was.person == player.id && was.at < m.at && was.from != TeamId::NONE).map_or(player.origin(), |was| was.from)
                };
                (m.at, self.permit_here(player, from, m.at, history))
            }
            None if from_abroad(player.id) => {
                let joined = player.joined.expect("he came").at;
                (joined, self.permit_abroad(player, joined))
            }
            None => return false,
        };
        if !matches!(permit, Permit::Place(_)) {
            return false;
        }
        (1..).map(|year| SimInstant::from_seconds(since.seconds() + (f64::from(year) * YEAR) as i64)).take_while(|&then| then <= at).all(|then| {
            let team = state.team_at(player.id, then);
            let year = SimInstant::from_seconds(then.seconds() - YEAR as i64);
            let division = self.division_in(season_of(year), team);
            let played = Self::share(history, player.id, team, year, then) >= permits::frees(division, self.age_at(player, year) < 21.0);
            !played && !matches!(self.permit_here(player, team, then, history), Permit::Caps | Permit::Points(_) | Permit::Free)
        })
    }

    /// Every club's players who hold a place at `at`. One on loan holds one at both clubs.
    fn placed(&self, at: SimInstant, history: &History) -> BTreeMap<TeamId, BTreeSet<PersonId>> {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let mut placed: BTreeMap<TeamId, BTreeSet<PersonId>> = BTreeMap::new();
        for player in state.players.values().filter(|p| p.team != TeamId::NONE && self.holds_place(p, at, history)) {
            placed.entry(player.team).or_default().insert(player.id);
            if let Some(loan) = self.loan_at(player.id, at) {
                placed.entry(TeamId(u64::from(loan.parent))).or_default().insert(player.id);
            }
        }
        placed
    }

    /// The share of each club's league minutes last season its English players had. Empty
    /// in a career's first.
    fn english_minutes(&self, season: u16) -> BTreeMap<TeamId, f64> {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let last = season - 1;
        let english: BTreeSet<PersonId> = state.players.values().filter(|p| self.nation(p) == "ENG").map(|p| p.id).collect();
        let mut minutes: BTreeMap<TeamId, (f64, f64)> = BTreeMap::new();
        for event in self.calendar.iter().filter(|e| season_of(e.at) == last && crate::league::division_of(e.id).is_some()) {
            for a in state.played.get(&event.id).into_iter().flat_map(|played| &played.appearances) {
                let club = minutes.entry(a.team).or_default();
                club.0 += if english.contains(&a.person) { f64::from(a.minutes) } else { 0.0 };
                club.1 += f64::from(a.minutes);
            }
        }
        minutes.into_iter().map(|(team, (ours, all))| (team, ours / all.max(1.0))).collect()
    }

    /// Every club's natives, homegrown players and players from outside the Union, now and
    /// when the career opened. Empty where no league here counts them.
    fn counts(&self, at: SimInstant) -> Counts {
        let (country, small) = (self.country(), self.country().smallest());
        let mut counts = Counts::default();
        if small.natives == 0 && small.trained == 0 && small.outsiders == usize::MAX {
            return counts;
        }
        let state = self.matchday.as_ref().expect("a career with contracts");
        let opened = self.opened();
        let mut add = |to: bool, team: TeamId, player: &Player, day: SimInstant| {
            let nation = self.nation(player);
            let club = if to { &mut counts.now } else { &mut counts.opened }.entry(team).or_default();
            club.0 += usize::from(nation == country.nation);
            club.1 += usize::from(self.homegrown(player, day));
            club.2 += usize::from(self.outsider(player, day));
        };
        for player in state.players.values() {
            if player.team != TeamId::NONE {
                add(true, player.team, player, at);
            }
            if player.joined.is_none() {
                add(false, player.origin(), player, opened);
            }
        }
        counts
    }

    /// What every club has room to register at `at`.
    pub(super) fn rooms(&self, at: SimInstant, history: &History) -> BTreeMap<TeamId, Room> {
        let state = self.matchday.as_ref().expect("a career with contracts");
        if !self.registers() {
            return state.clubs.keys().map(|&team| (team, Room::OPEN)).collect();
        }
        let country = self.country();
        let season = season_of(at);
        let divisions: BTreeMap<TeamId, u8> = state.clubs.keys().map(|&team| (team, self.division_in(season, team))).collect();
        let foreign = country.smallest().foreigners < usize::MAX;
        let mut used: BTreeMap<TeamId, [usize; 4]> = BTreeMap::new();
        for player in state.players.values().filter(|p| p.team != TeamId::NONE) {
            let Some(&division) = divisions.get(&player.team) else { continue };
            if !self.senior(player, at, &country.list(division)) {
                continue;
            }
            let club = used.entry(player.team).or_default();
            club[0] += 1;
            club[1] += usize::from(!self.homegrown(player, at));
            if foreign && !self.is_native(player) {
                club[2] += 1;
                club[3] += usize::from(self.is_young(player, at));
            }
        }
        let (came, held) = (self.arrivals(at), self.settled_outsiders(at));
        let (placed, english) =
            if country.permits { (self.placed(at, history), self.english_minutes(season_of(at))) } else { Default::default() };
        let counts = self.counts(at);
        state.clubs.keys().map(|&team| {
            let division = divisions[&team];
            let limits = country.list(division);
            let (natives, trained, outsiders) = counts.now.get(&team).copied().unwrap_or_default();
            let keeps = counts.keeps(team, &limits);
            let (arrived, mut extras) = came.get(&team).copied().unwrap_or_default();
            let most = country.arrivals(division, held.get(&team).copied().unwrap_or(0));
            // The countries with a place of their own have it only where others may come.
            extras.iter_mut().for_each(|gone| *gone |= most == 0);
            let [players, others, foreigners, young] = used.get(&team).copied().unwrap_or_default();
            let places = usize::from(permits::places(division, english.get(&team).copied().unwrap_or(1.0)));
            (team, Room {
                limits,
                season,
                foreigners,
                young,
                arrivals: most.saturating_sub(arrived),
                most,
                extras,
                players: limits.players.saturating_sub(players),
                others: limits.others.saturating_sub(others),
                outsiders: limits.outsiders.saturating_sub(outsiders),
                natives: if limits.natives == 0 { FREE } else { natives as isize - keeps.0 as isize },
                trained: if limits.trained == 0 { FREE } else { trained as isize - keeps.1 as isize },
                places: places.saturating_sub(placed.get(&team).map_or(0, BTreeSet::len)),
                over: [players.saturating_sub(limits.players), others.saturating_sub(limits.others), outsiders.saturating_sub(limits.outsiders)],
            })
        }).collect()
    }

    /// Leave a player of the managed club out of its list if anyone must be, or put him back.
    pub fn leave_out(&mut self, person: PersonId, out: bool) -> Result<SimInstant, WorldError> {
        let refuse = |why: String| Err(WorldError::InvalidOffer(why));
        if !self.registers() {
            return refuse("this career has no squad lists".into());
        }
        let team = self.managed_now()?;
        let now = self.now;
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        if state.players.get(&person).is_none_or(|p| p.team != team) {
            return refuse("he is not one of your players".into());
        }
        if state.market.left_out(person, now) != out {
            state.market.left_out.push((now, person, out));
        }
        Ok(due(now))
    }

    /// A club's squad list and its places, the managed club's by default.
    pub fn registration(&self, code: Option<&str>) -> Result<RegistrationView, WorldError> {
        let refuse = |why: String| Err(WorldError::InvalidOffer(why));
        if !self.registers() {
            return refuse("this career has no squad lists (new --finance --budgets enforce --transfers)".into());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let team = match code {
            Some(code) => match state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code)) {
                Some(club) => club.id,
                None => return refuse(format!("no club called {code}")),
            },
            None => self.managed_now()?,
        };
        let at = self.now;
        let (history, eyes) = (self.history(), self.onlooker());
        // In July and August, the list as it would be sent in today.
        let sent = filed(at);
        let view = if sent.is_some() { at } else { london(i32::from(season_of(at)), 9, 1) };
        let out: BTreeSet<PersonId> = self.unlisted(state, team, view).into_iter().collect();
        let placed = self.placed(at, &history).remove(&team).unwrap_or_default();
        let (country, division) = (self.country(), self.division_in(season_of(at), team));
        let limits = country.list(division);
        let (abroad, moves) = (self.europe_list(team)?, self.moves_by_person());
        let mut rows: Vec<RegisteredRow> = state.players.values()
            .filter(|p| p.team == team || placed.contains(&p.id))
            .map(|p| RegisteredRow {
                person: p.id,
                name: p.name.clone(),
                position: p.position,
                age: self.age_at(p, at),
                estimate: self.shown(eyes.as_ref(), p, self.estimate_at(p, at)),
                nation: self.nation(p).to_string(),
                homegrown: self.homegrown(p, at),
                free: !self.senior(p, at, &limits),
                listed: p.team == team && !out.contains(&p.id),
                left_out: p.team == team && state.managed_at(at) == Some(team) && state.market.left_out(p.id, at),
                place: placed.contains(&p.id),
                loaned: self.loan_at(p.id, at).is_some(),
                club_trained: self.club_trained(p, team, &moves),
                europe: abroad.as_ref().and_then(|(_, places)| places.get(&p.id).copied()),
            })
            .collect();
        rows.sort_by(|a, b| a.free.cmp(&b.free).then(b.listed.cmp(&a.listed)).then(b.estimate.cmp(&a.estimate)).then(a.person.cmp(&b.person)));
        let english = country.permits.then(|| self.english_minutes(season_of(at)).get(&team).copied()).flatten();
        let counts = self.counts(at);
        let (natives, trained, outsiders) = counts.now.get(&team).copied().unwrap_or_default();
        let on: Vec<&RegisteredRow> = rows.iter().filter(|r| r.listed && !r.free).collect();
        let foreign: Vec<&Player> = on.iter().filter(|r| r.nation != country.nation).map(|r| &state.players[&r.person]).collect();
        Ok(RegistrationView {
            club: state.clubs[&team].code.clone(),
            division: self.played_in(season_of(at), team),
            limits,
            filed: sent,
            due: due(at),
            players: on.len(),
            others: on.iter().filter(|r| !r.homegrown).count(),
            places: permits::places(division, english.unwrap_or(1.0)),
            taken: placed.len(),
            english,
            nation: country.nation,
            natives,
            trained,
            outsiders,
            foreigners: foreign.len(),
            young: foreign.iter().filter(|p| self.is_young(p, at)).count(),
            arrivals: country.limits_arrivals().then(|| {
                let held = self.settled_outsiders(at).get(&team).copied().unwrap_or(0);
                (self.arrivals(at).get(&team).map_or(0, |came| came.0), country.arrivals(division, held))
            }),
            keeps: counts.keeps(team, &limits),
            permits: country.permits,
            europe: abroad.map(|(list, _)| list),
            rows,
        })
    }
}

/// Clubs' natives, homegrown players and players from outside the Union.
#[derive(Default)]
struct Counts {
    now: BTreeMap<TeamId, (usize, usize, usize)>,
    opened: BTreeMap<TeamId, (usize, usize, usize)>,
}

impl Counts {
    /// The fewest natives and homegrown players a club must keep. Its league's rule counts
    /// the academy's men, whom nobody here plays, so a club that opened with fewer is only
    /// kept from having fewer still.
    fn keeps(&self, team: TeamId, limits: &Limits) -> (usize, usize) {
        let (natives, trained, _) = self.opened.get(&team).copied().unwrap_or((usize::MAX, usize::MAX, 0));
        (limits.natives.min(natives), limits.trained.min(trained))
    }
}

/// `order` with its first two goalkeepers moved ahead of everyone, otherwise as it was.
fn keepers_first<T>(order: Vec<T>, keeper: impl Fn(&T) -> bool) -> Vec<T> {
    let mut keepers = 0;
    let (mut first, rest): (Vec<T>, Vec<T>) = order.into_iter().partition(|p| {
        let picked = keepers < 2 && keeper(p);
        keepers += usize::from(picked);
        picked
    });
    first.extend(rest);
    first
}

#[cfg(test)]
mod tests {
    use super::super::market::tests::{career, career_at, check_deals, london as noon, play_until};
    use super::*;
    use crate::Until;

    const US: TeamId = TeamId(102);

    impl World {
        /// The year's arrivals by how they got in, and how the clubs' lists stand.
        pub(in crate::world) fn registration_line(&self) -> String {
            if !self.registers() {
                return String::new();
            }
            let (state, at) = (self.matchday().unwrap(), self.now());
            let mut routes: BTreeMap<String, usize> = BTreeMap::new();
            for p in state.players.values().filter(|p| from_abroad(p.id)) {
                let came = p.joined.unwrap().at;
                if at.seconds() - came.seconds() < 370 * DAY {
                    let route = format!("{:?}", self.permit_abroad(p, came));
                    *routes.entry(route.split('(').next().unwrap().to_string()).or_default() += 1;
                }
            }
            let views: Vec<RegistrationView> = state.clubs.values().map(|c| self.registration(Some(&c.code)).unwrap()).collect();
            let mean = |f: &dyn Fn(&RegistrationView) -> f64| views.iter().map(f).sum::<f64>() / views.len() as f64;
            // The pool plays no matches here, so it has no minutes to average.
            let minutes: Vec<f64> = views.iter().filter_map(|v| v.english).collect();
            let minutes = minutes.iter().sum::<f64>() / minutes.len().max(1) as f64;
            let squad = |v: &RegistrationView, f: &dyn Fn(&RegisteredRow) -> bool| v.rows.iter().filter(|r| f(r)).count() as f64;
            format!(
                "arrivals {routes:?}; places {} of {} taken, most {}; lists of {:.1} with {:.1} not homegrown (most {}), {:.0} players left out; {:.0}% homegrown, {:.0}% English, {:.0}% of minutes",
                views.iter().map(|v| v.taken).sum::<usize>(), views.iter().map(|v| usize::from(v.places)).sum::<usize>(),
                views.iter().map(|v| v.taken).max().unwrap(), mean(&|v| v.players as f64), mean(&|v| v.others as f64),
                views.iter().map(|v| v.others).max().unwrap(), views.iter().map(|v| squad(v, &|r| !r.listed)).sum::<f64>(),
                100.0 * mean(&|v| squad(v, &|r| r.homegrown) / v.rows.len() as f64), 100.0 * mean(&|v| squad(v, &|r| r.nation == "ENG") / v.rows.len() as f64),
                100.0 * minutes,
            )
        }
    }

    /// A club hears as much of the next division as of its own, less of each beyond it, and as
    /// much looking down as up; before model 12, as much of every one.
    #[test]
    fn a_club_hears_less_of_far_divisions() {
        use super::super::market::tests::career_on;
        let clubs: Vec<TeamId> = crate::league_clubs(crate::GERMANY).unwrap().iter().map(|c| c.id).collect();
        for model in [11, 12] {
            let world = career_on(crate::GERMANY, 1, clubs[0], model);
            let near = world.neighbourhood(world.now());
            let count = |t: u8| near.values().filter(|&&tier| tier == t).count();
            if model == 11 {
                assert!(near.is_empty());
            } else {
                assert_eq!((count(1), count(2), count(3)), (18, 18, 20));
                assert_eq!(count(4), world.matchday().unwrap().clubs.len() - 56);
            }
            for loan in [false, true] {
                for (&a, &b) in clubs.iter().flat_map(|a| clubs.iter().map(move |b| (a, b))) {
                    let heard = World::heard_of(&near, a, b, loan);
                    assert_eq!(heard, World::heard_of(&near, b, a, loan));
                    let gap = if model == 11 { 0 } else { near[&a].abs_diff(near[&b]) };
                    assert_eq!(heard == 1.0, gap < 2, "{gap} apart");
                }
                assert_eq!(World::heard_of(&near, super::super::abroad::ABROAD, clubs[0], loan), 1.0);
            }
        }
        for of in [crate::market::HEARD, crate::market::HEARD_LOANS] {
            assert!(of.windows(2).all(|two| two[0] >= two[1] && two[1] > 0.0));
        }
    }

    /// Model 12's figures by country, and none of them before it. A deal in Turkey is a season
    /// shorter at every age and draw, and never less than one: from 24 to 28, when three, four
    /// and five seasons are as likely as each other, one deal in three is then in its last year
    /// (over the mean of two, three and four) where elsewhere it is one in four.
    #[test]
    fn a_country_has_figures_of_its_own_from_model_twelve() {
        use super::super::market::tests::career_on;
        use crate::contract::renewal_seasons;
        for pack in [crate::ENGLAND, crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::ITALY, crate::TURKEY] {
            let club = crate::league_clubs(pack).unwrap()[0].id;
            for model in [11, 12, crate::market::MODEL] {
                let world = career_on(pack, 1, club, model);
                let country = world.country();
                let shorter = u16::from(model >= 12 && pack == crate::TURKEY);
                let deals = |age: f64| (0..300).map(move |k| (age, (f64::from(k) + 0.5) / 300.0));
                for (age, unit) in (16..40).flat_map(|age| deals(f64::from(age))) {
                    assert_eq!(world.seasons(age, unit), renewal_seasons(age, unit).max(1 + shorter) - shorter, "{pack} at {age}");
                }
                let mean = deals(26.0).map(|(age, unit)| f64::from(world.seasons(age, unit))).sum::<f64>() / 300.0;
                assert!((mean - 4.0 + f64::from(shorter)).abs() < 1e-9, "{pack}: {mean}");
                if model == 11 {
                    assert_eq!((world.free_abroad(), world.level_abroad(), world.abroad_pays()), (country.free_abroad, 0.0, country.abroad));
                } else {
                    let ours = (world.free_abroad(), world.level_abroad(), world.abroad_pays());
                    assert_eq!(ours, (country.free_abroad_12, country.level_abroad, (country.asks_12, country.abroad.1)));
                }
            }
        }
    }

    #[test]
    fn lists_go_in_when_a_window_shuts_and_through_january() {
        let at = |month, day| london(if month < 7 { 2027 } else { 2026 }, month, day);
        assert_eq!((filed(at(8, 20)), due(at(8, 20))), (None, at(9, 1)));
        assert_eq!((filed(at(9, 1)), due(at(9, 1))), (Some(at(9, 1)), next_review(at(1, 1))));
        assert_eq!(filed(at(1, 2)), Some(at(9, 1)));
        // Mondays in January 2027: the 4th, 11th, 18th and 25th, at six.
        let monday = next_review(at(1, 2));
        assert_eq!((filed(at(1, 5)), due(at(1, 5))), (Some(monday), next_review(monday)));
        assert_eq!((filed(at(1, 30)), due(at(1, 30))), (Some(next_review(at(1, 20))), at(2, 1)));
        assert_eq!((filed(at(5, 5)), due(at(5, 5))), (Some(at(2, 1)), london(2027, 9, 1)));
    }

    /// Each player's papers follow from his country and when he came.
    #[test]
    fn every_opening_player_has_his_papers() {
        let world = career(1);
        let state = world.matchday().unwrap();
        let (at, history) = (world.now(), world.history());
        let (mut foreign, mut grown, mut needs) = (0, 0, 0);
        for player in state.players.values() {
            let papers = world.papers(player, player.team, at, &history);
            let home = country::ENGLAND.neighbours.contains(&world.nation(player));
            assert!(["ENG", "WAL"].contains(&world.nation(player)) <= (papers.homegrown || world.start_age(player) < 15.0));
            assert!(home <= (papers.permit == Permit::Free));
            assert!(world.arrived(player) <= at && !world.holds_place(player, at, &history));
            foreign += usize::from(!home);
            grown += usize::from(!home && papers.homegrown);
            needs += usize::from(papers.permit != Permit::Free);
        }
        // Three in five come from beyond Britain and Ireland, and about half grew up here.
        let all = state.players.len();
        assert!((0.5..0.7).contains(&(foreign as f64 / all as f64)), "{foreign} of {all}");
        assert!((0.35..0.65).contains(&(grown as f64 / foreign as f64)), "{grown} of {foreign}");
        assert!((0.15..0.5).contains(&(needs as f64 / foreign as f64)), "{needs} of {foreign}");
        for club in state.clubs.values() {
            let view = world.registration(Some(&club.code)).unwrap();
            assert!(view.players <= view.limits.players && view.others <= view.limits.others, "{view:?}");
            assert_eq!(view.taken, 0);
        }
    }

    /// A real player's months here before the career count, with those he adds by 21.
    #[test]
    fn a_traced_player_is_homegrown_on_his_months() {
        let world = career(1);
        let at = world.now();
        let pick = |world: &World, ages: std::ops::Range<f64>| {
            let state = world.matchday().unwrap();
            state.players.values().find(|p| ages.contains(&world.start_age(p))).unwrap().id
        };
        let (man, boy) = (pick(&world, 25.0..30.0), pick(&world, 17.0..17.9));
        let traced = |person: PersonId, before21: u16, stay: u16| {
            let mut player = world.matchday().unwrap().players[&person].clone();
            player.seeded = Some(Box::new(world.record_of(&player, None).2));
            player.seeded.as_mut().unwrap().trained = Some(Trained { before21, stay, own: None });
            player
        };
        let far = noon(2030, 9, 1);
        let late = traced(man, 35, 90);
        assert!(!world.homegrown(&late, at) && !world.homegrown(&late, far) && world.settled_here(&late, at));
        let early = traced(man, 36, 0);
        assert!(world.homegrown(&early, at) && !world.settled_here(&early, at));
        // He has three more seasons to earn it in.
        let young = traced(boy, 6, 6);
        assert!(!world.homegrown(&young, at) && world.homegrown(&young, far));
    }

    #[test]
    fn a_long_list_keeps_its_two_best_keepers_and_its_order() {
        // Past twenty rows a sort asks for its keys out of order, which once picked the
        // wrong keepers and could stop a career.
        let order: Vec<u32> = (0..60).collect();
        let sorted = keepers_first(order, |&p| p % 7 == 5);
        assert_eq!(sorted[..5], [5, 12, 0, 1, 2]);
        assert_eq!(sorted[5..].iter().filter(|&&p| p % 7 == 5).count(), 6);
        assert!(sorted[2..].is_sorted());
        assert_eq!(sorted.len(), 60);
    }

    /// Serie A's arithmetic for 2026/27 (C.U. 240/A): three from outside, then a Briton and an
    /// Albanian beside them, and nobody else; Union players come and go as they like.
    #[test]
    fn three_outsiders_a_briton_and_an_albanian_may_come() {
        let mut room = Room { arrivals: 3, most: 3, ..Room::OPEN };
        let from = |arrives| Papers { born: 2000, homegrown: false, native: false, outsider: true, arrives, permit: Permit::Free };
        let (brazil, britain, albania) = (from(Some(None)), from(Some(Some(0))), from(Some(Some(1))));
        room.take(&britain);
        for _ in 0..3 {
            assert!(room.takes(&brazil) && room.takes(&albania));
            room.take(&brazil);
        }
        // His countryman has had the Briton's place, and the other three are gone.
        assert!(!room.takes(&brazil) && !room.takes(&britain) && room.takes(&albania));
        room.take(&albania);
        assert!(!room.takes(&albania) && room.takes(&from(None)));
    }

    /// With one of its own left out a list has room for whoever fits among the rest: at every
    /// number of players it could hold, with one or two of them over the limits too.
    #[test]
    fn one_left_out_makes_room_for_one() {
        let limits = permits::limits(1);
        let man = |homegrown| Papers { born: 1995, homegrown, native: homegrown, ..Papers::NONE };
        let room = |players: usize, others: usize| Room {
            limits, season: 2026, players: limits.players.saturating_sub(players), others: limits.others.saturating_sub(others),
            over: [players.saturating_sub(limits.players), others.saturating_sub(limits.others), 0], ..Room::OPEN
        };
        for players in 1..=30 {
            for others in 0..=players {
                let fits = |homegrown: bool, players: usize, others: usize| players < 25 && (homegrown || others < 17);
                for comes in [false, true] {
                    assert_eq!(room(players, others).takes(&man(comes)), fits(comes, players, others), "{players} {others} {comes}");
                    if others > 0 {
                        let left = room(players, others).without(&man(false));
                        assert_eq!(left.takes(&man(comes)), fits(comes, players - 1, others - 1), "{players} {others} {comes}");
                    }
                    if players > others {
                        let left = room(players, others).without(&man(true));
                        assert_eq!(left.takes(&man(comes)), fits(comes, players - 1, others), "{players} {others} {comes}");
                    }
                }
            }
        }
        // A boy is on no list, so leaving him out frees nothing.
        let boy = Papers { born: 2008, ..man(false) };
        assert!(!room(25, 17).without(&boy).takes(&man(false)));
    }

    /// Turkey's fourteenth foreigner needs four young ones on the list, himself included.
    #[test]
    fn the_last_foreigner_needs_the_young_ones() {
        let limits = Limits { players: 28, others: 28, foreigners: 14, young: 4, ..country::NO_LIST };
        for young in 0..=14 {
            assert!((0..13).all(|held| limits.takes_foreigner(held, young.min(held), false)));
            assert_eq!(limits.takes_foreigner(13, young, false), young >= 4);
            assert_eq!(limits.takes_foreigner(13, young, true), young >= 3);
            assert!(!limits.takes_foreigner(14, young, true));
        }
        let none = Limits { foreigners: 0, young: 0, ..limits };
        assert!(!none.takes_foreigner(0, 0, true));
    }

    /// A list over its limits leaves out its weakest, or whom the manager says, and they
    /// cannot be named until it is sent in again.
    #[test]
    fn a_full_list_leaves_players_out() {
        let mut world = career(1);
        let from = noon(2026, 12, 30);
        play_until(&mut world, from, Until::Instant(from));
        // Give him everyone else's foreign veterans.
        let extra: Vec<PersonId> = world.matchday().unwrap().players.values()
            .filter(|p| p.team != US && p.team != TeamId::NONE && p.position != Position::Goalkeeper)
            .filter(|p| world.senior(p, from, &permits::limits(1)) && !world.homegrown(p, from))
            .map(|p| p.id).take(20).collect();
        let before = world.registration(None).unwrap();
        assert_eq!(before.rows.iter().filter(|r| !r.listed).count(), 0);
        for &person in &extra {
            world.move_player(person, US).unwrap();
        }
        // Whoever comes after the list went in has only the places left.
        let state = world.matchday().unwrap().clone();
        let out = world.unlisted(&state, US, world.now());
        assert!(out.iter().all(|p| extra.contains(p)) && out.len() == 20 - (17 - before.others), "{out:?}");
        // January's first list takes the best.
        let monday = next_review(london(2027, 1, 1));
        let after = SimInstant::from_seconds(monday.seconds() + 60);
        let out = world.unlisted(&state, US, after);
        let level = |p: &PersonId| world.estimate_at(&state.players[p], monday);
        let kept: Vec<PersonId> = state.players.values()
            .filter(|p| p.team == US && world.senior(p, after, &permits::limits(1)) && !world.homegrown(p, after) && !out.contains(&p.id)).map(|p| p.id).collect();
        assert_eq!(kept.len(), 17);
        let outfield = |p: &&PersonId| state.players[*p].position != Position::Goalkeeper;
        assert!(out.iter().map(level).max() <= kept.iter().filter(outfield).map(level).min());
        // He would rather do without his best foreign player.
        let best = *kept.iter().filter(outfield).max_by_key(|p| level(p)).unwrap();
        world.leave_out(best, true).unwrap();
        let state = world.matchday().unwrap().clone();
        assert!(world.unlisted(&state, US, after).contains(&best) && !world.unlisted(&state, US, world.now()).contains(&best));
        world.leave_out(best, false).unwrap();
        assert!(!world.unlisted(world.matchday().unwrap(), US, after).contains(&best));
        assert!(world.leave_out(PersonId(0), true).is_err());
    }

    /// Nobody comes from abroad without a permit, no club holds more places than it has,
    /// and what a player got in on still reads the same a season later.
    #[test]
    fn arrivals_have_permits_and_clubs_keep_to_their_places() {
        let mut world = career_at(2, TeamId(112));
        world.set_market_assistant(true).unwrap();
        let from = noon(2027, 2, 3);
        play_until(&mut world, from, Until::Instant(from));
        let history = world.history();
        let state = world.matchday().unwrap();
        let came = |world: &World| -> Vec<(PersonId, Permit)> {
            world.matchday().unwrap().players.values().filter(|p| from_abroad(p.id))
                .map(|p| (p.id, world.permit_abroad(p, p.joined.unwrap().at))).collect()
        };
        let arrived = came(&world);
        assert!(arrived.len() > 15, "{}", arrived.len());
        assert!(arrived.iter().all(|(_, permit)| !matches!(permit, Permit::No(_))), "{arrived:?}");
        let placed = world.placed(from, &history);
        let short = arrived.iter().filter(|(_, permit)| matches!(permit, Permit::Place(_))).count();
        assert!(short > 0 && placed.values().map(BTreeSet::len).sum::<usize>() >= short, "{short}");
        for club in state.clubs.values() {
            let view = world.registration(Some(&club.code)).unwrap();
            assert!(view.taken <= usize::from(view.places), "{} {} of {}", view.club, view.taken, view.places);
        }
        for (person, _) in &arrived {
            assert_ne!(world.nation(&state.players[person]), "ENG");
        }
        check_deals(&world);
        world.check().unwrap();
        // Boards spend what they can spare on 1 September, and on no other day.
        let first = noon(2027, 9, 1);
        play_until(&mut world, first, Until::Instant(first));
        let day = first.to_london().date();
        let index = super::super::finance::CashIndex::new(&world);
        let clubs: Vec<u32> = world.books().unwrap().ledger().clubs().map(|(club, _)| club).collect();
        let spare: BTreeMap<u32, i128> = clubs.iter().map(|&c| (c, world.spare(c, day, &index).unwrap())).collect();
        let later = noon(2027, 9, 10);
        play_until(&mut world, later, Until::Instant(later));
        let mut spent: BTreeMap<u32, i128> = clubs.iter().map(|&c| (c, 0)).collect();
        for journal in world.books().unwrap().ledger().journals().iter().filter(|j| j.request.key.starts_with("spare/")) {
            assert_eq!(journal.request.effective, day);
            *spent.get_mut(&journal.request.club).unwrap() += i128::from(journal.request.lines[0].amount.pence());
        }
        for club in clubs {
            // In whole steps of £10,000, rounded down.
            let left = spare[&club].max(0) - spent[&club];
            assert!((0..crate::finance::owner::FUNDING_STEP).contains(&left), "{club}: {} of {}", spent[&club], spare[&club]);
        }
        assert!(spent.values().any(|&s| s > 0));
        let now = came(&world);
        assert!(arrived.iter().all(|was| now.contains(was)));
        assert!(now.iter().all(|(_, permit)| !matches!(permit, Permit::No(_))));
        let history = world.history();
        for (team, holders) in world.placed(later, &history) {
            assert!(holders.len() <= 4, "{team:?} {holders:?}");
        }
        world.check().unwrap();
    }
}
