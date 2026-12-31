//! Worked figures, conservation and bounds. The real figures the market is fitted to are in
//! the plan's table.

use super::*;
use crate::rng::WorldRng;

const M: i64 = 100_000_000;

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

/// England's steps: 55% and 200% between the first two divisions, 75% and 150% below. The
/// step down is √(0.55/2) = 0.5244, then √(0.75/1.5) = 0.7071.
fn england() -> Market {
    Market::new(&crate::synthetic_pack("england").unwrap().turn, REFIT)
}

fn client(following: f64, division: u8, rank: Option<(usize, usize)>) -> Client {
    Client { division, following: (following * MILLION) as i32, results: [0; 2], rank, cup: division == 1 }
}

fn stream(seed: u64, k: u64) -> Stream {
    WorldRng::new(seed).stream(9, k, 1, 1)
}

/// The mean of `f` over a standard normal, by the midpoint rule over ±8 sd.
fn mean(f: impl Fn(f64) -> f64) -> f64 {
    let step = 1.0 / 250.0;
    (0..4_000).map(|i| -8.0 + (f64::from(i) + 0.5) * step)
        .map(|z| f(z) * libm::exp(-z * z / 2.0) / libm::sqrt(std::f64::consts::TAU) * step).sum()
}

fn below(z: f64) -> f64 {
    0.5 * (1.0 + libm::erf(z / std::f64::consts::SQRT_2))
}

/// However a season is cut up, what it earns adds up to what the deal pays, in a leap year
/// too, and a quarter's invoice is what its three months earn.
#[test]
fn a_season_earns_what_the_deal_pays_to_the_penny() {
    let rng = stream(5, 1);
    for k in 0..400u32 {
        let value = Pence::new(1 + (rng.draw(2 * k) % (100 * M as u64)) as i64);
        let season = 2026 + (k % 5) as u16;
        let (first, days) = year(season);
        assert_eq!(days, if (season + 1) % 4 == 0 { 366 } else { 365 });
        let last = day(i32::from(season) + 1, 6, 30);
        assert_eq!(earned(value, season, first, last), value);
        // Cut anywhere, the two parts are the whole.
        let cut = first + chrono::Days::new(rng.below(2 * k + 1, days as usize - 1) as u64);
        let parts = earned(value, season, first, cut).pence() + earned(value, season, cut.succ_opt().unwrap(), last).pence();
        assert_eq!(parts, value.pence());
        let mut invoiced = 0;
        for (from, to) in quarters(season, first) {
            let invoice = earned(value, season, from, to).pence();
            let mut months = 0;
            let mut period = super::super::ledger::Period::of(from);
            while period.first_day() <= to {
                months += earned(value, season, period.first_day(), period.last_day()).pence();
                period = period.next();
            }
            assert_eq!(invoice, months);
            invoiced += invoice;
        }
        assert_eq!(invoiced, value.pence());
    }
    // £36.5m over 365 days is £100,000 a day: from 9 September the first invoice is 22 days
    // of it, and the other three quarters are 92, 90 and 91.
    let value = Pence::new(365 * M / 10);
    let invoices: Vec<i64> = quarters(2026, day(2026, 9, 9)).map(|(a, b)| earned(value, 2026, a, b).pence() / (M / 10)).collect();
    assert_eq!(invoices, [22, 92, 90, 91]);
    assert_eq!(quarters(2026, day(2027, 1, 1)).count(), 2);
}

