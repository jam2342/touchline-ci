//! UEFA's money in the clubs' books (M8 E3): what it owes each club and when, what a board
//! may expect of the season it is in and of those after it, what a European night takes at
//! the gate, and the opening packs without the lumps that stood in for all of this.
//!
//! A payment is raised on the day it is owed (`europe::money::earned`) and settles on
//! UEFA's own day. What is still open is a mean club's: a thirty-sixth of what is left of
//! the pot, until the league phase is over. After it a club counts on nothing but what it
//! has won.
//!
//! **A European night** is worth a whole league match at home, season tickets and all, since
//! nobody holds one for it.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};

use chrono::NaiveDate;
use serde::Deserialize;

use super::*;
use crate::europe::money::{self as uefa, KNOCKOUT_NIGHTS, Payment, What};
use crate::finance::books::{Kind, Raise, Schedule, Side};
use crate::finance::command::Command;
use crate::finance::forecast::{Basis, Flow};
use crate::finance::ledger::{Party, Reason};
use crate::finance::money::Pence;
use crate::finance::pack::Pack;
use crate::finance::turn::MATCHDAY;
use crate::world::finance::{CashIndex, MATCHDAY_COST_PERCENT, to_pence};

/// UEFA, which pays its clubs and fines them.
pub const UEFA: Party = Party::Authority(5);
/// Pounds to the euro, in hundredths: the packs' own rate.
const RATE: i128 = 86;
/// What an away trip in Europe costs (spec 07 §5.13, a *prior*): a charter and two nights.
pub(in crate::world) const TRIP: i128 = 140_000 * 100;
/// A board plans later seasons on this many, the present one among them.
const LOOKS_BACK: i32 = 3;

pub(in crate::world) fn pence(cents: i64) -> i128 {
    i128::from(cents) * RATE / 100
}

/// What a pack has for Europe, by club and by rung of its top division's table.
#[derive(Deserialize)]
pub(crate) struct Lumps {
    pub clubs: BTreeMap<u32, Pence>,
    pub rungs: Vec<Pence>,
}

/// The lumps in a country's opening pack; England's never had any, nor its gates Europe's.
pub(crate) fn lumps(world: &str) -> Option<&'static Lumps> {
    static ALL: OnceLock<BTreeMap<String, Lumps>> = OnceLock::new();
    let all = ALL.get_or_init(|| {
        let mut file: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(include_str!("../../../../../data/finance/europe.json")).expect("europe.json is valid");
        file.remove("note");
        file.into_iter().map(|(world, lumps)| (world, serde_json::from_value(lumps).expect("a country's lumps"))).collect()
    });
    all.get(world)
}

/// A club's home nights in a mean season in Europe, in thousandths.
fn nights_of(c: Competition) -> i128 {
    1_000 * c.matchdays() as i128 / 2 + i128::from(KNOCKOUT_NIGHTS)
}

/// What Europe is worth to a club, in pence: UEFA's money, what its nights at home take, and
/// what staging them and travelling to the others cost.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::world) struct Worth {
    pub money: i128,
    pub gate: i128,
    pub cost: i128,
}

impl Worth {
    /// So many thousandths of a night at home that takes `gate`, and of one away.
    fn of_nights(gate: i128, home: i128, away: i128) -> Self {
        let gate = gate * home / 1_000;
        Self { money: 0, gate, cost: gate * MATCHDAY_COST_PERCENT / 100 + TRIP * away / 1_000 }
    }

    fn add(&mut self, other: Self) {
        *self = Self { money: self.money + other.money, gate: self.gate + other.gate, cost: self.cost + other.cost };
    }

    fn part(self, of: i128, all: i128) -> Self {
        let part = |amount: i128| amount * of / all;
        Self { money: part(self.money), gate: part(self.gate), cost: part(self.cost) }
    }

    fn net(self) -> i128 {
        self.money + self.gate - self.cost
    }
}

/// Something Europe is still to bring a club: when it comes to be owed or is played, and
/// when it is in the bank.
struct Ahead {
    earned: NaiveDate,
    on: NaiveDate,
    worth: Worth,
    basis: Basis,
    what: String,
}

/// One payment of UEFA's to one of our clubs.
#[derive(Clone, Copy, Debug)]
pub(in crate::world) struct Due {
    pub payment: Payment,
    pub earned: NaiveDate,
    /// Told already, whether or not it is owed yet; otherwise a mean club's.
    pub sure: bool,
}

