//! World Health (PLAN §8 and the specs' §10): whether a long career still looks like football.
//!
//! Everything is read back from a career's own record, a season at a time, and set against
//! the plan's alarms. Nothing is stored and nothing in play reads it. A check that needs
//! more seasons than the career has says so instead of passing.

use crate::fmath::Exact as _;
use std::collections::{BTreeMap, BTreeSet};

use chrono::Datelike;
use serde::Serialize;

use super::almanac::Game;
use super::{World, WorldError, season_of};
use crate::{PersonId, Position, SimInstant, TeamId, contract};

const GROUPS: [Position; 4] = [Position::Goalkeeper, Position::Defender, Position::Midfielder, Position::Forward];
/// Pay of everybody at a club: players, their social costs, staff and theirs.
const PAY: [u16; 4] = [5100, 5110, 5120, 5130];
/// A year in seconds.
const YEAR: f64 = 365.25 * 86_400.0;
/// How many seasons stand for "then" and for "now" when a figure must not drift.
const SPAN: usize = 3;
/// The seasons it takes an academy's boys to fill the ages they play at.
const SETTLES: usize = 5;
/// The seasons until the men the clubs opened with are gone. More than half of them are from
/// 24 to 28, so for ten years squads are older than any that renews itself will be.
const TURNS: usize = 12;

/// One division's football in a season.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Football {
    pub division: u8,
    pub matches: u32,
    pub goals: f64,
    pub draws: f64,
    /// Home less away goals a match.
    pub home_edge: f64,
    pub xg_per_shot: f64,
    /// The spread of the clubs' final points.
    pub points_sd: f64,
    /// Its champion, or its groups'.
    pub champions: Vec<TeamId>,
}

