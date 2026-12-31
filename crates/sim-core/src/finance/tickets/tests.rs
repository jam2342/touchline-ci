use chrono::NaiveDate;

use super::*;
use crate::crowds;

const MIDDLES: [f64; 4] = [9.6, 10.2, 10.8, 11.4];

/// A ground of 30,000 whose visitors' demand is spread about `middle` by a tenth either way.
fn house(middle: f64) -> House {
    let visits = [-0.1, 0.0, 0.1].map(|d| (middle + d, 3.0 * d)).to_vec();
    House { visits, noise: 0.2, seats: 30_000.0, opened: 30_000.0, share: 0.64, elasticity: 0.9, drift: 0.0 }
}

/// The mean of `of(z)` over a standard normal by the middle of 40,000 slices of ±8. The
/// error is under 1e-7 of anything as smooth as these, and what lies outside under 1e-14.
fn mean_over_normal(of: impl Fn(f64) -> f64) -> f64 {
    let (n, width) = (40_000, 16.0 / 40_000.0);
    (0..n).map(|k| {
        let z = -8.0 + (f64::from(k) + 0.5) * width;
        of(z) * libm::exp(-z * z / 2.0) * width / (2.0 * std::f64::consts::PI).sqrt()
    }).sum()
}

/// The walk-ups' mean is `mean_crowd(seats) − mean_crowd(holders)`, and hospitality's
/// `Φ(a/√(1 + b²))`: both against the sum, slice by slice, of what each match takes.
#[test]
fn the_closed_forms_are_the_means_of_the_matches() {
    for middle in MIDDLES {
        for shift in [-0.2, 0.0, 0.3] {
            let house = house(middle);
            let sale = Sale { shift, ..Sale::opening(house.clone()) };
            let mean = |k: usize| house.visits.iter().map(|&(m, size)| {
                mean_over_normal(|z| sale.takings(m + shift + house.noise * z, size, house.seats)[k])
            }).sum::<f64>() / house.visits.len() as f64;
            // A match's takings are over the season's mean, so that mean is one.
            assert!((mean(0) - 1.0).abs() < 1e-5, "{middle} {shift}: gate {}", mean(0));
            assert!((mean(1) - 1.0).abs() < 1e-5, "{middle} {shift}: hospitality {}", mean(1));
        }
    }
}

/// The logistic curve of spec 07 §5.10 and the normal's it is read as are never 0.0095
/// apart (the published bound for the scale 1.702).
#[test]
fn a_logit_is_1702_probits() {
    let worst = (-800..=800).map(|k| f64::from(k) / 100.0)
        .map(|x| (1.0 / (1.0 + libm::exp(-x)) - normal_cdf(x / PROBIT)).abs()).fold(0.0, f64::max);
    assert!(worst < 0.0095 + 1e-4, "{worst}");
}

/// Worked by hand: 40 of season tickets at half price are 80 heads beside 45 at the gate,
/// and 80/125 is 0.64. A club that sells none has no holders, and its prices still work.
#[test]
fn the_packs_split_gives_the_holders() {
    let pounds = |p: i64| Pence::new(p * 100);
    assert!((holding(pounds(40), pounds(45)) - 0.64).abs() < 1e-12);
    assert_eq!(holding(Pence::ZERO, pounds(45)), 0.0);
    assert_eq!(holding(Pence::ZERO, Pence::ZERO), 0.0);
    let gate_only = House { share: 0.0, ..house(9.6) };
    let sale = Sale::opening(gate_only.clone()).next(gate_only, Prices { season_ticket: 1_000, walk_up: 1_100 }, 0.0);
    assert!((sale.shift + 0.9 * libm::log(1.1)).abs() < 1e-12, "{}", sale.shift);
    assert_eq!(sale.effects()[1], 1.0);
}

#[test]
fn the_elasticity_goes_by_division_and_size() {
    let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} {b}");
    near(elasticity(1, false), 0.9);
    near(elasticity(1, true), 0.7);
    near(elasticity(2, false), 0.9);
    near(elasticity(3, false), 1.1);
    near(elasticity(4, false), 1.1);
}

