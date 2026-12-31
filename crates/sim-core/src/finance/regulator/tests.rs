use super::*;
use crate::finance::fixture::{self, Branch};
use crate::finance::ledger::{Currency, Line, Request};

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// Club 1's books, open on 1 July 2026 with £10m.
fn books() -> Books {
    let mut books = Books::new();
    books
        .open(Request {
            key: "open/1".into(),
            club: 1,
            currency: Currency::Gbp,
            effective: d(2026, 7, 1),
            reason: Reason::Opening,
            memo: "opening".into(),
            lines: vec![
                Line::debit(1000, Pence::new(1_000_000_000)),
                Line::credit(3000, Pence::new(1_000_000_000)),
            ],
            reverses: None,
        })
        .unwrap();
    books
}

fn filing(check: Check, assessed: NaiveDate) -> Filing {
    Filing {
        key: Filing::key(1, 2026, check),
        club: 1,
        authority: Authority::PremierLeague,
        season: 2026,
        check,
        assessed,
        source: "test".into(),
        entries: Vec::new(),
        limits: Vec::new(),
        ratio: Some(12_000),
        found: Found::Points { over: Pence::new(1), points: 7 },
        reason: String::new(),
        gaps: Vec::new(),
    }
}

fn order(what: &str, check: Check, remedy: Remedy, notified: NaiveDate) -> Order {
    Order {
        key: format!("order/1/2026/{what}"),
        club: 1,
        authority: Authority::PremierLeague,
        season: 2026,
        filing: Filing::key(1, 2026, check),
        remedy,
        notified,
        dispute_by: notified + Days::new(7),
        immediate: false,
        if_safe: false,
    }
}

fn with_points() -> Books {
    let mut books = books();
    let day = d(2027, 3, 1);
    assert!(books.file(&filing(Check::Test, day)).unwrap());
    assert!(books.order(&order("points", Check::Test, Remedy::Points { points: 7 }, day)).unwrap());
    books
}

const POINTS: &str = "order/1/2026/points";
const LEVY: &str = "order/1/2026/levy";

#[test]
fn a_filing_never_changes_and_takes_nothing() {
    let mut books = books();
    let first = filing(Check::Test, d(2027, 3, 1));
    assert!(books.file(&first).unwrap());
    assert!(!books.file(&first).unwrap());
    let other = Filing { ratio: Some(11_000), ..first };
    assert!(matches!(books.file(&other), Err(FinanceError::KeyConflict(_))));
    // Seven points were found, and none is taken until somebody orders it.
    assert_eq!(books.points_off(1, 2026, d(2027, 5, 1)), 0);
}

#[test]
fn an_order_waits_out_its_window_and_counts_once() {
    let mut books = with_points();
    assert!(!books.order(&order("points", Check::Test, Remedy::Points { points: 7 }, d(2027, 3, 1))).unwrap());
    assert!(books.order(&order("points", Check::Test, Remedy::Points { points: 8 }, d(2027, 3, 1))).is_err());
    assert_eq!(books.points_off(1, 2026, d(2027, 3, 1)), 0);
    assert_eq!(books.points_off(1, 2026, d(2027, 3, 8)), 0);
    assert_eq!(books.points_off(1, 2026, d(2027, 3, 9)), 7);
    // Only that season's table, and only that club's.
    assert_eq!(books.points_off(1, 2027, d(2027, 9, 9)), 0);
    assert_eq!(books.points_off(2, 2026, d(2027, 3, 9)), 0);
}

