//! The clubs' books in a career (finance plan step F2). A new English v2 career opts in
//! with the finance rule (`RulePayload::Finance`) and then carries books that only
//! `World::finance` changes. The save keeps the commands that changed them, in order,
//! and `World::restore_finance` rebuilds the books from those on load. Step F3 opens every
//! club's books from an opening pack (`World::open_books`), by default the bundled synthetic
//! English pack. From finance model 2 the world posts as it advances (step F4): each London
//! day, once it is over, settles what falls due that day, and each month end accrues the
//! payroll from the contracts, employer's NI, bank interest and amortisation, then closes the
//! month. Income follows each club's schedule of run-rates: gate, hospitality and season
//! tickets on each home league game, travel on each away one, league money by games played
//! and parachute or solidarity money by time, owed by the leagues and paid on the 15th of
//! the next month, and commercial income and overheads by time. A club in the pool plays no
//! fixtures, so its matchday and league money come by time. The books only observe:
//! nothing in them changes a match or a decision.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use chrono::{Datelike, NaiveDate};

use super::{World, WorldError};
use crate::finance::{
    books::{Books, Kind, Raise, Side},
    command::{Command, Outcome},
    ledger::{Line, Party, Period, Reason, Request},
    money::Pence,
    pack::Pack,
    FinanceError,
};
use crate::finance::shortfall::{self, Bill};
use crate::cups::Place;
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::{RuleId, SimInstant, TeamId};

/// The finance model new careers get. Model 1 (F2-F3) only keeps books; model 2 posts
/// payroll, interest, amortisation, due settlements, income and matchday money as the
/// world advances (F4); model 3 turns the season (F5): Premier League merit on the final
/// table, the next season's run-rates from each club's new division and its parachute,
/// and season tickets sold for the season ahead; model 4 gives each club an owner who
/// funds its shortfalls on the 1st of each month (F6); model 5 has a kit maker, a shirt
/// front and a sleeve sponsor at each club (`world/sponsors.rs`); model 6 pays for the front
/// what the Premier League's clubs get on their real commercial incomes (`sponsors::REFIT`).
pub const MODEL: u8 = 6;

/// England's rate; `Books::payroll_tax` has each club's.
pub(super) use crate::finance::forecast::ENGLISH_TAX as NI_PERCENT;
/// Bank and external debt's interest rate, in basis points a year (spec 07 §5.13).
pub(super) const BANK_RATE_BP: i128 = 650;
/// Registrations amortise over four years when the pack has no register (spec 07 §5.2's
/// five-year cap, less the time already run).
pub(super) const AMORTISATION_DAYS: i128 = 4 * 365;
/// Wages are paid on the 28th of the next month and PAYE on the 22nd (finance plan, "Event
/// order and boundaries").
pub(super) const WAGES_DAY: u32 = 28;
pub(super) const TAX_DAY: u32 = 22;
/// The leagues pay a month's money on the 15th of the next (a *prior*: spec 07 §5.4 pays
/// the equal share in ten instalments and the parachute quarterly).
pub(super) const LEAGUE_DAY: u32 = 15;
/// Matchday operations cost 22% of gate and hospitality (spec 07 §5.13).
pub(super) const MATCHDAY_COST_PERCENT: i128 = 22;
/// When boards decide what to do with money the club can spare (market model 6): the day
/// after the summer window shuts.
const PROJECTS_DAY: (u32, u32) = (9, 1);
/// Suppliers and the bank, for costs a club could not pay on the day (F9).
const SUPPLIERS: Party = Party::External(9_001);
const BANK: Party = Party::Lender(9_001);
/// HMRC, the payroll taxes' counterparty.
pub const HMRC: Party = Party::Authority(1);
/// The Premier League, which pays its clubs, the parachutes and solidarity.
pub const PREMIER_LEAGUE: Party = Party::Authority(2);
/// The EFL, which pays its own clubs' central money.
pub const EFL: Party = Party::Authority(3);
/// The FA, which runs the FA Cup and pays its prize money.
pub const THE_FA: Party = Party::Authority(4);
/// FA Cup prize money for winning a tie in each round, in pence: rounds three to five,
/// the quarter-finals, the semi-finals and the final (spec 07 §5.6's ladder, a *prior*:
/// £0.1m-£0.5m a round, £2.0m to the winner, £1.0m to the runner-up), and for losing one.
const CUP_PRIZE_WIN: [i128; 6] = [10_000_000, 15_000_000, 25_000_000, 50_000_000, 100_000_000, 200_000_000];
pub(super) const CUP_PRIZE_LOSE: [i128; 6] = [0, 0, 0, 0, 50_000_000, 100_000_000];
const CUP_ROUND_NAMES: [&str; 6] = ["round three", "round four", "round five", "the quarter-final", "the semi-final", "the final"];
/// The away club's share of an FA Cup gate before Wembley, net of staging (spec 07 §5.6).
pub(super) const CUP_GATE_SHARE_PERCENT: i128 = 45;
/// A pool club's home and away games a season, by which its gate and travel are priced
/// for a cup tie: League Two's 46 games.
pub(super) const POOL_HOME_GAMES: i128 = 23;

/// What a played fixture is, for its money: a league game, an FA Cup round (0 for round
/// three), a playoff (`true` for the final), a tie of the country's cup under the cups rule or
/// a night in Europe (`true` for a final).
#[derive(Clone, Copy, Debug)]
pub(super) enum Tie {
    League,
    Cup(u8),
    Playoff(bool),
    National(Place, &'static crate::cups::Round),
    Europe(bool),
}

impl Tie {
    /// On neutral ground, whose gate is not the clubs'.
    pub(super) fn neutral(self) -> bool {
        match self {
            Tie::League => false,
            Tie::Cup(round) => round >= 4,
            Tie::Playoff(last) => last,
            Tie::National(_, round) => round.neutral,
            Tie::Europe(last) => last,
        }
    }

    fn label(self) -> String {
        match self {
            Tie::League => "league game".into(),
            Tie::Cup(_) => "FA Cup tie".into(),
            Tie::Playoff(_) => "playoff game".into(),
            Tie::National(_, round) => format!("tie, {}", round.title),
            Tie::Europe(_) => "European night".into(),
        }
    }
}

/// The synthetic English opening pack, built by `data/build_finance_pack.py` from spec
/// 07's priors (finance plan step F3). No figure in it is any club's real accounts.
pub const ENGLAND_SYNTHETIC: &str = include_str!("../../../../data/finance/england-synthetic.json");

/// The bundled synthetic English pack.
pub fn england_synthetic() -> Pack {
    Pack::parse(ENGLAND_SYNTHETIC).expect("the bundled opening pack parses")
}

/// Germany's, built by `data/build_finance_abroad.py` from the DFL's and DFB's published
/// division totals (step X1), in pounds at the pack's fixed rate.
const GERMANY_SYNTHETIC: &str = include_str!("../../../../data/finance/germany-synthetic.json");
/// France's, from the DNCG's division totals and the league's projection of its own money.
const FRANCE_SYNTHETIC: &str = include_str!("../../../../data/finance/france-synthetic.json");
/// Spain's, from LaLiga's report on its divisions and the law that shares its money.
const SPAIN_SYNTHETIC: &str = include_str!("../../../../data/finance/spain-synthetic.json");
/// Italy's, from UEFA's report on the top divisions and the press's reading of the FIGC's.
const ITALY_SYNTHETIC: &str = include_str!("../../../../data/finance/italy-synthetic.json");
/// Turkey's, from the same report, the league's distribution and the TFF's spending limits.
const TURKEY_SYNTHETIC: &str = include_str!("../../../../data/finance/turkey-synthetic.json");

/// The bundled synthetic opening pack of a country's world, if it has one.
pub fn synthetic_pack(world: &str) -> Option<Pack> {
    match world {
        crate::ENGLAND | crate::ENGLAND_THREE => Some(england_synthetic()),
        crate::GERMANY => Some(Pack::parse(GERMANY_SYNTHETIC).expect("the bundled opening pack parses")),
        crate::FRANCE => Some(Pack::parse(FRANCE_SYNTHETIC).expect("the bundled opening pack parses")),
        crate::SPAIN => Some(Pack::parse(SPAIN_SYNTHETIC).expect("the bundled opening pack parses")),
        crate::ITALY => Some(Pack::parse(ITALY_SYNTHETIC).expect("the bundled opening pack parses")),
        crate::TURKEY => Some(Pack::parse(TURKEY_SYNTHETIC).expect("the bundled opening pack parses")),
        _ => None,
    }
}

/// One side's cup tie, for the forecast.
#[derive(Clone, Copy, Debug)]
pub(super) struct CupTie {
    pub(super) day: NaiveDate,
    pub(super) at_home: bool,
    pub(super) other: u32,
    pub(super) tie: Tie,
}

/// What posting and forecasting read from the calendar, the results and the contracts,
/// gathered in one pass instead of rescanned for every club. It holds only while those
/// three stand still: build it, post or forecast, drop it. Posting to the books is fine.
#[derive(Default)]
pub(super) struct CashIndex {
    /// Each club's league division in each season of the calendar, from its fixtures. A
    /// club with none in a season was in the pool that season.
    pub(super) divisions: BTreeMap<u16, HashMap<u32, u8>>,
    /// Each club's league games in each season, played or not: (home, all).
    games: HashMap<u16, HashMap<u32, (i128, i128)>>,
    /// Each club's league games in each season, by day: whether it is at home.
    league: HashMap<(u16, u32), Vec<(NaiveDate, bool)>>,
    /// The played fixtures of each London day, in calendar order.
    played: BTreeMap<NaiveDate, Vec<(crate::EventId, super::Fixture, Tie)>>,
    /// Under the cups rule, each club's cup ties drawn so far, played or not.
    ties: HashMap<u32, Vec<CupTie>>,
    /// Each of our clubs' nights in Europe drawn so far, played or not, but for the finals.
    nights: super::european::money::Nights,
    /// Final tables already worked out, by division, season and instant.
    tables: Mutex<BTreeMap<(u8, u16, SimInstant), Arc<Vec<TeamId>>>>,
    /// The long deals signed by under-18s, and when players left for no club.
    long: std::sync::OnceLock<Vec<super::fifa::LongDeal>>,
    releases: std::sync::OnceLock<BTreeMap<crate::PersonId, Vec<SimInstant>>>,
    /// Each club's contracts in force at an instant, by person.
    current: Mutex<BTreeMap<SimInstant, Arc<ByClub>>>,
    /// Each club's group of its division in each season.
    pub(super) groups: BTreeMap<u16, BTreeMap<u32, (u8, u8)>>,
    /// What the clubs' sponsors make of each season, once it is known (`sponsor_form`).
    pub(super) form: Mutex<BTreeMap<u16, Arc<super::sponsors::Form>>>,
}

type ByClub = HashMap<u32, Vec<Wage>>;

/// What a club pays a player.
#[derive(Clone, Copy, Debug)]
pub(super) struct Wage {
    pub person: crate::PersonId,
    /// £ a week today.
    pub weekly: u32,
    /// When it stops, unless he signs again.
    pub expires: SimInstant,
    pub loan: Option<OnLoan>,
    /// The rise his contract is sure of, from when and to what (`fifa::minor_wage`).
    pub later: Option<(NaiveDate, u32)>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum OnLoan {
    /// Here from another club, for good when it ends.
    Here,
    /// Away until this day, when the club pays all of his wage (£ a week) again.
    Away { back: NaiveDate, full: u32 },
}

impl Wage {
    /// What the club is committed to, £ a week: all of it for a player who will be back.
    pub(super) fn committed(&self) -> u32 {
        if let Some(OnLoan::Away { full, .. }) = self.loan { full } else { self.weekly }
    }
}

impl CashIndex {
    pub(super) fn new(world: &World) -> Self {
        let mut out = Self::default();
        let wembley = world.at_home();
        let cup = world.national_cup();
        for event in &world.calendar {
            let super::EventKind::Fixture(fixture) = event.kind else { continue };
            let day = event.at.to_london().date();
            let (home, away) = (fixture.home.0 as u32, fixture.away.0 as u32);
            if let Some(night) = crate::europe::Night::of(event.id) {
                let last = night.round == crate::europe::Round::Final;
                let season = super::season_of(event.at);
                for (team, at_home) in [(fixture.home, true), (fixture.away, false)] {
                    if !last && !team.is_guest() {
                        out.nights.entry((season, team.0 as u32)).or_default().push((day, at_home));
                    }
                }
                if world.results.contains_key(&event.id) {
                    out.played.entry(day).or_default().push((event.id, fixture, Tie::Europe(last)));
                }
                continue;
            }
            if let Some((division, group)) = crate::league::section_of(event.id) {
                let season = super::season_of(event.at);
                let groups = out.groups.entry(season).or_default();
                groups.insert(home, (division, group));
                groups.insert(away, (division, group));
                let divisions = out.divisions.entry(season).or_default();
                divisions.insert(home, division);
                divisions.insert(away, division);
                let games = out.games.entry(season).or_default();
                let at_home = games.entry(home).or_default();
                at_home.0 += 1;
                at_home.1 += 1;
                games.entry(away).or_default().1 += 1;
                out.league.entry((season, home)).or_default().push((day, true));
                if away != home {
                    out.league.entry((season, away)).or_default().push((day, false));
                }
            }
            let played = world.results.contains_key(&event.id);
            let place = Place::of(event.id).filter(|_| cup.is_some());
            if !played && place.is_none() && crate::league::cup_stage(event.id).is_none() {
                continue;
            }
            let tie = if let Some((round, _)) = crate::league::cup_stage(event.id) {
                Tie::Cup(round)
            } else if let Some((place, round)) = place.and_then(|place| Some((place, cup?.round(place)?))) {
                Tie::National(place, round)
            } else if let Some(stage) = crate::league::playoff_of(event.id) {
                // England's finals are at Wembley; abroad every tie has a home side.
                Tie::Playoff(wembley && matches!(stage, (2, 6) | (3, 4)))
            } else if crate::league::division_of(event.id).is_none() {
                // A barrage or a relegation playout.
                Tie::Playoff(false)
            } else {
                Tie::League
            };
            if cup.is_some() && matches!(tie, Tie::Cup(_) | Tie::National(..)) {
                for (club, at_home, other) in [(home, true, away), (away, false, home)] {
                    out.ties.entry(club).or_default().push(CupTie { day, at_home, other, tie });
                }
            }
            if played {
                out.played.entry(day).or_default().push((event.id, fixture, tie));
            }
        }
        out
    }

