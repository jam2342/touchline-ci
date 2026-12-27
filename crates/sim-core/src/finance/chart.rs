//! The chart of accounts (spec 07 §5.1). Codes are stable across every club and league.

/// What an account is, which fixes its normal sign and where it appears in the statements.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Asset,
    Liability,
    Equity,
    Revenue,
    Expense,
}

/// Where a cash movement against this account falls in the cash flow statement.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Flow {
    Operating,
    Investing,
    Financing,
}

#[derive(Clone, Copy, Debug)]
pub struct Account {
    pub code: u16,
    pub name: &'static str,
    pub kind: Kind,
    pub flow: Flow,
    /// Payables and receivables carry a counterparty on every line.
    pub needs_party: bool,
    /// Balances owned by the obligation subledger: only obligation commands post here, so
    /// the control account and the open obligations always agree.
    pub control: bool,
}

const fn account(code: u16, name: &'static str, kind: Kind, flow: Flow) -> Account {
    Account { code, name, kind, flow, needs_party: false, control: false }
}

const fn party(code: u16, name: &'static str, kind: Kind, flow: Flow, control: bool) -> Account {
    Account { code, name, kind, flow, needs_party: true, control }
}

use Flow::{Financing, Investing, Operating};
use Kind::{Asset, Equity, Expense, Liability, Revenue};

pub const CASH: u16 = 1000;
pub const RESTRICTED_CASH: u16 = 1010;
pub const RETAINED_EARNINGS: u16 = 3100;

pub static CHART: &[Account] = &[
    account(1000, "Cash, operating", Asset, Operating),
    account(1010, "Cash, restricted", Asset, Operating),
    party(1100, "Trade receivables", Asset, Operating, true),
    party(1110, "Transfer receivables", Asset, Investing, true),
    account(1200, "Registration assets, cost", Asset, Investing),
    account(1210, "Accumulated amortisation", Asset, Investing),
    account(1220, "Impairment allowance", Asset, Investing),
    account(1300, "Property, plant and equipment", Asset, Investing),
    account(1400, "Prepayments and accrued income", Asset, Operating),
    party(2000, "Trade payables", Liability, Operating, true),
    party(2010, "Transfer payables", Liability, Investing, true),
    party(2020, "Wages and payroll tax payable", Liability, Operating, true),
    account(2030, "Deferred income", Liability, Operating),
    account(2035, "Deferred sponsorship", Liability, Operating),
    party(2100, "Bank and external debt", Liability, Financing, false),
    account(2105, "Bank facility drawn", Liability, Financing),
    party(2110, "Shareholder loans", Liability, Financing, false),
    party(2120, "Related-party loans", Liability, Financing, false),
    account(2300, "Provisions", Liability, Operating),
    account(3000, "Share capital and premium", Equity, Financing),
    account(3100, "Retained earnings", Equity, Financing),
    account(3200, "Owner equity contributions", Equity, Financing),
    account(4100, "Central distributions, league", Revenue, Operating),
    account(4110, "Central distributions, second league", Revenue, Operating),
    account(4120, "Parachute and solidarity", Revenue, Operating),
    account(4130, "UEFA distributions", Revenue, Operating),
    account(4140, "Domestic cup distributions", Revenue, Operating),
    account(4200, "Gate receipts", Revenue, Operating),
    account(4210, "Season tickets", Revenue, Operating),
    account(4220, "Hospitality", Revenue, Operating),
    account(4300, "Sponsorship", Revenue, Operating),
    account(4310, "Kit deal", Revenue, Operating),
    account(4320, "Merchandise", Revenue, Operating),
    account(4330, "Non-football events", Revenue, Operating),
    account(4340, "Other commercial", Revenue, Operating),
    account(4400, "Profit or loss on disposal of registrations", Revenue, Investing),
    account(4410, "Loan fees received", Revenue, Operating),
    account(4500, "Women's team revenue", Revenue, Operating),
    account(4510, "Academy income", Revenue, Operating),
    account(4900, "Debt written off", Revenue, Financing),
    account(5100, "Player wages and bonuses", Expense, Operating),
    account(5110, "Payroll tax", Expense, Operating),
    account(5120, "Head coach", Expense, Operating),
    account(5130, "Other coaching and medical", Expense, Operating),
    account(5140, "Administrative staff", Expense, Operating),
    account(5200, "Agents' fees expensed", Expense, Operating),
    account(5300, "Amortisation of registrations", Expense, Operating),
    account(5310, "Impairment of registrations", Expense, Operating),
    account(5400, "Matchday operations", Expense, Operating),
    account(5410, "Travel", Expense, Operating),
    account(5420, "Facilities", Expense, Operating),
    account(5430, "Academy", Expense, Operating),
    account(5440, "Scouting", Expense, Operating),
    account(5450, "Women's team costs", Expense, Operating),
    account(5500, "Loan fees paid", Expense, Operating),
    account(5600, "Fines, levies and legal", Expense, Operating),
    account(5700, "Finance costs", Expense, Financing),
    account(5800, "Tax", Expense, Operating),
];

pub fn lookup(code: u16) -> Option<&'static Account> {
    CHART.iter().find(|a| a.code == code)
}

pub fn is_cash(code: u16) -> bool {
    code == CASH || code == RESTRICTED_CASH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_unique_and_sorted() {
        for pair in CHART.windows(2) {
            assert!(pair[0].code < pair[1].code, "{} then {}", pair[0].code, pair[1].code);
        }
    }

    #[test]
    fn control_accounts_need_a_party() {
        for account in CHART {
            assert!(!account.control || account.needs_party, "{}", account.code);
        }
    }
}
