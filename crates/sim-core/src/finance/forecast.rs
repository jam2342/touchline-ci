//! The cash forecast and the affordability quote (finance plan step F6): a club's cash
//! day by day from what it holds today, every dated flow it expects, and what it has
//! reserved for deals not yet done. Pure and league-neutral: the world builds the flows,
//! this checks them.
//!
//! A quote changes nothing. It fits when the club's cash stays at or above the floor on
//! every day with all its live reservations and the new one together, so two offers that
//! each fit alone can still be refused together, with the first day and the gap. Inside a
//! day money comes in before it goes out, as the books post it. Past the horizon only
//! outflows and booked receipts count: the conservative test for a payment in month 37.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use super::ledger::{ClubId, Period};
use super::money::Pence;

/// How sure a flow is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Basis {
    /// An obligation on the books.
    Booked,
    /// A contract's guaranteed pay or a published fixture's money.
    Contracted,
    /// A run-rate in the club's schedule.
    Scheduled,
    /// An assumption: a contract renewed at its wage, a season that is not scheduled yet.
    Estimated,
    /// A reservation for a deal not yet done.
    Reserved,
    /// What the owner would put in, by his funding rule (`super::owner`).
    Owner,
}

impl Basis {
    pub fn label(self) -> &'static str {
        match self {
            Basis::Booked => "booked",
            Basis::Contracted => "contracted",
            Basis::Scheduled => "scheduled",
            Basis::Estimated => "estimated",
            Basis::Reserved => "reserved",
            Basis::Owner => "owner support",
        }
    }
}

/// One dated movement of cash: positive in, negative out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flow {
    pub date: NaiveDate,
    pub amount: i128,
    pub basis: Basis,
    pub what: String,
}

/// A club's cash from `start` to `horizon`, and the guaranteed tails beyond it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forecast {
    pub club: ClubId,
    pub start: NaiveDate,
    pub horizon: NaiveDate,
    /// Cash at the start of `start`.
    pub opening: i128,
    pub flows: Vec<Flow>,
    /// The owner who funds shortfalls, if the club has one that does.
    pub support: Option<Support>,
    /// Whether money still held on a day after it was to be paid is due at the start, as an
    /// unpaid bill is. Before finance model 6 it was forgotten.
    pub overdue: bool,
}

/// An owner's funding rule as the forecast runs it: on the 1st of each month, what keeps
/// cash at or above `floor` through that month and the next two, within his cap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Support {
    pub owner: super::owner::Owner,
    pub floor: i128,
    /// What he has put in already, dated.
    pub history: Vec<(NaiveDate, i128)>,
    /// The day the club's books opened: he decides then too, not only on the 1st.
    pub opened: NaiveDate,
}

/// The first day cash goes below the floor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortfall {
    pub date: NaiveDate,
    pub balance: i128,
    pub gap: i128,
}

/// A month of the forecast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Month {
    pub period: Period,
    pub inflow: i128,
    pub outflow: i128,
    pub close: i128,
    /// The lowest end of day in the month, and when.
    pub low: (NaiveDate, i128),
}

/// Employer's National Insurance as a share of wages (spec 07 §5.13's 14% effective rate).
pub const ENGLISH_TAX: i128 = 14;

/// The days and rates a payroll is paid on: wages on `wages_day` and the employer's tax on
/// `tax_day` of the month after they are earned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PayCalendar {
    pub wages_day: u32,
    pub tax_day: u32,
    pub tax_percent: i128,
}

impl PayCalendar {
    /// A weekly wage paid from `from` to `until` (both included): a month's pay is the
    /// weekly wage × 52 / 12 for each day of it worked, as the books post the payroll.
    pub fn flows(&self, weekly: i128, from: NaiveDate, until: NaiveDate, basis: Basis, what: &str) -> Vec<Flow> {
        let mut out = Vec::new();
        self.push(&mut out, weekly, (from, until), basis, Some(what));
        out
    }

    /// `flows`, onto `out`; without a name the flows are left unlabelled.
    pub(crate) fn push(&self, out: &mut Vec<Flow>, weekly: i128, (from, until): (NaiveDate, NaiveDate), basis: Basis, what: Option<&str>) {
        if until < from || weekly <= 0 {
            return;
        }
        let label = |period: Period, kind: &str| what.map_or_else(String::new, |what| format!("{what}, {period} {kind}"));
        let mut period = Period::of(from);
        while period.first_day() <= until {
            let (first, last) = (period.first_day().max(from), period.last_day().min(until));
            let days = i128::from((last - first).num_days() + 1);
            let in_month = i128::from(period.last_day().day());
            let wages = weekly * days * 52 / (12 * in_month);
            let next = period.next();
            let on = |d: u32| NaiveDate::from_ymd_opt(next.year, next.month, d).expect("a valid pay day");
            if wages > 0 {
                out.push(Flow { date: on(self.wages_day), amount: -wages, basis, what: label(period, "wages") });
                let tax = wages * self.tax_percent / 100;
                if tax > 0 {
                    out.push(Flow { date: on(self.tax_day), amount: -tax, basis, what: label(period, "employer's tax") });
                }
            }
            period = next;
        }
    }
}