impl Due {
    pub(in crate::world) fn pence(&self) -> i128 {
        pence(self.payment.cents)
    }

    /// Its obligation's key.
    fn key(&self, year: i32) -> String {
        let competition = self.payment.competition.map_or("qualifying", Competition::key);
        format!("uefa/{}/{year}/{competition}/{:?}", self.payment.club.0, self.payment.what)
    }

    pub(in crate::world) fn memo(&self) -> String {
        let of = self.payment.competition.map_or("UEFA qualifying", Competition::name);
        format!("{of}: {}", self.payment.what.title())
    }
}

/// Our clubs' seasons in Europe at a moment: what each is paid and what it expects, and the
/// league phase it is in or cannot fall below.
#[derive(Debug, Default)]
pub(in crate::world) struct Purses {
    pub dues: BTreeMap<u32, Vec<Due>>,
    pub leagues: Arc<Leagues>,
}

#[derive(Debug, Default)]
pub(in crate::world) struct Leagues {
    pub by_club: BTreeMap<u32, Competition>,
    /// The clubs of the country's top division, and the home matches it has in a season.
    top: BTreeSet<u32>,
    homes: i128,
}

/// A club's nights in Europe in a season, by day: whether it is at home. The finals are on
/// nobody's ground and are left out.
pub(in crate::world) type Nights = HashMap<(u16, u32), Vec<(NaiveDate, bool)>>;

/// The days of a season on which something comes to be owed.
fn earned_days(year: i32) -> BTreeSet<NaiveDate> {
    let calendar = europe::calendar::calendar(year);
    let mut days: BTreeSet<NaiveDate> = Competition::ALL.into_iter()
        .flat_map(|c| uefa::usual(TeamId(0), c, year))
        .map(|p| uefa::earned(&p, &calendar)).collect();
    // August's losers, whom the mean club is not one of. The rest of qualifying is owed with
    // the last draw.
    let last = calendar.days(Competition::Champions, Round::PlayOff, 1).last().expect("a day");
    days.extend([calendar.super_cup, *last]);
    days
}

impl World {
    /// Our clubs' purses in the season that begins in `year` as they stand at `at`.
    pub(in crate::world) fn purses(&self, year: i32, at: SimInstant) -> Result<Arc<Purses>, WorldError> {
        if self.europe_rule().is_none() {
            return Ok(Arc::default());
        }
        // The books ask for the same moment again and again while they decide.
        let known = (self.results.len(), self.calendar.len());
        {
            let mut held = self.europe.purses.lock().unwrap_or_else(|e| e.into_inner());
            if held.0 != known {
                *held = (known, BTreeMap::new());
            }
            if let Some(purses) = held.1.get(&(year, at)) {
                return Ok(purses.clone());
            }
        }
        let purses = Arc::new(self.purses_at(year, at)?);
        self.europe.purses.lock().unwrap_or_else(|e| e.into_inner()).1.insert((year, at), purses.clone());
        Ok(purses)
    }

    fn purses_at(&self, year: i32, at: SimInstant) -> Result<Purses, WorldError> {
        let (continent, edition) = (self.continent(year)?, self.europe_at(year, at)?);
        let mut out = Purses::default();
        let clubs = &self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.clubs;
        let format = league::league_of(clubs).ok().and_then(|pack| league::format_of(pack, clubs));
        let mut leagues = Leagues { homes: format.map_or(1, |format| format.tiers[0].size() as i128 - 1), ..Leagues::default() };
        leagues.top = self.cup_tiers(year).into_iter().filter(|&(_, tier)| tier == 1).map(|(club, _)| club.0 as u32).collect();
        let ours = |club: &TeamId| edition.entered.get(club) == Some(&edition.own);
        let mut add = |payment: Payment, sure: bool| {
            let earned = uefa::earned(&payment, &edition.calendar);
            out.dues.entry(payment.club.0 as u32).or_default().push(Due { payment, earned, sure });
        };
        for payment in uefa::payments(&continent, &edition).into_iter().filter(|p| ours(&p.club)) {
            add(payment, true);
        }
        for &club in edition.entered.keys().filter(|club| ours(club)) {
            for payment in uefa::expected(&continent, &edition, club) {
                add(payment, false);
            }
            if let Some(c) = uefa::league_of(&continent, &edition, club) {
                leagues.by_club.insert(club.0 as u32, c);
            }
        }
        out.leagues = Arc::new(leagues);
        Ok(out)
    }

