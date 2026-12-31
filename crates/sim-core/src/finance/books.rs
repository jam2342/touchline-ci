//! A club's books: the ledger plus the obligation subledger that owns every payable and
//! receivable (spec 07 §4.1). Obligations drive cash timing. Only these commands post to a
//! control account, so the control balances and the open obligations always agree, and
//! a period cannot close unless they do.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::chart;
use super::ledger::{
    ClubId, CloseReceipt, Currency, JournalId, Ledger, Line, Party, Period, Reason, Receipt, Request,
};
use super::money::Pence;
use super::FinanceError;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ObligationId(pub u32);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Side {
    /// The club is owed the money.
    Receivable,
    /// The club owes the money.
    Payable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Wages,
    Sponsorship,
    TransferFee,
    Fine,
    Tax,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Movement {
    pub journal: JournalId,
    pub date: NaiveDate,
    pub amount: Pence,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Obligation {
    pub id: ObligationId,
    pub key: String,
    pub club: ClubId,
    pub side: Side,
    pub kind: Kind,
    /// The control account (payable or receivable) that carries it.
    pub account: u16,
    pub party: Party,
    pub due: NaiveDate,
    pub amount: Pence,
    /// The journal that raised it.
    pub raised: JournalId,
    pub settlements: Vec<Movement>,
    /// Corrections that reduced what is owed without cash moving.
    pub adjustments: Vec<Movement>,
}

impl Obligation {
    /// What is still owed, at the end of `date` (all movements if `None`).
    pub fn outstanding_at(&self, date: Option<NaiveDate>) -> Pence {
        let within = |m: &&Movement| date.is_none_or(|d| m.date <= d);
        let moved: i64 = self
            .settlements
            .iter()
            .chain(&self.adjustments)
            .filter(within)
            .map(|m| m.amount.pence())
            .sum();
        Pence::new(self.amount.pence() - moved)
    }

    pub fn outstanding(&self) -> Pence {
        self.outstanding_at(None)
    }

    /// Days past due at the end of `date`; zero if not yet due or settled.
    pub fn days_overdue(&self, date: NaiveDate) -> i64 {
        if self.outstanding_at(Some(date)).is_zero() || date <= self.due {
            0
        } else {
            (date - self.due).num_days()
        }
    }
}

/// A new obligation and the journal that recognises it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Raise {
    pub key: String,
    pub club: ClubId,
    pub side: Side,
    pub kind: Kind,
    pub account: u16,
    pub party: Party,
    /// The revenue, expense or asset on the other side of the control account.
    pub counter: u16,
    pub amount: Pence,
    #[serde(with = "super::date")]
    pub effective: NaiveDate,
    #[serde(with = "super::date")]
    pub due: NaiveDate,
    pub reason: Reason,
    pub memo: String,
}

impl Raise {
    /// The journal that recognises the obligation.
    pub(super) fn request(&self) -> Request {
        let control = Line { account: self.account, amount: self.amount, party: Some(self.party), player: None };
        let other = Line::debit(self.counter, self.amount);
        let lines = match self.side {
            Side::Receivable => vec![control, Line { amount: negate(self.amount), ..other }],
            Side::Payable => vec![other, Line { amount: negate(self.amount), ..control }],
        };
        Request {
            key: self.key.clone(),
            club: self.club,
            currency: Currency::Gbp,
            effective: self.effective,
            reason: self.reason,
            memo: self.memo.clone(),
            lines,
            reverses: None,
        }
    }
}

/// An obligation the club already had when its books opened (finance plan step F3). Its
/// control line is part of the opening journal, which raises it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inherited {
    pub key: String,
    pub side: Side,
    pub kind: Kind,
    pub account: u16,
    pub party: Party,
    pub amount: Pence,
    #[serde(with = "super::date")]
    pub due: NaiveDate,
}

/// A club's run-rates for a stretch of days, usually a season (finance plan step F4): a
/// season's amount for each revenue or expense account, in its natural sign. The world
/// posts from it; it is not a journal and moves no balance itself.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Schedule {
    pub club: ClubId,
    #[serde(with = "super::date")]
    pub from: NaiveDate,
    #[serde(with = "super::date")]
    pub until: NaiveDate,
    pub annual: BTreeMap<u16, Pence>,
    /// The employer's social costs in percent of wages, where the division states them
    /// (outside England, step X1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payroll_tax: Option<u8>,
    /// The sponsorship deals within `annual`'s sponsorship and kit income (finance model 5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sponsors: Option<super::sponsors::Sponsors>,
}

