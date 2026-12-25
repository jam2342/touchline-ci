//! Synthetic two-club settlements. Figures are typed from the plan's worked example or
//! worked by hand, never read back from the code under test. Amounts are pence.

use std::collections::BTreeMap;

use super::*;
use crate::finance::agreed::Agreed;
use crate::finance::command::{Command, Outcome};
use crate::finance::ledger::Period;

/// The seller, the buyer, a third club and a fourth.
const A: ClubId = 1;
const B: ClubId = 2;
const C: ClubId = 3;
const D: ClubId = 4;
const PLAYER: u64 = 7;
const AGENT: Party = Party::External(9);

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

/// Whole millions of pounds.
fn m(millions: i64) -> Pence {
    Pence::new(millions * 100_000_000)
}

fn p(pence: i64) -> Pence {
    Pence::new(pence)
}

fn open(club: ClubId, lines: Vec<Line>) -> Command {
    let request = Request {
        key: format!("open/{club}"),
        club,
        currency: Currency::Gbp,
        effective: day(2026, 7, 1),
        reason: Reason::Opening,
        memo: String::new(),
        lines,
        reverses: None,
    };
    Command::Open { request, inherited: Vec::new() }
}

fn cash_club(club: ClubId) -> Command {
    open(club, vec![Line::debit(1000, m(20)), Line::credit(3000, m(20))])
}

/// Club A carries the player at £5m: bought for £10m two years into a four-year deal.
fn seller() -> [Command; 2] {
    let balances = vec![Line::debit(1200, m(10)), Line::credit(1210, m(5)), Line::credit(3100, m(5))];
    let registration = Registration {
        key: "a7".into(),
        club: A,
        person: PLAYER,
        acquired: day(2024, 7, 1),
        contract_end: day(2028, 6, 30),
        cost: m(10),
        amortised: m(5),
        from: day(2026, 7, 1),
    };
    [open(A, balances), Command::Register { registration }]
}

/// The plan's deal: £12m, £6m now and £3m after one and two years, £0.8m of direct cost.
fn example() -> Deal {
    let instalment = |y, millions| Instalment { date: day(y, 7, 1), amount: m(millions) };
    Deal {
        key: "t1".into(),
        buyer: B,
        seller: A,
        person: PLAYER,
        registered: day(2026, 7, 1),
        contract_end: day(2030, 6, 30),
        instalments: vec![instalment(2026, 6), instalment(2027, 3), instalment(2028, 3)],
        direct: Some(DirectCost { payee: AGENT, amount: p(80_000_000), after: 0 }),
        seller_asset: Some("a7".into()),
        sell_ons: Vec::new(),
        training: Vec::new(),
        player_share: 0,
    }
}

/// B sells the player on for one payment.
fn resale(date: NaiveDate, fee: Pence) -> Deal {
    Deal {
        key: "t2".into(),
        buyer: C,
        seller: B,
        person: PLAYER,
        registered: date,
        contract_end: day(2032, 6, 30),
        instalments: vec![Instalment { date, amount: fee }],
        direct: None,
        seller_asset: Some("t1".into()),
        sell_ons: Vec::new(),
        training: Vec::new(),
        player_share: 0,
    }
}

fn clause(beneficiary: ClubId, basis: Basis) -> SellOn {
    SellOn { beneficiary, basis, basis_points: 1_000, deductions: Pence::ZERO, original_fee: m(12), cap: None }
}

fn apply(books: &mut Books, commands: impl IntoIterator<Item = Command>) {
    for command in commands {
        books.apply(&command).unwrap();
    }
}

fn transfer(books: &mut Books, deal: Deal) {
    apply(books, [Command::Deal { deal: Box::new(deal) }]);
}

fn pay(books: &mut Books, leg: &str, date: NaiveDate) {
    apply(books, [Command::SettleLeg { leg: leg.into(), date }]);
}

fn amortise(books: &mut Books, club: ClubId, to: NaiveDate) {
    books.amortise(club, to).unwrap();
}

/// A and B open, with A holding the player; C opens too.
fn market() -> Books {
    let mut books = Books::new();
    apply(&mut books, seller());
    apply(&mut books, [cash_club(B), cash_club(C)]);
    books
}

fn balance(books: &Books, club: ClubId, account: u16) -> i128 {
    books.ledger().balance(club, account)
}

fn owed(books: &Books, key: &str) -> Pence {
    books.obligation_by_key(key).unwrap().outstanding()
}

/// An agent paid later is owed until his day, and costs the same in the end.
#[test]
fn a_direct_cost_can_wait() {
    let mut books = market();
    let mut deal = example();
    deal.direct = deal.direct.map(|d| DirectCost { after: 31, ..d });
    assert_eq!(deal.hold().payments.last().unwrap().date, day(2026, 8, 1));
    transfer(&mut books, deal);
    assert_eq!((balance(&books, B, 1000), balance(&books, B, 1200)), (1_400_000_000, 1_280_000_000));
    assert_eq!(balance(&books, B, 2010), -680_000_000);
    let due = books.obligation_by_key("deal/t1/direct").unwrap();
    assert_eq!((due.due, due.outstanding(), due.party), (day(2026, 8, 1), p(80_000_000), AGENT));
    let id = due.id;
    books.settle("deal/t1/direct/settle", id, p(80_000_000), day(2026, 8, 1)).unwrap();
    assert_eq!((balance(&books, B, 1000), balance(&books, B, 2010)), (1_320_000_000, -600_000_000));
}

