//! The opening packs of Italy and Turkey against what their leagues published
//! (planning/rules/italy.md and turkey.md).

use crate::finance::pack::Pack;
use crate::finance::turn::MATCHDAY;

const COMMERCIAL: [u16; 4] = [4300, 4310, 4320, 4340];

/// A division's sum over some accounts, in € at the pack's 0.86.
fn euros(pack: &Pack, division: &str, accounts: &[u16]) -> f64 {
    let fields = pack.clubs.iter().filter(|c| c.archetype == division).flat_map(|c| &c.run_rates);
    fields.filter(|f| accounts.contains(&f.account)).map(|f| f.amount.pence() as f64).sum::<f64>() / 0.86e8
}

/// Each club's year of income, the smallest first.
fn incomes(pack: &Pack, division: &str) -> Vec<f64> {
    let year = |c: &crate::finance::pack::ClubOpening| {
        c.run_rates.iter().filter(|f| f.account < 5000).map(|f| f.amount.pence() as f64).sum::<f64>() / 0.86e8
    };
    let mut all: Vec<f64> = pack.clubs.iter().filter(|c| c.archetype == division).map(year).collect();
    all.sort_by(f64::total_cmp);
    all
}

/// Each club opens on its division's league money and one rung of its ladder, to the penny:
/// the season turn hands the same rungs out again.
fn rungs_match(pack: &Pack, divisions: [&str; 4]) {
    for (money, name) in pack.turn.divisions.iter().zip(divisions) {
        let rates = pack.clubs.iter().filter(|c| c.archetype == name).flat_map(|c| &c.run_rates);
        let mut paid: Vec<_> = rates.filter(|f| f.account == 4100).map(|f| f.amount).collect();
        paid.sort_unstable_by(|a, b| b.cmp(a));
        // A club with no league money may leave the line out.
        paid.resize(pack.clubs.iter().filter(|c| c.archetype == name).count(), crate::finance::money::Pence::ZERO);
        let due: Vec<_> = (0..paid.len()).map(|rank| pack.turn.league_money(money.division, rank).unwrap()).collect();
        assert_eq!(paid, due, "{name}");
    }
}

/// Serie A's figures are UEFA's for 2024 and the 2025/26 television key, Serie B's and C's
/// the averages of the FIGC's report. A figure is rounded to £1,000 and an average to
/// €0.1m, so a division of 20 may be out by a million.
#[test]
fn the_italian_pack_adds_up_to_its_leagues_published_totals() {
    let pack = super::synthetic_pack(crate::ITALY).unwrap();
    pack.check().unwrap();
    assert_eq!(pack.clubs.len(), 136);
    rungs_match(&pack, ["serie-a", "serie-b", "serie-c", "serie-d"]);
    let near = |got: f64, published: f64, within: f64| assert!((got - published).abs() < within, "{got} for {published}");
    near(euros(&pack, "serie-a", &MATCHDAY), 442.0, 1.0);
    // Sponsors and shops 857, and 160 of other income.
    near(euros(&pack, "serie-a", &COMMERCIAL), 857.0 + 160.0, 1.0);
    // The domestic pot, 887 with half of it shared equally, and UEFA's 348.
    near(euros(&pack, "serie-a", &[4100]), 887.0 + 348.0, 0.05);
    // The average club had 146 and the median one 71.
    let clubs = incomes(&pack, "serie-a");
    let median = (clubs[9] + clubs[10]) / 2.0;
    near(clubs.iter().sum::<f64>() / 20.0 / median, 146.0 / 71.0, 0.01);
    // Serie B: 2.46 of television, a gate of 2 and 3.258 of solidarity a club, and what
    // Verona, Cremonese and Pisa keep of their relegation money, nine tenths of 45.
    near(euros(&pack, "serie-b", &[4100]), 20.0 * 2.46, 0.05);
    near(euros(&pack, "serie-b", &MATCHDAY), 20.0 * 2.0, 1.0);
    near(euros(&pack, "serie-b", &[4120]), 20.0 * 3.258 + 0.9 * (25.0 + 10.0 + 10.0), 0.05);
    // A club's year without player sales: 24.2 of production less 3.4.
    near(incomes(&pack, "serie-b").iter().sum::<f64>() / 20.0, 24.2 - 3.4, 1.0);
    // Serie C: 3.6 a club, 0.4525 of it solidarity.
    let third = incomes(&pack, "serie-c");
    near(third.iter().sum::<f64>() / third.len() as f64, 3.6, 0.05);
    near(euros(&pack, "serie-c", &[4120]) / third.len() as f64, 0.4525, 0.001);
}