    /// The league phase each of our clubs is in, or cannot fall below, at `at`. It is read at
    /// the last moment something was told, so it is the same however the day was reached.
    fn leagues_at(&self, at: SimInstant) -> Result<Arc<Leagues>, WorldError> {
        let year = i32::from(season_of(at));
        if self.europe_rule().is_none() || year < europe::OPENING {
            return Ok(Arc::default());
        }
        let first = SimInstant::from_seconds(crate::world::london_time(year, 7, 1, 0).seconds());
        let told = moments(year).iter().copied().rfind(|&moment| moment <= at).unwrap_or(first);
        if let Some(leagues) = self.europe.leagues.lock().unwrap_or_else(|e| e.into_inner()).get(&told) {
            return Ok(leagues.clone());
        }
        let leagues = self.purses(year, told)?.leagues.clone();
        // On the moment itself a result may still be on its way.
        if told < self.now {
            self.europe.leagues.lock().unwrap_or_else(|e| e.into_inner()).insert(told, leagues.clone());
        }
        Ok(leagues)
    }

    /// The league phases a club has been in over the last three seasons it has played here,
    /// this one's among them, and how many seasons those are.
    fn lately(&self, club: u32, at: SimInstant) -> Result<(Vec<Competition>, i128), WorldError> {
        let year = i32::from(season_of(at));
        let first = (year + 1 - LOOKS_BACK).max(europe::OPENING);
        let mut seen = Vec::new();
        for then in first..=year {
            let end = if then == year { at } else { crate::world::london_time(then + 1, 6, 30, 0) };
            seen.extend(self.leagues_at(end)?.by_club.get(&club));
        }
        Ok((seen, i128::from(year + 1 - first)))
    }

    /// A club's usual year in Europe now: the mean of its last three seasons, each as the mean
    /// club in its league phase would have it.
    pub(in crate::world) fn usual_year(&self, club: u32, schedule: &Schedule, at: SimInstant) -> Worth {
        let Some((seen, of)) = self.europe_rule().and_then(|_| self.lately(club, at).ok()) else { return Worth::default() };
        let homes = self.leagues_at(at).map_or(1, |leagues| leagues.homes);
        let gate = night(schedule, homes).iter().sum::<i128>();
        let mut year = Worth::default();
        for c in seen {
            year.add(Worth { money: usual_money(c), ..Worth::of_nights(gate, nights_of(c), nights_of(c)) });
        }
        year.part(1, of)
    }

    /// The league phase each of our clubs in one is in, or cannot fall below, at `at`.
    pub(in crate::world) fn european_league_clubs(&self, at: SimInstant) -> Result<BTreeMap<u32, Competition>, WorldError> {
        Ok(self.leagues_at(at)?.by_club.clone())
    }

    /// The moment whose knowledge a rule that reads `day` goes by: its end once the books have
    /// been posted past it, and noon while it lasts. Never the clock, which in the middle of
    /// an advance still shows the last stop.
    fn known_on(&self, day: NaiveDate) -> SimInstant {
        let (hour, minute, second) = if self.posted.to_london().date() > day { (23, 59, 59) } else { (12, 0, 0) };
        crate::calendar::instant(day.and_hms_opt(hour, minute, second).expect("a time"))
    }

    /// What a move from `seller` to `buyer` gives a player in Europe (`market::Choice`), with
    /// the league phases the two are sure of now. A club abroad is taken to be what he would
    /// find here: another of his own club's standing when he leaves, and a usual one of the
    /// buyer's division when he comes.
    pub(in crate::world) fn european_draw(&self, at: SimInstant, seller: TeamId, buyer: TeamId) -> f64 {
        if buyer == crate::world::abroad::ABROAD || self.europe_rule().is_none_or(|(_, model)| model < 2) {
            return 0.0;
        }
        let Ok(leagues) = self.leagues_at(at) else { return 0.0 };
        let pull = |team: TeamId| leagues.by_club.get(&(team.0 as u32)).map_or(0.0, |&c| crate::market::european_pull(c));
        if seller != crate::world::abroad::ABROAD {
            return pull(buyer) - pull(seller);
        }
        let usual = leagues.by_club.values().map(|&c| crate::market::european_pull(c)).sum::<f64>() / leagues.top.len().max(1) as f64;
        pull(buyer) - if leagues.top.contains(&(buyer.0 as u32)) { usual } else { 0.0 }
    }

