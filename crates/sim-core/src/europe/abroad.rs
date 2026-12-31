//! Clubs that are not in the world: how good each is, how that moves, how its league ends,
//! and the quick result of a match between two of them.
//!
//! **One scale.** A level is in goals a game: two clubs a goal apart differ by about a goal
//! in expected goal difference on a neutral ground. The packs' strengths are the same unit,
//! measured from the average side of a country's top division, so a country's `offset` is all
//! that turns one into the other: level = offset + strength. That is what lets a guest be
//! made up for the engine at `strength_in(level, our country)` and meet our clubs as strong
//! as the quick result has it. `diag_engine_against_quick` measures how well the two agree.
//!
//! **A level from coefficients.** Fitted on the 1,813 matches of 2024 to 2026 (league phases,
//! knockouts and qualifying) by maximum likelihood, with an effect for each club and season;
//! the 708 of 2026/27 were kept out (`planning/m8-europe-plan.md` has both). With s the
//! level over `SLOPE`, d = s_h - s_a and r = √(1 + d²), the expected goals are
//!
//! ```text
//! home:  exp(BASE + HOME + OPEN (s_h + s_a)) (r + d)
//! away:  exp(BASE        + OPEN (s_h + s_a)) (r - d)
//! ```
//!
//! which is the usual exp(±d) with asinh(d) for d. The two are the same for clubs near each
//! other; far apart, exp(d) runs away and real results do not: in the 101 matches of 2024 to
//! 2026 more than two levels apart, and in the engine, the difference goes on in a straight
//! line, as a level that is worth a goal says it should. The sum is there because strong
//! sides meeting each other score more than two weak ones do. Draws come out an eighth too common from two independent Poissons, so that share
//! of them is drawn again.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use super::coefficients::{Ledger, floor};
use super::{Association, Played, clubs_of};
use crate::TeamId;
use crate::fmath::{exp, log};
use crate::rng::{Stream, WorldRng};

/// Results, form and leagues abroad (random-number ids; no other subsystem uses 0x0830).
const ABROAD: u16 = 0x0830;
const FORM: u16 = 1;
const LEAGUE: u16 = 2;
const CUP: u16 = 3;

/// *Fitted* (standard errors 0.022, 0.028, 0.020 and 0.027).
const BASE: f64 = 0.126;
const HOME: f64 = 0.342;
const CLUB: f64 = 0.122;
const COUNTRY: f64 = 0.317;
/// *Fitted*, on a grid; the likelihood is flat from 0.08 to 0.18.
const OPEN: f64 = 0.12;
/// The logs of a middling club's and association's figures in points, so that a level of
/// nought is a middling entrant. They move the scale's zero and nothing else.
const CLUB_CENTRE: f64 = 3.2;
const COUNTRY_CENTRE: f64 = 3.6;
/// Goals in a usual match, which makes a level worth a goal there: the derivative of
/// λ_h − λ_a by s_h − s_a is λ_h + λ_a.
const SLOPE: f64 = 2.9;
/// *Fitted*: the share of draws drawn again (flat from 0.05 to 0.2).
const FEWER_DRAWS: f64 = 0.12;
/// *Fitted*: how far a club-season strays from what its coefficients say, in goals.
const SPREAD: f64 = 0.41;
/// The part of that a club carries into the next season: measured on the packs' strengths,
/// 0.80 in England and 0.78 to 0.88 elsewhere; the European results agree (their likelihood
/// is flat from 0.8 to 0.97 and five below at nought).
const CARRY: f64 = 0.8;
/// A year's fresh part, so that the spread stays what it is: SPREAD √(1 − CARRY²).
const FRESH: f64 = SPREAD * 0.6;
/// How much of a club's level comes from its coefficients where its strength at home is known
/// too. *Prior*: half and half, chosen before the 2026/27 matches were looked at.
const FROM_COEFFICIENT: f64 = 0.5;
/// What the usual place at home is worth outside the six countries, in goals a step, and what
/// a season adds. *Fitted* to how often a champion repeats: 37% a year later and 38% two
/// years later in 47 associations.
const STANDING: f64 = 0.35;
const SEASON_NOISE: f64 = 0.5;
/// *Prior*: a cup is more open than a league.
const CUP_NOISE: f64 = 1.0;
/// Yellow cards a side: *prior*, about what the Champions League has.
const CARDS: f64 = 2.0;

