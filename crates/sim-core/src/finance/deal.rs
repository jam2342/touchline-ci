//! A transfer between two clubs' books (finance plan step F7; "The deal from both
//! sides"). One command recognises both sides or neither: the buyer's registration asset
//! and instalment payables, the seller's disposal and matching receivables, and whatever
//! the seller owes under an earlier sell-on. Each instalment, sell-on and loan charge is a
//! leg, a payable and a receivable that are paid together. A debt stays with the club that
//! agreed it, however often the player moves afterwards.
//!
//! Not yet modelled, and so not accepted: options and obligations to buy, loan-to-buy,
//! swaps, factoring, add-ons and other currencies.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::books::{Books, Kind, Raise, Side};
use super::chart;
use super::forecast::{Payment, Reservation};
use super::ledger::{ClubId, Currency, Line, Party, Reason, Request};
use super::money::Pence;
use super::register::{Asset, Exit, Registration};
use super::FinanceError;
use crate::market::fifa;

/// 100% in basis points.
const WHOLE: u32 = 10_000;

/// Clubs abroad keep no books here. From this id up a buyer or seller is a counterparty:
/// a deal with one posts the English club's side alone.
pub const ABROAD: ClubId = 60_000;

/// Whether a club in a deal is one abroad.
pub fn abroad(club: ClubId) -> bool {
    club >= ABROAD
}

/// Part of a transfer fee and the day it is due. One due on the registration day is paid
/// with the registration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instalment {
    #[serde(with = "super::date")]
    pub date: NaiveDate,
    pub amount: Pence,
}

/// A cost of the signing that joins the asset, paid in cash on registration or owed for
/// `after` days.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectCost {
    pub payee: Party,
    pub amount: Pence,
    #[serde(default, skip_serializing_if = "at_once")]
    pub after: u16,
}

fn at_once(after: &u16) -> bool {
    *after == 0
}

impl DirectCost {
    /// The day it is paid, for a player registered on `day`.
    pub fn due(&self, day: NaiveDate) -> NaiveDate {
        day + chrono::Days::new(u64::from(self.after))
    }
}

/// What a sell-on's percentage is taken of.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Basis {
    /// The next fee, less the permitted deductions.
    GrossProceeds,
    /// What the next fee, less the permitted deductions, makes over the original fee.
    ProfitOverFee,
}

/// A share of the buyer's next sale of the player, paid by that buyer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SellOn {
    pub beneficiary: ClubId,
    pub basis: Basis,
    pub basis_points: u32,
    /// The amount the clause lets the seller take off the proceeds first.
    pub deductions: Pence,
    /// The fee the clause was agreed on.
    pub original_fee: Pence,
    pub cap: Option<Pence>,
}

impl SellOn {
    /// What a sale for `proceeds` owes, rounded down to the penny.
    pub fn owed(&self, proceeds: Pence) -> Pence {
        let mut base = i128::from(proceeds.pence()) - i128::from(self.deductions.pence());
        if self.basis == Basis::ProfitOverFee {
            base -= i128::from(self.original_fee.pence());
        }
        // Never more than the proceeds, as the share is at most the whole.
        let share = base.max(0) * i128::from(self.basis_points) / i128::from(WHOLE);
        let owed = Pence::new(share as i64);
        self.cap.map_or(owed, |cap| owed.min(cap))
    }
}

/// A club's part of every instalment for training the player (RSTP art. 21), in millionths:
/// the buyer pays it out of the fee. Clubs outside the world are one, `ABROAD`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Training {
    pub club: ClubId,
    pub share: u32,
}

/// Part of an instalment, rounded down to the penny. What rounding leaves is the seller's.
fn part_of(amount: Pence, share: u32) -> Pence {
    Pence::new((i128::from(amount.pence()) * i128::from(share) / i128::from(fifa::WHOLE)) as i64)
}

fn nothing(share: &u32) -> bool {
    *share == 0
}

