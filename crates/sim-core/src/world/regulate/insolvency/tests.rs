use super::*;
use crate::finance::books::Raise;
use crate::finance::deal::Instalment as Part;
use crate::finance::ledger::{Currency, Line, Party, Request};
use crate::finance::owner::{Owner, OwnerKind};
use crate::finance::regulator::Stage;
use crate::world::approve::{Ask, Desk, Purchase};
use crate::world::finance::HMRC;
use crate::world::regulate::tests::{career, clubs, d, pay_everybody, play_until};
use crate::Until;

const OTHER: u32 = 199;
/// £1m.
const M: i64 = 100_000_000;

/// An enforced career in which nobody owes anything, on 9 September 2026.
fn clear() -> World {
    let mut world = career(102, Some(true));
    assert_eq!(world.regulation_rule().map(|(_, model, enforced)| (model, enforced)), Some((MODEL, true)));
    pay_everybody(&mut world);
    world
}

fn owe(world: &mut World, club: u32, what: &str, party: Party, amount: i64, due: NaiveDate) -> String {
    let (kind, account, counter) = match party {
        Party::Staff => (Kind::Wages, 2020, 5100),
        HMRC => (Kind::Tax, 2000, 5110),
        _ => (Kind::TransferFee, 2010, 5200),
    };
    let (key, day) = (format!("test/{club}/{what}"), world.today());
    let raise = Raise {
        key: key.clone(), club, side: Side::Payable, kind, account, party, counter, amount: Pence::new(amount),
        effective: day.min(due), due, reason: Reason::Payment, memo: "test".into(),
    };
    world.post(Command::Raise { raise }).unwrap();
    key
}

fn settle(world: &mut World, key: &str, amount: i64, date: NaiveDate) {
    world.post(Command::Settle { key: format!("{key}/settle"), obligation: key.into(), amount: Pence::new(amount), date }).unwrap();
}

fn journal(world: &mut World, club: u32, what: &str, lines: Vec<Line>) {
    let day = world.today();
    world.post(Command::Post { request: Request {
        key: format!("test/{club}/{what}"), club, currency: Currency::Gbp, effective: day, reason: Reason::Payment,
        memo: "test".into(), lines, reverses: None,
    } }).unwrap();
}

fn cash(world: &World, club: u32) -> i128 {
    account_balances(world.books().unwrap(), club, &[1000])[0]
}

fn set_cash(world: &mut World, club: u32, to: i128) {
    let gone = to_pence(cash(world, club) - to).unwrap();
    if !gone.is_zero() {
        journal(world, club, "cash", vec![Line::debit(5200, gone), Line::credit(1000, gone)]);
    }
}

fn regulate(world: &mut World, from: NaiveDate, to: NaiveDate) {
    let index = CashIndex::new(world);
    for day in from.iter_days().take_while(|day| *day <= to) {
        world.regulate(day, &index).unwrap();
    }
}

/// Pay is due on Friday 25 September 2026. The second working day after it is Tuesday the
/// 29th, so the EFL stops registrations on the Wednesday. An instalment stops them the day
/// after it was due; in the Premier League, only one owed to an English club.
#[test]
fn a_late_payer_registers_nobody_until_it_pays() {
    let mut world = clear();
    let (first, second) = (clubs(&world, 1)[0], clubs(&world, 2)[0]);
    let index = CashIndex::new(&world);
    let due = d(2026, 9, 25);
    let says = |world: &World, club, day| world.embargo(club, day, &index);
    let embargo = |amount| Some(Because::Embargo { owed: Pence::new(amount) });
    let pay = [first, second].map(|club| owe(&mut world, club, "pay", Party::Staff, M, due));
    assert_eq!([29, 30].map(|day| says(&world, second, d(2026, 9, day))), [None, embargo(M)]);
    assert_eq!(says(&world, first, d(2026, 12, 1)), None);

    // Registering anybody is refused; a new contract for a player it has is not its business.
    let ask = |was| Ask { team: TeamId(u64::from(second)), person: PersonId(1), was, weekly: was + 1, until: noon(d(2028, 6, 30)) };
    let mut desk = Desk::open(&world, noon(d(2026, 9, 30))).unwrap();
    assert_eq!(desk.test(&world, &ask(0)).unwrap(), Err(embargo(M).unwrap()));
    assert_ne!(desk.test(&world, &ask(500)).unwrap(), Err(embargo(M).unwrap()));

    settle(&mut world, &pay[1], M, d(2026, 9, 30));
    assert_eq!(says(&world, second, d(2026, 10, 1)), None);
    for club in [first, second] {
        owe(&mut world, club, "abroad", Party::External(77), 2 * M, d(2026, 10, 1));
    }
    assert_eq!([1, 2].map(|day| says(&world, second, d(2026, 10, day))), [None, embargo(2 * M)]);
    assert_eq!(says(&world, first, d(2026, 10, 2)), None);
    owe(&mut world, first, "home", Party::Club(OTHER), 3 * M, d(2026, 10, 1));
    assert_eq!([1, 2].map(|day| says(&world, first, d(2026, 10, day))), [None, embargo(3 * M)]);
}

