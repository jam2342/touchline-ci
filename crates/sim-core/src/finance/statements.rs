//! The three statements, derived from journals and never stored. A period's statements read
//! the journals recorded in it, so closing a period freezes them: a later correction to a
//! closed month shows up as a prior-period adjustment in the open one.

use std::collections::BTreeMap;

use super::chart::{self, Flow, Kind};
use super::ledger::{ClubId, Journal, Ledger, Period, Reason};
use super::money::Pence;
use super::FinanceError;

/// One account's figure, in its natural sign (a liability or revenue shown positive).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Row {
    pub account: u16,
    pub amount: Pence,
}

impl Row {
    pub fn name(&self) -> &'static str {
        chart::lookup(self.account).map(|a| a.name).unwrap_or("unknown account")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfitAndLoss {
    pub period: Period,
    pub revenue: Vec<Row>,
    pub expenses: Vec<Row>,
    pub profit: Pence,
    /// The part of `profit` that comes from journals dated into an earlier, closed period.
    pub prior_period: Pence,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BalanceSheet {
    pub period: Period,
    pub assets: Vec<Row>,
    pub liabilities: Vec<Row>,
    pub equity: Vec<Row>,
    /// Revenue less expenses since the books opened (no year-end transfer yet).
    pub retained_profit: Pence,
    pub total_assets: Pence,
    pub total_liabilities: Pence,
    pub total_equity: Pence,
}

impl BalanceSheet {
    /// Assets less liabilities and equity: zero for balanced books.
    pub fn difference(&self) -> Pence {
        Pence::new(self.total_assets.pence() - self.total_liabilities.pence() - self.total_equity.pence())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CashFlow {
    pub period: Period,
    pub opening: Pence,
    pub operating: Pence,
    pub investing: Pence,
    pub financing: Pence,
    pub closing: Pence,
}

impl CashFlow {
    pub fn movement(&self) -> Pence {
        Pence::new(self.operating.pence() + self.investing.pence() + self.financing.pence())
    }
}

fn natural(account: u16, debit_balance: i128) -> i128 {
    match chart::lookup(account).map(|a| a.kind) {
        Some(Kind::Asset | Kind::Expense) => debit_balance,
        _ => -debit_balance,
    }
}

fn pence(value: i128) -> Result<Pence, FinanceError> {
    i64::try_from(value).map(Pence::new).map_err(|_| FinanceError::Overflow)
}

fn rows(balances: &BTreeMap<u16, i128>, kind: Kind) -> Result<(Vec<Row>, i128), FinanceError> {
    let mut out = Vec::new();
    let mut total = 0;
    for (&account, &balance) in balances {
        if chart::lookup(account).map(|a| a.kind) != Some(kind) || balance == 0 {
            continue;
        }
        let amount = natural(account, balance);
        total += amount;
        out.push(Row { account, amount: pence(amount)? });
    }
    Ok((out, total))
}

fn recorded<'a>(ledger: &'a Ledger, club: ClubId) -> impl Iterator<Item = &'a Journal> {
    ledger.journals_of(club)
}

/// Debit balances by account over the journals `keep` selects.
fn balances<'a>(
    journals: impl Iterator<Item = &'a Journal>,
    keep: impl Fn(&Journal) -> bool,
) -> BTreeMap<u16, i128> {
    let mut out: BTreeMap<u16, i128> = BTreeMap::new();
    for journal in journals.filter(|j| keep(j)) {
        for line in &journal.request.lines {
            *out.entry(line.account).or_default() += i128::from(line.amount.pence());
        }
    }
    out
}

/// Debit balances at the end of `period`, opening balances included.
pub fn trial_balance(ledger: &Ledger, club: ClubId, period: Period) -> BTreeMap<u16, i128> {
    balances(recorded(ledger, club), |j| j.period <= period)
}

pub fn profit_and_loss(ledger: &Ledger, club: ClubId, period: Period) -> Result<ProfitAndLoss, FinanceError> {
    let in_period = |j: &Journal| j.period == period && j.request.reason != Reason::Opening;
    let all = balances(recorded(ledger, club), in_period);
    let prior = balances(recorded(ledger, club), |j| in_period(j) && j.adjustment);
    let (revenue, income) = rows(&all, Kind::Revenue)?;
    let (expenses, costs) = rows(&all, Kind::Expense)?;
    let (_, prior_income) = rows(&prior, Kind::Revenue)?;
    let (_, prior_costs) = rows(&prior, Kind::Expense)?;
    Ok(ProfitAndLoss {
        period,
        revenue,
        expenses,
        profit: pence(income - costs)?,
        prior_period: pence(prior_income - prior_costs)?,
    })
}

pub fn balance_sheet(ledger: &Ledger, club: ClubId, period: Period) -> Result<BalanceSheet, FinanceError> {
    let tb = trial_balance(ledger, club, period);
    let (assets, total_assets) = rows(&tb, Kind::Asset)?;
    let (liabilities, total_liabilities) = rows(&tb, Kind::Liability)?;
    let (equity, equity_accounts) = rows(&tb, Kind::Equity)?;
    let (_, income) = rows(&tb, Kind::Revenue)?;
    let (_, costs) = rows(&tb, Kind::Expense)?;
    let retained = income - costs;
    Ok(BalanceSheet {
        period,
        assets,
        liabilities,
        equity,
        retained_profit: pence(retained)?,
        total_assets: pence(total_assets)?,
        total_liabilities: pence(total_liabilities)?,
        total_equity: pence(equity_accounts + retained)?,
    })
}

/// Direct-method cash flow. Every journal that moves cash puts each of its other lines in
/// that line's flow, so the three flows sum exactly to the cash movement.
pub fn cash_flow(ledger: &Ledger, club: ClubId, period: Period) -> Result<CashFlow, FinanceError> {
    let cash_at = |end: Option<Period>| -> i128 {
        recorded(ledger, club)
            .filter(|j| end.is_none_or(|p| j.period <= p))
            .flat_map(|j| &j.request.lines)
            .filter(|l| chart::is_cash(l.account))
            .map(|l| i128::from(l.amount.pence()))
            .sum()
    };
    let before: i128 = recorded(ledger, club)
        .filter(|j| j.period < period || (j.period == period && j.request.reason == Reason::Opening))
        .flat_map(|j| &j.request.lines)
        .filter(|l| chart::is_cash(l.account))
        .map(|l| i128::from(l.amount.pence()))
        .sum();
    let mut flows: BTreeMap<Flow, i128> = BTreeMap::new();
    for journal in recorded(ledger, club)
        .filter(|j| j.period == period && j.request.reason != Reason::Opening)
    {
        let lines = &journal.request.lines;
        if !lines.iter().any(|l| chart::is_cash(l.account)) {
            continue;
        }
        for line in lines.iter().filter(|l| !chart::is_cash(l.account)) {
            let flow = chart::lookup(line.account).map(|a| a.flow).unwrap_or(Flow::Operating);
            *flows.entry(flow).or_default() -= i128::from(line.amount.pence());
        }
    }
    let flow = |f: Flow| flows.get(&f).copied().unwrap_or(0);
    let statement = CashFlow {
        period,
        opening: pence(before)?,
        operating: pence(flow(Flow::Operating))?,
        investing: pence(flow(Flow::Investing))?,
        financing: pence(flow(Flow::Financing))?,
        closing: pence(cash_at(Some(period)))?,
    };
    debug_assert_eq!(
        statement.opening.pence() + statement.movement().pence(),
        statement.closing.pence(),
        "cash flow must reconcile to the cash accounts"
    );
    Ok(statement)
}