/// An agreed transfer, settled on the day of registration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Deal {
    /// Also the key of the buyer's registration asset.
    pub key: String,
    pub buyer: ClubId,
    pub seller: ClubId,
    pub person: u64,
    #[serde(with = "super::date")]
    pub registered: NaiveDate,
    /// The last day of the buyer's contract with the player.
    #[serde(with = "super::date")]
    pub contract_end: NaiveDate,
    /// The fee, which is their sum.
    pub instalments: Vec<Instalment>,
    pub direct: Option<DirectCost>,
    /// The seller's registration asset, or `None` if it carries none (an academy player).
    pub seller_asset: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sell_ons: Vec<SellOn>,
    /// What clubs that trained him have of each instalment before the seller does.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub training: Vec<Training>,
    /// The player's own part of each, in millionths, paid by the seller (RSTP art. 21bis).
    #[serde(default, skip_serializing_if = "nothing")]
    pub player_share: u32,
}

impl Deal {
    /// Whether he came for nothing, his contract elsewhere having run out: only what his
    /// agent has is paid.
    pub fn is_free(&self) -> bool {
        self.instalments.is_empty()
    }

    pub fn fee(&self) -> Result<Pence, FinanceError> {
        Pence::sum(self.instalments.iter().map(|i| i.amount))
    }

    /// A share of every instalment.
    fn sum_of(&self, share: u32) -> Pence {
        Pence::new(self.instalments.iter().map(|i| part_of(i.amount, share).pence()).sum())
    }

    /// What one club that trained him has of the fee.
    pub fn trained(&self, part: &Training) -> Pence {
        self.sum_of(part.share)
    }

    /// What all of them have, and what he has.
    pub fn shared(&self) -> (Pence, Pence) {
        let training = self.training.iter().map(|part| self.trained(part).pence()).sum();
        (Pence::new(training), self.sum_of(self.player_share))
    }

    /// The hold that quotes it to the buyer: its instalments and direct cost, under its
    /// own key, so the bid's hold gives way to it.
    pub fn hold(&self) -> Reservation {
        let direct = self.direct.map(|d| Payment { date: d.due(self.registered), amount: d.amount });
        let payments = self.instalments.iter().map(|i| Payment { date: i.date, amount: i.amount }).chain(direct).collect();
        Reservation { key: self.key.clone(), club: self.buyer, memo: format!("player {}", self.person), payments, wage: None }
    }

    fn check(&self) -> Result<(), FinanceError> {
        let refuse = |why: &str| Err(FinanceError::BadDeal(self.key.clone(), why.into()));
        if self.key.is_empty() {
            return Err(FinanceError::MissingKey);
        }
        if self.buyer == self.seller {
            return refuse("a club cannot buy from itself");
        }
        if abroad(self.buyer) && abroad(self.seller) {
            return refuse("neither club keeps books here");
        }
        if self.sell_ons.iter().any(|clause| abroad(self.buyer) || abroad(clause.beneficiary)) {
            return refuse("a sell-on cannot run abroad");
        }
        if self.contract_end < self.registered {
            return refuse("the contract ends before it starts");
        }
        let owed = self.seller_asset.is_some() || !self.sell_ons.is_empty() || !self.training.is_empty() || self.player_share > 0;
        if self.is_free() && (owed || abroad(self.buyer)) {
            return refuse("a free transfer sells nothing and pays nobody a share");
        }
        if self.instalments.iter().any(|i| !i.amount.is_positive()) {
            return refuse("every instalment needs a positive amount");
        }
        if self.instalments.iter().any(|i| i.date < self.registered) {
            return refuse("an instalment is due before registration");
        }
        if self.direct.is_some_and(|d| !d.amount.is_positive()) {
            return refuse("a direct cost needs a positive amount");
        }
        let mut beneficiaries = BTreeSet::new();
        let mut shares = 0u64;
        for clause in &self.sell_ons {
            // The buyer pays the clause, so naming it would pay itself.
            if clause.beneficiary == self.buyer {
                return refuse("a sell-on cannot run back to the club that pays it");
            }
            if !beneficiaries.insert(clause.beneficiary) {
                return refuse("a club is named in two sell-ons");
            }
            let positive = clause.basis_points > 0
                && clause.original_fee.is_positive()
                && !clause.deductions.is_negative()
                && clause.cap.is_none_or(Pence::is_positive);
            if !positive {
                return refuse("a sell-on has a negative or zero term");
            }
            shares += u64::from(clause.basis_points);
        }
        if shares > u64::from(WHOLE) {
            return refuse("the sell-ons add to more than the whole");
        }
        let mut trained = BTreeSet::new();
        for part in &self.training {
            if part.share == 0 || !trained.insert(part.club) {
                return refuse("each club that trained him has one part of the fee");
            }
            if part.club == self.seller || part.club == self.buyer && !abroad(part.club) {
                return refuse("the buyer and the seller are owed nothing for training him");
            }
            if abroad(self.seller) || !abroad(self.buyer) && !abroad(part.club) {
                return refuse("a club is owed only for a player who changes country, or trained in another");
            }
        }
        if self.training.iter().map(|t| u64::from(t.share)).sum::<u64>() > u64::from(fifa::SOLIDARITY) {
            return refuse("the clubs that trained him share no more than a twentieth of the fee");
        }
        if self.player_share > 0 && (self.player_share > fifa::PLAYER || !abroad(self.buyer) || abroad(self.seller)) {
            return refuse("the player has a twentieth at most, and only when he goes abroad");
        }
        Ok(())
    }
}