/// Wages of £500,000 due on 28 September are ten days late on 8 October, twenty on the 18th
/// and thirty on the 28th. The fine is £25,000, and the ban on fees runs over January, the
/// summer and January again.
#[test]
fn days_late_bring_a_warning_a_fine_and_a_ban_on_fees() {
    let mut world = clear();
    let (first, club) = (clubs(&world, 1)[0], clubs(&world, 2)[0]);
    let due = d(2026, 9, 28);
    let theirs = owe(&mut world, first, "pay", Party::Staff, M / 2, due);
    let pay = owe(&mut world, club, "pay", Party::Staff, M / 2, due);
    // Another, late over the same days, adds none.
    let other = owe(&mut world, club, "tax", HMRC, 100, d(2026, 10, 6));
    regulate(&mut world, due, d(2026, 10, 10));
    settle(&mut world, &other, 100, d(2026, 10, 11));
    regulate(&mut world, d(2026, 10, 11), d(2026, 10, 27));
    // It is paid on the thirtieth day, which counts.
    settle(&mut world, &theirs, M / 2, d(2026, 10, 28));
    settle(&mut world, &pay, M / 2, d(2026, 10, 28));
    regulate(&mut world, d(2026, 10, 28), d(2026, 12, 10));
    let books = world.books().unwrap();
    let late: Vec<_> = books.filings().iter().filter(|f| f.check == Check::Late).collect();
    assert!(late.iter().all(|f| f.club == club), "the Premier League counts no days");
    assert_eq!(late.iter().map(|f| (f.assessed, f.found.clone())).collect::<Vec<_>>(),
        [(d(2026, 10, 8), 10), (d(2026, 10, 18), 20), (d(2026, 10, 28), 30)].map(|(day, days)| (day, Found::Late { days })));
    let cases = books.cases().iter().filter(|c| c.order.club == club);
    assert_eq!(cases.map(|c| c.order.remedy).collect::<Vec<_>>(), [
        Remedy::Money { amount: Pence::new(2_500_000) },
        Remedy::NoFees { from: d(2026, 10, 29), until: d(2028, 1, 31) },
    ]);
    let fine = books.obligations_of(club).find(|o| o.kind == Kind::Fine).unwrap();
    assert_eq!((fine.amount, fine.party, fine.due), (Pence::new(2_500_000), Party::Authority(3), d(2026, 11, 18)));

    let index = CashIndex::new(&world);
    let ban = |day| world.fee_ban(club, day, &index);
    assert_eq!([d(2026, 10, 28), d(2026, 10, 29), d(2028, 1, 31), d(2028, 2, 1)].map(ban), [None, Some(d(2028, 1, 31)), Some(d(2028, 1, 31)), None]);
    let buys = |fee: i64| {
        let ask = Ask { team: TeamId(u64::from(club)), person: PersonId(1), was: 0, weekly: 1, until: noon(d(2028, 6, 30)) };
        let instalments = vec![Part { date: d(2027, 1, 5), amount: Pence::new(fee) }];
        let mut desk = Desk::open(&world, noon(d(2027, 1, 5))).unwrap();
        desk.afford(&world, &Purchase { ask, instalments, agent: Pence::ZERO, agent_due: None, starts: None }).unwrap()
    };
    let no_fees = Err(Because::NoFees { until: d(2028, 1, 31) });
    assert_eq!(buys(100), no_fees);
    assert_ne!(buys(0), no_fees);
    // The next season counts from nothing.
    assert_eq!((world.days_late(club, 2026, d(2027, 6, 30)), world.days_late(club, 2027, d(2027, 8, 1))), (30, 0));
}