/// A payment a reservation holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Payment {
    #[serde(with = "super::date")]
    pub date: NaiveDate,
    pub amount: Pence,
}

/// A weekly wage a reservation holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WageTerm {
    pub weekly: Pence,
    #[serde(with = "super::date")]
    pub from: NaiveDate,
    #[serde(with = "super::date")]
    pub until: NaiveDate,
}

/// Money held for a deal that is not done: its payments and any wage, out of the club's
/// cash until it is released.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Reservation {
    pub key: String,
    pub club: ClubId,
    pub memo: String,
    #[serde(default)]
    pub payments: Vec<Payment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wage: Option<WageTerm>,
}

impl Reservation {
    /// What it takes out of the cash, day by day. With `due`, money still held after the day
    /// it was to be paid is due then instead (`Forecast::due`).
    pub fn flows(&self, pay: &PayCalendar, due: Option<NaiveDate>) -> Vec<Flow> {
        let mut out: Vec<Flow> = self
            .payments
            .iter()
            .map(|p| Flow { date: due.map_or(p.date, |day| p.date.max(day)), amount: -i128::from(p.amount.pence()), basis: Basis::Reserved, what: format!("{}: {}", self.key, self.memo) })
            .collect();
        if let Some(w) = &self.wage {
            out.extend(pay.flows(i128::from(w.weekly.pence()), w.from, w.until, Basis::Reserved, &self.key));
        }
        out
    }

    /// Every amount positive, every date in order.
    pub fn check(&self) -> Result<(), String> {
        if self.key.is_empty() {
            return Err("a reservation needs a key".into());
        }
        if self.payments.iter().any(|p| !p.amount.is_positive()) {
            return Err("a reserved payment must be positive".into());
        }
        if let Some(w) = &self.wage
            && (!w.weekly.is_positive() || w.until < w.from)
        {
            return Err("a reserved wage must be positive and end after it starts".into());
        }
        if self.payments.is_empty() && self.wage.is_none() {
            return Err("a reservation must hold a payment or a wage".into());
        }
        Ok(())
    }
}

/// What a quote says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The lowest the cash goes, and when.
    Fits { low: NaiveDate, balance: i128 },
    Refused(Shortfall),
}

impl Forecast {
    /// The day on which money held for a day gone by is due.
    pub fn due(&self) -> Option<NaiveDate> {
        self.overdue.then_some(self.start)
    }

    /// The flows that count: everything up to the horizon, and past it only outflows and
    /// booked receipts.
    fn counted<'a>(&'a self, extra: &'a [Flow]) -> impl Iterator<Item = &'a Flow> {
        self.flows
            .iter()
            .chain(extra)
            .filter(move |f| f.date >= self.start && (f.date <= self.horizon || f.amount < 0 || f.basis == Basis::Booked))
    }

    /// Net movement by day, without the owner.
    fn days(&self, extra: &[Flow]) -> BTreeMap<NaiveDate, i128> {
        let mut days: BTreeMap<NaiveDate, i128> = BTreeMap::new();
        days.insert(self.start, 0);
        for flow in self.counted(extra) {
            *days.entry(flow.date).or_default() += flow.amount;
        }
        days
    }