/// The Süper Lig's figures are UEFA's for 2024, shared by about 19 clubs (877 over an average
/// of 46), and the league's own distribution for 2026/27 at TL 53.4042 a euro. Clubs' lines
/// are rounded to £1,000, so eighteen clubs' four may be out by 18 × 4 × £500, €0.05m.
#[test]
fn the_turkish_pack_adds_up_to_its_leagues_published_totals() {
    let pack = super::synthetic_pack(crate::TURKEY).unwrap();
    pack.check().unwrap();
    assert_eq!(pack.clubs.len(), 97);
    rungs_match(&pack, ["super-lig", "1-lig", "2-lig", "3-lig"]);
    let near = |got: f64, published: f64, within: f64| assert!((got - published).abs() < within, "{got} for {published}");
    near(euros(&pack, "super-lig", &MATCHDAY), 147.0 * 18.0 / 19.0, 0.05);
    // Sponsors and shops 509, and 76 of other income: 141 less UEFA's 65.
    near(euros(&pack, "super-lig", &COMMERCIAL), (509.0 + 141.0 - 65.0) * 18.0 / 19.0, 0.05);
    // 174.5m lira a club and 9.8m a win over 306 games, and UEFA's money.
    let lira = 53.4042;
    near(euros(&pack, "super-lig", &[4100]), (18.0 * 174.5 + 306.0 * 9.8) / lira + 65.0, 0.05);
    let clubs = incomes(&pack, "super-lig");
    near(clubs.iter().sum::<f64>() / 18.0 / ((clubs[8] + clubs[9]) / 2.0), 46.0 / 22.0, 0.01);
    // A win and a defeat are 9.8m lira apart, and the six prizes are 6% of the pot of 6.5bn.
    let local = pack.turn.divisions[0].local.as_ref().unwrap();
    let in_lira = |pence: i64| pence as f64 / 0.86e8 * lira;
    near(2.0 * in_lira(local.swing.unwrap().pence()), 9.8, 0.1);
    near(local.prizes.iter().map(|p| in_lira(p.pence())).sum::<f64>(), 0.06 * 6_544.0, 1.0);
    // The clubs owe 275 more than they own on 877 of income, as the pack must say why.
    let (mut equity, mut income) = (0, 0);
    for club in pack.clubs.iter().filter(|c| c.archetype == "super-lig") {
        equity += club.totals.equity.pence();
        income += club.run_rates.iter().filter(|f| f.account < 5000).map(|f| f.amount.pence()).sum::<i64>();
    }
    near(equity as f64 / income as f64, -275.0 / 877.0, 0.005);
    assert!(pack.deficits.as_deref().is_some_and(|why| why.contains("UEFA")));
    // Last season's Süper Lig had 18 clubs, 15 of them still there; 13 of the 1. Lig's stayed.
    let placed = |division: &str, places: std::ops::RangeInclusive<u16>| {
        pack.clubs.iter().filter(|c| c.archetype == division && pack.turn.placed.get(&c.club).is_some_and(|p| places.contains(p))).count()
    };
    assert_eq!((placed("super-lig", 1..=18), placed("1-lig", 1..=18), placed("super-lig", 19..=21)), (15, 3, 3));
    assert_eq!((placed("1-lig", 22..=34), placed("1-lig", 39..=42)), (13, 4));
}