/// What `club` paid on `day`, by the journals: everything out of its cash but what came in.
fn paid_on(world: &World, club: u32, day: NaiveDate) -> i128 {
    world.books().unwrap().ledger().journals_of(club)
        .filter(|j| j.request.effective == day)
        .flat_map(|j| &j.request.lines)
        .filter(|l| l.account == 1000 && l.amount.is_negative())
        .map(|l| -i128::from(l.amount.pence()))
        .sum()
}

/// Many clubs go in and are sold, each with a different owner's loan and cash. Football and
/// the bank always get everything, the rest a quarter or whatever a year of the buyer's
/// money leaves, and every penny is his or the club's.
#[test]
fn a_sale_pays_from_the_buyers_money_and_the_clubs_alone() {
    let (entered, sold) = (d(2026, 10, 1), d(2026, 12, 1));
    let mut world = clear();
    let index = CashIndex::new(&world);
    let pool: Vec<u32> = world.books().unwrap().ledger().clubs().map(|(c, _)| c)
        .filter(|&c| world.tier(c, entered, &index) == 3).collect();
    let (mut whole, mut short) = (0, 0);
    let all: Vec<u32> = clubs(&world, 2).into_iter().chain(pool).collect();
    for (n, club) in all.into_iter().enumerate() {
        let owned = (n as i64 % 7) * 10 * M + 12_345;
        let mut loan = Line::credit(2110, Pence::new(owned));
        loan.party = Some(Party::Owner(club));
        journal(&mut world, club, "loan", vec![Line::debit(1300, Pence::new(owned)), loan]);
        set_cash(&mut world, club, 700_001);
        let wages = owe(&mut world, club, "pay", Party::Staff, M / 10, d(2026, 9, 28));
        let tax = owe(&mut world, club, "tax", HMRC, M / 5 + 1, d(2026, 9, 22));
        let later = owe(&mut world, club, "instalment", Party::External(9), M, d(2027, 1, 10));
        let books = world.books().unwrap();
        let before = -account_balances(books, club, &[2110])[0];
        let bank: i128 = -account_balances(books, club, &[2100, 2105]).iter().sum::<i128>();
        world.enter(club, 2026, entered, &index).unwrap();
        let process = world.books().unwrap().in_administration(club).unwrap().clone();
        let rest = before + i128::from(M / 5 + 1);
        assert_eq!(process.owed, Owed {
            football: Pence::new(M / 10 + M), bank: to_pence(bank).unwrap(), rest: to_pence(rest).unwrap(),
        });
        assert_eq!(world.embargo(club, entered, &index), Some(Because::Administration));
        // The bank lends no more and its owner puts nothing in.
        let (drawn, limit) = world.facility_at(club, entered);
        assert_eq!(drawn, limit);
        assert!(world.forecast(club, crate::world::forecast::Scenario::Base).unwrap().support.is_none());

        let had = cash(&world, club);
        world.sell(&process, 2026, sold, &index).unwrap();
        let books = world.books().unwrap();
        let sale = books.administrations().iter().find(|p| p.club == club).unwrap().sale.unwrap();
        assert_eq!(i128::from(sale.paid.football.pence()), i128::from(M / 10));
        assert_eq!(i128::from(sale.paid.bank.pence()), bank);
        assert_eq!(i128::from(sale.claimed.pence()), rest);
        let creditors = sale.paid.total();
        assert_eq!(paid_on(&world, club, sold), creditors, "club {club}");
        let funded: i128 = books.funding(club).iter().map(|f| f.1).sum();
        assert_eq!(funded + had - cash(&world, club), creditors, "club {club}");
        assert!(sale.owner.cap() >= funded, "a year's cap");

        // Every debt but the instalment not yet due is gone, one way or the other.
        assert!([&wages, &tax].iter().all(|key| books.obligation_by_key(key).unwrap().outstanding().is_zero()));
        assert_eq!(books.obligation_by_key(&later).unwrap().outstanding(), Pence::new(M));
        assert!(account_balances(books, club, &[2100, 2105]).iter().all(|&b| b == 0));
        assert!(books.reconcile(club).is_empty());
        let written: i128 = -account_balances(books, club, &[4900])[0];
        assert_eq!(written + i128::from(sale.paid.rest.pence()), rest);
        let order = books.case(&format!("{}/exit/points", process.key())).map(|c| (c.order.season, c.order.remedy));
        if 4 * i128::from(sale.paid.rest.pence()) >= rest {
            whole += 1;
            assert_eq!(order, None);
            assert!(sale.in_the_pound().unwrap() >= 2_500);
        } else {
            short += 1;
            assert_eq!(order, Some((2027, Remedy::Points { points: 15 })));
            // He had no more to give this year, and the club had nothing left.
            assert_eq!(sale.owner.cap(), i128::from(sale.capital.pence()));
            assert!(cash(&world, club) < 2);
        }
    }
    assert!(whole > 5 && short > 5, "{whole} at 25p, {short} below");
}

