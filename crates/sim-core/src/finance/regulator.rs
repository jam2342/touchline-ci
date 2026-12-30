//! What a league's cost test saw and what followed (finance plan step F8): filings, and
//! the orders made on them.
//!
//! A filing keeps the figures a test used on the day it ran, so nothing learned later
//! changes it. It decides nothing: only an order does, and an order is notified first,
//! waits out its dispute window, stays while a challenge is open and can be varied or
//! overturned. Every date is a day, and an event counts from the day after it, so a table
//! or a payment read at any moment of a day sees the same orders.
//!
//! Both are simulated. No filing or order here is about a real club's accounts.

use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};

use super::books::{Books, Kind, Raise, Side};
use super::command::Command;
use super::ledger::{ClubId, Party, Reason};
use super::money::Pence;
use super::rules::{Finding, Working};
use super::FinanceError;

/// A calendar day, for clients that read a case's stage.
pub type Day = NaiveDate;

/// Fines, levies and legal costs.
const FINES: u16 = 5600;
const RECEIVABLES: u16 = 1100;
const PAYABLES: u16 = 2000;
/// A levy is paid within 30 days (the rule review, "Levy"); a refund takes as long.
pub const PAYMENT_DAYS: u64 = 30;
/// How long a challenge takes to decide. The review gives no figure; four weeks settles
/// one to a March test before the 1 May cutoff (G.3).
pub const DECISION_DAYS: u64 = 28;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Authority {
    PremierLeague,
    Efl,
    /// The Bundesliga and the 2. Bundesliga.
    Dfl,
    /// The 3. Liga.
    Dfb,
    /// Ligue 1 and Ligue 2.
    Dncg,
    /// Primera and Segunda.
    LaLiga,
    /// Italy's federation, for its three professional divisions.
    Figc,
    /// Serie C.
    LegaPro,
    /// Turkey's federation, which runs its leagues.
    Tff,
    /// England's Independent Football Regulator, over every division.
    Ifr,
    /// Over the clubs in its own competitions.
    Uefa,
}

impl Authority {
    pub fn label(self) -> &'static str {
        match self {
            Authority::PremierLeague => "Premier League",
            Authority::Efl => "EFL",
            Authority::Dfl => "DFL",
            Authority::Dfb => "DFB",
            Authority::Dncg => "DNCG",
            Authority::LaLiga => "LaLiga",
            Authority::Figc => "FIGC",
            Authority::LegaPro => "Lega Pro",
            Authority::Tff => "TFF",
            Authority::Ifr => "IFR",
            Authority::Uefa => "UEFA",
        }
    }
}

/// Why a filing was made.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Check {
    /// A look during the season that can lead to nothing.
    Monitor,
    /// The season's test.
    Test,
    /// The same rule on the season's booked accounts, which the levy uses.
    Accounts,
    /// The last look of the season at a league's own cap (Lega Pro).
    Cap,
    /// The Premier League's three tests of a club's money (`rules::ssr`).
    WorkingCapital,
    Liquidity,
    Equity,
    /// Wages, their tax or transfer instalments paid late (`rules::insolvency`).
    Late,
    /// A club in administration, and what its creditors got when it was sold.
    Administration,
    /// The financial plan a licensed club brings each May (`rules::ifr`).
    Plan,
    /// UEFA's own squad cost rule (`rules::uefa`), beside whatever the league tests.
    Europe,
}

impl Check {
    pub fn label(self) -> &'static str {
        match self {
            Check::Monitor => "monitoring",
            Check::Test => "test",
            Check::Accounts => "accounts",
            Check::Cap => "cap",
            Check::WorkingCapital => "working capital",
            Check::Liquidity => "liquidity",
            Check::Equity => "equity",
            Check::Late => "late payment",
            Check::Administration => "administration",
            Check::Plan => "financial plan",
            Check::Europe => "UEFA squad cost",
        }
    }
}

fn counted() -> bool {
    true
}

fn is_counted(counted: &bool) -> bool {
    *counted
}

