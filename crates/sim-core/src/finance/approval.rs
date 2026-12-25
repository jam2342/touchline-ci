//! What a board said about a wage (finance plan step F7). Under the spending rule every
//! renewal and signing asks the board first; it keeps a ruling for each one it refused,
//! cut or let through only because the club was short of a side. A plain yes is not kept:
//! the contract is its record.
//!
//! A deal passes one of three ways, tried in this order:
//!
//! 1. It adds nothing to the wage bill.
//! 2. It replaces what the club has shed: the bill stays within `REPLACEMENT_PERCENT` of
//!    the bill a year before. A club over its budget can still replace players this way,
//!    on a bill that falls.
//! 3. It is new money: within the board's wage budget (spec 07 §5.14), and the club's cash
//!    stays at or above the floor every day with every live hold (`super::forecast`).
//!
//! The arithmetic is here; `world::approve` reads the club's figures.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::ledger::ClubId;
use super::money::Pence;

/// Without room in its budget a club may still run a wage bill this share of the one it
/// ran a year before (*prior*: a board over its line cuts about a tenth a year).
pub const REPLACEMENT_PERCENT: i128 = 90;

/// The deal the board ruled on.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Deal {
    /// A new contract for one of the club's players.
    Renewal,
    /// A free agent.
    Signing,
    /// A player from outside the league.
    Recruit,
    /// A player bought from another club, with the fee.
    Purchase,
    /// An academy boy's first contract.
    Graduate,
    /// The manager's own offer, looked at again on the day the player answers.
    Offer,
}

impl Deal {
    pub fn label(self) -> &'static str {
        match self {
            Deal::Renewal => "renewal",
            Deal::Signing => "signing",
            Deal::Recruit => "outside recruit",
            Deal::Purchase => "purchase",
            Deal::Graduate => "academy contract",
            Deal::Offer => "manager's offer",
        }
    }
}

/// Why the board would not pay a wage.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Because {
    /// It is past the wage budget, which has `room` a week left.
    Budget { room: Pence },
    /// The club's cash would end `date` below the floor by `gap`.
    Cash {
        #[serde(with = "super::date")]
        date: NaiveDate,
        gap: Pence,
    },
    /// The club has bills it has not paid, and the wage is past what its income carries
    /// while it clears them (F9).
    Arrears { owed: Pence },
    /// A purchase past the year's squad budget, which has `room` left for its wage with tax
    /// and its fee a year.
    Squad { room: Pence },
    /// Its league would refuse to register the player: the club's cost allowance would be
    /// `short_by` over (F8).
    #[serde(rename_all = "camelCase")]
    League { short_by: Pence },
    /// An order of its league bars it from registering new players until `until`.
    Banned {
        #[serde(with = "super::date")]
        until: NaiveDate,
    },
    /// It owes wages, their tax or transfer instalments past their day, and its league
    /// registers nobody for it until it has paid them (F11).
    Embargo { owed: Pence },
    /// It is in administration.
    Administration,
    /// An order of its league lets it pay no fee for a player until `until`.
    #[serde(rename_all = "camelCase")]
    NoFees {
        #[serde(with = "super::date")]
        until: NaiveDate,
    },
    /// An order of its league lets it raise no contract until `until`.
    Frozen {
        #[serde(with = "super::date")]
        until: NaiveDate,
    },
}

impl std::fmt::Display for Because {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Because::Budget { room } => write!(f, "the wage budget has {room} a week left"),
            Because::Arrears { owed } => write!(f, "the club is behind with {owed} of its bills"),
            Because::Squad { room } => write!(f, "the squad budget has {room} a year left for wages and fees"),
            Because::League { short_by } => {
                write!(f, "the league would refuse the registration, {short_by} past the club's squad-cost allowance")
            }
            Because::Banned { until } => write!(f, "the league has barred the club from signings until {until}"),
            Because::Embargo { owed } => {
                write!(f, "the league registers nobody for the club until it pays the {owed} it owes for wages, tax and transfers")
            }
            Because::Administration => write!(f, "the club is in administration"),
            Because::NoFees { until } => write!(f, "the league lets the club pay no fee for a player until {until}"),
            Because::Frozen { until } => write!(f, "the league lets the club raise no contract until {until}"),
            Because::Cash { date, gap } => write!(f, "cash would be {gap} below the board's floor on {date}"),
        }
    }
}