#[test]
fn a_challenge_stays_the_order_until_it_is_decided() {
    let mut books = with_points();
    assert!(books.challenge(POINTS, d(2027, 2, 28)).is_err());
    assert!(books.challenge(POINTS, d(2027, 3, 9)).is_err());
    assert!(books.challenge(POINTS, d(2027, 3, 8)).unwrap());
    assert!(!books.challenge(POINTS, d(2027, 3, 8)).unwrap());
    assert!(books.challenge(POINTS, d(2027, 3, 7)).is_err());
    let case = books.case(POINTS).unwrap();
    assert_eq!(case.stage(d(2027, 3, 8)), Stage::Notified);
    assert_eq!(case.stage(d(2027, 3, 9)), Stage::Stayed);
    assert_eq!(books.points_off(1, 2026, d(2027, 4, 5)), 0);

    // Varied to four, then overturned: each replaces what was there.
    assert!(books.decide(POINTS, d(2027, 3, 8), Decision::Upheld).is_err());
    let four = Decision::Varied { remedy: Remedy::Points { points: 4 } };
    assert!(books.decide(POINTS, d(2027, 4, 5), four).unwrap());
    assert!(!books.decide(POINTS, d(2027, 4, 5), four).unwrap());
    assert_eq!(books.points_off(1, 2026, d(2027, 4, 5)), 0);
    assert_eq!(books.points_off(1, 2026, d(2027, 4, 6)), 4);
    assert!(books.decide(POINTS, d(2027, 4, 20), Decision::Overturned).unwrap());
    assert_eq!(books.points_off(1, 2026, d(2027, 4, 20)), 4);
    assert_eq!(books.points_off(1, 2026, d(2027, 4, 21)), 0);
    // The past keeps its answers.
    assert_eq!(books.points_off(1, 2026, d(2027, 4, 6)), 4);
}

#[test]
fn an_order_needs_its_own_filing_and_sound_dates() {
    let mut books = with_points();
    let day = d(2027, 3, 1);
    let good = Order { key: "x".into(), ..order("points", Check::Test, Remedy::Points { points: 7 }, day) };
    for bad in [
        Order { filing: "nothing".into(), ..good.clone() },
        Order { season: 2027, ..good.clone() },
        Order { club: 2, ..good.clone() },
        Order { notified: d(2027, 2, 1), ..good.clone() },
        Order { dispute_by: d(2027, 2, 1), ..good.clone() },
        Order { remedy: Remedy::Points { points: 0 }, ..good.clone() },
        Order { remedy: Remedy::Money { amount: Pence::ZERO }, ..good.clone() },
        Order { key: String::new(), ..good.clone() },
    ] {
        assert!(books.order(&bad).is_err(), "{bad:?}");
    }
    let money = Decision::Varied { remedy: Remedy::Money { amount: Pence::new(5) } };
    assert!(books.decide(POINTS, d(2027, 3, 20), money).is_err());
    assert_eq!(books.cases().len(), 1);
}

/// Post what the money orders need on `day`, twice: the second time there is nothing.
fn bill(books: &mut Books, day: NaiveDate) -> usize {
    let commands = books.levies(day);
    for command in &commands {
        assert!(books.apply(command).unwrap().changed(), "{command:?}");
    }
    assert!(books.levies(day).is_empty());
    commands.len()
}

fn with_levy() -> Books {
    let mut books = books();
    let day = d(2027, 6, 30);
    books.file(&filing(Check::Accounts, day)).unwrap();
    books.order(&order("levy", Check::Accounts, Remedy::Money { amount: Pence::new(10_000_000) }, day)).unwrap();
    books
}

fn cost(books: &Books) -> i128 {
    books.ledger().balance(1, 5600)
}

