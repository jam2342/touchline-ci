//! Opening packs (finance plan step F3, "Opening the books"): each club's balance sheet at
//! the career's start, the year to date that bridges it to the last year end, and the
//! obligations it inherits, with a class and a basis on every figure.
//!
//! A pack is checked before any club opens from it. A required figure that is absent is
//! an error, never a zero: a club with no bank debt says so with a zero field. Each club
//! declares its control totals and its balance-sheet totals, so a lost obligation or a
//! dropped field shows up as a mismatch instead of moving into equity.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::books::{Inherited, Side};
use super::chart::{self, Kind};
use super::command::Command;
use super::ledger::{ClubId, Currency, Line, Party, Reason, Request};
use super::money::Pence;

/// The pack format this build reads. Format 2 adds each club's run-rates for the opening
/// season (finance plan step F4); format 3 the season turn's figures and each club's
/// top-division history (F5); format 4 each club's owner (F6); format 5 what a move does to running costs (F9).
pub const FORMAT: u32 = 5;

/// Balance-sheet accounts every club must state, even as zero.
pub const BALANCES: [u16; 11] = [1000, 1200, 1210, 1300, 1400, 2030, 2100, 2110, 2300, 3000, 3100];

/// Control accounts every club must state as totals, matched by its inherited obligations.
pub const CONTROLS: [u16; 5] = [1100, 1110, 2000, 2010, 2020];

/// Year-to-date accounts every club must state: wages and amortisation (spec 07's squad
/// cost); revenue needs at least one line of its own.
pub const YEAR_TO_DATE: [u16; 2] = [5100, 5300];

/// Run-rates every club must state for the opening season, even as zero: league money,
/// parachute or solidarity, matchday, commercial, non-playing staff (until spec 09 employs
/// them), and the overheads and travel the player payroll does not cover.
pub const RUN_RATES: [u16; 14] = [4100, 4120, 4200, 4210, 4220, 4300, 4310, 4320, 4340, 5130, 5140, 5410, 5420, 5430];

/// What the whole pack is built from.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Basis {
    /// Invented from priors and labelled so: no figure may claim to be reported.
    Synthetic,
    /// Reported where a source exists, estimated elsewhere.
    Mixed,
}

/// Where one figure comes from (finance plan, pipeline step 3).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Class {
    Reported,
    Derived,
    Estimated,
    Simulated,
    /// Named so a pack can say so; refused, because an unknown figure needs an estimate
    /// before the books can open.
    Unknown,
}

impl Class {
    pub fn label(self) -> &'static str {
        match self {
            Class::Reported => "reported",
            Class::Derived => "derived",
            Class::Estimated => "estimated",
            Class::Simulated => "simulated",
            Class::Unknown => "unknown",
        }
    }
}

/// One account's figure in its natural sign: an asset, expense, liability, equity or
/// revenue shown positive when it has its usual balance (accumulated amortisation is an
/// asset account, so it is negative).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Field {
    pub account: u16,
    pub amount: Pence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party: Option<Party>,
    pub class: Class,
    /// The source, or how the figure was worked out.
    pub basis: String,
}

/// The declared balance-sheet totals, in natural sign.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Totals {
    pub assets: Pence,
    pub liabilities: Pence,
    /// Equity accounts plus the year to date's result.
    pub equity: Pence,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClubOpening {
    pub club: ClubId,
    pub code: String,
    /// The cohort the figures were built for (`premier-established`, `parachute-1`, ...).
    pub archetype: String,
    /// Balance-sheet fields outside the obligation subledger.
    pub balances: Vec<Field>,
    /// The control totals the inherited obligations must make up.
    pub controls: Vec<Field>,
    /// Revenue and expenses from the start of the financial year to the opening.
    pub year_to_date: Vec<Field>,
    pub inherited: Vec<Inherited>,
    /// A season's amount on each account of `RUN_RATES`, from the opening to `rates_until`.
    pub run_rates: Vec<Field>,
    pub totals: Totals,
    /// What the sources lack, in words, for the coverage report.
    #[serde(default)]
    pub missing: Vec<String>,
    /// The club's top-division history before the opening, if it has played there: the
    /// parachute reads it (format 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_flight: Option<super::turn::TopFlight>,
    /// Who owns the club and what its board will spend (format 4).
    pub owner: OwnerOpening,
}