/// A level from a club's and its association's five-year figures, in thousandths.
pub fn level_from(club_five: i64, association_five: i64) -> f64 {
    let ln = |milli: i64| log(milli.max(1) as f64 / 1_000.0);
    SLOPE * (CLUB * (ln(club_five) - CLUB_CENTRE) + COUNTRY * (ln(association_five) - COUNTRY_CENTRE))
}

/// Where the average side of the country's top division stands. Known for the six countries
/// only: the mean of (level from coefficients − strength) over their entrants of 2026/27 (the
/// clubs that have both).
pub fn offset(country: Association) -> Option<f64> {
    anchors().offsets.get(&country).copied()
}

/// What a club is worth in a country's own unit, for a guest to be made up there.
pub fn strength_in(level: f64, country: Association) -> Option<f64> {
    offset(country).map(|o| level - o)
}

struct Anchors {
    offsets: BTreeMap<Association, f64>,
    levels: BTreeMap<TeamId, f64>,
}

/// Every club's usual level. It stays where 2026 had it: were it to follow the coefficients a
/// career gives, a lucky club would become a good one, and a good one better still.
fn anchors() -> &'static Anchors {
    static ANCHORS: OnceLock<Anchors> = OnceLock::new();
    ANCHORS.get_or_init(|| {
        let ledger = Ledger::opening();
        let coefficient = |c: &super::KnownClub| {
            let five = ledger.association_five(c.association, super::OPENING);
            level_from(ledger.club_five(c.id, c.association, super::OPENING).max(floor(five)), five)
        };
        let entered = super::data::entrants();
        let (mut offsets, mut levels) = (BTreeMap::new(), BTreeMap::new());
        for country in super::associations() {
            let gaps: Vec<f64> = clubs_of(country)
                .filter(|c| entered.contains_key(&c.id))
                .filter_map(|c| Some(coefficient(c) - c.strength?))
                .collect();
            let offset = (!gaps.is_empty()).then(|| gaps.iter().sum::<f64>() / gaps.len() as f64);
            if let Some(offset) = offset {
                offsets.insert(country, offset);
            }
            for c in clubs_of(country) {
                let own = coefficient(c);
                let level = match (offset, c.strength) {
                    (Some(o), Some(s)) => FROM_COEFFICIENT * own + (1.0 - FROM_COEFFICIENT) * (o + s),
                    _ => own,
                };
                levels.insert(c.id, level);
            }
        }
        Anchors { offsets, levels }
    })
}

/// How far a club is above its usual level in the season that begins in `year`. The first
/// is drawn from the law it keeps, so no season is special.
pub(crate) fn form(rng: &WorldRng, club: TeamId, year: i32) -> f64 {
    let z = |y: i32| normal(rng.stream(ABROAD, club.0, y as u64, FORM), 0);
    let mut form = SPREAD * z(super::OPENING);
    for y in super::OPENING + 1..=year {
        form = CARRY * form + FRESH * z(y);
    }
    form
}

/// A foreign club's level in a season.
pub(crate) fn level(rng: &WorldRng, id: TeamId, year: i32) -> f64 {
    anchors().levels.get(&id).copied().unwrap_or(0.0) + form(rng, id, year)
}

/// How a league and its cup ended.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Domestic {
    /// From the champion down; as many as could enter are enough.
    pub league: Vec<TeamId>,
    pub cup: Option<TeamId>,
    /// England's second cup, whose winner has a place too.
    pub league_cup: Option<TeamId>,
}

/// Another association's season that began in `year`, drawn. Its clubs are those that entered
/// Europe in 2024 to 2027, and in the six countries the top division of 2026/27: nobody is
/// promoted abroad.
pub(crate) fn domestic(rng: &WorldRng, association: Association, year: i32) -> Domestic {
    let six = offset(association).is_some();
    let rated: Vec<(TeamId, f64)> = clubs_of(association)
        .filter(|c| !six || c.strength.is_some())
        .map(|c| (c.id, c.strength.or(c.standing.map(|s| STANDING * s)).unwrap_or(0.0) + form(rng, c.id, year)))
        .collect();
    let order = |kind: u16, noise: f64| {
        let mut rows: Vec<(f64, TeamId)> = rated
            .iter()
            .map(|&(id, r)| (r + noise * normal(rng.stream(ABROAD, id.0, year as u64, kind), 0), id))
            .collect();
        rows.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        rows.into_iter().map(|r| r.1).collect::<Vec<_>>()
    };
    let cup = order(CUP, CUP_NOISE);
    Domestic {
        league: order(LEAGUE, SEASON_NOISE),
        cup: cup.first().copied(),
        league_cup: (association.name() == "England").then(|| order(CUP + 1, CUP_NOISE)[0]),
    }
}