#[test]
fn a_levy_is_owed_once_and_a_cut_is_credited_before_it_is_refunded() {
    let mut books = with_levy();
    assert_eq!(bill(&mut books, d(2027, 7, 7)), 0);
    assert_eq!(bill(&mut books, d(2027, 7, 8)), 1);
    assert_eq!(bill(&mut books, d(2027, 7, 9)), 0);
    let key = format!("{LEVY}/levy/2027-07-08");
    let owed = books.obligation_by_key(&key).unwrap();
    assert_eq!((owed.due, owed.outstanding()), (d(2027, 8, 7), Pence::new(10_000_000)));
    assert_eq!(cost(&books), 10_000_000);

    // The rule review's refund fixture: £60,000 of £100,000 paid, then cut to £25,000,
    // releases £40,000 unpaid and owes £35,000 back.
    let id = owed.id;
    books.settle("pay/1", id, Pence::new(6_000_000), d(2027, 7, 20)).unwrap();
    let cut = Decision::Varied { remedy: Remedy::Money { amount: Pence::new(2_500_000) } };
    books.decide(LEVY, d(2027, 7, 25), cut).unwrap();
    assert_eq!(bill(&mut books, d(2027, 7, 25)), 0);
    assert_eq!(bill(&mut books, d(2027, 7, 26)), 2);
    assert!(books.obligation_by_key(&key).unwrap().outstanding().is_zero());
    let refund = books.obligation_by_key(&format!("{LEVY}/refund/2027-07-26")).unwrap();
    assert_eq!((refund.side, refund.outstanding()), (Side::Receivable, Pence::new(3_500_000)));
    let refund = refund.id;
    assert_eq!(cost(&books), 2_500_000);
    books.settle("back/1", refund, Pence::new(3_500_000), d(2027, 8, 25)).unwrap();
    assert_eq!(books.ledger().balance(1, 1000), 1_000_000_000 - 2_500_000);

    // Overturned: the rest comes back, and nothing after that.
    books.decide(LEVY, d(2027, 9, 1), Decision::Overturned).unwrap();
    assert_eq!(bill(&mut books, d(2027, 9, 2)), 1);
    assert_eq!(cost(&books), 0);
    assert_eq!(bill(&mut books, d(2027, 10, 1)), 0);
    assert!(books.reconcile(1).is_empty());
}

#[test]
fn a_stayed_levy_is_not_billed() {
    let mut books = with_levy();
    assert_eq!(books.levies_expected(1, d(2027, 7, 1)), vec![(d(2027, 8, 7), Pence::new(10_000_000))]);
    books.challenge(LEVY, d(2027, 7, 2)).unwrap();
    // Decided on 30 July at the earliest, billed the day after.
    assert_eq!(books.levies_expected(1, d(2027, 7, 3)), vec![(d(2027, 8, 30), Pence::new(10_000_000))]);
    assert_eq!(bill(&mut books, d(2027, 7, 20)), 0);
    books.decide(LEVY, d(2027, 7, 30), Decision::Upheld).unwrap();
    assert!(books.levies_expected(1, d(2027, 7, 31)).is_empty());
    assert_eq!(bill(&mut books, d(2027, 7, 31)), 1);
    assert_eq!(cost(&books), 10_000_000);
}

#[test]
fn the_commands_rebuild_the_same_cases() {
    let club = fixture::CLUB;
    let mut books = Books::new();
    for command in fixture::commands(Branch::Main, club) {
        books.apply(&command).unwrap();
    }
    let day = d(2027, 3, 1);
    let filing = Filing { club, key: Filing::key(club, 2026, Check::Test), ..filing(Check::Test, day) };
    let order = Order { club, filing: filing.key.clone(), ..order("points", Check::Test, Remedy::Points { points: 7 }, day) };
    let commands = [
        Command::File { filing: Box::new(filing) },
        Command::Order { order },
        Command::Challenge { order: POINTS.into(), date: d(2027, 3, 4) },
        Command::Decide { order: POINTS.into(), date: d(2027, 4, 1), decision: Decision::Varied { remedy: Remedy::Points { points: 3 } } },
    ];
    for command in &commands {
        assert!(books.apply(command).unwrap().changed());
        assert!(!books.apply(command).unwrap().changed());
    }
    let json = serde_json::to_string(books.log()).unwrap();
    let log: Vec<Command> = serde_json::from_str(&json).unwrap();
    let again = Books::replay(&log).unwrap();
    assert_eq!(again.filings(), books.filings());
    assert_eq!(again.cases(), books.cases());
    assert_eq!(again.points_off(club, 2026, d(2027, 5, 1)), 3);
}
