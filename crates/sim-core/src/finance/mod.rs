//! Finance, step F1 of the [finance plan](../../../../planning/m5-finance-plan.md): checked
//! money, the chart of accounts, balanced journals, obligations and month close, with the
//! three statements derived from them. Pure: nothing here touches the world or the save
//! yet, and it is league-neutral from the start (a currency and party on every line, a
//! period per club, nothing that assumes English dates).

pub mod administration;
pub mod agreed;
pub mod approval;
pub mod books;
pub mod chart;
pub mod command;
pub mod deal;
pub mod lend;
pub mod fixture;
pub mod forecast;
pub mod ledger;
pub mod money;
pub mod owner;
pub mod pack;
pub mod register;
pub mod regulator;
pub mod rules;
pub mod shortfall;
pub mod sponsors;
pub mod statements;
pub mod takeover;
pub mod tickets;
pub mod turn;
pub mod works;

/// Dates on a persisted command, as ISO days (`2026-07-31`).
pub(crate) mod date {
    use chrono::NaiveDate;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(date: &NaiveDate, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&date.format("%Y-%m-%d").to_string())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<NaiveDate, D::Error> {
        let text = String::deserialize(d)?;
        NaiveDate::parse_from_str(&text, "%Y-%m-%d").map_err(D::Error::custom)
    }
}

use books::ObligationId;
use ledger::{ClubId, Currency, JournalId, Period};
use money::Pence;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FinanceError {
    #[error("an amount overflowed")]
    Overflow,
    #[error("a split needs at least one positive weight")]
    EmptySplit,
    #[error("a journal needs a source key")]
    MissingKey,
    #[error("{0:?} is not accepted until the pack's exchange rates exist")]
    Currency(Currency),
    #[error("a journal needs at least two lines")]
    TooFewLines,
    #[error("account {0} is not in the chart")]
    UnknownAccount(u16),
    #[error("a line on account {0} has no amount")]
    ZeroLine(u16),
    #[error("a line on account {0} needs a counterparty")]
    MissingParty(u16),
    #[error("the journal is out of balance by {0} pence")]
    Unbalanced(i128),
    #[error("the source key {0} was already used with different terms")]
    KeyConflict(String),
    #[error("no obligation has the key {0}")]
    UnknownKey(String),
    #[error("the season turn names no money for division {0}")]
    NoDivision(u8),
    #[error("the season turn has no move from division {0} to {1}")]
    NoMove(u8, u8),
    #[error("reservation {0} is not valid: {1}")]
    BadReservation(String, String),
    #[error("club {0}'s owner is not valid: {1}")]
    BadOwner(ClubId, String),
    #[error("club {0}'s administration: {1}")]
    BadAdministration(ClubId, String),
    #[error("the sale of club {0}: {1}")]
    BadSale(ClubId, String),
    #[error("no reservation has the key {0}")]
    NoReservation(String),
    #[error("the season turn is already set, with other figures")]
    TurnConflict,
    #[error("the season turn is inconsistent: {0}")]
    BadTurn(String),
    #[error("the sponsors do not fit their season: {0}")]
    BadSponsors(String),
    #[error("club {0} has no open books")]
    NotOpen(ClubId),
    #[error("club {0}'s books are already open")]
    AlreadyOpen(ClubId),
    #[error("only an opening journal can open the books")]
    NotOpening,
    #[error("opening balances are posted once, with open")]
    OpeningTwice,
    #[error("{date} is before the books opened on {opened}")]
    BeforeOpening { date: chrono::NaiveDate, opened: chrono::NaiveDate },
    #[error("journal {0:?} does not exist")]
    UnknownJournal(JournalId),
    #[error("a correction must stay within the club of journal {0:?}")]
    ReversalAcrossClubs(JournalId),
    #[error("the correction to account {account} reverses more of journal {journal:?} than remains")]
    OverReversal { journal: JournalId, account: u16 },
    #[error("asked to close {asked}, but the open period is {open}")]
    CloseOutOfOrder { asked: Period, open: Period },
    #[error("account {0} belongs to the obligation subledger")]
    ControlAccount(u16),
    #[error("account {0} is not a payable or receivable")]
    NotControl(u16),
    #[error("{0} is not a positive amount")]
    NotPositive(Pence),
    #[error("obligation {0:?} does not exist")]
    UnknownObligation(ObligationId),
    #[error("obligation {obligation:?} has only {outstanding} outstanding")]
    OverSettlement { obligation: ObligationId, outstanding: Pence },
    #[error("obligation {0:?} cannot move before it was raised")]
    BeforeRaised(ObligationId),
    #[error("obligation {0:?} is owed to the club, not by it")]
    NotPayable(ObligationId),
    #[error("{0} control balances do not match their obligations")]
    Unreconciled(usize),
    #[error("club {0}'s schedule overlaps another or ends before it starts")]
    ScheduleOverlap(ClubId),
    #[error("account {0} is not a revenue or expense account")]
    NotRevenueOrExpense(u16),
    #[error("deal {0} is not valid: {1}")]
    BadDeal(String, String),
    #[error("order {0} is not valid: {1}")]
    BadOrder(String, String),
    #[error("registration {0} is not valid: {1}")]
    BadRegistration(String, String),
    #[error("{0} is one side of a two-club payment; settle both together")]
    Paired(String),
    #[error("club {0}'s ticket prices are not between half and twice the opening ones")]
    BadPrices(ClubId),
    #[error("club {0} can put none to all of the money into its academy")]
    BadShare(ClubId),
    #[error("club {0} has not put enough by for that stand")]
    NotPutBy(ClubId),
    #[error("saved finance command {0} changed nothing when applied again")]
    ReplayUnchanged(usize),
}
