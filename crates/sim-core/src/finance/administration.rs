//! A club in administration, on its books (finance plan step F11, regulation model 3;
//! `rules::insolvency` has the figures, and `world::regulate::insolvency` the days).
//!
//! The books keep each process: when it began, what the club owed and to whom, what the
//! buyer in waiting has lent it, and how it was sold. Three sorts of creditor count apart:
//! football's own, the bank, and everybody else, whose old debts are frozen until the sale
//! pays part of them and writes off the rest.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::FinanceError;
use super::books::{Books, Kind, Obligation, Side};
use super::chart;
use super::ledger::{ClubId, Currency, Line, Party, Reason, Receipt, Request};
use super::money::Pence;
use super::owner::Owner;
use super::regulator::Authority;

/// Every player's agent (`world::market`).
pub const AGENTS: Party = Party::External(9_002);
/// The buyer in waiting, who lends to the club before it is his.
const BUYER: Party = Party::Lender(9_003);
/// Debt a sale pays in full (the bank's loans and facility), and debt it does not (the
/// owner's and other related parties').
const BANK: [u16; 2] = [2100, 2105];
const OWNERS: [u16; 2] = [2110, 2120];
const WRITTEN_OFF: u16 = 4900;
const BRIDGE: u16 = 2120;
const EQUITY: u16 = 3200;

/// How a creditor is paid at the sale.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Creditor {
    /// The leagues, other clubs, and the squad and staff: in full.
    Football,
    /// Secured: in full.
    Bank,
    /// Everybody else: a share.
    Rest,
}

/// The bills whose lateness the leagues act on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Watched {
    Wages,
    /// The tax on them.
    Tax,
    /// An instalment to a club; English if it is in this world.
    Transfer { english: bool },
}

/// Who `bill` is owed to.
pub fn creditor(bill: &Obligation) -> Creditor {
    let league = matches!(bill.party, Party::Authority(id) if super::regulator::is_football(id));
    match (bill.kind, bill.party) {
        (_, Party::Lender(_)) => Creditor::Bank,
        (Kind::Wages | Kind::Fine, _) => Creditor::Football,
        (Kind::TransferFee, party) if party != AGENTS => Creditor::Football,
        _ if league => Creditor::Football,
        _ => Creditor::Rest,
    }
}

/// Whether the leagues watch a bill, and as what.
pub fn watched(bill: &Obligation) -> Option<Watched> {
    if bill.side != Side::Payable {
        return None;
    }
    match (bill.kind, bill.party) {
        (Kind::Wages, _) | (Kind::TransferFee, Party::Staff) => Some(Watched::Wages),
        (Kind::Tax, _) => Some(Watched::Tax),
        (Kind::TransferFee, AGENTS) => None,
        (Kind::TransferFee, party) => Some(Watched::Transfer { english: matches!(party, Party::Club(_)) }),
        _ => None,
    }
}

/// An amount for each sort of creditor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Owed {
    pub football: Pence,
    pub bank: Pence,
    pub rest: Pence,
}

impl Owed {
    pub fn total(&self) -> i128 {
        [self.football, self.bank, self.rest].iter().map(|p| i128::from(p.pence())).sum()
    }

    fn add(&mut self, creditor: Creditor, amount: i128) -> Result<(), FinanceError> {
        let part = match creditor {
            Creditor::Football => &mut self.football,
            Creditor::Bank => &mut self.bank,
            Creditor::Rest => &mut self.rest,
        };
        *part = part.checked_add(pence(amount)?)?;
        Ok(())
    }
}

fn pence(amount: i128) -> Result<Pence, FinanceError> {
    i64::try_from(amount).map(Pence::new).map_err(|_| FinanceError::Overflow)
}

/// How a process ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sale {
    #[serde(with = "super::date")]
    pub date: NaiveDate,
    /// Who bought the club.
    pub owner: Owner,
    /// What he put in to pay its creditors, his loans to it apart.
    pub capital: Pence,
    /// What each sort of creditor was paid that day.
    pub paid: Owed,
    /// The bills since it went in that were still unpaid, paid in full.
    pub since: Pence,
    /// What `paid.rest` was paid on: the other part was written off.
    pub claimed: Pence,
}