/// £10m with 72% down and 139% up: £7.2m a division down, £5.184m two down, £13.9m up, and
/// £10m again on the way back.
#[test]
fn a_deal_moves_with_its_club_and_comes_back() {
    let deal = Deal {
        space: Space::Shirt, sponsor: 100, division: 2, annual: Pence::new(10 * M), from: 2026, until: 2028,
        fall: 72, rise: 139, bonuses: vec![Bonus { goal: Goal::Place(6), amount: Pence::new(2 * M) }, Bonus { goal: Goal::Cup, amount: Pence::new(M) }],
    };
    let pays = |d: u8| deal.value_in(d).pence();
    assert_eq!([pays(1), pays(2), pays(3), pays(4)], [13_900_000 * 100, 10 * M, 7_200_000 * 100, 5_184_000 * 100]);
    // Sixth earns the bonus and seventh does not; the cup is on top; neither in a division
    // it was not signed in.
    let bonus = |d, place, cup| deal.bonus(d, place, cup).pence() / M;
    assert_eq!([bonus(2, Some(6), false), bonus(2, Some(7), false), bonus(2, Some(1), true), bonus(2, None, true)], [2, 0, 3, 1]);
    assert_eq!([bonus(1, Some(1), true), bonus(3, Some(1), true)], [0, 0]);
}

/// Each of a country's steps is the root of its two moves' ratio, so a club's following is
/// the same whichever division it is read in after a round trip, and a clause is all, three
/// quarters or half of the step.
#[test]
fn the_market_steps_down_as_the_pack_says() {
    let market = england();
    assert!((libm::exp(market.level(2)) - libm::sqrt(0.55 / 2.0)).abs() < 1e-12);
    assert!((libm::exp(market.level(3)) - libm::sqrt(0.55 / 2.0 * 0.75 / 1.5)).abs() < 1e-12);
    let money = Pence::new(10 * M);
    for division in 1..=3 {
        assert!((market.size(market.following(money, division), division) - 10.0).abs() < 1e-4);
    }
    // 0.5244^½ = 0.724, ^¾ = 0.616, ^1 = 0.524; up from the second division the inverses.
    let clauses: Vec<(u16, u16)> = [0.5, 0.75, 1.0].map(|keen| market.clauses(1, keen)).to_vec();
    assert_eq!(clauses, [(72, 100), (62, 100), (52, 100)]);
    assert_eq!(market.clauses(2, 1.0), (71, 191));
    // Below the last division nobody goes further.
    for pack in ["germany", "france", "spain", "italy", "turkey"] {
        let market = Market::new(&crate::synthetic_pack(pack).unwrap().turn, REFIT);
        assert_eq!(market.steps.len(), 3, "{pack}");
        assert!(market.steps.iter().all(|s| (-1.0..0.0).contains(s)), "{pack}: {:?}", market.steps);
        assert_eq!(market.clauses(4, 1.0).0, 100, "{pack}");
    }
}

/// Tottenham's shirt front was worth £49.3m a year and £29.8m after two seasons in 17th
/// place with a following for sixth. Sixth of twenty usually finishes at
/// 10.5 − 0.45 × 4.5 = 8.475, so that is 8.525 places of twenty below it, twice.
#[test]
fn two_poor_seasons_cost_what_they_cost_tottenham() {
    let market = england();
    let usual = client(5.0, 1, Some((6, 20)));
    let poor = Client { results: [gap(6, 17, 20); 2], ..usual };
    assert_eq!(poor.results, [-426_250; 2]);
    let ratio = market.price(&poor, Space::Shirt) / market.price(&usual, Space::Shirt);
    assert!((ratio - 29.8 / 49.3).abs() < 0.002, "{ratio}");
}

/// The Premier League's fronts add up to the £444m they really paid, and its three deals to
/// between a third and two thirds of the pack's commercial income at every club.
#[test]
fn the_premier_league_pays_what_it_pays() {
    let pack = crate::synthetic_pack("england").unwrap();
    let market = england();
    let mut fronts = 0.0;
    let mut kits = Vec::new();
    let clubs: Vec<_> = pack.clubs.iter().filter(|c| (101..=120).contains(&c.club)).collect();
    assert_eq!(clubs.len(), 20);
    for club in clubs {
        let income: i64 = club.run_rates.iter().filter(|f| super::super::turn::COMMERCIAL.contains(&f.account)).map(|f| f.amount.pence()).sum();
        let following = market.following(Pence::new(income), 1);
        let of = Client { division: 1, following, results: [0; 2], rank: None, cup: true };
        let paid = Space::ALL.map(|space| market.price(&of, space));
        fronts += paid[1];
        kits.push(paid[0]);
        assert!((0.3..0.66).contains(&(paid.iter().sum::<f64>() / (income as f64 / M as f64))), "{}: {paid:?}", club.code);
        assert!((paid[2] / paid[1] - SLEEVE).abs() < 1e-9);
    }
    assert!((fronts - 444.0).abs() < 444.0 * 0.03, "£{fronts:.0}m");
    // Kits run from £2.5m (Bournemouth, Sunderland) to £100m (Manchester City).
    let (least, most) = (kits.iter().copied().fold(f64::MAX, f64::min), kits.iter().copied().fold(0.0, f64::max));
    assert!((2.0..4.0).contains(&least) && (90.0..110.0).contains(&most), "{least} to {most}");
}