    /// Whether a club plays, or is to play, in one of UEFA's competitions in `season`.
    pub(in crate::world) fn plays_in_europe(&self, club: u32, season: u16, day: NaiveDate) -> Result<bool, WorldError> {
        if self.europe_rule().is_none() || i32::from(season) < europe::OPENING {
            return Ok(false);
        }
        Ok(self.europe_at(season.into(), self.known_on(day))?.entered.contains_key(&TeamId(club.into())))
    }

    /// What Europe brings a club in a usual year now, in pence, before what it costs.
    pub(in crate::world) fn europe_usual(&self, club: u32, schedule: &Schedule, at: SimInstant) -> i128 {
        let year = self.usual_year(club, schedule, at);
        year.money + year.gate
    }

    /// Europe between two days for a rule that tests them on `day`, as far as the books don't
    /// have it: a usual year's part of the days before they `opened`, and what is owed or
    /// played after `day`.
    pub(in crate::world) fn europe_unbooked(&self, club: u32, (from, to): (NaiveDate, NaiveDate), day: NaiveDate, opened: NaiveDate,
        index: &CashIndex) -> Result<Worth, WorldError> {
        let books = self.books().expect("books");
        let mut out = Worth::default();
        if self.europe_rule().is_none() {
            return Ok(out);
        }
        let noon = |day: NaiveDate| crate::calendar::instant(day.and_hms_opt(12, 0, 0).expect("a time"));
        if let Some(schedule) = books.schedule_at(club, opened).filter(|_| opened > from) {
            out = self.usual_year(club, schedule, noon(opened)).part(i128::from((opened - from).num_days()), 365);
        }
        if let Some(schedule) = books.schedule_at(club, day).filter(|_| day < to) {
            let ahead = self.europe_ahead(club, self.known_on(day), index, &[(schedule, true)])?;
            ahead.into_iter().filter(|a| a.earned <= to && (a.worth.money != 0 || a.earned > day)).for_each(|a| out.add(a.worth));
        }
        Ok(out)
    }

    /// What Europe is to bring a club in the season it is in, in pence: what UEFA has told it
    /// it gets, the mean club's part of what is open, and its nights at home.
    pub(in crate::world) fn europe_income(&self, club: u32, schedule: &Schedule, at: SimInstant, index: &CashIndex) -> i128 {
        if self.europe_rule().is_none() {
            return 0;
        }
        let season = season_of(at);
        let purses = self.purses(i32::from(season_of(at)), at).expect("the seasons before are over");
        let Some(dues) = purses.dues.get(&club) else { return 0 };
        let homes = index.nights(season, club).iter().filter(|(_, home)| *home).count() as i128 * 1_000;
        let open = purses.leagues.by_club.get(&club).filter(|_| dues.iter().any(|due| !due.sure));
        let drawn = open.is_some_and(|_| dues.iter().any(|due| due.sure && due.payment.what == What::Start));
        let nights = match open {
            Some(_) if drawn => homes + i128::from(KNOCKOUT_NIGHTS),
            Some(&c) => homes + nights_of(c),
            None => homes,
        };
        dues.iter().map(Due::pence).sum::<i128>()
            + night(schedule, index.games(season, club).0).iter().sum::<i128>() * nights / 1_000
    }