impl Sale {
    /// What the rest got in the pound, in hundredths of a penny; `None` if nothing was owed.
    pub fn in_the_pound(&self) -> Option<i64> {
        let claimed = i128::from(self.claimed.pence());
        (claimed > 0).then(|| (i128::from(self.paid.rest.pence()) * 10_000 / claimed) as i64)
    }
}

/// One club's time in administration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Process {
    pub club: ClubId,
    pub entered: NaiveDate,
    /// What the club owed that day, due or not.
    pub owed: Owed,
    /// What the buyer in waiting has lent it.
    pub lent: Pence,
    pub sale: Option<Sale>,
}

impl Process {
    /// What its keys start with.
    pub fn key(&self) -> String {
        key(self.club, self.entered)
    }
}

pub fn key(club: ClubId, entered: NaiveDate) -> String {
    format!("administration/{club}/{entered}")
}

/// A debt of the club's.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Debt {
    /// The obligation with this key.
    Bill(String),
    /// What it owes on a loan account.
    Loan { account: u16, party: Option<Party> },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Claim {
    pub debt: Debt,
    pub creditor: Creditor,
    pub owed: i128,
    /// The day a bill was raised and the day it falls due.
    pub bill: Option<(NaiveDate, NaiveDate)>,
}

impl Books {
    /// Every process there has been, in order.
    pub fn administrations(&self) -> &[Process] {
        &self.processes
    }

    /// The process `club` is in, if it is in one.
    pub fn in_administration(&self, club: ClubId) -> Option<&Process> {
        self.processes.iter().find(|p| p.club == club && p.sale.is_none())
    }

    /// The day a bill was raised, or taken over when the books opened.
    pub fn raised_on(&self, bill: &Obligation) -> NaiveDate {
        self.ledger().journal(bill.raised).expect("an obligation's journal exists").request.effective
    }

    /// Whether `bill` is one a club in administration may not pay: from before the day it
    /// went in, and owed neither to football nor to the bank.
    pub fn frozen(&self, bill: &Obligation) -> bool {
        bill.side == Side::Payable
            && creditor(bill) == Creditor::Rest
            && self.in_administration(bill.club).is_some_and(|p| self.raised_on(bill) <= p.entered)
    }

    /// Everything `club` owes, the buyer in waiting's loans apart: its bills by id, then its
    /// loans.
    pub fn claims(&self, club: ClubId) -> Vec<Claim> {
        let bills = self.open_obligations(club).filter(|o| o.side == Side::Payable && o.outstanding().is_positive());
        let mut out: Vec<Claim> = bills
            .map(|o| Claim {
                debt: Debt::Bill(o.key.clone()),
                creditor: creditor(o),
                owed: i128::from(o.outstanding().pence()),
                bill: Some((self.raised_on(o), o.due)),
            })
            .collect();
        let mut loans: BTreeMap<(u16, Option<Party>), i128> = BTreeMap::new();
        for journal in self.ledger().journals_of(club) {
            for line in &journal.request.lines {
                if (BANK.contains(&line.account) || OWNERS.contains(&line.account)) && line.party != Some(BUYER) {
                    *loans.entry((line.account, line.party)).or_default() -= i128::from(line.amount.pence());
                }
            }
        }
        out.extend(loans.into_iter().filter(|&(_, owed)| owed > 0).map(|((account, party), owed)| Claim {
            debt: Debt::Loan { account, party },
            creditor: if BANK.contains(&account) { Creditor::Bank } else { Creditor::Rest },
            owed,
            bill: None,
        }));
        out
    }

    /// Put a club in administration: what it owes that day is kept with the process.
    pub(super) fn enter_administration(&mut self, club: ClubId, date: NaiveDate) -> Result<bool, FinanceError> {
        let opened = self.ledger().opened(club).ok_or(FinanceError::NotOpen(club))?;
        if self.processes.iter().any(|p| (p.club, p.entered) == (club, date)) {
            return Ok(false);
        }
        if self.in_administration(club).is_some() {
            return Err(FinanceError::BadAdministration(club, "it is in administration already".into()));
        }
        if date < opened {
            return Err(FinanceError::BeforeOpening { date, opened });
        }
        let mut owed = Owed::default();
        for claim in self.claims(club) {
            owed.add(claim.creditor, claim.owed)?;
        }
        self.processes.push(Process { club, entered: date, owed, lent: Pence::ZERO, sale: None });
        // Its owner has nothing left to sell.
        self.listings.remove(&club);
        Ok(true)
    }