/// The goals two sides at these levels are expected to score, the first at home unless the
/// ground is neutral. Before draws are thinned, which moves neither by more than 0.04.
pub fn expected_goals(home: f64, away: f64, neutral: bool) -> [f64; 2] {
    let (h, a) = (home / SLOPE, away / SLOPE);
    let both = BASE + OPEN * (h + a);
    let (gap, root) = (h - a, (1.0 + (h - a) * (h - a)).sqrt());
    [exp(both + if neutral { 0.0 } else { HOME }) * (root + gap), exp(both) * (root - gap)]
}

/// Ninety minutes between two clubs abroad.
pub(crate) fn quick(stream: Stream, levels: [f64; 2], neutral: bool) -> Played {
    let mean = expected_goals(levels[0], levels[1], neutral);
    let cards = [0, 1].map(|i| poisson(CARDS, stream.unit(i)));
    let mut at = 2;
    let goals = loop {
        let goals = [poisson(mean[0], stream.unit(at)), poisson(mean[1], stream.unit(at + 1))];
        if goals[0] != goals[1] || stream.unit(at + 2) >= FEWER_DRAWS {
            break goals;
        }
        at += 3;
    };
    Played { goals, cards, ..Played::default() }
}

/// Extra time and, if it must be, the shoot-out, for a match that needs a winner. `ahead` is
/// how far the home side of this match leads over everything before it.
pub(crate) fn settle(stream: Stream, levels: [f64; 2], neutral: bool, ahead: i32, mut played: Played) -> Played {
    // Far from the ninety minutes' draws, whose loop has no fixed length.
    const FIRST: u32 = 1 << 20;
    let level = |p: &Played| ahead + i32::from(p.goals[0]) == i32::from(p.goals[1]);
    if level(&played) {
        played.extra = true;
        let mean = expected_goals(levels[0], levels[1], neutral);
        for (i, m) in mean.into_iter().enumerate() {
            // A third of a match.
            played.goals[i] += poisson(m / 3.0, stream.unit(FIRST + i as u32));
        }
        if level(&played) {
            // *Prior*: a coin.
            played.shootout = Some(stream.below(FIRST + 2, 2) as u8);
        }
    }
    played
}

/// The stream of one match abroad.
pub(crate) fn match_stream(rng: &WorldRng, year: i32, competition: super::Competition, round: super::Round, home: TeamId, away: TeamId) -> Stream {
    let kind = 0x100 + 16 * competition as u16 + round as u16;
    rng.stream(ABROAD, home.0 << 32 | away.0, year as u64, kind)
}

/// The number of a Poisson law with this mean at `unit`.
fn poisson(mean: f64, unit: f64) -> u8 {
    let mut p = exp(-mean);
    let (mut sum, mut k) = (p, 0_u8);
    while unit >= sum && k < 25 {
        k += 1;
        p *= mean / f64::from(k);
        sum += p;
    }
    k
}

/// A standard normal draw (Box and Muller) from ordinals `at` and `at + 1`.
pub(super) fn normal(stream: Stream, at: u32) -> f64 {
    let radius = libm::sqrt(-2.0 * log(1.0 - stream.unit(at)));
    radius * libm::cos(std::f64::consts::TAU * stream.unit(at + 1))
}

#[cfg(test)]
mod tests {
    use super::super::facts::facts;
    use super::*;

    /// P(a, b) of the law `quick` draws from: two Poissons, the draws cut and all of it
    /// scaled back to one.
    fn law(levels: [f64; 2], neutral: bool) -> Vec<Vec<f64>> {
        let mean = expected_goals(levels[0], levels[1], neutral);
        let pmf = |m: f64| (0..25).scan((-m).exp(), move |p, k| {
            let now = *p;
            *p *= m / f64::from(k + 1);
            Some(now)
        }).collect::<Vec<f64>>();
        let (h, a) = (pmf(mean[0]), pmf(mean[1]));
        let level: f64 = h.iter().zip(&a).map(|(x, y)| x * y).sum();
        let whole = 1.0 - FEWER_DRAWS * level;
        (0..25).map(|i| (0..25).map(|j| h[i] * a[j] * if i == j { 1.0 - FEWER_DRAWS } else { 1.0 } / whole).collect()).collect()
    }

