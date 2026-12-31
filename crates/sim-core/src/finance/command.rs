//! The books' commands (finance plan step F2): every change to a club's books is one of
//! these, so the save keeps the accepted commands in order and rebuilds identical books
//! by applying them again. A command that changed nothing (a retry, a repeated close) is
//! not kept.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::books::{Books, Inherited, ObligationId, Raise, Schedule};
use super::ledger::{ClubId, CloseReceipt, Period, Receipt, Request};
use super::money::Pence;
use super::FinanceError;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Command {
    /// Open a club's books with its opening journal and the obligations it inherits.
    Open {
        request: Request,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        inherited: Vec<Inherited>,
    },
    /// Post a journal that touches no control account.
    Post { request: Request },
    /// Raise an obligation and the journal that recognises it.
    Raise { raise: Raise },
    /// Move cash against the obligation with key `obligation`.
    Settle {
        key: String,
        obligation: String,
        amount: Pence,
        #[serde(with = "super::date")]
        date: NaiveDate,
    },
    /// Reduce what is owed on the obligation with key `obligation` without cash moving.
    Adjust {
        key: String,
        obligation: String,
        amount: Pence,
        #[serde(with = "super::date")]
        date: NaiveDate,
        memo: String,
    },
    /// Close a club's open period once its subledger reconciles.
    Close { club: ClubId, period: Period },
    /// Set a club's run-rates for a stretch of days (finance model 2).
    Schedule { schedule: Schedule },
    /// Set the season turn's figures for every club (finance model 3).
    Turn { turn: Box<super::turn::Turn> },
    /// Hold money for a deal not yet done, or replace the hold with the same key (F6).
    Reserve { reservation: super::forecast::Reservation },
    /// Release a hold.
    Release { key: String },
    /// Set a club's owner (finance model 4).
    Owner { club: ClubId, owner: super::owner::Owner },
    /// Keep a board's ruling on a wage (F7, `super::approval`).
    Rule { ruling: super::approval::Ruling },
    /// Enter a registration the club's balances already carry (F7).
    Register { registration: super::register::Registration },
    /// Settle a transfer on both clubs' books at once.
    Deal { deal: Box<super::deal::Deal> },
    /// Raise a loan fee or wage share on both clubs' books at once.
    Loan { loan: super::deal::LoanLeg },
    /// A player signs for a club from the day after his contract ends (`super::agreed`).
    Agree { agreed: super::agreed::Agreed },
    /// Lend a player for the rest of a season (`super::lend`).
    Lend { loan: Box<super::lend::Loan> },
    /// A player on loan goes back to his own club.
    HandBack {
        person: u64,
        #[serde(with = "super::date")]
        date: NaiveDate,
    },
    /// Pay both sides of an instalment, sell-on or loan charge.
    SettleLeg {
        leg: String,
        #[serde(with = "super::date")]
        date: NaiveDate,
    },
    /// Post a club's registration amortisation up to the start of `to`.
    Amortise {
        club: ClubId,
        #[serde(with = "super::date")]
        to: NaiveDate,
    },
    /// Spread a registration's value over a longer contract.
    Extend {
        asset: String,
        #[serde(with = "super::date")]
        date: NaiveDate,
        #[serde(rename = "contractEnd", with = "super::date")]
        contract_end: NaiveDate,
    },
    /// Let a registered player go for nothing.
    FreeRelease {
        asset: String,
        #[serde(with = "super::date")]
        date: NaiveDate,
    },
    /// Keep what a league's cost test found (F8, `super::regulator`).
    File { filing: Box<super::regulator::Filing> },
    /// Notify an order made on a filing.
    Order { order: super::regulator::Order },
    /// Challenge the order with this key.
    Challenge {
        order: String,
        #[serde(with = "super::date")]
        date: NaiveDate,
    },
    /// Decide a challenge, or change an earlier outcome.
    Decide {
        order: String,
        #[serde(with = "super::date")]
        date: NaiveDate,
        decision: super::regulator::Decision,
    },
    /// A club goes into administration (F11, `super::administration`).
    Administration {
        club: ClubId,
        #[serde(with = "super::date")]
        date: NaiveDate,
    },
    /// Its prospective buyer lends it money.
    Bridge {
        club: ClubId,
        #[serde(with = "super::date")]
        date: NaiveDate,
        amount: Pence,
    },
    /// He buys it, and is its owner from here.
    Takeover { club: ClubId, sale: Box<super::administration::Sale> },
    /// A step in the sale of a club by its owner (`super::takeover`).
    Ownership {
        club: ClubId,
        #[serde(with = "super::date")]
        date: NaiveDate,
        step: super::takeover::Step,
    },
    /// Write off what is owed on the obligation with key `obligation`.
    WriteOff {
        key: String,
        obligation: String,
        amount: Pence,
        #[serde(with = "super::date")]
        date: NaiveDate,
    },
    /// Set a club's ticket prices for a season (`super::tickets`).
    Prices { policy: super::tickets::Policy },
    /// Put money into a club's training ground and academy (`super::works`).
    Works { works: super::works::Works },
    /// Order a stand out of what a club has put by for its ground (`super::works`).
    Stand { stand: super::works::Stand },
    /// From `date`, `academy` thousandths of what its board gives the two go to the academy.
    Lean {
        club: ClubId,
        #[serde(with = "super::date")]
        date: NaiveDate,
        academy: u16,
    },
}