    fn process_mut(&mut self, club: ClubId, date: NaiveDate) -> Result<&mut Process, FinanceError> {
        let process = self.processes.iter_mut().find(|p| p.club == club && p.sale.is_none());
        match process {
            Some(process) if process.entered <= date => Ok(process),
            Some(_) => Err(FinanceError::BadAdministration(club, format!("it is not in administration on {date}"))),
            None => Err(FinanceError::BadAdministration(club, "it is not in administration".into())),
        }
    }

    /// The buyer in waiting lends the club money: a loan, never a grant.
    pub(super) fn bridge(&mut self, club: ClubId, date: NaiveDate, amount: Pence) -> Result<Receipt, FinanceError> {
        let key = self.process_mut(club, date)?.key();
        let receipt = self.post(Request {
            key: format!("{key}/loan/{date}"),
            club,
            currency: Currency::Gbp,
            effective: date,
            reason: Reason::Borrowing,
            memo: "lent by the club's prospective buyer".into(),
            lines: vec![Line::debit(chart::CASH, amount), Line::credit(BRIDGE, amount).with(BUYER)],
            reverses: None,
        })?;
        if !receipt.retry {
            let process = self.process_mut(club, date)?;
            process.lent = process.lent.checked_add(amount)?;
        }
        Ok(receipt)
    }

    /// The club is sold: its owner is replaced, and the new one's giving is counted from
    /// here, his loans before the sale included.
    pub(super) fn take_over(&mut self, club: ClubId, sale: &Sale) -> Result<bool, FinanceError> {
        if self.processes.iter().any(|p| p.club == club && p.sale.as_ref() == Some(sale)) {
            return Ok(false);
        }
        sale.owner.check().map_err(|e| FinanceError::BadOwner(club, e))?;
        let process = self.process_mut(club, sale.date)?;
        process.sale = Some(*sale);
        let lent = i128::from(process.lent.pence());
        self.hand_over(club, sale.date, sale.owner, None)?;
        self.restart_funding(club, (lent > 0).then_some((sale.date, lent)));
        Ok(true)
    }

    /// The journals that settle a sale's loans: the buyer's money as capital, and what he
    /// lent before it turned into capital too.
    pub fn sale_capital(process: &Process, sale: &Sale) -> Vec<Request> {
        let request = |what: &str, reason, memo: &str, lines| Request {
            key: format!("{}/{what}", process.key()),
            club: process.club,
            currency: Currency::Gbp,
            effective: sale.date,
            reason,
            memo: memo.into(),
            lines,
            reverses: None,
        };
        let mut out = Vec::new();
        if sale.capital.is_positive() {
            let lines = vec![Line::debit(chart::CASH, sale.capital), Line::credit(EQUITY, sale.capital)];
            out.push(request("capital", Reason::OwnerFunding, "the club's buyer pays its creditors", lines));
        }
        if process.lent.is_positive() {
            let lines = vec![Line::debit(BRIDGE, process.lent).with(BUYER), Line::credit(EQUITY, process.lent)];
            out.push(request("converted", Reason::Capital, "the buyer's loans turned into capital", lines));
        }
        out
    }

    /// The journal that pays `paid` on a loan account and writes off the rest of `owed`.
    pub fn settle_loan(process: &Process, date: NaiveDate, account: u16, party: Option<Party>, owed: i128, paid: i128)
        -> Result<Request, FinanceError> {
        let debt = Line { party, ..Line::debit(account, pence(owed)?) };
        let parts = [(chart::CASH, paid), (WRITTEN_OFF, owed - paid)];
        let mut lines = vec![debt];
        for (account, amount) in parts.into_iter().filter(|&(_, amount)| amount > 0) {
            lines.push(Line::credit(account, pence(amount)?));
        }
        let lender = match party {
            Some(Party::Owner(id) | Party::Lender(id)) => format!("/{id}"),
            _ => String::new(),
        };
        Ok(Request {
            key: format!("{}/{account}{lender}", process.key()),
            club: process.club,
            currency: Currency::Gbp,
            effective: date,
            reason: if paid > 0 { Reason::Payment } else { Reason::WrittenOff },
            memo: "settled when the club was sold".into(),
            lines,
            reverses: None,
        })
    }
}