/// In administration old debts to the taxman wait, new wages and tax are paid first, and
/// the buyer lends exactly what they lack.
#[test]
fn an_administrator_pays_what_is_new_first() {
    let mut world = clear();
    let club = clubs(&world, 2)[0];
    let index = CashIndex::new(&world);
    let (entered, pay_day) = (d(2026, 10, 1), d(2026, 10, 28));
    set_cash(&mut world, club, i128::from(M));
    let owed = |world: &World, key: &str| world.books().unwrap().obligation_by_key(key).unwrap().outstanding().pence();
    // Raised before: tax (frozen), an old instalment, and pay that falls due after.
    let tax = owe(&mut world, club, "tax", HMRC, 5 * M, d(2026, 9, 22));
    let old = owe(&mut world, club, "instalment", Party::External(9), M / 2, d(2026, 9, 30));
    let pay = owe(&mut world, club, "pay", Party::Staff, M * 3 / 4, pay_day);
    world.enter(club, 2026, entered, &index).unwrap();
    world.pay_bills(entered).unwrap();
    // £1m pays the old instalment on the first day.
    assert_eq!((owed(&world, &tax), owed(&world, &old), cash(&world, club)), (5 * M, 0, i128::from(M / 2)));
    // £750,000 of pay and £250,000 of new tax against £500,000: he lends £500,000.
    let raise = Raise {
        key: "test/new-tax".into(), club, side: Side::Payable, kind: Kind::Tax, account: 2000, party: HMRC, counter: 5110,
        amount: Pence::new(M / 4), effective: d(2026, 10, 2), due: pay_day, reason: Reason::Payment, memo: String::new(),
    };
    world.post(Command::Raise { raise }).unwrap();
    world.pay_bills(pay_day).unwrap();
    assert_eq!((owed(&world, &tax), owed(&world, &pay), owed(&world, "test/new-tax"), cash(&world, club)), (5 * M, 0, 0, 0));
    assert_eq!(world.books().unwrap().in_administration(club).unwrap().lent, Pence::new(M / 2));
    assert_eq!(account_balances(world.books().unwrap(), club, &[2120])[0], -i128::from(M / 2));
    // The clock stopped on what it owed that day: 23 September to 1 October.
    assert_eq!(world.days_late(club, 2026, d(2026, 12, 1)), 9);
}

