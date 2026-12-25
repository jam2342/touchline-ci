//! The first acceptance fixture (finance plan, "First acceptance fixture"): one fictional
//! club, two months, a fixed list of events. The expected figures in the tests were worked
//! by hand from the plan, not read back from this code.

use chrono::NaiveDate;

use super::books::{Books, Kind, Raise, Side};
use super::command::{Command, Outcome};
use super::ledger::{ClubId, Currency, Line, Party, Period, Reason, Request};
use super::money::Pence;
use super::statements::{self, BalanceSheet, CashFlow, ProfitAndLoss};
use super::FinanceError;

/// The fictional club. Its id is outside every pack's range.
pub const CLUB: ClubId = 9_001;
pub const SPONSOR: Party = Party::Sponsor(1);
pub const BANK: Party = Party::Lender(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Branch {
    /// Collect the sponsor's £120,000 and clear the £20,000 wage arrears in month two.
    Main,
    /// Before collecting, credit £10,000 of the invoice back into closed month one, then
    /// collect £110,000.
    Correction,
}

impl Branch {
    pub fn label(self) -> &'static str {
        match self {
            Branch::Main => "main",
            Branch::Correction => "correction",
        }
    }
}

/// One event of the fixture, in the order it happens.
#[derive(Clone, Debug)]
pub enum Step {
    Open { date: NaiveDate, lines: Vec<Line> },
    Raise(Raise),
    Settle { key: &'static str, obligation: &'static str, pounds: i64, date: NaiveDate },
    Adjust { key: &'static str, obligation: &'static str, pounds: i64, date: NaiveDate, memo: &'static str },
    Post { key: &'static str, date: NaiveDate, reason: Reason, memo: &'static str, lines: Vec<Line> },
    Close { period: Period },
}

impl Step {
    pub fn describe(&self) -> String {
        match self {
            Step::Open { date, .. } => format!("{date}  open the books: £1,000,000 cash, £200,000 bank debt"),
            Step::Raise(r) => format!("{}  {} {} (due {})", r.effective, r.memo, r.amount, r.due),
            Step::Settle { obligation, pounds, date, .. } => {
                format!("{date}  settle {} of {obligation}", gbp(*pounds))
            }
            Step::Adjust { obligation, pounds, date, memo, .. } => {
                format!("{date}  {memo}: {} off {obligation}", gbp(*pounds))
            }
            Step::Post { date, memo, .. } => format!("{date}  {memo}"),
            Step::Close { period } => format!("close {period}"),
        }
    }
}

fn gbp(pounds: i64) -> Pence {
    Pence::new(pounds * 100)
}

fn day(m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, m, d).expect("a fixture date")
}

pub const JULY: Period = Period { year: 2026, month: 7 };
pub const AUGUST: Period = Period { year: 2026, month: 8 };

/// The fixed event list for a branch.
pub fn steps(branch: Branch) -> Vec<Step> {
    let mut steps = vec![
        Step::Open {
            date: day(7, 1),
            lines: vec![
                Line::debit(1000, gbp(1_000_000)),
                Line::credit(2100, gbp(200_000)).with(BANK),
                Line::credit(3100, gbp(800_000)),
            ],
        },
        Step::Raise(Raise {
            key: "sponsor/2026-27/1".into(),
            club: CLUB,
            side: Side::Receivable,
            kind: Kind::Sponsorship,
            account: 1100,
            party: SPONSOR,
            counter: 4300,
            amount: gbp(120_000),
            effective: day(7, 10),
            due: day(8, 15),
            reason: Reason::Sponsorship,
            memo: "sponsorship invoiced on credit".into(),
        }),
        Step::Raise(Raise {
            key: "payroll/2026-07".into(),
            club: CLUB,
            side: Side::Payable,
            kind: Kind::Wages,
            account: 2020,
            party: Party::Staff,
            counter: 5100,
            amount: gbp(100_000),
            effective: day(7, 28),
            due: day(7, 28),
            reason: Reason::Payroll,
            memo: "July wages".into(),
        }),
        Step::Settle { key: "payroll/2026-07/pay/1", obligation: "payroll/2026-07", pounds: 80_000, date: day(7, 28) },
        Step::Post {
            key: "interest/2026-07",
            date: day(7, 31),
            reason: Reason::Interest,
            memo: "bank interest paid",
            lines: vec![Line::debit(5700, gbp(5_000)), Line::credit(1000, gbp(5_000))],
        },
        Step::Close { period: JULY },
        // Closing again changes nothing.
        Step::Close { period: JULY },
    ];
    let collected = match branch {
        Branch::Main => 120_000,
        Branch::Correction => {
            steps.push(Step::Adjust {
                key: "sponsor/2026-27/1/credit/1",
                obligation: "sponsor/2026-27/1",
                pounds: 10_000,
                date: day(7, 31),
                memo: "credit note dated into July",
            });
            110_000
        }
    };
    steps.extend([
        Step::Settle { key: "sponsor/2026-27/1/receipt/1", obligation: "sponsor/2026-27/1", pounds: collected, date: day(8, 20) },
        Step::Settle { key: "payroll/2026-07/pay/2", obligation: "payroll/2026-07", pounds: 20_000, date: day(8, 28) },
        Step::Close { period: AUGUST },
    ]);
    steps
}

