//! Owners and the board's budget (finance plan step F6, second part; spec 07 §5.21 and
//! §5.14). Pure: the world supplies the owner's ambition (the board's seeded owner) and
//! the club's figures, and this turns them into funding capacity, willingness, the split
//! between equity and loans, and the board's wage and transfer guidance.
//!
//! An owner funds the club once a month, on the 1st: enough to keep its cash at or above
//! the board's floor over that month and the two after it, as far as the owner's annual
//! cap and willingness allow (`crate::finance::forecast` runs the decision). Owners are
//! finite: the cap is a share of wealth a financial year, and willingness falls as the
//! money put in grows against the owner's tolerance.

use crate::fmath::Exact as _;
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use super::money::Pence;

/// How many months ahead, the decision's own included, an owner funds.
pub const FUNDING_MONTHS: u32 = 3;
/// Owners send round sums: injections are rounded down to £10,000.
pub const FUNDING_STEP: i128 = 1_000_000;

/// Spec 07 §5.21's archetypes, as far as English football needs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnerKind {
    LocalBusiness,
    Billionaire,
    StateLinked,
    PrivateEquity,
    MultiSport,
    MultiClub,
    FanTrust,
}

impl OwnerKind {
    pub fn label(self) -> &'static str {
        match self {
            OwnerKind::LocalBusiness => "local business owner",
            OwnerKind::Billionaire => "billionaire",
            OwnerKind::StateLinked => "state-linked fund",
            OwnerKind::PrivateEquity => "private equity",
            OwnerKind::MultiSport => "multi-sport group",
            OwnerKind::MultiClub => "multi-club group",
            OwnerKind::FanTrust => "supporters' trust",
        }
    }

    /// ω: the share of wealth the owner can put in a financial year, in parts per 100,000.
    pub fn omega(self) -> i128 {
        match self {
            OwnerKind::LocalBusiness => 8_000,
            OwnerKind::Billionaire => 2_000,
            OwnerKind::StateLinked => 3_000,
            OwnerKind::PrivateEquity => 300,
            OwnerKind::MultiSport => 500,
            OwnerKind::MultiClub => 1_000,
            OwnerKind::FanTrust => 0,
        }
    }

    /// Patience in years (a trust's is unlimited, and it puts in nothing).
    pub fn patience_years(self) -> f64 {
        match self {
            OwnerKind::LocalBusiness => 8.0,
            OwnerKind::Billionaire => 5.0,
            OwnerKind::StateLinked => 15.0,
            OwnerKind::PrivateEquity => 6.0,
            OwnerKind::MultiSport | OwnerKind::MultiClub => 10.0,
            OwnerKind::FanTrust => f64::INFINITY,
        }
    }

    /// The profit motive, 0-1.
    pub fn profit(self) -> f64 {
        match self {
            OwnerKind::LocalBusiness => 0.3,
            OwnerKind::Billionaire => 0.2,
            OwnerKind::StateLinked | OwnerKind::FanTrust => 0.0,
            OwnerKind::PrivateEquity => 0.9,
            OwnerKind::MultiSport => 0.7,
            OwnerKind::MultiClub => 0.4,
        }
    }
}

/// A club's owner as the books hold it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Owner {
    pub kind: OwnerKind,
    pub wealth: Pence,
    /// The board's spending stance: squad cost it will carry as a share of football
    /// revenue, in basis points (spec 07 §5.14: 7,800 conservative to 11,000 a gambler).
    pub stance: u16,
    /// 0-1,000: the board's seeded owner's ambition, in thousandths.
    pub ambition: u16,
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exact_exp())
}

impl Owner {
    pub fn check(&self) -> Result<(), String> {
        if self.wealth.is_negative() {
            return Err("an owner's wealth cannot be negative".into());
        }
        if !(5_000..=12_000).contains(&self.stance) {
            return Err(format!("a stance of {} basis points is outside 5,000-12,000", self.stance));
        }
        if self.ambition > 1_000 {
            return Err(format!("an ambition of {} is above 1,000", self.ambition));
        }
        Ok(())
    }

    fn ambition(&self) -> f64 {
        f64::from(self.ambition) / 1000.0
    }

    fn wealth(&self) -> f64 {
        self.wealth.pence() as f64
    }

    /// F_cap = ω · wealth · (1 + 0.5·ambition): the most the owner puts in a financial
    /// year, in pence.
    pub fn cap(&self) -> i128 {
        let omega = self.kind.omega() as f64 / 100_000.0;
        (omega * self.wealth() * (1.0 + 0.5 * self.ambition())).floor() as i128
    }

    /// How much the owner can put in over time before tiring of it: patience · ω/2 ·
    /// wealth · (0.5 + ambition). None for an owner who puts in nothing.
    pub fn tolerance(&self) -> Option<f64> {
        let omega = self.kind.omega() as f64 / 100_000.0;
        let tolerance = self.kind.patience_years() * 0.5 * omega * self.wealth() * (0.5 + self.ambition());
        (tolerance.is_finite() && tolerance > 0.0).then_some(tolerance)
    }