#[test]
fn the_twelve_million_example_from_both_sides() {
    let mut books = market();
    transfer(&mut books, example());

    let asset = books.asset("t1").unwrap();
    assert_eq!((asset.cost, asset.posted), (p(1_280_000_000), Pence::ZERO));
    // £6.8m of the buyer's £20m has gone and £6m is still owed.
    assert_eq!(balance(&books, B, 1000), 1_320_000_000);
    assert_eq!(balance(&books, B, 1200), 1_280_000_000);
    assert_eq!(balance(&books, B, 2010), -600_000_000);
    // The seller: asset gone, £6m in, £6m due, £7m gain.
    assert_eq!((balance(&books, A, 1200), balance(&books, A, 1210)), (0, 0));
    assert_eq!(balance(&books, A, 1000), 600_000_000);
    assert_eq!(balance(&books, A, 1110), 600_000_000);
    assert_eq!(balance(&books, A, 4400), -700_000_000);

    // After twelve months, before the next payment.
    amortise(&mut books, B, day(2027, 7, 1));
    assert_eq!(books.asset("t1").unwrap().posted, p(320_000_000));
    assert_eq!(balance(&books, B, 5300), 320_000_000);
    assert_eq!(balance(&books, B, 1200) + balance(&books, B, 1210), 960_000_000);
    assert_eq!(balance(&books, A, 4400), -700_000_000);

    pay(&mut books, "deal/t1/instalment/2", day(2027, 7, 1));
    assert_eq!((balance(&books, B, 2010), balance(&books, A, 1110)), (-300_000_000, 300_000_000));
    pay(&mut books, "deal/t1/instalment/3", day(2028, 7, 1));
    assert_eq!((balance(&books, B, 2010), balance(&books, A, 1110)), (0, 0));
    assert_eq!(balance(&books, B, 1000), 720_000_000);
    assert_eq!(balance(&books, A, 1000), 1_200_000_000);

    // Fully amortised at the end of year four, with nothing in a fifth.
    amortise(&mut books, B, day(2030, 7, 1));
    assert_eq!(books.asset("t1").unwrap().posted, p(1_280_000_000));
    assert!(!books.amortise(B, day(2031, 7, 1)).unwrap());
    assert_eq!(balance(&books, B, 5300), 1_280_000_000);
    assert!(books.open_obligations(A).chain(books.open_obligations(B)).next().is_none());
}

#[test]
fn a_resale_after_two_years_and_at_eighteen_months() {
    let mut books = market();
    transfer(&mut books, example());
    pay(&mut books, "deal/t1/instalment/2", day(2027, 7, 1));
    pay(&mut books, "deal/t1/instalment/3", day(2028, 7, 1));
    assert_eq!(books.asset("t1").unwrap().book_value_at(day(2028, 7, 1)), p(640_000_000));
    transfer(&mut books, resale(day(2028, 7, 1), m(9)));
    assert_eq!(balance(&books, B, 4400), -260_000_000);
    assert_eq!(books.asset("t1").unwrap().exit, Some(Exit::Sold(day(2028, 7, 1))));
    assert_eq!(books.held_asset(PLAYER).unwrap().club, C);

    let mut books = market();
    transfer(&mut books, example());
    pay(&mut books, "deal/t1/instalment/2", day(2027, 7, 1));
    transfer(&mut books, resale(day(2028, 1, 1), m(9)));
    // £8m book value at eighteen months, so a £1m gain, and the last £3m is still owed.
    assert_eq!(balance(&books, B, 4400), -100_000_000);
    assert_eq!(owed(&books, "deal/t1/instalment/3/payable"), m(3));
    assert_eq!(owed(&books, "deal/t1/instalment/3/receivable"), m(3));
    assert_eq!(books.obligation_by_key("deal/t1/instalment/3/payable").unwrap().party, Party::Club(A));
    pay(&mut books, "deal/t1/instalment/3", day(2028, 7, 1));
    assert_eq!(balance(&books, B, 2010), 0);
}

#[test]
fn gross_and_profit_sell_ons_are_worked_from_their_own_basis() {
    let mut books = market();
    apply(&mut books, [cash_club(D)]);
    let deal = Deal { sell_ons: vec![clause(A, Basis::GrossProceeds), clause(D, Basis::ProfitOverFee)], ..example() };
    transfer(&mut books, deal);
    transfer(&mut books, resale(day(2028, 7, 1), m(9)));
    // 10% of £9m gross; no profit over the £12m, so nothing for the other clause.
    assert_eq!(owed(&books, "deal/t2/sell-on/1/payable"), p(90_000_000));
    assert_eq!(owed(&books, "deal/t2/sell-on/1/receivable"), p(90_000_000));
    assert!(books.obligation_by_key("deal/t2/sell-on/4/payable").is_none());
    assert_eq!(balance(&books, B, 4400), -260_000_000 + 90_000_000);
    assert_eq!(balance(&books, A, 4400), -790_000_000);
    pay(&mut books, "deal/t2/sell-on/1", day(2028, 7, 1));
    assert_eq!(owed(&books, "deal/t2/sell-on/1/receivable"), Pence::ZERO);
}

#[test]
fn sell_on_deductions_cap_and_rounding() {
    let gross = clause(A, Basis::GrossProceeds);
    let profit = clause(A, Basis::ProfitOverFee);
    assert_eq!(gross.owed(m(9)), p(90_000_000));
    assert_eq!(profit.owed(m(9)), Pence::ZERO);
    assert_eq!(profit.owed(m(13)), p(10_000_000));
    assert_eq!(SellOn { deductions: m(1), ..gross }.owed(m(9)), p(80_000_000));
    assert_eq!(SellOn { deductions: m(1), ..profit }.owed(m(13)), Pence::ZERO);
    assert_eq!(SellOn { cap: Some(p(5_000_000)), ..gross }.owed(m(9)), p(5_000_000));
    // 10% of 19p is 1.9p.
    assert_eq!(gross.owed(p(19)), p(1));
}