/// The points by the calendar: at once before the fourth Thursday in March, and after it
/// only from a finished table and a club that stayed up. A table of 24 with two points
/// between neighbours: 20th, on 62, loses its twelve and finishes last, and 23rd, down
/// already, keeps its own until next season.
#[test]
fn points_wait_for_a_club_to_stay_up() {
    let mut world = clear();
    let index = CashIndex::new(&world);
    let second = clubs(&world, 2);
    let table = |played: u32| -> Vec<Row> {
        second.iter().enumerate().map(|(i, &club)| Row {
            team: TeamId(u64::from(club)), played, won: 0, drawn: 0, lost: 0, goals_for: 0, goals_against: 0,
            points: 100 - 2 * i as i32, adjustment: 0,
        }).collect()
    };
    let now = second[0];
    world.enter(now, 2026, d(2027, 3, 1), &index).unwrap();
    let (safe, down) = (second[19], second[22]);
    for club in [safe, down] {
        world.enter(club, 2026, d(2027, 4, 1), &index).unwrap();
    }
    let after = |world: &World, played, day| {
        let mut rows = table(played);
        world.adjust_table(&mut rows, 2026, noon(day));
        rows
    };
    let of = |rows: &[Row], club: u32| rows.iter().position(|r| r.team.0 as u32 == club).map(|i| (i + 1, rows[i].points, rows[i].adjustment)).unwrap();
    // 100 less 12 is 88, level with seventh on points: below him, or above, by the rest.
    let rows = after(&world, 45, d(2027, 5, 1));
    assert_eq!((of(&rows, now).1, of(&rows, safe), of(&rows, down)), (88, (20, 62, 0), (23, 56, 0)));
    let rows = after(&world, 46, d(2027, 5, 10));
    assert_eq!((of(&rows, now).1, of(&rows, safe), of(&rows, down)), (88, (24, 50, -12), (22, 56, 0)));
    // The day of the order itself nothing has changed yet.
    assert_eq!(of(&after(&world, 46, d(2027, 3, 1)), now), (1, 100, 0));

    let books = world.books().unwrap();
    let key = books.administrations().iter().find(|p| p.club == down).unwrap().key();
    world.post(Command::Decide { order: format!("{key}/points"), date: d(2027, 6, 30), decision: Decision::Deferred }).unwrap();
    let books = world.books().unwrap();
    let off = |club, season| books.points_off(club, season, d(2027, 8, 1));
    assert_eq!((off(down, 2026), off(down, 2027), off(safe, 2027), off(now, 2026), off(now, 2027)), (0, 12, 0, 12, 0));
    // The finished table reads the same after it.
    let places = |rows: &[Row]| rows.iter().map(|r| (r.team, r.points, r.adjustment)).collect::<Vec<_>>();
    assert_eq!(places(&after(&world, 46, d(2027, 8, 1))), places(&rows));

    // A club whose season is over loses them from the next, and the Premier League takes nine.
    let first = clubs(&world, 1);
    world.enter(second[5], 2026, d(2027, 6, 1), &index).unwrap();
    world.enter(first[0], 2026, d(2027, 4, 1), &index).unwrap();
    let books = world.books().unwrap();
    let off = |club, season| books.points_off(club, season, d(2027, 8, 1));
    assert_eq!((off(second[5], 2026), off(second[5], 2027), off(first[0], 2026)), (0, 12, 9));
    assert!(books.cases().iter().all(|c| matches!(c.stage(d(2027, 7, 1)), Stage::InForce(_))));
}

/// A bar on registrations stops at the academy's door: a club under an embargo and one in
/// administration still sign the two boys a year whom any club signs.
#[test]
fn barred_clubs_still_sign_their_own_boys() {
    let mut world = World::new_league(crate::ENGLAND, 4, TeamId(102), crate::v2::career::MatchEngine::V2).unwrap();
    let systems = crate::Systems::new_career(crate::v2::career::MatchEngine::V2);
    crate::Systems { contracts: true, development: true, youth: true, sackings: false, ..systems }.enable(&mut world).unwrap();
    world.enable_finance().unwrap();
    world.open_books(&crate::world::finance::england_synthetic()).unwrap();
    world.enable_spending().unwrap();
    world.enable_regulation(true).unwrap();
    pay_everybody(&mut world);
    let (late, under) = (clubs(&world, 2)[0], clubs(&world, 2)[1]);
    owe(&mut world, late, "pay", Party::Staff, 100, d(2026, 9, 25));
    let (index, july) = (CashIndex::new(&world), crate::youth::first_of_july(2027));
    world.enter(under, 2026, d(2026, 10, 1), &index).unwrap();
    let day = july.to_london().date();
    assert_eq!([late, under].map(|club| world.embargo(club, day, &index)),
        [Some(Because::Embargo { owed: Pence::new(100) }), Some(Because::Administration)]);
    let mut desk = Desk::open(&world, july);
    world.sign_scholars(july, &mut desk).unwrap();
    for club in [late, under] {
        let state = world.matchday().unwrap();
        let signed = state.contracts.iter().filter(|c| c.signed == july && c.team == TeamId(u64::from(club))).count();
        assert_eq!(signed, crate::contract::YOUTH_INTAKE);
    }
}