    /// σ(2·ambition − 1.5·fatigue), fatigue being what the owner has put in over his
    /// tolerance. The board's confidence term waits for board meetings (spec 07 §6.10).
    pub fn willingness(&self, funded: i128) -> f64 {
        let Some(tolerance) = self.tolerance() else { return 0.0 };
        let fatigue = funded as f64 / tolerance;
        sigmoid(2.0 * self.ambition() - 1.5 * fatigue)
    }

    /// The share put in as equity, in percent: σ(1.0·[patience > 6] − 0.8·profit), the
    /// rest as an interest-free shareholder loan (spec 07 §5.21 before SSR binds).
    pub fn equity_percent(&self) -> i128 {
        let patient = if self.kind.patience_years() > 6.0 { 1.0 } else { 0.0 };
        (100.0 * sigmoid(patient - 0.8 * self.kind.profit())).round() as i128
    }

    /// What the owner puts in on `day` for a shortfall of `gap` below the floor, given
    /// what he has put in before it (dated): the gap, rounded up to £10,000, as far as his
    /// willing share of what is left of this financial year's cap goes. Spec 07 §5.21
    /// scales the payment itself, min(gap, F_cap)·willingness, which leaves every gap
    /// partly open, so a club with a generous owner would sit below its floor for ever;
    /// here willingness scales what he will offer instead.
    pub fn injection(&self, day: NaiveDate, gap: i128, history: &[(NaiveDate, i128)]) -> i128 {
        if gap <= 0 {
            return 0;
        }
        let total: i128 = history.iter().map(|(_, a)| a).sum();
        let willing = (self.room(day, history) as f64 * self.willingness(total)).floor() as i128;
        let willing = willing / FUNDING_STEP * FUNDING_STEP;
        let need = (gap + FUNDING_STEP - 1) / FUNDING_STEP * FUNDING_STEP;
        need.min(willing)
    }

    /// What is left of this financial year's cap on `day`.
    pub fn room(&self, day: NaiveDate, history: &[(NaiveDate, i128)]) -> i128 {
        let year = financial_year(day);
        let used: i128 = history.iter().filter(|(d, _)| financial_year(*d) == year).map(|(_, a)| a).sum();
        (self.cap() - used).max(0)
    }
}

/// What a club does with `spare` cash (market model 6): the owner takes his `profit` share
/// back against what he has lent it, `loans`, and the rest goes into the ground and the
/// training ground. In pence, each rounded down to `FUNDING_STEP`.
pub fn split(spare: i128, loans: i128, profit: f64) -> (i128, i128) {
    let round = |amount: i128| amount.max(0) / FUNDING_STEP * FUNDING_STEP;
    let percent = (100.0 * profit).round() as i128;
    let repaid = round((spare * percent / 100).min(loans));
    (repaid, round(spare - repaid))
}

/// The financial year a day falls in, by the year it starts (July to June).
pub fn financial_year(day: NaiveDate) -> i32 {
    if day.month() >= 7 { day.year() } else { day.year() - 1 }
}

/// The board's budget for new squad cost (spec 07 §5.14), from a season's football
/// revenue and what the squad already costs, all in pence a year.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// The stance applied, in basis points (a Premier League board's is capped below the
    /// levy line).
    pub stance: u16,
    pub revenue: i128,
    /// Contracted wages with employer's tax, and amortisation, a year.
    pub wages: i128,
    pub amortisation: i128,
    /// stance · revenue − (wages + amortisation): new squad cost the board allows a year.
    pub headroom: i128,
    /// 65% of the headroom, for new wages with their tax, a year.
    pub wage_budget: i128,
    /// The rest, as a fee amortised over five years.
    pub fee_by_squad_cost: i128,
}

/// A new contract's length the board's fee guidance assumes, in years.
pub const STANDARD_YEARS: i128 = 5;
/// The share of headroom the board gives to wages.
pub const WAGE_SHARE_PERCENT: i128 = 65;

impl Budget {
    pub fn new(stance: u16, revenue: i128, wages: i128, amortisation: i128) -> Budget {
        let headroom = i128::from(stance) * revenue / 10_000 - wages - amortisation;
        Budget::of(stance, revenue, wages, amortisation, headroom)
    }

    fn of(stance: u16, revenue: i128, wages: i128, amortisation: i128, headroom: i128) -> Budget {
        let wage_budget = (headroom * WAGE_SHARE_PERCENT / 100).max(0);
        let fee_by_squad_cost = ((headroom - wage_budget) * STANDARD_YEARS).max(0);
        Budget { stance, revenue, wages, amortisation, headroom, wage_budget, fee_by_squad_cost }
    }