/// What a loan charges the borrower.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Charge {
    Fee,
    /// The borrower's part of wages the parent club pays the player.
    WageShare,
}

/// One charge of a loan, earned on `date` and due on `due`. A fee or wage share spread over
/// the loan is raised one period at a time. No asset moves.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoanLeg {
    pub key: String,
    pub parent: ClubId,
    pub borrower: ClubId,
    pub person: u64,
    pub charge: Charge,
    pub amount: Pence,
    #[serde(with = "super::date")]
    pub date: NaiveDate,
    #[serde(with = "super::date")]
    pub due: NaiveDate,
}

/// What the books remember of registrations and two-club agreements.
#[derive(Clone, Debug, Default)]
pub(super) struct Transfers {
    pub assets: BTreeMap<String, Asset>,
    pub registrations: HashMap<String, Registration>,
    deals: HashMap<String, Deal>,
    loans: HashMap<String, LoanLeg>,
    /// The loans of each player, in order (`super::lend`).
    pub lent: BTreeMap<u64, Vec<super::lend::Lent>>,
    /// The legs raised, whose two obligations only move together.
    legs: HashSet<String>,
}

/// One part of a change that must happen whole.
pub(super) enum Entry {
    Raise(Raise),
    Post(Request),
    Settle { key: String, obligation: String, amount: Pence, date: NaiveDate },
}

/// The two halves of a leg: the debtor's account and the other side of its journal, then
/// the creditor's.
struct Leg {
    key: String,
    debtor: ClubId,
    creditor: ClubId,
    payable: (u16, u16),
    receivable: (u16, u16),
    kind: Kind,
    reason: Reason,
    amount: Pence,
    date: NaiveDate,
    due: NaiveDate,
    memo: String,
}

impl Leg {
    /// Each half and whether its club keeps books here.
    fn halves(&self) -> impl Iterator<Item = &'static str> {
        [("payable", self.debtor), ("receivable", self.creditor)].into_iter().filter(|(_, club)| !abroad(*club)).map(|(half, _)| half)
    }

    /// Whether both clubs keep books here, so its halves only move together.
    fn paired(&self) -> bool {
        self.halves().count() == 2
    }

    fn raises(&self) -> Vec<Entry> {
        let raise = |half: &str, club, side, party, (account, counter)| {
            (!abroad(club)).then(|| Entry::Raise(Raise {
                key: format!("{}/{half}", self.key),
                club,
                side,
                kind: self.kind,
                account,
                party: if abroad(party) { Party::External(party) } else { Party::Club(party) },
                counter,
                amount: self.amount,
                effective: self.date,
                due: self.due,
                reason: self.reason,
                memo: self.memo.clone(),
            }))
        };
        [
            raise("payable", self.debtor, Side::Payable, self.creditor, self.payable),
            raise("receivable", self.creditor, Side::Receivable, self.debtor, self.receivable),
        ].into_iter().flatten().collect()
    }
}