/// Football revenue's accounts.
pub const REVENUE: [u16; 9] = [4100, 4120, 4200, 4210, 4220, 4300, 4310, 4320, 4340];

impl Schedule {
    /// A season's amount on `account`, zero if it has none.
    pub fn annual(&self, account: u16) -> Pence {
        self.annual.get(&account).copied().unwrap_or(Pence::new(0))
    }

    /// The football revenue it plans for the season, in pence.
    pub fn revenue(&self) -> i128 {
        REVENUE.iter().map(|&a| i128::from(self.annual(a).pence())).sum()
    }

    /// The part of it that comes by time: all but what the sponsors' deals pay.
    pub fn by_time(&self, account: u16) -> Pence {
        let deals = self.sponsors.as_ref().map_or(Pence::ZERO, |s| s.on(account));
        Pence::new(self.annual(account).pence() - deals.pence())
    }

    /// The season it is for, by its last day.
    pub fn season(&self) -> u16 {
        use chrono::Datelike;
        (self.until.year() - i32::from(self.until.month() < 7)) as u16
    }
}

#[derive(Clone, Debug, Default)]
pub struct Books {
    ledger: Ledger,
    obligations: Vec<Obligation>,
    keys: HashMap<String, ObligationId>,
    /// Every command that changed the books, in order (`Books::apply`).
    log: Vec<super::command::Command>,
    /// How many journals there were after each of them.
    log_ends: Vec<usize>,
    schedules: Vec<Schedule>,
    turn: Option<super::turn::Turn>,
    /// Money held for deals not yet done, by key (finance plan step F6).
    reservations: BTreeMap<String, super::forecast::Reservation>,
    /// Each club's owner (F6, finance model 4).
    owners: BTreeMap<ClubId, super::owner::Owner>,
    /// The boards' rulings on wages, in order (F7), and their keys.
    rulings: Vec<super::approval::Ruling>,
    ruled: BTreeSet<String>,
    /// What each club's owner has put in, by day, from its owner-funding journals.
    funding: BTreeMap<ClubId, Vec<(NaiveDate, i128)>>,
    /// Indexes over the obligations and schedules, kept as they change.
    index: HashMap<ClubId, ClubIndex>,
    /// Obligations with something still owed, by the day they fall due.
    due: BTreeMap<NaiveDate, BTreeSet<ObligationId>>,
    /// The obligation each settling or adjusting journal moved.
    moved: HashMap<JournalId, ObligationId>,
    /// Registrations, transfers and loans (F7).
    pub(super) transfers: super::deal::Transfers,
    /// Cost-rule filings and the orders made on them (F8).
    pub(super) regulator: super::regulator::Regulator,
    /// Each club's times in administration, in order (F11).
    pub(super) processes: Vec<super::administration::Process>,
    /// Each club's ticket prices, by season.
    pub(super) policies: super::tickets::Policies,
    /// What each club has built, and how its manager wants its money shared (facilities model 1).
    pub(super) facilities: super::works::Facilities,
    pub(super) leanings: BTreeMap<ClubId, Vec<(NaiveDate, u16)>>,
    /// The clubs up for sale, and every change of hands (owners model 1).
    pub(super) listings: BTreeMap<ClubId, super::takeover::Listing>,
    pub(super) owner_changes: Vec<super::takeover::Change>,
    /// What each player has signed before his contract was up (market model 10).
    pub(super) agreements: BTreeMap<u64, Vec<super::agreed::Agreed>>,
}

#[derive(Clone, Debug, Default)]
struct ClubIndex {
    /// Every obligation of the club, by id.
    obligations: Vec<ObligationId>,
    /// Those with something still owed, by id.
    open: BTreeSet<ObligationId>,
    /// What the obligations still owe by control account and party, signed as the ledger.
    subledger: BTreeMap<(u16, Party), i128>,
    /// Indexes into `Books::schedules`.
    schedules: Vec<usize>,
}

impl Books {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn ledger(&self) -> &Ledger {
        &self.ledger
    }

    /// The commands that built these books, in order: the save keeps exactly these.
    pub fn log(&self) -> &[super::command::Command] {
        &self.log
    }

    /// How many journals there were once the `seq`th command of the log was applied. A
    /// command posts none, one or, for a deal, several.
    pub fn journals_after(&self, seq: usize) -> usize {
        self.log_ends[seq]
    }