/// A year worked by hand. 18,000 hold a ticket, 1,000 wait, 5,000 were turned away and
/// 18,000 want one. Up 8%: 0.90·1.08^−0.35 = 0.876081 renew, 15,769.5; the list takes 1,000
/// of the 2,230.5 places and others the 1,230.5 left (a tenth of 18,000 at most, so all of
/// them). The list keeps 900, loses the 1,000 and takes in 1,500: 1,400.
#[test]
fn a_years_renewals_are_as_worked_by_hand() {
    let house = house(10.8);
    let year = |wanted, price, form| Holders { holders: 18_000.0, waiting: 1_000.0 }.next(&house, wanted, price, form, 5_000.0);
    let near = |a: f64, b: f64| assert!((a - b).abs() < 0.1, "{a} for {b}");
    let up = year(18_000.0, 1.08, 0.0);
    near(up.holders, 18_000.0);
    near(up.waiting, 1_400.0);
    // With 22,000 wanting one, 6,230.5 places: the list's 1,000 and no more than 2,200 others.
    near(year(22_000.0, 1.08, 0.0).holders, 15_769.46 + 1_000.0 + 2_200.0);
    // Nobody is put out: with 10,000 wanting one, all who renew keep theirs.
    near(year(10_000.0, 1.08, 0.0).holders, 15_769.46);
    // Two good standard deviations: 0.90·e^0.2 is past the most, 0.985. Two bad ones at
    // twice the price: 0.90·0.784584·0.818731 = 0.578 is under the least, 0.60.
    near(year(0.0, 1.0, 2.0).holders, 17_730.0);
    near(year(0.0, 2.0, -2.0).holders, 10_800.0);
    // Never more than 80% of the 30,000 seats.
    near(Holders { holders: 40_000.0, waiting: 0.0 }.next(&house, 0.0, 1.0, 0.0, 0.0).holders, 24_000.0);
}

/// At the opening nothing about the holders or the list moves if nothing else does, whether
/// the list is longer than the places left in a year, shorter, or near enough nobody.
#[test]
fn the_opening_is_where_its_own_rule_leaves_it() {
    for middle in (0..60).map(|k| 9.4 + 0.03 * f64::from(k)) {
        let house = house(middle);
        let first = Sale::opening(house.clone());
        let second = first.next(house.clone(), Prices::default(), 0.0);
        assert!((second.sold.holders / first.sold.holders - 1.0).abs() < 1e-9, "{middle}");
        assert!((second.sold.waiting - first.sold.waiting).abs() < 1e-6 * house.seats, "{middle}: {first:?} {second:?}");
        assert!(first.sold.holders <= HELD * house.seats);
    }
}

/// A club that never changes a price earns the pack's figures exactly, however its support
/// wanders and its seasons go: both paths take the same steps, so the ratios are one to the
/// last bit, and `part` of one is the amount itself.
#[test]
fn unchanged_prices_bring_exactly_what_the_pack_says() {
    let mut sale = Sale::opening(house(10.2));
    for year in 0..30 {
        let wander = 0.3 * libm::sin(f64::from(year) * 1.7);
        sale = sale.next(house(10.2 + wander), Prices::default(), 2.0 * libm::cos(f64::from(year)));
        assert_eq!((sale.shift, sale.effects()), (0.0, [1.0; 3]));
        assert_eq!(part(1_234_567_890_123, sale.effects()[0]), 1_234_567_890_123);
    }
}

/// A dearer ticket loses people where seats are empty and none where the queue covers it.
/// With seats to spare a price up a tenth at both doors costs demand 0.9·ln 1.1 = 8.6%,
/// all but what loyalty keeps for a year: never more, and more than half of it.
#[test]
fn a_dearer_ticket_loses_people_only_where_seats_are_empty() {
    let dearer = Prices { season_ticket: 1_100, walk_up: 1_100 };
    let full = 0.9 * libm::log(1.1);
    let empty = Sale::opening(house(9.6)).next(house(9.6), dearer, 0.0);
    assert!(empty.shift < -0.5 * full && empty.shift >= -full - 1e-12, "{}", empty.shift);
    let lost = 1.0 - empty.house.crowd(empty.shift) / empty.house.crowd(0.0);
    assert!(lost > 0.04 && lost < 0.09, "{lost}");
    // Demand e^1.1 = 3.0 times the seats: three standard deviations and more to spare.
    let house = house(libm::log(30_000.0) + 1.1);
    let packed = Sale::opening(house.clone()).next(house, dearer, 0.0);
    assert!(1.0 - packed.house.crowd(packed.shift) / packed.house.crowd(0.0) < 1e-3);
    // So the whole rise is money there, and little of it is with seats to spare.
    let [gate, season, _] = packed.effects();
    assert!((gate - 1.1).abs() < 0.005 && (season - 1.1).abs() < 0.005, "{gate} {season}");
    assert!(empty.effects()[0] < 1.1 * libm::exp(-0.5 * full));
}

