//! The money page: one club's cash ahead and behind, its budget, its season so far and its
//! league's cost rule.

use std::collections::BTreeMap;

use serde::Serialize;
use sim_core::finance::ledger::{Period, Reason};
use sim_core::finance::rules::Finding;
use sim_core::{CashScenario, World, WorldError};

use super::words;
use crate::StoreError;

/// Every sum here is in whole pounds.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Page {
    today: String,
    cash: i64,
    floor: i64,
    /// The lowest day the forecast sees, and the balance then.
    low: (String, i64),
    /// Cash at the end of each month so far, and what the forecast makes of the next ones.
    past: Vec<(String, i64)>,
    ahead: Vec<Month>,
    owner: Option<Owner>,
    budget: Budget,
    /// The season so far, from `since`: income, then costs.
    since: String,
    income: Vec<(&'static str, i64)>,
    costs: Vec<(&'static str, i64)>,
    facility: (i64, i64),
    /// Bills due and not paid, and how many days the oldest is late.
    unpaid: (i64, i64),
    /// How late it pays its squad, their tax and other clubs, where the league counts (the
    /// EFL's days since 1 July).
    late: Option<Late>,
    /// The club's times in administration, latest first.
    administration: Vec<Administration>,
    rule: Option<Rule>,
    /// The tests of a club's money, by name: the Premier League's three, and the football
    /// regulator's reading of its plan where there is one.
    tests: Vec<(&'static str, Rule)>,
    orders: Vec<Order>,
    /// What the board has refused or cut lately.
    rulings: Vec<Ruling>,
}

#[derive(Serialize)]
struct Month {
    month: String,
    income: i64,
    spending: i64,
    close: i64,
    low: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Owner {
    kind: &'static str,
    wealth: i64,
    /// The most he could put in a financial year, what he still could this one, and what
    /// he has put in since the career opened.
    cap: i64,
    room: i64,
    put_in: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Budget {
    /// The share of football revenue the board lets the squad cost, in percent.
    stance: f64,
    revenue: i64,
    wages: i64,
    amortisation: i64,
    headroom: i64,
    weekly: i64,
    fee: i64,
    /// Whether cash, and not the squad's cost, sets the fee.
    cash_binds: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Rule {
    authority: &'static str,
    source: &'static str,
    /// In percent, with the lines the rule draws.
    ratio: Option<f64>,
    limits: Vec<(&'static str, f64)>,
    finding: String,
    within: bool,
    reason: String,
    lines: Vec<(String, i64, bool)>,
    gaps: Vec<String>,
    /// `None` without the rules in this career; `Some(false)` when nothing follows.
    enforced: Option<bool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Late {
    days: u32,
    owed: i64,
    /// The league registers nobody for the club until it has paid.
    embargo: bool,
    /// The last day it may pay no fee for a player.
    no_fees: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Administration {
    since: String,
    /// What it owed that day to football creditors, the bank and everybody else.
    owed: (i64, i64, i64),
    /// What its prospective buyer has lent it.
    lent: i64,
    sold: Option<Sold>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Sold {
    date: String,
    owner: &'static str,
    /// What he put in, beside his loans.
    capital: i64,
    /// What football creditors, the bank and everybody else got.
    paid: (i64, i64, i64),
    /// What everybody else got in the pound, in words.
    rate: Option<String>,
}

#[derive(Serialize)]
struct Order {
    key: String,
    notified: String,
    authority: &'static str,
    remedy: String,
    stage: String,
    /// It can still be challenged.
    open: bool,
}

#[derive(Serialize)]
struct Ruling {
    date: String,
    player: String,
    text: String,
}

/// A line of the season so far, and the accounts it adds up.
pub(super) type Line = (&'static str, std::ops::RangeInclusive<u16>);

pub(super) const INCOME: [Line; 8] = [
    ("League money", 4100..=4110),
    ("Parachute and solidarity", 4120..=4120),
    ("European competitions", 4130..=4130),
    ("Domestic cups", 4140..=4140),
    ("Matchday", 4200..=4220),
    ("Commercial", 4300..=4340),
    ("Player sales", 4400..=4410),
    ("Other", 4411..=4999),
];
pub(super) const COSTS: [Line; 8] = [
    ("Player wages and tax", 5100..=5110),
    ("Coaches and staff", 5120..=5140),
    ("Agents", 5200..=5200),
    ("Transfer fees written down", 5300..=5310),
    ("Running costs", 5400..=5450),
    ("Loan fees", 5500..=5500),
    ("Fines and legal", 5600..=5600),
    ("Interest and tax", 5700..=5999),
];

fn whole(pence: i128) -> i64 {
    (pence / 100) as i64
}

fn owed(owed: &sim_core::finance::administration::Owed) -> (i64, i64, i64) {
    let whole = |p: sim_core::finance::money::Pence| p.pence() / 100;
    (whole(owed.football), whole(owed.bank), whole(owed.rest))
}

pub(super) fn page(world: &World) -> Result<Page, StoreError> {
    let books = world.books().ok_or_else(|| StoreError::InvalidSave("this career has no books".into()))?;
    let team = world.managed_club().ok_or(WorldError::NoMatchday)?;
    let club = team.0 as u32;
    let today = world.today();
    let forecast = world.forecast(club, CashScenario::Base)?;
    let held: Vec<_> = books.reservations(club)
        .flat_map(|r| r.flows(&sim_core::finance::forecast::PayCalendar {
            wages_day: 28, tax_day: 22, tax_percent: books.payroll_tax(club, today),
        }, forecast.due()))
        .collect();
    let (low, balance) = forecast.low(&held);
    let b = world.budget(club)?;
    let now = Period::of(today);
    // The season's first month, or the month the books opened if that is later.
    let start = Period { year: now.year - i32::from(now.month < 7), month: 7 };

    let mut months: BTreeMap<(i32, u32), i128> = BTreeMap::new();
    let mut accounts: BTreeMap<u16, i128> = BTreeMap::new();
    let mut opened = None;
    for journal in books.ledger().journals_of(club) {
        let request = &journal.request;
        let opening = request.reason == Reason::Opening;
        if opening && opened.is_none() {
            opened = Some(request.effective);
        }
        let month = Period::of(request.effective);
        for line in &request.lines {
            if line.account == 1000 {
                *months.entry((month.year, month.month)).or_default() += i128::from(line.amount.pence());
            }
            if !opening && line.account >= 4000 && (month.year, month.month) >= (start.year, start.month) {
                *accounts.entry(line.account).or_default() += i128::from(line.amount.pence());
            }
        }
    }
    let mut cash = 0;
    let past = months.iter()
        .filter_map(|(&(year, month), change)| {
            cash += change;
            ((year, month) < (now.year, now.month)).then(|| (Period { year, month }.to_string(), whole(cash)))
        })
        .collect();
    let sum = |range: &std::ops::RangeInclusive<u16>, sign: i128| {
        whole(sign * accounts.range(range.clone()).map(|(_, v)| v).sum::<i128>())
    };
    let since = opened.filter(|day| Period::of(*day) >= start).unwrap_or_else(|| start.first_day());
    let arrears = books.arrears(club, today);
    let (drawn, limit) = world.facility(club);
    let name = |player: u64| {
        let id = sim_core::PersonId(player);
        world.matchday().and_then(|s| s.players.get(&id)).map(|p| p.name.clone())
            .or_else(|| world.academy_name(id))
            .unwrap_or_else(|| "A player from outside the league".to_string())
    };
    let put_in: i128 = books.funding(club).iter().map(|(_, a)| a).sum();
    let rule = |view: sim_core::CostView| {
        let w = &view.working;
        let percent = |bps: i128| bps as f64 / 100.0;
        Rule {
            authority: view.authority.label(),
            source: w.source,
            ratio: w.ratio.as_ref().map(|r| percent(r.basis_points())),
            limits: w.thresholds.iter().map(|t| (t.name, percent(i128::from(t.bps)))).collect(),
            finding: words::finding(w.outcome.finding()),
            within: matches!(w.outcome.finding(), Finding::Within),
            reason: w.reason.clone(),
            lines: w.lines.iter().map(|l| (l.name.clone(), l.amount.pence() / 100, l.counted)).collect(),
            gaps: view.gaps.iter().cloned().chain(w.unverified().into_iter().map(String::from))
                .chain(w.not_covered.iter().map(|s| s.to_string())).collect(),
            enforced: world.regulation_rule().map(|(_, _, enforced)| enforced),
        }
    };
    Ok(Page {
        today: today.to_string(),
        cash: whole(books.ledger().balance(club, 1000)),
        floor: whole(world.cash_floor(club)),
        low: (low.to_string(), whole(balance)),
        past,
        ahead: forecast.months(&held).iter()
            .map(|m| Month {
                month: m.period.to_string(),
                income: whole(m.inflow),
                spending: whole(m.outflow),
                close: whole(m.close),
                low: whole(m.low.1),
            })
            .collect(),
        owner: b.owner.map(|o| Owner {
            kind: o.kind.label(),
            wealth: whole(i128::from(o.wealth.pence())),
            cap: whole(o.cap()),
            room: whole(b.owner_room),
            put_in: whole(put_in),
        }),
        budget: Budget {
            stance: f64::from(b.budget.stance) / 100.0,
            revenue: whole(b.budget.revenue),
            wages: whole(b.budget.wages),
            amortisation: whole(b.budget.amortisation),
            headroom: whole(b.budget.headroom),
            weekly: whole(b.weekly_wages),
            fee: whole(b.transfer),
            cash_binds: b.fee_by_cash < b.budget.fee_by_squad_cost,
        },
        since: since.to_string(),
        income: INCOME.iter().map(|(name, range)| (*name, sum(range, -1))).filter(|(_, v)| *v != 0).collect(),
        costs: COSTS.iter().map(|(name, range)| (*name, sum(range, 1))).filter(|(_, v)| *v != 0).collect(),
        facility: (whole(i128::from(drawn.pence())), whole(i128::from(limit.pence()))),
        unpaid: (whole(arrears.owed), arrears.oldest),
        late: world.lateness(club).map(|l| Late {
            days: l.days,
            owed: whole(i128::from(l.owed.pence())),
            embargo: l.embargo,
            no_fees: l.no_fees.map(|day| day.to_string()),
        }),
        administration: books.administrations().iter().rev().filter(|p| p.club == club)
            .map(|p| Administration {
                since: p.entered.to_string(),
                owed: owed(&p.owed),
                lent: whole(i128::from(p.lent.pence())),
                sold: p.sale.map(|s| Sold {
                    date: s.date.to_string(),
                    owner: s.owner.kind.label(),
                    capital: whole(i128::from(s.capital.pence())),
                    paid: owed(&s.paid),
                    rate: s.in_the_pound().map(words::rate_of),
                }),
            })
            .collect(),
        rule: world.cost_view(club)?.map(&rule),
        tests: {
            let plan = if world.licensed() { world.licence_view(club)? } else { None };
            let plan = plan.map(|view| (sim_core::finance::regulator::Check::Plan, view));
            let europe = world.uefa_cost_view(club)?.map(|view| (sim_core::finance::regulator::Check::Europe, view));
            world.resilience_view(club)?.into_iter().chain(plan).chain(europe).map(|(check, view)| (check.label(), rule(view))).collect()
        },
        orders: books.cases().iter().filter(|c| c.order.club == club).rev()
            .map(|c| Order {
                key: c.order.key.clone(),
                notified: c.order.notified.to_string(),
                authority: c.order.authority.label(),
                remedy: c.order.remedy.to_string(),
                stage: words::stage(c, today),
                open: c.challenged.is_none() && c.decisions.is_empty() && today <= c.order.dispute_by,
            })
            .collect(),
        rulings: books.rulings().iter().rev().filter(|r| r.club == club).take(12)
            .map(|r| Ruling { date: r.date.to_string(), player: name(r.player), text: words::ruling(r) })
            .collect(),
    })
}