/// A season of the world, measured on 1 May unless said.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthYear {
    pub season: u16,
    pub football: Vec<Football>,
    /// Each club's points a match and the mean estimate of its best fourteen on 1 September,
    /// both against its division's mean.
    #[serde(skip)]
    pub strength: Vec<(f64, f64)>,
    /// Clubs that came up into the top division for the season, and how many stayed up.
    pub promoted: (u32, u32),
    /// The share of sides in each formation, commonest first, and the effective number of
    /// formations (`exp` of the entropy).
    pub formations: Vec<(&'static str, f64)>,
    pub variety: f64,
    /// Players a club, the smallest squad and the fewest keepers.
    pub heads: f64,
    pub least: usize,
    pub keepers: usize,
    /// The share of players of 18 to 21, and of 30 or more.
    pub young: f64,
    pub old: f64,
    /// The top division's minutes that went to men of 30 or more.
    pub old_minutes: f64,
    /// The same share at each of `PLAYING` or older.
    pub playing: [f64; 6],
    /// Staff estimates of everybody at a club: mean, spread, and the 95th percentile of all,
    /// of keepers and of those from 24 to 28.
    pub level: f64,
    pub level_sd: f64,
    /// The spread of the clubs' own means, and of players about their club's.
    pub clubs_sd: f64,
    pub squad_sd: f64,
    pub best: f64,
    pub best_keepers: f64,
    pub best_prime: f64,
    /// By the ages in `AGES`: how many, their mean level, its spread and the best one in twenty.
    pub ages: Vec<(u32, f64, f64, f64)>,
    /// Players who are here and were not a year before, and the other way round, by position.
    pub came: [u32; 4],
    pub went: [u32; 4],
    /// Academy players who signed in the season, and players who stopped, with their mean age.
    pub graduates: u32,
    pub stopped: u32,
    pub stopped_age: f64,
    /// The fifty best players' share with under a quarter of a season's minutes.
    pub idle_best: f64,
    pub money: Option<Money>,
    pub market: Option<Market>,
    /// Sackings in each division, and how long those men had been in charge, in years, where
    /// the career saw them appointed.
    pub sackings: BTreeMap<u8, u32>,
    #[serde(skip)]
    pub tenures: Vec<f64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Money {
    /// The median club's pay as a share of its income, over the divisions played.
    pub pay_share: f64,
    /// The four richest clubs' share of the top division's income.
    pub top_four: f64,
    /// The share of all clubs that paid wages late two months running.
    pub distressed: f64,
    /// Journals that do not balance.
    pub unbalanced: usize,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Market {
    /// The top division's signings: for a fee between clubs, free, and on loan.
    pub deals: u32,
    pub free: u32,
    /// Of the free ones, those who signed before their contracts at another club here were
    /// up, those who came so from abroad, and those made up from outside to fill a side.
    pub ahead: u32,
    pub from_abroad: u32,
    pub made: u32,
    pub loans: u32,
    /// January's share of what the top division paid, and of the signings.
    pub winter: f64,
    pub winter_signings: f64,
    /// The median fee in the whole world, in pounds.
    pub median_fee: f64,
    /// ln fee, less what the player's level and age are worth over the whole career.
    #[serde(skip)]
    pub fees: Vec<(f64, f64, f64)>,
}

/// What a country's top division signs in life: Transfermarkt's dataset (CC0), arrivals from
/// the summer of 2021 to January 2026, without boys promoted and loans that ran out. Of
/// them the shares for a fee, free and on loan, and the winter's of the fees and of them all.
/// `heads` is the players a club of its first two divisions has and `old` the share of 30 or
/// more among those of 22 or more on 1 May, from the 2026/27 squads (Wikipedia; Turkey's top
/// division alone). Boys are left out because those pages seldom list a club's own.
struct Life { fee: f64, free: f64, loan: f64, winter: f64, winter_signings: f64, heads: f64, old: f64 }

fn life(nation: &str) -> Life {
    let (fee, free, loan, winter, winter_signings, heads, old) = match nation {
        "GER" => (0.54, 0.18, 0.28, 0.12, 0.23, 28.6, 0.27),
        "FRA" => (0.49, 0.22, 0.29, 0.18, 0.24, 27.4, 0.25),
        "ESP" => (0.37, 0.31, 0.33, 0.11, 0.21, 26.5, 0.28),
        "ITA" => (0.46, 0.15, 0.39, 0.14, 0.24, 29.0, 0.27),
        "TUR" => (0.26, 0.45, 0.28, 0.25, 0.26, 29.6, 0.31),
        _ => (0.68, 0.10, 0.22, 0.15, 0.22, 29.2, 0.24),
    };
    Life { fee, free, loan, winter, winter_signings, heads, old }
}

impl HealthYear {
    /// The share of 30 or more among the players of 22 or more.
    fn old_of_men(&self) -> Option<f64> {
        let boys = AGES.iter().position(|&from| from == 22.0).expect("a band from 22");
        let heads = |span: &[(u32, f64, f64, f64)]| f64::from(span.iter().map(|band| band.0).sum::<u32>());
        let men = heads(self.ages.get(boys..)?);
        (men > 0.0).then(|| self.old * heads(&self.ages) / men)
    }
}

/// One of the plan's alarms.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub what: &'static str,
    /// `None` when the career is too short, or has no such system.
    pub value: Option<f64>,
    pub low: f64,
    pub high: f64,
    /// Where the band comes from.
    pub from: &'static str,
}

impl Check {
    pub fn passes(&self) -> Option<bool> {
        self.value.map(|v| v >= self.low && v <= self.high)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    pub years: Vec<HealthYear>,
    pub checks: Vec<Check>,
}

/// The ages `HealthYear::playing` counts minutes from.
const PLAYING: [f64; 6] = [21.0, 24.0, 27.0, 30.0, 33.0, 35.0];

/// The ages `HealthYear::ages` counts squads by, from each to the next.
const AGES: [f64; 9] = [15.0, 18.0, 20.0, 22.0, 24.0, 28.0, 31.0, 34.0, 50.0];

fn mean(values: impl IntoIterator<Item = f64>) -> f64 {
    let (sum, n) = values.into_iter().fold((0.0, 0.0), |(s, n), v| (s + v, n + 1.0));
    if n == 0.0 { 0.0 } else { sum / n }
}

fn spread(values: &[f64]) -> f64 {
    let m = mean(values.iter().copied());
    mean(values.iter().map(|v| (v - m).powi(2))).sqrt()
}

fn median(mut values: Vec<f64>) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let half = values.len() / 2;
    if values.len() % 2 == 1 { values[half] } else { (values[half - 1] + values[half]) / 2.0 }
}

/// The 95th percentile of whole-number grades: the mean of those ranked in the 92nd to 98th
/// hundredths, so that it moves smoothly.
fn best(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    mean(values.into_iter().skip(n * 92 / 100).take((n * 6 / 100).max(1)))
}

/// `exp` of the entropy of some shares: how many equal kinds would be as varied.
fn effective(shares: impl IntoIterator<Item = f64>) -> f64 {
    shares.into_iter().filter(|p| *p > 0.0).map(|p| -p * p.exact_ln()).sum::<f64>().exact_exp()
}

/// The least-squares slope of y on x, and the share of y's variance it explains.
fn slope(pairs: &[(f64, f64)]) -> (f64, f64) {
    let (mx, my) = (mean(pairs.iter().map(|p| p.0)), mean(pairs.iter().map(|p| p.1)));
    let sum = |f: fn(f64, f64) -> f64| pairs.iter().map(|&(x, y)| f(x - mx, y - my)).sum::<f64>();
    let (xx, xy, yy) = (sum(|x, _| x * x), sum(|x, y| x * y), sum(|_, y| y * y));
    if xx == 0.0 || yy == 0.0 { (0.0, 0.0) } else { (xy / xx, xy * xy / (xx * yy)) }
}

/// Least squares by the normal equations, solved by elimination with pivots.
fn regress<const K: usize>(rows: &[([f64; K], f64)]) -> [f64; K] {
    let (mut a, mut b) = ([[0.0; K]; K], [0.0; K]);
    for (x, y) in rows {
        for i in 0..K {
            b[i] += x[i] * y;
            for j in 0..K {
                a[i][j] += x[i] * x[j];
            }
        }
    }
    for k in 0..K {
        let pivot = (k..K).max_by(|&i, &j| a[i][k].abs().total_cmp(&a[j][k].abs())).expect("a row");
        (a.swap(k, pivot), b.swap(k, pivot));
        if a[k][k].abs() < 1e-9 {
            continue;
        }
        for i in k + 1..K {
            let f = a[i][k] / a[k][k];
            for j in k..K {
                a[i][j] -= f * a[k][j];
            }
            b[i] -= f * b[k];
        }
    }
    let mut out = [0.0; K];
    for k in (0..K).rev() {
        if a[k][k].abs() >= 1e-9 {
            out[k] = (b[k] - (k + 1..K).map(|j| a[k][j] * out[j]).sum::<f64>()) / a[k][k];
        }
    }
    out
}

fn day(year: u16, month: u32, day: u32) -> SimInstant {
    let date = chrono::NaiveDate::from_ymd_opt(year.into(), month, day).expect("a date");
    crate::calendar::instant(date.and_hms_opt(12, 0, 0).expect("noon"))
}

/// Each season's fee residuals: ln fee less the fit on level and age over all the seasons.
fn price_index(years: &[HealthYear]) -> Vec<Vec<f64>> {
    let row = |&(fee, level, age): &(f64, f64, f64)| {
        let (l, a) = ((level - 12.0) / 3.0, (age - 25.0) / 4.0);
        ([1.0, l, l * l, a, a * a], fee.exact_ln())
    };
    let fees = |y: &HealthYear| y.market.iter().flat_map(|m| m.fees.iter().map(row)).collect::<Vec<_>>();
    let fit = regress(&years.iter().flat_map(fees).collect::<Vec<_>>());
    years.iter().map(|y| {
        fees(y).iter().map(|(x, y)| y - x.iter().zip(&fit).map(|(a, b)| a * b).sum::<f64>()).collect()
    }).collect()
}

impl World {
    /// How the career's finished seasons measure up.
    pub fn health(&self) -> Result<Health, WorldError> {
        let games = self.finished();
        let sections = self.sections();
        let seasons: Vec<u16> = sections.keys().copied().filter(|&s| self.season_over(s)).collect();
        let mut money = self.money_by_season(&seasons);
        let mut market = self.market_by_season(&seasons)?;
        let mut before: Option<BTreeMap<PersonId, Position>> = None;
        let mut years = Vec::new();
        for &season in &seasons {
            let mut year = self.health_year(season, &games, &mut before)?;
            year.money = money.remove(&season);
            year.market = market.remove(&season);
            years.push(year);
        }
        let checks = checks(&years, self.country().nation);
        Ok(Health { years, checks })
    }

    fn health_year(
        &self, season: u16, games: &[Game], before: &mut Option<BTreeMap<PersonId, Position>>,
    ) -> Result<HealthYear, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let sections = self.sections();
        let (own, next) = (&sections[&season], sections.get(&(season + 1)));
        let last = season.checked_sub(1).and_then(|s| sections.get(&s));
        let league: Vec<&Game> = games.iter().filter(|g| g.season == season && g.section.is_some()).collect();
        let (may, september) = (day(season + 1, 5, 1), day(season, 9, 1).max(self.career_start()));

        // Football.
        let mut football: BTreeMap<u8, Football> = BTreeMap::new();
        let (mut strength, mut spreads) = (Vec::new(), BTreeMap::<u8, Vec<f64>>::new());
        let autumn = self.levels_at(september);
        for (&section, clubs) in own {
            let table = self.table_of(games, season, section, clubs)?;
            let row = football.entry(section.0).or_insert_with(|| {
                let own: Vec<&&Game> = league.iter().filter(|g| g.section.is_some_and(|s| s.0 == section.0)).collect();
                let of = |f: fn(f64, f64) -> f64| mean(own.iter().map(|g| f(g.score.home.into(), g.score.away.into())));
                let xg = mean(own.iter().filter_map(|g| state.played.get(&g.id)).flat_map(|p| &p.shots)
                    .filter_map(|s| s.xg_milli).map(|x| f64::from(x) / 1000.0));
                Football {
                    division: section.0,
                    matches: own.len() as u32,
                    goals: of(|h, a| h + a),
                    draws: of(|h, a| f64::from(u8::from(h == a))),
                    home_edge: of(|h, a| h - a),
                    xg_per_shot: xg,
                    points_sd: 0.0,
                    champions: Vec::new(),
                }
            });
            row.champions.extend(table.first().map(|r| r.team));
            spreads.entry(section.0).or_default().extend(table.iter().map(|r| f64::from(r.points)));
            let pairs: Vec<(f64, f64)> = table.iter().filter_map(|r| {
                Some((mean(autumn.get(&r.team)?.iter().take(14).copied()), f64::from(r.points) / f64::from(r.played.max(1))))
            }).collect();
            let (mx, my) = (mean(pairs.iter().map(|p| p.0)), mean(pairs.iter().map(|p| p.1)));
            strength.extend(pairs.iter().map(|(x, y)| (x - mx, y - my)));
        }
        for (division, points) in spreads {
            football.get_mut(&division).expect("it played").points_sd = spread(&points);
        }
        let top = |s: &BTreeMap<(u8, u8), BTreeSet<TeamId>>| -> BTreeSet<TeamId> {
            s.iter().filter(|((division, _), _)| *division == 1).flat_map(|(_, clubs)| clubs.iter().copied()).collect()
        };
        let up: Vec<TeamId> = last.map_or_else(Vec::new, |last| top(own).difference(&top(last)).copied().collect());
        let stayed = next.map(|next| up.iter().filter(|c| top(next).contains(c)).count());
        let promoted = stayed.map_or((0, 0), |stayed| (up.len() as u32, stayed as u32));

        // Shapes, from the plans the league matches kicked off with.
        let mut shapes: BTreeMap<&'static str, f64> = BTreeMap::new();
        for plans in league.iter().filter_map(|g| state.played.get(&g.id)?.v2.as_ref()) {
            for plan in &plans.plans {
                *shapes.entry(plan.formation.label()).or_default() += 1.0;
            }
        }
        let sides: f64 = shapes.values().sum();
        let mut formations: Vec<(&'static str, f64)> = shapes.into_iter().map(|(f, n)| (f, n / sides)).collect();
        formations.sort_by(|a, b| b.1.total_cmp(&a.1));

        // The squads on 1 May.
        let squads = state.squads_at(may);
        let here: Vec<&crate::Player> = squads.players.values().filter(|p| p.team != TeamId::NONE).collect();
        let mut clubs: BTreeMap<TeamId, (usize, usize)> = BTreeMap::new();
        for p in &here {
            let club = clubs.entry(p.team).or_default();
            club.0 += 1;
            club.1 += usize::from(p.position == Position::Goalkeeper);
        }
        let ages: Vec<f64> = here.iter().map(|p| self.age_at(p, may)).collect();
        let levels: Vec<f64> = here.iter().map(|p| f64::from(self.estimate_at(p, may))).collect();
        let mut of_club: BTreeMap<TeamId, Vec<f64>> = BTreeMap::new();
        for (p, level) in here.iter().zip(&levels) {
            of_club.entry(p.team).or_default().push(*level);
        }
        let means: BTreeMap<TeamId, f64> = of_club.into_iter().map(|(team, levels)| (team, mean(levels))).collect();
        let share = |test: &dyn Fn(f64) -> bool| mean(ages.iter().map(|&a| f64::from(u8::from(test(a)))));
        let pick = |test: &dyn Fn(usize) -> bool| best((0..here.len()).filter(|&k| test(k)).map(|k| levels[k]).collect());

        // Minutes of the season.
        let mut minutes: BTreeMap<PersonId, f64> = BTreeMap::new();
        let (mut playing, mut all) = ([0.0; 6], 0.0);
        let august = day(season, 8, 1);
        for game in &league {
            for a in state.played.get(&game.id).iter().flat_map(|p| &p.appearances) {
                *minutes.entry(a.person).or_default() += f64::from(a.minutes);
                if game.section.is_some_and(|s| s.0 == 1) {
                    all += f64::from(a.minutes);
                    let age = self.age_at(&state.players[&a.person], august);
                    for (sum, from) in playing.iter_mut().zip(PLAYING) {
                        *sum += if age >= from { f64::from(a.minutes) } else { 0.0 };
                    }
                }
            }
        }
        let first: BTreeSet<TeamId> = top(own);
        let mut stars: Vec<usize> = (0..here.len()).filter(|&k| first.contains(&here[k].team)).collect();
        stars.sort_by(|&a, &b| levels[b].total_cmp(&levels[a]).then(here[a].id.cmp(&here[b].id)));
        stars.truncate(50);
        let full = 90.0 * 2.0 * (first.len() as f64 - 1.0);
        let idle = mean(stars.iter().map(|&k| f64::from(u8::from(minutes.get(&here[k].id).copied().unwrap_or(0.0) < full / 4.0))));

        // Who came and went since the May before.
        let now: BTreeMap<PersonId, Position> = here.iter().map(|p| (p.id, p.position)).collect();
        let (mut came, mut went) = ([0; 4], [0; 4]);
        if let Some(then) = before.as_ref() {
            for (k, group) in GROUPS.iter().enumerate() {
                came[k] = now.iter().filter(|(id, p)| *p == group && !then.contains_key(id)).count() as u32;
                went[k] = then.iter().filter(|(id, p)| *p == group && !now.contains_key(id)).count() as u32;
            }
        }
        *before = Some(now);
        // A year here runs from just after one 1 July to the next, when contracts turn.
        let within = |at: SimInstant| season_of(SimInstant::from_seconds(at.seconds() - 1)) == season;
        let graduates = state.players.values().filter(|p| {
            contract::joined_from_outside(p.id) == Some(false) && p.joined.is_some_and(|j| within(j.at))
        }).count() as u32;
        let stopped: Vec<f64> = state.farewells.iter().filter(|f| season_of(f.at) == season)
            .map(|f| self.age_at(&state.players[&f.person], f.at)).collect();

        let divisions = self.divisions_by_season();
        let (mut sackings, mut tenures) = (BTreeMap::new(), Vec::new());
        for (team, change) in self.managers.iter().flat_map(|m| &m.changes).flat_map(|(t, c)| c.iter().map(move |c| (t, c))) {
            // From board model 4 a manager may also retire or be taken by another club.
            let left = change.cause.is_some_and(|cause| cause != crate::managers::Cause::Sacked);
            if left || season_of(change.sacked) != season || change.sacked > self.now {
                continue;
            }
            if let Some(&division) = divisions.get(&season).and_then(|d| d.get(team)) {
                *sackings.entry(division).or_default() += 1;
            }
            tenures.extend(change.since.map(|since| (change.sacked.seconds() - since.seconds()) as f64 / YEAR));
        }

        Ok(HealthYear {
            season,
            football: football.into_values().collect(),
            strength,
            promoted,
            variety: effective(formations.iter().map(|f| f.1)),
            formations,
            heads: here.len() as f64 / clubs.len().max(1) as f64,
            least: clubs.values().map(|c| c.0).min().unwrap_or(0),
            keepers: clubs.values().map(|c| c.1).min().unwrap_or(0),
            young: share(&|a| (18.0..22.0).contains(&a)),
            old: share(&|a| a >= 30.0),
            old_minutes: playing[3] / f64::max(all, 1.0),
            playing: playing.map(|m| m / f64::max(all, 1.0)),
            level: mean(levels.iter().copied()),
            level_sd: spread(&levels),
            clubs_sd: spread(&means.values().copied().collect::<Vec<_>>()),
            squad_sd: mean(here.iter().zip(&levels).map(|(p, l)| (l - means[&p.team]).powi(2))).sqrt(),
            best: pick(&|_| true),
            best_keepers: pick(&|k| here[k].position == Position::Goalkeeper),
            best_prime: pick(&|k| (24.0..29.0).contains(&ages[k])),
            ages: AGES.windows(2).map(|w| {
                let of: Vec<f64> = (0..here.len()).filter(|&k| (w[0]..w[1]).contains(&ages[k])).map(|k| levels[k]).collect();
                (of.len() as u32, mean(of.iter().copied()), spread(&of), if of.is_empty() { 0.0 } else { best(of) })
            }).collect(),
            came,
            went,
            graduates,
            stopped: stopped.len() as u32,
            stopped_age: mean(stopped),
            idle_best: idle,
            money: None,
            market: None,
            sackings,
            tenures,
        })
    }

    /// Each club's estimates at `at`, best first.
    fn levels_at(&self, at: SimInstant) -> BTreeMap<TeamId, Vec<f64>> {
        let mut out: BTreeMap<TeamId, Vec<f64>> = BTreeMap::new();
        let Some(squads) = self.matchday.as_ref().map(|s| s.squads_at(at)) else { return out };
        for p in squads.players.values().filter(|p| p.team != TeamId::NONE) {
            out.entry(p.team).or_default().push(self.estimate_at(p, at).into());
        }
        out.values_mut().for_each(|levels| levels.sort_by(|a, b| b.total_cmp(a)));
        out
    }

    /// Each season's money, for a career that keeps books.
    fn money_by_season(&self, seasons: &[u16]) -> BTreeMap<u16, Money> {
        let Some(books) = self.books() else { return BTreeMap::new() };
        let divisions = self.divisions_by_season();
        let season = |date: chrono::NaiveDate| season_of(crate::calendar::instant(date.and_hms_opt(12, 0, 0).expect("noon")));
        // Income and pay by season and club, in pence, and the journals that do not balance.
        let mut sums: BTreeMap<(u16, u32), (i128, i128)> = BTreeMap::new();
        let mut unbalanced: BTreeMap<u16, usize> = BTreeMap::new();
        for journal in books.ledger().journals() {
            let request = &journal.request;
            let year = season(request.effective);
            let sum = sums.entry((year, request.club)).or_default();
            let mut total = 0;
            for line in &request.lines {
                let amount = i128::from(line.amount.pence());
                total += amount;
                if crate::finance::books::REVENUE.contains(&line.account) {
                    sum.0 -= amount;
                } else if PAY.contains(&line.account) {
                    sum.1 += amount;
                }
            }
            *unbalanced.entry(year).or_default() += usize::from(total != 0);
        }
        // The seasons in which a club paid wages late two months running.
        let mut late: BTreeMap<u16, BTreeSet<u32>> = BTreeMap::new();
        let clubs: Vec<u32> = books.ledger().clubs().map(|(club, _)| club).collect();
        for &club in &clubs {
            for pair in books.late_payrolls(club, self.today()).windows(2) {
                if (pair[1].0 - pair[0].0).num_days() < 32 {
                    late.entry(season(pair[1].0)).or_default().insert(club);
                }
            }
        }
        seasons.iter().map(|&year| {
            let of = |club: u32| sums.get(&(year, club)).copied().unwrap_or_default();
            let played: Vec<(u8, u32)> = divisions.get(&year).into_iter().flatten().map(|(t, d)| (*d, t.0 as u32)).collect();
            let shares = played.iter().map(|&(_, club)| of(club)).filter(|sum| sum.0 > 0).map(|(i, w)| w as f64 / i as f64);
            let mut first: Vec<f64> = played.iter().filter(|(d, _)| *d == 1).map(|&(_, club)| of(club).0 as f64).collect();
            first.sort_by(|a, b| b.total_cmp(a));
            (year, Money {
                pay_share: median(shares.collect()),
                top_four: first.iter().take(4).sum::<f64>() / first.iter().sum::<f64>().max(1.0),
                distressed: late.get(&year).map_or(0, BTreeSet::len) as f64 / clubs.len().max(1) as f64,
                unbalanced: unbalanced.get(&year).copied().unwrap_or(0),
            })
        }).collect()
    }

    /// Each season's transfers, for a career with the market.
    fn market_by_season(&self, seasons: &[u16]) -> Result<BTreeMap<u16, Market>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if self.market_rule().is_none() {
            return Ok(BTreeMap::new());
        }
        let (deals, loans) = (self.transfers()?, self.loans()?);
        let date = |text: &str| text.parse::<chrono::NaiveDate>().expect("a day");
        let noon = |text: &str| crate::calendar::instant(date(text).and_hms_opt(12, 0, 0).expect("noon"));
        let known: BTreeSet<(PersonId, String)> = deals.iter().map(|d| (d.person, d.date.clone()))
            .chain(loans.iter().flat_map(|l| [(l.person, l.from.clone()), (l.person, l.back.clone())])).collect();
        let divisions = self.divisions_by_season();
        let first = |year: u16, team: TeamId| divisions.get(&year).and_then(|d| d.get(&team)) == Some(&1);
        let codes: BTreeMap<&str, TeamId> = state.clubs.iter().map(|(&team, club)| (club.code.as_str(), team)).collect();
        let to_first = |year: u16, code: &str| codes.get(code).is_some_and(|&team| first(year, team));
        // Everyone else who joined a club: men whose contracts had ended elsewhere, here or
        // abroad.
        let from_nowhere = state.players.values().filter(|p| contract::joined_from_outside(p.id) == Some(true))
            .filter_map(|p| Some((p.id, p.joined?.at, p.origin())));
        let free: Vec<(PersonId, SimInstant, TeamId)> = state.moves.iter()
            .filter(|m| m.to != TeamId::NONE && state.clubs.contains_key(&m.to) && m.from != m.to)
            .map(|m| (m.person, m.at, m.to)).chain(from_nowhere)
            .filter(|(person, at, _)| !known.contains(&(*person, at.to_london().date().to_string())))
            .collect();
        Ok(seasons.iter().map(|&year| {
            // The window of July belongs to the season it opens.
            let own: Vec<_> = deals.iter().filter(|d| season_of(noon(&d.date)) == year).collect();
            let fees: Vec<(f64, f64, f64)> = own.iter().filter(|d| d.fee > 0).map(|d| {
                let level = self.estimate_at(&state.players[&d.person], noon(&d.date));
                (d.fee as f64 / 100.0, f64::from(level), d.age)
            }).collect();
            // One whose contract elsewhere had ended came for nothing.
            let (top, ended) = own.iter().filter(|d| to_first(year, &d.to)).partition::<Vec<&&_>, _>(|d| d.fee > 0);
            let free: Vec<_> = free.iter().filter(|(_, at, team)| season_of(*at) == year && first(year, *team)).collect();
            let loans: Vec<_> = loans.iter().filter(|l| season_of(noon(&l.from)) == year && to_first(year, &l.borrower)).collect();
            // Real free agents are counted in the window they signed in, so February's are the winter's.
            let winter = |day: chrono::NaiveDate| (1..=6).contains(&day.month());
            let late = top.iter().filter(|d| winter(date(&d.date))).count()
                + free.iter().filter(|(_, at, _)| winter(at.to_london().date())).count()
                + ended.iter().filter(|d| winter(date(&d.date))).count()
                + loans.iter().filter(|l| winter(date(&l.from))).count();
            (year, Market {
                deals: top.len() as u32,
                free: (free.len() + ended.len()) as u32,
                ahead: ended.iter().filter(|d| codes.contains_key(d.from.as_str())).count() as u32,
                from_abroad: ended.iter().filter(|d| !codes.contains_key(d.from.as_str())).count() as u32,
                made: free.iter().filter(|(person, ..)| contract::joined_from_outside(*person) == Some(true)).count() as u32,
                loans: loans.len() as u32,
                winter_signings: late as f64 / (top.len() + ended.len() + free.len() + loans.len()).max(1) as f64,
                winter: top.iter().filter(|d| !d.window.1).map(|d| d.fee as f64).sum::<f64>()
                    / top.iter().map(|d| d.fee as f64).sum::<f64>().max(1.0),
                median_fee: median(fees.iter().map(|f| f.0).collect()),
                fees,
            })
        }).collect())
    }
}