/// The settlement of the `halves` of a leg.
fn payment(leg: &str, halves: impl IntoIterator<Item = &'static str>, amount: Pence, date: NaiveDate) -> Vec<Entry> {
    halves.into_iter().map(|half| {
        let obligation = format!("{leg}/{half}");
        Entry::Settle { key: format!("{obligation}/settle"), obligation, amount, date }
    }).collect()
}

impl Books {
    /// Post every entry or none: all are checked before the first is made.
    pub(super) fn commit(&mut self, entries: Vec<Entry>) -> Result<(), FinanceError> {
        let mut keys = HashSet::new();
        for entry in &entries {
            let key = match entry {
                Entry::Raise(raise) => {
                    if self.obligation_by_key(&raise.key).is_some() {
                        return Err(FinanceError::KeyConflict(raise.key.clone()));
                    }
                    if !raise.amount.is_positive() {
                        return Err(FinanceError::NotPositive(raise.amount));
                    }
                    self.ledger().check(&raise.request())?;
                    &raise.key
                }
                Entry::Post(request) => {
                    self.ledger().check(request)?;
                    &request.key
                }
                Entry::Settle { key, .. } => {
                    if self.ledger().by_key(key).is_some() {
                        return Err(FinanceError::KeyConflict(key.clone()));
                    }
                    key
                }
            };
            if !keys.insert(key.as_str()) {
                return Err(FinanceError::KeyConflict(key.clone()));
            }
        }
        for entry in entries {
            match entry {
                Entry::Raise(raise) => {
                    self.raise(raise).expect("checked");
                }
                Entry::Post(request) => {
                    self.post(request).expect("checked");
                }
                Entry::Settle { key, obligation, amount, date } => {
                    let id = self.obligation_by_key(&obligation).expect("raised before it is paid").id;
                    self.settle(&key, id, amount, date).expect("checked");
                }
            }
        }
        Ok(())
    }

    /// A transfer settled under `key`.
    pub fn deal(&self, key: &str) -> Option<&Deal> {
        self.transfers.deals.get(key)
    }

