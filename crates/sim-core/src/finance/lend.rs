//! A player lent for the rest of a season (market plan step T4). His parent club keeps his
//! registration and his contract; the borrower pays a part of his wage straight into his
//! pay packet and perhaps a fee. The payroll reads both clubs' parts from here, so his
//! wage is expensed once between them.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::FinanceError;
use super::books::Books;
use super::deal::{Charge, Instalment, LoanLeg, abroad};
use super::ledger::ClubId;
use super::money::Pence;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loan {
    pub key: String,
    pub parent: ClubId,
    pub borrower: ClubId,
    pub person: u64,
    #[serde(with = "super::date")]
    pub from: NaiveDate,
    /// The day he is due back at his own club.
    #[serde(with = "super::date")]
    pub back: NaiveDate,
    /// What the borrower pays of his wage, and all of it, a week.
    pub weekly: Pence,
    pub wage: Pence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fee: Option<Instalment>,
}

/// A loan and the day it ended, if it has.
#[derive(Clone, Debug)]
pub struct Lent {
    pub loan: Loan,
    pub ended: Option<NaiveDate>,
}

impl Books {
    /// Lend a player: the fee, if any, is raised on both clubs' books. The same loan again
    /// changes nothing.
    pub fn lend(&mut self, loan: &Loan) -> Result<bool, FinanceError> {
        let held = self.transfers.lent.get(&loan.person).and_then(|all| all.last());
        if let Some(held) = held {
            if held.loan.key == loan.key {
                return if held.loan == *loan { Ok(false) } else { Err(FinanceError::KeyConflict(loan.key.clone())) };
            }
            if held.ended.is_none_or(|ended| loan.from < ended) {
                return Err(FinanceError::BadDeal(loan.key.clone(), "he is out on loan already".into()));
            }
        }
        let refuse = |why: &str| Err(FinanceError::BadDeal(loan.key.clone(), why.into()));
        if loan.key.is_empty() {
            return Err(FinanceError::MissingKey);
        }
        if loan.parent == loan.borrower {
            return refuse("a club cannot borrow from itself");
        }
        if abroad(loan.parent) || abroad(loan.borrower) {
            return refuse("a loan abroad is not modelled");
        }
        if loan.back <= loan.from {
            return refuse("the loan ends before it starts");
        }
        if !loan.weekly.is_positive() || loan.weekly > loan.wage {
            return refuse("the borrower pays some of his wage, and no more than all of it");
        }
        if self.held_asset(loan.person).is_some_and(|asset| asset.club != loan.parent) {
            return refuse("another club holds his registration");
        }
        if let Some(fee) = loan.fee {
            self.loan(&LoanLeg {
                key: format!("{}/fee", loan.key),
                parent: loan.parent,
                borrower: loan.borrower,
                person: loan.person,
                charge: Charge::Fee,
                amount: fee.amount,
                date: loan.from,
                due: fee.date,
            })?;
        }
        self.transfers.lent.entry(loan.person).or_default().push(Lent { loan: loan.clone(), ended: None });
        Ok(true)
    }

    /// He goes back to his own club on `date`, when the loan runs out or before.
    pub fn hand_back(&mut self, person: u64, date: NaiveDate) -> Result<bool, FinanceError> {
        let unknown = || FinanceError::UnknownKey(format!("loan of player {person}"));
        let lent = self.transfers.lent.get_mut(&person).and_then(|all| all.last_mut()).ok_or_else(unknown)?;
        if let Some(ended) = lent.ended {
            return if ended == date { Ok(false) } else { Err(unknown()) };
        }
        if date <= lent.loan.from || date > lent.loan.back {
            return Err(FinanceError::BadDeal(lent.loan.key.clone(), "he goes back during the loan or when it ends".into()));
        }
        lent.ended = Some(date);
        Ok(true)
    }

    /// The loan `person` is out on during `day`.
    pub fn lent_on(&self, person: u64, day: NaiveDate) -> Option<&Loan> {
        self.loans_of(person).iter().rev()
            .find(|lent| lent.loan.from <= day)
            .filter(|lent| day < lent.ended.unwrap_or(lent.loan.back))
            .map(|lent| &lent.loan)
    }