#[test]
fn zero_remaining_life_and_a_free_release() {
    // A registration already written off: a sale is all gain, a release costs nothing.
    let mut books = Books::new();
    let balances = vec![Line::debit(1200, m(4)), Line::credit(1210, m(4))];
    let spent = Registration {
        key: "a7".into(),
        club: A,
        person: PLAYER,
        acquired: day(2020, 7, 1),
        contract_end: day(2027, 6, 30),
        cost: m(4),
        amortised: m(4),
        from: day(2026, 7, 1),
    };
    apply(&mut books, [open(A, balances), cash_club(B), Command::Register { registration: spent }]);
    assert!(!books.amortise(A, day(2027, 7, 1)).unwrap());
    let mut sold = books.clone();
    transfer(&mut sold, example());
    assert_eq!(balance(&sold, A, 4400), -1_200_000_000);
    apply(&mut books, [Command::FreeRelease { asset: "a7".into(), date: day(2026, 8, 1) }]);
    assert_eq!((balance(&books, A, 1200), balance(&books, A, 1210), balance(&books, A, 4400)), (0, 0, 0));

    // Let go after a year: the £9.6m left is a loss, and any later amortisation is nil.
    let mut books = market();
    transfer(&mut books, example());
    let release = Command::FreeRelease { asset: "t1".into(), date: day(2027, 7, 1) };
    apply(&mut books, [release.clone()]);
    assert_eq!(balance(&books, B, 5300), 320_000_000);
    assert_eq!(balance(&books, B, 4400), 960_000_000);
    assert_eq!((balance(&books, B, 1200), balance(&books, B, 1210)), (0, 0));
    assert!(!books.apply(&release).unwrap().changed());
    assert!(!books.amortise(B, day(2028, 7, 1)).unwrap());
    assert!(books.free_release("t1", day(2027, 8, 1)).is_err());
}

#[test]
fn a_sale_on_the_final_day() {
    let mut books = market();
    transfer(&mut books, example());
    // 47 months and 29 of June's 30 days of 48: 1,439/1,440 of £12.8m.
    let last = day(2030, 6, 30);
    assert_eq!(books.asset("t1").unwrap().book_value_at(last), p(888_889));
    transfer(&mut books, resale(last, m(1)));
    assert_eq!(balance(&books, B, 4400), -100_000_000 + 888_889);
    assert_eq!(balance(&books, B, 5300), 1_280_000_000 - 888_889);
}

#[test]
fn an_extension_spreads_what_is_left_within_sixty_months() {
    let extended = |end: NaiveDate| {
        let mut books = market();
        transfer(&mut books, example());
        let extend = Command::Extend { asset: "t1".into(), date: day(2028, 7, 1), contract_end: end };
        apply(&mut books, [extend.clone()]);
        assert!(!books.apply(&extend).unwrap().changed());
        // Two years are posted and £6.4m is left.
        assert_eq!(balance(&books, B, 5300), 640_000_000);
        amortise(&mut books, B, day(2029, 7, 1));
        (books.asset("t1").unwrap().posted, books)
    };
    // To the end of 2030: 30 months left, 12 of them gone, so £6.4m + 12/30 of £6.4m.
    assert_eq!(extended(day(2030, 12, 31)).0, p(896_000_000));
    // To 2034 is capped at 1 July 2031: 12 of 36 months.
    let (posted, mut books) = extended(day(2034, 6, 30));
    assert_eq!(posted, p(853_333_333));
    assert_eq!(books.asset("t1").unwrap().amortised_by(), day(2031, 7, 1));
    amortise(&mut books, B, day(2031, 7, 1));
    assert_eq!(books.asset("t1").unwrap().posted, p(1_280_000_000));
    assert!(books.extend("t1", day(2031, 7, 1), day(2033, 6, 30)).is_err());
}

#[test]
fn a_penny_across_instalments_and_over_the_life() {
    let thirds = crate::finance::money::split(p(1_000_001), &[(1, 1), (2, 1), (3, 1)]).unwrap();
    assert_eq!(thirds, vec![p(333_334), p(333_334), p(333_333)]);
    let mut books = market();
    let mut deal = Deal { direct: None, ..example() };
    for (instalment, part) in deal.instalments.iter_mut().zip(thirds) {
        instalment.amount = part;
    }
    transfer(&mut books, deal);
    assert_eq!(balance(&books, B, 1200), 1_000_001);
    assert_eq!(balance(&books, A, 1110), 333_334 + 333_333);
    // 1,000,001p over 48 months: 20,833 a month and the odd pennies spread, none lost.
    amortise(&mut books, B, day(2026, 8, 1));
    assert_eq!(books.asset("t1").unwrap().posted, p(20_833));
    amortise(&mut books, B, day(2030, 6, 1));
    assert_eq!(books.asset("t1").unwrap().posted, p(979_167));
    amortise(&mut books, B, day(2030, 7, 1));
    assert_eq!(books.asset("t1").unwrap().posted, p(1_000_001));
}

#[test]
fn a_signing_on_29_february() {
    let mut books = market();
    let signed = day(2028, 2, 29);
    let deal = Deal {
        registered: signed,
        contract_end: day(2032, 2, 28),
        instalments: vec![Instalment { date: signed, amount: p(480_000) }],
        direct: None,
        ..example()
    };
    transfer(&mut books, deal);
    for (to, total) in [
        (signed, 0),
        (day(2028, 3, 29), 10_000),
        // A year later there is no 29th, so the 28th completes the twelfth month.
        (day(2029, 2, 28), 120_000),
        (day(2032, 2, 29), 480_000),
    ] {
        assert_eq!(books.asset("t1").unwrap().amortised_at(to), p(total), "{to}");
    }
}