/// Whatever the seasons bring, the country's followings keep the opening's mean and spread:
/// a club's gain is the others' loss. So none ever gets further from the mean than the most
/// one value of n can with that spread, √(n − 1) of it.
#[test]
fn a_country_s_followings_keep_their_mean_and_their_spread() {
    let rng = WorldRng::new(3);
    let opening: Vec<i32> = (0..68).map(|k| 5_700_000 - 100_000 * k).collect();
    // An arithmetic run of n steps of d: mean in the middle, variance d²(n² − 1)/12.
    let (mean, sd) = (2_350_000.0, 100_000.0 * libm::sqrt((68.0 * 68.0 - 1.0) / 12.0));
    let mut now = opening.clone();
    for season in 0..200u64 {
        let earned: Vec<f64> = (0..68).map(|club| 67.0 * rng.stream(9, club, season, 1).unit(0)).collect();
        now = drift(&now, &earned, &opening);
        let of = now.iter().map(|&f| f64::from(f)).sum::<f64>() / 68.0;
        let about = libm::sqrt(now.iter().map(|&f| (f64::from(f) - of).powi(2)).sum::<f64>() / 68.0);
        assert!((of - mean).abs() < 1.0 && (about - sd).abs() < 1.0, "{of} and {about}");
        assert!(now.iter().all(|&f| (f64::from(f) - mean).abs() <= sd * libm::sqrt(67.0) + 2.0));
    }
    // Everybody in his own slot, nothing moves.
    let own: Vec<f64> = (0..68).map(f64::from).collect();
    assert_eq!(drift(&opening, &own, &opening), opening);
}

/// A club that finishes where one of its rank usually does earns its own slot, one place
/// better earns the next one up, and nobody earns a slot in another division. Whoever
/// finishes where, a table's gaps add up to nothing.
#[test]
fn a_season_is_read_against_the_usual_one() {
    // The middle of 23 is the 12th, and ten places above the middle of 21 is 4.5 above it.
    assert_eq!([usual_place(12, 23), usual_place(1, 21), usual_place(21, 21)], [12.0, 6.5, 15.5]);
    // First of 21 finishing third has done better than usual and stays first; finishing
    // tenth it earns the slot 3.5 places down.
    assert_eq!([earned_slot(1, 3, 21, 21, 0), earned_slot(1, 10, 21, 21, 0)], [0.0, 3.5]);
    assert_eq!([earned_slot(12, 12, 23, 23, 20), earned_slot(12, 11, 23, 23, 20)], [31.0, 30.0]);
    // Two groups of ten share twenty slots after the thirty above, two to a place.
    for (rank, place) in (1..=10).flat_map(|r| (1..=10).map(move |p| (r, p))) {
        let slot = earned_slot(rank, place, 10, 20, 30);
        assert!((30.0..=49.0).contains(&slot) && slot <= earned_slot(rank, place + 1, 10, 20, 30));
    }
    let rng = WorldRng::new(8);
    for season in 0..200u64 {
        let mut finish: Vec<usize> = (1..=20).collect();
        finish.sort_by_key(|&club| rng.draw(9, club as u64, season, 1, 0));
        let sum: i32 = finish.iter().enumerate().map(|(i, &rank)| gap(rank, i + 1, 20)).sum();
        assert!(sum.abs() <= 10, "{sum}");
    }
}