    /// The same with `spent` of its headroom gone on something else.
    pub fn less(self, spent: i128) -> Budget {
        Budget::of(self.stance, self.revenue, self.wages, self.amortisation, self.headroom - spent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn billionaire() -> Owner {
        // £2bn, ambition 0.5.
        Owner { kind: OwnerKind::Billionaire, wealth: Pence::new(200_000_000_000), stance: 10_000, ambition: 500 }
    }

    #[test]
    fn a_billionaires_cap_tolerance_and_willingness_are_spec_sevens() {
        let owner = billionaire();
        // 0.02 · £2bn · 1.25 = £50m a year.
        assert_eq!(owner.cap(), 5_000_000_000);
        // 5 · 0.01 · £2bn · 1.0 = £100m before fatigue reaches one.
        assert_eq!(owner.tolerance().unwrap().round() as i128, 10_000_000_000);
        // Fresh: σ(1.0) ≈ 0.731; at £100m in: σ(1.0 − 1.5) ≈ 0.378.
        assert!((owner.willingness(0) - 0.7311).abs() < 1e-4);
        assert!((owner.willingness(10_000_000_000) - 0.3775).abs() < 1e-4);
        // Patience 5, profit 0.2: σ(−0.16) ≈ 46% as equity.
        assert_eq!(owner.equity_percent(), 46);
    }

    #[test]
    fn an_injection_is_capped_each_financial_year_and_scaled_by_willingness() {
        let owner = billionaire();
        // A £10m gap, rounded up to £10,000: within his willing £36.55m, all of it.
        assert_eq!(owner.injection(d(2026, 10, 1), 999_999_999, &[]), 1_000_000_000);
        // £45m already this year leaves £5m of room, of which he will offer his willing
        // share at £45m in (σ(1.0 − 0.675) ≈ 0.580): £2.9m.
        let history = [(d(2026, 8, 1), 4_500_000_000)];
        assert_eq!(owner.injection(d(2027, 6, 1), 1_000_000_000, &history), 290_000_000);
        // On 1 July the year's room is whole again.
        assert_eq!(owner.room(d(2027, 7, 1), &history), 5_000_000_000);
        assert_eq!(owner.injection(d(2027, 7, 1), 0, &history), 0);
    }

    #[test]
    fn a_trust_puts_in_nothing_and_budgets_follow_the_stance() {
        let trust = Owner { kind: OwnerKind::FanTrust, wealth: Pence::new(0), stance: 7_800, ambition: 900 };
        assert_eq!(trust.cap(), 0);
        assert_eq!(trust.injection(d(2026, 10, 1), 100, &[]), 0);
        // £100m revenue at 0.85, £60m of wages and £10m amortisation: £15m headroom, £9.75m
        // for wages and £5.25m a year of amortisation, a £26.25m fee over five years.
        let budget = Budget::new(8_500, 10_000_000_000, 6_000_000_000, 1_000_000_000);
        assert_eq!(budget.headroom, 1_500_000_000);
        assert_eq!(budget.wage_budget, 975_000_000);
        assert_eq!(budget.fee_by_squad_cost, 2_625_000_000);
        // Over the line, nothing.
        let over = Budget::new(7_800, 10_000_000_000, 8_000_000_000, 1_000_000_000);
        assert_eq!((over.wage_budget, over.fee_by_squad_cost), (0, 0));
    }

    #[test]
    fn spare_cash_pays_the_owner_back_first_and_the_rest_is_built() {
        let m = 100_000_000; // £1m in pence
        // £10m spare, a profit motive of 0.2 and £50m lent: £2m back and £8m built.
        assert_eq!(split(10 * m, 50 * m, 0.2), (2 * m, 8 * m));
        // He is owed only £1.5m, or nothing.
        assert_eq!(split(10 * m, 3 * m / 2, 0.2), (3 * m / 2, 17 * m / 2));
        assert_eq!(split(10 * m, 0, 0.2), (0, 10 * m));
        // £1,234,567.89 at 0.35 is £432,098.76: £430,000 back, then £804,567.89 is left,
        // £800,000 of it built.
        assert_eq!(split(123_456_789, 50 * m, 0.35), (43_000_000, 80_000_000));
        assert_eq!(split(-m, 50 * m, 0.2), (0, 0));
        // Never more than there is, never more than he is owed, and only the odd
        // thousands left over.
        for spare in (0..40 * m).step_by(7_654_321) {
            for loans in [0, 1, 999_999, 5 * m + 1, 90 * m] {
                for profit in [0.0, 0.1, 0.35, 1.0] {
                    let (repaid, built) = split(spare, loans, profit);
                    assert!(repaid >= 0 && built >= 0 && repaid <= loans);
                    assert!((0..FUNDING_STEP).contains(&(spare - repaid - built)));
                }
            }
        }
    }
}