#[test]
fn a_loan_moves_no_asset_and_expenses_the_salary_once() {
    let mut books = market();
    let leg = |key: &str, charge, amount| LoanLeg {
        key: key.into(),
        parent: A,
        borrower: B,
        person: PLAYER,
        charge,
        amount: p(amount),
        date: day(2026, 7, 31),
        due: day(2026, 8, 28),
    };
    // The parent pays the £100,000 of wages; the borrower reimburses £60,000.
    let wages = Request {
        key: "wages/a".into(),
        club: A,
        currency: Currency::Gbp,
        effective: day(2026, 7, 31),
        reason: Reason::Payroll,
        memo: String::new(),
        lines: vec![Line::debit(5100, p(10_000_000)), Line::credit(1000, p(10_000_000))],
        reverses: None,
    };
    let fee = Command::Loan { loan: leg("fee", Charge::Fee, 25_000_000) };
    let share = Command::Loan { loan: leg("wages-07", Charge::WageShare, 6_000_000) };
    apply(&mut books, [Command::Post { request: wages }, fee.clone(), share]);
    assert_eq!(balance(&books, A, 5100) + balance(&books, B, 5100), 10_000_000);
    assert_eq!(balance(&books, B, 5500), 25_000_000);
    assert_eq!(balance(&books, A, 4410), -25_000_000);
    assert_eq!((balance(&books, B, 2010), balance(&books, B, 2000)), (-25_000_000, -6_000_000));
    assert_eq!((balance(&books, A, 1110), balance(&books, A, 1100)), (25_000_000, 6_000_000));
    assert_eq!((balance(&books, A, 1200), balance(&books, B, 1200)), (1_000_000_000, 0));
    assert!(!books.apply(&fee).unwrap().changed());
    let other = Command::Loan { loan: leg("fee", Charge::Fee, 1) };
    assert_eq!(books.apply(&other).unwrap_err(), FinanceError::KeyConflict("fee".into()));
    pay(&mut books, "loan/fee", day(2026, 8, 28));
    pay(&mut books, "loan/wages-07", day(2026, 8, 28));
    assert!(books.open_obligations(A).chain(books.open_obligations(B)).next().is_none());
}

/// Everything a failed command must leave alone.
fn snapshot(books: &Books) -> (usize, usize, usize, Vec<Asset>) {
    let journals = books.ledger().journals().len();
    (journals, books.obligations().len(), books.log().len(), books.assets().cloned().collect())
}

#[test]
fn a_failure_in_the_other_clubs_leg_changes_neither() {
    let mut books = Books::new();
    apply(&mut books, [cash_club(B)]);
    let before = snapshot(&books);
    // The seller's books are not open, so its receivables fail after the buyer's legs pass.
    let deal = Deal { seller_asset: None, ..example() };
    assert_eq!(books.transfer(&deal), Err(FinanceError::NotOpen(A)));
    assert_eq!(snapshot(&books), before);
    let loan = LoanLeg {
        key: "l".into(),
        parent: A,
        borrower: B,
        person: PLAYER,
        charge: Charge::Fee,
        amount: p(1),
        date: day(2026, 7, 1),
        due: day(2026, 7, 1),
    };
    assert_eq!(books.loan(&loan), Err(FinanceError::NotOpen(A)));
    assert_eq!(snapshot(&books), before);

    // A sell-on beneficiary without books fails the resale's very last leg.
    let mut books = market();
    transfer(&mut books, Deal { sell_ons: vec![clause(D, Basis::GrossProceeds)], ..example() });
    let before = snapshot(&books);
    assert_eq!(books.transfer(&resale(day(2027, 7, 1), m(9))), Err(FinanceError::NotOpen(D)));
    assert_eq!(snapshot(&books), before);
    assert_eq!(balance(&books, C, 1200), 0);
}

#[test]
fn retries_change_nothing_and_new_terms_are_refused() {
    let mut books = market();
    let deal = Command::Deal { deal: Box::new(example()) };
    apply(&mut books, [deal.clone()]);
    let before = snapshot(&books);
    assert!(!books.apply(&deal).unwrap().changed());
    assert!(!books.apply(&seller()[1]).unwrap().changed());
    let dearer = Deal { direct: None, ..example() };
    assert_eq!(books.transfer(&dearer), Err(FinanceError::KeyConflict("t1".into())));
    assert_eq!(snapshot(&books), before);

    let leg = "deal/t1/instalment/2";
    pay(&mut books, leg, day(2027, 7, 1));
    assert!(!books.settle_leg(leg, day(2027, 7, 1)).unwrap());
    assert!(matches!(books.settle_leg(leg, day(2027, 7, 2)), Err(FinanceError::KeyConflict(_))));
    // The first instalment was paid with the registration.
    assert!(!books.settle_leg("deal/t1/instalment/1", day(2026, 7, 1)).unwrap());
    assert!(matches!(books.settle_leg("deal/t1/instalment/9", day(2027, 7, 1)), Err(FinanceError::UnknownKey(_))));
    assert!(matches!(books.settle_leg("deal/t1/instalment/3", day(2026, 6, 30)), Err(FinanceError::BeforeRaised(_))));

    // One side of a leg cannot move alone.
    let one_side = "deal/t1/instalment/3/payable".to_string();
    let settle = Command::Settle { key: "x".into(), obligation: one_side.clone(), amount: m(3), date: day(2028, 7, 1) };
    let adjust = Command::Adjust {
        key: "y".into(),
        obligation: one_side.clone(),
        amount: m(1),
        date: day(2028, 7, 1),
        memo: String::new(),
    };
    for command in [settle, adjust] {
        assert_eq!(books.apply(&command), Err(FinanceError::Paired(one_side.clone())));
    }

    // Books amortised past a day cannot sell or extend on it.
    amortise(&mut books, B, day(2028, 7, 1));
    assert!(matches!(
        books.transfer(&resale(day(2028, 1, 1), m(9))),
        Err(FinanceError::BadRegistration(..))
    ));
}

