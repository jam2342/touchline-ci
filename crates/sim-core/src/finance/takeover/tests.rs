use super::*;
use crate::finance::books::Books;
use crate::finance::ledger::{Currency, Line, Reason, Request};

const CLUB: ClubId = 7;

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// Millions of pounds.
fn m(millions: i64) -> Pence {
    Pence::new(millions * 100_000_000)
}

fn owner(kind: OwnerKind, wealth: i64, ambition: u16) -> Owner {
    Owner { kind, wealth: m(wealth), stance: 8_500, ambition }
}

/// The Premier League's owners as a career opens are 35% billionaires, 35% multi-sport, 10%
/// funds, 10% state-linked and 10% multi-club. Nobody's hazard moves with his years but a
/// fund's, whose years are uniform on (0, 6): its exit term averages 0.25 · E[(y − 5)⁺] =
/// 0.25 · 1/12. So 2.2 · (.35·.03 + .35·.06 + .1·(.1 + 1/48) + .1·.01 + .1·.06) = 0.111, and
/// the 23 real clubs give 23/206 = 0.112 with a standard error of 0.023.
#[test]
fn a_premier_league_club_is_sold_once_in_nine_years() {
    let n = 10_000;
    let by_hand = 2.2 * (0.0105 + 0.021 + 0.1 * (0.1 + 1.0 / 48.0) + 0.001 + 0.006);
    let mix = buyers("ENG", 1).unwrap();
    let mean: f64 = mix.iter().map(|&(kind, weight)| {
        let years = (0..n).map(|k| years_held(kind, (f64::from(k) + 0.5) / f64::from(n)));
        f64::from(weight) / 100.0 * years.map(|y| hazard(kind, y, 0.0, false)).sum::<f64>() / f64::from(n)
    }).sum();
    assert!((HAZARD_FIT * mean - by_hand).abs() < 1e-4, "{mean}");
    assert!((by_hand - 23.0 / 206.0).abs() < 0.2 * 23.0 / 206.0 / 23f64.sqrt());
    // Twelve months of draws come to the year's hazard.
    let kept = (1.0 - monthly(0.05)).powi(12);
    assert!((kept - (-HAZARD_FIT * 0.05f64).exp()).abs() < 1e-12);
    // The others' years are exponential with the same mean, but for the cut at 45.
    let mean: f64 = (0..n).map(|k| years_held(Billionaire, (f64::from(k) + 0.5) / f64::from(n))).sum::<f64>() / f64::from(n);
    assert!((mean - 9.0 * (1.0 - (-5.0f64).exp())).abs() < 0.01, "{mean}");
}

#[test]
fn tired_owners_and_old_funds_sell_and_supporters_never_do() {
    assert_eq!(hazard(FanTrust, 40.0, 9.0, true), 0.0);
    // Nothing moves until he has put in all he meant to; twice that is e^1.2.
    assert_eq!(hazard(Billionaire, 3.0, 1.0, false), 0.03);
    assert!((hazard(Billionaire, 3.0, 2.0, false) - 0.03 * 1.2f64.exp()).abs() < 1e-12);
    assert!((hazard(LocalBusiness, 3.0, 2.0, true) - 0.05 * 1.8f64.exp()).abs() < 1e-12);
    // Never past e^3, however much he has lost.
    assert!((hazard(LocalBusiness, 3.0, 50.0, true) - 0.05 * 3f64.exp()).abs() < 1e-12);
    // A fund in its seventh year: 0.10 + 0.25 · 2.
    assert!((hazard(PrivateEquity, 7.0, 0.0, false) - 0.60).abs() < 1e-12);
    assert_eq!(hazard(PrivateEquity, 5.0, 0.0, false), 0.10);
}

#[test]
fn a_club_costs_its_income_and_squad_less_its_debts() {
    let (income, squad) = (i128::from(m(200).pence()), i128::from(m(300).pence()));
    // 3.2 · 200 + 0.4 · 300 = £760m, less £160m owed: £600m.
    let debt = i128::from(m(160).pence());
    assert_eq!(price(3.2, income, squad, debt, 1.0), i128::from(m(600).pence()));
    // A bidder who thinks it worth a tenth more: £836m less the debt.
    assert_eq!(price(3.2, income, squad, debt, 1.1), i128::from(m(676).pence()));
    // A club worth less than it owes goes for £1.
    assert_eq!(price(0.6, income, 0, i128::from(m(500).pence()), 1.0), 100);
    let buyer = owner(Billionaire, 700, 500);
    assert!(can_pay(&buyer, i128::from(m(600).pence()), i128::from(m(50).pence())));
    assert!(!can_pay(&buyer, i128::from(m(600).pence()), i128::from(m(51).pence())));
    assert_eq!((multiple(true, 1), multiple(true, 4)), (3.2, 0.6));
    assert!((multiple(false, 2) - 1.6 * 2.0 / 3.0).abs() < 1e-12);
}