    pub(super) fn reserve_log(&mut self, commands: usize) {
        self.log.reserve(commands);
        self.log_ends.reserve(commands);
    }

    pub(super) fn record(&mut self, command: super::command::Command) {
        self.log.push(command);
        self.log_ends.push(self.ledger.journals().len());
    }

    pub fn schedules(&self) -> &[Schedule] {
        &self.schedules
    }

    /// The club's schedule that covers `day`.
    pub fn schedule_at(&self, club: ClubId, day: NaiveDate) -> Option<&Schedule> {
        self.club_schedules(club).find(|s| s.from <= day && day <= s.until)
    }

    /// The employer's social costs in percent of `club`'s wages on `day`: its division's
    /// where the schedule states them, otherwise England's 14%. On the first day of a
    /// season not scheduled yet, the last one's.
    pub fn payroll_tax(&self, club: ClubId, day: NaiveDate) -> i128 {
        let schedule = self.schedule_at(club, day).or_else(|| self.schedule_at(club, day.pred_opt()?));
        schedule.and_then(|s| s.payroll_tax).map_or(super::forecast::ENGLISH_TAX, i128::from)
    }

    fn club_schedules(&self, club: ClubId) -> impl Iterator<Item = &Schedule> {
        let ids = self.index.get(&club).map_or(&[][..], |c| c.schedules.as_slice());
        ids.iter().map(|&i| &self.schedules[i])
    }

    /// Add a club's run-rates. The same schedule again changes nothing (`Ok(false)`); one
    /// that overlaps another of the club's is refused.
    pub fn schedule(&mut self, schedule: Schedule) -> Result<bool, FinanceError> {
        if self.club_schedules(schedule.club).any(|s| *s == schedule) {
            return Ok(false);
        }
        self.ledger.opened(schedule.club).ok_or(FinanceError::NotOpen(schedule.club))?;
        if schedule.from > schedule.until {
            return Err(FinanceError::ScheduleOverlap(schedule.club));
        }
        for (&code, amount) in &schedule.annual {
            let account = chart::lookup(code).ok_or(FinanceError::UnknownAccount(code))?;
            if !matches!(account.kind, chart::Kind::Revenue | chart::Kind::Expense) {
                return Err(FinanceError::NotRevenueOrExpense(code));
            }
            if amount.pence() < 0 {
                return Err(FinanceError::NotPositive(*amount));
            }
        }
        if let Some(sponsors) = &schedule.sponsors {
            sponsors.check(schedule.season(), |a| schedule.annual(a)).map_err(FinanceError::BadSponsors)?;
        }
        let overlaps = self
            .club_schedules(schedule.club)
            .any(|s| s.from <= schedule.until && schedule.from <= s.until);
        if overlaps {
            return Err(FinanceError::ScheduleOverlap(schedule.club));
        }
        self.index.entry(schedule.club).or_default().schedules.push(self.schedules.len());
        self.facilities.size(&schedule);
        self.schedules.push(schedule);
        Ok(true)
    }

    /// Set the season turn's figures once (finance plan step F5). Setting the same figures
    /// again changes nothing; other figures are refused.
    pub fn set_turn(&mut self, turn: super::turn::Turn) -> Result<bool, FinanceError> {
        if let Some(current) = &self.turn {
            return if *current == turn { Ok(false) } else { Err(FinanceError::TurnConflict) };
        }
        turn.check().map_err(FinanceError::BadTurn)?;
        for &club in turn.history.keys() {
            self.ledger.opened(club).ok_or(FinanceError::NotOpen(club))?;
        }
        self.turn = Some(turn);
        Ok(true)
    }

    /// Keep a board's ruling. One key has one ruling, so a repeat changes nothing.
    pub fn rule(&mut self, ruling: super::approval::Ruling) -> Result<bool, FinanceError> {
        self.ledger.opened(ruling.club).ok_or(FinanceError::NotOpen(ruling.club))?;
        if !self.ruled.insert(ruling.key.clone()) {
            return Ok(false);
        }
        self.rulings.push(ruling);
        Ok(true)
    }

    /// Every club with an owner, and him.
    pub fn owners(&self) -> impl Iterator<Item = (ClubId, &super::owner::Owner)> {
        self.owners.iter().map(|(&club, owner)| (club, owner))
    }

    /// Every ruling the boards have kept, in order.
    pub fn rulings(&self) -> &[super::approval::Ruling] {
        &self.rulings
    }