#[test]
fn bad_deals_and_registrations_are_refused() {
    let mut books = market();
    let before = snapshot(&books);
    let bad = |change: &dyn Fn(&mut Deal)| {
        let mut deal = example();
        change(&mut deal);
        deal
    };
    let with = |clauses: Vec<SellOn>| Deal { sell_ons: clauses, ..example() };
    let gross = clause(A, Basis::GrossProceeds);
    let deals = [
        bad(&|d| d.instalments[0].amount = Pence::ZERO),
        bad(&|d| d.instalments[1].amount = p(-1)),
        bad(&|d| d.instalments.clear()),
        bad(&|d| d.instalments[0].date = day(2026, 6, 30)),
        bad(&|d| d.direct = Some(DirectCost { payee: AGENT, amount: Pence::ZERO, after: 0 })),
        bad(&|d| d.buyer = A),
        bad(&|d| d.contract_end = day(2026, 6, 30)),
        bad(&|d| d.seller_asset = None),
        bad(&|d| d.seller_asset = Some("zz".into())),
        bad(&|d| d.person = PLAYER + 1),
        // A clause paid by the buyer to itself, or two for one club, or over 100%.
        with(vec![clause(B, Basis::GrossProceeds)]),
        with(vec![gross, gross]),
        with(vec![SellOn { basis_points: 6_000, ..gross }, SellOn { basis_points: 4_001, ..clause(C, Basis::ProfitOverFee) }]),
        with(vec![SellOn { basis_points: 0, ..gross }]),
        with(vec![SellOn { deductions: p(-1), ..gross }]),
        with(vec![SellOn { original_fee: Pence::ZERO, ..gross }]),
        with(vec![SellOn { cap: Some(Pence::ZERO), ..gross }]),
    ];
    for deal in deals {
        assert!(matches!(books.transfer(&deal), Err(FinanceError::BadDeal(..))), "{deal:?}");
    }
    let [_, Command::Register { registration }] = seller() else { unreachable!() };
    // The player is held, and the balances carry no second registration.
    let again = Registration { key: "a8".into(), ..registration.clone() };
    assert!(matches!(books.register(&again), Err(FinanceError::BadRegistration(..))));
    let unbacked = Registration { person: 8, ..again };
    assert!(matches!(books.register(&unbacked), Err(FinanceError::BadRegistration(..))));
    assert_eq!(snapshot(&books), before);
}

#[test]
fn the_log_replays_the_market_exactly() {
    let mut books = market();
    apply(&mut books, [cash_club(D)]);
    transfer(&mut books, Deal { sell_ons: vec![clause(D, Basis::GrossProceeds)], ..example() });
    apply(&mut books, [Command::Amortise { club: B, to: day(2027, 7, 1) }]);
    pay(&mut books, "deal/t1/instalment/2", day(2027, 7, 1));
    apply(&mut books, [Command::Extend { asset: "t1".into(), date: day(2027, 7, 1), contract_end: day(2031, 6, 30) }]);
    transfer(&mut books, resale(day(2028, 1, 1), m(9)));
    apply(&mut books, [Command::FreeRelease { asset: "t2".into(), date: day(2029, 7, 1) }]);
    apply(&mut books, [Command::Close { club: B, period: Period { year: 2026, month: 7 } }]);
    let text = serde_json::to_string(books.log()).unwrap();
    let log: Vec<Command> = serde_json::from_str(&text).unwrap();
    assert_eq!(log, books.log());
    let replayed = Books::replay(&log).unwrap();
    assert_eq!(replayed.ledger().journals(), books.ledger().journals());
    assert_eq!(replayed.obligations(), books.obligations());
    assert_eq!(replayed.assets().collect::<Vec<_>>(), books.assets().collect::<Vec<_>>());
}

/// A small fixed generator (xorshift), so a failing seed can be run again.
struct Draw(u64);