/// Spec 07 §5.8's own check of the elasticity. A tenth on the gate price alone loses a club
/// with seats to spare 8 to 10% of its walk-ups and moves its takings by −0 to +1%: demand
/// falls to 0.64 + 0.36·1.1^−0.9 = 0.9704, all of it from the 0.36, so 8.2% of them, where no
/// match is so quiet that the holders alone fill it (here nine deviations off). With 15%
/// more demand than seats, match after match, the crowd is the same and the gate up a tenth.
#[test]
fn a_dearer_gate_does_what_the_spec_asks() {
    let dearer = Prices { season_ticket: PAR, walk_up: 1_100 };
    let small = House { visits: vec![(9.4, 0.0)], noise: 0.05, ..house(9.4) };
    let sale = Sale::opening(small.clone()).next(small.clone(), dearer, 0.0);
    assert!((libm::exp(sale.shift) - 0.9704).abs() < 1e-4, "{}", sale.shift);
    let gate = sale.effects()[0];
    let walk_ups = gate / 1.1 - 1.0;
    assert!((-0.10..=-0.08).contains(&walk_ups) && (0.0..=0.01).contains(&(gate - 1.0)), "{walk_ups} {gate}");
    let full = House { visits: vec![(libm::log(1.15 * 30_000.0), 0.0)], noise: 0.02, ..small };
    let sale = Sale::opening(full.clone()).next(full, dearer, 0.0);
    assert!((sale.house.crowd(sale.shift) / 30_000.0 - 1.0).abs() < 1e-6);
    assert!((sale.effects()[0] - 1.1).abs() < 1e-6 && sale.effects()[1] == 1.0);
}

/// Raising a price never brings anyone in and cutting it never turns anyone away, over
/// every step a board or a manager can take in a year.
#[test]
fn crowds_fall_as_prices_rise() {
    for middle in MIDDLES {
        let opening = Sale::opening(house(middle));
        for door in 0..3 {
            let sales: Vec<Sale> = (900..=1_100).step_by(10).map(|p| {
                let prices = Prices { season_ticket: if door == 1 { PAR } else { p }, walk_up: if door == 0 { PAR } else { p } };
                opening.next(house(middle), prices, 0.0)
            }).collect();
            assert!(sales.windows(2).all(|w| w[1].shift <= w[0].shift + 1e-12), "{middle} {door}");
            assert!(sales.windows(2).all(|w| w[1].sold.holders <= w[0].sold.holders + 1e-9), "{middle} {door}");
        }
    }
}

/// The board's rule by hand. 10% more demand than seats at an elasticity of 0.9 is half of
/// 0.1/0.9, 5.56%, times private equity's 0.9: 5.0%. The most is 8% and the least −5%,
/// times the owner's motive; a state or the supporters want no profit and never move.
#[test]
fn a_board_moves_as_worked_by_hand() {
    use OwnerKind::*;
    let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} for {b}");
    near(board_moves(0.1, 0.0, 0.9, PrivateEquity), 0.05);
    near(board_moves(3.0, 0.0, 0.9, PrivateEquity), 0.072);
    near(board_moves(-3.0, 0.0, 0.9, PrivateEquity), -0.045);
    near(board_moves(3.0, 0.0, 0.9, StateLinked), 0.0);
    near(board_moves(3.0, 0.0, 0.9, FanTrust), 0.0);
    // Half empty as it always was, it leaves its prices alone; emptier, it cuts them.
    near(board_moves(-0.7, -0.7, 0.9, LocalBusiness), 0.0);
    near(board_moves(-0.76, -0.7, 0.9, LocalBusiness), -0.5 * 0.06 / 0.9 * 0.3);
}