    pub fn turn(&self) -> Option<&super::turn::Turn> {
        self.turn.as_ref()
    }

    /// Hold money for a deal. The same terms again change nothing; other terms under the
    /// same key replace the hold in one step, so a counteroffer never leaves two.
    pub fn reserve(&mut self, reservation: super::forecast::Reservation) -> Result<bool, FinanceError> {
        reservation.check().map_err(|e| FinanceError::BadReservation(reservation.key.clone(), e))?;
        self.ledger.opened(reservation.club).ok_or(FinanceError::NotOpen(reservation.club))?;
        if let Some(held) = self.reservations.get(&reservation.key) {
            if *held == reservation {
                return Ok(false);
            }
            if held.club != reservation.club {
                return Err(FinanceError::KeyConflict(reservation.key));
            }
        }
        self.reservations.insert(reservation.key.clone(), reservation);
        Ok(true)
    }

    /// Release a hold: the deal was withdrawn, refused, expired or done.
    pub fn release(&mut self, key: &str) -> Result<(), FinanceError> {
        self.reservations.remove(key).map(|_| ()).ok_or_else(|| FinanceError::NoReservation(key.to_string()))
    }

    /// A club's live reservations, by key.
    pub fn reservations(&self, club: ClubId) -> impl Iterator<Item = &super::forecast::Reservation> {
        self.reservations.values().filter(move |r| r.club == club)
    }

    pub fn obligations(&self) -> &[Obligation] {
        &self.obligations
    }

    pub fn obligation(&self, id: ObligationId) -> Option<&Obligation> {
        self.obligations.get(id.0 as usize)
    }

    pub fn obligation_by_key(&self, key: &str) -> Option<&Obligation> {
        self.keys.get(key).and_then(|&id| self.obligation(id))
    }

    /// Every obligation of `club`, by id.
    pub fn obligations_of(&self, club: ClubId) -> impl Iterator<Item = &Obligation> {
        let ids = self.index.get(&club).map_or(&[][..], |c| c.obligations.as_slice());
        ids.iter().map(|&id| &self.obligations[id.0 as usize])
    }

    /// The obligations of `club` with something still owed, by id.
    pub fn open_obligations(&self, club: ClubId) -> impl Iterator<Item = &Obligation> {
        let ids = self.index.get(&club).into_iter().flat_map(|c| &c.open);
        ids.map(|&id| &self.obligations[id.0 as usize])
    }

    /// The obligations due by `day`, overdue ones included, with something still owed.
    pub fn due_by(&self, day: NaiveDate) -> impl Iterator<Item = &Obligation> {
        self.due.range(..=day).flat_map(|(_, ids)| ids).map(|&id| &self.obligations[id.0 as usize])
    }

    /// The obligations that fall due on `day` with something still owed, by id.
    pub fn due_on(&self, day: NaiveDate) -> impl Iterator<Item = &Obligation> {
        self.due.get(&day).into_iter().flatten().map(|&id| &self.obligations[id.0 as usize])
    }

    /// The obligation a settlement or adjustment journal moved.
    pub fn moved_by(&self, journal: JournalId) -> Option<&Obligation> {
        self.moved.get(&journal).map(|&id| &self.obligations[id.0 as usize])
    }

    /// Add a new obligation and index it.
    fn push_obligation(&mut self, ob: Obligation) {
        let (id, club, due) = (ob.id, ob.club, ob.due);
        let owed = signed(ob.side, ob.amount);
        let index = self.index.entry(club).or_default();
        index.obligations.push(id);
        index.open.insert(id);
        *index.subledger.entry((ob.account, ob.party)).or_default() += owed;
        self.due.entry(due).or_default().insert(id);
        self.keys.insert(ob.key.clone(), id);
        self.obligations.push(ob);
    }

    /// Opens the club's books with no inherited obligations, so no control balances.
    pub fn open(&mut self, request: Request) -> Result<Receipt, FinanceError> {
        self.open_with(request, &[])
    }