    /// Settle a transfer on both clubs' books. The same deal again changes nothing
    /// (`Ok(false)`).
    pub fn transfer(&mut self, deal: &Deal) -> Result<bool, FinanceError> {
        if let Some(done) = self.transfers.deals.get(&deal.key) {
            return if done == deal { Ok(false) } else { Err(FinanceError::KeyConflict(deal.key.clone())) };
        }
        deal.check()?;
        if self.asset(&deal.key).is_some() {
            return Err(FinanceError::KeyConflict(deal.key.clone()));
        }
        if self.lent_on(deal.person, deal.registered).is_some() {
            return Err(FinanceError::BadDeal(deal.key.clone(), "he is out on loan".into()));
        }
        let sold = match (self.held_asset(deal.person), &deal.seller_asset) {
            (Some(asset), Some(key)) if asset.key == *key && asset.club == deal.seller => Some(asset),
            (None, None) => None,
            _ => {
                let why = "the seller's asset is not the player's registration";
                return Err(FinanceError::BadDeal(deal.key.clone(), why.into()));
            }
        };
        let (day, fee) = (deal.registered, deal.fee()?);
        let cost = fee.checked_add(deal.direct.map_or(Pence::ZERO, |d| d.amount))?;
        let leg = |key: String, debtor, creditor, payable, amount, due, memo: String| Leg {
            key,
            debtor,
            creditor,
            payable: (2010, payable),
            receivable: (1110, 4400),
            kind: Kind::TransferFee,
            reason: Reason::Transfer,
            amount,
            date: day,
            due,
            memo,
        };
        let mut entries = Vec::new();
        let mut legs = Vec::new();
        for (n, instalment) in (1..).zip(&deal.instalments) {
            let key = format!("deal/{}/instalment/{n}", deal.key);
            let memo = format!("instalment {n} for player {}", deal.person);
            // The clubs that trained him have theirs from the buyer on the same day.
            let mut left = instalment.amount;
            let mut parts = Vec::new();
            for training in &deal.training {
                let amount = part_of(instalment.amount, training.share);
                left = left.checked_sub(amount)?;
                let memo = format!("for training player {}, of instalment {n}", deal.person);
                let key = format!("{key}/training/{}", training.club);
                parts.push(leg(key, deal.buyer, training.club, 1200, amount, instalment.date, memo));
            }
            let own = format!("{key}/player");
            parts.insert(0, leg(key, deal.buyer, deal.seller, 1200, left, instalment.date, memo));
            for part in parts.into_iter().filter(|part| !part.amount.is_zero()) {
                entries.extend(part.raises());
                if instalment.date == day {
                    entries.extend(payment(&part.key, part.halves(), part.amount, day));
                }
                if part.paired() {
                    legs.push(part.key);
                }
            }
            let share = part_of(instalment.amount, deal.player_share);
            if share.is_positive() {
                entries.push(Entry::Raise(Raise {
                    key: own.clone(),
                    club: deal.seller,
                    side: Side::Payable,
                    kind: Kind::TransferFee,
                    account: 2010,
                    party: Party::Staff,
                    counter: 4400,
                    amount: share,
                    effective: day,
                    due: instalment.date,
                    reason: Reason::Transfer,
                    memo: format!("player {}'s own part of instalment {n}", deal.person),
                }));
                if instalment.date == day {
                    entries.push(Entry::Settle { key: format!("{own}/settle"), obligation: own, amount: share, date: day });
                }
            }
        }
        let direct = deal.direct.filter(|_| !abroad(deal.buyer));
        if let Some(direct) = direct.filter(|d| d.after > 0) {
            entries.push(Entry::Raise(Raise {
                key: format!("deal/{}/direct", deal.key),
                club: deal.buyer,
                side: Side::Payable,
                kind: Kind::TransferFee,
                account: 2010,
                party: direct.payee,
                counter: 1200,
                amount: direct.amount,
                effective: day,
                due: direct.due(day),
                reason: Reason::Transfer,
                memo: format!("direct cost of signing player {}", deal.person),
            }));
        }
        if let Some(direct) = direct.filter(|d| d.after == 0) {
            let asset = Line { player: Some(deal.person), ..Line::debit(1200, direct.amount) };
            entries.push(Entry::Post(Request {
                key: format!("deal/{}/direct", deal.key),
                club: deal.buyer,
                currency: Currency::Gbp,
                effective: day,
                reason: Reason::Transfer,
                memo: format!("direct cost of signing player {}", deal.person),
                lines: vec![asset, Line::credit(chart::CASH, direct.amount).with(direct.payee)],
                reverses: None,
            }));
        }
        if let Some(asset) = sold {
            entries.extend(asset.disposal(day, format!("deal/{}/disposal", deal.key))?);
            for clause in &asset.sell_ons {
                let owed = clause.owed(fee);
                if owed.is_zero() {
                    continue;
                }
                let key = format!("deal/{}/sell-on/{}", deal.key, clause.beneficiary);
                let memo = format!("sell-on for player {}", deal.person);
                let part = leg(key, deal.seller, clause.beneficiary, 4400, owed, day, memo);
                entries.extend(part.raises());
                legs.push(part.key);
            }
        }
        let gone = sold.map(|a| (a.key.clone(), a.amortised_at(day)));
        self.commit(entries)?;
        if let Some((key, amortised)) = gone {
            let asset = self.transfers.assets.get_mut(&key).expect("the seller's asset");
            (asset.posted, asset.exit) = (amortised, Some(Exit::Sold(day)));
        }
        self.transfers.legs.extend(legs);
        self.transfers.deals.insert(deal.key.clone(), deal.clone());
        if abroad(deal.buyer) {
            return Ok(true);
        }
        let bought = Registration {
            key: deal.key.clone(),
            club: deal.buyer,
            person: deal.person,
            acquired: day,
            contract_end: deal.contract_end,
            cost,
            amortised: Pence::ZERO,
            from: day,
        };
        self.transfers.assets.insert(deal.key.clone(), Asset::new(&bought, deal.sell_ons.clone()));
        Ok(true)
    }