    /// Home wins, draws, away wins.
    fn outcomes(levels: [f64; 2]) -> [f64; 3] {
        let mut out = [0.0; 3];
        for (i, row) in law(levels, false).iter().enumerate() {
            for (j, p) in row.iter().enumerate() {
                out[if i > j { 0 } else if i == j { 1 } else { 2 }] += p;
            }
        }
        out
    }

    /// The sampler follows its law: over 40,000 matches each share lies within five standard
    /// errors, √(p(1−p)/n) ≤ 0.0025, and the mean goals within five of √(λ/n).
    #[test]
    fn the_quick_result_follows_its_law() {
        let rng = WorldRng::new(3);
        let n = 40_000;
        for (k, levels) in [[0.0, 0.0], [1.5, -1.0], [-2.0, 1.0]].into_iter().enumerate() {
            let (mut share, mut goals) = ([0.0; 3], [0.0; 2]);
            for i in 0..n {
                let [h, a] = quick(rng.stream(ABROAD, i, k as u64, 99), levels, false).goals;
                share[if h > a { 0 } else if h == a { 1 } else { 2 }] += 1.0 / n as f64;
                goals = [goals[0] + f64::from(h) / n as f64, goals[1] + f64::from(a) / n as f64];
            }
            for (s, p) in share.iter().zip(outcomes(levels)) {
                assert!((s - p).abs() < 5.0 * (p * (1.0 - p) / n as f64).sqrt(), "{s} {p}");
            }
            let law = law(levels, false);
            let mean = |side: usize| -> f64 {
                law.iter().enumerate().flat_map(|(i, r)| r.iter().enumerate().map(move |(j, p)| p * [i, j][side] as f64)).sum()
            };
            for side in 0..2 {
                assert!((goals[side] - mean(side)).abs() < 5.0 * (mean(side) / n as f64).sqrt());
                let off = mean(side) - expected_goals(levels[0], levels[1], false)[side];
                assert!(off.abs() < 0.04, "{off}");
            }
        }
    }

    /// What a level is worth, at any gap. Between levels d apart about nought the expected
    /// difference on neutral ground is 2 e^BASE d / SLOPE, 0.782 d: the goals such a match
    /// has, 2.27, over the 2.9 of a usual one. Averaged over home and away between two
    /// entrants d apart about a level of one, it is (e^0.551 + e^0.209) d / 2.9 = 2.967 d / 2.9
    /// = 1.023 d.
    #[test]
    fn a_level_is_worth_a_goal() {
        let gap = |up: f64, down: f64, neutral: bool| {
            let [h, a] = expected_goals(up, down, neutral);
            assert!(h > 0.0 && a > 0.0);
            h - a
        };
        for d in [0.25, 0.5, 1.0, 2.0, 4.0, 6.0_f64] {
            assert!((gap(d / 2.0, -d / 2.0, true) - 2.0 * BASE.exp() * d / SLOPE).abs() < 1e-12);
            let (up, down) = (1.0 + d / 2.0, 1.0 - d / 2.0);
            let worth = (gap(up, down, false) - gap(down, up, false)) / 2.0;
            assert!((worth - 1.023 * d).abs() < 0.001 * d, "{worth}");
        }
    }

