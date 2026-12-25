//! The double-entry journal (finance plan, "Minimal schema proposal" and "Invariants").
//!
//! Only the ledger commits entries. Each journal belongs to one club and balances on its
//! own. Debits are positive and credits negative. A source key makes a retry harmless and
//! a changed payload under the same key a conflict. Closed periods stay closed: a journal
//! dated into one is recorded in the first open period and keeps its effective date.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use super::chart;
use super::money::Pence;
use super::FinanceError;

pub type ClubId = u32;

/// Who the other side of a line is. Clubs use their world ids; the rest are fictional or
/// pack-supplied ids within their kind.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum Party {
    Club(u32),
    Sponsor(u32),
    Lender(u32),
    Owner(u32),
    Authority(u32),
    /// A counterparty outside the world, or an aggregate of them (trade creditors, a club
    /// abroad) that an opening pack names instead of inventing a simulated club's balance.
    External(u32),
    Staff,
}

impl Party {
    /// Append the party's name, as `Display` shows it.
    fn write(self, out: &mut String) {
        use fmt::Write;
        let (kind, id) = match self {
            Party::Club(id) => ("club ", id),
            Party::Sponsor(id) => ("sponsor ", id),
            Party::Lender(id) => ("lender ", id),
            Party::Owner(id) => ("owner ", id),
            Party::Authority(id) => ("authority ", id),
            Party::External(id) => ("external ", id),
            Party::Staff => return out.push_str("staff"),
        };
        let _ = write!(out, "{kind}{id}");
    }
}

impl fmt::Display for Party {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut text = String::new();
        self.write(&mut text);
        f.pad(&text)
    }
}

/// The currency a journal was agreed in. Only pounds are accepted until the pack's fixed
/// exchange rates exist (spec 07 §5.1); the others are named so they can be refused.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Currency {
    Gbp,
    Eur,
    Try,
}

/// A calendar month in the club's accounting time zone.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Period {
    pub year: i32,
    pub month: u32,
}

impl Period {
    pub fn of(date: NaiveDate) -> Self {
        Self { year: date.year(), month: date.month() }
    }

    pub fn next(self) -> Self {
        if self.month == 12 {
            Self { year: self.year + 1, month: 1 }
        } else {
            Self { year: self.year, month: self.month + 1 }
        }
    }

    pub fn first_day(self) -> NaiveDate {
        NaiveDate::from_ymd_opt(self.year, self.month, 1).expect("a valid month")
    }

    pub fn last_day(self) -> NaiveDate {
        self.next().first_day().pred_opt().expect("a valid month")
    }
}

impl fmt::Display for Period {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&format!("{:04}-{:02}", self.year, self.month))
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct JournalId(pub u32);

/// Why a journal exists. Statements group by account, not reason; the reason explains a
/// line to the manager and keeps opening balances out of the period's flows.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Reason {
    Opening,
    Sponsorship,
    Payroll,
    Interest,
    Amortisation,
    Receipt,
    Payment,
    Correction,
    /// Money an owner puts in, as equity or a loan (finance plan step F6).
    OwnerFunding,
    /// A registration bought, sold or lent (F7).
    Transfer,
    /// A bank facility drawn or repaid (F9).
    Borrowing,
    /// An owner's loan turned into capital (F10).
    Capital,
    /// Debt a creditor will never be paid (F11).
    WrittenOff,
}

impl Reason {
    pub fn label(self) -> &'static str {
        match self {
            Reason::Opening => "opening balances",
            Reason::Sponsorship => "sponsorship",
            Reason::Payroll => "payroll",
            Reason::Interest => "interest",
            Reason::Amortisation => "amortisation",
            Reason::Receipt => "receipt",
            Reason::Payment => "payment",
            Reason::Correction => "correction",
            Reason::OwnerFunding => "owner funding",
            Reason::Transfer => "transfer",
            Reason::Borrowing => "borrowing",
            Reason::Capital => "loan turned into capital",
            Reason::WrittenOff => "debt written off",
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub account: u16,
    /// Positive debit, negative credit.
    pub amount: Pence,
    pub party: Option<Party>,
    pub player: Option<u64>,
}

impl Line {
    pub fn debit(account: u16, amount: Pence) -> Self {
        Self { account, amount, party: None, player: None }
    }

    pub fn credit(account: u16, amount: Pence) -> Self {
        Self { account, amount: Pence::new(-amount.pence()), party: None, player: None }
    }