    /// Opens the club's books. Every control balance in the opening journal must be
    /// exactly the obligations it inherits, account by account and party by party, so the
    /// subledger reconciles from the first day. A retry must name the same obligations.
    pub fn open_with(&mut self, request: Request, inherited: &[Inherited]) -> Result<Receipt, FinanceError> {
        let mut lines: BTreeMap<(u16, Party), i64> = BTreeMap::new();
        for line in &request.lines {
            if chart::lookup(line.account).is_some_and(|a| a.control) {
                let party = line.party.ok_or(FinanceError::MissingParty(line.account))?;
                let entry = lines.entry((line.account, party)).or_default();
                *entry = entry.checked_add(line.amount.pence()).ok_or(FinanceError::Overflow)?;
            }
        }
        let mut owed: BTreeMap<(u16, Party), i64> = BTreeMap::new();
        let mut keys = HashSet::new();
        for item in inherited {
            let account = chart::lookup(item.account).ok_or(FinanceError::UnknownAccount(item.account))?;
            if !account.control {
                return Err(FinanceError::NotControl(item.account));
            }
            if !item.amount.is_positive() {
                return Err(FinanceError::NotPositive(item.amount));
            }
            if item.key.is_empty() {
                return Err(FinanceError::MissingKey);
            }
            if !keys.insert(item.key.as_str()) {
                return Err(FinanceError::KeyConflict(item.key.clone()));
            }
            let signed = match item.side {
                Side::Receivable => item.amount.pence(),
                Side::Payable => -item.amount.pence(),
            };
            let entry = owed.entry((item.account, item.party)).or_default();
            *entry = entry.checked_add(signed).ok_or(FinanceError::Overflow)?;
        }
        lines.retain(|_, pence| *pence != 0);
        if lines != owed {
            let differing = lines.keys().chain(owed.keys()).collect::<HashSet<_>>().into_iter();
            return Err(FinanceError::Unreconciled(
                differing.filter(|key| lines.get(key) != owed.get(key)).count(),
            ));
        }
        if let Some(journal) = self.ledger.by_key(&request.key) {
            // A retry: the journal and every obligation it raised must be the same.
            let raised: Vec<&Obligation> = self.obligations.iter().filter(|o| o.raised == journal.id).collect();
            let same = raised.len() == inherited.len()
                && inherited.iter().all(|item| {
                    self.obligation_by_key(&item.key).is_some_and(|o| {
                        o.raised == journal.id
                            && (o.side, o.kind, o.account, o.party, o.amount, o.due)
                                == (item.side, item.kind, item.account, item.party, item.amount, item.due)
                    })
                });
            if !same {
                return Err(FinanceError::KeyConflict(request.key.clone()));
            }
            return self.ledger.open(request);
        }
        if let Some(item) = inherited.iter().find(|item| self.keys.contains_key(&item.key)) {
            return Err(FinanceError::KeyConflict(item.key.clone()));
        }
        let club = request.club;
        let receipt = self.ledger.open(request)?;
        for item in inherited {
            let id = ObligationId(self.obligations.len() as u32);
            self.push_obligation(Obligation {
                id,
                key: item.key.clone(),
                club,
                side: item.side,
                kind: item.kind,
                account: item.account,
                party: item.party,
                due: item.due,
                amount: item.amount,
                raised: receipt.journal,
                settlements: Vec::new(),
                adjustments: Vec::new(),
            });
        }
        Ok(receipt)
    }

    /// Posts a journal that touches no control account (interest paid in cash, a cash
    /// sale, an owner's equity injection).
    pub fn post(&mut self, request: Request) -> Result<Receipt, FinanceError> {
        reject_control(&request)?;
        let funding = (request.reason == Reason::OwnerFunding).then(|| {
            let cash: i128 = request.lines.iter().filter(|l| l.account == chart::CASH).map(|l| i128::from(l.amount.pence())).sum();
            (request.club, request.effective, cash)
        });
        let receipt = self.ledger.post(request)?;
        if let Some((club, day, cash)) = funding
            && !receipt.retry
        {
            self.funding.entry(club).or_default().push((day, cash));
        }
        Ok(receipt)
    }

    /// Set a club's owner. The same owner again changes nothing; another replaces him.
    pub fn set_owner(&mut self, club: ClubId, owner: super::owner::Owner) -> Result<bool, FinanceError> {
        owner.check().map_err(|e| FinanceError::BadOwner(club, e))?;
        self.ledger.opened(club).ok_or(FinanceError::NotOpen(club))?;
        if self.owners.get(&club) == Some(&owner) {
            return Ok(false);
        }
        self.owners.insert(club, owner);
        Ok(true)
    }

    pub fn owner(&self, club: ClubId) -> Option<&super::owner::Owner> {
        self.owners.get(&club)
    }

    /// What the club's owner has put in, by day.
    pub fn funding(&self, club: ClubId) -> &[(NaiveDate, i128)] {
        self.funding.get(&club).map_or(&[], Vec::as_slice)
    }