    /// A club's league games in `season`: (home, all).
    pub(super) fn games(&self, season: u16, club: u32) -> (i128, i128) {
        self.games.get(&season).and_then(|g| g.get(&club)).copied().unwrap_or((0, 0))
    }

    /// A club's league games in `season`, by day: whether it is at home.
    pub(super) fn league_games(&self, season: u16, club: u32) -> &[(NaiveDate, bool)] {
        self.league.get(&(season, club)).map_or(&[], Vec::as_slice)
    }

    /// A club's cup ties from `day` on. Empty without the cups rule.
    pub(super) fn cup_ties(&self, club: u32, day: NaiveDate) -> impl Iterator<Item = &CupTie> {
        self.ties.get(&club).into_iter().flatten().filter(move |tie| tie.day >= day)
    }

    /// A club's nights in Europe in `season`, by day: whether it is at home.
    pub(super) fn nights(&self, season: u16, club: u32) -> &[(NaiveDate, bool)] {
        self.nights.get(&(season, club)).map_or(&[], Vec::as_slice)
    }

    /// Every fixture played on `day`, league or not.
    fn games_on(&self, day: NaiveDate) -> &[(crate::EventId, super::Fixture, Tie)] {
        self.played.get(&day).map_or(&[], Vec::as_slice)
    }

    /// `World::final_table`, worked out once.
    pub(super) fn final_table(&self, world: &World, division: u8, season: u16, at: SimInstant) -> Result<Arc<Vec<TeamId>>, WorldError> {
        let key = (division, season, at);
        if let Some(table) = self.tables.lock().expect("no panic holds it").get(&key) {
            return Ok(table.clone());
        }
        let table = Arc::new(world.final_table(division, season, at)?);
        self.tables.lock().expect("no panic holds it").insert(key, table.clone());
        Ok(table)
    }