/// One line of a filing's working.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    pub name: String,
    pub amount: Pence,
    pub clause: String,
    /// False for a line shown but left out of the totals.
    #[serde(default = "counted", skip_serializing_if = "is_counted")]
    pub counted: bool,
}

/// A threshold as it stood.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limit {
    pub name: String,
    pub bps: u32,
    pub limit: Pence,
}

/// `rules::Finding`, as it is kept.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Found {
    Within,
    Over { by: Pence },
    Points { over: Pence, points: u64 },
    Referred { over: Pence },
    Adjudicate { why: String },
    /// Something was late on this many days of the season so far.
    Late { days: u32 },
    /// The club went into administration owing this.
    Insolvent { owed: Pence },
    /// Its creditors who are not football's got this much in the pound, in hundredths of a
    /// penny.
    Compromised { rate: i64 },
}

impl From<Finding> for Found {
    fn from(finding: Finding) -> Self {
        match finding {
            Finding::Within => Found::Within,
            Finding::Over { by } => Found::Over { by },
            Finding::Points { over, points } => Found::Points { over, points },
            Finding::Referred { over, .. } => Found::Referred { over },
            Finding::Adjudicate { reason } => Found::Adjudicate { why: reason.into() },
        }
    }
}

/// One test, as it was filed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Filing {
    /// One filing a key: a repeat changes nothing.
    pub key: String,
    pub club: ClubId,
    pub authority: Authority,
    /// The calendar year the season starts in.
    pub season: u16,
    pub check: Check,
    #[serde(with = "super::date")]
    pub assessed: NaiveDate,
    /// The rule text the figures come from.
    pub source: String,
    pub entries: Vec<Entry>,
    pub limits: Vec<Limit>,
    /// Cost over revenue in whole basis points, rounded down: for display and the levy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio: Option<i64>,
    pub found: Found,
    pub reason: String,
    /// What the figures stand in for or leave out, and what of the rule is unconfirmed.
    pub gaps: Vec<String>,
}

impl Filing {
    pub fn key(club: ClubId, season: u16, check: Check) -> String {
        format!("cost/{club}/{season}/{}", check.label())
    }

    pub fn new(club: ClubId, authority: Authority, check: Check, working: &Working, mut gaps: Vec<String>) -> Self {
        gaps.extend(working.unverified().into_iter().map(str::to_string));
        gaps.extend(working.not_covered.iter().map(|gap| format!("not covered: {gap}")));
        Self {
            key: Self::key(club, working.season, check),
            club,
            authority,
            season: working.season,
            check,
            assessed: working.assessed,
            source: working.source.into(),
            entries: working
                .lines
                .iter()
                .map(|l| Entry { name: l.name.clone(), amount: l.amount, clause: l.clause.clone(), counted: l.counted })
                .collect(),
            limits: working
                .thresholds
                .iter()
                .map(|t| Limit { name: t.name.into(), bps: t.bps, limit: t.limit })
                .collect(),
            ratio: working.ratio.and_then(|r| i64::try_from(r.basis_points()).ok()),
            found: working.outcome.finding().into(),
            reason: working.reason.clone(),
            gaps,
        }
    }

    pub fn amount(&self, name: &str) -> Option<Pence> {
        self.entries.iter().find(|e| e.name == name).map(|e| e.amount)
    }

    pub fn limit(&self, name: &str) -> Option<&Limit> {
        self.limits.iter().find(|l| l.name == name)
    }
}

/// What an order takes from the club.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Remedy {
    /// Points off the table of the order's season.
    Points { points: u32 },
    /// Money owed to the league.
    Money { amount: Pence },
    /// No new registrations for this many transfer periods from the 1 July that ends the
    /// order's season.
    Ban { periods: u32 },
    /// Between two days, only registrations that departures since the first have paid for,
    /// and no raises.
    SelfFunded {
        #[serde(with = "super::date")]
        from: NaiveDate,
        #[serde(with = "super::date")]
        until: NaiveDate,
    },
    /// No new registrations between two days.
    Barred {
        #[serde(with = "super::date")]
        from: NaiveDate,
        #[serde(with = "super::date")]
        until: NaiveDate,
    },
    /// Between two days, no fee of any kind for a player, bought or borrowed.
    NoFees {
        #[serde(with = "super::date")]
        from: NaiveDate,
        #[serde(with = "super::date")]
        until: NaiveDate,
    },
}