    /// What the owner puts in, with `extra` flows too: on each 1st of a month from the
    /// start to the horizon, the shortfall below the floor at the lowest end of day from
    /// then to the end of the month two after it, after what he has put in before, within
    /// his cap and willingness. The books post the same decision on the same day.
    pub fn owner_flows(&self, extra: &[Flow]) -> Vec<Flow> {
        let Some(support) = &self.support else { return Vec::new() };
        let days: Vec<(NaiveDate, i128)> = self.days(extra).into_iter().collect();
        // End-of-day balances without the owner.
        let mut balance = self.opening;
        let ends: Vec<(NaiveDate, i128)> = days
            .iter()
            .map(|&(date, net)| {
                balance += net;
                (date, balance)
            })
            .collect();
        let mut history = support.history.clone();
        let mut put_in = 0i128;
        let mut out = Vec::new();
        let mut decisions: Vec<NaiveDate> = Vec::new();
        if support.opened >= self.start && support.opened.day() != 1 {
            decisions.push(support.opened);
        }
        let mut first = if self.start.day() == 1 { self.start } else { Period::of(self.start).next().first_day() };
        while first <= self.horizon {
            decisions.push(first);
            first = Period::of(first).next().first_day();
        }
        decisions.sort_unstable();
        for decision in decisions {
            let mut last = Period::of(decision);
            for _ in 1..super::owner::FUNDING_MONTHS {
                last = last.next();
            }
            let end = last.last_day();
            // Cash at the end of the day before the decision carries into the window.
            let carried = ends.iter().take_while(|(d, _)| *d < decision).last().map_or(self.opening, |&(_, b)| b);
            // The decision day ends at the carried balance if nothing moves on it.
            let mut low = if ends.iter().any(|(d, _)| *d == decision) { i128::MAX } else { carried };
            for &(_, b) in ends.iter().filter(|(d, _)| *d >= decision && *d <= end) {
                low = low.min(b);
            }
            let gap = support.floor - (low + put_in);
            let amount = support.owner.injection(decision, gap, &history);
            if amount > 0 {
                history.push((decision, amount));
                put_in += amount;
                out.push(Flow { date: decision, amount, basis: Basis::Owner, what: "owner funding".into() });
            }
        }
        out
    }

    /// End-of-day cash on the start and each day something moves, receipts before
    /// payments, with the owner's support.
    pub fn path(&self, extra: &[Flow]) -> Vec<(NaiveDate, i128)> {
        let mut days = self.days(extra);
        for flow in self.owner_flows(extra) {
            *days.entry(flow.date).or_default() += flow.amount;
        }
        let mut balance = self.opening;
        days.into_iter()
            .map(|(date, net)| {
                balance += net;
                (date, balance)
            })
            .collect()
    }

    /// The first day cash ends below `floor`, if any.
    pub fn shortfall(&self, extra: &[Flow], floor: i128) -> Option<Shortfall> {
        self.path(extra)
            .into_iter()
            .find(|&(_, balance)| balance < floor)
            .map(|(date, balance)| Shortfall { date, balance, gap: floor - balance })
    }

    /// The lowest end of day, and when (the start if nothing moves).
    pub fn low(&self, extra: &[Flow]) -> (NaiveDate, i128) {
        self.path(extra)
            .into_iter()
            .fold((self.start, self.opening), |low, (date, balance)| if balance < low.1 { (date, balance) } else { low })
    }

    /// Would `new` fit with `held`, keeping cash at or above `floor` every day? A
    /// reservation in `held` with `new`'s key is the one it replaces.
    pub fn quote(&self, held: &[Reservation], new: &Reservation, floor: i128, pay: &PayCalendar) -> Verdict {
        let mut extra: Vec<Flow> = held.iter().filter(|r| r.key != new.key).flat_map(|r| r.flows(pay, self.due())).collect();
        extra.extend(new.flows(pay, self.due()));
        match self.shortfall(&extra, floor) {
            Some(short) => Verdict::Refused(short),
            None => {
                let (low, balance) = self.low(&extra);
                Verdict::Fits { low, balance }
            }
        }
    }

    /// Monthly totals over the horizon.
    pub fn months(&self, extra: &[Flow]) -> Vec<Month> {
        let mut out: Vec<Month> = Vec::new();
        let path: BTreeMap<NaiveDate, i128> = self.path(extra).into_iter().collect();
        let owner = self.owner_flows(extra);
        let mut period = Period::of(self.start);
        let mut balance = self.opening;
        while period.first_day() <= self.horizon {
            let (first, last) = (period.first_day().max(self.start), period.last_day().min(self.horizon));
            let mut month = Month { period, inflow: 0, outflow: 0, close: balance, low: (first, balance) };
            for flow in self.counted(extra).chain(&owner).filter(|f| f.date >= first && f.date <= last) {
                if flow.amount >= 0 {
                    month.inflow += flow.amount;
                } else {
                    month.outflow -= flow.amount;
                }
            }
            for (&date, &b) in path.range(first..=last) {
                balance = b;
                if b < month.low.1 {
                    month.low = (date, b);
                }
            }
            month.close = balance;
            out.push(month);
            period = period.next();
        }
        out
    }

    /// The share of the forecast's movement, by value, that rests on each basis.
    pub fn by_basis(&self) -> BTreeMap<Basis, i128> {
        let mut out = BTreeMap::new();
        let owner = self.owner_flows(&[]);
        for flow in self.counted(&[]).chain(&owner) {
            *out.entry(flow.basis).or_default() += flow.amount.abs();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const M: i128 = 100_000_000; // £1m in pence

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2027, m, d).unwrap()
    }