    /// Each club's contracts in force at `noon`: each person's latest signed and not yet
    /// expired, by person.
    pub(super) fn current_contracts(&self, world: &World, noon: SimInstant) -> Arc<ByClub> {
        if let Some(current) = self.current.lock().expect("no panic holds it").get(&noon) {
            return current.clone();
        }
        let mut latest: BTreeMap<u64, &crate::contract::Contract> = BTreeMap::new();
        let contracts = world.matchday.as_ref().map_or(&[][..], |s| s.contracts.as_slice());
        let releases = self.releases.get_or_init(|| world.releases());
        for c in contracts.iter().filter(|c| crate::contract::in_force(c, noon, releases.get(&c.person))) {
            let held = latest.entry(c.person.0).or_insert(c);
            if c.signed > held.signed {
                *held = c;
            }
        }
        let mut by_club = ByClub::new();
        let long = self.long.get_or_init(|| world.long_deals());
        let later = |contract: &crate::contract::Contract, weekly| {
            let deal = long.iter().find(|d| (d.person, d.team, d.expires) == (contract.person, contract.team, contract.expires))?;
            let rise = crate::contract::expiry(deal.signed, crate::market::fifa::MINOR);
            (rise > noon).then(|| (rise.to_london().date(), crate::market::fifa::minor_wage(weekly, 4, false)))
        };
        for contract in latest.into_values() {
            let (team, weekly) = (contract.team.0 as u32, contract.weekly);
            let on_loan = world.loan_at(contract.person, noon);
            by_club.entry(team).or_default().push(Wage { person: contract.person, weekly, expires: contract.expires, loan: on_loan.map(|_| OnLoan::Here), later: later(contract, weekly) });
            if let Some(loan) = on_loan {
                let full = (loan.wage.pence() / 100) as u32;
                let own = contracts.iter().filter(|c| c.person == contract.person && c.team.0 as u32 == loan.parent).max_by_key(|c| c.signed);
                by_club.entry(loan.parent).or_default().push(Wage {
                    person: contract.person,
                    weekly: full - weekly,
                    expires: own.expect("he was lent under contract").expires,
                    loan: Some(OnLoan::Away { back: loan.back, full }),
                    later: own.and_then(|own| later(own, full)),
                });
            }
        }
        let by_club = Arc::new(by_club);
        self.current.lock().expect("no panic holds it").insert(noon, by_club.clone());
        by_club
    }
}

impl World {
    /// The finance rule: when it took effect, and its model.
    pub fn finance_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Finance { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Give a new English v2 career books, before its first match. Unlike the English
    /// competition rules this is asked for, so another world is refused, not skipped.
    pub fn enable_finance(&mut self) -> Result<(), WorldError> {
        self.enable_finance_model(MODEL)
    }

    /// `enable_finance` under an older model, for tests and diagnostics that compare them.
    pub(crate) fn enable_finance_model(&mut self, model: u8) -> Result<(), WorldError> {
        if self.finance_rule().is_some() {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let world = crate::league::league_of(&state.clubs).is_ok_and(crate::league::is_world);
        let v2 = state.engines.get(&super::season_of(self.now)).copied().unwrap_or_default()
            == crate::v2::career::MatchEngine::V2;
        if !world || !v2 {
            return Err(WorldError::Finance("finance needs a new career of a country's divisions on the v2 engine".into()));
        }
        if !state.played.is_empty() {
            return Err(WorldError::Finance("finance can only be switched on for a new career".into()));
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Finance { model },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        self.finance = Some(Box::default());
        Ok(())
    }

    /// Open every club's books from `pack`, at the career's start. The pack must pass its
    /// checks, open on today's date and cover every club of the world, the pool included;
    /// clubs it covers outside the world are left out. Returns how many clubs opened.
    pub fn open_books(&mut self, pack: &Pack) -> Result<usize, WorldError> {
        pack.check().map_err(|e| WorldError::Finance(format!("opening pack {}: {e}", pack.id)))?;
        // Where Europe is played, the bundled packs' stand-in for it comes out.
        let played = self.europe_rule().is_some().then(|| self.without_europe(pack)).transpose()?;
        if let Some(played) = &played {
            played.check().map_err(|e| WorldError::Finance(format!("opening pack {} without Europe: {e}", pack.id)))?;
        }
        let pack = played.as_ref().unwrap_or(pack);
        if self.finance_rule().is_some_and(|(_, model)| model >= 2) && self.contracts_rule().is_none() {
            return Err(WorldError::Finance("books that post a payroll need contracts (--contracts)".into()));
        }
        let today = self.now.to_london().date();
        if pack.as_of != today {
            return Err(WorldError::Finance(format!(
                "opening pack {} opens on {}, but the career starts on {today}",
                pack.id, pack.as_of
            )));
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let clubs: Vec<u32> = state.clubs.keys().map(|id| id.0 as u32).collect();
        if let Some(missing) = clubs.iter().find(|&&club| pack.club(club).is_none()) {
            return Err(WorldError::Finance(format!("opening pack {} has no figures for club {missing}", pack.id)));
        }
        if self.books().is_some_and(|books| !books.log().is_empty()) {
            return Err(WorldError::Finance("the books are already open".into()));
        }
        let divisions = CashIndex::new(self).divisions.remove(&super::season_of(self.now)).unwrap_or_default();
        let pool = divisions.values().max().map_or(1, |&lowest| lowest + 1);
        let mut sponsors = self.opening_sponsors(pack, &clubs)?;
        for &club in &clubs {
            let command = pack.open(club).expect("a covered club has an opening");
            self.finance(&command)?;
            let mut schedule = pack.schedule(club).expect("a covered club has run-rates");
            if let Command::Schedule { schedule } = &mut schedule {
                let division = divisions.get(&club).copied().unwrap_or(pool);
                let local = pack.turn.division(division).and_then(|d| d.local.as_ref());
                schedule.payroll_tax = local.map(|l| l.payroll_tax);
                if let Some(deals) = sponsors.remove(&club) {
                    super::sponsors::sign(schedule, deals);
                }
            }
            self.finance(&schedule)?;
        }
        if self.finance_rule().is_some_and(|(_, model)| model >= 3) {
            self.finance(&pack.turn())?;
        }
        if self.finance_rule().is_some_and(|(_, model)| model >= 4) {
            for &club in &clubs {
                // The same owner the board's model draws from the seed: his ambition.
                let ambition = (self.owner(TeamId(u64::from(club))).ambition * 1000.0).round() as u16;
                let command = pack.owner(club, ambition.min(1000)).expect("a covered club has an owner");
                self.finance(&command)?;
            }
        }
        Ok(clubs.len())
    }

    /// Post every London day that has ended since the advance last posted (`World::posted`):
    /// up to the day before `at`'s. A day is posted once, when the advance first passes its
    /// end, so it reads every result and contract of that day.
    pub(super) fn finance_until(&mut self, at: super::SimInstant) -> Result<(), WorldError> {
        if at <= self.posted {
            return Ok(());
        }
        let from = std::mem::replace(&mut self.posted, at);
        if self.finance_rule().is_none_or(|(_, model)| model < 2) || self.finance.is_none() {
            return Ok(());
        }
        let mut day = from.to_london().date();
        let end = at.to_london().date();
        if day >= end {
            return Ok(());
        }
        let index = CashIndex::new(self);
        while day < end {
            self.post_day(day, &index)?;
            day = day.succ_opt().expect("a valid day");
        }
        Ok(())
    }

    pub(super) fn post(&mut self, command: Command) -> Result<(), WorldError> {
        let books = self.finance.as_deref_mut().expect("a career that posts has books");
        books.apply(&command).map_err(|e| WorldError::Finance(format!("{e} ({command:?})")))?;
        Ok(())
    }

    fn post_day(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        self.turn_season(day, index)?;
        self.invoice_sponsors(day)?;
        self.trade_clubs(day, index)?;
        self.fund_owners(day, index)?;
        if self.balanced() && (day.month(), day.day()) == PROJECTS_DAY {
            self.spend_spare(day, index)?;
        }
        let solvency = self.solvency();
        let books = self.finance.as_deref().expect("a career that posts has books");
        // What falls due today: money in before money out, then by obligation.
        let mut due: Vec<_> = books
            .due_on(day)
            .filter(|o| o.outstanding().is_positive())
            // From spending model 2 a club pays what it can (`pay_bills`).
            .filter(|o| !solvency || o.side == Side::Receivable)
            .map(|o| (o.side == Side::Payable, o.id, o.key.clone(), o.outstanding()))
            .collect();
        due.sort_by_key(|(payable, id, _, _)| (*payable, *id));
        for (payable, _, key, amount) in due {
            // A deal's two halves are paid together, once.
            let books = self.finance.as_deref().expect("books");
            if let Some(leg) = books.leg_of(&key).map(str::to_string) {
                if payable {
                    self.post(Command::SettleLeg { leg, date: day })?;
                }
                continue;
            }
            self.post(Command::Settle { key: format!("{key}/settle"), obligation: key, amount, date: day })?;
        }
        if solvency {
            self.pay_bills(day)?;
        }
        self.post_matchday(day, index)?;
        self.post_europe(day)?;
        if self.books().is_some_and(|books| books.turn().is_some()) {
            self.end_season(day, index)?;
        }
        self.sponsor_bonuses(day, index)?;
        if day.succ_opt().is_some_and(|next| next.day() == 1) {
            self.close_month(day, index)?;
        }
        self.regulate(day, index)
    }

    /// Whether a club short of cash borrows and then leaves bills unpaid, instead of paying
    /// from below zero (spending model 2, finance plan step F9).
    pub(super) fn solvency(&self) -> bool {
        self.spending_rule().is_some_and(|(_, model)| model >= 2)
    }

    /// What a club has drawn on its bank facility and the most it may draw today: a tenth
    /// of the season's scheduled income.
    pub fn facility(&self, club: u32) -> (Pence, Pence) {
        let (drawn, limit) = self.facility_at(club, self.today());
        (Pence::new(drawn as i64), Pence::new(limit as i64))
    }

    pub(super) fn facility_at(&self, club: u32, day: NaiveDate) -> (i128, i128) {
        let Some(books) = self.books().filter(|_| self.solvency()) else { return (0, 0) };
        let drawn = -account_balances(books, club, &[2105])[0];
        if books.in_administration(club).is_some() {
            // The bank lends no more, and is paid when the club is sold.
            return (drawn, drawn);
        }
        // On 1 July, before the turn posts, last season's schedule still stands.
        let income = books
            .schedule_at(club, day)
            .or_else(|| books.schedule_at(club, day.pred_opt()?))
            .map_or(0, |s| self.yearly_income(club, s, day));
        (drawn, income * shortfall::FACILITY_PERCENT / 100)
    }

    /// What a club earns in a usual year on `schedule`, with what Europe usually brings it.
    pub(super) fn yearly_income(&self, club: u32, schedule: &crate::finance::books::Schedule, day: NaiveDate) -> i128 {
        let own: i128 = crate::finance::books::REVENUE.iter().map(|&a| i128::from(schedule.annual(a).pence())).sum();
        let noon = SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon");
        own + self.europe_usual(club, schedule, noon)
    }

    fn borrow(&mut self, club: u32, day: NaiveDate, amount: i128, what: &str) -> Result<(), WorldError> {
        if amount <= 0 {
            return Ok(());
        }
        let amount = to_pence(amount)?;
        self.post(Command::Post {
            request: request(format!("facility/{club}/{day}/{what}"), club, day, Reason::Borrowing,
                "drawn on the bank facility".into(), vec![Line::debit(1000, amount), Line::credit(2105, amount)]),
        })
    }

    /// Every club's bills due by today, overdue ones included, as far as its cash and
    /// facility go (`shortfall::plan`). What is left stays owed and is tried again tomorrow.
    /// A club in administration leaves its frozen debts alone, pays what has come since
    /// first, and borrows from its buyer what wages and their tax still lack.
    pub(super) fn pay_bills(&mut self, day: NaiveDate) -> Result<(), WorldError> {
        let books = self.finance.as_deref().expect("a career that posts has books");
        let mut by_club: BTreeMap<u32, Vec<Bill>> = BTreeMap::new();
        let mut needed: BTreeMap<u32, i128> = BTreeMap::new();
        for o in books.due_by(day).filter(|o| o.side == Side::Payable && o.outstanding().is_positive() && !books.frozen(o)) {
            // The month a club went in, its payroll was raised before and is paid after.
            let old = books.in_administration(o.club).is_some_and(|p| {
                books.raised_on(o) <= p.entered && (o.kind != Kind::Wages || o.due <= p.entered)
            });
            if !old && matches!(o.kind, Kind::Wages | Kind::Tax) {
                *needed.entry(o.club).or_default() += i128::from(o.outstanding().pence());
            }
            by_club.entry(o.club).or_default().push(Bill {
                key: o.key.clone(),
                id: o.id,
                kind: o.kind,
                due: o.due,
                owed: i128::from(o.outstanding().pence()),
                whole: books.leg_of(&o.key).is_some(),
                old,
            });
        }
        for (club, bills) in by_club {
            let books = self.finance.as_deref().expect("books");
            let mut cash = account_balances(books, club, &[1000])[0];
            let lacks = needed.get(&club).copied().unwrap_or(0) - cash;
            if lacks > 0 && books.in_administration(club).is_some() {
                self.post(Command::Bridge { club, date: day, amount: to_pence(lacks)? })?;
                cash += lacks;
            }
            let (drawn, limit) = self.facility_at(club, day);
            let on_the_day: Vec<String> = bills.iter().filter(|b| b.due == day).map(|b| b.key.clone()).collect();
            let owed: BTreeMap<String, i128> = bills.iter().map(|b| (b.key.clone(), b.owed)).collect();
            let plan = shortfall::plan(cash, limit - drawn, bills);
            self.borrow(club, day, plan.draw, "bills")?;
            for (key, amount) in plan.pay {
                let leg = self.books().and_then(|b| b.leg_of(&key)).map(str::to_string);
                self.post(match leg {
                    // A deal's two halves are paid together, once.
                    Some(leg) => Command::SettleLeg { leg, date: day },
                    None => {
                        let whole = owed[&key] == amount && on_the_day.contains(&key);
                        let settle = if whole { format!("{key}/settle") } else { format!("{key}/settle/{day}") };
                        Command::Settle { key: settle, obligation: key, amount: to_pence(amount)?, date: day }
                    }
                })?;
            }
        }
        Ok(())
    }

    /// Pay costs from cash. From spending model 2 a club without the cash draws its
    /// facility, and one without that either owes them to `party` from today.
    #[allow(clippy::too_many_arguments)]
    fn spend(&mut self, key: String, club: u32, day: NaiveDate, reason: Reason, memo: String, costs: &[(u16, Pence)], party: Party)
        -> Result<(), WorldError> {
        let total: i128 = costs.iter().map(|(_, amount)| i128::from(amount.pence())).sum();
        if self.solvency() {
            let cash = account_balances(self.books().expect("books"), club, &[1000])[0];
            let (drawn, limit) = self.facility_at(club, day);
            let draw = shortfall::draw(cash, limit - drawn, total);
            if cash + draw < total {
                for &(account, amount) in costs {
                    self.post(Command::Raise {
                        raise: Raise {
                            key: format!("{key}/{account}"),
                            club,
                            side: Side::Payable,
                            kind: Kind::Other,
                            account: 2000,
                            party,
                            counter: account,
                            amount,
                            effective: day,
                            due: day,
                            reason,
                            memo: format!("{memo}, unpaid"),
                        },
                    })?;
                }
                return Ok(());
            }
            self.borrow(club, day, draw, &key)?;
        }
        let mut lines: Vec<Line> = costs.iter().map(|&(account, amount)| Line::debit(account, amount)).collect();
        lines.push(Line::credit(1000, to_pence(total)?));
        self.post(Command::Post { request: request(key, club, day, reason, memo, lines) })
    }

    /// At a month's end a club repays its facility from cash above its board's floor.
    fn repay(&mut self, club: u32, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let (drawn, _) = self.facility_at(club, day);
        if drawn <= 0 || self.books().is_some_and(|b| b.in_administration(club).is_some()) {
            return Ok(());
        }
        let noon = SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon");
        let cash = account_balances(self.books().expect("books"), club, &[1000])[0];
        let amount = drawn.min(cash - self.floor_at(index, club, noon));
        if amount <= 0 {
            return Ok(());
        }
        let amount = to_pence(amount)?;
        self.post(Command::Post {
            request: request(format!("facility/{club}/{day}/repaid"), club, day, Reason::Borrowing,
                "repaid on the bank facility".into(), vec![Line::debit(2105, amount), Line::credit(1000, amount)]),
        })
    }

    /// On the 1st of each month, and on the day its books open, every owner funds what his
    /// club's forecast, as the day
    /// starts and with its live holds, shows short of the board's floor over this month
    /// and the next two, within his cap and willingness (`Forecast::owner_flows`): equity
    /// and an interest-free shareholder loan in his proportions.
    fn fund_owners(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let books = self.finance.as_deref().expect("a career that posts has books");
        let clubs: Vec<u32> = books
            .ledger()
            .clubs()
            .filter(|&(club, opened)| (day.day() == 1 || opened == day) && opened <= day && books.owner(club).is_some())
            // An owner has nothing more to do with a club in administration.
            .filter(|&(club, _)| books.in_administration(club).is_none())
            .map(|(club, _)| club)
            .collect();
        self.fund_clubs(clubs, day, index)
    }

    /// What the owners of `clubs` put in on `day`.
    pub(super) fn fund_clubs(&mut self, clubs: Vec<u32>, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        if clubs.is_empty() {
            return Ok(());
        }
        let start = SimInstant::from_london(day.and_hms_opt(0, 0, 0).expect("midnight")).single().expect("midnight");
        // The decision looks no further than the end of the month two after this one, so
        // neither does its forecast.
        let mut last = Period::of(day);
        for _ in 1..crate::finance::owner::FUNDING_MONTHS {
            last = last.next();
        }
        let mut decisions = Vec::new();
        for club in clubs {
            let books = self.finance.as_deref().expect("books");
            let pay = self.pay(club, day);
            let owner = *books.owner(club).expect("filtered");
            let forecast = self.forecast_at(club, super::forecast::Scenario::Base, start, index, Some(last.last_day()))?;
            let holds: Vec<_> = books.reservations(club).flat_map(|r| r.flows(&pay, forecast.due())).collect();
            if let Some(flow) = forecast.owner_flows(&holds).into_iter().find(|f| f.date == day) {
                decisions.push((club, owner, flow.amount));
            }
        }
        for (club, owner, amount) in decisions {
            let equity = amount * owner.equity_percent() / 100;
            let loan = amount - equity;
            let mut lines = vec![Line::debit(1000, to_pence(amount)?)];
            if equity > 0 {
                lines.push(Line::credit(3200, to_pence(equity)?));
            }
            if loan > 0 {
                let mut line = Line::credit(2110, to_pence(loan)?);
                line.party = Some(Party::Owner(club));
                lines.push(line);
            }
            let month = Period::of(day);
            self.post(Command::Post {
                request: request(
                    format!("owner/{club}/{month}"),
                    club,
                    day,
                    Reason::OwnerFunding,
                    format!("the {} funds {}: {} as equity, {} as an interest-free loan",
                        owner.kind.label(), Pence::new(amount as i64), Pence::new(equity as i64), Pence::new(loan as i64)),
                    lines,
                ),
            })?;
        }
        Ok(())
    }

    /// The day after the summer window shuts, each board looks at what the club can spare
    /// (`World::spare`), before the day's own money moves. The owner takes some of it back
    /// against his loans, by his profit motive, and the rest goes into the ground and the
    /// training ground. The forecast leaves it out, and no answer the board has given
    /// changes: cash stays above the floor on every day it did before
    /// (`planning/proofs/SpareCash.lean`).
    fn spend_spare(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let books = self.books().expect("books");
        let clubs = books.ledger().clubs().map(|(club, _)| club).filter(|&club| books.in_administration(club).is_none());
        for club in clubs.collect::<Vec<u32>>() {
            let spare = self.spare(club, day, index)?;
            let books = self.books().expect("books");
            let loans = -account_balances(books, club, &[2110])[0];
            let profit = books.owner(club).map_or(0.0, |o| o.kind.profit());
            let (repaid, built) = crate::finance::owner::split(spare, loans, profit);
            let mut back = Line::debit(2110, to_pence(repaid)?);
            back.party = Some(Party::Owner(club));
            let (built, works) = self.september(club, day, built, index)?;
            let ground = Line::debit(1300, to_pence(built)?);
            for (what, memo, line, amount) in [
                ("loan", "repaid on the owner's loan", back, repaid),
                ("projects", if works.is_some() { "the ground" } else { "the ground and the training ground" }, ground, built),
            ] {
                if amount > 0 {
                    let key = format!("spare/{club}/{day}/{what}");
                    let lines = vec![line, Line::credit(1000, to_pence(amount)?)];
                    self.post(Command::Post {
                        request: request(key, club, day, Reason::Payment, memo.into(), lines),
                    })?;
                }
            }
            if let Some(works) = works {
                self.build(works)?;
            }
            self.board_stand(club, day, index)?;
        }
        Ok(())
    }

    /// A division's final table for `season`, after the orders in force at `at`.
    pub(super) fn final_table(&self, division: u8, season: u16, at: SimInstant) -> Result<Vec<TeamId>, WorldError> {
        let (entrants, games) = self.division_games(division, season);
        let rows = self.settle_table(entrants, games, season, at)?;
        Ok(rows.into_iter().map(|row| row.team).collect())
    }

    /// A division's clubs in `season` and its results so far.
    pub(super) fn division_games(&self, division: u8, season: u16) -> (BTreeSet<TeamId>, Vec<(super::Fixture, super::Score)>) {
        let mut entrants = BTreeSet::new();
        let mut games = Vec::new();
        for event in &self.calendar {
            if let super::EventKind::Fixture(fixture) = event.kind
                && crate::league::division_of(event.id) == Some(division)
                && super::season_of(event.at) == season
            {
                entrants.extend([fixture.home, fixture.away]);
                if let Some(result) = self.results.get(&event.id) {
                    games.push((fixture, result.score));
                }
            }
        }
        (entrants, games)
    }

    /// Whether this is the English world, whose money is England's.
    pub(super) fn at_home(&self) -> bool {
        self.books().and_then(|b| b.turn()).is_none_or(|t| t.divisions.iter().all(|d| d.local.is_none()))
    }

    /// The days and rates `club`'s payroll is paid on, as the books post it.
    pub fn pay(&self, club: u32, day: NaiveDate) -> crate::finance::forecast::PayCalendar {
        let tax_percent = self.books().map_or(NI_PERCENT, |books| books.payroll_tax(club, day));
        crate::finance::forecast::PayCalendar { tax_percent, ..super::forecast::PAY }
    }

    /// Each club's rank in its division's results table for `season`, in the divisions that
    /// pay by one: its places over the seasons before, the world's own where it has played
    /// them and the pack's before that. Nobody is ranked where no league pays so.
    fn results_ranks(&self, turn: &crate::finance::turn::Turn, season: u16, index: &CashIndex) -> Result<HashMap<u32, usize>, WorldError> {
        let paid: Vec<u8> = turn
            .divisions
            .iter()
            .filter(|d| d.local.as_ref().is_some_and(|l| !l.ladder.is_empty()))
            .map(|d| d.division)
            .collect();
        let Some(&lowest) = paid.iter().max() else { return Ok(HashMap::new()) };
        let Some(now) = index.divisions.get(&season) else { return Ok(HashMap::new()) };
        // Each past season's places, latest first, over the divisions that count.
        let mut past: Vec<HashMap<u32, u16>> = Vec::new();
        for back in 1..=turn.results.len() as u16 {
            let then = season - back;
            if !index.divisions.contains_key(&then) {
                past.push(turn.placed.iter().map(|(&club, &place)| (club, place)).collect());
                continue;
            }
            let end = NaiveDate::from_ymd_opt(i32::from(then) + 1, 6, 30).and_then(|d| d.and_hms_opt(23, 59, 59)).expect("a time");
            let at = SimInstant::from_london(end).single().expect("a time");
            let mut places = HashMap::new();
            for division in 1..=lowest {
                for &team in index.final_table(self, division, then, at)?.iter() {
                    places.insert(team.0 as u32, places.len() as u16 + 1);
                }
            }
            past.push(places);
        }
        let scored = now.values().filter(|&&d| d <= lowest).count() as u16;
        let weights = |division: u8| -> &[u8] {
            let own = turn.division(division).and_then(|d| d.local.as_ref()).map(|l| l.results.as_slice());
            own.filter(|w| !w.is_empty()).unwrap_or(&turn.results)
        };
        let mut ranks = HashMap::new();
        for division in paid {
            let clubs: Vec<_> = now
                .iter()
                .filter(|&(_, &d)| d == division)
                .map(|(&club, _)| (club, past.iter().map(|places| places.get(&club).copied()).collect()))
                .collect();
            for (rank, club) in crate::finance::turn::results_order(weights(division), scored, &clubs).into_iter().enumerate() {
                ranks.insert(club, rank);
            }
        }
        Ok(ranks)
    }

    /// On the last day of a club's season (its schedule's): merit from the final table,
    /// owed by the league and paid on the 15th of the next month, and a league club's season
    /// tickets still deferred, earned now that no home game is left.
    fn end_season(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let books = self.finance.as_deref().expect("books");
        let turn = books.turn().cloned().expect("checked by the caller");
        let ending: Vec<u32> = books
            .ledger()
            .clubs()
            .map(|(club, _)| club)
            .filter(|&club| books.schedule_at(club, day).is_some_and(|s| s.until == day))
            .collect();
        if ending.is_empty() {
            return Ok(());
        }
        let noon = SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon");
        let close = SimInstant::from_london(day.and_hms_opt(23, 59, 59).expect("a time")).single().expect("a time");
        let season = super::season_of(noon);
        let due = {
            let next = Period::of(day).next();
            NaiveDate::from_ymd_opt(next.year, next.month, LEAGUE_DAY).expect("a valid day")
        };
        for money in turn.divisions.iter().filter(|d| d.pays_places()) {
            let table = index.final_table(self, money.division, season, close)?;
            let places = table.len();
            for (i, &team) in table.iter().enumerate() {
                let club = team.0 as u32;
                if !ending.contains(&club) {
                    continue;
                }
                let amount = money.place_money(i + 1, places);
                if amount == 0 {
                    continue;
                }
                self.post(Command::Raise {
                    raise: Raise {
                        key: format!("merit/{club}/{season}"),
                        club,
                        side: Side::Receivable,
                        kind: Kind::Other,
                        account: 1100,
                        party: payer(Some(&turn), money.division),
                        counter: 4100,
                        amount: to_pence(amount)?,
                        effective: day,
                        due,
                        reason: Reason::Receipt,
                        memo: format!("merit for finishing {} of {places}", i + 1),
                    },
                })?;
            }
        }
        // A pool club's June income earns the last of its tickets by time.
        for club in ending.into_iter().filter(|&club| index.games(season, club).1 > 0) {
            let books = self.finance.as_deref().expect("books");
            let left = -account_balances(books, club, &[2030])[0];
            if left > 0 {
                let left = to_pence(left)?;
                self.post(Command::Post {
                    request: request(format!("tickets/{club}/{season}/left"), club, day, Reason::Receipt,
                        "season tickets earned at the season's end".into(), vec![Line::debit(2030, left), Line::credit(4210, left)]),
                })?;
            }
        }
        Ok(())
    }

    /// On the first day after a club's schedule ends: its next season's run-rates, from
    /// the division it now plays in, the one it left and any parachute, and the season
    /// tickets sold for it. The new season's fixtures are published by then.
    fn turn_season(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let Some(yesterday) = day.pred_opt() else { return Ok(()) };
        let books = self.finance.as_deref().expect("books");
        let Some(turn) = books.turn().cloned() else { return Ok(()) };
        let starting: Vec<(u32, crate::finance::books::Schedule)> = books
            .ledger()
            .clubs()
            .filter(|&(club, _)| books.schedule_at(club, day).is_none())
            .filter_map(|(club, _)| Some((club, books.schedule_at(club, yesterday)?.clone())))
            .collect();
        if starting.is_empty() {
            return Ok(());
        }
        let noon = SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon");
        let season = super::season_of(noon);
        let seasons = &index.divisions;
        let pool_of = |s: u16| seasons.get(&s).and_then(|d| d.values().max()).map(|&lowest| lowest + 1);
        let (Some(now_pool), Some(then_pool)) = (pool_of(season), pool_of(season - 1)) else {
            return Err(WorldError::Finance(format!("the {season} season's fixtures are not published for the season turn")));
        };
        let ranks = self.results_ranks(&turn, season, index)?;
        let relief = relegation_money(&turn, seasons, season);
        self.price_season(season)?;
        let division = |s: u16, club: u32, pool: u8| seasons.get(&s).and_then(|d| d.get(&club)).copied().unwrap_or(pool);
        for (club, last) in starting {
            let (from, to) = (division(season - 1, club, then_pool), division(season, club, now_pool));
            let parachute = if to == 1 {
                None
            } else {
                last_top(seasons, club, season, turn.history.get(&club).copied())
                    .and_then(|(l, run)| turn.parachute_year(season, l, run))
            };
            let until = last.until.with_year(last.until.year() + 1).unwrap_or(last.until + chrono::Duration::days(365));
            let mut next = turn
                .next_schedule_with(&last, (from, to), parachute, relief.get(&club).copied().unwrap_or(Pence::ZERO),
                    ranks.get(&club).copied(), self.next_sponsors(&last, (from, to), day, index)?, (day, until))
                .map_err(|e| WorldError::Finance(format!("club {club}'s season turn: {e}")))?;
            self.price_schedule(club, season, index, &mut next)?;
            let tickets = i128::from(next.annual(4210).pence());
            self.post(Command::Schedule { schedule: next })?;
            if tickets > 0 {
                let tickets = to_pence(tickets)?;
                self.post(Command::Post {
                    request: request(format!("tickets/{club}/{season}"), club, day, Reason::Receipt,
                        format!("season tickets sold for {season}/{:02}", (season + 1) % 100),
                        vec![Line::debit(1000, tickets), Line::credit(2030, tickets)]),
                })?;
            }
        }
        Ok(())
    }

    /// Each fixture played today: the home club's gate and hospitality, the cost of
    /// staging it and, for a league game, the season tickets it earns; an early FA Cup
    /// round's gate shared with the away club; the away side's travel; and FA Cup prize
    /// money. Wembley's games (the cup's semi-finals and final, the playoff finals) earn
    /// the clubs no gate here: the competitions keep and pool it, and the pool's shares
    /// wait for a pack that carries them.
    fn post_matchday(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let games = index.games_on(day);
        if games.is_empty() {
            return Ok(());
        }
        let season = super::season_of(super::SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon"));
        let takings = self.takings(season, &games.iter().map(|g| g.0).collect());
        for &(event, fixture, tie) in games {
            let (home, away) = (fixture.home.0 as u32, fixture.away.0 as u32);
            if !tie.neutral() {
                self.post_gate(event, day, (home, away), tie, index.games(season, home), takings.get(&event))?;
                self.post_travel(event, day, away, tie, index.games(season, away))?;
            }
            match tie {
                Tie::Cup(round) => self.post_cup_prize(event, day, round, fixture)?,
                Tie::National(place, round) => self.post_national_prize(event, day, place, round, fixture)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn post_gate(&mut self, event: crate::EventId, day: NaiveDate, (home, away): (u32, u32), tie: Tie,
        (at_home, _): (i128, i128), takings: Option<&[i128; 2]>) -> Result<(), WorldError> {
        let books = self.finance.as_deref().expect("books");
        let Some(schedule) = books.schedule_at(home, day).cloned() else { return Ok(()) };
        // A pool club plays no league games in the world: price its gate by a League Two
        // season's 23 home games.
        let home_games = if at_home > 0 { at_home } else { POOL_HOME_GAMES };
        let per = |account: u16| i128::from(schedule.annual(account).pence()) / home_games;
        let what = format!("home {}", tie.label());
        // Part of the pack's gate is the cups', which the cups rule posts tie by tie.
        let part = if matches!(tie, Tie::League) { self.league_part(crate::league::division_of(event)) } else { 1_000 };
        // Nobody has a season ticket for Europe, so a night there sells them all.
        let usual = if matches!(tie, Tie::Europe(_)) {
            super::european::money::night(&schedule, home_games)
        } else {
            [4200, 4220].map(|account| per(account) * part / 1_000)
        };
        // Under the tickets rule the money follows the crowd that came (`World::takings`).
        let [gate, hospitality] = [0, 1].map(|k| takings.map_or(usual[k], |t| usual[k] * t[k] / 1_000_000));
        let mut lines = vec![Line::debit(1000, to_pence(gate + hospitality)?)];
        for (account, amount) in [(4200, gate), (4220, hospitality)] {
            if amount > 0 {
                lines.push(Line::credit(account, to_pence(amount)?));
            }
        }
        if lines.len() > 1 {
            self.post(Command::Post {
                request: request(format!("matchday/{}/{home}", event.0), home, day, Reason::Receipt,
                    format!("gate and hospitality, {what}"), lines),
            })?;
            let cost = (gate + hospitality) * MATCHDAY_COST_PERCENT / 100;
            if cost > 0 {
                let cost = to_pence(cost)?;
                self.post(Command::Post {
                    request: request(format!("matchday/{}/{home}/cost", event.0), home, day, Reason::Payment,
                        format!("staging a {what}"), vec![Line::debit(5400, cost), Line::credit(1000, cost)]),
                })?;
            }
        }
        self.share_gate(event, day, (home, away), tie, gate)?;
        // Season tickets sold in advance are earned league game by league game, never past
        // what was sold.
        if matches!(tie, Tie::League) {
            let books = self.finance.as_deref().expect("books");
            let deferred = -account_balances(books, home, &[2030])[0];
            let release = per(4210).min(deferred);
            if release > 0 {
                let release = to_pence(release)?;
                self.post(Command::Post {
                    request: request(format!("matchday/{}/{home}/tickets", event.0), home, day, Reason::Receipt,
                        "season tickets earned, home league game".into(), vec![Line::debit(2030, release), Line::credit(4210, release)]),
                })?;
            }
        }
        Ok(())
    }

    fn post_travel(&mut self, event: crate::EventId, day: NaiveDate, away: u32, tie: Tie,
        (at_home, all): (i128, i128)) -> Result<(), WorldError> {
        let books = self.finance.as_deref().expect("books");
        let Some(schedule) = books.schedule_at(away, day) else { return Ok(()) };
        let away_games = if all - at_home > 0 { all - at_home } else { POOL_HOME_GAMES };
        let travel = if matches!(tie, Tie::Europe(_)) {
            super::european::money::TRIP
        } else {
            i128::from(schedule.annual(5410).pence()) / away_games
        };
        if travel > 0 {
            let what = format!("away {}", tie.label());
            let travel = to_pence(travel)?;
            self.spend(format!("matchday/{}/{away}/travel", event.0), away, day, Reason::Payment,
                format!("travel, {what}"), &[(5410, travel)], SUPPLIERS)?;
        }
        Ok(())
    }

    /// FA Cup prize money for a played tie, owed by the FA and paid on the 15th of the
    /// next month.
    fn post_cup_prize(&mut self, event: crate::EventId, day: NaiveDate, round: u8, fixture: super::Fixture) -> Result<(), WorldError> {
        let Some(winner) = self.tie_winner(&(event, fixture)) else { return Ok(()) };
        let loser = if winner == fixture.home { fixture.away } else { fixture.home };
        let round = usize::from(round);
        for (club, amount, how) in [(winner, CUP_PRIZE_WIN[round], "winning"), (loser, CUP_PRIZE_LOSE[round], "losing")] {
            let memo = format!("FA Cup prize money for {how} {}", CUP_ROUND_NAMES[round]);
            self.raise_prize(event, day, club.0 as u32, amount, THE_FA, memo)?;
        }
        Ok(())
    }

    /// Prize money for a cup tie, owed from its day and paid on the 15th of the next month.
    pub(super) fn raise_prize(&mut self, event: crate::EventId, day: NaiveDate, club: u32, amount: i128, party: Party, memo: String)
        -> Result<(), WorldError> {
        if amount == 0 || self.finance.as_deref().expect("books").schedule_at(club, day).is_none() {
            return Ok(());
        }
        let next = Period::of(day).next();
        self.post(Command::Raise {
            raise: Raise {
                key: format!("cup/{}/{club}", event.0),
                club,
                side: Side::Receivable,
                kind: Kind::Other,
                account: 1100,
                party,
                counter: 4140,
                amount: to_pence(amount)?,
                effective: day,
                due: NaiveDate::from_ymd_opt(next.year, next.month, LEAGUE_DAY).expect("a valid day"),
                reason: Reason::Receipt,
                memo,
            },
        })
    }

    /// A month's income and overheads from the club's schedule: league money by league
    /// games played (by time for a club in the pool), parachute or solidarity by time,
    /// commercial income and overheads by time. `played` is the month's league games, its
    /// wins less its defeats and the division.
    fn post_income(&mut self, club: u32, day: NaiveDate, opened: NaiveDate, played: (i128, i128, u8), season: (i128, i128)) -> Result<(), WorldError> {
        let books = self.finance.as_deref().expect("books");
        let Some(schedule) = books.schedule_at(club, day).cloned() else { return Ok(()) };
        let period = Period::of(day);
        let start = opened.max(period.first_day()).max(schedule.from);
        let days = i128::from((day - start).num_days() + 1);
        let month = format!("{period}");
        let by_time = |account: u16| i128::from(schedule.by_time(account).pence()) * days / 365;
        let pool = season.1 == 0;
        let due = {
            let next = period.next();
            NaiveDate::from_ymd_opt(next.year, next.month, LEAGUE_DAY).expect("a valid day")
        };
        let (games, won, division) = played;
        let turn = books.turn();
        let swing = turn.and_then(|t| t.division(division)).map_or(0, |d| d.swing()) * won;
        let central = if pool { by_time(4100) } else { i128::from(schedule.annual(4100).pence()) * games / season.1 + swing };
        let league = payer(turn, division);
        let top = payer(turn, 1);
        for (key, account, amount, party, memo) in [
            ("central", 4100, central, league, if pool { "league money by time, in the pool".to_string() } else { format!("league money for {games} league games") }),
            ("solidarity", 4120, by_time(4120), top, "parachute or solidarity money by time".to_string()),
        ] {
            if amount > 0 {
                self.post(Command::Raise {
                    raise: Raise {
                        key: format!("{key}/{club}/{month}"),
                        club,
                        side: Side::Receivable,
                        kind: Kind::Other,
                        account: 1100,
                        party,
                        counter: account,
                        amount: to_pence(amount)?,
                        effective: day,
                        due,
                        reason: Reason::Receipt,
                        memo,
                    },
                })?;
            }
        }
        let mut income: Vec<u16> = vec![4300, 4310, 4320, 4340];
        if pool {
            income.extend([4200, 4220]);
        }
        let parts: Vec<(u16, i128)> = income.into_iter().map(|a| (a, by_time(a))).filter(|(_, v)| *v > 0).collect();
        let total: i128 = parts.iter().map(|(_, v)| v).sum();
        if total > 0 {
            let mut lines = vec![Line::debit(1000, to_pence(total)?)];
            for (account, amount) in parts {
                lines.push(Line::credit(account, to_pence(amount)?));
            }
            self.post(Command::Post {
                request: request(format!("income/{club}/{month}"), club, day, Reason::Receipt,
                    if pool { "commercial and matchday income by time, in the pool".into() } else { "commercial income by time".into() }, lines),
            })?;
        }
        self.earn_sponsors(&schedule, club, (start, day))?;
        // A pool club has no home league games to earn its season tickets on: it earns what
        // it holds by time over the days left in its season, so June earns the last of them
        // (model 3).
        if pool && self.finance_rule().is_some_and(|(_, model)| model >= 3) {
            let books = self.finance.as_deref().expect("books");
            let deferred = -account_balances(books, club, &[2030])[0];
            let left = i128::from((schedule.until - start).num_days() + 1);
            let release = if left > 0 { deferred * days / left } else { deferred };
            if release > 0 {
                let release = to_pence(release)?;
                self.post(Command::Post {
                    request: request(format!("tickets/{club}/{month}"), club, day, Reason::Receipt,
                        "season tickets earned by time, in the pool".into(), vec![Line::debit(2030, release), Line::credit(4210, release)]),
                })?;
            }
        }
        let mut costs: Vec<u16> = vec![5130, 5140, 5420, 5430];
        if pool {
            costs.push(5410);
        }
        let staff = by_time(crate::finance::turn::STAFF) + self.staff_costs(club, start, day, day);
        let managers = self.managers_bill(club, day)
            .map(|bill| self.manager_costs(&bill, club, &schedule, (start, day), staff)).unwrap_or_default();
        let mut parts: Vec<(u16, Pence)> = Vec::new();
        for account in costs {
            let amount = if account == crate::finance::turn::STAFF { staff + managers.staff } else { by_time(account) };
            if amount > 0 {
                parts.push((account, to_pence(amount)?));
            }
        }
        if managers.coach > 0 {
            parts.insert(0, (super::packages::COACH, to_pence(managers.coach)?));
        }
        self.post_compensation(club, day, managers.sold)?;
        if !parts.is_empty() {
            self.spend(format!("overheads/{club}/{month}"), club, day, Reason::Payment,
                if pool { "staff, administration, facilities, academy and travel by time, in the pool".into() }
                else { "staff, administration, facilities and academy by time".into() }, &parts, SUPPLIERS)?;
        }
        Ok(())
    }

    /// The month's payroll, payroll tax, interest and amortisation for every open club, and
    /// then its close.
    fn close_month(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let period = Period::of(day);
        let books = self.finance.as_deref().expect("a career that posts has books");
        let clubs: Vec<(u32, NaiveDate)> = books.ledger().clubs().filter(|&(_, opened)| opened <= day).collect();
        let earned = self.payroll_days(&clubs, period);
        let season = super::season_of(super::SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon"));
        // League games played this month, and the division they were in.
        let mut played: HashMap<u32, (i128, i128, u8)> = HashMap::new();
        let mut d = period.first_day();
        while d <= day {
            for &(event, fixture, _) in index.games_on(d) {
                let Some(division) = crate::league::division_of(event) else { continue };
                let score = self.results[&event].score;
                let won = i128::from(score.home > score.away) - i128::from(score.home < score.away);
                for (club, won) in [(fixture.home.0 as u32, won), (fixture.away.0 as u32, -won)] {
                    let entry = played.entry(club).or_insert((0, 0, division));
                    *entry = (entry.0 + 1, entry.1 + won, division);
                }
            }
            d = d.succ_opt().expect("a valid day");
        }
        let days_in_month = i128::from(period.last_day().day());
        let next = period.next();
        let on = |d: u32| NaiveDate::from_ymd_opt(next.year, next.month, d).expect("a valid pay day");
        for &(club, opened) in &clubs {
            let games = played.get(&club).copied().unwrap_or((0, 0, 0));
            self.post_income(club, day, opened, games, index.games(season, club))?;
            let start = opened.max(period.first_day());
            let days = i128::from((day - start).num_days() + 1);
            let month = format!("{period}");
            // Weekly wages, a year of 52 weeks, a twelfth a month and each day of a part month.
            let weekly_days = i128::from(earned.get(&club).copied().unwrap_or(0));
            let wages = weekly_days * 52 * 100 / (12 * days_in_month);
            if wages > 0 {
                let wages = to_pence(wages)?;
                self.post(Command::Raise {
                    raise: Raise {
                        key: format!("payroll/{club}/{month}"),
                        club,
                        side: Side::Payable,
                        kind: Kind::Wages,
                        account: 2020,
                        party: Party::Staff,
                        counter: 5100,
                        amount: wages,
                        effective: day,
                        due: on(WAGES_DAY),
                        reason: Reason::Payroll,
                        memo: format!("wages earned in {month}, from the contracts"),
                    },
                })?;
                let rate = self.finance.as_deref().expect("books").payroll_tax(club, day);
                let tax = i128::from(wages.pence()) * rate / 100;
                if tax > 0 {
                    self.post(Command::Raise {
                        raise: Raise {
                            key: format!("payroll/{club}/{month}/ni"),
                            club,
                            side: Side::Payable,
                            kind: Kind::Tax,
                            account: 2020,
                            party: HMRC,
                            counter: 5110,
                            amount: to_pence(tax)?,
                            effective: day,
                            due: on(TAX_DAY),
                            reason: Reason::Payroll,
                            memo: format!("employer's {} on {month}'s wages", if self.at_home() { "NI" } else { "social costs" }),
                        },
                    })?;
                }
            }
            let books = self.finance.as_deref().expect("books");
            let balances = account_balances(books, club, &[1200, 1210, 2100, 2105]);
            let debt = -(balances[2] + balances[3]);
            let interest = debt * BANK_RATE_BP * days / (10_000 * 365);
            if interest > 0 {
                let interest = to_pence(interest)?;
                self.spend(format!("interest/{club}/{month}"), club, day, Reason::Interest,
                    format!("6.5% on {} of bank debt for {days} days", Pence::new(debt as i64)), &[(5700, interest)], BANK)?;
            }
            // Registered players amortise one by one; the opening's pooled balance by time.
            let (registered, posted) = self.finance.as_deref().expect("books").registered(club);
            let (cost, amortised) = (balances[0] - registered, balances[1] + posted);
            let charge = (cost * days / AMORTISATION_DAYS).min(cost + amortised);
            if charge > 0 {
                let charge = to_pence(charge)?;
                self.post(Command::Post {
                    request: request(
                        format!("amortisation/{club}/{month}"),
                        club,
                        day,
                        Reason::Amortisation,
                        "registrations over four years".into(),
                        vec![Line::debit(5300, charge), Line::credit(1210, charge)],
                    ),
                })?;
            }
            if registered > 0 {
                self.post(Command::Amortise { club, to: next.first_day() })?;
            }
            if self.solvency() {
                self.repay(club, day, index)?;
            }
            self.post(Command::Close { club, period })?;
        }
        Ok(())
    }

    /// Each club's weekly wages summed over the days of `period` its players were under
    /// contract with it (from the day its books opened), read at noon in London each day.
    fn payroll_days(&self, clubs: &[(u32, NaiveDate)], period: Period) -> BTreeMap<u32, u64> {
        let Some(state) = self.matchday.as_ref() else { return BTreeMap::new() };
        let opened: HashMap<u32, NaiveDate> = clubs.iter().copied().collect();
        let mut by_person: BTreeMap<u64, Vec<&crate::contract::Contract>> = BTreeMap::new();
        for contract in &state.contracts {
            by_person.entry(contract.person.0).or_default().push(contract);
        }
        let releases = self.releases();
        let people: Vec<_> = by_person.into_iter().map(|(person, held)| (releases.get(&crate::PersonId(person)), held)).collect();
        let mut out: BTreeMap<u32, u64> = BTreeMap::new();
        let mut day = period.first_day();
        while day <= period.last_day() {
            let noon = super::SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon"))
                .single()
                .expect("noon in London is a single instant");
            for (left, contracts) in &people {
                // As `World::contract_at`: the latest contract signed and not yet expired.
                let current = contracts
                    .iter()
                    .filter(|c| crate::contract::in_force(c, noon, *left))
                    .max_by_key(|c| c.signed);
                if let Some(contract) = current {
                    let club = contract.team.0 as u32;
                    let mut pays = |club: u32, weekly: u32| {
                        if opened.get(&club).is_some_and(|&from| from <= day) {
                            *out.entry(club).or_default() += u64::from(weekly);
                        }
                    };
                    pays(club, contract.weekly);
                    if let Some(loan) = self.loan_at(contract.person, noon) {
                        pays(loan.parent, (loan.wage.pence() / 100) as u32 - contract.weekly);
                    }
                }
            }
            day = day.succ_opt().expect("a valid day");
        }
        out
    }

    /// The clubs' books, in a career with the finance rule.
    pub fn books(&self) -> Option<&Books> {
        self.finance.as_deref()
    }

    /// Apply a finance command. It must name a club of this world and speak only about
    /// days already over or today: a closed period must have ended, and nothing may be
    /// dated after today. The books are unchanged on an error.
    pub fn finance(&mut self, command: &Command) -> Result<Outcome, WorldError> {
        let today = self.now.to_london().date();
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if let Some(club) = command.clubs().into_iter().find(|&club| !state.clubs.contains_key(&TeamId(u64::from(club)))) {
            return Err(WorldError::Finance(format!("club {club} is not in this career")));
        }
        if matches!(command, Command::Rule { .. }) {
            return Err(WorldError::Finance("the boards keep their own rulings".into()));
        }
        if matches!(command, Command::File { .. } | Command::Order { .. } | Command::Decide { .. }) {
            return Err(WorldError::Finance("the leagues file and decide their own cases".into()));
        }
        if matches!(command, Command::Administration { .. } | Command::Bridge { .. } | Command::Takeover { .. } | Command::WriteOff { .. }) {
            return Err(WorldError::Finance("a club goes into administration, and out of it, by its league's rules".into()));
        }
        if matches!(command, Command::Ownership { .. }) {
            return Err(WorldError::Finance("owners sell their clubs themselves".into()));
        }
        if matches!(command, Command::Agree { .. }) {
            return Err(WorldError::Finance("players sign for a club at the weekly reviews".into()));
        }
        if matches!(command, Command::Lend { .. } | Command::HandBack { .. }) {
            return Err(WorldError::Finance("loans go through the transfer market".into()));
        }
        if matches!(command, Command::Prices { .. }) {
            return Err(WorldError::Finance("a club's board or its manager sets its ticket prices (tickets)".into()));
        }
        if let Command::Challenge { order, date } = command {
            self.check_challenge(order, *date)?;
        }
        let day = command.latest_day();
        let future = match command {
            Command::Close { .. } => day >= today,
            _ => day > today,
        };
        if future {
            return Err(WorldError::Finance(format!("{day} is not over yet (today is {today})")));
        }
        // A hold is accepted only if it fits with every live hold of the club (F6).
        if let Command::Reserve { reservation } = command
            && self.books().is_some_and(|books| books.reservations(reservation.club).all(|held| held != reservation))
        {
            self.fits(reservation)?;
        }
        // A new deal needs the buyer free to register players and able to pay for it; its
        // bid's hold gives way to it.
        let mut held = false;
        if let Command::Deal { deal } = command
            && self.books().is_some_and(|books| books.deal(&deal.key).is_none())
        {
            if let Some(case) = self.registration_block(TeamId(u64::from(deal.buyer)), self.now, crate::contract::OfferKind::Sign) {
                return Err(WorldError::Finance(format!("simulated case {case} blocks this registration")));
            }
            self.fits(&deal.hold())?;
            self.check_registration(deal)?;
            held = self.books().is_some_and(|books| books.reservations(deal.buyer).any(|r| r.key == deal.key));
        }
        let books = self
            .finance
            .as_deref_mut()
            .ok_or_else(|| WorldError::Finance("this career has no books (create it with --finance)".into()))?;
        let outcome = books.apply(command).map_err(|e| WorldError::Finance(e.to_string()))?;
        if let (true, Command::Deal { deal }) = (held, command) {
            books.apply(&Command::Release { key: deal.key.clone() }).expect("the hold was live");
        }
        Ok(outcome)
    }

    /// Refuse `reservation` unless it fits with the club's live holds.
    fn fits(&self, reservation: &crate::finance::forecast::Reservation) -> Result<(), WorldError> {
        let crate::finance::forecast::Verdict::Refused(short) = self.quote(reservation)? else { return Ok(()) };
        Err(WorldError::Finance(format!(
            "refused: with {} held, cash would be {} on {}, {} below the floor of {}",
            reservation.key,
            Pence::new(short.balance as i64),
            short.date,
            Pence::new(short.gap as i64),
            Pence::new(self.cash_floor(reservation.club) as i64),
        )))
    }

    /// Rebuild the books from the saved commands, in order. A career without the finance
    /// rule must have none.
    pub fn restore_finance(&mut self, commands: Vec<Command>) -> Result<(), WorldError> {
        self.restore_books(Books::replay_owned(commands))
    }

    /// `restore_finance` with the commands already replayed (a loader may do that on
    /// another thread while it builds the world).
    pub fn restore_books(&mut self, replayed: Result<Books, FinanceError>) -> Result<(), WorldError> {
        match self.finance_rule() {
            Some(_) => {
                let books = replayed.map_err(|e| WorldError::Finance(e.to_string()))?;
                self.finance = Some(Box::new(books));
                Ok(())
            }
            None if replayed.as_ref().is_ok_and(|books| books.log().is_empty()) => Ok(()),
            None => Err(WorldError::Finance("saved finance commands in a career without books".into())),
        }
    }
}

/// The body that pays a division's league money: England's leagues, or the pack's.
fn payer(turn: Option<&crate::finance::turn::Turn>, division: u8) -> Party {
    match turn.and_then(|t| t.division(division)).and_then(|d| d.local.as_ref()) {
        Some(local) => Party::Authority(local.payer),
        None if division == 1 => PREMIER_LEAGUE,
        None => EFL,
    }
}

/// A club's last top-division season before `season` and the run that ended then: from the
/// world's seasons, joined to the pack's history where the run reaches back to before the
/// opening.
pub(super) fn last_top(
    seasons: &BTreeMap<u16, HashMap<u32, u8>>,
    club: u32,
    season: u16,
    history: Option<crate::finance::turn::TopFlight>,
) -> Option<(u16, u8)> {
    let first = seasons.keys().next().copied().unwrap_or(season);
    let top: Vec<u16> = (first..season).filter(|&s| seasons.get(&s).and_then(|d| d.get(&club)) == Some(&1)).collect();
    let Some(&last) = top.last() else { return history.map(|h| (h.last, h.run)) };
    let mut run = 0u8;
    let mut s = last;
    while top.contains(&s) {
        run = run.saturating_add(1);
        if s == first {
            break;
        }
        s -= 1;
    }
    if s == first && top.contains(&first) && history.is_some_and(|h| h.last + 1 == first) {
        run = run.saturating_add(history.map_or(0, |h| h.run));
    }
    Some((last, run))
}

/// The seasons `club` spent in the top division, from the pack's record and the world's.
pub(super) fn seasons_up(turn: &crate::finance::turn::Turn, seasons: &BTreeMap<u16, HashMap<u32, u8>>, club: u32) -> BTreeSet<u16> {
    let mut up = turn.parachute.bands.as_ref().and_then(|b| b.history.get(&club)).cloned().unwrap_or_default();
    up.extend(seasons.iter().filter(|(_, d)| d.get(&club) == Some(&1)).map(|(&season, _)| season));
    up
}

/// What each club that went down last summer gets in `season` from the league's pot of
/// relegation money, where it has one (`turn::Bands`). The pot is followed from the opening.
fn relegation_money(turn: &crate::finance::turn::Turn, seasons: &BTreeMap<u16, HashMap<u32, u8>>, season: u16) -> BTreeMap<u32, Pence> {
    let (Some(bands), Some(&first)) = (&turn.parachute.bands, seasons.keys().next()) else { return BTreeMap::new() };
    let mut pot = bands.first;
    let mut paid = BTreeMap::new();
    for summer in first + 1..=season {
        let (Some(before), Some(now)) = (seasons.get(&(summer - 1)), seasons.get(&summer)) else { return BTreeMap::new() };
        let claims: BTreeMap<u32, Pence> = before
            .iter()
            .filter(|&(club, &division)| division == 1 && now.get(club) != Some(&1))
            .filter_map(|(&club, _)| Some((club, bands.due(summer, &seasons_up(turn, seasons, club))?)))
            .collect();
        let (kept, next) = bands.pay(pot, &claims.values().copied().collect::<Vec<_>>());
        paid = claims.into_keys().zip(kept).collect();
        pot = next;
    }
    paid
}

pub(super) fn to_pence(value: i128) -> Result<Pence, WorldError> {
    i64::try_from(value).map(Pence::new).map_err(|_| WorldError::Finance("an amount overflowed".into()))
}

pub(super) fn request(key: String, club: u32, day: NaiveDate, reason: Reason, memo: String, lines: Vec<Line>) -> Request {
    Request {
        key,
        club,
        currency: crate::finance::ledger::Currency::Gbp,
        effective: day,
        reason,
        memo,
        lines,
        reverses: None,
    }
}

/// Debit balances of `accounts` for `club`, over every journal recorded so far.
pub(super) fn account_balances(books: &Books, club: u32, accounts: &[u16]) -> Vec<i128> {
    accounts.iter().map(|&account| books.ledger().balance(club, account)).collect()
}

#[cfg(test)]
mod abroad_tests;
#[cfg(test)]
mod tests {
    use chrono::{Datelike, NaiveDate};

    use crate::finance::fixture::{self, Branch};
    use crate::finance::ledger::Period;
    use crate::v2::career::MatchEngine;
    use crate::world::World;
    use crate::{ENGLAND, PREMIER_LEAGUE, TeamId};

    fn english() -> World {
        let mut world = World::new_league(ENGLAND, 3, TeamId(102), MatchEngine::V2).unwrap();
        world.enable_finance().unwrap();
        world
    }

    #[test]
    fn books_change_the_hash_only_in_careers_that_have_them() {
        let plain = World::new_league(ENGLAND, 3, TeamId(102), MatchEngine::V2).unwrap();
        let mut world = english();
        assert_ne!(plain.state_hash(), world.state_hash());
        let empty = world.state_hash();
        world.finance(&fixture::commands(Branch::Main, 102)[0]).unwrap();
        assert_ne!(world.state_hash(), empty);
        let mut single = World::new_league(PREMIER_LEAGUE, 3, TeamId(102), MatchEngine::V2).unwrap();
        assert!(single.enable_finance().is_err());
        assert!(single.books().is_none());
    }

    #[test]
    fn the_fixture_runs_in_a_career_and_rebuilds_from_its_log() {
        let mut world = english();
        for command in fixture::commands(Branch::Correction, 102) {
            world.finance(&command).unwrap();
        }
        let log = world.books().unwrap().log().to_vec();
        let hash = world.state_hash();
        let mut again = english();
        again.restore_finance(log.clone()).unwrap();
        assert_eq!(again.state_hash(), hash);
        let pure = fixture::run(Branch::Correction).unwrap();
        for period in [fixture::JULY, fixture::AUGUST] {
            let mut ours = fixture::month(again.books().unwrap(), 102, period).unwrap();
            let theirs = fixture::month(&pure.books, fixture::CLUB, period).unwrap();
            // Only the club differs, and it names nothing in the statements.
            ours.digest = theirs.digest;
            assert_eq!(ours, theirs, "{period}");
        }
    }

    #[test]
    fn the_synthetic_pack_opens_every_club_and_rebuilds_from_its_log() {
        let pack = super::england_synthetic();
        pack.check().unwrap();
        assert_eq!(pack.clubs.len(), 92);
        for (pack_name, clubs) in [(ENGLAND, 68), (crate::league::ENGLAND_THREE, 92)] {
            let mut world = World::new_league(pack_name, 3, TeamId(102), MatchEngine::V2).unwrap();
            world.enable_contracts().unwrap();
            world.enable_finance().unwrap();
            assert_eq!(world.open_books(&pack).unwrap(), clubs);
            let books = world.books().unwrap();
            // An opening and a schedule for each club, then the season turn's figures with
            // the 22 clubs that have played in the Premier League lately, then each club's
            // owner, whose ambition is the board's seeded owner's.
            assert_eq!(books.log().len(), 3 * clubs + 1);
            assert_eq!(books.turn().unwrap().history.len(), 22);
            for id in world.matchday().unwrap().clubs.keys() {
                let owner = books.owner(id.0 as u32).unwrap();
                assert_eq!(owner.kind, pack.club(id.0 as u32).unwrap().owner.kind);
                assert_eq!(owner.ambition, (world.owner(*id).ambition * 1000.0).round() as u16);
            }
            assert_eq!(books.schedules().len(), clubs);
            let september = crate::finance::ledger::Period { year: 2026, month: 9 };
            for id in world.matchday().unwrap().clubs.keys() {
                let club = id.0 as u32;
                assert!(books.reconcile(club).is_empty(), "club {club}");
                let sheet = crate::finance::statements::balance_sheet(books.ledger(), club, september).unwrap();
                let opening = pack.club(club).unwrap();
                assert_eq!(sheet.total_assets, opening.totals.assets, "club {club}");
                assert_eq!(sheet.total_equity, opening.totals.equity, "club {club}");
                assert!(sheet.difference().is_zero());
            }
            // Opening twice is refused, and the log rebuilds the same books.
            let log = books.log().to_vec();
            assert!(world.open_books(&pack).is_err());
            let hash = world.state_hash();
            let mut again = World::new_league(pack_name, 3, TeamId(102), MatchEngine::V2).unwrap();
            again.enable_contracts().unwrap();
            again.enable_finance().unwrap();
            again.restore_finance(log.clone()).unwrap();
            assert_eq!(again.state_hash(), hash);
        }
    }

    /// Play on with the staff's sheets, by `until` steps, until the clock passes `end`.
    fn play_until(world: &mut World, end: crate::SimInstant, until: crate::Until) {
        while world.now() <= end {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(until, crate::WorkerCount::ONE).unwrap();
        }
    }

    fn contracted(books: bool) -> World {
        let mut world = World::new_league(ENGLAND, 4, TeamId(102), MatchEngine::V2).unwrap();
        crate::Systems { contracts: true, ..crate::Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        if books {
            world.enable_finance().unwrap();
            world.open_books(&super::england_synthetic()).unwrap();
        }
        world
    }

    /// Two months of posting: the payroll follows the contracts day by day, every club
    /// closes September and October reconciled, how the advance steps changes nothing,
    /// the log rebuilds the books, and the football is the football without books.
    #[test]
    fn the_books_post_two_months_and_only_observe() {
        let end = crate::SimInstant::from_london(
            NaiveDate::from_ymd_opt(2026, 11, 2).unwrap().and_hms_opt(0, 0, 0).unwrap(),
        )
        .single()
        .unwrap();
        let mut world = contracted(true);
        let clubs: Vec<u32> = world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32).collect();
        let forecasts: Vec<_> = clubs.iter().map(|&c| world.forecast(c, super::super::CashScenario::Base).unwrap()).collect();
        play_until(&mut world, end, crate::Until::NextStop);
        let mut skipped = contracted(true);
        play_until(&mut skipped, end, crate::Until::FullTime);
        let mut plain = contracted(false);
        play_until(&mut plain, end, crate::Until::NextStop);

        // The opening's forecast against the cash the books hold at the end of October:
        // exact (to the payroll's rounding, a penny a player and month) for every club that
        // signed nobody after it was made; a renewal or a signing is what it cannot know.
        // That includes what each owner put in on the opening day and on 1 October, which
        // the forecast foresaw by the same rule.
        let october_end = NaiveDate::from_ymd_opt(2026, 10, 31).unwrap();
        let made = forecasts[0].start;
        let (mut exact, mut funded) = (0, 0);
        for forecast in &forecasts {
            let club = forecast.club;
            let actual: i128 = world
                .books()
                .unwrap()
                .ledger()
                .journals_of(club)
                .filter(|j| j.request.effective <= october_end)
                .flat_map(|j| &j.request.lines)
                .filter(|l| l.account == 1000)
                .map(|l| i128::from(l.amount.pence()))
                .sum();
            let predicted = forecast.path(&[]).into_iter().take_while(|(d, _)| *d <= october_end).last().unwrap().1;
            let signed = world.matchday().unwrap().contracts.iter().any(|c| {
                c.team.0 as u32 == club && c.signed.to_london().date() > made && c.signed.to_london().date() <= october_end
            });
            if !signed {
                assert!((actual - predicted).abs() <= 200, "club {club}: forecast {predicted}, books {actual}");
                exact += 1;
                let foreseen: Vec<_> = forecast.owner_flows(&[]).into_iter().filter(|f| f.date <= october_end).map(|f| (f.date, f.amount)).collect();
                let booked: Vec<_> = world.books().unwrap().funding(club).iter().copied().filter(|(d, _)| *d <= october_end).collect();
                assert_eq!(foreseen, booked, "club {club}");
                funded += usize::from(!foreseen.is_empty());
            }
        }
        assert!(exact >= 5, "only {exact} clubs kept their contracts");
        assert!(funded >= 1, "no owner of a club that kept its contracts put money in");

        let september = Period { year: 2026, month: 9 };
        let october = Period { year: 2026, month: 10 };
        let books = world.books().unwrap();
        let clubs: Vec<u32> = world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32).collect();
        for &club in &clubs {
            let closes = books.ledger().closes(club);
            assert_eq!(closes.iter().map(|c| c.period).collect::<Vec<_>>(), vec![september, october], "club {club}");
            assert_eq!(closes, skipped.books().unwrap().ledger().closes(club), "club {club}");
            assert!(books.reconcile(club).is_empty(), "club {club}");
        }

        // September's wages, from 9 September, worked out again from `contract_at`.
        let state = world.matchday().unwrap();
        let mut weekly_days = 0i128;
        let mut day = NaiveDate::from_ymd_opt(2026, 9, 9).unwrap();
        while day.month() == 9 {
            let noon = crate::SimInstant::from_london(day.and_hms_opt(12, 0, 0).unwrap()).single().unwrap();
            for player in state.players.values() {
                if let Some(contract) = world.contract_at(player.id, noon).filter(|c| c.team == TeamId(102)) {
                    weekly_days += i128::from(contract.weekly);
                }
            }
            day = day.succ_opt().unwrap();
        }
        let wages = books.obligation_by_key("payroll/102/2026-09").unwrap();
        assert_eq!(i128::from(wages.amount.pence()), weekly_days * 52 * 100 / (12 * 30));
        // It was paid on 28 October, and the opening's August wages on 28 September.
        assert_eq!(wages.settlements.len(), 1);
        assert_eq!(wages.settlements[0].date, NaiveDate::from_ymd_opt(2026, 10, 28).unwrap());
        let august = books.obligation_by_key("opening/ARS/wages/2026-08").unwrap();
        assert!(august.outstanding().is_zero());
        assert_eq!(august.settlements[0].date, NaiveDate::from_ymd_opt(2026, 9, 28).unwrap());

        // October's league money: the season's run-rate over its 38 games, for the games
        // played; a club in the pool (no fixtures) earns by time; deferred income never
        // goes below zero.
        let pack = super::england_synthetic();
        let rate = |club: u32, account: u16| {
            i128::from(pack.club(club).unwrap().run_rates.iter().find(|f| f.account == account).unwrap().amount.pence())
        };
        let october_games = world
            .calendar()
            .iter()
            .filter(|e| world.results().contains_key(&e.id) && crate::league::division_of(e.id).is_some())
            .filter(|e| e.at.to_london().date().month() == 10)
            .filter(|e| matches!(e.kind, crate::world::EventKind::Fixture(f) if f.home == TeamId(102) || f.away == TeamId(102)))
            .count() as i128;
        assert!(october_games > 0);
        let central = books.obligation_by_key("central/102/2026-10").unwrap();
        assert_eq!(i128::from(central.amount.pence()), rate(102, 4100) * october_games / 38);
        assert_eq!(central.party, super::PREMIER_LEAGUE);
        let pool = books.obligation_by_key("central/801/2026-10").unwrap();
        assert_eq!(i128::from(pool.amount.pence()), rate(801, 4100) * 31 / 365);
        assert!(books.ledger().by_key("income/801/2026-10").is_some());
        for &club in &clubs {
            let deferred: i64 = books
                .ledger()
                .journals_of(club)
                .flat_map(|j| &j.request.lines)
                .filter(|l| l.account == 2030)
                .map(|l| l.amount.pence())
                .sum();
            assert!(deferred <= 0, "club {club} released more season tickets than it sold");
        }

        let log = books.log().to_vec();
        let mut again = contracted(false);
        again.enable_finance().unwrap();
        again.restore_finance(log.clone()).unwrap();
        assert_eq!(again.books().unwrap().ledger().journals(), books.ledger().journals());

        assert_eq!(world.results(), plain.results());
        assert_eq!(world.matchday().unwrap().contracts, plain.matchday().unwrap().contracts);
    }

    /// Three seasons in observation (finance plan step F5), in release (`cargo test
    /// --release -p sim-core three_seasons_turn -- --ignored`): every club keeps its books
    /// through two season turns into a third, merit pays spec 07's £789.6m on each final
    /// table, the relegated take their parachutes and the promoted the top division's
    /// money, no season tickets are left over at a season's end, stepping or skipping
    /// posts the same books, and the football is the football without books.
    #[test]
    #[ignore]
    fn three_seasons_turn_without_losing_a_club_or_a_penny() {
        let end = crate::SimInstant::from_london(
            NaiveDate::from_ymd_opt(2029, 7, 2).unwrap().and_hms_opt(12, 0, 0).unwrap(),
        )
        .single()
        .unwrap();
        let stable = |books: bool| {
            let mut world = World::new_league(ENGLAND, 4, TeamId(102), MatchEngine::V2).unwrap();
            let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
            systems.enable(&mut world).unwrap();
            if books {
                world.enable_finance().unwrap();
                world.open_books(&super::england_synthetic()).unwrap();
            }
            world
        };
        let mut world = stable(true);
        play_until(&mut world, end, crate::Until::NextStop);
        let mut skipped = stable(true);
        play_until(&mut skipped, end, crate::Until::FullTime);
        let mut plain = stable(false);
        play_until(&mut plain, end, crate::Until::NextStop);

        let books = world.books().unwrap();
        let turn = books.turn().unwrap().clone();
        let seasons = super::CashIndex::new(&world).divisions;
        let clubs: Vec<u32> = world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32).collect();
        assert_eq!(clubs.len(), 68);
        let first_of = |year: i32| NaiveDate::from_ymd_opt(year, 7, 1).unwrap();
        for &club in &clubs {
            // A schedule for every season, each starting the day after the last ended.
            let schedules: Vec<_> = books.schedules().iter().filter(|s| s.club == club).collect();
            assert_eq!(schedules.len(), 4, "club {club}");
            for pair in schedules.windows(2) {
                assert_eq!(pair[0].until.succ_opt().unwrap(), pair[1].from, "club {club}");
            }
            // Every month closed and reconciled, from September 2026 to June 2029 (the
            // advance may have gone on into the next season).
            let june = Period { year: 2029, month: 6 };
            let to_june = |books: &crate::finance::books::Books| -> Vec<_> {
                books.ledger().closes(club).iter().filter(|c| c.period <= june).cloned().collect()
            };
            let closes = to_june(books);
            assert_eq!(closes.len(), 34, "club {club}");
            assert_eq!(closes, to_june(skipped.books().unwrap()), "club {club}");
            assert!(books.reconcile(club).is_empty(), "club {club}");
            // Nothing deferred at the end of each season: what was sold was earned.
            for year in [2027, 2028, 2029] {
                let end = first_of(year).pred_opt().unwrap();
                let deferred: i64 = books
                    .ledger()
                    .journals_of(club)
                    .filter(|j| j.request.effective <= end)
                    .flat_map(|j| &j.request.lines)
                    .filter(|l| l.account == 2030 || l.account == 2035)
                    .map(|l| l.amount.pence())
                    .sum();
                assert_eq!(deferred, 0, "club {club} at the end of June {year}");
            }
        }
        for season in 2026..=2028u16 {
            let merit: Vec<i64> = books
                .obligations()
                .iter()
                .filter(|o| o.key.starts_with("merit/") && o.key.ends_with(&format!("/{season}")))
                .map(|o| o.amount.pence())
                .collect();
            assert_eq!(merit.len(), 20, "{season}");
            assert_eq!(merit.iter().sum::<i64>(), 78_960_000_000, "£789.6m in {season}");
            // Who went down took a parachute, who came up the top division's money.
            let next = season + 1;
            let year = i32::from(next);
            for &club in &clubs {
                let (then, now) = (seasons[&season].get(&club), seasons[&next].get(&club));
                let schedule = books.schedule_at(club, first_of(year)).unwrap();
                let previous = books.schedule_at(club, first_of(year).pred_opt().unwrap()).unwrap();
                if then == Some(&1) && now != Some(&1) {
                    assert_eq!(schedule.annual(4120), turn.parachute(1), "club {club} down in {season}");
                    assert_eq!(schedule.by_time(4300).pence(), previous.by_time(4300).pence() * 55 / 100, "club {club}");
                }
                if then != Some(&1) && now == Some(&1) {
                    assert_eq!(schedule.annual(4100), turn.division(1).unwrap().central, "club {club} up in {season}");
                    assert!(schedule.annual(4120).is_zero(), "club {club}");
                    assert_eq!(schedule.by_time(4300).pence(), previous.by_time(4300).pence() * 2, "club {club}");
                }
            }
        }
        // The pack's own parachute clubs: Southampton's two years ended in 2026/27 and
        // Burnley's second year follows, unless they went up.
        let pack = super::england_synthetic();
        let id = |code: &str| pack.clubs.iter().find(|c| c.code == code).unwrap().club;
        for (code, expected) in [("SOU", turn.division(2).unwrap().solidarity), ("BUR", turn.parachute(2))] {
            let club = id(code);
            if seasons[&2027].get(&club) == Some(&2) {
                assert_eq!(books.schedule_at(club, first_of(2027)).unwrap().annual(4120), expected, "{code}");
            }
        }
        let log = books.log().to_vec();
        let mut again = stable(false);
        again.enable_finance().unwrap();
        again.restore_finance(log.clone()).unwrap();
        assert_eq!(again.books().unwrap().ledger().journals(), books.ledger().journals());
        assert_eq!(world.results(), plain.results());
        assert_eq!(world.matchday().unwrap().contracts, plain.matchday().unwrap().contracts);
    }

    /// The German pack adds up to what the DFL and the DFB published for 2024/25 (in € at
    /// the pack's 0.86), and its league money is the 2026/27 table's.
    #[test]
    fn the_german_pack_adds_up_to_its_leagues_published_totals() {
        let pack = super::synthetic_pack(crate::GERMANY).unwrap();
        pack.check().unwrap();
        assert_eq!(pack.clubs.len(), 80);
        let euros = |division: &str, accounts: &[u16]| -> f64 {
            let fields = pack.clubs.iter().filter(|c| c.archetype == division).flat_map(|c| &c.run_rates);
            fields.filter(|f| accounts.contains(&f.account)).map(|f| f.amount.pence() as f64).sum::<f64>() / 0.86e8
        };
        let matchday = crate::finance::turn::MATCHDAY;
        // €m: matchday 599.0 and 273.4 for the DFL's 18-club divisions, and 4.2 a club in
        // the 3. Liga; advertising, merchandise and other income 1,948.3 and 488.0. Every
        // figure is rounded to £1,000 a club and the averages to €0.1m, so a total may be
        // out by 18 × 0.05 = 0.9.
        assert!((euros("bundesliga", &matchday) - 599.0).abs() < 0.95, "{}", euros("bundesliga", &matchday));
        assert!((euros("2-bundesliga", &matchday) - 273.4).abs() < 0.95, "{}", euros("2-bundesliga", &matchday));
        assert!((euros("3-liga", &matchday) - 20.0 * 4.2).abs() < 0.05);
        let commercial = [4300, 4310, 4320, 4340];
        assert!((euros("bundesliga", &commercial) - 1_948.3).abs() < 1.2, "{}", euros("bundesliga", &commercial));
        assert!((euros("2-bundesliga", &commercial) - 488.0).abs() < 0.95, "{}", euros("2-bundesliga", &commercial));
        // The press's media table adds up to 1,072 and 246, with 372 more for Europe.
        assert!((euros("bundesliga", &[4100]) - (1_072.0 + 372.0)).abs() < 0.05);
        assert!((euros("2-bundesliga", &[4100]) - 246.0).abs() < 0.05);
        // The top third's income is the published multiple of the bottom third's: 472.6 to
        // 125.3 in the Bundesliga. (Sorted by income, which only widens the strength order's.)
        let mut incomes: Vec<i64> = pack.clubs.iter().filter(|c| c.archetype == "bundesliga")
            .map(|c| c.run_rates.iter().filter(|f| f.account < 5000).map(|f| f.amount.pence()).sum()).collect();
        incomes.sort_unstable();
        let ratio = incomes[12..].iter().sum::<i64>() as f64 / incomes[..6].iter().sum::<i64>() as f64;
        assert!((472.6 / 125.3 - 0.01..4.3).contains(&ratio), "{ratio}");
        assert!(super::synthetic_pack("serie-a").is_none());
    }

    /// A pack's yearly figures in € million at its 0.86, over a division's clubs.
    fn euros(pack: &crate::finance::pack::Pack, division: &str, accounts: &[u16]) -> f64 {
        let fields = pack.clubs.iter().filter(|c| c.archetype == division).flat_map(|c| &c.run_rates);
        fields.filter(|f| accounts.contains(&f.account)).map(|f| f.amount.pence() as f64).sum::<f64>() / 0.86e8
    }

    /// Every amount in a pack is rounded to £1,000, so half of that over each club and
    /// account is the most a total may be out by, with €0.05m for the published rounding
    /// and for a figure stated per club to €0.005m.
    fn adds_up(pack: &crate::finance::pack::Pack, division: &str, accounts: &[u16], published: f64) {
        let clubs = pack.clubs.iter().filter(|c| c.archetype == division).count() as f64;
        let slack = clubs * accounts.len() as f64 * 0.0005 / 0.86 + 0.05 + clubs * 0.005;
        let sum = euros(pack, division, accounts);
        assert!((sum - published).abs() <= slack, "{division} {accounts:?}: {sum} against {published}, slack {slack}");
    }

    const COMMERCIAL_LINES: [u16; 4] = [4300, 4310, 4320, 4340];

    /// The French pack adds up to the DNCG's division accounts for 2024/25, and its league
    /// money to the projections for 2026/27.
    #[test]
    fn the_french_pack_adds_up_to_its_leagues_published_totals() {
        let pack = super::synthetic_pack(crate::FRANCE).unwrap();
        pack.check().unwrap();
        assert_eq!(pack.clubs.len(), 78);
        let matchday = crate::finance::turn::MATCHDAY;
        adds_up(&pack, "ligue-1", &matchday, 285.6);
        adds_up(&pack, "ligue-2", &matchday, 24.3);
        // Sponsors and the rest, with merchandise.
        adds_up(&pack, "ligue-1", &COMMERCIAL_LINES, 734.1 + 413.8);
        adds_up(&pack, "ligue-2", &COMMERCIAL_LINES, 53.6 + 54.4);
        // 112.5 for all eighteen, 71.6 for those with a coefficient, and Europe's 372.
        adds_up(&pack, "ligue-1", &[4100], 112.5 + 71.6 + 372.0);
        adds_up(&pack, "ligue-2", &[4100], 29.2);
        // Relegation aid is about 12 in all, and the second season is half the first.
        adds_up(&pack, "ligue-2", &[4120], 12.0);
        assert_eq!(pack.turn.parachute.shares, [100, 50]);
        // Paris have 38.7% of all Ligue 1 income, to the rounding.
        let lines: Vec<u16> = (4000..5000).collect();
        let of = |code: &str| {
            let club = pack.clubs.iter().find(|c| c.code == code).unwrap();
            club.run_rates.iter().filter(|f| lines.contains(&f.account)).map(|f| f.amount.pence() as f64).sum::<f64>() / 0.86e8
        };
        assert!((of("PSG") / euros(&pack, "ligue-1", &lines) - 0.387).abs() < 0.0005);
    }

    /// The Spanish pack adds up to LaLiga's division accounts for 2024/25 and the league
    /// money it shared out for 2025/26, within the law's gap between first and last.
    #[test]
    fn the_spanish_pack_adds_up_to_its_leagues_published_totals() {
        let pack = super::synthetic_pack(crate::SPAIN).unwrap();
        pack.check().unwrap();
        assert_eq!(pack.clubs.len(), 122);
        let matchday = crate::finance::turn::MATCHDAY;
        adds_up(&pack, "la-liga", &matchday, 815.8);
        adds_up(&pack, "segunda", &matchday, 86.2);
        // Commercial, publicity and other operating income.
        adds_up(&pack, "la-liga", &COMMERCIAL_LINES, 1_305.0 + 172.2 + 134.9);
        adds_up(&pack, "segunda", &COMMERCIAL_LINES, 77.1 + 30.2 + 63.3);
        adds_up(&pack, "la-liga", &[4100], 1_393.5 + 406.6);
        adds_up(&pack, "segunda", &[4100], 152.07);
        // 1.25 to each of the four who came down into Primera Federación.
        adds_up(&pack, "primera-federacion", &[4120], 4.0 * 1.25);
        // RD-ley 5/2015: the best paid gets at most 4.5 times the worst.
        for division in ["la-liga", "segunda"] {
            let paid: Vec<f64> = pack.clubs.iter().filter(|c| c.archetype == division)
                .map(|c| c.run_rates.iter().find(|f| f.account == 4100).unwrap().amount.pence() as f64).collect();
            let gap = paid.iter().copied().fold(0.0, f64::max) / paid.iter().copied().fold(f64::MAX, f64::min);
            // Primera's figure has UEFA's money in it, which the law does not limit.
            assert!(gap <= if division == "segunda" { 4.5 } else { 7.0 }, "{division} {gap}");
        }
    }

    /// Three German seasons with books (`PACK` for another country): each division's league
    /// money is a permutation of its ladder every season, so no move or result creates or
    /// loses any; every month closes and reconciles; stopping and skipping post the same
    /// books; and the football is the football without them.
    #[test]
    #[ignore]
    fn three_seasons_abroad_share_the_same_league_money_and_only_observe() {
        let pack = std::env::var("PACK").unwrap_or_else(|_| crate::GERMANY.into());
        let end = crate::SimInstant::from_london(NaiveDate::from_ymd_opt(2029, 7, 2).unwrap().and_hms_opt(12, 0, 0).unwrap())
            .single()
            .unwrap();
        let managed = crate::league_clubs(&pack).unwrap()[0].id;
        let career = |books: bool| {
            let mut world = World::new_league(&pack, 4, managed, MatchEngine::V2).unwrap();
            let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
            systems.enable(&mut world).unwrap();
            if books {
                world.enable_finance().unwrap();
                world.open_books(&super::synthetic_pack(&pack).unwrap()).unwrap();
            }
            world
        };
        let mut world = career(true);
        play_until(&mut world, end, crate::Until::NextStop);
        let mut skipped = career(true);
        play_until(&mut skipped, end, crate::Until::FullTime);
        let mut plain = career(false);
        play_until(&mut plain, end, crate::Until::NextStop);
        assert_eq!(world.results, plain.results);
        assert_eq!(world.matchday().unwrap().contracts, plain.matchday().unwrap().contracts);

        let books = world.books().unwrap();
        let turn = books.turn().unwrap().clone();
        let seasons = super::CashIndex::new(&world).divisions;
        let june = Period { year: 2029, month: 6 };
        for club in world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32) {
            assert!(books.reconcile(club).is_empty(), "club {club}");
            let closes = |books: &crate::finance::books::Books| -> Vec<_> {
                books.ledger().closes(club).iter().filter(|c| c.period <= june).cloned().collect()
            };
            assert_eq!(closes(books).len(), 34, "club {club}");
            assert_eq!(closes(books), closes(skipped.books().unwrap()), "club {club}");
        }
        for season in 2026..=2028u16 {
            let day = NaiveDate::from_ymd_opt(i32::from(season), 10, 1).unwrap();
            for money in &turn.divisions {
                let members: Vec<u32> = seasons[&season].iter().filter(|&(_, &d)| d == money.division).map(|(&club, _)| club).collect();
                let schedules = members.iter().map(|&club| books.schedule_at(club, day).unwrap());
                let mut paid: Vec<_> = schedules.clone().map(|s| s.annual(4100)).collect();
                paid.sort_unstable_by(|a, b| b.cmp(a));
                let mut due: Vec<_> = (0..members.len()).map(|rank| turn.league_money(money.division, rank).unwrap()).collect();
                due.sort_unstable_by(|a, b| b.cmp(a));
                assert_eq!(paid, due, "division {} in {season}", money.division);
                let tax = money.local.as_ref().map(|l| l.payroll_tax);
                assert!(schedules.clone().all(|s| s.payroll_tax == tax), "division {} in {season}", money.division);
                // Relegation money goes to clubs that were up last season and nobody else, and
                // a summer never pays more than the fullest pot.
                let Some(bands) = turn.parachute.bands.as_ref().filter(|_| season > 2026) else { continue };
                let mut paid = 0;
                for &club in &members {
                    let extra = books.schedule_at(club, day).unwrap().annual(4120).pence() - money.solidarity.pence();
                    let fell = money.division > 1 && seasons[&(season - 1)].get(&club) == Some(&1);
                    assert_eq!(extra > 0, fell, "club {club} in {season}");
                    let least = bands.levels.last().unwrap().amount.pence() * i64::from(bands.kept) / 100;
                    assert!(!fell || extra >= least * 4 / 5, "club {club} in {season}: {extra}");
                    paid += extra;
                }
                assert!(paid <= bands.cap.pence() * i64::from(bands.kept) / 100, "{paid} in {season}");
            }
        }
        // Each payroll's social costs are its division's share of it, to the penny below.
        let mut checked = 0;
        for wages in books.obligations().iter().filter(|o| o.key.starts_with("payroll/") && !o.key.ends_with("/ni")) {
            let month = wages.key.rsplit('/').next().unwrap();
            let day = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d").unwrap();
            let rate = i64::from(books.schedule_at(wages.club, day.max(NaiveDate::from_ymd_opt(2026, 9, 9).unwrap())).unwrap().payroll_tax.unwrap());
            let tax = books.obligations().iter().find(|o| o.key == format!("{}/ni", wages.key)).map_or(0, |o| o.amount.pence());
            assert_eq!(tax, wages.amount.pence() * rate / 100, "{}", wages.key);
            checked += 1;
        }
        assert!(checked >= world.matchday().unwrap().clubs.len() * 30, "{checked}");
    }

    /// A season of cups and playoffs, in release (`cargo test --release -p sim-core
    /// a_season_of_cups -- --ignored`): every FA Cup tie before Wembley shares its gate,
    /// the prize ladder pays once per tie, Wembley earns the clubs no gate, playoff games
    /// release no season tickets, and stepping or skipping posts the same books while the
    /// football stays the football without books.
    #[test]
    #[ignore]
    fn a_season_of_cups_and_playoffs_posts_once() {
        let end = crate::SimInstant::from_london(
            NaiveDate::from_ymd_opt(2027, 6, 1).unwrap().and_hms_opt(0, 0, 0).unwrap(),
        )
        .single()
        .unwrap();
        let mut world = contracted(true);
        play_until(&mut world, end, crate::Until::NextStop);
        let mut skipped = contracted(true);
        play_until(&mut skipped, end, crate::Until::FullTime);
        let mut plain = contracted(false);
        play_until(&mut plain, end, crate::Until::NextStop);

        let books = world.books().unwrap();
        let journals = books.ledger().journals();
        let ties: Vec<(crate::EventId, u8)> = world
            .calendar()
            .iter()
            .filter(|e| world.results().contains_key(&e.id))
            .filter_map(|e| crate::league::cup_stage(e.id).map(|(round, _)| (e.id, round)))
            .collect();
        assert_eq!(ties.len(), 63, "the whole cup was played");
        for &(event, round) in &ties {
            let keys: Vec<&str> = journals
                .iter()
                .map(|j| j.request.key.as_str())
                .filter(|k| k.starts_with(&format!("matchday/{}/", event.0)))
                .collect();
            let shares = keys.iter().filter(|k| k.ends_with("/share")).count();
            if round >= 4 {
                assert!(keys.is_empty(), "Wembley tie {} posted {keys:?}", event.0);
            } else {
                assert_eq!(shares, 2, "tie {} posted {keys:?}", event.0);
            }
        }
        let shared: i64 = journals
            .iter()
            .filter(|j| j.request.key.ends_with("/share"))
            .flat_map(|j| &j.request.lines)
            .filter(|l| l.account == 1000)
            .map(|l| l.amount.pence())
            .sum();
        assert_eq!(shared, 0, "every share paid is a share received");
        let prizes: Vec<i64> = journals
            .iter()
            .filter(|j| j.request.key.starts_with("cup/") && !j.request.key.ends_with("/settle"))
            .flat_map(|j| &j.request.lines)
            .filter(|l| l.account == 4140)
            .map(|l| -l.amount.pence())
            .collect();
        assert_eq!(prizes.len(), 66);
        assert_eq!(prizes.iter().sum::<i64>(), 1_560_000_000, "£15.6m: the ladder once per tie");
        assert!(journals.iter().all(|j| !(crate::league::playoff_of(crate::EventId(
            j.request.key.split('/').nth(1).and_then(|e| e.parse().ok()).unwrap_or(0)))
            .is_some() && j.request.key.ends_with("/tickets"))));

        for club in world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32) {
            assert_eq!(books.ledger().closes(club), skipped.books().unwrap().ledger().closes(club), "club {club}");
            assert!(books.reconcile(club).is_empty(), "club {club}");
        }
        assert_eq!(world.results(), plain.results());
        assert_eq!(world.matchday().unwrap().contracts, plain.matchday().unwrap().contracts);
    }

    #[test]
    fn a_pack_for_another_day_or_missing_a_club_is_refused() {
        let mut pack = super::england_synthetic();
        pack.as_of = pack.as_of.succ_opt().unwrap();
        let contracted = || {
            let mut world = english();
            world.enable_contracts().unwrap();
            world
        };
        let err = contracted().open_books(&pack).unwrap_err().to_string();
        assert!(err.contains("opens on"), "{err}");
        let mut pack = super::england_synthetic();
        pack.clubs.retain(|club| club.club != 801);
        let err = contracted().open_books(&pack).unwrap_err().to_string();
        assert!(err.contains("no figures for club 801"), "{err}");
        // Without contracts there would be no payroll to post.
        let err = english().open_books(&super::england_synthetic()).unwrap_err().to_string();
        assert!(err.contains("contracts"), "{err}");
    }

    #[test]
    fn commands_must_name_a_club_here_and_a_day_that_is_over() {
        let mut world = english();
        let commands = fixture::commands(Branch::Main, 102);
        assert!(world.finance(&fixture::commands(Branch::Main, 9_001)[0]).is_err());
        world.finance(&commands[0]).unwrap();
        // The career opens on 9 September 2026: closing September is refused until it ends.
        let september = crate::finance::command::Command::Close {
            club: 102,
            period: crate::finance::ledger::Period { year: 2026, month: 9 },
        };
        let err = world.finance(&september).unwrap_err().to_string();
        assert!(err.contains("not over yet"), "{err}");
        let log = world.books().unwrap().log().len();
        assert!(world.finance(&commands[0]).is_ok_and(|outcome| !outcome.changed()));
        assert_eq!(world.books().unwrap().log().len(), log);
    }

    /// An owner's decision reads a forecast cut off at the end of its window, which must
    /// hold exactly the whole forecast's flows to that day, so it decides the same.
    #[test]
    fn a_cut_forecast_has_the_whole_ones_flows_and_decides_the_same() {
        let mut world = contracted(true);
        let end = crate::SimInstant::from_london(NaiveDate::from_ymd_opt(2026, 10, 10).unwrap().and_hms_opt(0, 0, 0).unwrap())
            .single()
            .unwrap();
        for stage in 0..2 {
            if stage == 1 {
                play_until(&mut world, end, crate::Until::FullTime);
            }
            let index = super::CashIndex::new(&world);
            let day = world.now().to_london().date();
            let start = crate::SimInstant::from_london(day.and_hms_opt(0, 0, 0).unwrap()).single().unwrap();
            let mut last = Period::of(day);
            last = last.next().next();
            for club in world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32) {
                let scenario = super::super::CashScenario::Base;
                let whole = world.forecast_at(club, scenario, start, &index, None).unwrap();
                let cut = world.forecast_at(club, scenario, start, &index, Some(last.last_day())).unwrap();
                let bare = |flows: &[crate::finance::forecast::Flow]| -> Vec<_> {
                    flows.iter().filter(|f| f.date <= last.last_day()).map(|f| (f.date, f.amount, f.basis)).collect()
                };
                assert_eq!(bare(&cut.flows), bare(&whole.flows), "club {club}");
                assert_eq!(cut.opening, whole.opening);
                let first = |f: &crate::finance::forecast::Forecast| f.owner_flows(&[]).into_iter().find(|f| f.date == day).map(|f| f.amount);
                assert_eq!(first(&cut), first(&whole), "club {club}");
            }
        }
    }

    /// Market model 6's 1 September: a club spends exactly what its forecast shows it can
    /// spare, so the forecast's lowest point comes down by that much and stays above the
    /// floor and the reserve, and no owner is asked for a penny because of it.
    #[test]
    fn boards_spend_only_what_the_forecast_can_spare() {
        use super::super::market::tests::career;
        use super::*;
        use crate::finance::owner::FUNDING_STEP;
        let mut world = career(1);
        let day = world.today();
        let clubs: Vec<u32> = world.books().unwrap().ledger().clubs().map(|(c, _)| c).collect();
        // Nobody has much to spare at the start, so owners lend every other club £500m.
        let gift = Pence::new(50_000_000_000);
        for &club in clubs.iter().step_by(2) {
            let mut lent = Line::credit(2110, gift);
            lent.party = Some(Party::Owner(club));
            let lines = vec![Line::debit(1000, gift), lent];
            let key = format!("gift/{club}");
            let request = request(key, club, day, Reason::Payment, "lent".into(), lines);
            world.post(Command::Post { request }).unwrap();
        }
        let index = CashIndex::new(&world);
        let read = |world: &World| -> Vec<(i128, i128, i128)> {
            clubs.iter().map(|&club| {
                let books = world.books().unwrap();
                let held = account_balances(books, club, &[1000, 1300, 2110]);
                (world.spare(club, day, &index).unwrap(), held[0], held[1] + held[2])
            }).collect()
        };
        let before = read(&world);
        world.spend_spare(day, &index).unwrap();
        let (mut some, mut none) = (0, 0);
        for (old, new) in before.into_iter().zip(read(&world)) {
            let out = old.1 - new.1;
            // What left the bank is in the ground or off the owner's loan.
            assert_eq!(new.2 - old.2, out);
            assert_eq!(old.0 - new.0, out);
            if old.0 < FUNDING_STEP {
                assert_eq!(out, 0);
                none += 1;
            } else {
                assert!((0..FUNDING_STEP).contains(&new.0));
                some += 1;
            }
        }
        assert!(some > 0 && none > 0, "{some} clubs spent and {none} did not");
        // Asked again, nobody has anything left.
        let posted = world.books().unwrap().log().len();
        world.spend_spare(day, &index).unwrap();
        assert_eq!(world.books().unwrap().log().len(), posted);
    }
}