impl std::fmt::Display for Remedy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Remedy::Points { points: 1 } => write!(f, "1 point"),
            Remedy::Points { points } => write!(f, "{points} points"),
            Remedy::Money { amount } => write!(f, "{amount}"),
            Remedy::Ban { periods: 1 } => write!(f, "no signings for a transfer period"),
            Remedy::Ban { periods } => write!(f, "no signings for {periods} transfer periods"),
            Remedy::SelfFunded { from, until } => write!(f, "only signings its departures pay for from {from} to {until}"),
            Remedy::Barred { from, until } => write!(f, "no signings from {from} to {until}"),
            Remedy::NoFees { from, until } => write!(f, "no fee for a player from {from} to {until}"),
        }
    }
}

/// An order on a filing, from its notice.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Order {
    /// One order a key: a repeat changes nothing, so a sanction never counts twice.
    pub key: String,
    pub club: ClubId,
    pub authority: Authority,
    /// The season whose table or bill it falls on.
    pub season: u16,
    /// The filing it rests on.
    pub filing: String,
    pub remedy: Remedy,
    #[serde(with = "super::date")]
    pub notified: NaiveDate,
    /// The last day it can be challenged; it takes effect the day after.
    #[serde(rename = "disputeBy", with = "super::date")]
    pub dispute_by: NaiveDate,
    /// It takes effect the day after its notice, and a challenge does not suspend it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub immediate: bool,
    /// Its points come off the season's final table if the club has stayed up without
    /// them, and otherwise off the next season's (EFL 12.5).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub if_safe: bool,
}

/// How a challenge, or a later review, ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Decision {
    Upheld,
    Varied { remedy: Remedy },
    Overturned,
    /// The club went down without the points of an `if_safe` order: they come off its next
    /// season's table.
    Deferred,
}

/// An order and everything that has happened to it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Case {
    pub order: Order,
    pub challenged: Option<NaiveDate>,
    /// Each decision and the day it was made; a later one replaces the one before.
    pub decisions: Vec<(NaiveDate, Decision)>,
}

/// Where a case stands on a day.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    /// Notified, and still open to challenge.
    Notified,
    /// Challenged and not decided: stayed.
    Stayed,
    InForce(Remedy),
    Overturned,
}

impl Case {
    pub fn stage(&self, on: NaiveDate) -> Stage {
        let decided = self.decisions.iter().rev().find(|(day, _)| *day < on).map(|&(_, decision)| decision);
        match decided {
            Some(Decision::Upheld | Decision::Deferred) => Stage::InForce(self.order.remedy),
            Some(Decision::Varied { remedy }) => Stage::InForce(remedy),
            Some(Decision::Overturned) => Stage::Overturned,
            None if self.order.immediate && self.order.notified < on => Stage::InForce(self.order.remedy),
            None if self.challenged.is_some_and(|day| day < on) => Stage::Stayed,
            None if on <= self.order.dispute_by => Stage::Notified,
            None => Stage::InForce(self.order.remedy),
        }
    }

    /// Challenged before `on` and still waiting for its first decision.
    pub fn undecided(&self, on: NaiveDate) -> bool {
        self.challenged.is_some_and(|day| day < on) && self.decisions.is_empty()
    }

    /// What the order takes on `on`: nothing before it takes effect or while it is stayed.
    pub fn in_force(&self, on: NaiveDate) -> Option<Remedy> {
        match self.stage(on) {
            Stage::InForce(remedy) => Some(remedy),
            _ => None,
        }
    }

    fn last_day(&self) -> NaiveDate {
        let decided = self.decisions.last().map(|d| d.0);
        decided.or(self.challenged).unwrap_or(self.order.notified)
    }
}

/// The filings and orders the books keep, in order.
#[derive(Clone, Debug, Default)]
pub struct Regulator {
    filings: Vec<Filing>,
    cases: Vec<Case>,
}