#[test]
fn bidders_and_days_follow_their_distributions() {
    let n = 100_000;
    let grid = |f: &dyn Fn(f64) -> f64| (0..n).map(|k| f((f64::from(k) + 0.5) / f64::from(n))).sum::<f64>() / f64::from(n);
    for (division, attraction) in [(1, 1.5), (2, 1.0), (3, 0.5), (4, 0.5)] {
        let mean = grid(&|u| f64::from(bidders(division, u)));
        assert!((mean - 1.0 - 0.8 * attraction).abs() < 1e-3, "{division}: {mean}");
    }
    for limits in [TALKS, REVIEW] {
        let mean = grid(&|u| triangular(u, limits));
        assert!((mean - (limits.0 + limits.1 + limits.2) / 3.0).abs() < 1e-2, "{mean}");
        assert!((triangular(0.0, limits) - limits.0).abs() < 1e-9 && (triangular(1.0, limits) - limits.2).abs() < 1e-9);
    }
    for nation in ["ENG", "FRA", "ESP", "ITA", "TUR"] {
        for division in 1..=4 {
            let mix = buyers(nation, division).unwrap();
            assert_eq!(mix.iter().map(|m| m.1).sum::<u32>(), 100, "{nation} {division}");
            assert!(mix.iter().all(|m| m.0 != FanTrust));
        }
    }
    assert!(buyers("GER", 1).is_none());
}

fn opened() -> Books {
    let mut books = Books::new();
    let request = Request {
        key: "open".into(), club: CLUB, currency: Currency::Gbp, effective: d(2026, 7, 1), reason: Reason::Opening,
        memo: String::new(), lines: vec![Line::debit(1000, m(1)), Line::credit(3000, m(1))], reverses: None,
    };
    books.apply(&Command::Open { request, inherited: Vec::new() }).unwrap();
    books.apply(&Command::Owner { club: CLUB, owner: owner(LocalBusiness, 20, 400) }).unwrap();
    let lines = vec![Line::debit(1000, m(2)), Line::credit(3200, m(2))];
    books.apply(&Command::Post { request: Request {
        key: "owner".into(), club: CLUB, currency: Currency::Gbp, effective: d(2026, 8, 1), reason: Reason::OwnerFunding,
        memo: String::new(), lines, reverses: None,
    } }).unwrap();
    books
}

#[test]
fn a_sale_goes_step_by_step_and_the_log_rebuilds_it() {
    let mut books = opened();
    let step = |date, step| Command::Ownership { club: CLUB, date, step };
    let bad = |result: Result<crate::finance::command::Outcome, FinanceError>| matches!(result, Err(FinanceError::BadSale(CLUB, _)));
    let bid = Bid { owner: owner(Billionaire, 2_000, 900), price: m(30), decision: d(2027, 5, 1) };
    assert!(bad(books.apply(&step(d(2026, 9, 1), Step::Agreed { bid }))));
    assert!(books.apply(&step(d(2026, 9, 1), Step::Listed)).unwrap().changed());
    assert!(!books.apply(&step(d(2026, 9, 1), Step::Listed)).unwrap().changed());
    assert!(bad(books.apply(&step(d(2026, 10, 1), Step::Listed))));
    assert!(bad(books.apply(&step(d(2026, 10, 1), Step::Sold))));
    // Steps come in order, and one that fails leaves the club for sale.
    assert!(bad(books.apply(&step(d(2026, 8, 1), Step::Failed))));
    books.apply(&step(d(2026, 12, 1), Step::Failed)).unwrap();
    assert!(!books.apply(&step(d(2026, 12, 1), Step::Failed)).unwrap().changed());
    assert_eq!(books.listing(CLUB).map(|l| (l.failed, l.last)), Some((1, d(2026, 12, 1))));
    // The decision comes after the deal, and the sale not before the decision.
    assert!(bad(books.apply(&step(d(2027, 5, 1), Step::Agreed { bid }))));
    books.apply(&step(d(2027, 2, 1), Step::Agreed { bid })).unwrap();
    assert!(bad(books.apply(&step(d(2027, 4, 30), Step::Sold))));
    assert_eq!(books.funding(CLUB).len(), 1);
    let before = books.ledger().balance(CLUB, 1000);
    books.apply(&step(d(2027, 5, 1), Step::Sold)).unwrap();
    assert!(!books.apply(&step(d(2027, 5, 1), Step::Sold)).unwrap().changed());
    // The price is between the owners: the club's cash has not moved.
    assert_eq!(books.ledger().balance(CLUB, 1000), before);
    assert_eq!((books.owner(CLUB), books.funding(CLUB).len(), books.listing(CLUB)), (Some(&bid.owner), 0, None));
    let change = Change { club: CLUB, date: d(2027, 5, 1), from: Some(LocalBusiness), to: bid.owner, price: Some(m(30)) };
    assert_eq!(books.owner_changes(), [change]);
    assert_eq!(seats(books.log()), BTreeMap::from([(CLUB, vec![(d(2027, 5, 1), 900)])]));

    let text = serde_json::to_string(books.log()).unwrap();
    let again = Books::replay_owned(serde_json::from_str(&text).unwrap()).unwrap();
    assert_eq!((again.owner_changes(), again.owner(CLUB)), (books.owner_changes(), books.owner(CLUB)));
}

#[test]
fn a_club_in_administration_is_no_longer_its_owners_to_sell() {
    let mut books = opened();
    books.apply(&Command::Ownership { club: CLUB, date: d(2026, 9, 1), step: Step::Listed }).unwrap();
    books.apply(&Command::Administration { club: CLUB, date: d(2026, 10, 1) }).unwrap();
    assert!(books.listing(CLUB).is_none());
    let listed = books.apply(&Command::Ownership { club: CLUB, date: d(2026, 11, 1), step: Step::Listed });
    assert!(matches!(listed, Err(FinanceError::BadSale(CLUB, _))));
}