/// A club's owner as a pack states him: his kind and wealth, and the board's stance on
/// squad cost. His ambition is the board's seeded owner's, set when the books open.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerOpening {
    pub kind: super::owner::OwnerKind,
    pub wealth: Pence,
    /// Squad cost the board will carry, in basis points of football revenue.
    pub stance: u16,
    pub class: Class,
    pub basis: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pack {
    pub format: u32,
    pub id: String,
    pub basis: Basis,
    pub currency: Currency,
    /// The opening instant: balances at the start of this day.
    #[serde(with = "super::date")]
    pub as_of: NaiveDate,
    /// The first day of the financial year the year to date covers.
    #[serde(with = "super::date")]
    pub year_start: NaiveDate,
    /// The last day the run-rates cover: the opening season's end.
    #[serde(with = "super::date")]
    pub rates_until: NaiveDate,
    pub note: String,
    /// Why synthetic clubs may open owing more than they own: the published figure for
    /// their league. Without it negative equity is refused as a sign of a lost figure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deficits: Option<String>,
    /// What each division pays, the parachute and what a move does to income (format 3).
    /// Its history comes from the clubs' `top_flight`.
    pub turn: super::turn::Turn,
    pub clubs: Vec<ClubOpening>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PackError {
    #[error("the pack is format {0}; this build reads format {FORMAT}")]
    Format(u32),
    #[error("{0:?} packs are not accepted until the pack's exchange rates exist")]
    Currency(Currency),
    #[error("the year starts on {year_start}, after the opening on {as_of}")]
    YearStart { year_start: NaiveDate, as_of: NaiveDate },
    #[error("the run-rates end on {0}, before the opening")]
    RatesUntil(NaiveDate),
    #[error("{club}: the run-rate on account {account} is negative")]
    NegativeRate { club: String, account: u16 },
    #[error("club {0} appears twice")]
    DuplicateClub(ClubId),
    #[error("{club}: account {account} is missing; state a zero if there is none")]
    Missing { club: String, account: u16 },
    #[error("{club}: account {account} appears twice for the same party")]
    DuplicateField { club: String, account: u16 },
    #[error("{club}: account {account} does not belong in {section}")]
    WrongSection { club: String, account: u16, section: &'static str },
    #[error("{club}: account {account} is unknown; estimate it and say how")]
    Unknown { club: String, account: u16 },
    #[error("{club}: account {account} is {class} in a synthetic pack")]
    Claimed { club: String, account: u16, class: &'static str },
    #[error("{club}: account {account} has no basis")]
    NoBasis { club: String, account: u16 },
    #[error("{club}: account {account} needs a counterparty")]
    MissingParty { club: String, account: u16 },
    #[error("{club}: no revenue in the year to date")]
    NoRevenue { club: String },
    #[error("{club}: the obligations on account {account} make {inherited}, not the declared {declared}")]
    Control { club: String, account: u16, declared: Pence, inherited: Pence },
    #[error("{club}: {which} come to {computed}, not the declared {declared}")]
    Totals { club: String, which: &'static str, declared: Pence, computed: Pence },
    #[error("{club}: assets less liabilities and equity leave {difference}")]
    Unbalanced { club: String, difference: Pence },
    #[error("{club}: equity of {equity} is negative and not reported")]
    NegativeEquity { club: String, equity: Pence },
    #[error("{club}: obligation {key} names club {other}, which has no matching obligation back")]
    Unmatched { club: String, key: String, other: ClubId },
    #[error("{club}: the owner: {reason}")]
    Owner { club: String, reason: String },
    #[error("the season turn: {0}")]
    Turn(String),
    #[error("the season turn's history belongs on the clubs, not in the turn")]
    TurnHistory,
    #[error("an amount overflowed")]
    Overflow,
}

/// Each figure's natural sign as a ledger debit.
fn debit(account: u16, natural: Pence) -> Pence {
    match chart::lookup(account).map(|a| a.kind) {
        Some(Kind::Asset | Kind::Expense) => natural,
        _ => Pence::new(-natural.pence()),
    }
}

fn kind(account: u16) -> Option<Kind> {
    chart::lookup(account).map(|a| a.kind)
}

/// The receivable or payable account on the other side of an internal obligation.
fn mirror(account: u16) -> Option<u16> {
    match account {
        1100 => Some(2000),
        2000 => Some(1100),
        1110 => Some(2010),
        2010 => Some(1110),
        _ => None,
    }
}

fn add(a: i128, b: Pence) -> i128 {
    a + i128::from(b.pence())
}

fn pence(value: i128) -> Result<Pence, PackError> {
    i64::try_from(value).map(Pence::new).map_err(|_| PackError::Overflow)
}

impl Pack {
    pub fn parse(text: &str) -> Result<Pack, String> {
        serde_json::from_str(text).map_err(|e| format!("the opening pack does not parse: {e}"))
    }

    pub fn club(&self, club: ClubId) -> Option<&ClubOpening> {
        self.clubs.iter().find(|c| c.club == club)
    }

    /// Every check the books rely on, for every club. The first failure is returned.
    pub fn check(&self) -> Result<(), PackError> {
        if self.format != FORMAT {
            return Err(PackError::Format(self.format));
        }
        if self.currency != Currency::Gbp {
            return Err(PackError::Currency(self.currency));
        }
        if self.year_start > self.as_of {
            return Err(PackError::YearStart { year_start: self.year_start, as_of: self.as_of });
        }
        if self.rates_until < self.as_of {
            return Err(PackError::RatesUntil(self.rates_until));
        }
        self.turn.check().map_err(PackError::Turn)?;
        if !self.turn.history.is_empty() {
            return Err(PackError::TurnHistory);
        }
        let mut seen = BTreeSet::new();
        for club in &self.clubs {
            if !seen.insert(club.club) {
                return Err(PackError::DuplicateClub(club.club));
            }
            self.check_club(club)?;
            let owner = &club.owner;
            let reason = if owner.class == Class::Unknown {
                Some("unknown; estimate it and say how".to_string())
            } else if self.basis == Basis::Synthetic && owner.class == Class::Reported {
                Some("reported in a synthetic pack".to_string())
            } else if owner.basis.trim().is_empty() {
                Some("no basis".to_string())
            } else {
                self.owner(club.club, 0).and_then(|c| match c {
                    Command::Owner { owner, .. } => owner.check().err(),
                    _ => None,
                })
            };
            if let Some(reason) = reason {
                return Err(PackError::Owner { club: club.code.clone(), reason });
            }
        }
        self.check_internal()
    }

    fn check_field(&self, club: &ClubOpening, field: &Field) -> Result<(), PackError> {
        let name = || club.code.clone();
        if field.class == Class::Unknown {
            return Err(PackError::Unknown { club: name(), account: field.account });
        }
        if self.basis == Basis::Synthetic && field.class == Class::Reported {
            return Err(PackError::Claimed { club: name(), account: field.account, class: field.class.label() });
        }
        if field.basis.trim().is_empty() {
            return Err(PackError::NoBasis { club: name(), account: field.account });
        }
        Ok(())
    }

    fn check_club(&self, club: &ClubOpening) -> Result<(), PackError> {
        let name = || club.code.clone();
        let section = |fields: &[Field], section: &'static str, fits: &dyn Fn(&chart::Account) -> bool| {
            let mut keys = BTreeSet::new();
            for field in fields {
                let fitting = chart::lookup(field.account).filter(|a| fits(a));
                let Some(account) = fitting else {
                    return Err(PackError::WrongSection { club: name(), account: field.account, section });
                };
                if !keys.insert((field.account, field.party)) {
                    return Err(PackError::DuplicateField { club: name(), account: field.account });
                }
                if account.needs_party && !account.control && field.party.is_none() {
                    return Err(PackError::MissingParty { club: name(), account: field.account });
                }
                self.check_field(club, field)?;
            }
            Ok(())
        };
        let balance_sheet = |a: &chart::Account| matches!(a.kind, Kind::Asset | Kind::Liability | Kind::Equity);
        section(&club.balances, "the balances", &|a| balance_sheet(a) && !a.control)?;
        section(&club.controls, "the control totals", &|a| a.control)?;
        section(&club.year_to_date, "the year to date", &|a| matches!(a.kind, Kind::Revenue | Kind::Expense))?;
        section(&club.run_rates, "the run-rates", &|a| RUN_RATES.contains(&a.code))?;
        if let Some(field) = club.run_rates.iter().find(|f| f.amount.pence() < 0) {
            return Err(PackError::NegativeRate { club: name(), account: field.account });
        }
        let has = |fields: &[Field], account: u16| fields.iter().any(|f| f.account == account);
        for (fields, required) in [
            (&club.balances, &BALANCES[..]),
            (&club.controls, &CONTROLS[..]),
            (&club.year_to_date, &YEAR_TO_DATE[..]),
            (&club.run_rates, &RUN_RATES[..]),
        ] {
            if let Some(&account) = required.iter().find(|&&a| !has(fields, a)) {
                return Err(PackError::Missing { club: name(), account });
            }
        }
        if !club.year_to_date.iter().any(|f| kind(f.account) == Some(Kind::Revenue) && f.amount.is_positive()) {
            return Err(PackError::NoRevenue { club: name() });
        }

        // The obligations make up each declared control total.
        let mut owed: BTreeMap<u16, i128> = BTreeMap::new();
        for item in &club.inherited {
            let natural = match (kind(item.account), item.side) {
                (Some(Kind::Asset), Side::Receivable) | (Some(Kind::Liability), Side::Payable) => item.amount,
                _ => Pence::new(-item.amount.pence()),
            };
            *owed.entry(item.account).or_default() += i128::from(natural.pence());
            if !club.controls.iter().any(|f| f.account == item.account) {
                return Err(PackError::WrongSection { club: name(), account: item.account, section: "the control totals" });
            }
        }
        let mut declared: BTreeMap<u16, i128> = BTreeMap::new();
        for field in &club.controls {
            *declared.entry(field.account).or_default() += i128::from(field.amount.pence());
        }
        for (&account, &total) in &declared {
            let inherited = owed.get(&account).copied().unwrap_or(0);
            if inherited != total {
                return Err(PackError::Control {
                    club: name(),
                    account,
                    declared: pence(total)?,
                    inherited: pence(inherited)?,
                });
            }
        }

        // The declared totals, then the balance between them.
        let mut assets = 0i128;
        let mut liabilities = 0i128;
        let mut equity = 0i128;
        for field in club.balances.iter().chain(&club.controls) {
            match kind(field.account) {
                Some(Kind::Asset) => assets = add(assets, field.amount),
                Some(Kind::Liability) => liabilities = add(liabilities, field.amount),
                Some(Kind::Equity) => equity = add(equity, field.amount),
                _ => {}
            }
        }
        for field in &club.year_to_date {
            match kind(field.account) {
                Some(Kind::Revenue) => equity = add(equity, field.amount),
                _ => equity -= i128::from(field.amount.pence()),
            }
        }
        for (which, declared, computed) in [
            ("assets", club.totals.assets, assets),
            ("liabilities", club.totals.liabilities, liabilities),
            ("equity", club.totals.equity, equity),
        ] {
            if i128::from(declared.pence()) != computed {
                return Err(PackError::Totals { club: name(), which, declared, computed: pence(computed)? });
            }
        }
        let difference = assets - liabilities - equity;
        if difference != 0 {
            return Err(PackError::Unbalanced { club: name(), difference: pence(difference)? });
        }
        let reported_equity = club
            .balances
            .iter()
            .filter(|f| kind(f.account) == Some(Kind::Equity))
            .all(|f| f.class == Class::Reported);
        if equity < 0 && !reported_equity && self.deficits.as_ref().is_none_or(|why| why.trim().is_empty()) {
            return Err(PackError::NegativeEquity { club: name(), equity: pence(equity)? });
        }
        Ok(())
    }

    /// An obligation between two clubs of the pack must appear in both, mirrored: the same
    /// amount and due date, the other side and the other control account.
    fn check_internal(&self) -> Result<(), PackError> {
        for club in &self.clubs {
            for item in &club.inherited {
                let Party::Club(other) = item.party else { continue };
                let matched = self.club(other).is_some_and(|them| {
                    them.inherited.iter().any(|back| {
                        back.party == Party::Club(club.club)
                            && back.amount == item.amount
                            && back.due == item.due
                            && back.side != item.side
                            && Some(back.account) == mirror(item.account)
                    })
                });
                if !matched {
                    return Err(PackError::Unmatched { club: club.code.clone(), key: item.key.clone(), other });
                }
            }
        }
        Ok(())
    }

    /// The command that opens `club`'s books, or `None` if the pack does not cover it.
    /// Check the pack first: a club that fails its checks fails here too.
    pub fn open(&self, club: ClubId) -> Option<Command> {
        let opening = self.club(club)?;
        let mut lines = Vec::new();
        let line = |field: &Field| Line {
            account: field.account,
            amount: debit(field.account, field.amount),
            party: field.party,
            player: None,
        };
        lines.extend(opening.balances.iter().filter(|f| !f.amount.is_zero()).map(line));
        let mut controls: BTreeMap<(u16, Party), i64> = BTreeMap::new();
        for item in &opening.inherited {
            let signed = match item.side {
                Side::Receivable => item.amount.pence(),
                Side::Payable => -item.amount.pence(),
            };
            *controls.entry((item.account, item.party)).or_default() += signed;
        }
        lines.extend(controls.into_iter().filter(|(_, p)| *p != 0).map(|((account, party), pence)| Line {
            account,
            amount: Pence::new(pence),
            party: Some(party),
            player: None,
        }));
        lines.extend(opening.year_to_date.iter().filter(|f| !f.amount.is_zero()).map(line));
        let basis = match self.basis {
            Basis::Synthetic => "synthetic",
            Basis::Mixed => "reported and estimated",
        };
        Some(Command::Open {
            request: Request {
                key: format!("open/{club}"),
                club,
                currency: self.currency,
                effective: self.as_of,
                reason: Reason::Opening,
                memo: format!("opening balances from {} ({basis})", self.id),
                lines,
                reverses: None,
            },
            inherited: opening.inherited.clone(),
        })
    }

    /// The command that sets `club`'s run-rates from the opening to `rates_until`.
    pub fn schedule(&self, club: ClubId) -> Option<Command> {
        let opening = self.club(club)?;
        Some(Command::Schedule {
            schedule: super::books::Schedule {
                club,
                from: self.as_of,
                until: self.rates_until,
                annual: opening.run_rates.iter().map(|f| (f.account, f.amount)).collect(),
                payroll_tax: None,
                sponsors: None,
            },
        })
    }

    /// The command that sets `club`'s owner, with the ambition the world gives him (in
    /// thousandths).
    pub fn owner(&self, club: ClubId, ambition: u16) -> Option<Command> {
        let opening = &self.club(club)?.owner;
        Some(Command::Owner {
            club,
            owner: super::owner::Owner { kind: opening.kind, wealth: opening.wealth, stance: opening.stance, ambition },
        })
    }

    /// The command that sets the season turn's figures, with every club's top-division
    /// history.
    pub fn turn(&self) -> Command {
        let mut turn = self.turn.clone();
        turn.history = self.clubs.iter().filter_map(|c| Some((c.club, c.top_flight?))).collect();
        Command::Turn { turn: Box::new(turn) }
    }

    /// Fields and value by class, for each archetype and the whole pack.
    pub fn coverage(&self) -> Vec<Coverage> {
        let mut out: BTreeMap<String, Coverage> = BTreeMap::new();
        for club in &self.clubs {
            for key in [club.archetype.clone(), "all".to_string()] {
                let row = out.entry(key.clone()).or_insert_with(|| Coverage { cohort: key, ..Coverage::default() });
                row.clubs += 1;
                let fields = club.balances.iter().chain(&club.controls).chain(&club.year_to_date).chain(&club.run_rates);
                for field in fields {
                    let entry = row.classes.entry(field.class).or_default();
                    entry.0 += 1;
                    entry.1 += i128::from(field.amount.pence()).abs();
                }
            }
        }
        let mut rows: Vec<Coverage> = out.into_values().collect();
        rows.sort_by_key(|row| (row.cohort == "all", row.cohort.clone()));
        rows
    }
}

/// Fields and absolute value (pence) by class for one cohort.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Coverage {
    pub cohort: String,
    pub clubs: usize,
    pub classes: BTreeMap<Class, (usize, i128)>,
}

impl fmt::Display for Coverage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fields: usize = self.classes.values().map(|(n, _)| n).sum();
        let value: i128 = self.classes.values().map(|(_, v)| v).sum();
        write!(f, "{:<22} {:>3} clubs {:>5} fields", self.cohort, self.clubs, fields)?;
        for (class, (n, v)) in &self.classes {
            let share = if value == 0 { 0.0 } else { *v as f64 / value as f64 };
            write!(f, "  {} {} ({:.0}% of value)", class.label(), n, share * 100.0)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::books::{Books, Kind as Owed};
    use crate::finance::statements;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn gbp(pounds: i64) -> Pence {
        Pence::new(pounds * 100)
    }

    fn field(account: u16, pounds: i64) -> Field {
        Field { account, amount: gbp(pounds), party: None, class: Class::Simulated, basis: "test".into() }
    }

    fn owed(key: &str, side: Side, account: u16, party: Party, pounds: i64) -> Inherited {
        Inherited {
            key: key.into(),
            side,
            kind: if matches!(account, 1110 | 2010) { Owed::TransferFee } else { Owed::Other },
            account,
            party,
            amount: gbp(pounds),
            due: day(2026, 10, 31),
        }
    }

    /// A small club: £100k cash, £50k owed to it by a debtor, £20k owed in wages and
    /// £30k to another club of the pack, £10k of bank debt, and a year to date of £40k
    /// revenue against £25k wages and £5k amortisation.
    fn club(id: ClubId, code: &str, other: ClubId) -> ClubOpening {
        let mut balances: Vec<Field> = BALANCES.iter().map(|&a| field(a, 0)).collect();
        let set = |balances: &mut Vec<Field>, account: u16, pounds: i64| {
            balances.iter_mut().find(|f| f.account == account).unwrap().amount = gbp(pounds);
        };
        set(&mut balances, 1000, 100_000);
        set(&mut balances, 2100, 10_000);
        balances.iter_mut().find(|f| f.account == 2100).unwrap().party = Some(Party::Lender(1));
        balances.iter_mut().find(|f| f.account == 2110).unwrap().party = Some(Party::Owner(1));
        set(&mut balances, 3000, 50_000);
        // Assets: 100,000 cash and 80,000 owed to it. Liabilities: 10,000 + 20,000 + 30,000.
        // Equity 120,000 = 50,000 capital + 60,000 retained + 10,000 year to date.
        set(&mut balances, 3100, 60_000);
        let mut controls: Vec<Field> = CONTROLS.iter().map(|&a| field(a, 0)).collect();
        let set_control = |controls: &mut Vec<Field>, account: u16, pounds: i64| {
            controls.iter_mut().find(|f| f.account == account).unwrap().amount = gbp(pounds);
        };
        set_control(&mut controls, 1100, 50_000);
        set_control(&mut controls, 1110, 30_000);
        set_control(&mut controls, 2010, 30_000);
        set_control(&mut controls, 2020, 20_000);
        ClubOpening {
            club: id,
            code: code.into(),
            archetype: "test".into(),
            balances,
            controls,
            year_to_date: vec![field(4200, 40_000), field(5100, 25_000), field(5300, 5_000)],
            inherited: vec![
                owed(&format!("{code}/debtors"), Side::Receivable, 1100, Party::External(1), 50_000),
                owed(&format!("{code}/wages"), Side::Payable, 2020, Party::Staff, 20_000),
                owed(&format!("{code}/fee-in"), Side::Receivable, 1110, Party::Club(other), 30_000),
                owed(&format!("{code}/fee-out"), Side::Payable, 2010, Party::Club(other), 30_000),
            ],
            run_rates: RUN_RATES.iter().map(|&a| field(a, 1_000)).collect(),
            totals: Totals { assets: gbp(180_000), liabilities: gbp(60_000), equity: gbp(120_000) },
            missing: vec![],
            top_flight: (id == 1).then_some(crate::finance::turn::TopFlight { last: 2025, run: 2 }),
            owner: OwnerOpening {
                kind: crate::finance::owner::OwnerKind::LocalBusiness,
                wealth: gbp(20_000_000),
                stance: 8_500,
                class: Class::Simulated,
                basis: "test".into(),
            },
        }
    }

    fn pack() -> Pack {
        Pack {
            format: FORMAT,
            id: "test".into(),
            basis: Basis::Synthetic,
            currency: Currency::Gbp,
            as_of: day(2026, 9, 9),
            year_start: day(2026, 7, 1),
            rates_until: day(2027, 6, 30),
            note: "test".into(),
            deficits: None,
            turn: crate::finance::turn::Turn {
                divisions: vec![crate::finance::turn::DivisionMoney { division: 1, central: gbp(1_000), merit: gbp(10), solidarity: gbp(0), local: None }],
                parachute: crate::finance::turn::Parachute { base: gbp(100), shares: vec![55, 45], short: 2, long_run: 2, bands: None },
                moves: vec![],
                history: Default::default(),
                results: vec![],
                placed: Default::default(),
            },
            clubs: vec![club(1, "ONE", 2), club(2, "TWO", 1)],
        }
    }

    #[test]
    fn a_checked_pack_opens_balanced_books_that_reconcile() {
        let pack = pack();
        pack.check().unwrap();
        let mut books = Books::new();
        for club in [1, 2] {
            books.apply(&pack.open(club).unwrap()).unwrap();
            assert!(books.reconcile(club).is_empty());
            let sheet = statements::balance_sheet(books.ledger(), club, crate::finance::ledger::Period::of(pack.as_of)).unwrap();
            assert_eq!(sheet.total_assets, gbp(180_000));
            assert_eq!(sheet.total_liabilities, gbp(60_000));
            assert_eq!(sheet.total_equity, gbp(120_000));
            assert_eq!(sheet.retained_profit, gbp(10_000));
            // The year to date sits in the opening, not in September's result.
            let month = statements::profit_and_loss(books.ledger(), club, crate::finance::ledger::Period::of(pack.as_of)).unwrap();
            assert!(month.profit.is_zero());
        }
        assert_eq!(books.obligations().len(), 8);
        // The season turn takes the clubs' histories once; other figures are refused.
        assert!(books.apply(&pack.turn()).unwrap().changed());
        assert_eq!(books.turn().unwrap().history.keys().copied().collect::<Vec<_>>(), vec![1]);
        assert!(!books.apply(&pack.turn()).unwrap().changed());
        let mut other = pack.clone();
        other.turn.parachute.base = gbp(200);
        assert_eq!(books.apply(&other.turn()), Err(crate::finance::FinanceError::TurnConflict));
        // A retry changes nothing; the same key with other obligations conflicts.
        assert!(!books.apply(&pack.open(1).unwrap()).unwrap().changed());
        let mut changed = pack.open(1).unwrap();
        if let Command::Open { inherited, .. } = &mut changed {
            inherited[0].due = day(2026, 11, 30);
        }
        assert!(matches!(books.apply(&changed), Err(crate::finance::FinanceError::KeyConflict(_))));
        // An inherited payable settles against cash and an inherited receivable can be
        // reduced against equity, leaving the subledger reconciled.
        books
            .apply(&Command::Settle {
                key: "pay/wages".into(),
                obligation: "ONE/wages".into(),
                amount: gbp(20_000),
                date: day(2026, 9, 28),
            })
            .unwrap();
        books
            .apply(&Command::Adjust {
                key: "write-down/debtors".into(),
                obligation: "ONE/debtors".into(),
                amount: gbp(5_000),
                date: day(2026, 9, 30),
                memo: "a debtor that will not pay".into(),
            })
            .unwrap();
        assert!(books.reconcile(1).is_empty());
    }

    #[test]
    fn missing_or_lost_figures_are_refused() {
        let mut missing = pack();
        missing.clubs[0].balances.retain(|f| f.account != 2100);
        assert_eq!(missing.check(), Err(PackError::Missing { club: "ONE".into(), account: 2100 }));

        let mut lost = pack();
        lost.clubs[0].inherited.remove(0);
        assert!(matches!(lost.check(), Err(PackError::Control { account: 1100, .. })));

        let mut dropped = pack();
        dropped.clubs[0].balances.iter_mut().find(|f| f.account == 1000).unwrap().amount = gbp(90_000);
        assert!(matches!(dropped.check(), Err(PackError::Totals { which: "assets", .. })));

        let mut unbalanced = pack();
        let one = &mut unbalanced.clubs[0];
        one.balances.iter_mut().find(|f| f.account == 1000).unwrap().amount = gbp(90_000);
        one.totals.assets = gbp(170_000);
        assert!(matches!(unbalanced.check(), Err(PackError::Unbalanced { .. })));

        let mut unknown = pack();
        unknown.clubs[1].balances[0].class = Class::Unknown;
        assert!(matches!(unknown.check(), Err(PackError::Unknown { .. })));

        let mut claimed = pack();
        claimed.clubs[1].balances[0].class = Class::Reported;
        assert!(matches!(claimed.check(), Err(PackError::Claimed { .. })));

        let mut no_rate = pack();
        no_rate.clubs[0].run_rates.retain(|f| f.account != 4120);
        assert_eq!(no_rate.check(), Err(PackError::Missing { club: "ONE".into(), account: 4120 }));

        let mut no_revenue = pack();
        no_revenue.clubs[0].year_to_date.retain(|f| f.account != 4200);
        assert!(matches!(no_revenue.check(), Err(PackError::NoRevenue { .. })));

        let mut one_sided = pack();
        one_sided.clubs[1].inherited.retain(|i| i.account != 2010);
        one_sided.clubs[1].controls.iter_mut().find(|f| f.account == 2010).unwrap().amount = gbp(0);
        one_sided.clubs[1].totals.liabilities = gbp(30_000);
        one_sided.clubs[1].totals.equity = gbp(150_000);
        one_sided.clubs[1].balances.iter_mut().find(|f| f.account == 3100).unwrap().amount = gbp(90_000);
        one_sided.check_club(&one_sided.clubs[1]).unwrap();
        assert!(matches!(one_sided.check(), Err(PackError::Unmatched { .. })));
    }

    #[test]
    fn negative_equity_needs_a_reported_source() {
        let mut pack = pack();
        let one = &mut pack.clubs[0];
        one.balances.iter_mut().find(|f| f.account == 3100).unwrap().amount = gbp(-130_000);
        one.balances.iter_mut().find(|f| f.account == 2110).unwrap().amount = gbp(190_000);
        one.totals.liabilities = gbp(250_000);
        one.totals.equity = gbp(-70_000);
        assert!(matches!(pack.check(), Err(PackError::NegativeEquity { .. })));
        // Or a published figure that says why, which a blank line is not.
        assert!(Pack { deficits: Some(" ".into()), ..pack.clone() }.check().is_err());
        Pack { deficits: Some("the league's clubs owe more than they own (source)".into()), ..pack.clone() }.check().unwrap();
        pack.basis = Basis::Mixed;
        for field in pack.clubs[0].balances.iter_mut().filter(|f| matches!(f.account, 3000 | 3100)) {
            field.class = Class::Reported;
        }
        pack.check().unwrap();
    }

    #[test]
    fn a_pack_round_trips_as_json() {
        let pack = pack();
        let text = serde_json::to_string_pretty(&pack).unwrap();
        assert_eq!(Pack::parse(&text).unwrap(), pack);
    }
}
