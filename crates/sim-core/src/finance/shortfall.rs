//! What a club pays when its cash will not cover the day (finance plan step F9). Without
//! this a club short of money would simply pay from below zero, which is a grant nobody
//! gave. Here it draws a bank facility, which is debt with interest and a limit, and past
//! the limit it leaves bills unpaid: they stay owed, oldest and most urgent first.
//!
//! The arithmetic is here; `world::finance` posts it, in careers whose boards approve
//! their spending (spending model 2).

use chrono::NaiveDate;

use super::books::{Books, Kind, Obligation, ObligationId, Side};
use super::ledger::ClubId;

/// A club's facility: this share of the season's scheduled income (*prior*: about what a
/// bank lends against league money already due).
pub const FACILITY_PERCENT: i128 = 10;
/// The facility is drawn in steps of £10,000, as an owner funds.
pub const DRAW_STEP: i128 = 1_000_000;

/// Who is paid first (*prior*: the squad and staff, the tax on their wages, other clubs,
/// then suppliers and the leagues' levies).
pub fn priority(kind: Kind) -> u8 {
    match kind {
        Kind::Wages => 0,
        Kind::Tax => 1,
        Kind::TransferFee => 2,
        Kind::Other | Kind::Sponsorship => 3,
        Kind::Fine => 4,
    }
}

/// A bill due by today.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bill {
    pub key: String,
    pub id: ObligationId,
    pub kind: Kind,
    pub due: NaiveDate,
    pub owed: i128,
    /// Paid in full or not at all: one instalment between two clubs. The payroll, a tax
    /// bill or a month's suppliers are many creditors, and some can be paid.
    pub whole: bool,
    /// From before its club went into administration, and paid after what has come since.
    pub old: bool,
}

/// What a club does about its bills.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Plan {
    /// Drawn on the facility first.
    pub draw: i128,
    /// Bills paid, in order, and how much of each.
    pub pay: Vec<(String, i128)>,
}

/// Draw what `need` takes beyond `cash`, in steps and within the `room` left.
pub fn draw(cash: i128, room: i128, need: i128) -> i128 {
    let short = need - cash.max(0);
    if short <= 0 {
        return 0;
    }
    let steps = short.div_euclid(DRAW_STEP) + i128::from(short.rem_euclid(DRAW_STEP) != 0);
    (steps * DRAW_STEP).min(room.max(0))
}

/// Pay `bills` from `cash` and up to `room` more on the facility: by priority, then the
/// day each fell due, then the order they were raised, what is `old` after the rest. Cash never goes below zero.
pub fn plan(cash: i128, room: i128, mut bills: Vec<Bill>) -> Plan {
    bills.sort_by_key(|b| (b.old, priority(b.kind), b.due, b.id));
    let need = bills.iter().map(|b| b.owed).sum();
    let draw = draw(cash, room, need);
    let mut left = cash.max(0) + draw;
    let mut pay = Vec::new();
    for bill in bills {
        let amount = if bill.owed <= left { bill.owed } else if bill.whole { 0 } else { left };
        if amount > 0 {
            left -= amount;
            pay.push((bill.key, amount));
        }
    }
    Plan { draw, pay }
}

/// A club's unpaid bills on a day.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Arrears {
    pub owed: i128,
    /// The part of it owed to the squad and staff.
    pub wages: i128,
    /// The oldest bill's days overdue.
    pub oldest: i64,
}

impl Books {
    /// What `club` had not paid at the end of `day` of the bills due by then.
    pub fn arrears(&self, club: ClubId, day: NaiveDate) -> Arrears {
        let mut out = Arrears::default();
        for bill in self.open_obligations(club).filter(|o| o.side == Side::Payable && o.due < day) {
            let owed = i128::from(bill.outstanding().pence());
            out.owed += owed;
            if bill.kind == Kind::Wages {
                out.wages += owed;
            }
            out.oldest = out.oldest.max((day - bill.due).num_days());
        }
        out
    }