/// Who has paid late in a career and what came of it, for `diag_long_career`: the leagues'
/// steps, the days nobody could be registered, every 1st on which a club had a bill a month
/// late (the hazard is drawn on those alone, so no hazard gives more administrations than
/// clubs here), and each administration.
pub(in crate::world) fn late_lines(world: &World) -> Vec<String> {
    let Some(books) = world.books().filter(|_| world.late_rules()) else { return Vec::new() };
    let (index, today) = (CashIndex::new(world), world.today());
    let code = |club: u32| world.matchday().unwrap().clubs[&TeamId(u64::from(club))].code.clone();
    let steps = [rules::WARNED, rules::FINED, rules::NO_FEES].map(|step| {
        let filed = books.filings().iter().filter(|f| f.check == Check::Late && f.key.ends_with(&format!("/{step}")));
        format!("{step} days {}", filed.count())
    });
    let mut out = vec![format!("late payers by club and season: {}", steps.join(", "))];
    let (mut single, mut spells, mut barred) = (0, 0, std::collections::BTreeSet::new());
    for (club, _) in books.ledger().clubs() {
        let runs: Vec<(NaiveDate, NaiveDate)> = books.administrations().iter().filter(|p| p.club == club)
            .map(|p| (p.entered, p.sale.map_or(today, |s| s.date))).collect();
        let inside = |day: NaiveDate| runs.iter().any(|&(from, to)| from < day && day <= to);
        let (mut shut, mut draws) = (std::collections::BTreeSet::new(), BTreeMap::<NaiveDate, (u32, bool)>::new());
        for bill in books.obligations_of(club) {
            let Some(what) = watched(bill) else { continue };
            let open = |day: &NaiveDate| *day < today && bill.outstanding_at(day.pred_opt()).is_positive();
            for day in bill.due.iter_days().skip(1).take_while(open).filter(|&day| !inside(day)) {
                let premier = world.tier(club, day, &index) == 1;
                if match what {
                    Watched::Transfer { english } => english || !premier,
                    _ => !premier && rules::working_days_late(bill.due, day) > rules::GRACE,
                } {
                    shut.insert(day);
                }
                let months = rules::months_late(bill.due, day);
                if day.day() == 1 && months > 0 && bill.outstanding_at(Some(day)).is_positive() {
                    let draw = draws.entry(day).or_default();
                    *draw = (draw.0.max(months), draw.1 || what == Watched::Tax);
                }
            }
        }
        let starts = shut.iter().filter(|day| !shut.contains(&day.pred_opt().unwrap()));
        for first in starts {
            let long = shut.contains(&first.succ_opt().unwrap());
            *if long { &mut spells } else { &mut single } += 1;
            if long {
                barred.insert(club);
            }
        }
        if !draws.is_empty() {
            let draws: Vec<String> = draws.iter().map(|(day, &(months, tax))| format!("{day} {:.2}", rules::hazard(months, tax))).collect();
            out.push(format!("  {} a month late on {}", code(club), draws.join(", ")));
        }
    }
    out.push(format!("  registered nobody for two days or more {spells} times ({} clubs), for one day {single} times", barred.len()));
    for p in books.administrations() {
        let points = books.cases().iter().filter(|c| c.order.key.starts_with(&p.key()))
            .map(|c| format!("{} for {}{}", c.order.remedy, c.order.season, if c.decisions.is_empty() { "" } else { ", deferred" }));
        out.push(format!("  {} in division {} went in on {}, sold {}; {}", code(p.club), world.tier(p.club, p.entered, &index), p.entered,
            p.sale.map_or("not yet".into(), |s| format!("{} at {:?} hundredths of a penny in the pound, for {}", s.date, s.in_the_pound(), s.capital)),
            points.collect::<Vec<_>>().join("; ")));
    }
    out.push(format!("  {} administrations", books.administrations().len()));
    // The football regulator's plans, by the May they were read in and by division.
    let mut plans: BTreeMap<(u16, u8), [usize; 3]> = BTreeMap::new();
    for f in books.filings().iter().filter(|f| f.check == Check::Plan) {
        let count = plans.entry((f.season, world.tier(f.club, f.assessed, &index))).or_default();
        count[0] += 1;
        count[1] += usize::from(matches!(f.found, crate::finance::regulator::Found::Over { .. }));
        count[2] += usize::from(books.case(&format!("order/{}/{}/licence", f.club, f.season)).is_some());
    }
    for ((season, division), [read, short, ordered]) in plans {
        out.push(format!("  plans of May {} in division {division}: {read} read, {short} short, {ordered} conditions", season + 1));
    }
    out
}

/// Take the money away from four Championship clubs: owners with nothing, no cash and a tax
/// bill they cannot meet.
fn ruined() -> (World, Vec<u32>) {
    let mut world = career(102, Some(true));
    world.enable_market().unwrap();
    let ruined = clubs(&world, 2)[..4].to_vec();
    for &club in &ruined {
        let owner = Owner { kind: OwnerKind::FanTrust, wealth: Pence::ZERO, stance: 7_800, ambition: 0 };
        world.post(Command::Owner { club, owner }).unwrap();
        set_cash(&mut world, club, 0);
        let due = world.today().succ_opt().unwrap();
        owe(&mut world, club, "tax", HMRC, 40 * M, due);
    }
    (world, ruined)
}