/// Of three bids spread by σ, one of them b higher from a sponsor who stays, the best is
/// worth E[e^max] on average, and a summer's market e^(τ²/2) more. Less the shade s that is
/// the market's price within 1%, so signing the
/// best deal every time takes a club no further than its following does; and the sponsor who
/// is there keeps the shirt P(it bids)·P(Z + b/σ > two others) of the time, which with the
/// usual terms makes the stays the league really has. In the top division half the clubs
/// sign for 4 seasons and half for 5/3, and the short ones sign more often: a deal there is
/// for 2/(1/4 + 3/5) = 2.353 on average.
#[test]
fn the_best_of_three_bids_averages_the_market() {
    let b = LOYALTY / BID;
    let wins = mean(|z| below(z + b).powi(2));
    let new = mean(|z| 3.0 * below(z).powi(2) * libm::exp(BID * z));
    let old = mean(|z| below(z + b).powi(2) * libm::exp(BID * (z + b)) + 2.0 * below(z) * below(z - b) * libm::exp(BID * z));
    let summer = libm::exp(SUMMER * SUMMER / 2.0 - SHADE);
    for (stays, term, real) in [(STAYS[0], 2.0 / (0.25 + 0.6), 5.2), (STAYS[1], 5.0 / 3.0, 2.7)] {
        let worth = (stays * old + (1.0 - stays) * new) * summer;
        assert!((worth - 1.0).abs() < 0.01, "{worth}");
        let years = term / (1.0 - stays * wins);
        assert!((years - real).abs() < 0.15, "{years} years against {real}");
    }

    // The offers themselves, over 20,000 clubs: the same two figures, by sampling.
    let market = england();
    let club = client(3.0, 2, Some((12, 24)));
    let price = market.price(&club, Space::Shirt);
    let current = guess(&market, &club, Space::Shirt, 2026);
    let (mut worth, mut stayed, mut seasons, n) = (0.0, 0, 0, 20_000);
    for k in 0..n {
        let offers = offers(&market, &club, Space::Shirt, 2027, Some(&current), stream(1, k));
        let taken = &offers[best(&offers)];
        worth += taken.worth.pence() as f64 / M as f64 / price / n as f64;
        stayed += usize::from(taken.staying);
        seasons += usize::from(taken.deal.seasons());
        assert_eq!(taken.staying, taken.deal.sponsor == current.sponsor);
    }
    let share = |x: usize| x as f64 / n as f64;
    // Four standard errors: 0.09/√n on the price, √(p(1−p)/n) on the share.
    assert!((worth - (STAYS[1] * old + (1.0 - STAYS[1]) * new) * summer).abs() < 0.0025, "{worth}");
    assert!((share(stayed) - STAYS[1] * wins).abs() < 0.0135, "{}", share(stayed));
    assert!((share(seasons) - 5.0 / 3.0).abs() < 0.02, "{}", share(seasons));
}