    /// Count what a club's owner has put in from nothing again, or from `first`: a new one
    /// has his own history.
    pub(super) fn restart_funding(&mut self, club: ClubId, first: Option<(NaiveDate, i128)>) {
        self.funding.insert(club, first.into_iter().collect());
    }

    pub fn raise(&mut self, raise: Raise) -> Result<ObligationId, FinanceError> {
        let account = chart::lookup(raise.account).ok_or(FinanceError::UnknownAccount(raise.account))?;
        if !account.control {
            return Err(FinanceError::NotControl(raise.account));
        }
        if !raise.amount.is_positive() {
            return Err(FinanceError::NotPositive(raise.amount));
        }
        let request = raise.request();
        if let Some(&id) = self.keys.get(&raise.key) {
            // A retry must match the obligation as well as the journal.
            let existing = &self.obligations[id.0 as usize];
            let same = existing.due == raise.due && existing.kind == raise.kind && existing.side == raise.side;
            if !same {
                return Err(FinanceError::KeyConflict(raise.key));
            }
            self.ledger.post(request)?;
            return Ok(id);
        }
        let receipt = self.ledger.post(request)?;
        let id = ObligationId(self.obligations.len() as u32);
        self.push_obligation(Obligation {
            id,
            key: raise.key,
            club: raise.club,
            side: raise.side,
            kind: raise.kind,
            account: raise.account,
            party: raise.party,
            due: raise.due,
            amount: raise.amount,
            raised: receipt.journal,
            settlements: Vec::new(),
            adjustments: Vec::new(),
        });
        Ok(id)
    }

    /// Cash moves against an obligation, wholly or in part.
    pub fn settle(
        &mut self,
        key: &str,
        id: ObligationId,
        amount: Pence,
        date: NaiveDate,
    ) -> Result<Receipt, FinanceError> {
        let ob = self.obligation(id).ok_or(FinanceError::UnknownObligation(id))?;
        let control = Line { account: ob.account, amount, party: Some(ob.party), player: None };
        let cash = Line::debit(chart::CASH, amount);
        let (reason, lines) = match ob.side {
            Side::Receivable => (Reason::Receipt, vec![cash, Line { amount: negate(amount), ..control }]),
            Side::Payable => (Reason::Payment, vec![control, Line { amount: negate(amount), ..cash }]),
        };
        let request = Request {
            key: key.to_string(),
            club: ob.club,
            currency: Currency::Gbp,
            effective: date,
            reason,
            memo: format!("settles {}", ob.key),
            lines,
            reverses: None,
        };
        self.movement(id, request, amount, date, false)
    }

    /// Reduces what is owed by reversing part of the journal that raised it: a credit note
    /// on a receivable, a waived payable.
    pub fn adjust(
        &mut self,
        key: &str,
        id: ObligationId,
        amount: Pence,
        date: NaiveDate,
        memo: &str,
    ) -> Result<Receipt, FinanceError> {
        let ob = self.obligation(id).ok_or(FinanceError::UnknownObligation(id))?;
        let raised = &self.ledger.journal(ob.raised).expect("an obligation's journal exists").request;
        // An inherited obligation has no single counter line: reducing it corrects the
        // opening equity, and it reverses nothing posted in the career.
        let inherited = raised.reason == Reason::Opening;
        let counter = if inherited {
            chart::RETAINED_EARNINGS
        } else {
            raised
                .lines
                .iter()
                .find(|l| l.account != ob.account)
                .expect("a raising journal has a counter line")
                .account
        };
        let control = Line { account: ob.account, amount, party: Some(ob.party), player: None };
        let other = Line::debit(counter, amount);
        let lines = match ob.side {
            Side::Receivable => vec![other, Line { amount: negate(amount), ..control }],
            Side::Payable => vec![control, Line { amount: negate(amount), ..other }],
        };
        let request = Request {
            key: key.to_string(),
            club: ob.club,
            currency: Currency::Gbp,
            effective: date,
            reason: Reason::Correction,
            memo: memo.to_string(),
            lines,
            reverses: (!inherited).then_some(ob.raised),
        };
        self.movement(id, request, amount, date, true)
    }