    /// Raise what UEFA has come to owe our clubs by the end of `day`.
    pub(in crate::world) fn post_europe(&mut self, day: NaiveDate) -> Result<(), WorldError> {
        if self.europe_rule().is_none() {
            return Ok(());
        }
        let end = crate::calendar::instant(day.and_hms_opt(23, 59, 59).expect("a time"));
        let year = i32::from(season_of(end));
        let books = self.books().expect("books");
        let opening = books.ledger().clubs().next().and_then(|(club, _)| books.ledger().opened(club)) == Some(day);
        if !opening && !earned_days(year).contains(&day) {
            return Ok(());
        }
        for (&club, dues) in &self.purses(year, end)?.dues {
            for due in dues.iter().filter(|due| due.sure && due.earned <= day && due.payment.on >= day) {
                let books = self.books().expect("books");
                let key = due.key(year);
                if books.schedule_at(club, day).is_none() || books.obligation_by_key(&key).is_some() {
                    continue;
                }
                self.post(Command::Raise {
                    raise: Raise {
                        key,
                        club,
                        side: Side::Receivable,
                        kind: Kind::Other,
                        account: 1100,
                        party: UEFA,
                        counter: 4130,
                        amount: to_pence(due.pence())?,
                        effective: day,
                        due: due.payment.on,
                        reason: Reason::Receipt,
                        memo: due.memo(),
                    },
                })?;
            }
        }
        Ok(())
    }

    /// Europe in a club's cash from `at` on, as `europe_ahead` has it.
    pub(in crate::world) fn europe_flows(&self, club: u32, at: SimInstant, index: &CashIndex, plan: &[(&Schedule, bool)])
        -> Result<Vec<Flow>, WorldError> {
        let ahead = self.europe_ahead(club, at, index, plan)?;
        Ok(ahead.into_iter().map(|a| Flow { date: a.on, amount: a.worth.net(), basis: a.basis, what: a.what }).collect())
    }

    /// What Europe is still to bring a club and cost it: this season's, under `plan`'s first
    /// schedule, and the usual year's in each season after it that the club starts in the top
    /// division. What is on the books already is left to them.
    fn europe_ahead(&self, club: u32, at: SimInstant, index: &CashIndex, plan: &[(&Schedule, bool)]) -> Result<Vec<Ahead>, WorldError> {
        let mut out = Vec::new();
        let Some((now, _)) = plan.first().filter(|_| self.europe_rule().is_some()) else { return Ok(out) };
        let (today, season) = (at.to_london().date(), season_of(at));
        let year = i32::from(season);
        let books = self.books().expect("books");
        let mut add = |earned: NaiveDate, on: NaiveDate, worth: Worth, basis: Basis, what: String| {
            if on >= today && worth != Worth::default() {
                out.push(Ahead { earned, on, worth, basis, what });
            }
        };
        let money = |amount: i128| Worth { money: amount, ..Worth::default() };
        let homes = index.games(season, club).0;
        let gate = |schedule: &Schedule| night(schedule, homes).iter().sum::<i128>();
        for &(day, at_home) in index.nights(season, club) {
            let worth = Worth::of_nights(gate(now), if at_home { 1_000 } else { 0 }, if at_home { 0 } else { 1_000 });
            add(day, day, worth, Basis::Contracted, "European night".into());
        }
        let purses = self.purses(i32::from(season_of(at)), at).expect("the seasons before are over");
        let dues = purses.dues.get(&club).map_or(&[][..], Vec::as_slice);
        for due in dues.iter().filter(|due| books.obligation_by_key(&due.key(year)).is_none()) {
            let basis = if due.sure { Basis::Contracted } else { Basis::Estimated };
            add(due.earned, due.payment.on, money(due.pence()), basis, due.memo());
        }
        // A pair of nights, one at home and one away, on each of a usual season's days.
        let pairs = |c: Competition, year: i32, of: i128, schedule: &Schedule, drawn: bool| -> Vec<(NaiveDate, Worth)> {
            uefa::usual_nights(c, year).into_iter()
                .filter(|&(_, nights)| !drawn || nights == KNOCKOUT_NIGHTS)
                .map(|(day, nights)| (day, Worth::of_nights(gate(schedule), nights.into(), nights.into()).part(1, of))).collect()
        };
        if let Some(&c) = purses.leagues.by_club.get(&club).filter(|_| dues.iter().any(|due| !due.sure)) {
            let drawn = dues.iter().any(|due| due.sure && due.payment.what == What::Start);
            for (day, worth) in pairs(c, year, 1, now, drawn) {
                add(day, day, worth, Basis::Estimated, "European nights to come".into());
            }
        }
        let (seen, of) = self.lately(club, at)?;
        for (then, (schedule, _)) in (year + 1..).zip(&plan[1..]).filter(|(_, (_, top))| *top) {
            let calendar = europe::calendar::calendar(then);
            for &c in &seen {
                for p in uefa::usual(TeamId(club.into()), c, then) {
                    let worth = money(pence(p.cents) / of);
                    add(uefa::earned(&p, &calendar), p.on, worth, Basis::Estimated, format!("{}, a usual year", c.name()));
                }
                for (day, worth) in pairs(c, then, of, schedule, false) {
                    add(day, day, worth, Basis::Estimated, "European nights, a usual year".into());
                }
            }
        }
        Ok(out)
    }