    fn pay() -> PayCalendar {
        PayCalendar { wages_day: 28, tax_day: 22, tax_percent: 14 }
    }

    fn bid(key: &str, date: NaiveDate, millions: i64) -> Reservation {
        Reservation {
            key: key.into(),
            club: 1,
            memo: "fee".into(),
            payments: vec![Payment { date, amount: Pence::new(millions * 100_000_000) }],
            wage: None,
        }
    }

    /// The plan's collision test: £10m on 1 July with a £2m reserve, £2m of payroll on the
    /// 5th and £6m coming in on the 25th.
    fn july(receipt: NaiveDate) -> Forecast {
        Forecast {
            club: 1,
            start: day(7, 1),
            horizon: day(7, 1).checked_add_months(chrono::Months::new(36)).unwrap(),
            opening: 10 * M,
            flows: vec![
                Flow { date: day(7, 5), amount: -2 * M, basis: Basis::Contracted, what: "payroll".into() },
                Flow { date: receipt, amount: 6 * M, basis: Basis::Booked, what: "receipt".into() },
            ],
            support: None,
            overdue: true,
        }
    }

    /// The collision test with bid A's day gone by: it was to be paid on 28 June and nobody
    /// has paid or released it. By hand: £10m less A's £4m on 1 July, less £2m of payroll on
    /// the 5th, leaves £4m, so B's £3m on the 12th reaches £1m, £1m short of the reserve,
    /// as it does when A is still to come. £2m would still fit.
    #[test]
    fn a_hold_whose_day_has_passed_is_still_held() {
        let forecast = july(day(7, 25));
        let held = [bid("A", day(6, 28), 4)];
        assert_eq!(
            forecast.quote(&held, &bid("B", day(7, 12), 3), 2 * M, &pay()),
            Verdict::Refused(Shortfall { date: day(7, 12), balance: M, gap: M })
        );
        assert_eq!(
            forecast.quote(&held, &bid("B", day(7, 12), 2), 2 * M, &pay()),
            Verdict::Fits { low: day(7, 12), balance: 2 * M }
        );
        // Older careers forgot it, and must go on doing so: £10m less £2m less £3m is £5m.
        let older = Forecast { overdue: false, ..forecast };
        assert_eq!(
            older.quote(&held, &bid("B", day(7, 12), 3), 2 * M, &pay()),
            Verdict::Fits { low: day(7, 12), balance: 5 * M }
        );
    }

    #[test]
    fn an_owner_covers_a_gap_within_his_willing_cap_and_no_further() {
        use crate::finance::owner::{Owner, OwnerKind};
        let floor = 2 * M;
        let mut forecast = july(day(7, 25));
        // £15m on 10 August takes the club to −£1m: £3m below the floor.
        let bid15 = bid("A", day(8, 10), 15);
        assert_eq!(
            forecast.quote(&[], &bid15, floor, &pay()),
            Verdict::Refused(Shortfall { date: day(8, 10), balance: -M, gap: 3 * M })
        );
        // A £100m local owner with ambition 0.5: a £10m cap, of which he will offer 73.1%.
        let owner = Owner { kind: OwnerKind::LocalBusiness, wealth: Pence::new(10_000_000_000), stance: 8_500, ambition: 500 };
        assert_eq!(owner.cap(), 1_000_000_000);
        forecast.support = Some(Support { owner, floor, history: Vec::new(), opened: day(6, 1) });
        // On 1 July he sees the dip in July-September and puts in the £3m that day.
        let extra = bid15.flows(&pay(), Some(day(7, 1)));
        let put = forecast.owner_flows(&extra);
        assert_eq!(put.len(), 1);
        assert_eq!((put[0].date, put[0].amount), (day(7, 1), 3 * M));
        assert_eq!(forecast.quote(&[], &bid15, floor, &pay()), Verdict::Fits { low: day(8, 10), balance: floor });
        // £22m, a £10m gap, is beyond him: £7.31m on 1 July, then on 1 August his willing
        // share of the £2.69m left (σ(1 − 1.5·7.31/32) ≈ 0.659), £1.77m. Cash reaches
        // £1.08m, still short.
        let bid22 = bid("A", day(8, 10), 22);
        let put: Vec<i128> = forecast.owner_flows(&bid22.flows(&pay(), Some(day(7, 1)))).iter().map(|f| f.amount).collect();
        assert_eq!(put[..2], [731_000_000, 177_000_000]);
        assert_eq!(
            forecast.quote(&[], &bid22, floor, &pay()),
            Verdict::Refused(Shortfall { date: day(8, 10), balance: 108_000_000, gap: 92_000_000 })
        );
        // A dip in October is out of July's sight: he funds it on 1 August, not before.
        let late = bid("L", day(10, 10), 15);
        let put = forecast.owner_flows(&late.flows(&pay(), Some(day(7, 1))));
        assert_eq!(put.iter().map(|f| f.date).collect::<Vec<_>>(), vec![day(8, 1)]);
        // With what he has already put in this year, less is left.
        forecast.support.as_mut().unwrap().history = vec![(day(7, 1), 9 * M)];
        assert!(matches!(forecast.quote(&[], &bid15, floor, &pay()), Verdict::Refused(_)));
    }