/// Left to a board, prices settle and do not run away. Where the ground overflows they climb
/// towards the price that would just fill it, `(demand/seats)^(1/ε)`, and never pass it by
/// more than a step; where it does not they never move. Fifty years at the greediest owner.
#[test]
fn a_boards_prices_settle_where_the_ground_is_just_full() {
    for middle in [9.6, 10.2, 10.4, 10.6, 10.8] {
        let house = house(middle);
        let usual = house.excess(0.0);
        let fills = libm::exp(usual.max(0.0) / house.elasticity).min(2.0);
        let mut sale = Sale::opening(house.clone());
        let mut last = 1.0;
        for year in 0..50 {
            let change = board_moves(sale.house.excess(sale.shift), usual, house.elasticity, OwnerKind::PrivateEquity);
            sale = sale.next(house.clone(), sale.prices.moved(change), 0.0);
            let price = f64::from(sale.prices.walk_up) / 1e3;
            assert!(price >= last - 0.001 && price <= fills + 0.002, "{middle}, year {year}: {price} for {fills}");
            last = price;
        }
        assert!((last / fills - 1.0).abs() < 0.02, "{middle}: {last} for {fills}");
    }
}

/// Repricing keeps the staff's share of revenue, and leaves everything else alone.
#[test]
fn a_new_price_moves_only_matchday_income_and_the_staff() {
    let date = NaiveDate::from_ymd_opt(2027, 7, 1).unwrap();
    let annual = [(4100, 1_000), (4200, 450), (4210, 400), (4220, 150), (4300, 0), (STAFF, 200), (5140, 90)]
        .map(|(account, p)| (account, Pence::new(p))).into();
    let mut schedule = Schedule { club: 1, from: date, until: date, annual, payroll_tax: None, sponsors: None };
    let before = schedule.clone();
    reprice(&mut schedule, [450, 400, 150]).unwrap();
    assert_eq!(schedule, before);
    // Revenue from 2,000 to 2,200, so the staff from 200 to 220.
    reprice(&mut schedule, [550, 480, 170]).unwrap();
    let read = |account| schedule.annual(account).pence();
    assert_eq!([4100, 4200, 4210, 4220, STAFF, 5140].map(read), [1_000, 550, 480, 170, 220, 90]);
}

/// Every ground of the game against the claim that the walk-ups are the crowd less the
/// holders: no crowd is short of them and none is counted twice.
#[test]
fn walk_ups_and_holders_make_the_crowd() {
    for middle in MIDDLES {
        let house = house(middle);
        let held = house.wanted(1.0);
        for z in [-3.0, -1.0, 0.0, 1.0, 3.0] {
            let demand = libm::exp(middle + house.noise * z);
            let crowd = demand.min(house.seats);
            let paid = (crowd - held).max(0.0);
            assert!((paid + demand.min(held) - crowd).abs() < 1e-9);
        }
        let holders = house.mean(|m, _| crowds::mean_crowd(m, house.noise, held));
        assert!((house.walk_ups(0.0, held) + holders - house.crowd(0.0)).abs() < 1e-6);
    }
}

/// A stand in a ground that turns people away, and one in a ground that never fills. The
/// first brings something at the gate and on season tickets and no more than its seats could
/// each match; the second brings nobody. With the seats it opened with every income is the
/// pack's exactly, and hospitality with a stand earns by its boxes: with 20% more seats, at
/// least as much and at most 20% more.
#[test]
fn a_stand_earns_what_was_turned_away() {
    for (middle, fills) in [(libm::log(1.25 * 30_000.0), true), (libm::log(12_000.0), false)] {
        let mut plain = Sale::opening(house(middle));
        let mut built = plain.clone();
        for _ in 0..8 {
            plain = plain.next(house(middle), Prices::default(), 0.0);
            built = built.next(House { seats: 36_000.0, ..house(middle) }, Prices::default(), 0.0);
            assert_eq!(plain.effects(), [1.0; 3]);
            assert_eq!(built.shift, 0.0);
            let boxes = built.effects()[2];
            assert!((1.0..=1.2).contains(&boxes), "{boxes}");
            let people = built.house.crowd(0.0) - plain.house.crowd(0.0);
            assert!(people <= 6_000.0 + 1e-9);
            if fills { assert!(people > 4_000.0, "{people}") } else { assert!(people < 1.0, "{people}") }
        }
        // Holders and walk-ups together are the crowd, so what the two gained is the people.
        let sold = |s: &Sale| s.sold.holders + s.house.walk_ups(s.shift, s.sold.holders);
        let (more, people) = (sold(&built) - sold(&plain), built.house.crowd(0.0) - plain.house.crowd(0.0));
        assert!(more >= people - 1e-6, "{more} {people}");
        if fills {
            assert!(built.effects()[0] * built.effects()[1] > 1.0);
        }
    }
}