impl Draw {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// Every journal balances, the two sides of every leg agree at every date, control
/// accounts equal their obligations, no book value is negative, and 1200 and 1210 are the
/// held registrations.
fn check_invariants(books: &Books) {
    for journal in books.ledger().journals() {
        let total: i64 = journal.request.lines.iter().map(|l| l.amount.pence()).sum();
        assert_eq!(total, 0, "{}", journal.request.key);
    }
    let mut days: Vec<NaiveDate> = books.ledger().journals().iter().map(|j| j.request.effective).collect();
    days.sort_unstable();
    days.dedup();
    for date in days {
        let mut sides: BTreeMap<&str, i64> = BTreeMap::new();
        for ob in books.obligations() {
            let raised = books.ledger().journal(ob.raised).unwrap().request.effective;
            // The player's own part has nobody's books on the other side.
            if raised <= date && ob.party != Party::Staff && ob.party != Party::External(ABROAD) {
                let (leg, half) = ob.key.rsplit_once('/').unwrap();
                let sign = if half == "payable" { -1 } else { 1 };
                *sides.entry(leg).or_default() += sign * ob.outstanding_at(Some(date)).pence();
            }
        }
        assert!(sides.values().all(|&net| net == 0), "{date}");
    }
    for club in [A, B, C, D] {
        assert!(books.reconcile(club).is_empty());
        let held = || books.assets().filter(|a| a.club == club && a.exit.is_none());
        let cost: i64 = held().map(|a| a.cost.pence()).sum();
        let posted: i64 = held().map(|a| a.posted.pence()).sum();
        assert_eq!(balance(books, club, 1200), i128::from(cost));
        assert_eq!(balance(books, club, 1210), -i128::from(posted));
    }
    for asset in books.assets() {
        assert!(!asset.posted.is_negative() && asset.posted <= asset.cost, "{}", asset.key);
    }
}

#[test]
fn many_seeded_markets_keep_the_invariants() {
    for seed in 1..=60u64 {
        let mut draw = Draw(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut books = Books::new();
        apply(&mut books, [A, B, C, D].map(cash_club));
        let mut date = day(2026, 7, 1);
        let mut legs: Vec<String> = Vec::new();
        for step in 0..40 {
            date = date + chrono::Days::new(draw.below(90));
            let person = draw.below(5);
            let held = books.held_asset(person).map(|a| (a.key.clone(), a.club, a.contract_end));
            match draw.below(6) {
                0 | 1 => {
                    let seller = held.as_ref().map_or_else(|| 1 + draw.below(4) as u32, |h| h.1);
                    let buyer = 1 + (seller + draw.below(3) as u32) % 4;
                    let amounts: Vec<Instalment> = (0..1 + draw.below(3))
                        .map(|n| Instalment {
                            date: date + chrono::Days::new(n * 365),
                            amount: p(1 + draw.below(2_000_000_000) as i64),
                        })
                        .collect();
                    let beneficiary = 1 + (buyer + draw.below(3) as u32) % 4;
                    let basis = if draw.below(2) == 0 { Basis::GrossProceeds } else { Basis::ProfitOverFee };
                    let deal = Deal {
                        key: format!("d{step}"),
                        buyer,
                        seller,
                        person,
                        registered: date,
                        contract_end: date + chrono::Days::new(draw.below(2_600)),
                        direct: (draw.below(2) == 0)
                            .then(|| DirectCost { payee: AGENT, amount: p(1 + draw.below(1_000_000) as i64), after: 0 }),
                        sell_ons: vec![SellOn {
                            basis_points: 1 + draw.below(10_000) as u32,
                            original_fee: p(1 + draw.below(1_000_000_000) as i64),
                            ..clause(beneficiary, basis)
                        }],
                        instalments: amounts,
                        seller_asset: held.map(|h| h.0),
                        // Half the players learned some of their football abroad.
                        training: (draw.below(2) == 0)
                            .then(|| Training { club: ABROAD, share: 1 + draw.below(50_000) as u32 }).into_iter().collect(),
                        player_share: 0,
                    };
                    transfer(&mut books, deal);
                    let new = books.obligations().iter().filter(|o| o.party != Party::External(ABROAD))
                        .filter_map(|o| o.key.strip_suffix("/payable"));
                    legs = new.map(str::to_string).collect();
                }
                2 => amortise(&mut books, 1 + draw.below(4) as u32, date),
                3 if !legs.is_empty() => {
                    let leg = &legs[draw.below(legs.len() as u64) as usize];
                    if !owed(&books, &format!("{leg}/payable")).is_zero() {
                        pay(&mut books, leg, date);
                    }
                }
                4 => {
                    if let Some((key, _, end)) = held {
                        let longer = end.max(date) + chrono::Days::new(1 + draw.below(900));
                        books.extend(&key, date, longer).unwrap();
                    }
                }
                5 => {
                    if let Some((key, ..)) = held {
                        books.free_release(&key, date).unwrap();
                    }
                }
                _ => {}
            }
            check_invariants(&books);
        }
        // Run every held registration out: each has then amortised exactly its cost, and
        // the expense is the cost of all less the book values written off at each exit.
        for club in [A, B, C, D] {
            amortise(&mut books, club, date + chrono::Days::new(4_000));
        }
        check_invariants(&books);
        assert!(books.assets().filter(|a| a.exit.is_none()).all(|a| a.posted == a.cost), "seed {seed}");
        let expensed: i128 = [A, B, C, D].iter().map(|&c| balance(&books, c, 5300)).sum();
        let amortised: i128 = books.assets().map(|a| i128::from(a.posted.pence())).sum();
        assert_eq!(expensed, amortised, "seed {seed}");
    }
}

/// A deal with a club abroad posts the English side alone, and its instalments are paid as
/// any other bill or debt.
#[test]
fn a_deal_abroad_posts_one_side() {
    let abroad = Deal { seller: ABROAD, seller_asset: None, person: 8, key: "in".into(), ..example() };
    let mut books = market();
    transfer(&mut books, abroad.clone());
    assert_eq!(balance(&books, B, 1200), 1_280_000_000);
    assert_eq!((balance(&books, B, 1000), balance(&books, B, 2010)), (1_320_000_000, -600_000_000));
    assert_eq!(books.held_asset(8).unwrap().club, B);
    let owed_to = books.obligation_by_key("deal/in/instalment/2/payable").unwrap();
    assert_eq!(owed_to.party, Party::External(ABROAD));
    assert!(books.leg_of(&owed_to.key).is_none() && books.obligation_by_key("deal/in/instalment/2/receivable").is_none());
    let id = owed_to.id;
    books.settle("paid", id, m(3), day(2027, 7, 1)).unwrap();
    assert_eq!(balance(&books, B, 2010), -300_000_000);

    // Sold abroad: the same gain as the plan's example, and nobody here holds him.
    transfer(&mut books, Deal { buyer: ABROAD, key: "out".into(), ..example() });
    assert_eq!((balance(&books, A, 1000), balance(&books, A, 1110), balance(&books, A, 4400)), (600_000_000, 600_000_000, -700_000_000));
    assert!(books.held_asset(PLAYER).is_none() && books.asset("out").is_none());
    assert_eq!(books.asset("a7").unwrap().exit, Some(Exit::Sold(day(2026, 7, 1))));
    assert!(books.transfer(&Deal { buyer: ABROAD, key: "both".into(), ..abroad }).is_err());
}

/// Two halves of £4m from abroad, with 1.25% to C and 0.5% to clubs nobody here keeps books
/// for: C has £50,000 of each half and the others £20,000, and A, on whose low pay the player
/// was, gives him £200,000 (FIFA's example of EUR 8m in two halves). A is left £3.73m.
fn sale_abroad() -> Deal {
    let half = |y| Instalment { date: day(y, 7, 1), amount: m(4) };
    Deal {
        buyer: ABROAD,
        instalments: vec![half(2027), half(2028)],
        registered: day(2027, 7, 1),
        direct: None,
        training: vec![Training { club: C, share: 12_500 }, Training { club: ABROAD, share: 5_000 }],
        player_share: 50_000,
        ..example()
    }
}

#[test]
fn a_fee_from_abroad_is_shared_with_the_clubs_that_trained_him_and_with_him() {
    let deal = sale_abroad();
    assert_eq!(deal.shared(), (p(14_000_000), p(40_000_000)));
    let mut books = market();
    let before = |club, account| balance(&market(), club, account);
    transfer(&mut books, deal.clone());
    // The first half is paid on the day and the second owed.
    assert_eq!(balance(&books, C, 1000) - before(C, 1000), 5_000_000);
    assert_eq!(balance(&books, A, 1000) - before(A, 1000), 393_000_000 - 20_000_000);
    assert_eq!((balance(&books, C, 1110), balance(&books, C, 4400)), (5_000_000, -10_000_000));
    assert_eq!((balance(&books, A, 1110), balance(&books, A, 2010)), (393_000_000, -20_000_000));
    // What A made is what it made on the whole fee, less both parts of it.
    let mut whole = market();
    transfer(&mut whole, Deal { training: Vec::new(), player_share: 0, ..deal.clone() });
    assert_eq!(balance(&books, A, 4400) - balance(&whole, A, 4400), 14_000_000 + 40_000_000);
    assert_eq!(books.obligation_by_key("deal/t1/instalment/2/player").unwrap().party, Party::Staff);
    // Nobody here pays the rest or has it, so each part is settled as any bill or debt.
    for (key, amount) in [("training/3/receivable", 5_000_000), ("receivable", 393_000_000), ("player", 20_000_000)] {
        let obligation = format!("deal/t1/instalment/2/{key}");
        let settle = Command::Settle { key: format!("{obligation}/settle"), obligation, amount: p(amount), date: day(2028, 7, 1) };
        apply(&mut books, [settle]);
    }
    assert!(books.obligations().iter().all(|ob| ob.key.starts_with("deal/t1") <= ob.outstanding().is_zero()));
    assert_eq!(balance(&books, A, 1000) - before(A, 1000), 2 * 373_000_000);
    assert_eq!(balance(&books, C, 1000) - before(C, 1000), 2 * 5_000_000);
    check_invariants(&books);
    // The same again changes nothing, and other terms are refused.
    assert!(!books.transfer(&deal).unwrap());
    assert!(books.transfer(&Deal { player_share: 0, ..deal }).is_err());
    let log: Vec<Command> = serde_json::from_str(&serde_json::to_string(books.log()).unwrap()).unwrap();
    assert_eq!(Books::replay(&log).unwrap().ledger().journals(), books.ledger().journals());
}

/// Between clubs here only those abroad are owed: the buyer pays the fee it agreed, to the
/// penny and at its cost, and the seller has what they do not.
#[test]
fn a_buyer_pays_the_fee_it_agreed_however_it_is_shared() {
    for (pence, share) in [(1, 50_000), (19, 50_000), (20, 50_000), (333_333_333, 33_333), (999_999_999_999, 1)] {
        let deal = Deal {
            instalments: vec![Instalment { date: day(2026, 7, 1), amount: p(pence) }, Instalment { date: day(2027, 7, 1), amount: p(pence) }],
            direct: None,
            training: vec![Training { club: ABROAD, share }],
            ..example()
        };
        let mut books = Books::new();
        apply(&mut books, seller());
        apply(&mut books, [open(B, vec![Line::debit(1000, m(100_000)), Line::credit(3000, m(100_000))])]);
        let had = balance(&books, A, 1000);
        transfer(&mut books, deal.clone());
        let off = pence as i128 * i128::from(share) / 1_000_000;
        assert_eq!(balance(&books, B, 1200), 2 * i128::from(pence));
        assert_eq!(balance(&books, B, 1000), i128::from(m(100_000).pence()) - i128::from(pence));
        assert_eq!(balance(&books, B, 2010), -i128::from(pence));
        assert_eq!(balance(&books, A, 1000) - had, i128::from(pence) - off);
        assert_eq!(i128::from(deal.shared().0.pence()), 2 * off);
        assert_eq!(books.obligation_by_key("deal/t1/instalment/2/training/60000/payable").is_some(), off > 0);
        check_invariants(&books);
    }
}

#[test]
fn a_share_nobody_is_owed_is_refused() {
    let part = |club, share| Training { club, share };
    let bad = [
        Deal { training: vec![part(C, 25_000), part(C, 25_000)], ..sale_abroad() },
        Deal { training: vec![part(C, 0)], ..sale_abroad() },
        Deal { training: vec![part(A, 5_000)], ..sale_abroad() },
        Deal { training: vec![part(C, 25_000), part(ABROAD, 25_001)], ..sale_abroad() },
        Deal { player_share: 50_001, ..sale_abroad() },
        // Between clubs here: another club here, the buyer itself, and the player.
        Deal { training: vec![part(C, 5_000)], ..example() },
        Deal { training: vec![part(B, 5_000)], ..example() },
        Deal { player_share: 50_000, ..example() },
        // From abroad: that club shares out its own fee.
        Deal { seller: ABROAD, seller_asset: None, person: 8, training: vec![part(C, 5_000)], ..example() },
        Deal { seller: ABROAD, seller_asset: None, person: 8, player_share: 1, ..example() },
    ];
    for deal in bad {
        let mut books = market();
        let was = snapshot(&books);
        assert!(matches!(books.transfer(&deal), Err(FinanceError::BadDeal(..))), "{deal:?}");
        assert_eq!(snapshot(&books), was);
    }
}

/// A deal of an older career is written as it always was, or its books' hash would move.
#[test]
fn a_deal_nobody_shares_is_written_as_before() {
    let text = serde_json::to_string(&example()).unwrap();
    assert!(!text.contains("training") && !text.contains("playerShare"), "{text}");
    let shared = serde_json::to_string(&sale_abroad()).unwrap();
    assert!(shared.contains("training") && shared.contains("playerShare"));
    assert_eq!(serde_json::from_str::<Deal>(&shared).unwrap(), sale_abroad());
}

/// A man whose contract has run out costs his new club its agent's fee and nothing more, and
/// his old one nothing.
#[test]
fn a_free_transfer_costs_the_agent_alone() {
    let mut books = market();
    let start = day(2028, 7, 1);
    let free = Deal {
        key: "t3".into(),
        registered: start,
        // 1,095 days.
        contract_end: day(2031, 6, 30),
        instalments: Vec::new(),
        direct: Some(DirectCost { payee: AGENT, amount: p(90_000_000), after: 0 }),
        seller_asset: None,
        ..example()
    };
    assert!(free.is_free() && !example().is_free());
    // Nothing is sold, so there is nothing to share or to take off the seller's books.
    for owed in [
        Deal { seller_asset: Some("a7".into()), ..free.clone() },
        Deal { sell_ons: vec![clause(D, Basis::GrossProceeds)], ..free.clone() },
        Deal { player_share: 100, ..free.clone() },
    ] {
        assert!(books.apply(&Command::Deal { deal: Box::new(owed) }).is_err());
    }
    amortise(&mut books, A, start);
    apply(&mut books, [Command::FreeRelease { asset: "a7".into(), date: start }]);
    transfer(&mut books, free);
    assert_eq!([1000, 1200, 1210, 4400].map(|account| balance(&books, A, account)), [0; 4]);
    assert_eq!([1000, 1200, 2010].map(|account| balance(&books, B, account)), [1_910_000_000, 90_000_000, 0]);
    assert_eq!(books.held_asset(PLAYER).unwrap().club, B);
    // A third of it is used up after one of the three years.
    amortise(&mut books, B, day(2029, 7, 1));
    assert_eq!(balance(&books, B, 5300), 30_000_000);
}

/// A man signs for one club only, in the last six months of his contract, and the agreement
/// waits until the day it starts.
#[test]
fn an_agreement_binds_from_january_until_it_starts() {
    let agreed = |to, date, starts: NaiveDate| Agreed {
        person: PLAYER, from: A, to, date, starts, until: day(2030, 6, 30), weekly: 40_000, agent: p(5_000_000), due: starts,
    };
    let sign = |books: &mut Books, agreed| books.apply(&Command::Agree { agreed });
    let mut books = market();
    let july = day(2027, 7, 1);
    // A day too early, on the day itself, to the club he is at, and to one with no books.
    for bad in [agreed(B, day(2026, 12, 31), july), agreed(B, july, july), agreed(A, day(2027, 1, 4), july), agreed(D, day(2027, 1, 4), july)] {
        assert!(sign(&mut books, bad).is_err());
    }
    let first = agreed(B, day(2027, 1, 1), july);
    assert!(matches!(sign(&mut books, first), Ok(Outcome::Scheduled { repeat: false })));
    assert!(matches!(sign(&mut books, first), Ok(Outcome::Scheduled { repeat: true })));
    assert!(sign(&mut books, agreed(C, day(2027, 2, 1), july)).is_err(), "he has signed already");
    for (on, waits) in [(day(2026, 12, 31), false), (day(2027, 1, 1), true), (day(2027, 6, 30), true), (july, false)] {
        assert_eq!(books.agreed(PLAYER, on).is_some(), waits, "{on}");
        assert_eq!(books.agreed_at(B, on), (if waits { vec![first] } else { vec![] }, vec![]));
        assert_eq!(books.agreed_at(A, on), (vec![], if waits { vec![first] } else { vec![] }));
    }
    // Nothing is posted until it starts, and in three years he may do it again.
    assert_eq!(balance(&books, B, 1000), 2_000_000_000);
    let next = Agreed { from: B, until: day(2033, 6, 30), ..agreed(C, day(2030, 3, 1), day(2030, 7, 1)) };
    assert!(sign(&mut books, next).is_ok());
    assert_eq!(books.agreements().count(), 2);
}