/// The three offers are a real choice: the long one pays less a season and the short one
/// more by 3% a year of difference, and the bonus offer is worth its bid if the assistant
/// counts four fifths of what it can expect, and more than that if the club makes its place
/// as often as it should.
#[test]
fn an_offer_trades_length_and_certainty_for_money() {
    let market = england();
    let rough = |a: Pence, b: f64| (a.pence() as f64 / b - 1.0).abs() < 0.011;
    for k in 0..500 {
        for (space, club) in Space::ALL.into_iter().flat_map(|s| [(s, client(4.5, 1, Some((4, 20)))), (s, client(2.0, 3, None))]) {
            let offers = offers(&market, &club, space, 2030, None, stream(2, k));
            let usual = f64::from(offers[2].deal.seasons());
            assert_eq!(offers.iter().map(|o| o.shape).collect::<Vec<_>>(), [Shape::Long, Shape::Short, Shape::Bonus]);
            assert!(offers[0].deal.seasons() > offers[2].deal.seasons() && offers[1].deal.seasons() <= offers[2].deal.seasons());
            for offer in &offers {
                let (deal, worth) = (&offer.deal, offer.worth.pence() as f64);
                deal.check().unwrap();
                assert_eq!((deal.from, deal.space, deal.division), (2030, space, club.division));
                if offer.shape != Shape::Bonus {
                    assert!(deal.bonuses.is_empty());
                    assert!(rough(deal.annual, worth * (1.0 - 0.03 * (f64::from(deal.seasons()) - usual))));
                } else if club.rank.is_some() {
                    // 1 − 0.8 × (0.4 × 0.35 + 0.1 × 0.1) = 0.88, and 0.4 and 0.1 of the bid on top.
                    assert!(rough(deal.annual, worth * 0.88));
                    assert!(rough(deal.bonuses[0].amount, worth * 0.4) && rough(deal.bonuses[1].amount, worth * 0.1));
                    // Fourth by following usually finishes 10.5 − 0.45 × 6.5 = 7.575th, and
                    // 7.575 − 0.385 × 0.26 × 20 − ½ = 5.07.
                    assert_eq!(deal.bonuses.iter().map(|b| b.goal).collect::<Vec<_>>(), [Goal::Place(5), Goal::Cup]);
                } else {
                    // The pool has no table to finish in.
                    assert!(deal.bonuses.is_empty() && deal.annual == offer.worth);
                }
            }
            let mut names: Vec<u32> = offers.iter().map(|o| o.deal.sponsor).collect();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), 3);
        }
    }
}

/// An offer signed by a club that has just gone down starts at the market's money there.
#[test]
fn an_offer_follows_the_club_to_its_new_division() {
    let market = england();
    let offers = offers(&market, &client(4.0, 1, Some((18, 20))), Space::Shirt, 2027, None, stream(4, 4));
    for offer in &offers {
        assert_eq!(start(&market, offer, 1), offer.deal);
        let down = start(&market, offer, 2);
        let fixed = if offer.shape == Shape::Bonus { offer.worth } else { offer.deal.annual };
        assert!((down.annual.pence() as f64 / fixed.pence() as f64 - 0.5244).abs() < 0.006);
        assert!(down.bonuses.is_empty() && down.division == 2 && down.seasons() == offer.deal.seasons());
    }
}

/// At the opening each deal is under way, and the three take at most nine tenths of what
/// they are carved out of.
#[test]
fn opening_deals_fit_the_pack() {
    let market = england();
    for k in 0..2_000 {
        let club = client(1.0 + (k % 48) as f64 / 10.0, 1 + (k % 3) as u8, None);
        let commercial = market.size(club.following, club.division) * M as f64;
        let income = Pence::new((commercial * 0.65) as i64);
        let deals = opening(&market, &club, 2026, income, |space| WorldRng::new(k).stream(9, 1, 2, space as u16));
        let all: i64 = deals.iter().map(|d| d.annual.pence()).sum();
        assert!(all as f64 <= income.pence() as f64 * MOST * 1.005 + 300.0);
        let s = Sponsors { division: club.division, deals, following: club.following, results: [0; 2] };
        s.check(2026, |_| income).unwrap();
        assert!(s.check(2026, |_| Pence::new(1)).is_err());
    }
}

/// No two spaces draw on the same companies, no two ids share a name, and nothing sounds like
/// a bookmaker.
#[test]
fn every_sponsor_has_a_name_of_its_own() {
    let mut names = std::collections::BTreeSet::new();
    let mut ids = 0;
    for space in Space::ALL {
        for id in pool(space) {
            ids += 1;
            assert!(names.insert(sponsor_name(id)), "{}", sponsor_name(id));
        }
    }
    assert_eq!(ids, 12 + 480);
    assert!(names.iter().all(|n| !["bet", "casino", "gaming", "odds"].iter().any(|w| n.to_lowercase().contains(w))));
}

/// Three significant figures: £12.3m for 12.345 and £4,570 for 4,567.
#[test]
fn money_is_quoted_in_round_figures() {
    assert_eq!(quoted(12.345), Pence::new(1_230_000_000));
    assert_eq!(quoted(0.004567), Pence::new(457_000));
}