    /// The payrolls `club` did not pay in full on the day, by when they fell due, and the
    /// day each was cleared.
    pub fn late_payrolls(&self, club: ClubId, today: NaiveDate) -> Vec<(NaiveDate, Option<NaiveDate>)> {
        let cleared = |o: &Obligation| {
            let last = o.settlements.iter().chain(&o.adjustments).map(|m| m.date).max();
            last.filter(|_| o.outstanding().is_zero())
        };
        self.obligations_of(club)
            .filter(|o| o.kind == Kind::Wages && o.side == Side::Payable && o.due < today)
            .map(|o| (o.due, cleared(o)))
            .filter(|&(due, cleared)| cleared.is_none_or(|day| day > due))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2027, 1, day).unwrap()
    }

    fn bill(id: u32, kind: Kind, due: u32, owed: i128) -> Bill {
        Bill { key: format!("b{id}"), id: ObligationId(id), kind, due: d(due), owed, whole: kind == Kind::TransferFee, old: false }
    }

    fn paid(plan: &Plan) -> Vec<(&str, i128)> {
        plan.pay.iter().map(|(k, a)| (k.as_str(), *a)).collect()
    }

    #[test]
    fn a_club_with_the_money_pays_everything_and_borrows_nothing() {
        let bills = vec![bill(1, Kind::Other, 5, 300), bill(2, Kind::Wages, 28, 700)];
        let plan = plan(1_000, 5_000_000, bills);
        assert_eq!(plan.draw, 0);
        assert_eq!(paid(&plan), [("b2", 700), ("b1", 300)]);
    }

    #[test]
    fn the_facility_covers_a_gap_in_steps_up_to_its_limit() {
        assert_eq!(draw(0, 5_000_000, 1), 1_000_000);
        assert_eq!(draw(0, 5_000_000, 1_000_000), 1_000_000);
        assert_eq!(draw(0, 5_000_000, 1_000_001), 2_000_000);
        assert_eq!(draw(400_000, 5_000_000, 1_400_001), 2_000_000);
        // Never past the limit, and never more than is left of it.
        assert_eq!(draw(0, 1_500_000, 9_000_000), 1_500_000);
        assert_eq!(draw(0, -5, 9_000_000), 0);
        assert_eq!(draw(10, 1_500_000, 10), 0);
    }

    #[test]
    fn past_the_limit_wages_come_first_and_the_oldest_first_among_equals() {
        let bills = vec![
            bill(1, Kind::Fine, 1, 100),
            bill(2, Kind::TransferFee, 2, 400),
            bill(3, Kind::Wages, 28, 500),
            bill(4, Kind::Wages, 3, 200),
            bill(5, Kind::Tax, 22, 100),
            bill(6, Kind::Other, 9, 80),
        ];
        // £9.00 of cash: both payrolls and the tax leave 100, which cannot pay a whole
        // instalment but pays the suppliers and part of the levy.
        let plan = plan(900, 0, bills);
        assert_eq!(plan.draw, 0);
        assert_eq!(paid(&plan), [("b4", 200), ("b3", 500), ("b5", 100), ("b6", 80), ("b1", 20)]);
    }

    #[test]
    fn a_payroll_is_paid_in_part_with_what_there_is() {
        let plan = plan(300, 0, vec![bill(1, Kind::Wages, 28, 1_000)]);
        assert_eq!(paid(&plan), [("b1", 300)]);
        assert!(super::plan(0, 0, vec![bill(1, Kind::Wages, 28, 1_000)]).pay.is_empty());
    }

    /// Whatever the cash and bills, nothing is paid that is not there or not owed.
    #[test]
    fn a_plan_never_overspends() {
        let mut state = 7u64;
        let mut next = |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        for _ in 0..2_000 {
            let kinds = [Kind::Wages, Kind::Tax, Kind::TransferFee, Kind::Other, Kind::Fine];
            let bills: Vec<Bill> = (0..next(7) as u32)
                .map(|k| bill(k, kinds[next(5) as usize], 1 + next(28) as u32, 1 + i128::from(next(4_000_000))))
                .collect();
            let (cash, room) = (i128::from(next(6_000_000)), i128::from(next(4_000_000)));
            let plan = plan(cash, room, bills.clone());
            let spent: i128 = plan.pay.iter().map(|(_, a)| a).sum();
            assert!(plan.draw <= room && spent <= cash + plan.draw);
            for (key, amount) in &plan.pay {
                let bill = bills.iter().find(|b| b.key == *key).unwrap();
                assert!(*amount <= bill.owed && (!bill.whole || *amount == bill.owed));
            }
            let need: i128 = bills.iter().map(|b| b.owed).sum();
            if cash + room >= need {
                assert_eq!(spent, need);
            }
        }
    }
}