/// A closed month's statements, captured when it closed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Month {
    pub period: Period,
    pub repeat: bool,
    pub digest: u64,
    pub profit_and_loss: ProfitAndLoss,
    pub balance_sheet: BalanceSheet,
    pub cash_flow: CashFlow,
    /// Open obligations at the month's last day, as closed: key, party, outstanding, due
    /// date and days overdue.
    pub open: Vec<OpenItem>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenItem {
    pub key: String,
    pub party: Party,
    pub outstanding: Pence,
    pub due: NaiveDate,
    pub days_overdue: i64,
}

#[derive(Debug)]
pub struct Run {
    pub branch: Branch,
    pub books: Books,
    pub steps: Vec<Step>,
    pub months: Vec<Month>,
}

pub fn run(branch: Branch) -> Result<Run, FinanceError> {
    let steps = steps(branch);
    let mut books = Books::new();
    let mut months = Vec::new();
    for step in &steps {
        let outcome = books.apply(&step.command(CLUB))?;
        if let (Step::Close { period }, Outcome::Closed(receipt)) = (step, outcome) {
            months.push(Month { repeat: receipt.repeat, ..month(&books, CLUB, *period)? });
        }
    }
    Ok(Run { branch, books, steps, months })
}

/// The fixture's commands for `club`: the store runs them against a career's books.
pub fn commands(branch: Branch, club: ClubId) -> Vec<Command> {
    steps(branch).iter().map(|step| step.command(club)).collect()
}

impl Step {
    /// The command for this step, with `club` in place of the fictional club.
    pub fn command(&self, club: ClubId) -> Command {
        let request = |key: String, date: NaiveDate, reason: Reason, memo: &str, lines: &[Line]| Request {
            key,
            club,
            currency: Currency::Gbp,
            effective: date,
            reason,
            memo: memo.to_string(),
            lines: lines.to_vec(),
            reverses: None,
        };
        match self {
            Step::Open { date, lines } => Command::Open {
                request: request(format!("open/{club}"), *date, Reason::Opening, "fictional opening balances", lines),
                inherited: Vec::new(),
            },
            Step::Raise(raise) => Command::Raise { raise: Raise { club, ..raise.clone() } },
            Step::Settle { key, obligation, pounds, date } => Command::Settle {
                key: key.to_string(),
                obligation: obligation.to_string(),
                amount: gbp(*pounds),
                date: *date,
            },
            Step::Adjust { key, obligation, pounds, date, memo } => Command::Adjust {
                key: key.to_string(),
                obligation: obligation.to_string(),
                amount: gbp(*pounds),
                date: *date,
                memo: memo.to_string(),
            },
            Step::Post { key, date, reason, memo, lines } => Command::Post {
                request: request(key.to_string(), *date, *reason, memo, lines),
            },
            Step::Close { period } => Command::Close { club, period: *period },
        }
    }
}