/// The plan's alarms (PLAN §8, and specs 02, 03, 04, 06, 07 and 09 §10) on a career's seasons.
fn checks(years: &[HealthYear], nation: &str) -> Vec<Check> {
    use crate::calibration::Metric::{self, Draws, Goals, HomeGoalEdge};
    let pack = match nation {
        "GER" => crate::GERMANY,
        "FRA" => crate::FRANCE,
        "ESP" => crate::SPAIN,
        "ITA" => crate::ITALY,
        "TUR" => crate::TURKEY,
        _ => crate::ENGLAND_THREE,
    };
    let targets: Vec<_> = (1..=3).map(|d| crate::calibration::division_targets(pack, d).expect("a division has its figures")).collect();
    let real_of = |division: u8, metric: Metric| {
        targets[usize::from(division) - 1].iter().find(|t| t.metric == metric).expect("a target").real
    };
    let mut out = Vec::new();
    let mut add = |what, value: Option<f64>, low: f64, high: f64, from| out.push(Check { what, value, low, high, from });
    let n = years.len();
    // The career's second to fourth seasons against its last three. The first is short of
    // its summer, and the plan lets a career settle.
    let drift = (n > 2 * SPAN).then(|| (&years[1..=SPAN], &years[n - SPAN..]));
    let over = |span: &[HealthYear], f: &dyn Fn(&HealthYear) -> Option<f64>| {
        let values: Vec<f64> = span.iter().filter_map(f).collect();
        (!values.is_empty()).then(|| mean(values))
    };
    let moved = |f: &dyn Fn(&HealthYear) -> Option<f64>| drift.and_then(|(then, now)| Some((over(then, f)?, over(now, f)?)));
    let worst = |f: &dyn Fn(&HealthYear) -> Option<f64>, least: bool| {
        years.iter().filter_map(f).reduce(if least { f64::min } else { f64::max })
    };
    // The three-season mean furthest from the middle of a band, in the top division.
    let rolling = |f: &dyn Fn(&Football) -> f64, middle: f64| {
        let top: Vec<f64> = years.iter().filter_map(|y| y.football.first()).map(f).collect();
        top.windows(SPAN).map(|w| mean(w.iter().copied())).max_by(|a, b| (a - middle).abs().total_cmp(&(b - middle).abs()))
    };

    add("Journals that do not balance", over(years, &|y| Some(y.money.as_ref()?.unbalanced as f64)), 0.0, 0.0, "PLAN §8");
    add("Smallest squad on any 1 May", worst(&|y| Some(y.least as f64), true), 16.0, 60.0, "finance plan, F9");
    add("Fewest keepers at a club on any 1 May", worst(&|y| Some(y.keepers as f64), true), 2.0, 20.0, "PLAN §8");
    add("Pay against income, median club: change", moved(&|y| Some(y.money.as_ref()?.pay_share)).map(|(a, b)| b - a), -0.08, 0.08, "PLAN §8");
    add("Pay against income, median club: worst season", worst(&|y| Some(y.money.as_ref()?.pay_share), false), 0.0, 1.10, "spec 07 §10: the Championship's worst");
    add("Clubs paying wages late two months running, worst season", worst(&|y| Some(y.money.as_ref()?.distressed), false), 0.0, 0.05, "PLAN §8");
    add("Top four's share of the top division's income: change", moved(&|y| Some(y.money.as_ref()?.top_four)).map(|(a, b)| b - a), -0.08, 0.08, "spec 07 §10; band assumed");
    let index = price_index(years);
    let prices = drift.and_then(|_| {
        let of = |span: &[Vec<f64>]| { let all: Vec<f64> = span.iter().flatten().copied().collect(); (all.len() >= 30).then(|| mean(all)) };
        Some((of(&index[n - SPAN..])? - of(&index[1..=SPAN])?).exact_exp() - 1.0)
    });
    add("Price of a player of the same level and age: change", prices, -0.20, 0.20, "PLAN §8");
    // A career opens in September, after the summer's window.
    let whole = years.get(1..).unwrap_or_default();
    let kinds = |f: fn(&Market) -> u32| {
        let sum = |f: fn(&Market) -> u32| whole.iter().filter_map(|y| y.market.as_ref()).map(f).sum::<u32>();
        let all = sum(|m| m.deals + m.free + m.loans);
        (all > 0).then(|| f64::from(sum(f)) / f64::from(all))
    };
    let real = life(nation);
    let from = "Transfermarkt, 2021/22 to 2025/26, ± 0.10";
    add("Top division signings for a fee", kinds(|m| m.deals), real.fee - 0.10, real.fee + 0.10, from);
    add("Free signings", kinds(|m| m.free), (real.free - 0.10).max(0.0), real.free + 0.10, from);
    add("Loans", kinds(|m| m.loans), real.loan - 0.10, real.loan + 0.10, from);
    add("January's share of fees", over(whole, &|y| Some(y.market.as_ref()?.winter)), (real.winter - 0.10).max(0.0), real.winter + 0.10, from);
    add("January's share of signings", over(whole, &|y| Some(y.market.as_ref()?.winter_signings)), real.winter_signings - 0.10, real.winter_signings + 0.10, from);
    add("Fifty best players with under a quarter of the minutes", over(years, &|y| Some(y.idle_best)), 0.0, 0.03, "spec 06 §10.2");

    // The opening squads are first-team men, and an academy's boys take five years to fill
    // the ages from 18 to 22, so numbers and ages are held to the seasons after those, and
    // men of 30 or more to the seasons after the opening squads' own have stopped.
    let since = |from: usize, f: &dyn Fn(&HealthYear) -> f64| (n > from + 2 * SPAN).then(|| {
        (mean(years[from..from + SPAN].iter().map(f)), mean(years[n - SPAN..].iter().map(f)))
    });
    add("Players a club: change", since(SETTLES, &|y| y.heads).map(|(a, b)| b / a - 1.0), -0.10, 0.10, "PLAN §8");
    add("Players a club, last seasons", drift.and_then(|(_, now)| over(now, &|y| Some(y.heads))), 0.85 * real.heads, 1.15 * real.heads, "real squads of 2026/27, ± 15%");
    add("Share aged 18 to 21: change", since(SETTLES, &|y| y.young).map(|(a, b)| b - a), -0.05, 0.05, "PLAN §8");
    add("Share aged 30 or more: change", since(TURNS, &|y| y.old).map(|(a, b)| b - a), -0.05, 0.05, "PLAN §8");
    add("Of those of 22 or more, aged 30 or more, last seasons", drift.and_then(|(_, now)| over(now, &|y| y.old_of_men())), real.old - 0.05, real.old + 0.05, "real squads of 2026/27, ± 0.05");
    add("Top division minutes at 30 or more, last seasons", drift.and_then(|(_, now)| over(now, &|y| Some(y.old_minutes))), 0.12, 0.26, "real 0.19 (spec 04 §5.4's note); band assumed");
    for (k, what) in ["Keepers who came for each who went", "Defenders", "Midfielders", "Forwards"].into_iter().enumerate() {
        let sum = |span: &[HealthYear], f: fn(&HealthYear) -> [u32; 4]| f64::from(span.iter().map(|y| f(y)[k]).sum::<u32>());
        let ratio = (n > 1 + SPAN).then(|| &years[1 + SPAN..]).map(|span| sum(span, |y| y.came) / sum(span, |y| y.went).max(1.0));
        add(what, ratio, 0.9, 1.1, "spec 09 §10.2");
    }
    let sd = years.first().map_or(1.0, |y| y.level_sd);
    // Against the opening, not the settled squads: the scale is fixed in 2026.
    let since = |f: &dyn Fn(&HealthYear) -> f64| drift.map(|(_, now)| (mean(now.iter().map(f)) - f(&years[0])) / sd);
    add("Best one in twenty, in opening spreads", since(&|y| y.best), -0.3, 0.3, "PLAN §8");
    add("Best keepers, in opening spreads", since(&|y| y.best_keepers), -0.3, 0.3, "PLAN §8");
    add("Best at 24 to 28, in opening spreads", since(&|y| y.best_prime), -0.3, 0.3, "spec 09 §10.3");
    add("Mean level, in opening spreads", since(&|y| y.level), -0.3, 0.3, "PLAN §8");

    let champions: Vec<TeamId> = years.iter().filter_map(|y| y.football.first()?.champions.first().copied()).collect();
    let runs: Vec<f64> = champions.windows(10).map(|w| w.iter().collect::<BTreeSet<_>>().len() as f64).collect();
    add("Different champions in ten seasons", (!runs.is_empty()).then(|| mean(runs)), 2.5, 6.5, "Premier League 3 to 5");
    let up = years.iter().fold((0, 0), |a, y| (a.0 + y.promoted.0, a.1 + y.promoted.1));
    add("Promoted clubs that stay up", (up.0 >= 12).then(|| f64::from(up.1) / f64::from(up.0)), 0.35, 0.75, "Premier League about 0.55; band assumed");
    let sacked = |division: u8| years.iter().any(|y| !y.sackings.is_empty())
        .then(|| mean(years.iter().map(|y| f64::from(y.sackings.get(&division).copied().unwrap_or(0)))));
    add("Sackings a season, top division", sacked(1), 6.0, 10.0, "spec 07 §5.25");
    let tenures: Vec<f64> = years.iter().flat_map(|y| y.tenures.iter().copied()).collect();
    add("Years in charge of a sacked manager", (n >= 5 && !tenures.is_empty()).then(|| mean(tenures)), 0.7, 1.6, "spec 09 §10.2");
    add("Commonest formation, any season", worst(&|y| y.formations.first().map(|f| f.1), false), 0.0, 0.60, "spec 03 §10");

    // Each league against its own real figures, which `calibrate` holds the engine to too.
    add("Goals a match less the real league's, any three seasons", rolling(&|f| f.goals - real_of(1, Goals), 0.0), -0.35, 0.35, "spec 02 §10.2");
    add("The same, one season, any division", years.iter().flat_map(|y| &y.football).map(|f| f.goals - real_of(f.division, Goals))
        .max_by(|a, b| a.abs().total_cmp(&b.abs())), -0.60, 0.60, "spec 02 §10.2");
    add("Draws less the real league's, any three seasons", rolling(&|f| f.draws - real_of(1, Draws), 0.0), -0.05, 0.05, "spec 02 §10.2");
    add("Home edge in goals less the real league's, any three seasons", rolling(&|f| f.home_edge - real_of(1, HomeGoalEdge), 0.0), -0.175, 0.175, "spec 02 §5.13: 2 standard errors");
    add("Spread of final points, any three seasons", rolling(&|f| f.points_sd, 15.5), 12.0, 19.0, "spec 02 §10.2");
    let shot = |y: &HealthYear| y.football.first().map(|f| f.xg_per_shot);
    add("Chance quality of a shot: change", moved(&shot).map(|(a, b)| b - a), -0.01, 0.01, "spec 02 §10.6");
    let fit = |span: &[HealthYear]| slope(&span.iter().flat_map(|y| y.strength.iter().copied()).collect::<Vec<_>>());
    add("Points for a better squad: change", drift.map(|(then, now)| fit(now).0 / fit(then).0 - 1.0), -0.20, 0.20, "spec 02 §10.6");
    add("Points explained by squads", (n > 0).then(|| fit(years).1), 0.45, 0.75, "spec 02 §10.6, unverified");
    out
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn the_sums_are_right() {
        // A country's three kinds of signing are all of them, to the rounding of each.
        for nation in ["ENG", "GER", "FRA", "ESP", "ITA", "TUR"] {
            let l = life(nation);
            assert!((l.fee + l.free + l.loan - 1.0).abs() <= 0.015, "{nation}");
        }
        assert_eq!(median(vec![3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![4.0, 1.0, 2.0, 3.0]), 2.5);
        // 1 to 100: the 93rd to the 98th, whose mean is 95.5.
        assert_eq!(best((1..=100).map(f64::from).collect()), 95.5);
        // Four equal kinds are four kinds, and one kind is one.
        assert!((effective([0.25; 4]) - 4.0).abs() < 1e-12);
        assert!((effective([1.0, 0.0]) - 1.0).abs() < 1e-12);
        // y = 2x + 1 exactly, then with a residual at right angles to x.
        let (s, r) = slope(&[(0.0, 1.0), (1.0, 3.0), (2.0, 5.0)]);
        assert!((s - 2.0).abs() < 1e-12 && (r - 1.0).abs() < 1e-12);
        let (s, r) = slope(&[(-1.0, -2.0 + 1.0), (0.0, -2.0), (1.0, 2.0 + 1.0)]);
        assert!((s - 2.0).abs() < 1e-12 && (r - 8.0 / 14.0).abs() < 1e-12);
    }

    /// A year with nothing in it.
    fn empty() -> HealthYear {
        HealthYear {
            season: 2026, football: vec![], strength: vec![], promoted: (0, 0), formations: vec![], variety: 0.0,
            heads: 0.0, least: 0, keepers: 0, young: 0.0, old: 0.0, old_minutes: 0.0, playing: [0.0; 6], level: 0.0,
            level_sd: 1.0, clubs_sd: 0.0, squad_sd: 0.0, best: 0.0, best_keepers: 0.0, best_prime: 0.0, ages: vec![],
            came: [0; 4], went: [0; 4], graduates: 0, stopped: 0, stopped_age: 0.0, idle_best: 0.0, money: None,
            sackings: BTreeMap::new(), tenures: vec![], market: None,
        }
    }

    /// Squads of 100: 20 boys, 60 men in their twenties and 20 of 30 or more are a quarter
    /// past 30 among the men. Ages that settle in the twelfth season have not drifted, and
    /// ages that move after it have, by as much as they moved.
    #[test]
    fn ages_are_held_to_a_career_that_has_settled() {
        let year = |k: usize, boys: u32, old: u32, heads: f64| {
            let band = |count: u32| (count, 0.0, 0.0, 0.0);
            let ages = vec![band(0), band(boys / 2), band(boys / 2), band(100 - boys - old), band(0), band(old), band(0), band(0)];
            HealthYear { season: 2026 + k as u16, heads, young: f64::from(boys) / 100.0, old: f64::from(old) / 100.0, ages, ..empty() }
        };
        assert_eq!(year(0, 20, 20, 25.0).old_of_men(), Some(0.25));
        let find = |years: &[HealthYear], what: &str| {
            let check = checks(years, "ENG").into_iter().find(|c| c.what.starts_with(what)).unwrap();
            (check.value, check.passes())
        };
        let early: Vec<HealthYear> = (0..30).map(|k| year(k, 20, if k < TURNS { 40 } else { 20 }, if k < SETTLES { 21.0 } else { 28.0 })).collect();
        for what in ["Share aged 30 or more: change", "Share aged 18 to 21: change", "Players a club: change"] {
            let (value, passes) = find(&early, what);
            assert!(value.unwrap().abs() < 1e-12 && passes == Some(true), "{what} {value:?}");
        }
        let (value, passes) = find(&early, "Of those of 22 or more");
        assert!((value.unwrap() - 0.25).abs() < 1e-12 && passes == Some(true));
        let late: Vec<HealthYear> = (0..30).map(|k| year(k, 20, if k < 27 { 28 } else { 20 }, if k < 27 { 28.0 } else { 21.0 })).collect();
        assert!((find(&late, "Share aged 30 or more: change").0.unwrap() + 0.08).abs() < 1e-12);
        assert_eq!(find(&late, "Share aged 30 or more: change").1, Some(false));
        assert!((find(&late, "Players a club: change").0.unwrap() + 0.25).abs() < 1e-12);
        assert_eq!(find(&late, "Players a club, last").1, Some(false));
        // Eighteen seasons can't say yet whether men past 30 drift.
        assert_eq!(find(&early[..TURNS + 2 * SPAN], "Share aged 30 or more: change"), (None, None));
    }

    /// Fees built from the model with a rise of a quarter in the last seasons come back as
    /// that rise, whatever the levels and ages sold.
    #[test]
    fn the_price_index_finds_a_rise_and_not_a_change_of_wares() {
        let exact = regress(&[([1.0, 0.0], 3.0), ([1.0, 1.0], 5.0), ([1.0, 2.0], 7.0)]);
        assert!((exact[0] - 3.0).abs() < 1e-9 && (exact[1] - 2.0).abs() < 1e-9);
        let year = |k: usize, rise: f64| {
            let fees = (0..60).map(|i| {
                // Later seasons sell better and older men.
                let (level, age) = (8.0 + (i % 7) as f64 + k as f64 * 0.2, 19.0 + (i % 11) as f64 + k as f64 * 0.1);
                (rise * (10.0 + 0.4 * level - 0.05 * (age - 25.0)).exact_exp(), level, age)
            }).collect();
            HealthYear {
                season: 2026 + k as u16,
                market: Some(Market { deals: 60, free: 0, ahead: 0, from_abroad: 0, made: 0, loans: 0, winter: 0.0, winter_signings: 0.0, median_fee: 0.0, fees }),
                ..empty()
            }
        };
        let index = |rises: [f64; 10]| {
            let years: Vec<HealthYear> = rises.iter().enumerate().map(|(k, &r)| year(k, r)).collect();
            checks(&years, "ENG").into_iter().find(|c| c.what.starts_with("Price of a player")).unwrap()
        };
        let flat = index([1.0; 10]);
        assert!(flat.value.unwrap().abs() < 1e-6 && flat.passes() == Some(true), "{flat:?}");
        // A rise that comes and goes evenly over the wares is left whole in the index: with
        // the same men sold in every season the fit's constant takes the mean and no more.
        let same: Vec<HealthYear> = (0..10).map(|k| HealthYear { season: 2026 + k, ..year(0, if k < 5 { 1.0 } else { 1.25 }) }).collect();
        let rise = checks(&same, "ENG").into_iter().find(|c| c.what.starts_with("Price of a player")).unwrap();
        assert!((rise.value.unwrap() - 0.25).abs() < 1e-6 && rise.passes() == Some(false), "{rise:?}");
        // Six seasons are too few to speak of a drift.
        assert_eq!(checks(&same[..6], "ENG").iter().find(|c| c.what.starts_with("Price")).unwrap().passes(), None);
    }

    /// A career at the strongest club of a country, which is not relegated out of it.
    pub(in crate::world) fn strongest(pack: &str, seed: u64) -> World {
        let career = |team| super::super::market::tests::career_in(pack, seed, team);
        if pack == crate::ENGLAND {
            return career(TeamId(102));
        }
        let world = career(crate::league_clubs(pack).unwrap()[0].id);
        let mut levels: BTreeMap<TeamId, (u32, u32)> = BTreeMap::new();
        for p in world.matchday().unwrap().players.values() {
            let sum = levels.entry(p.team).or_default();
            *sum = (sum.0 + u32::from(p.ability), sum.1 + 1);
        }
        career(*levels.iter().max_by(|a, b| (a.1.0 * b.1.1).cmp(&(b.1.0 * a.1.1)).then(b.0.cmp(a.0))).unwrap().0)
    }

    /// A whole career's health, a line a season and then the plan's alarms: every system on,
    /// `PACK`, `SEED` and `SEASONS` (30), `CUPS=0` without the domestic cups or Europe, `EUROPE=0` without Europe,
    /// `FACILITIES=0` without what clubs build; on real squads
    /// with `SQUADS` and `EA`, and on an older market with `MODEL`.
    #[test]
    #[ignore = "diagnostic: cargo test -p sim-core --release diag_world_health -- --ignored --nocapture"]
    fn diag_world_health() {
        use crate::{Until, WorkerCount};
        let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
        let mut world = strongest(&pack, env("SEED", 1));
        world.set_market_assistant(true).unwrap();
        world.enable_scouting().unwrap();
        world.enable_staff().unwrap();
        world.enable_youth().unwrap();
        world.enable_ideas().unwrap();
        if env("FACILITIES", 1) == 1 {
            world.enable_facilities().unwrap();
        }
        if env("CUPS", 1) == 1 {
            world.enable_cups().unwrap();
            if env("EUROPE", 1) == 1 {
                world.enable_europe().unwrap();
            }
        }
        if pack.starts_with(crate::ENGLAND) {
            world.enable_regulation(true).unwrap();
        }
        // The boards of a new career, which may sack this one's manager too: the season plays on
        // with nobody in his place. `BOARD=2` leaves him to his job.
        world.enable_board(env("BOARD", u64::from(crate::board::CUPS_MODEL)) as u8).unwrap();
        let clock = std::time::Instant::now();
        for season in 0..env("SEASONS", 30) {
            if season > 0 {
                world.advance(Until::FullTime, WorkerCount::all()).unwrap();
            }
            crate::calibration::play_out(&mut world, WorkerCount::all()).unwrap();
            eprintln!("season {season} in {:.0}s", clock.elapsed().as_secs_f64());
            if world.cups_rule().is_some() {
                use super::super::cups::tests::{levels, upsets};
                println!("{}: mean level by division, the pool last: {}; cup ties won by the lower club and the higher, one, two and three divisions apart: {:?}",
                    world.cup_season(), levels(&world), upsets(&world));
            }
        }
        let health = world.health().unwrap();
        for y in &health.years {
            println!("{}", serde_json::to_string(y).unwrap());
        }
        if std::env::var_os("FLOWS").is_some() {
            world.flows();
        }
        if world.books().is_some() {
            world.moves_by_division();
        }
        for c in &health.checks {
            let verdict = match c.passes() { Some(true) => "ok", Some(false) => "MISS", None => "too short" };
            println!("{:<58} {:>8} {:>6.2} to {:<5.2} {verdict:<9} {}", c.what, c.value.map_or("-".into(), |v| format!("{v:.3}")), c.low, c.high, c.from);
        }
    }

    /// How far a division's clubs stand apart, season by season, and what holds them there:
    /// for the first two divisions, on each 1 February, the spread of the clubs' best
    /// fourteen (in the engine's points of skill) and of their income, wages and pay, each in
    /// logs; what a doubling of income is worth in level; and for the richest, middle and
    /// poorest third the level, wages over income and the room left in the budget over
    /// income. `PACK`, `SEED`, `SEASONS` (10), `FACILITIES=0`, `MODEL` for an older market;
    /// `SQUADS` and `EA` for real squads.
    #[test]
    #[ignore = "diagnostic: run in release"]
    fn diag_rich_and_poor() {
        use crate::{Until, WorkerCount};
        let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
        let mut world = strongest(&pack, env("SEED", 1));
        world.set_market_assistant(true).unwrap();
        world.enable_scouting().unwrap();
        world.enable_staff().unwrap();
        world.enable_youth().unwrap();
        if env("FACILITIES", 1) == 1 {
            world.enable_facilities().unwrap();
        }
        world.enable_cups().unwrap();
        world.enable_europe().unwrap();
        world.enable_board(2).unwrap();
        world.standing_apart("opening");
        for season in 0..env("SEASONS", 10) as i32 {
            let day = chrono::NaiveDate::from_ymd_opt(2027 + season, 2, 2).unwrap().and_hms_opt(12, 0, 0).unwrap();
            while world.now() < crate::calendar::instant(day) {
                if let Some(view) = world.matchday_view().ok().flatten()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                world.advance(Until::FullTime, WorkerCount::all()).unwrap();
            }
            world.standing_apart(&format!("{}", 2027 + season));
        }
        for y in &world.health().unwrap().years {
            let spreads: Vec<String> = y.football.iter().map(|f| format!("{:.1}", f.points_sd)).collect();
            println!("{} spread of final points {}, champions {:?}", y.season, spreads.join(" "), y.football[0].champions);
        }
    }

    impl World {
        fn standing_apart(&self, when: &str) {
            let state = self.matchday().unwrap();
            let books = self.books().unwrap();
            let index = super::super::finance::CashIndex::new(self);
            let standings = self.standings(self.now).unwrap();
            for division in 1..=2 {
                // Level, income, wages, pay, room.
                let mut rows: Vec<[f64; 5]> = self.cup_tiers(super::super::season_of(self.now).into()).into_iter()
                    .filter(|(_, tier)| *tier == division).map(|(team, _)| {
                        let mut squad: Vec<f64> = state.players.values().filter(|p| p.team == team).map(|p| f64::from(p.ability)).collect();
                        squad.sort_by(|a, b| b.total_cmp(a));
                        squad.truncate(14);
                        let club = team.0 as u32;
                        let income = self.yearly_income(club, books.schedule_at(club, self.today()).unwrap(), self.today()) as f64;
                        let budget = self.board_budget(club, self.now, &index);
                        [mean(squad.iter().copied()), income, budget.wages as f64, standings.wage(team, 0.0), budget.headroom as f64]
                    }).collect();
                rows.sort_by(|a, b| b[1].total_cmp(&a[1]));
                let log = |k: usize| rows.iter().map(|r| r[k].exact_ln() / std::f64::consts::LN_2).collect::<Vec<f64>>();
                let level: Vec<f64> = rows.iter().map(|r| r[0]).collect();
                let income = log(1);
                let (ml, mi) = (mean(level.iter().copied()), mean(income.iter().copied()));
                let slope = level.iter().zip(&income).map(|(l, i)| (l - ml) * (i - mi)).sum::<f64>()
                    / income.iter().map(|i| (i - mi).powi(2)).sum::<f64>();
                let thirds: Vec<String> = rows.chunks(rows.len().div_ceil(3)).map(|c| {
                    let of = |f: &dyn Fn(&[f64; 5]) -> f64| mean(c.iter().map(f));
                    format!("{:.2} {:.2} {:+.2}", of(&|r| r[0]), of(&|r| r[2] / r[1]), of(&|r| r[4] / r[1]))
                }).collect();
                println!("{when} D{division} level ± {:.2} income ± {:.2} wages ± {:.2} pay ± {:.2} a doubling {slope:+.2}  thirds {}",
                    spread(&level), spread(&income), spread(&log(2)), spread(&log(3)), thirds.join(" | "));
            }
        }

        /// Who came into the squads and who left between one 1 May and the next, and how those
        /// who stayed grew: how many, their mean age, and their mean level and its spread.
        fn flows(&self) {
            let state = self.matchday().unwrap();
            let first = i32::from(super::super::season_of(self.contracts_rule().unwrap().0));
            let day = |year: i32| crate::calendar::instant(chrono::NaiveDate::from_ymd_opt(year, 5, 1).unwrap().and_hms_opt(0, 0, 0).unwrap());
            let row = |what: String, of: &[(f64, f64)]| {
                let level: Vec<f64> = of.iter().map(|x| x.1).collect();
                println!("    {what:<34} {:>4} aged {:>4.1} level {:>5.2} ± {:.2}", of.len(), mean(of.iter().map(|x| x.0)), mean(level.iter().copied()), spread(&level));
            };
            let keepers = std::env::var_os("KEEPERS").is_some();
            for year in first + 1.. {
                let (from, to) = (day(year), day(year + 1));
                if to > self.now {
                    break;
                }
                let (then, now) = (state.squads_at(from), state.squads_at(to));
                let (then, now) = (then.players, now.players);
                let at = |p: &crate::Player, day| (self.age_at(p, day), f64::from(self.estimate_at(p, day)));
                let here = |p: &&crate::Player| p.team != TeamId::NONE && (!keepers || p.position == Position::Goalkeeper);
                // How long the top division's contracts ran in September.
                let autumn = crate::calendar::instant(chrono::NaiveDate::from_ymd_opt(year, 9, 15).unwrap().and_hms_opt(0, 0, 0).unwrap());
                let tiers = self.cup_tiers(year);
                let mut left = [0.0_f64; 6];
                for c in state.contracts.iter().filter(|c| tiers.get(&c.team) == Some(&1) && c.signed <= autumn && c.expires > autumn) {
                    if state.contracts.iter().any(|d| d.person == c.person && d.signed > c.signed && d.signed <= autumn) {
                        continue;
                    }
                    left[((c.expires.seconds() - autumn.seconds()) as f64 / 31_557_600.0) as usize % 6] += 1.0;
                }
                let all: f64 = left.iter().sum();
                println!("    contracts left in September {year}, by years begun: {:?}", left.map(|n| (100.0 * n / all).round()));
                row("all".into(), &then.values().filter(here).map(|p| at(p, from)).collect::<Vec<_>>());
                println!("  1 May {year} to 1 May {}", year + 1);
                let mut came: BTreeMap<&str, Vec<(f64, f64)>> = BTreeMap::new();
                for p in now.values().filter(here).filter(|p| then.get(&p.id).is_none_or(|p| p.team == TeamId::NONE)) {
                    let block = (p.id.0 >> 8) & 0xffff;
                    let how = match crate::contract::joined_from_outside(p.id) {
                        Some(false) => "came: graduate",
                        Some(true) if block >= 60_000 => "came: abroad",
                        Some(true) => "came: made up",
                        None => "came: back",
                    };
                    came.entry(how).or_default().push(at(p, to));
                }
                for p in then.values().filter(here).filter(|p| now.get(&p.id).is_none_or(|p| p.team == TeamId::NONE)) {
                    let how = if self.abroad(p.id) { "went: abroad" } else { "went: released or stopped" };
                    came.entry(how).or_default().push(at(p, from));
                }
                for (how, of) in &came {
                    row(how.to_string(), of);
                }
                if std::env::var_os("TIERS").is_some() {
                    self.flows_by_division(&then, &now, &|p| (at(p, from), at(p, to)), &row, &tiers);
                }
                for w in [15.0, 21.0, 24.0, 27.0, 30.0, 45.0].windows(2) {
                    for (low, high) in [(0.0, 9.0), (9.0, 12.0), (12.0, 21.0)] {
                        let grew: Vec<(f64, f64)> = then.values().filter(here)
                            .filter(|p| now.get(&p.id).is_some_and(|p| p.team != TeamId::NONE))
                            .map(|p| (at(p, from), at(p, to).1))
                            .filter(|((age, level), _)| (w[0]..w[1]).contains(age) && (low..high).contains(level))
                            .map(|((age, level), after)| (age, after - level)).collect();
                        if !grew.is_empty() {
                            row(format!("grew: {} to {}, level {low} to {high}", w[0], w[1]), &grew);
                        }
                    }
                }
            }
        }

        /// Moves and loans between divisions a season from the second season on, the pool's last,
        /// each with the mean age, to hold against life's in the market plan (T12).
        fn moves_by_division(&self) {
            let (state, books) = (self.matchday().unwrap(), self.books().unwrap());
            let first = super::super::season_of(self.contracts_rule().unwrap().0) + 1;
            let last = super::super::season_of(self.now);
            let mut of: BTreeMap<(u8, u8, bool), Vec<f64>> = BTreeMap::new();
            for season in first..=last {
                let tiers = self.cup_tiers(i32::from(season));
                let Some(pool) = tiers.values().max().map(|lowest| lowest + 1) else { continue };
                let tier = |team: TeamId| tiers.get(&team).copied().unwrap_or(pool);
                for m in state.moves.iter().filter(|m| super::super::season_of(m.at) == season && m.from != TeamId::NONE && m.to != TeamId::NONE) {
                    let day = m.at.to_london().date();
                    let lent = |from: TeamId, to: TeamId| books.lent()
                        .find(|l| l.loan.person == m.person.0 && l.loan.parent == from.0 as u32 && l.loan.borrower == to.0 as u32);
                    let loan = lent(m.from, m.to).is_some_and(|l| l.loan.from == day);
                    if [m.from, m.to].contains(&super::super::abroad::ABROAD) || !loan && lent(m.to, m.from).is_some() {
                        continue;
                    }
                    of.entry((tier(m.from), tier(m.to), loan)).or_default().push(self.age_at(&state.players[&m.person], m.at));
                }
            }
            for ((from, to, loan), ages) in &of {
                println!("  {from} to {to}: {} {:>5.1} a season, aged {:.1}", if *loan { "loan" } else { "move" },
                    ages.len() as f64 / f64::from((last - first).max(1)), mean(ages.iter().copied()));
            }
        }

        /// The same for the clubs of each division in turn, the pool's last, with who moved
        /// between them.
        #[expect(clippy::type_complexity, reason = "a diagnostic's helpers")]
        fn flows_by_division(
            &self, then: &BTreeMap<crate::PersonId, crate::Player>, now: &BTreeMap<crate::PersonId, crate::Player>,
            at: &dyn Fn(&crate::Player) -> ((f64, f64), (f64, f64)), row: &dyn Fn(String, &[(f64, f64)]), tiers: &BTreeMap<TeamId, u8>,
        ) {
            let pool = tiers.values().max().unwrap() + 1;
            let tier = |p: &crate::Player| (p.team != TeamId::NONE).then(|| tiers.get(&p.team).copied().unwrap_or(pool));
            for t in 1..=pool {
                let mut of: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
                for id in then.keys().chain(now.keys()).collect::<std::collections::BTreeSet<_>>() {
                    let (was, is) = (then.get(id), now.get(id));
                    let (from, to) = (was.and_then(tier), is.and_then(tier));
                    let mut add = |what: String, at: (f64, f64)| of.entry(what).or_default().push(at);
                    if from == Some(t) {
                        add("0 in May".into(), at(was.unwrap()).0);
                        match to {
                            Some(to) if to == t => {
                                let (a, b) = at(was.unwrap());
                                add("1 stayed, and grew".into(), (a.0, b.1 - a.1));
                            }
                            Some(to) => add(format!("5 went to division {to}"), at(was.unwrap()).0),
                            None => add("6 left the game or the country".into(), at(was.unwrap()).0),
                        }
                    }
                    if to == Some(t) && from != Some(t) {
                        let p = is.unwrap();
                        let how = match (from, crate::contract::joined_from_outside(*id)) {
                            (Some(from), _) => format!("4 came from division {from}"),
                            (_, Some(false)) => "2 graduates".into(),
                            (_, Some(true)) if (id.0 >> 8) & 0xffff >= 60_000 => "3 from abroad".into(),
                            (_, Some(true)) => "3 made up".into(),
                            _ => "3 free".into(),
                        };
                        add(how, at(p).1);
                    }
                }
                println!("   division {t}");
                for (what, of) in &of {
                    row(what.clone(), of);
                }
            }
        }
    }

    /// A career with no season behind it passes nothing and fails nothing.
    #[test]
    fn a_young_career_is_not_judged() {
        let world = super::super::market::tests::career(1);
        let health = world.health().unwrap();
        assert!(health.years.is_empty());
        assert!(health.checks.iter().all(|c| c.passes().is_none()), "{:?}", health.checks);
    }
}