impl Command {
    /// The club the command names directly (a settlement or adjustment takes its club from
    /// the obligation).
    pub fn club(&self) -> Option<ClubId> {
        match self {
            Command::Open { request, .. } | Command::Post { request } => Some(request.club),
            Command::Raise { raise } => Some(raise.club),
            Command::Close { club, .. } => Some(*club),
            Command::Schedule { schedule } => Some(schedule.club),
            Command::Reserve { reservation } => Some(reservation.club),
            Command::Rule { ruling } => Some(ruling.club),
            Command::Owner { club, .. } | Command::Amortise { club, .. } => Some(*club),
            Command::Administration { club, .. } | Command::Bridge { club, .. } | Command::Takeover { club, .. } | Command::Ownership { club, .. } => Some(*club),
            Command::Register { registration } => Some(registration.club),
            Command::File { filing } => Some(filing.club),
            Command::Order { order } => Some(order.club),
            Command::Agree { agreed } => Some(agreed.from),
            Command::Prices { policy } => Some(policy.club),
            Command::Works { works } => Some(works.club),
            Command::Stand { stand } => Some(stand.club),
            Command::Lean { club, .. } => Some(*club),
            Command::Deal { .. }
            | Command::Loan { .. }
            | Command::Lend { .. }
            | Command::HandBack { .. }
            | Command::SettleLeg { .. }
            | Command::Extend { .. }
            | Command::FreeRelease { .. }
            | Command::Challenge { .. }
            | Command::Decide { .. }
            | Command::WriteOff { .. }
            | Command::Settle { .. } | Command::Adjust { .. } | Command::Turn { .. } | Command::Release { .. } => None,
        }
    }

    /// Every club the command posts to by name: both sides of a deal or a loan, and the
    /// clubs its sell-ons or his training would pay.
    pub fn clubs(&self) -> Vec<ClubId> {
        match self {
            Command::Deal { deal } => {
                [deal.buyer, deal.seller].into_iter().chain(deal.sell_ons.iter().map(|s| s.beneficiary))
                    .chain(deal.training.iter().map(|t| t.club).filter(|&club| !super::deal::abroad(club))).collect()
            }
            Command::Loan { loan } => vec![loan.parent, loan.borrower],
            Command::Lend { loan } => vec![loan.parent, loan.borrower],
            Command::Agree { agreed } => [agreed.from, agreed.to].into_iter().filter(|&club| !super::deal::abroad(club)).collect(),
            _ => self.club().into_iter().collect(),
        }
    }

    /// The latest day the command speaks about: a journal's effective date, an
    /// obligation's due date, or the last day of the period it closes.
    pub fn latest_day(&self) -> NaiveDate {
        match self {
            Command::Open { request, .. } | Command::Post { request } => request.effective,
            Command::Raise { raise } => raise.effective,
            Command::Settle { date, .. } | Command::Adjust { date, .. } => *date,
            Command::Close { period, .. } => period.last_day(),
            Command::Schedule { schedule } => schedule.from,
            Command::Rule { ruling } => ruling.date,
            Command::Register { registration } => registration.from,
            Command::File { filing } => filing.assessed,
            Command::Order { order } => order.notified,
            Command::Challenge { date, .. } | Command::Decide { date, .. } => *date,
            Command::Administration { date, .. } | Command::Bridge { date, .. } | Command::WriteOff { date, .. } | Command::Ownership { date, .. } => *date,
            Command::Takeover { sale, .. } => sale.date,
            Command::Deal { deal } => deal.registered,
            Command::Loan { loan } => loan.date,
            Command::Lend { loan } => loan.from,
            Command::Agree { agreed } => agreed.date,
            Command::HandBack { date, .. } | Command::SettleLeg { date, .. } | Command::Extend { date, .. } | Command::FreeRelease { date, .. } => *date,
            // The last day charged.
            Command::Amortise { to, .. } => to.pred_opt().unwrap_or(*to),
            Command::Turn { .. } | Command::Reserve { .. } | Command::Release { .. } | Command::Owner { .. } => NaiveDate::MIN,
            Command::Prices { .. } => NaiveDate::MIN,
            Command::Works { works } => works.date,
            Command::Stand { stand } => stand.date,
            Command::Lean { date, .. } => *date,
        }
    }
}