impl Regulator {
    fn case_mut(&mut self, key: &str) -> Result<&mut Case, FinanceError> {
        self.cases.iter_mut().find(|c| c.order.key == key).ok_or_else(|| FinanceError::UnknownKey(key.to_string()))
    }
}

/// Whether `Party::Authority(id)` is one of English football's own bodies: the leagues and
/// the FA, as the world's income names them.
pub(super) fn is_football(id: u32) -> bool {
    (2..=4).contains(&id)
}

fn refuse<T>(key: &str, why: &str) -> Result<T, FinanceError> {
    Err(FinanceError::BadOrder(key.to_string(), why.into()))
}

/// The party that collects a levy, as the world's income names it.
fn party(authority: Authority) -> Party {
    match authority {
        Authority::PremierLeague => Party::Authority(2),
        Authority::Efl => Party::Authority(3),
        // As `turn::Local::payer` names the bodies that pay their leagues' money.
        Authority::Dfl => Party::Authority(2),
        Authority::Dfb => Party::Authority(3),
        Authority::Dncg | Authority::LaLiga | Authority::Figc | Authority::Tff | Authority::Ifr => Party::Authority(2),
        Authority::LegaPro => Party::Authority(3),
        // `world::european::money::UEFA`.
        Authority::Uefa => Party::Authority(5),
    }
}

impl Books {
    pub fn filings(&self) -> &[Filing] {
        &self.regulator.filings
    }

    pub fn filing(&self, key: &str) -> Option<&Filing> {
        self.regulator.filings.iter().find(|f| f.key == key)
    }

    pub fn cases(&self) -> &[Case] {
        &self.regulator.cases
    }

    pub fn case(&self, key: &str) -> Option<&Case> {
        self.regulator.cases.iter().find(|c| c.order.key == key)
    }

    /// Keep a filing. The same one again changes nothing; other figures under its key are
    /// refused, because a filing never changes.
    pub fn file(&mut self, filing: &Filing) -> Result<bool, FinanceError> {
        self.ledger().opened(filing.club).ok_or(FinanceError::NotOpen(filing.club))?;
        if filing.key.is_empty() {
            return Err(FinanceError::MissingKey);
        }
        if let Some(kept) = self.filing(&filing.key) {
            return if kept == filing { Ok(false) } else { Err(FinanceError::KeyConflict(filing.key.clone())) };
        }
        self.regulator.filings.push(filing.clone());
        Ok(true)
    }

    /// Notify an order. It must rest on a filing of the same club, authority and season.
    pub fn order(&mut self, order: &Order) -> Result<bool, FinanceError> {
        if let Some(case) = self.case(&order.key) {
            return if case.order == *order { Ok(false) } else { Err(FinanceError::KeyConflict(order.key.clone())) };
        }
        if order.key.is_empty() {
            return Err(FinanceError::MissingKey);
        }
        let Some(filing) = self.filing(&order.filing) else {
            return Err(FinanceError::UnknownKey(order.filing.clone()));
        };
        if (filing.club, filing.authority, filing.season) != (order.club, order.authority, order.season) {
            return refuse(&order.key, "its filing is another club's, authority's or season's");
        }
        if order.notified < filing.assessed || order.dispute_by < order.notified {
            return refuse(&order.key, "its days are out of order");
        }
        if !positive(order.remedy) {
            return refuse(&order.key, "it takes nothing");
        }
        self.regulator.cases.push(Case { order: order.clone(), challenged: None, decisions: Vec::new() });
        Ok(true)
    }

    /// The club challenges an order inside its window, once. The order is stayed until a
    /// decision.
    pub fn challenge(&mut self, key: &str, day: NaiveDate) -> Result<bool, FinanceError> {
        let case = self.regulator.case_mut(key)?;
        if case.challenged == Some(day) {
            return Ok(false);
        }
        if case.challenged.is_some() || !case.decisions.is_empty() {
            return refuse(key, "it has been challenged or decided already");
        }
        if day < case.order.notified || day > case.order.dispute_by {
            return refuse(key, "the day is outside its dispute window");
        }
        case.challenged = Some(day);
        Ok(true)
    }