    /// `pack` for a career that plays Europe: without the lumps its top clubs and its
    /// league's table have for it, and with those clubs' gates spread over their nights in
    /// Europe as well as their league matches. What was in the year to date comes out of
    /// cash, so the balance sheets still balance.
    pub(in crate::world) fn without_europe(&self, pack: &Pack) -> Result<Pack, WorldError> {
        let world = league::league_of(&self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.clubs)
            .map_err(|e| WorldError::InvalidLeague(e.to_string()))?;
        let mut pack = pack.clone();
        let Some(lumps) = lumps(world) else { return Ok(pack) };
        let leagues = self.leagues_at(self.now)?;
        if let Some(ladder) = pack.turn.divisions.iter_mut().find(|d| d.division == 1).and_then(|d| d.local.as_mut()) {
            for (rung, lump) in ladder.ladder.iter_mut().zip(&lumps.rungs) {
                *rung = Pence::new(rung.pence() - lump.pence());
            }
        }
        let index = CashIndex::new(self);
        let season = season_of(self.now);
        for club in &mut pack.clubs {
            // What is kept of each account's year.
            let lump = lumps.clubs.get(&club.club).copied().unwrap_or(Pence::ZERO);
            let homes = index.games(season, club.club).0 * 1_000;
            let gate = leagues.by_club.get(&club.club).map(|&c| (homes, homes + nights_of(c)));
            let kept = |account: u16, whole: i64| -> (i128, i128) {
                match (account, gate) {
                    (4100, _) if whole > 0 => (i128::from(whole - lump.pence()), i128::from(whole)),
                    (2030, Some(gate)) => gate,
                    (a, Some(gate)) if MATCHDAY.contains(&a) => gate,
                    _ => (1, 1),
                }
            };
            let part = |amount: Pence, (of, all): (i128, i128)| Pence::new((i128::from(amount.pence()) * of / all) as i64);
            let central = club.run_rates.iter().find(|f| f.account == 4100).map_or(0, |f| f.amount.pence());
            let mut taken = [0; 2];
            for (k, fields) in [&mut club.year_to_date, &mut club.balances].into_iter().enumerate() {
                for field in fields {
                    let left = part(field.amount, kept(field.account, central));
                    taken[k] += field.amount.pence() - left.pence();
                    field.amount = left;
                }
            }
            for field in &mut club.run_rates {
                field.amount = part(field.amount, kept(field.account, central));
            }
            let less = |amount: Pence, by: i64| Pence::new(amount.pence() - by);
            let cash = club.balances.iter_mut().find(|f| f.account == 1000).expect("a checked pack states its cash");
            cash.amount = less(cash.amount, taken[0] + taken[1]);
            club.totals.assets = less(club.totals.assets, taken[0] + taken[1]);
            club.totals.equity = less(club.totals.equity, taken[0]);
            club.totals.liabilities = less(club.totals.liabilities, taken[1]);
        }
        Ok(pack)
    }
}

/// What the mean club of a league phase is paid in a season, in pence.
fn usual_money(c: Competition) -> i128 {
    static MONEY: OnceLock<[i128; 3]> = OnceLock::new();
    MONEY.get_or_init(|| {
        Competition::ALL.map(|c| uefa::usual(TeamId(0), c, europe::OPENING).iter().map(|p| pence(p.cents)).sum())
    })[c as usize]
}

/// What a European night at home takes at the gate and in hospitality at the usual crowd:
/// one of a season's `homes` league matches, with the season tickets sold for it.
pub(in crate::world) fn night(schedule: &Schedule, homes: i128) -> [i128; 2] {
    let per = |account: u16| i128::from(schedule.annual(account).pence()) / homes.max(1);
    [per(4200) + per(4210), per(4220)]
}

#[cfg(test)]
#[path = "money_tests.rs"]
pub(in crate::world::european) mod tests;