    /// Raise one loan charge on both clubs' books. The borrower's wage share comes off the
    /// parent's wage bill, so the salary is expensed once between them.
    pub fn loan(&mut self, loan: &LoanLeg) -> Result<bool, FinanceError> {
        if let Some(done) = self.transfers.loans.get(&loan.key) {
            return if done == loan { Ok(false) } else { Err(FinanceError::KeyConflict(loan.key.clone())) };
        }
        let refuse = |why: &str| Err(FinanceError::BadDeal(loan.key.clone(), why.into()));
        if loan.key.is_empty() {
            return Err(FinanceError::MissingKey);
        }
        if abroad(loan.parent) || abroad(loan.borrower) {
            return refuse("a loan abroad is not modelled");
        }
        if loan.parent == loan.borrower {
            return refuse("a club cannot borrow from itself");
        }
        if loan.due < loan.date {
            return refuse("the charge is due before it is earned");
        }
        let (payable, receivable, kind, reason) = match loan.charge {
            Charge::Fee => ((2010, 5500), (1110, 4410), Kind::Other, Reason::Transfer),
            Charge::WageShare => ((2000, 5100), (1100, 5100), Kind::Wages, Reason::Payroll),
        };
        let leg = Leg {
            key: format!("loan/{}", loan.key),
            debtor: loan.borrower,
            creditor: loan.parent,
            payable,
            receivable,
            kind,
            reason,
            amount: loan.amount,
            date: loan.date,
            due: loan.due,
            memo: format!("loan of player {}", loan.person),
        };
        self.commit(leg.raises())?;
        self.transfers.legs.insert(leg.key);
        self.transfers.loans.insert(loan.key.clone(), loan.clone());
        Ok(true)
    }

    /// Pay a leg in full on both clubs' books. A leg already paid that day changes nothing.
    pub fn settle_leg(&mut self, leg: &str, date: NaiveDate) -> Result<bool, FinanceError> {
        if !self.transfers.legs.contains(leg) {
            return Err(FinanceError::UnknownKey(leg.to_string()));
        }
        let payable = format!("{leg}/payable");
        let ob = self.obligation_by_key(&payable).expect("a leg has a payable");
        let (id, amount) = (ob.id, ob.amount);
        let raised = self.ledger().journal(ob.raised).expect("raised").request.effective;
        let key = format!("{payable}/settle");
        if let Some(paid) = self.ledger().by_key(&key) {
            return if paid.request.effective == date { Ok(false) } else { Err(FinanceError::KeyConflict(key)) };
        }
        if date < raised {
            return Err(FinanceError::BeforeRaised(id));
        }
        self.commit(payment(leg, ["payable", "receivable"], amount, date))?;
        Ok(true)
    }

    /// The leg an obligation is one half of, if it is.
    pub fn leg_of<'a>(&self, obligation: &'a str) -> Option<&'a str> {
        match obligation.rsplit_once('/') {
            Some((leg, "payable" | "receivable")) if self.transfers.legs.contains(leg) => Some(leg),
            _ => None,
        }
    }

    /// Refuse to move one half of a leg on its own.
    pub(super) fn refuse_leg(&self, obligation: &str) -> Result<(), FinanceError> {
        self.leg_of(obligation).map_or(Ok(()), |_| Err(FinanceError::Paired(obligation.to_string())))
    }
}

#[cfg(test)]
mod tests;