    /// Writes off what a creditor will never be paid: the debt goes to other income, and
    /// the cost it was raised for stands.
    pub fn write_off(&mut self, key: &str, id: ObligationId, amount: Pence, date: NaiveDate) -> Result<Receipt, FinanceError> {
        let ob = self.obligation(id).ok_or(FinanceError::UnknownObligation(id))?;
        if ob.side != Side::Payable {
            return Err(FinanceError::NotPayable(id));
        }
        let request = Request {
            key: key.to_string(),
            club: ob.club,
            currency: Currency::Gbp,
            effective: date,
            reason: Reason::WrittenOff,
            memo: format!("writes off {}", ob.key),
            lines: vec![Line::debit(ob.account, amount).with(ob.party), Line::credit(4900, amount)],
            reverses: None,
        };
        self.movement(id, request, amount, date, true)
    }

    fn movement(
        &mut self,
        id: ObligationId,
        request: Request,
        amount: Pence,
        date: NaiveDate,
        adjustment: bool,
    ) -> Result<Receipt, FinanceError> {
        if !amount.is_positive() {
            return Err(FinanceError::NotPositive(amount));
        }
        let ob = &self.obligations[id.0 as usize];
        let already = ob.settlements.iter().chain(&ob.adjustments).any(|m| {
            self.ledger.journal(m.journal).is_some_and(|j| j.request.key == request.key)
        });
        if !already && amount > ob.outstanding() {
            return Err(FinanceError::OverSettlement { obligation: id, outstanding: ob.outstanding() });
        }
        if date < self.ledger.journal(ob.raised).expect("raised").request.effective {
            return Err(FinanceError::BeforeRaised(id));
        }
        let receipt = self.ledger.post(request)?;
        if !receipt.retry {
            let ob = &mut self.obligations[id.0 as usize];
            let movement = Movement { journal: receipt.journal, date, amount };
            if adjustment {
                ob.adjustments.push(movement);
            } else {
                ob.settlements.push(movement);
            }
            self.moved.insert(receipt.journal, id);
            let index = self.index.get_mut(&ob.club).expect("an obligation's club is indexed");
            *index.subledger.entry((ob.account, ob.party)).or_default() -= signed(ob.side, amount);
            if ob.outstanding().is_zero() {
                index.open.remove(&id);
                if let Some(ids) = self.due.get_mut(&ob.due) {
                    ids.remove(&id);
                    if ids.is_empty() {
                        self.due.remove(&ob.due);
                    }
                }
            }
        }
        Ok(receipt)
    }

    /// Every control balance against the open obligations behind it. An empty result means
    /// the subledger reconciles.
    pub fn reconcile(&self, club: ClubId) -> Vec<Mismatch> {
        let empty = BTreeMap::new();
        let ledger = self.ledger.control_balances(club).unwrap_or(&empty);
        let subledger = self.index.get(&club).map_or(&empty, |c| &c.subledger);
        mismatches(ledger, subledger)
    }

    /// Closes the open period once the subledger reconciles.
    pub fn close(&mut self, club: ClubId, period: Period) -> Result<CloseReceipt, FinanceError> {
        let mismatches = self.reconcile(club);
        if !mismatches.is_empty() {
            return Err(FinanceError::Unreconciled(mismatches.len()));
        }
        self.ledger.close(club, period)
    }

    /// What the books showed as owed at the end of `date`: movements dated by then and
    /// recorded in that date's period or earlier. A correction dated into a closed month
    /// is recorded later, so it does not rewrite that month's ageing.
    pub fn outstanding_known(&self, ob: &Obligation, date: NaiveDate) -> Pence {
        let period = Period::of(date);
        let known = |m: &&Movement| {
            m.date <= date && self.ledger.journal(m.journal).is_some_and(|j| j.period <= period)
        };
        let moved: i64 = ob.settlements.iter().chain(&ob.adjustments).filter(known).map(|m| m.amount.pence()).sum();
        Pence::new(ob.amount.pence() - moved)
    }