    /// Against the 324 league-phase results of 2026/27, which the fit never saw: a better
    /// likelihood of win, draw and defeat than the rule in rules/uefa.md had, and the goal
    /// difference within three standard errors. One match's differs by about √(1.8 + 1.4) from
    /// what is expected and the season's form adds 0.41 √2 to that; √((3.2 + 0.34) / 324) is
    /// 0.105.
    #[test]
    fn unseen_matches_are_better_foretold_than_by_the_old_rule() {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../../../../data/uefa/league-phase-2026-27.json")).unwrap();
        let ledger = Ledger::opening();
        let (mut new, mut old, mut off, mut n) = (0.0, 0.0, 0.0, 0);
        for m in ["ucl", "uel", "uecl"].iter().flat_map(|c| file[c]["matches"].as_array().unwrap()) {
            let Some(goals) = m[5].as_array() else { continue };
            let [g, h] = [0, 1].map(|i| goals[i].as_i64().unwrap());
            let ids = [3, 4].map(|i| facts().names[m[i].as_str().unwrap()]);
            let levels = ids.map(|id| anchors().levels[&id]);
            let which = if g > h { 0 } else if g == h { 1 } else { 2 };
            new -= outcomes(levels)[which].ln();
            let x = ids.map(|id| (ledger.club_five(id, facts().country[&id], 2026) as f64).ln());
            let mean = [(0.178 + 0.344 + 0.201 * (x[0] - x[1])).exp(), (0.178 - 0.201 * (x[0] - x[1])).exp()];
            let pmf = |m: f64, k: i32| (-m).exp() * m.powi(k) / (1..=k).map(f64::from).product::<f64>();
            let p: f64 = (0..20).flat_map(|a| (0..20).map(move |b| (a, b)))
                .filter(|&(a, b)| if a > b { 0 } else if a == b { 1 } else { 2 } == which)
                .map(|(a, b)| pmf(mean[0], a) * pmf(mean[1], b)).sum();
            old -= p.ln();
            let mean = expected_goals(levels[0], levels[1], false);
            off += (g - h) as f64 - (mean[0] - mean[1]);
            n += 1;
        }
        let n = f64::from(n);
        assert_eq!(n, 324.0);
        println!("log-loss a match: {:.4}, the old rule {:.4}; goal difference off by {:.3}", new / n, old / n, off / n);
        assert!(new < old);
        assert!((off / n).abs() < 3.0 * 0.105);
    }

    /// Extra time is a third of a match: of the 123 qualifying ties of 2024 to 2027 that went
    /// there 58 (47%, give or take 4.5) were still level. For sides level overall the model
    /// gives Σ P(k)², with the means over three.
    #[test]
    fn extra_time_leaves_as_many_level_as_it_did() {
        let level: f64 = {
            let [h, a] = expected_goals(0.0, 0.0, false).map(|m| m / 3.0);
            let pmf = |m: f64, k: i32| (-m).exp() * m.powi(k) / (1..=k).map(f64::from).product::<f64>();
            (0..15).map(|k| pmf(h, k) * pmf(a, k)).sum()
        };
        assert!((level - 58.0 / 123.0).abs() < 2.0 * 0.045, "{level}");
        // And the sampler gives a winner every time, with extra time only when level.
        let rng = WorldRng::new(5);
        let (mut extra, mut shootouts) = (0, 0);
        for i in 0..20_000 {
            let stream = rng.stream(ABROAD, i, 0, 98);
            let first = quick(rng.stream(ABROAD, i, 1, 98), [0.0, 0.0], false);
            let ahead = i32::from(first.goals[1]) - i32::from(first.goals[0]);
            let ninety = quick(stream, [0.0, 0.0], false);
            let done = settle(stream, [0.0, 0.0], false, ahead, ninety);
            let sum = |p: &Played| ahead + i32::from(p.goals[0]) - i32::from(p.goals[1]);
            assert_eq!(done.extra, sum(&ninety) == 0);
            assert_eq!(done.shootout.is_some(), sum(&done) == 0);
            extra += u32::from(done.extra);
            shootouts += u32::from(done.shootout.is_some());
        }
        let share = f64::from(shootouts) / f64::from(extra);
        assert!((share - level).abs() < 5.0 * (0.25 / f64::from(extra)).sqrt(), "{share} {level}");
    }