    #[test]
    fn two_bids_that_fit_alone_collide_on_the_twelfth() {
        let forecast = july(day(7, 25));
        let floor = 2 * M;
        let (a, b) = (bid("A", day(7, 10), 4), bid("B", day(7, 12), 3));
        assert!(matches!(forecast.quote(&[], &a, floor, &pay()), Verdict::Fits { .. }));
        assert!(matches!(forecast.quote(&[], &b, floor, &pay()), Verdict::Fits { .. }));
        // Together they reach £1m on the 12th, though July closes at £7m.
        let refused = Verdict::Refused(Shortfall { date: day(7, 12), balance: M, gap: M });
        assert_eq!(forecast.quote(std::slice::from_ref(&a), &b, floor, &pay()), refused);
        let held = [a.clone(), bid("B", day(7, 26), 3)];
        assert_eq!(forecast.months(&held.iter().flat_map(|r| r.flows(&pay(), Some(day(7, 1)))).collect::<Vec<_>>())[0].close, 7 * M);
        // B on the 26th, after the receipt, fits.
        assert!(matches!(forecast.quote(std::slice::from_ref(&a), &bid("B", day(7, 26), 3), floor, &pay()), Verdict::Fits { .. }));
        // In the other order the second is refused on the same day.
        assert_eq!(forecast.quote(std::slice::from_ref(&b), &a, floor, &pay()), refused);
        // With A released, B fits; a replacement for A is judged without the A it replaces.
        assert!(matches!(forecast.quote(&[], &b, floor, &pay()), Verdict::Fits { .. }));
        let a2 = bid("A", day(7, 10), 2);
        assert!(matches!(forecast.quote(&[a.clone(), b.clone()], &a2, floor, &pay()), Verdict::Fits { .. }));
        // A receipt that comes late, on the 30th, no longer covers B on the 26th.
        let late = july(day(7, 30));
        assert_eq!(
            late.quote(std::slice::from_ref(&a), &bid("B", day(7, 26), 3), floor, &pay()),
            Verdict::Refused(Shortfall { date: day(7, 26), balance: M, gap: M })
        );
    }

    #[test]
    fn a_payment_past_the_horizon_meets_no_unbooked_income() {
        let mut forecast = july(day(7, 25));
        // Estimated income runs to the horizon and stops; a tail in month 37 is tested
        // against what is left then.
        forecast.flows.push(Flow { date: forecast.horizon, amount: 20 * M, basis: Basis::Estimated, what: "season".into() });
        forecast.flows.push(Flow { date: forecast.horizon + chrono::Duration::days(20), amount: 50 * M, basis: Basis::Estimated, what: "beyond".into() });
        let tail = forecast.horizon + chrono::Duration::days(30);
        assert!(matches!(forecast.quote(&[], &bid("T", tail, 30), 2 * M, &pay()), Verdict::Fits { .. }));
        let refused = forecast.quote(&[], &bid("T", tail, 33), 2 * M, &pay());
        assert_eq!(refused, Verdict::Refused(Shortfall { date: tail, balance: M, gap: M }));
    }

    #[test]
    fn a_wage_is_paid_the_month_after_it_is_earned_as_the_books_post_it() {
        let flows = pay().flows(10_000 * 100, day(9, 9), day(10, 31), Basis::Contracted, "x");
        // September from the 9th: 22 days of 30; October whole.
        assert_eq!(flows[0], Flow { date: day(10, 28), amount: -(1_000_000 * 22 * 52 / 360), basis: Basis::Contracted, what: "x, 2027-09 wages".into() });
        assert_eq!(flows[1].date, day(10, 22));
        assert_eq!(flows[1].amount, flows[0].amount * 14 / 100);
        assert_eq!(flows[2].amount, -(1_000_000 * 31 * 52 / (12 * 31)));
        assert_eq!(flows[2].date, day(11, 28));
        assert_eq!(flows.len(), 4);
    }
}