    /// Decide a challenge, or change an earlier outcome. A variation keeps the remedy's
    /// kind.
    pub fn decide(&mut self, key: &str, day: NaiveDate, decision: Decision) -> Result<bool, FinanceError> {
        let case = self.regulator.case_mut(key)?;
        if case.decisions.contains(&(day, decision)) {
            return Ok(false);
        }
        if day <= case.last_day() {
            return refuse(key, "a decision must come after the step before it");
        }
        if let Decision::Varied { remedy } = decision {
            let same = matches!(
                (remedy, case.order.remedy),
                (Remedy::Points { .. }, Remedy::Points { .. })
                    | (Remedy::Money { .. }, Remedy::Money { .. })
                    | (Remedy::Ban { .. }, Remedy::Ban { .. })
                    | (Remedy::SelfFunded { .. }, Remedy::SelfFunded { .. })
                    | (Remedy::Barred { .. }, Remedy::Barred { .. })
                    | (Remedy::NoFees { .. }, Remedy::NoFees { .. })
            );
            if !same || !positive(remedy) {
                return refuse(key, "a variation must take something of the same kind");
            }
        }
        if decision == Decision::Deferred && !case.order.if_safe {
            return refuse(key, "its points do not wait for the final table");
        }
        case.decisions.push((day, decision));
        Ok(true)
    }

    /// The points orders in force on `on` take from a club's `season` table. One that waits
    /// for the final table counts for the next season once it is deferred, and otherwise in
    /// `points_if_safe`.
    pub fn points_off(&self, club: ClubId, season: u16, on: NaiveDate) -> u32 {
        let falls = |c: &&Case| match c.order.if_safe {
            false => c.order.season == season,
            true => c.order.season + 1 == season && c.decisions.iter().any(|&(day, d)| day < on && d == Decision::Deferred),
        };
        self.points(club, on, falls)
    }

    /// The points that come off a club's final `season` table if it has stayed up without
    /// them.
    pub fn points_if_safe(&self, club: ClubId, season: u16, on: NaiveDate) -> u32 {
        self.points(club, on, |c| c.order.if_safe && c.order.season == season)
    }

    fn points(&self, club: ClubId, on: NaiveDate, falls: impl Fn(&&Case) -> bool) -> u32 {
        self.cases()
            .iter()
            .filter(|c| c.order.club == club)
            .filter(falls)
            .filter_map(|c| match c.in_force(on) {
                Some(Remedy::Points { points }) => Some(points),
                _ => None,
            })
            .fold(0, u32::saturating_add)
    }