    pub fn with(mut self, party: Party) -> Self {
        self.party = Some(party);
        self
    }
}

/// A journal as submitted. Two requests are the same payload when every field matches.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Source kind, id, revision and sub-event, e.g. `obligation/7/settle/2`.
    pub key: String,
    pub club: ClubId,
    pub currency: Currency,
    #[serde(with = "super::date")]
    pub effective: NaiveDate,
    pub reason: Reason,
    pub memo: String,
    pub lines: Vec<Line>,
    /// A correction names the journal it partly or wholly reverses.
    pub reverses: Option<JournalId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Journal {
    pub id: JournalId,
    pub request: Request,
    /// The period whose statements carry this journal.
    pub period: Period,
    /// Dated into a period that was already closed, so recorded in the first open one.
    pub adjustment: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub journal: JournalId,
    pub period: Period,
    pub adjustment: bool,
    /// The same key and payload was posted before; nothing changed.
    pub retry: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Close {
    pub club: ClubId,
    pub period: Period,
    /// The last journal recorded in the period, or `None` for an empty month.
    pub last: Option<JournalId>,
    pub digest: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CloseReceipt {
    pub close: Close,
    /// The period was already closed with the same contents; nothing changed.
    pub repeat: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Ledger {
    journals: Vec<Journal>,
    keys: HashMap<String, JournalId>,
    opened: BTreeMap<ClubId, NaiveDate>,
    closes: BTreeMap<ClubId, Vec<Close>>,
    /// Indexes over `journals`, kept as they are pushed.
    index: HashMap<ClubId, ClubIndex>,
    /// The journals that reverse each journal, in order.
    reversals: HashMap<JournalId, Vec<JournalId>>,
}

/// What one club's journals add up to, so nothing rescans them.
#[derive(Clone, Debug, Default)]
struct ClubIndex {
    journals: Vec<JournalId>,
    /// Journals by the period that carries them.
    periods: BTreeMap<Period, Vec<JournalId>>,
    /// The signed (debit) balance of each account over every journal recorded so far.
    balances: BTreeMap<u16, i128>,
    /// The balance of each control account by party, in pence.
    control: BTreeMap<(u16, Party), i128>,
}

impl Ledger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn journals(&self) -> &[Journal] {
        &self.journals
    }

    pub fn journal(&self, id: JournalId) -> Option<&Journal> {
        self.journals.get(id.0 as usize)
    }

    pub fn journals_of(&self, club: ClubId) -> impl Iterator<Item = &Journal> {
        let ids = self.index.get(&club).map_or(&[][..], |c| c.journals.as_slice());
        ids.iter().map(|&id| &self.journals[id.0 as usize])
    }

    /// The signed (debit) balance of `account` over every journal of `club` recorded so far.
    pub fn balance(&self, club: ClubId, account: u16) -> i128 {
        self.index.get(&club).and_then(|c| c.balances.get(&account)).copied().unwrap_or(0)
    }

    /// Each control account's balance by party, over every journal of `club`.
    pub(super) fn control_balances(&self, club: ClubId) -> Option<&BTreeMap<(u16, Party), i128>> {
        self.index.get(&club).map(|c| &c.control)
    }

    /// The journal posted under a source key.
    pub fn by_key(&self, key: &str) -> Option<&Journal> {
        self.keys.get(key).map(|&id| &self.journals[id.0 as usize])
    }

    /// Every club with open books and the day it opened, by club.
    pub fn clubs(&self) -> impl Iterator<Item = (ClubId, NaiveDate)> + '_ {
        self.opened.iter().map(|(&club, &day)| (club, day))
    }

    pub fn opened(&self, club: ClubId) -> Option<NaiveDate> {
        self.opened.get(&club).copied()
    }

    pub fn closes(&self, club: ClubId) -> &[Close] {
        self.closes.get(&club).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The first period of this club that is not closed.
    pub fn open_period(&self, club: ClubId) -> Option<Period> {
        let opened = self.opened(club)?;
        Some(match self.closes(club).last() {
            Some(close) => close.period.next(),
            None => Period::of(opened),
        })
    }

    pub fn is_closed(&self, club: ClubId, period: Period) -> bool {
        self.closes(club).iter().any(|c| c.period == period)
    }

    /// Opens a club's books with a balanced opening journal at its cut-off date.
    pub fn open(&mut self, request: Request) -> Result<Receipt, FinanceError> {
        if request.reason != Reason::Opening {
            return Err(FinanceError::NotOpening);
        }
        if let Some(receipt) = self.retry(&request)? {
            return Ok(receipt);
        }
        if self.opened.contains_key(&request.club) {
            return Err(FinanceError::AlreadyOpen(request.club));
        }
        self.validate(&request)?;
        self.opened.insert(request.club, request.effective);
        Ok(self.push(request))
    }

    pub fn post(&mut self, request: Request) -> Result<Receipt, FinanceError> {
        if request.reason == Reason::Opening {
            return Err(FinanceError::OpeningTwice);
        }
        if let Some(receipt) = self.retry(&request)? {
            return Ok(receipt);
        }
        let opened = self.opened(request.club).ok_or(FinanceError::NotOpen(request.club))?;
        if request.effective < opened {
            return Err(FinanceError::BeforeOpening { date: request.effective, opened });
        }
        self.validate(&request)?;
        if let Some(original) = request.reverses {
            self.check_reversal(&request, original)?;
        }
        Ok(self.push(request))
    }

    /// Whether a new journal under an unused key would post, without posting it, so that
    /// journals which must all post or none can be checked first.
    pub(super) fn check(&self, request: &Request) -> Result<(), FinanceError> {
        if self.keys.contains_key(&request.key) {
            return Err(FinanceError::KeyConflict(request.key.clone()));
        }
        let opened = self.opened(request.club).ok_or(FinanceError::NotOpen(request.club))?;
        if request.effective < opened {
            return Err(FinanceError::BeforeOpening { date: request.effective, opened });
        }
        self.validate(request)
    }

    /// The amount of each (account, party) in `original` that later corrections have not
    /// yet reversed, as a signed balance in the original's direction.
    pub fn unreversed(&self, original: JournalId) -> BTreeMap<(u16, Option<Party>), i128> {
        let mut left: BTreeMap<(u16, Option<Party>), i128> = BTreeMap::new();
        if let Some(journal) = self.journal(original) {
            for line in &journal.request.lines {
                *left.entry((line.account, line.party)).or_default() += i128::from(line.amount.pence());
            }
        }
        for journal in self.reversals.get(&original).into_iter().flatten().map(|id| &self.journals[id.0 as usize]) {
            for line in &journal.request.lines {
                *left.entry((line.account, line.party)).or_default() += i128::from(line.amount.pence());
            }
        }
        left
    }

    /// Closes the club's open period. Closing a period that is already closed changes
    /// nothing and returns the original close.
    pub fn close(&mut self, club: ClubId, period: Period) -> Result<CloseReceipt, FinanceError> {
        if let Some(close) = self.closes(club).iter().find(|c| c.period == period) {
            return Ok(CloseReceipt { close: close.clone(), repeat: true });
        }
        let open = self.open_period(club).ok_or(FinanceError::NotOpen(club))?;
        if period != open {
            return Err(FinanceError::CloseOutOfOrder { asked: period, open });
        }
        let recorded = self
            .index
            .get(&club)
            .and_then(|c| c.periods.get(&period))
            .map_or(&[][..], Vec::as_slice);
        let close = Close {
            club,
            period,
            last: recorded.last().copied(),
            digest: digest(recorded.iter().map(|&id| &self.journals[id.0 as usize])),
        };
        self.closes.entry(club).or_default().push(close.clone());
        Ok(CloseReceipt { close, repeat: false })
    }

    fn retry(&self, request: &Request) -> Result<Option<Receipt>, FinanceError> {
        let Some(&id) = self.keys.get(&request.key) else {
            return Ok(None);
        };
        let journal = &self.journals[id.0 as usize];
        if journal.request != *request {
            return Err(FinanceError::KeyConflict(request.key.clone()));
        }
        Ok(Some(Receipt { journal: id, period: journal.period, adjustment: journal.adjustment, retry: true }))
    }

    fn validate(&self, request: &Request) -> Result<(), FinanceError> {
        if request.key.is_empty() {
            return Err(FinanceError::MissingKey);
        }
        if request.currency != Currency::Gbp {
            return Err(FinanceError::Currency(request.currency));
        }
        if request.lines.len() < 2 {
            return Err(FinanceError::TooFewLines);
        }
        let mut total: i128 = 0;
        for line in &request.lines {
            let account = chart::lookup(line.account).ok_or(FinanceError::UnknownAccount(line.account))?;
            if line.amount.is_zero() {
                return Err(FinanceError::ZeroLine(line.account));
            }
            if account.needs_party && line.party.is_none() {
                return Err(FinanceError::MissingParty(line.account));
            }
            total += i128::from(line.amount.pence());
        }
        if total != 0 {
            return Err(FinanceError::Unbalanced(total));
        }
        Ok(())
    }

    fn check_reversal(&self, request: &Request, original: JournalId) -> Result<(), FinanceError> {
        let journal = self.journal(original).ok_or(FinanceError::UnknownJournal(original))?;
        if journal.request.club != request.club {
            return Err(FinanceError::ReversalAcrossClubs(original));
        }
        let left = self.unreversed(original);
        for line in &request.lines {
            let remaining = left.get(&(line.account, line.party)).copied().unwrap_or(0);
            let amount = i128::from(line.amount.pence());
            // A reversing line runs against the original's direction and no further than
            // what is left of it.
            if remaining == 0 || amount.signum() == remaining.signum() || amount.abs() > remaining.abs() {
                return Err(FinanceError::OverReversal { journal: original, account: line.account });
            }
        }
        Ok(())
    }

    fn push(&mut self, request: Request) -> Receipt {
        let id = JournalId(self.journals.len() as u32);
        let dated = Period::of(request.effective);
        let open = self.open_period(request.club).unwrap_or(dated);
        let (period, adjustment) = if dated < open { (open, true) } else { (dated, false) };
        self.keys.insert(request.key.clone(), id);
        let index = self.index.entry(request.club).or_default();
        index.journals.push(id);
        index.periods.entry(period).or_default().push(id);
        for line in &request.lines {
            *index.balances.entry(line.account).or_default() += i128::from(line.amount.pence());
            if chart::lookup(line.account).is_some_and(|a| a.control) {
                let party = line.party.expect("control lines carry a party");
                *index.control.entry((line.account, party)).or_default() += i128::from(line.amount.pence());
            }
        }
        if let Some(original) = request.reverses {
            self.reversals.entry(original).or_default().push(id);
        }
        self.journals.push(Journal { id, request, period, adjustment });
        Receipt { journal: id, period, adjustment, retry: false }
    }
}

/// A stable digest of journals: a canonical text encoding hashed with xxh3, so it does not
/// depend on any library's in-memory layout.
pub fn digest<'a>(journals: impl Iterator<Item = &'a Journal>) -> u64 {
    use fmt::Write;
    // Written without the formatting machinery for dates, periods and parties (they are
    // the same text): a month closes for every club.
    let mut text = String::with_capacity(1024);
    for journal in journals {
        let r = &journal.request;
        let _ = write!(text, "J{}|{}|{}|", journal.id.0, r.key, r.club);
        let day = r.effective;
        if (0..=9999).contains(&day.year()) {
            let _ = write!(text, "{:04}-{:02}-{:02}", day.year(), day.month(), day.day());
        } else {
            let _ = write!(text, "{}", day.format("%Y-%m-%d"));
        }
        let _ = writeln!(
            text,
            "|{:?}|{:04}-{:02}|{}|{:?}",
            r.reason,
            journal.period.year,
            journal.period.month,
            journal.adjustment,
            r.reverses.map(|j| j.0)
        );
        for line in &r.lines {
            let _ = write!(text, " {}|{}|", line.account, line.amount.pence());
            if let Some(party) = line.party {
                party.write(&mut text);
            }
            let _ = writeln!(text, "|{:?}", line.player);
        }
    }
    xxhash_rust::xxh3::xxh3_64(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn opening() -> Request {
        Request {
            key: "open/1".into(),
            club: 1,
            currency: Currency::Gbp,
            effective: date(2026, 7, 1),
            reason: Reason::Opening,
            memo: String::new(),
            lines: vec![Line::debit(1000, Pence::new(100)), Line::credit(3100, Pence::new(100))],
            reverses: None,
        }
    }

    fn sale(key: &str, pence: i64) -> Request {
        Request {
            key: key.into(),
            reason: Reason::Sponsorship,
            effective: date(2026, 7, 5),
            lines: vec![
                Line::debit(1100, Pence::new(pence)).with(Party::Sponsor(1)),
                Line::credit(4300, Pence::new(pence)),
            ],
            ..opening()
        }
    }

    #[test]
    fn a_journal_must_balance_and_name_its_parties() {
        let mut ledger = Ledger::new();
        ledger.open(opening()).unwrap();
        let mut bad = sale("s/1", 50);
        bad.lines[1].amount = Pence::new(-49);
        assert!(matches!(ledger.post(bad), Err(FinanceError::Unbalanced(1))));
        let mut bad = sale("s/1", 50);
        bad.lines[0].party = None;
        assert!(matches!(ledger.post(bad), Err(FinanceError::MissingParty(1100))));
        let mut bad = sale("s/1", 50);
        bad.lines.push(Line::debit(4300, Pence::ZERO));
        assert!(matches!(ledger.post(bad), Err(FinanceError::ZeroLine(4300))));
        let mut bad = sale("s/1", 50);
        bad.lines[1].account = 4999;
        assert!(matches!(ledger.post(bad), Err(FinanceError::UnknownAccount(4999))));
        let mut bad = sale("s/1", 50);
        bad.currency = Currency::Eur;
        assert!(matches!(ledger.post(bad), Err(FinanceError::Currency(Currency::Eur))));
        let mut bad = sale("s/1", 50);
        bad.effective = date(2026, 6, 30);
        assert!(matches!(ledger.post(bad), Err(FinanceError::BeforeOpening { .. })));
        assert_eq!(ledger.journals().len(), 1);
    }

    #[test]
    fn a_retry_changes_nothing_and_a_changed_payload_conflicts() {
        let mut ledger = Ledger::new();
        ledger.open(opening()).unwrap();
        let first = ledger.post(sale("s/1", 50)).unwrap();
        let again = ledger.post(sale("s/1", 50)).unwrap();
        assert!(!first.retry && again.retry);
        assert_eq!(first.journal, again.journal);
        assert!(matches!(ledger.post(sale("s/1", 51)), Err(FinanceError::KeyConflict(_))));
        assert_eq!(ledger.journals().len(), 2);
    }

    #[test]
    fn a_correction_reverses_only_what_remains() {
        let mut ledger = Ledger::new();
        ledger.open(opening()).unwrap();
        let original = ledger.post(sale("s/1", 50)).unwrap().journal;
        let correction = |key: &str, pence: i64| Request {
            key: key.into(),
            reason: Reason::Correction,
            reverses: Some(original),
            lines: vec![
                Line::debit(4300, Pence::new(pence)),
                Line::credit(1100, Pence::new(pence)).with(Party::Sponsor(1)),
            ],
            ..sale("", 0)
        };
        ledger.post(correction("c/1", 30)).unwrap();
        // A "reversal" in the original's own direction is refused.
        let mut wrong_way = sale("c/4", 5);
        wrong_way.reverses = Some(original);
        assert!(matches!(ledger.post(wrong_way), Err(FinanceError::OverReversal { .. })));
        assert!(matches!(ledger.post(correction("c/2", 21)), Err(FinanceError::OverReversal { .. })));
        ledger.post(correction("c/2", 20)).unwrap();
        assert!(matches!(ledger.post(correction("c/3", 1)), Err(FinanceError::OverReversal { .. })));
    }

    #[test]
    fn closed_periods_stay_closed() {
        let mut ledger = Ledger::new();
        ledger.open(opening()).unwrap();
        ledger.post(sale("s/1", 50)).unwrap();
        let july = Period { year: 2026, month: 7 };
        assert!(matches!(
            ledger.close(1, july.next()),
            Err(FinanceError::CloseOutOfOrder { .. })
        ));
        let first = ledger.close(1, july).unwrap();
        let second = ledger.close(1, july).unwrap();
        assert!(!first.repeat && second.repeat);
        assert_eq!(first.close, second.close);
        // A sale dated into July after the close lands in August as an adjustment.
        let late = ledger.post(sale("s/2", 10)).unwrap();
        assert_eq!(late.period, july.next());
        assert!(late.adjustment);
        assert_eq!(ledger.journal(late.journal).unwrap().request.effective, date(2026, 7, 5));
        // July's digest is unchanged by it.
        let july_journals = ledger.journals_of(1).filter(|j| j.period == july);
        assert_eq!(digest(july_journals), first.close.digest);
    }

    #[test]
    fn periods_roll_over_the_year() {
        let december = Period { year: 2026, month: 12 };
        assert_eq!(december.next(), Period { year: 2027, month: 1 });
        assert_eq!(Period { year: 2028, month: 2 }.last_day(), date(2028, 2, 29));
        assert_eq!(december.to_string(), "2026-12");
    }
}