/// Whose rules a division's clubs are under.
pub fn authority(division: u8) -> Authority {
    if division == 1 { Authority::PremierLeague } else { Authority::Efl }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::books::{Inherited, Raise};
    use crate::finance::command::Command;
    use crate::finance::owner::OwnerKind;

    const CLUB: ClubId = 901;
    const STAFF: Party = Party::Staff;
    const HMRC: Party = Party::Authority(1);

    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    /// Thousands of pounds.
    fn k(thousands: i64) -> Pence {
        Pence::new(thousands * 100_000)
    }

    fn owner(kind: OwnerKind, wealth: i64) -> Owner {
        Owner { kind, wealth: k(wealth), stance: 8_500, ambition: 0 }
    }

    /// £1m in cash and a £9m ground, against £2.05m of bills, £2.5m owed to the bank and
    /// £4m to the owner: £1.45m of its own.
    fn opened() -> Books {
        let bill = |key: &str, kind, account, party, amount, due| Inherited {
            key: key.into(), side: Side::Payable, kind, account, party, amount: k(amount), due,
        };
        let bills = vec![
            bill("wages", Kind::Wages, 2020, STAFF, 300, d(2026, 7, 28)),
            bill("tax", Kind::Tax, 2000, HMRC, 100, d(2026, 7, 22)),
            bill("instalment", Kind::TransferFee, 2010, Party::External(50), 1_000, d(2027, 1, 10)),
            bill("agent", Kind::TransferFee, 2010, AGENTS, 200, d(2026, 12, 1)),
            bill("league", Kind::Other, 2000, Party::Authority(3), 50, d(2026, 8, 1)),
            bill("shops", Kind::Other, 2000, Party::External(9_001), 400, d(2026, 8, 1)),
        ];
        let mut lines = vec![
            Line::debit(1000, k(1_000)),
            Line::debit(1300, k(9_000)),
            Line::credit(2100, k(2_000)).with(Party::Lender(CLUB)),
            Line::credit(2105, k(500)),
            Line::credit(2110, k(4_000)).with(Party::Owner(CLUB)),
            Line::credit(3000, k(1_450)),
        ];
        lines.extend(bills.iter().map(|b| Line::credit(b.account, b.amount).with(b.party)));
        let mut books = Books::new();
        let request = Request {
            key: "open".into(), club: CLUB, currency: Currency::Gbp, effective: d(2026, 7, 1),
            reason: Reason::Opening, memo: String::new(), lines, reverses: None,
        };
        books.apply(&Command::Open { request, inherited: bills }).unwrap();
        books.apply(&Command::Owner { club: CLUB, owner: owner(OwnerKind::LocalBusiness, 10_000) }).unwrap();
        books
    }

    fn enter(books: &mut Books, date: NaiveDate) -> Result<bool, FinanceError> {
        books.apply(&Command::Administration { club: CLUB, date }).map(|outcome| outcome.changed())
    }

    /// Football is owed 300 + 1,000 + 50, the bank 2,000 + 500, and the rest 100 + 200 +
    /// 400 and the owner's 4,000 (£k).
    #[test]
    fn a_process_keeps_what_was_owed_to_whom() {
        let mut books = opened();
        assert!(enter(&mut books, d(2026, 10, 1)).unwrap());
        let process = books.in_administration(CLUB).unwrap();
        assert_eq!(process.owed, Owed { football: k(1_350), bank: k(2_500), rest: k(4_700) });
        assert_eq!(process.owed.total(), i128::from(k(8_550).pence()));
        let watched_by = |key: &str| watched(books.obligation_by_key(key).unwrap());
        assert_eq!(["wages", "tax", "instalment", "agent", "league", "shops"].map(watched_by),
            [Some(Watched::Wages), Some(Watched::Tax), Some(Watched::Transfer { english: false }), None, None, None]);
        let frozen: Vec<&str> = books.obligations().iter().filter(|o| books.frozen(o)).map(|o| o.key.as_str()).collect();
        assert_eq!(frozen, ["tax", "agent", "shops"]);
        // The same day again changes nothing, and another is refused.
        assert!(!enter(&mut books, d(2026, 10, 1)).unwrap());
        assert!(matches!(enter(&mut books, d(2026, 11, 1)), Err(FinanceError::BadAdministration(CLUB, _))));
        // A bill from the next day is not frozen.
        books.apply(&Command::Raise { raise: Raise {
            key: "new".into(), club: CLUB, side: Side::Payable, kind: Kind::Tax, account: 2000, party: HMRC, counter: 5110,
            amount: k(10), effective: d(2026, 10, 2), due: d(2026, 10, 22), reason: Reason::Payroll, memo: String::new(),
        } }).unwrap();
        assert!(!books.frozen(books.obligation_by_key("new").unwrap()));
    }

    #[test]
    fn a_buyer_lends_then_owns_and_the_log_says_so() {
        let mut books = opened();
        let (entered, sold) = (d(2026, 10, 1), d(2026, 12, 1));
        let bridge = |amount, date| Command::Bridge { club: CLUB, date, amount: k(amount) };
        assert!(matches!(books.apply(&bridge(5, entered)), Err(FinanceError::BadAdministration(..))));
        enter(&mut books, entered).unwrap();
        books.apply(&bridge(120, d(2026, 10, 28))).unwrap();
        books.apply(&bridge(80, d(2026, 11, 28))).unwrap();
        assert!(!books.apply(&bridge(80, d(2026, 11, 28))).unwrap().changed());
        let process = books.in_administration(CLUB).unwrap().clone();
        assert_eq!(process.lent, k(200));
        // His loans are no claim of anybody else's.
        assert_eq!(books.claims(CLUB).iter().map(|c| c.owed).sum::<i128>(), process.owed.total());

        // Tax, agent, shops and the owner get 25, 50, 100 and 1,000 of their 4,700.
        let new = owner(OwnerKind::Billionaire, 2_000_000);
        let sale = Sale {
            date: sold, owner: new, capital: k(3_000), since: Pence::ZERO, claimed: k(4_700),
            paid: Owed { football: k(350), bank: k(2_500), rest: k(1_175) },
        };
        assert_eq!(sale.in_the_pound(), Some(2_500));
        books.apply(&Command::Takeover { club: CLUB, sale: Box::new(sale) }).unwrap();
        for request in Books::sale_capital(&process, &sale) {
            books.apply(&Command::Post { request }).unwrap();
        }
        let loan = Books::settle_loan(&process, sold, 2110, Some(Party::Owner(CLUB)), 400_000_000, 100_000_000).unwrap();
        books.apply(&Command::Post { request: loan }).unwrap();
        let settle = Command::Settle { key: "paid".into(), obligation: "shops".into(), amount: k(100), date: sold };
        books.apply(&settle).unwrap();
        let off = |obligation: &str, amount| Command::WriteOff { key: format!("off/{obligation}"), obligation: obligation.into(), amount: k(amount), date: sold };
        assert!(matches!(books.apply(&off("shops", 301)), Err(FinanceError::OverSettlement { .. })));
        books.apply(&off("shops", 300)).unwrap();

        // He is the owner, and has put in his £200,000 of loans and £3m, all this year.
        assert_eq!(books.owner(CLUB), Some(&new));
        assert_eq!(books.funding(CLUB), [(sold, 20_000_000), (sold, 300_000_000)]);
        assert!(books.in_administration(CLUB).is_none() && books.obligation_by_key("shops").unwrap().outstanding().is_zero());
        // £1m + £0.2m + £3m − £1m − £0.1m in cash, and £3m + £0.3m written off.
        let balance = |account: u16| -> i64 {
            let lines = books.ledger().journals_of(CLUB).flat_map(|j| &j.request.lines);
            lines.filter(|l| l.account == account).map(|l| l.amount.pence()).sum()
        };
        assert_eq!([1000, 4900, 3200, 2110, 2120].map(balance), [3_100, -3_300, -3_200, 0, 0].map(|t| k(t).pence()));
        assert!(books.reconcile(CLUB).is_empty());

        let text = serde_json::to_string(books.log()).unwrap();
        let again = Books::replay(&serde_json::from_str::<Vec<Command>>(&text).unwrap()).unwrap();
        assert_eq!(again.administrations(), books.administrations());
        assert_eq!((again.funding(CLUB), again.owner(CLUB)), (books.funding(CLUB), books.owner(CLUB)));
    }
}