/// What a command did.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Posted(Receipt),
    Raised { obligation: ObligationId, receipt: Receipt },
    Closed(CloseReceipt),
    Scheduled { repeat: bool },
}

impl Outcome {
    /// Whether the books changed: a retry or a repeated close leaves them as they were.
    pub fn changed(&self) -> bool {
        match self {
            Outcome::Posted(receipt) | Outcome::Raised { receipt, .. } => !receipt.retry,
            Outcome::Closed(receipt) => !receipt.repeat,
            Outcome::Scheduled { repeat } => !repeat,
        }
    }
}

impl Books {
    /// Apply one command. The books are unchanged on an error, and a command that changed
    /// them joins the log (`Books::log`).
    pub fn apply(&mut self, command: &Command) -> Result<Outcome, FinanceError> {
        let outcome = self.perform(command)?;
        if outcome.changed() {
            self.record(command.clone());
        }
        Ok(outcome)
    }

    fn perform(&mut self, command: &Command) -> Result<Outcome, FinanceError> {
        let outcome = match command {
            Command::Open { request, inherited } => Outcome::Posted(self.open_with(request.clone(), inherited)?),
            Command::Post { request } => Outcome::Posted(self.post(request.clone())?),
            Command::Raise { raise } => {
                let retry = self.obligation_by_key(&raise.key).is_some();
                let obligation = self.raise(raise.clone())?;
                let raised = self.obligation(obligation).expect("just raised").raised;
                let journal = self.ledger().journal(raised).expect("an obligation's journal exists");
                let receipt = Receipt { journal: raised, period: journal.period, adjustment: journal.adjustment, retry };
                Outcome::Raised { obligation, receipt }
            }
            Command::Settle { key, obligation, amount, date } => {
                self.refuse_leg(obligation)?;
                let id = self.obligation_id(obligation)?;
                Outcome::Posted(self.settle(key, id, *amount, *date)?)
            }
            Command::Adjust { key, obligation, amount, date, memo } => {
                self.refuse_leg(obligation)?;
                let id = self.obligation_id(obligation)?;
                Outcome::Posted(self.adjust(key, id, *amount, *date, memo)?)
            }
            Command::Close { club, period } => Outcome::Closed(self.close(*club, *period)?),
            Command::Schedule { schedule } => Outcome::Scheduled { repeat: !self.schedule(schedule.clone())? },
            Command::Turn { turn } => Outcome::Scheduled { repeat: !self.set_turn((**turn).clone())? },
            Command::Reserve { reservation } => Outcome::Scheduled { repeat: !self.reserve(reservation.clone())? },
            Command::Owner { club, owner } => Outcome::Scheduled { repeat: !self.set_owner(*club, *owner)? },
            Command::Rule { ruling } => Outcome::Scheduled { repeat: !self.rule(ruling.clone())? },
            Command::Release { key } => {
                self.release(key)?;
                Outcome::Scheduled { repeat: false }
            }
            Command::Register { registration } => Outcome::Scheduled { repeat: !self.register(registration)? },
            Command::Deal { deal } => Outcome::Scheduled { repeat: !self.transfer(deal)? },
            Command::Loan { loan } => Outcome::Scheduled { repeat: !self.loan(loan)? },
            Command::Lend { loan } => Outcome::Scheduled { repeat: !self.lend(loan)? },
            Command::HandBack { person, date } => Outcome::Scheduled { repeat: !self.hand_back(*person, *date)? },
            Command::SettleLeg { leg, date } => Outcome::Scheduled { repeat: !self.settle_leg(leg, *date)? },
            Command::Amortise { club, to } => Outcome::Scheduled { repeat: !self.amortise(*club, *to)? },
            Command::Extend { asset, date, contract_end } => {
                Outcome::Scheduled { repeat: !self.extend(asset, *date, *contract_end)? }
            }
            Command::FreeRelease { asset, date } => Outcome::Scheduled { repeat: !self.free_release(asset, *date)? },
            Command::File { filing } => Outcome::Scheduled { repeat: !self.file(filing)? },
            Command::Order { order } => Outcome::Scheduled { repeat: !self.order(order)? },
            Command::Challenge { order, date } => Outcome::Scheduled { repeat: !self.challenge(order, *date)? },
            Command::Decide { order, date, decision } => Outcome::Scheduled { repeat: !self.decide(order, *date, *decision)? },
            Command::Administration { club, date } => Outcome::Scheduled { repeat: !self.enter_administration(*club, *date)? },
            Command::Bridge { club, date, amount } => Outcome::Posted(self.bridge(*club, *date, *amount)?),
            Command::Takeover { club, sale } => Outcome::Scheduled { repeat: !self.take_over(*club, sale)? },
            Command::Agree { agreed } => Outcome::Scheduled { repeat: !self.agree(agreed)? },
            Command::Ownership { club, date, step } => Outcome::Scheduled { repeat: !self.ownership(*club, *date, step)? },
            Command::WriteOff { key, obligation, amount, date } => {
                self.refuse_leg(obligation)?;
                let id = self.obligation_id(obligation)?;
                Outcome::Posted(self.write_off(key, id, *amount, *date)?)
            }
            Command::Prices { policy } => Outcome::Scheduled { repeat: !self.set_prices(*policy)? },
            Command::Works { works } => Outcome::Posted(self.build(*works)?),
            Command::Stand { stand } => Outcome::Scheduled { repeat: !self.raise_stand(*stand)? },
            Command::Lean { club, date, academy } => Outcome::Scheduled { repeat: !self.lean(*club, *date, *academy)? },
        };
        Ok(outcome)
    }