/// Played in many stops and in one, a season with clubs driven into administration and out
/// of it: the same books, tables and squads. The days late are counted again bill by bill,
/// and each sale's money is followed.
#[test]
#[ignore = "two full seasons, twice"]
fn clubs_driven_under_are_sold_and_skip_exactly() {
    let run = |until: Until| {
        let (mut world, ruined) = ruined();
        play_until(&mut world, noon(d(2027, 8, 2)), until);
        (world, ruined)
    };
    let ((world, ruined), (skipped, _)) = (run(Until::NextStop), run(Until::FullTime));
    let (books, other) = (world.books().unwrap(), skipped.books().unwrap());
    let by = d(2027, 7, 31);
    let day = |command: &&Command| command.latest_day() <= by;
    assert!(books.log().iter().filter(day).eq(other.log().iter().filter(day)));
    let processes = books.administrations();
    assert!(ruined.iter().filter(|&&club| processes.iter().any(|p| p.club == club)).count() >= 3, "{processes:?}");
    assert!(processes.iter().any(|p| p.sale.is_some()));
    for process in processes {
        let club = process.club;
        assert!(books.reconcile(club).is_empty());
        assert_eq!(process.entered.day(), 1);
        let until = process.sale.map_or(by, |s| s.date);
        // Nobody signed but to fill a side, and its owner put nothing in.
        assert!(books.funding(club).iter().all(|&(on, _)| on <= process.entered || on >= until));
        let Some(sale) = process.sale else { continue };
        assert_eq!(sale.date.day(), 1);
        let months = rules::months_late(process.entered, sale.date);
        assert!((1..=9).contains(&months), "{months}");
        // The buyer's money and loans, less what turned into the club's cash, paid them all.
        let lines = |on: NaiveDate| books.ledger().journals_of(club).filter(move |j| j.request.effective == on && j.request.key.starts_with(&process.key()));
        let out: i128 = lines(sale.date).flat_map(|j| &j.request.lines).filter(|l| l.account == 1000 && l.amount.is_negative()).map(|l| -i128::from(l.amount.pence())).sum();
        let legs: i128 = books.ledger().journals_of(club).filter(|j| j.request.effective == sale.date && j.request.key.ends_with("/payable/settle"))
            .flat_map(|j| &j.request.lines).filter(|l| l.account == 1000).map(|l| -i128::from(l.amount.pence())).sum();
        assert!(out <= sale.paid.total() + i128::from(sale.since.pence()) && out + legs >= sale.paid.total());
        let index = CashIndex::new(&world);
        assert!(world.embargo(club, sale.date.succ_opt().unwrap(), &index) != Some(Because::Administration));
    }
    // Every count of days late, against each day looked at on its own.
    let season = |day: NaiveDate| first_of_july(2026) <= day && day <= june(2026);
    let index = CashIndex::new(&world);
    for (club, opened) in books.ledger().clubs() {
        let entered: Vec<NaiveDate> = processes.iter().filter(|p| p.club == club).map(|p| p.entered).collect();
        let late = |on: NaiveDate| books.obligations_of(club).any(|o| {
            let stopped = entered.iter().any(|&e| books.raised_on(o) <= e && e < on);
            watched(o).is_some() && o.due < on && !stopped && books.raised_on(o) <= on
                && o.outstanding_at(on.pred_opt()).is_positive()
        });
        let days: Vec<NaiveDate> = opened.iter_days().take_while(|&on| season(on)).filter(|&on| late(on)).collect();
        for step in [10, 20, 30] {
            let filed = books.filing(&format!("late/{club}/2026/{step}")).map(|f| f.assessed);
            let wanted = days.get(step - 1).copied().filter(|&on| world.tier(club, on, &index) > 1);
            assert_eq!(filed, wanted, "club {club} at {step}");
        }
    }
    let state = world.matchday().unwrap();
    for &team in state.clubs.keys() {
        assert!(state.players.values().filter(|p| p.team == team).count() >= 16, "{team:?}");
    }
    world.check().unwrap();
}