    /// The last day an order keeps a club from registering new players, if one does on
    /// `day`: it runs in whole transfer periods from the 1 July after its season.
    pub fn banned_until(&self, club: ClubId, day: NaiveDate) -> Option<NaiveDate> {
        self.cases()
            .iter()
            .filter(|c| c.order.club == club)
            .filter_map(|c| {
                let periods = match c.in_force(day)? {
                    Remedy::Ban { periods } => periods,
                    Remedy::Barred { from, until } => return (from <= day && day <= until).then_some(until),
                    _ => return None,
                };
                let year = i32::from(c.order.season) + 1;
                let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).expect("a date");
                let year_after = year + periods as i32 / 2;
                let last = if periods % 2 == 1 { date(year_after, 12, 31) } else { date(year_after, 6, 30) };
                (date(year, 7, 1) <= day && day <= last).then_some(last)
            })
            .max()
    }

    /// The last day an order keeps a club from paying a fee for a player, if one does on
    /// `day`.
    pub fn no_fees_until(&self, club: ClubId, day: NaiveDate) -> Option<NaiveDate> {
        self.cases().iter().filter(|c| c.order.club == club).filter_map(|c| match c.in_force(day)? {
            Remedy::NoFees { from, until } if from <= day && day <= until => Some(until),
            _ => None,
        }).max()
    }

    /// The window an order in force on `day` makes the club pay for itself, if one does.
    pub fn self_funded(&self, club: ClubId, day: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
        self.cases().iter().filter(|c| c.order.club == club).find_map(|c| match c.in_force(day)? {
            Remedy::SelfFunded { from, until } if from <= day && day <= until => Some((from, until)),
            _ => None,
        })
    }

    /// Levies notified and not yet billed, with the day each would be paid if it stands:
    /// what the club should expect while an order waits or is stayed.
    pub fn levies_expected(&self, club: ClubId, today: NaiveDate) -> Vec<(NaiveDate, Pence)> {
        let pending = |case: &&Case| case.order.club == club && matches!(case.stage(today), Stage::Notified | Stage::Stayed);
        self.cases()
            .iter()
            .filter(pending)
            .filter_map(|case| {
                let Remedy::Money { amount } = case.order.remedy else { return None };
                let bill = case.challenged.map_or(case.order.dispute_by, |day| day + Days::new(DECISION_DAYS));
                Some((bill.max(today) + Days::new(1 + PAYMENT_DAYS), amount))
            })
            .collect()
    }

    /// The commands that bring the money orders' obligations into line with what is in
    /// force on `day`: a new levy is owed in 30 days; one cut or overturned is credited,
    /// first against what is still unpaid and then as a refund the league owes. Nothing
    /// to do gives nothing, however often it is asked.
    pub fn levies(&self, day: NaiveDate) -> Vec<Command> {
        let mut out = Vec::new();
        for case in self.cases() {
            let Remedy::Money { .. } = case.order.remedy else { continue };
            let owed = match case.in_force(day) {
                Some(Remedy::Money { amount }) => i128::from(amount.pence()),
                _ => 0,
            };
            let prefix = format!("{}/", case.order.key);
            let raised = |side: Side| self.obligations_of(case.order.club).filter(move |o| o.side == side);
            let bills: Vec<_> = raised(Side::Payable).filter(|o| o.key.starts_with(&prefix)).collect();
            let net = |o: &super::books::Obligation| {
                i128::from(o.amount.pence()) - o.adjustments.iter().map(|m| i128::from(m.amount.pence())).sum::<i128>()
            };
            let billed: i128 = bills.iter().map(|o| net(o)).sum();
            let refunded: i128 = raised(Side::Receivable).filter(|o| o.key.starts_with(&prefix)).map(net).sum();
            let mut change = owed - (billed - refunded);
            let mut raise = |side: Side, amount: i128, what: &str| {
                let bill = side == Side::Payable;
                out.push(Command::Raise {
                    raise: Raise {
                        key: format!("{prefix}{what}/{day}"),
                        club: case.order.club,
                        side,
                        kind: Kind::Fine,
                        account: if bill { PAYABLES } else { RECEIVABLES },
                        party: party(case.order.authority),
                        counter: FINES,
                        amount: Pence::new(amount as i64),
                        effective: day,
                        due: day.checked_add_days(Days::new(PAYMENT_DAYS)).expect("a date"),
                        reason: if bill { Reason::Payment } else { Reason::Receipt },
                        memo: format!("simulated {} order {}: {what}", case.order.authority.label(), case.order.key),
                    },
                });
            };
            if change > 0 {
                raise(Side::Payable, change, "levy");
                continue;
            }
            let mut credits = Vec::new();
            for bill in bills {
                let credit = (-change).min(i128::from(bill.outstanding().pence()));
                if credit > 0 {
                    change += credit;
                    credits.push(Command::Adjust {
                        key: format!("{}/credit/{day}", bill.key),
                        obligation: bill.key.clone(),
                        amount: Pence::new(credit as i64),
                        date: day,
                        memo: format!("{} was varied or overturned", case.order.key),
                    });
                }
            }
            if change < 0 {
                raise(Side::Receivable, -change, "refund");
            }
            out.extend(credits);
        }
        out
    }
}

fn positive(remedy: Remedy) -> bool {
    match remedy {
        Remedy::Points { points } => points > 0,
        Remedy::Money { amount } => amount.is_positive(),
        Remedy::Ban { periods } => periods > 0,
        Remedy::SelfFunded { from, until } | Remedy::Barred { from, until } | Remedy::NoFees { from, until } => from <= until,
    }
}

#[cfg(test)]
mod tests;