    /// Rebuild books from their log. Every command must apply and change them, as it did
    /// when it was accepted.
    pub fn replay<'a>(commands: impl IntoIterator<Item = &'a Command>) -> Result<Books, FinanceError> {
        Self::replay_owned(commands.into_iter().cloned().collect())
    }

    /// `replay`, keeping the commands as the log instead of copying them.
    pub fn replay_owned(commands: Vec<Command>) -> Result<Books, FinanceError> {
        let mut books = Books::new();
        books.reserve_log(commands.len());
        for (seq, command) in commands.into_iter().enumerate() {
            if !books.perform(&command)?.changed() {
                return Err(FinanceError::ReplayUnchanged(seq));
            }
            books.record(command);
        }
        Ok(books)
    }

    fn obligation_id(&self, key: &str) -> Result<ObligationId, FinanceError> {
        self.obligation_by_key(key).map(|o| o.id).ok_or_else(|| FinanceError::UnknownKey(key.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::fixture::{self, Branch};

    #[test]
    fn the_log_replays_to_the_same_books_and_round_trips_as_json() {
        for branch in [Branch::Main, Branch::Correction] {
            let run = fixture::run(branch).unwrap();
            let log = run.books.log();
            // The repeated July close changed nothing, so it is not kept.
            assert_eq!(log.len(), fixture::commands(branch, fixture::CLUB).len() - 1);
            let text = serde_json::to_string(log).unwrap();
            let back: Vec<Command> = serde_json::from_str(&text).unwrap();
            assert_eq!(&back, log);
            let replayed = Books::replay(&back).unwrap();
            assert_eq!(replayed.ledger().journals(), run.books.ledger().journals());
            assert_eq!(replayed.obligations(), run.books.obligations());
            assert_eq!(replayed.ledger().closes(fixture::CLUB), run.books.ledger().closes(fixture::CLUB));
            assert_eq!(replayed.log(), log);
        }
    }

    #[test]
    fn a_retry_is_not_logged_and_a_log_with_one_is_refused() {
        let commands = fixture::commands(Branch::Main, fixture::CLUB);
        let mut books = Books::new();
        for command in &commands[..3] {
            books.apply(command).unwrap();
        }
        let before = books.log().len();
        assert!(!books.apply(&commands[2]).unwrap().changed());
        assert_eq!(books.log().len(), before);
        let doubled = [commands[0].clone(), commands[1].clone(), commands[1].clone()];
        assert_eq!(Books::replay(&doubled).unwrap_err(), FinanceError::ReplayUnchanged(2));
    }

    #[test]
    fn a_failed_command_leaves_the_books_and_log_alone() {
        let commands = fixture::commands(Branch::Main, fixture::CLUB);
        let mut books = Books::new();
        for command in &commands[..4] {
            books.apply(command).unwrap();
        }
        let (journals, log) = (books.ledger().journals().len(), books.log().len());
        // More than the £20,000 still owed on July's wages.
        let over = Command::Settle {
            key: "payroll/2026-07/pay/x".into(),
            obligation: "payroll/2026-07".into(),
            amount: Pence::new(2_000_001),
            date: NaiveDate::from_ymd_opt(2026, 7, 29).unwrap(),
        };
        assert!(matches!(books.apply(&over), Err(FinanceError::OverSettlement { .. })));
        assert_eq!((books.ledger().journals().len(), books.log().len()), (journals, log));
    }
}