    /// Form keeps its spread. If Var x = σ² then Var(ρx + σ√(1−ρ²) z) = ρ²σ² + (1 − ρ²)σ² =
    /// σ², so fifty years on it is as wide as at the start, and two years k apart correlate at
    /// ρ^k. Over 294 clubs and 20 worlds, n = 5,880 a season: the standard error of a variance
    /// is σ²√(2/n) = 0.018 σ², and of a correlation at most 1/√n = 0.013.
    #[test]
    fn form_neither_grows_nor_fades_in_fifty_years() {
        assert!((FRESH.powi(2) - SPREAD.powi(2) * (1.0 - CARRY.powi(2))).abs() < 1e-12);
        let years = [2026, 2027, 2030, 2051, 2076];
        let clubs: Vec<TeamId> = (8_001..8_295).map(TeamId).collect();
        let mut seen: Vec<Vec<f64>> = vec![Vec::new(); years.len()];
        for seed in 0..20 {
            let rng = WorldRng::new(seed);
            for &club in &clubs {
                for (at, &year) in years.iter().enumerate() {
                    seen[at].push(form(&rng, club, year));
                }
            }
        }
        let n = seen[0].len() as f64;
        for values in &seen {
            let mean = values.iter().sum::<f64>() / n;
            let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
            assert!(mean.abs() < 5.0 * SPREAD / n.sqrt());
            assert!((var / SPREAD.powi(2) - 1.0).abs() < 5.0 * 0.0185, "{var}");
        }
        let correlation = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>() / n / SPREAD.powi(2);
        for (a, b, gap) in [(0, 1, 1), (0, 2, 4), (0, 4, 50)] {
            let r = correlation(&seen[a], &seen[b]);
            assert!((r - CARRY.powi(gap)).abs() < 5.0 * 0.02, "{gap} years: {r}");
        }
    }

    /// Champions abroad repeat about as often as they do: 37.2% of 94 the year after (a
    /// standard error of 5 points), against 47 associations over ten years in five worlds.
    #[test]
    fn champions_abroad_repeat_as_often_as_real_ones() {
        let (mut same, mut all) = (0.0, 0.0);
        for seed in 0..5 {
            let rng = WorldRng::new(seed);
            for a in super::super::associations().filter(|&a| offset(a).is_none() && a != Association::russia() && a != Association::liechtenstein()) {
                let first: Vec<TeamId> = (2026..2036).map(|y| domestic(&rng, a, y).league[0]).collect();
                same += first.windows(2).filter(|w| w[0] == w[1]).count() as f64;
                all += 9.0;
            }
        }
        let share: f64 = same / all;
        assert!((share - 0.372).abs() < 2.0 * 0.05, "{share}");
    }

    /// The six offsets, worked out apart in Python from the same files, and that a strength
    /// survives the way there and back.
    #[test]
    fn offsets_put_the_six_leagues_on_one_scale() {
        for (name, o) in [("England", 1.059), ("Spain", 0.774), ("Italy", 0.658), ("Germany", 0.536), ("France", 0.571), ("Turkey", -0.393)] {
            let country = Association::named(name).unwrap();
            let ours = offset(country).unwrap();
            assert!((ours - o).abs() < 0.001, "{name} {ours}");
            assert!((strength_in(ours + 0.7, country).unwrap() - 0.7).abs() < 1e-12);
        }
        assert_eq!(offset(Association::named("Portugal").unwrap()), None);
        // Levels from coefficients: Bayern 1.49, Benfica 1.10, KuPS −1.08, Petrovac −2.61.
        let ledger = Ledger::opening();
        for (name, level) in [("Bayern Munich", 1.49), ("Benfica", 1.10), ("KuPS", -1.08), ("Petrovac", -2.61)] {
            let id = facts().names[name];
            let country = facts().country[&id];
            let from = level_from(ledger.club_five(id, country, 2026), ledger.association_five(country, 2026));
            assert!((from - level).abs() < 0.006, "{name} {from}");
        }
    }

    /// The strengths in pools.json are those of the packs the career plays with.
    #[test]
    fn strengths_are_the_packs_own() {
        let read = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        for (country, pack) in [
            ("Spain", include_str!("../../../../data/leagues/la-liga.json")),
            ("Italy", include_str!("../../../../data/leagues/serie-a.json")),
            ("Germany", include_str!("../../../../data/leagues/bundesliga.json")),
            ("France", include_str!("../../../../data/leagues/ligue-1.json")),
            ("Turkey", include_str!("../../../../data/leagues/super-lig.json")),
        ] {
            let pack = read(pack);
            let mut n = 0;
            for c in clubs_of(Association::named(country).unwrap()).filter(|c| c.strength.is_some()) {
                let row = pack["clubs"].as_array().unwrap().iter().find(|r| r["id"].as_u64() == Some(c.id.0)).unwrap();
                assert_eq!(pack["strengths"][row["code"].as_str().unwrap()].as_f64(), c.strength, "{}", c.name);
                n += 1;
            }
            assert_eq!(n, pack["clubs"].as_array().unwrap().len(), "{country}");
        }
        assert_eq!(clubs_of(Association::named("England").unwrap()).filter(|c| c.strength.is_some()).count(), 20);
    }
}