/// A closed month's statements and its open obligations, read from `books`. The
/// statements go by recorded period and the ageing by what was recorded by the month's
/// end, so later entries never rewrite a closed month: books rebuilt from a save give
/// the month as it closed.
pub fn month(books: &Books, club: ClubId, period: Period) -> Result<Month, FinanceError> {
    let digest = books
        .ledger()
        .closes(club)
        .iter()
        .find(|close| close.period == period)
        .map(|close| close.digest)
        .ok_or(FinanceError::NotOpen(club))?;
    let ledger = books.ledger();
    Ok(Month {
        period,
        repeat: false,
        digest,
        profit_and_loss: statements::profit_and_loss(ledger, club, period)?,
        balance_sheet: statements::balance_sheet(ledger, club, period)?,
        cash_flow: statements::cash_flow(ledger, club, period)?,
        open: books
            .ageing(club, period.last_day())
            .into_iter()
            .map(|(o, left, late)| OpenItem {
                key: o.key.clone(),
                party: o.party,
                outstanding: left,
                due: o.due,
                days_overdue: late,
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::statements::Row;

    fn pounds(p: i64) -> Pence {
        gbp(p)
    }

    fn row(rows: &[Row], account: u16) -> Pence {
        rows.iter().find(|r| r.account == account).map(|r| r.amount).unwrap_or(Pence::ZERO)
    }

    fn month(run: &Run, period: Period) -> &Month {
        run.months.iter().rev().find(|m| m.period == period).unwrap()
    }

    #[test]
    fn month_one_matches_the_plan() {
        let run = run(Branch::Main).unwrap();
        let july = month(&run, JULY);
        assert_eq!(july.profit_and_loss.profit, pounds(15_000));
        assert_eq!(row(&july.profit_and_loss.revenue, 4300), pounds(120_000));
        assert_eq!(row(&july.profit_and_loss.expenses, 5100), pounds(100_000));
        assert_eq!(row(&july.profit_and_loss.expenses, 5700), pounds(5_000));
        assert_eq!(july.profit_and_loss.prior_period, Pence::ZERO);

        assert_eq!(july.cash_flow.movement(), pounds(-85_000));
        assert_eq!(july.cash_flow.opening, pounds(1_000_000));
        assert_eq!(july.cash_flow.operating, pounds(-80_000));
        assert_eq!(july.cash_flow.financing, pounds(-5_000));
        assert_eq!(july.cash_flow.closing, pounds(915_000));

        let bs = &july.balance_sheet;
        assert_eq!(row(&bs.assets, 1000), pounds(915_000));
        assert_eq!(row(&bs.assets, 1100), pounds(120_000));
        assert_eq!(row(&bs.liabilities, 2100), pounds(200_000));
        assert_eq!(row(&bs.liabilities, 2020), pounds(20_000));
        assert_eq!(bs.total_equity, pounds(815_000));
        assert_eq!(bs.retained_profit, pounds(15_000));
        assert_eq!(bs.difference(), Pence::ZERO);
    }

    #[test]
    fn closing_twice_changes_nothing() {
        let run = run(Branch::Main).unwrap();
        let julys: Vec<&Month> = run.months.iter().filter(|m| m.period == JULY).collect();
        assert_eq!(julys.len(), 2);
        assert!(!julys[0].repeat && julys[1].repeat);
        assert_eq!(julys[0].digest, julys[1].digest);
        assert_eq!(julys[0].balance_sheet, julys[1].balance_sheet);
        assert_eq!(run.books.ledger().closes(CLUB).len(), 2);
    }

    #[test]
    fn month_two_collects_and_clears_the_arrears_with_no_new_profit() {
        let run = run(Branch::Main).unwrap();
        let august = month(&run, AUGUST);
        assert_eq!(august.profit_and_loss.profit, Pence::ZERO);
        assert_eq!(august.cash_flow.closing, pounds(1_015_000));
        assert_eq!(august.cash_flow.movement(), pounds(100_000));
        let bs = &august.balance_sheet;
        assert_eq!(row(&bs.assets, 1100), Pence::ZERO);
        assert_eq!(row(&bs.liabilities, 2020), Pence::ZERO);
        assert_eq!(bs.total_equity, pounds(815_000));
        assert_eq!(bs.difference(), Pence::ZERO);
        assert!(run.books.reconcile(CLUB).is_empty());
        assert!(run.books.obligations().iter().all(|o| o.outstanding().is_zero()));
    }

    #[test]
    fn the_correction_leaves_month_one_intact_and_explains_ten_thousand() {
        let main = run(Branch::Main).unwrap();
        let corrected = run(Branch::Correction).unwrap();
        // Month one closed before the credit note, and nothing about it changed.
        assert_eq!(month(&main, JULY), month(&corrected, JULY));
        let july_now = statements::balance_sheet(corrected.books.ledger(), CLUB, JULY).unwrap();
        assert_eq!(july_now, month(&main, JULY).balance_sheet);

        let august = month(&corrected, AUGUST);
        assert_eq!(august.cash_flow.closing, pounds(1_005_000));
        assert_eq!(august.profit_and_loss.profit, pounds(-10_000));
        assert_eq!(august.profit_and_loss.prior_period, pounds(-10_000));
        assert_eq!(august.balance_sheet.total_equity, pounds(805_000));
        assert_eq!(august.balance_sheet.difference(), Pence::ZERO);
        // The difference in cash is exactly the credit note.
        let gap = month(&main, AUGUST).cash_flow.closing.pence() - august.cash_flow.closing.pence();
        assert_eq!(gap, pounds(10_000).pence());

        let credit = corrected
            .books
            .ledger()
            .journals()
            .iter()
            .find(|j| j.request.reason == Reason::Correction)
            .unwrap();
        assert!(credit.adjustment);
        assert_eq!(credit.period, AUGUST);
        assert_eq!(Period::of(credit.request.effective), JULY);
        assert!(corrected.books.reconcile(CLUB).is_empty());
        // July's ageing, read after the credit note, still shows what July's books showed.
        let july_ageing: Vec<Pence> =
            corrected.books.ageing(CLUB, day(7, 31)).iter().map(|(_, left, _)| *left).collect();
        assert_eq!(july_ageing, vec![pounds(20_000), pounds(120_000)]);
        let receivable = statements::balance_sheet(corrected.books.ledger(), CLUB, JULY).unwrap();
        assert_eq!(row(&receivable.assets, 1100), july_ageing[1]);
    }

    #[test]
    fn the_sponsor_pays_late_and_the_wages_fall_into_arrears() {
        let run = run(Branch::Main).unwrap();
        let end_of_july = day(7, 31);
        let ageing = run.books.ageing(CLUB, end_of_july);
        let summary: Vec<(&str, Pence, i64)> =
            ageing.iter().map(|(o, left, late)| (o.key.as_str(), *left, *late)).collect();
        assert_eq!(
            summary,
            vec![("payroll/2026-07", pounds(20_000), 3), ("sponsor/2026-27/1", pounds(120_000), 0)]
        );
        let sponsor = run.books.obligation_by_key("sponsor/2026-27/1").unwrap();
        assert_eq!(sponsor.days_overdue(day(8, 19)), 4);
        assert_eq!(sponsor.days_overdue(day(8, 20)), 0);
        assert!(run.books.ageing(CLUB, day(8, 31)).is_empty());
    }

    #[test]
    fn retries_change_nothing_and_altered_terms_conflict() {
        let mut run = run(Branch::Main).unwrap();
        let before = run.books.ledger().journals().len();
        for step in steps(Branch::Main) {
            if matches!(step, Step::Close { .. }) {
                continue;
            }
            assert!(!run.books.apply(&step.command(CLUB)).unwrap().changed());
        }
        assert_eq!(run.books.ledger().journals().len(), before);
        let id = run.books.obligation_by_key("payroll/2026-07").unwrap().id;
        let altered = run.books.settle("payroll/2026-07/pay/2", id, pounds(19_000), day(8, 28));
        assert!(matches!(altered, Err(FinanceError::KeyConflict(_))));
        assert!(matches!(
            run.books.settle("payroll/2026-07/pay/3", id, pounds(1), day(8, 29)),
            Err(FinanceError::OverSettlement { .. })
        ));
    }

    #[test]
    fn closed_months_read_back_from_the_final_books_as_they_closed() {
        for branch in [Branch::Main, Branch::Correction] {
            let run = run(branch).unwrap();
            for closed in run.months.iter().filter(|m| !m.repeat) {
                assert_eq!(&super::month(&run.books, CLUB, closed.period).unwrap(), closed, "{branch:?} {}", closed.period);
            }
        }
    }

    #[test]
    fn control_accounts_only_move_through_obligations() {
        let mut run = run(Branch::Main).unwrap();
        let sneaky = Request {
            key: "sneaky".into(),
            club: CLUB,
            currency: Currency::Gbp,
            effective: day(8, 30),
            reason: Reason::Payment,
            memo: String::new(),
            lines: vec![Line::debit(2020, pounds(1)).with(Party::Staff), Line::credit(1000, pounds(1))],
            reverses: None,
        };
        assert!(matches!(run.books.post(sneaky), Err(FinanceError::ControlAccount(2020))));
    }

    #[test]
    fn the_debits_equal_the_credits_in_every_journal() {
        for branch in [Branch::Main, Branch::Correction] {
            let run = run(branch).unwrap();
            for journal in run.books.ledger().journals() {
                let total: i64 = journal.request.lines.iter().map(|l| l.amount.pence()).sum();
                assert_eq!(total, 0, "{}", journal.request.key);
            }
        }
    }
}