    /// Open obligations at the end of `date` as the books showed them, oldest due first,
    /// with days past due.
    pub fn ageing(&self, club: ClubId, date: NaiveDate) -> Vec<(&Obligation, Pence, i64)> {
        let mut rows: Vec<_> = self
            .obligations_of(club)
            .filter(|o| self.ledger.journal(o.raised).is_some_and(|j| j.request.effective <= date))
            .map(|o| {
                let left = self.outstanding_known(o, date);
                let late = if date > o.due { (date - o.due).num_days() } else { 0 };
                (o, left, late)
            })
            .filter(|(_, left, _)| !left.is_zero())
            .collect();
        rows.sort_by_key(|(o, _, _)| (o.due, o.id));
        rows
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mismatch {
    pub account: u16,
    pub party: Party,
    pub ledger: Pence,
    pub obligations: Pence,
}

fn mismatches(ledger: &BTreeMap<(u16, Party), i128>, subledger: &BTreeMap<(u16, Party), i128>) -> Vec<Mismatch> {
    if ledger == subledger {
        return Vec::new();
    }
    let keys: BTreeSet<(u16, Party)> = ledger.keys().chain(subledger.keys()).copied().collect();
    keys.into_iter()
        .filter_map(|key| {
            let l = ledger.get(&key).copied().unwrap_or(0);
            let s = subledger.get(&key).copied().unwrap_or(0);
            (l != s).then_some(Mismatch {
                account: key.0,
                party: key.1,
                ledger: Pence::new(l as i64),
                obligations: Pence::new(s as i64),
            })
        })
        .collect()
}

/// An obligation's amount as the control account carries it.
fn signed(side: Side, amount: Pence) -> i128 {
    match side {
        Side::Receivable => i128::from(amount.pence()),
        Side::Payable => -i128::from(amount.pence()),
    }
}

fn negate(amount: Pence) -> Pence {
    Pence::new(-amount.pence())
}

fn reject_control(request: &Request) -> Result<(), FinanceError> {
    for line in &request.lines {
        if chart::lookup(line.account).is_some_and(|a| a.control) {
            return Err(FinanceError::ControlAccount(line.account));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::fixture::{self, Branch};

    /// Every index and running balance equals what a scan of the journals and
    /// obligations gives.
    pub(crate) fn assert_indexes_match_a_scan(books: &Books) {
        let ledger = books.ledger();
        let clubs: BTreeSet<ClubId> = ledger.journals().iter().map(|j| j.request.club).collect();
        for &club in &clubs {
            let journals: Vec<_> = ledger.journals().iter().filter(|j| j.request.club == club).collect();
            assert_eq!(ledger.journals_of(club).collect::<Vec<_>>(), journals);
            let mut balances: BTreeMap<u16, i128> = BTreeMap::new();
            let mut control: BTreeMap<(u16, Party), i128> = BTreeMap::new();
            for line in journals.iter().flat_map(|j| &j.request.lines) {
                *balances.entry(line.account).or_default() += i128::from(line.amount.pence());
                if chart::lookup(line.account).is_some_and(|a| a.control) {
                    *control.entry((line.account, line.party.unwrap())).or_default() += i128::from(line.amount.pence());
                }
            }
            for (&account, &balance) in &balances {
                assert_eq!(ledger.balance(club, account), balance, "club {club} account {account}");
            }
            let mine: Vec<_> = books.obligations().iter().filter(|o| o.club == club).collect();
            assert_eq!(books.obligations_of(club).collect::<Vec<_>>(), mine);
            let open: Vec<_> = mine.iter().copied().filter(|o| !o.outstanding().is_zero()).collect();
            assert_eq!(books.open_obligations(club).collect::<Vec<_>>(), open);
            let mut subledger: BTreeMap<(u16, Party), i128> = BTreeMap::new();
            for ob in &mine {
                *subledger.entry((ob.account, ob.party)).or_default() += signed(ob.side, ob.outstanding());
            }
            assert_eq!(books.reconcile(club), mismatches(&control, &subledger));
            for close in ledger.closes(club) {
                let recorded = journals.iter().copied().filter(|j| j.period == close.period);
                assert_eq!(close.digest, crate::finance::ledger::digest(recorded));
            }
        }
        let due: BTreeSet<NaiveDate> = books.obligations().iter().map(|o| o.due).collect();
        for day in due {
            let expected: Vec<_> = books.obligations().iter().filter(|o| o.due == day && !o.outstanding().is_zero()).collect();
            assert_eq!(books.due_on(day).collect::<Vec<_>>(), expected, "{day}");
        }
        for ob in books.obligations() {
            for movement in ob.settlements.iter().chain(&ob.adjustments) {
                assert_eq!(books.moved_by(movement.journal).map(|o| o.id), Some(ob.id));
            }
        }
    }

    #[test]
    fn running_balances_equal_a_scan_after_every_command() {
        for branch in [Branch::Main, Branch::Correction] {
            let mut books = Books::new();
            for command in fixture::commands(branch, fixture::CLUB) {
                books.apply(&command).unwrap();
                assert_indexes_match_a_scan(&books);
            }
        }
    }
}