    /// Whether he came back from a loan on `day`.
    pub fn came_back_on(&self, person: u64, day: NaiveDate) -> bool {
        self.loans_of(person).iter().any(|lent| lent.ended == Some(day))
    }

    /// The loans of one player, in order.
    pub fn loans_of(&self, person: u64) -> &[Lent] {
        self.transfers.lent.get(&person).map_or(&[], Vec::as_slice)
    }

    /// Every loan so far, by player and then in order.
    pub fn lent(&self) -> impl Iterator<Item = &Lent> {
        self.transfers.lent.values().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::command::Command;
    use crate::finance::ledger::{Currency, Line, Reason, Request};

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2027, m, d).unwrap()
    }

    fn books() -> Books {
        let mut books = Books::new();
        for club in [101, 701] {
            let cash = Pence::new(100_000_000);
            books.apply(&Command::Open {
                request: Request {
                    key: format!("open/{club}"),
                    club,
                    currency: Currency::Gbp,
                    effective: day(1, 1),
                    reason: Reason::Opening,
                    memo: String::new(),
                    lines: vec![Line::debit(1000, cash), Line::credit(3100, cash)],
                    reverses: None,
                },
                inherited: Vec::new(),
            }).unwrap();
        }
        books
    }

    fn loan() -> Loan {
        Loan {
            key: "loan/7/2027-01-11".into(),
            parent: 101,
            borrower: 701,
            person: 7,
            from: day(1, 11),
            back: day(7, 1),
            weekly: Pence::new(400_000),
            wage: Pence::new(1_000_000),
            fee: Some(Instalment { date: day(2, 1), amount: Pence::new(5_000_000) }),
        }
    }

    #[test]
    fn a_loan_is_lent_once_charged_on_both_sides_and_ends_once() {
        let mut books = books();
        assert!(books.apply(&Command::Lend { loan: Box::new(loan()) }).unwrap().changed());
        assert!(!books.apply(&Command::Lend { loan: Box::new(loan()) }).unwrap().changed());
        let again = Loan { key: "loan/7/2027-01-18".into(), from: day(1, 18), ..loan() };
        assert!(books.lend(&again).is_err(), "out already");
        assert_eq!(books.lent_on(7, day(1, 10)), None);
        assert_eq!(books.lent_on(7, day(6, 30)).unwrap().borrower, 701);
        assert_eq!(books.lent_on(7, day(7, 1)), None);
        books.settle_leg("loan/loan/7/2027-01-11/fee", day(2, 1)).unwrap();
        for club in [101, 701] {
            assert!(books.reconcile(club).is_empty());
            assert_eq!(books.open_obligations(club).count(), 0);
        }
        // Called back in the window, and free to go out again.
        assert!(books.apply(&Command::HandBack { person: 7, date: day(1, 11) }).is_err());
        assert!(books.apply(&Command::HandBack { person: 7, date: day(1, 25) }).unwrap().changed());
        assert!(books.lent_on(7, day(1, 24)).is_some() && books.lent_on(7, day(1, 25)).is_none());
        assert!(books.came_back_on(7, day(1, 25)));
        let next = Loan { key: "loan/7/2027-01-25".into(), from: day(1, 25), fee: None, ..loan() };
        assert!(books.lend(&next).unwrap());
        assert_eq!(books.lent().count(), 2);
    }

    #[test]
    fn a_loan_with_a_term_missing_changes_nothing() {
        let mut books = books();
        let bad = [
            Loan { borrower: 101, ..loan() },
            Loan { borrower: 60_000, ..loan() },
            Loan { back: day(1, 11), ..loan() },
            Loan { weekly: Pence::ZERO, ..loan() },
            Loan { weekly: Pence::new(1_000_001), ..loan() },
        ];
        for loan in bad {
            assert!(books.lend(&loan).is_err());
        }
        assert_eq!((books.lent().count(), books.obligations().len()), (0, 0));
        assert!(books.hand_back(7, day(2, 1)).is_err());
    }
}