/// What the board did about it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Answer {
    Refused,
    /// It would go only this far, a week.
    Cut { to: Pence },
    /// The club was short of a side, so it paid.
    Emergency,
}

/// One ruling the board keeps.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Ruling {
    /// One ruling a key: a repeat changes nothing.
    pub key: String,
    pub club: ClubId,
    #[serde(with = "super::date")]
    pub date: NaiveDate,
    pub deal: Deal,
    pub player: u64,
    /// The wage it replaces, a week: none for a signing.
    pub was: Pence,
    pub asked: Pence,
    pub because: Because,
    pub answer: Answer,
}

/// A club's wage room as its board sees it: weekly wages in pence, before tax.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Room {
    /// The bill now.
    pub bill: i128,
    /// What it may run to by replacing what it has shed.
    pub replaced_to: i128,
    /// New money the wage budget has left.
    pub budget: i128,
}

/// How a wage would be paid for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Nothing,
    Replacement,
    /// Within what the club's income carries, with bills still to clear (F9).
    Means,
    /// New money, if the cash is there too.
    Budget,
}

impl Room {
    /// `bill` now against `before`, the bill a year ago, and `budget` of new money.
    pub fn new(bill: i128, before: i128, budget: i128) -> Self {
        Self { bill, replaced_to: before * REPLACEMENT_PERCENT / 100, budget: budget.max(0) }
    }

    /// Where `extra` a week more would come from, or the most the board would add.
    pub fn source(&self, extra: i128) -> Result<Source, i128> {
        if extra <= 0 {
            Ok(Source::Nothing)
        } else if self.bill + extra <= self.replaced_to {
            Ok(Source::Replacement)
        } else if extra <= self.budget {
            Ok(Source::Budget)
        } else {
            Err(self.budget.max(self.replaced_to - self.bill).max(0))
        }
    }

    /// Take a deal the board approved.
    pub fn take(&mut self, extra: i128, source: Source) {
        self.bill += extra;
        if source == Source::Budget {
            self.budget -= extra;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wage_is_free_then_a_replacement_then_new_money() {
        // £100k a week now, £120k a year ago (so £108k by replacement), £20k of budget.
        let mut room = Room::new(100_000, 120_000, 20_000);
        assert_eq!(room.source(0), Ok(Source::Nothing));
        assert_eq!(room.source(-5_000), Ok(Source::Nothing));
        assert_eq!(room.source(8_000), Ok(Source::Replacement));
        assert_eq!(room.source(8_001), Ok(Source::Budget));
        assert_eq!(room.source(20_000), Ok(Source::Budget));
        assert_eq!(room.source(20_001), Err(20_000));
        room.take(8_000, Source::Replacement);
        assert_eq!((room.bill, room.budget), (108_000, 20_000));
        room.take(15_000, Source::Budget);
        assert_eq!((room.bill, room.budget), (123_000, 5_000));
        assert_eq!(room.source(5_001), Err(5_000));
    }

    #[test]
    fn a_club_over_its_line_can_only_replace_what_it_sheds() {
        // No budget, and nobody has left: nothing more.
        let room = Room::new(100_000, 100_000, -40_000);
        assert_eq!(room.source(1), Err(0));
        assert_eq!(room.source(0), Ok(Source::Nothing));
        // A £25k earner has gone: £15k of it can be spent again.
        let room = Room::new(75_000, 100_000, 0);
        assert_eq!(room.source(15_000), Ok(Source::Replacement));
        assert_eq!(room.source(15_001), Err(15_000));
    }

    #[test]
    fn rulings_round_trip() {
        let ruling = Ruling {
            key: "approve/renewal/7/2026-09-14".into(),
            club: 1,
            date: NaiveDate::from_ymd_opt(2026, 9, 14).unwrap(),
            deal: Deal::Renewal,
            player: 7,
            was: Pence::new(100),
            asked: Pence::new(200),
            because: Because::Cash { date: NaiveDate::from_ymd_opt(2027, 1, 28).unwrap(), gap: Pence::new(5) },
            answer: Answer::Cut { to: Pence::new(150) },
        };
        let text = serde_json::to_string(&ruling).unwrap();
        assert_eq!(serde_json::from_str::<Ruling>(&text).unwrap(), ruling);
    }
}
