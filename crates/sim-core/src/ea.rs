//! EA FC ratings as the seed for real players (design-eras-ratings-cases §B, spec 04 §5.1
//! and §5.3, spec 05 §5.7). The importer reads a file the user supplies; its rows arrive
//! here in a canonical form (`EaRow`, one JSON object a line) and never leave the machine.
//!
//! 1. **One scale.** Each EA stat becomes a z by its smoothed midrank in the reference
//!    population: top-five-league outfielders, with keepers' goalkeeping stats on their
//!    own reference. `p = (N_< + 0.5·N_= + 0.5)/(N + 1)`, `z = Φ⁻¹(p)`, tails beyond the
//!    population extended with half the slope of its top or bottom decile, capped at ±4.
//!    No league offset: EA already caps technical stats by league.
//! 2. **Blend.** Each catalogue attribute's EA signal (a stat, or spec 04's weighted
//!    stats) is shrunk toward the mean of the player's position: 0.80 of it for a
//!    direct field, 0.35 for an indirect mental proxy, 0.25 for a face-stat fallback.
//!    Attributes EA doesn't rate are the positional prior, flagged *simulated*.
//! 3. **Seed as a distribution.** The blend is the mean of the seed; the hidden truth is
//!    drawn once around it (spec 04 §5.3: shared domain factors, ρ 0.35/0.35/0.45/0.4,
//!    0.3 between domains), with spec 05 §5.7's prior spread for the source.
//!
//! 4. **Shape from EA, level from a consensus** (design §B amendment, 9 Dec 2026). EA's
//!    overall is read only to take EA's own level out: a player's shape is how his seed
//!    means differ from EA's average player at his position at his EA level (per
//!    position, each mean's slope on the overall's z). A real player is then the engine's
//!    own baseline at that position (`v2::skills::generated_means`, what the engine is
//!    calibrated on), plus his shape, plus his consensus level (value and EA, weighted by
//!    the backtest) on the engine's scale (`LevelScale`), the way a generated player's
//!    ability enters. Players EA lacks are the baseline at their level.
//!
//! Potential isn't in EA's feed; ceilings are spec 04 §5.3's work.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{
    PersonId,
    attributes::{
        Attributes, Domain, FOOT_SOURCE, Foot, HEIGHT_MEAN_CM, HEIGHT_SD_CM, HEIGHT_SOURCE,
        SeedProvenance, SeededPlayer, Source, Sources, WEAK_FOOT_SOURCE, WEIGHT_SOURCE,
        CATALOGUE,
    },
    positions::{self, Pos, Profile},
    rng::WorldRng,
};

/// The mapping's version, kept with every seeded player (`SeedProvenance::Ea`).
pub const MAPPING_VERSION: u16 = 1;

/// RNG subsystem for the seed draw (spec 08 §5.1 registry).
const EA_SEED: u16 = 0x0406;

/// EA's 34 detailed stats: 29 outfield, then 5 goalkeeping.
pub const STATS: [&str; 34] = [
    "acceleration",
    "sprint_speed",
    "positioning",
    "finishing",
    "shot_power",
    "long_shots",
    "volleys",
    "penalties",
    "vision",
    "crossing",
    "fk_accuracy",
    "short_passing",
    "long_passing",
    "curve",
    "agility",
    "balance",
    "reactions",
    "ball_control",
    "dribbling",
    "composure",
    "interceptions",
    "heading_accuracy",
    "def_awareness",
    "standing_tackle",
    "sliding_tackle",
    "jumping",
    "stamina",
    "strength",
    "aggression",
    "gk_diving",
    "gk_handling",
    "gk_kicking",
    "gk_positioning",
    "gk_reflexes",
];

/// Indices into `STATS`.
mod s {
    pub const ACCELERATION: usize = 0;
    pub const SPRINT_SPEED: usize = 1;
    pub const POSITIONING: usize = 2;
    pub const FINISHING: usize = 3;
    pub const SHOT_POWER: usize = 4;
    pub const LONG_SHOTS: usize = 5;
    pub const VOLLEYS: usize = 6;
    pub const PENALTIES: usize = 7;
    pub const VISION: usize = 8;
    pub const CROSSING: usize = 9;
    pub const FK_ACCURACY: usize = 10;
    pub const SHORT_PASSING: usize = 11;
    pub const LONG_PASSING: usize = 12;
    pub const CURVE: usize = 13;
    pub const AGILITY: usize = 14;
    pub const BALANCE: usize = 15;
    pub const REACTIONS: usize = 16;
    pub const BALL_CONTROL: usize = 17;
    pub const DRIBBLING: usize = 18;
    pub const COMPOSURE: usize = 19;
    pub const INTERCEPTIONS: usize = 20;
    pub const HEADING: usize = 21;
    pub const DEF_AWARENESS: usize = 22;
    pub const STANDING_TACKLE: usize = 23;
    pub const SLIDING_TACKLE: usize = 24;
    pub const JUMPING: usize = 25;
    pub const STAMINA: usize = 26;
    pub const STRENGTH: usize = 27;
    pub const AGGRESSION: usize = 28;
    pub const GK_DIVING: usize = 29;
    pub const GK_HANDLING: usize = 30;
    pub const GK_KICKING: usize = 31;
    pub const GK_POSITIONING: usize = 32;
    pub const GK_REFLEXES: usize = 33;
}

/// The six face stats: PAC, SHO, PAS, DRI, DEF, PHY for outfielders; DIV, HAN, KIC, REF,
/// SPD, POS for keepers.
pub const FACE: [&str; 6] = ["pac", "sho", "pas", "dri", "def", "phy"];

/// One EA player in the importer's canonical form. Stats are EA's 1-99; `None` where the
/// file has none.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct EaRow {
    pub ea_id: u64,
    pub name: String,
    #[serde(default)]
    pub dob: Option<String>,
    #[serde(default)]
    pub club: Option<String>,
    #[serde(default)]
    pub league: Option<String>,
    /// In the reference population: a top-five-league player (design §B step 3).
    pub reference: bool,
    /// EA's positions, the primary first (`GK`, `CB`, `CDM`, `CAM`, ...).
    pub positions: Vec<String>,
    /// "Right" or "Left".
    pub foot: String,
    pub weak_foot: u8,
    #[serde(default)]
    pub height_cm: Option<u16>,
    #[serde(default)]
    pub weight_kg: Option<u16>,
    #[serde(default)]
    pub playstyles: Vec<String>,
    #[serde(default)]
    pub playstyles_plus: Vec<String>,
    /// EA's overall rating, read only to separate level from shape.
    #[serde(default)]
    pub overall: Option<u8>,
    /// The detailed stats by `STATS` name.
    pub stats: BTreeMap<String, u8>,
    /// The face stats by `FACE` name (a keeper's in their GK order).
    #[serde(default)]
    pub face: BTreeMap<String, u8>,
}

/// Why a row can't be seeded.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum RowError {
    #[error("{0}: no position")]
    NoPosition(u64),
    #[error("{0}: unknown position {1}")]
    UnknownPosition(u64, String),
    #[error("{0}: foot must be Right or Left, not {1}")]
    Foot(u64, String),
    #[error("{0}: weak foot {1} is outside 1-5")]
    WeakFoot(u64, u8),
    #[error("{0}: unknown stat {1}")]
    UnknownStat(u64, String),
    #[error("{0}: stat {1} = {2} is outside 1-99")]
    StatRange(u64, String, u8),
}

/// A row checked and indexed.
#[derive(Clone, Debug)]
pub struct Parsed {
    pub ea_id: u64,
    pub reference: bool,
    pub primary: Pos,
    pub alternates: Vec<Pos>,
    pub foot: Foot,
    pub weak_foot: u8,
    pub height_cm: Option<u16>,
    pub weight_kg: Option<u16>,
    pub long_throw: u8,
    pub overall: Option<u8>,
    pub stats: [Option<u8>; 34],
    pub face: [Option<u8>; 6],
}

impl EaRow {
    pub fn parse(&self) -> Result<Parsed, RowError> {
        let id = self.ea_id;
        let mut listed = Vec::new();
        for code in &self.positions {
            let pos =
                Pos::parse(code).ok_or_else(|| RowError::UnknownPosition(id, code.clone()))?;
            if !listed.contains(&pos) {
                listed.push(pos);
            }
        }
        let primary = *listed.first().ok_or(RowError::NoPosition(id))?;
        let foot = match self.foot.to_ascii_lowercase().as_str() {
            "right" | "r" => Foot::Right,
            "left" | "l" => Foot::Left,
            _ => return Err(RowError::Foot(id, self.foot.clone())),
        };
        if !(1..=5).contains(&self.weak_foot) {
            return Err(RowError::WeakFoot(id, self.weak_foot));
        }
        let mut stats = [None; 34];
        for (name, &value) in &self.stats {
            let k = STATS
                .iter()
                .position(|s| s == name)
                .ok_or_else(|| RowError::UnknownStat(id, name.clone()))?;
            if !(1..=99).contains(&value) {
                return Err(RowError::StatRange(id, name.clone(), value));
            }
            stats[k] = Some(value);
        }
        let mut face = [None; 6];
        for (name, &value) in &self.face {
            let k = FACE
                .iter()
                .position(|s| s == name)
                .ok_or_else(|| RowError::UnknownStat(id, name.clone()))?;
            if !(1..=99).contains(&value) {
                return Err(RowError::StatRange(id, name.clone(), value));
            }
            face[k] = Some(value);
        }
        let style = |list: &[String]| {
            list.iter().any(|p| p.to_ascii_lowercase().replace([' ', '_'], "") == "longthrow")
        };
        Ok(Parsed {
            ea_id: id,
            reference: self.reference,
            primary,
            alternates: listed[1..].to_vec(),
            foot,
            weak_foot: self.weak_foot,
            height_cm: self.height_cm,
            weight_kg: self.weight_kg,
            long_throw: if style(&self.playstyles_plus) {
                2
            } else {
                u8::from(style(&self.playstyles))
            },
            overall: self.overall.filter(|v| (1..=99).contains(v)),
            stats,
            face,
        })
    }
}

/// How an attribute is seeded: its EA signal as weighted stats, the blend weight, and
/// its face-stat fallback.
#[derive(Clone, Copy)]
struct Rule {
    stats: &'static [(usize, f64)],
    weight: f64,
    /// Face stat index and its weight in place of the detailed stats.
    face: Option<usize>,
}

const fn direct(stats: &'static [(usize, f64)], face: Option<usize>) -> Option<Rule> {
    Some(Rule { stats, weight: DIRECT, face })
}

const fn proxy(stats: &'static [(usize, f64)]) -> Option<Rule> {
    Some(Rule { stats, weight: PROXY, face: None })
}

/// Design §B's blend weights.
pub const DIRECT: f64 = 0.80;
pub const PROXY: f64 = 0.35;
pub const FALLBACK: f64 = 0.25;

/// What each catalogue attribute reads from EA, in catalogue order (spec 04 §5.1's "EA
/// seed" column); `None` is simulated. Face stats: 0 PAC/DIV, 1 SHO/HAN, 2 PAS/KIC,
/// 3 DRI/REF, 4 DEF/SPD, 5 PHY/POS.
fn rule(index: usize) -> Option<Rule> {
    use s::*;
    match index {
        0 => direct(&[(SHORT_PASSING, 1.0)], Some(2)),
        1 => direct(&[(LONG_PASSING, 1.0)], Some(2)),
        2 => direct(&[(CROSSING, 0.8), (CURVE, 0.2)], Some(2)),
        3 => direct(&[(FK_ACCURACY, 0.5), (CURVE, 0.3), (LONG_PASSING, 0.2)], Some(2)),
        4 => direct(&[(BALL_CONTROL, 1.0)], Some(3)),
        5 => direct(&[(DRIBBLING, 0.6), (BALL_CONTROL, 0.4)], Some(3)),
        6 => direct(&[(FINISHING, 0.6), (VOLLEYS, 0.2), (SHOT_POWER, 0.2)], Some(1)),
        7 => direct(&[(LONG_SHOTS, 0.5), (SHOT_POWER, 0.5)], Some(1)),
        8 => direct(&[(HEADING, 1.0)], None),
        9 => direct(&[(STANDING_TACKLE, 0.5), (SLIDING_TACKLE, 0.5)], Some(4)),
        10 => direct(&[(PENALTIES, 1.0)], Some(1)),
        // T11 long throw: the PlayStyle, handled apart.
        11 => None,
        12 => proxy(&[(VISION, 1.0)]),
        13 => proxy(&[(VISION, 0.4), (COMPOSURE, 0.3), (REACTIONS, 0.3)]),
        14 => proxy(&[(COMPOSURE, 1.0)]),
        15 => direct(&[(INTERCEPTIONS, 0.6), (REACTIONS, 0.4)], Some(4)),
        16 => proxy(&[(POSITIONING, 1.0)]),
        17 => direct(&[(DEF_AWARENESS, 1.0)], Some(4)),
        18 => proxy(&[(AGGRESSION, 1.0)]),
        // M7 bravery, M8 work rate: no EA field.
        19 | 20 => None,
        // M9 concentration: reactions 0.25 and stamina 0.1 of spec 04's seed.
        21 => Some(Rule {
            stats: &[(REACTIONS, 0.7), (STAMINA, 0.3)],
            weight: PROXY,
            face: None,
        }),
        22 => proxy(&[(REACTIONS, 1.0)]),
        23 => direct(&[(ACCELERATION, 1.0)], Some(0)),
        24 => direct(&[(SPRINT_SPEED, 1.0)], Some(0)),
        25 => direct(&[(AGILITY, 1.0)], None),
        26 => direct(&[(BALANCE, 1.0)], None),
        27 => direct(&[(STRENGTH, 1.0)], Some(5)),
        28 => direct(&[(JUMPING, 1.0)], None),
        29 => direct(&[(STAMINA, 1.0)], Some(5)),
        // P7 repeat sprints.
        30 => None,
        31 => direct(&[(GK_DIVING, 1.0)], Some(0)),
        32 => direct(&[(GK_HANDLING, 1.0)], Some(1)),
        33 => direct(&[(GK_REFLEXES, 1.0)], Some(3)),
        34 => direct(&[(GK_POSITIONING, 1.0)], Some(5)),
        35 => direct(&[(GK_KICKING, 1.0)], Some(2)),
        // G5-G8: throwing, claiming, sweeping, communication.
        _ => None,
    }
}

/// A stat's z by raw value 0-99 on one reference population.
type Table = [f64; 100];

/// The frozen transform tables and positional priors of one EA file (spec 05's
/// `BaseRatingManifest` content).
#[derive(Clone, Debug)]
pub struct Reference {
    /// The EA file's SHA-256, as the manifest records it.
    pub manifest: String,
    pub outfielders: usize,
    pub keepers: usize,
    stats: Vec<Table>,
    face_outfield: Vec<Table>,
    face_keeper: Vec<Table>,
    /// Mean EA signal by primary position and catalogue index, on the reference cohort.
    priors: BTreeMap<Pos, [f64; 40]>,
    /// EA overall's z on all reference players, outfield and keepers together.
    overall: Table,
    /// By primary position: the reference cohort's level and how its seed means move
    /// with level.
    cohorts: BTreeMap<Pos, Cohort>,
    /// Each attribute's draw SD for a player seeded at a level (`seed_at_level`).
    level_sd: [f64; 40],
}

/// One position's reference cohort: its mean overall z, its mean seed means, and each
/// seed mean's slope on the overall z (the part of the attribute that is level).
#[derive(Clone, Debug)]
struct Cohort {
    level: f64,
    means: [f64; 40],
    slopes: [f64; 40],
}

/// How a consensus level becomes the engine's scale (design §B amendment): a generated
/// player's skills carry `BASE_SPREAD · (latent − LEAGUE_MEAN_Z)` of level, and a seeded
/// player's carry `spread · (level − centre)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelScale {
    pub spread: f64,
    pub centre: f64,
}

impl LevelScale {
    pub fn engine(self, level: f64) -> f64 {
        self.spread * (level - self.centre)
    }

    /// The latent level of the generated player who carries as much into the engine: the
    /// `latent` where `BASE_SPREAD · (latent − LEAGUE_MEAN_Z) = engine(level)`. Real and
    /// generated players are judged side by side on this, never on the consensus level.
    pub fn generated(self, level: f64) -> f64 {
        crate::engine::LEAGUE_MEAN_Z + self.engine(level) / crate::v2::skills::BASE_SPREAD
    }
}

/// The engine scale a seeded player's level is put on: a generated player's skills carry
/// `BASE_SPREAD · (latent − LEAGUE_MEAN_Z)` of level (`v2::skills::generate`), and real
/// levels' z sits on that latent scale, so the same centre applies. The spread is refit on
/// the career calibration with real squads (HANDOFF step 26): at 0.45 real clubs' goal
/// difference ran 1.16 to the prior and draws fell to 0.227; at 0.38 all seven targets pass
/// over 20 seasons (slope 0.95, points SD 16.2, draws 0.231).
pub const ENGINE_SCALE: LevelScale = LevelScale { spread: 0.38, centre: 0.85 };

/// A player with no EA row: the facts the importer knows about him.
#[derive(Clone, Debug)]
pub struct PriorFacts {
    pub primary: Pos,
    pub alternates: Vec<Pos>,
    pub foot: Option<Foot>,
    pub height_cm: Option<u16>,
}

/// The generator version kept with a player seeded from the positional prior.
pub const PRIOR_GENERATOR: u16 = 1;

/// A generated player's per-skill spread about his position's line (`v2::skills::generate`),
/// the spread the engine is calibrated on.
pub const SD_GENERATED: f64 = 0.55;
/// A prior-seeded player's spread: a generated player's.
pub const SD_PRIOR: f64 = SD_GENERATED;
/// The least draw SD for an EA-seeded attribute, however much EA's shape explains.
pub const SD_LEVEL_FLOOR: f64 = 0.2;

/// Acklam's rational approximation to `Φ⁻¹` (relative error below 1.2e-9).
pub fn inverse_normal(p: f64) -> f64 {
    const A: [f64; 6] = [
        -3.969_683_028_665_376e1,
        2.209_460_984_245_205e2,
        -2.759_285_104_469_687e2,
        1.383_577_518_672_69e2,
        -3.066_479_806_614_716e1,
        2.506_628_277_459_239,
    ];
    const B: [f64; 5] = [
        -5.447_609_879_822_406e1,
        1.615_858_368_580_409e2,
        -1.556_989_798_598_866e2,
        6.680_131_188_771_972e1,
        -1.328_068_155_288_572e1,
    ];
    const C: [f64; 6] = [
        -7.784_894_002_430_293e-3,
        -3.223_964_580_411_365e-1,
        -2.400_758_277_161_838,
        -2.549_732_539_343_734,
        4.374_664_141_464_968,
        2.938_163_982_698_783,
    ];
    const D: [f64; 4] = [
        7.784_695_709_041_462e-3,
        3.224_671_290_700_398e-1,
        2.445_134_137_142_996,
        3.754_408_661_907_416,
    ];
    let low = 0.02425;
    if p < low {
        let q = libm::sqrt(-2.0 * libm::log(p));
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if p <= 1.0 - low {
        let q = p - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = libm::sqrt(-2.0 * libm::log(1.0 - p));
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    }
}

/// The smoothed-midrank table of one stat over a population (design §B step 3). Values
/// outside the population's range continue with half the slope of its outer decile.
fn midrank_table(values: &[u8]) -> Table {
    let mut table = [0.0; 100];
    if values.is_empty() {
        return table;
    }
    let mut counts = [0_usize; 100];
    for &v in values {
        counts[usize::from(v.min(99))] += 1;
    }
    let n = values.len() as f64;
    let mut below = 0_usize;
    for v in 0..100 {
        let p = (below as f64 + 0.5 * counts[v] as f64 + 0.5) / (n + 1.0);
        table[v] = inverse_normal(p);
        below += counts[v];
    }
    let lo = counts.iter().position(|&c| c > 0).expect("values present");
    let hi = counts.iter().rposition(|&c| c > 0).expect("values present");
    // The value at a population quantile.
    let at = |q: f64| {
        let target = (q * n).ceil().max(1.0) as usize;
        let mut seen = 0;
        for (v, &c) in counts.iter().enumerate() {
            seen += c;
            if seen >= target {
                return v;
            }
        }
        hi
    };
    let (p90, p10) = (at(0.9), at(0.1));
    let slope = |a: usize, b: usize| {
        if b > a { (table[b] - table[a]) / (b - a) as f64 } else { 0.05 }
    };
    let (top, bottom) = (0.5 * slope(p90, hi), 0.5 * slope(lo, p10));
    for v in hi + 1..100 {
        table[v] = table[hi] + top * (v - hi) as f64;
    }
    for v in 0..lo {
        table[v] = table[lo] - bottom * (lo - v) as f64;
    }
    for z in &mut table {
        *z = z.clamp(-4.0, 4.0);
    }
    table
}

impl Reference {
    /// Freeze the tables from the file's rows: outfield stats on reference outfielders,
    /// goalkeeping stats and keepers' face stats on reference keepers.
    pub fn build(manifest: &str, rows: &[Parsed]) -> Self {
        let cohort = |keeper: bool| {
            rows.iter().filter(move |r| r.reference && (r.primary == Pos::GK) == keeper)
        };
        let column = |keeper: bool, k: usize| -> Vec<u8> {
            cohort(keeper).filter_map(|r| r.stats[k]).collect()
        };
        let stats = (0..STATS.len())
            .map(|k| midrank_table(&column(k >= s::GK_DIVING, k)))
            .collect();
        let face = |keeper: bool, k: usize| -> Table {
            midrank_table(&cohort(keeper).filter_map(|r| r.face[k]).collect::<Vec<_>>())
        };
        let mut reference = Self {
            manifest: manifest.to_string(),
            outfielders: cohort(false).count(),
            keepers: cohort(true).count(),
            stats,
            face_outfield: (0..6).map(|k| face(false, k)).collect(),
            face_keeper: (0..6).map(|k| face(true, k)).collect(),
            priors: BTreeMap::new(),
            overall: midrank_table(
                &rows.iter().filter(|r| r.reference).filter_map(|r| r.overall).collect::<Vec<_>>(),
            ),
            cohorts: BTreeMap::new(),
            level_sd: [SD_GENERATED; 40],
        };
        let mut sums: BTreeMap<Pos, ([f64; 40], [usize; 40])> = BTreeMap::new();
        for row in rows.iter().filter(|r| r.reference) {
            let (sum, count) = sums.entry(row.primary).or_insert(([0.0; 40], [0; 40]));
            for i in 0..40 {
                if let Some((signal, _)) = reference.signal(row, i) {
                    sum[i] += signal;
                    count[i] += 1;
                }
            }
        }
        reference.priors = sums
            .into_iter()
            .map(|(pos, (sum, count))| {
                let mut mean = [0.0; 40];
                for i in 0..40 {
                    if count[i] > 0 {
                        mean[i] = sum[i] / count[i] as f64;
                    }
                }
                (pos, mean)
            })
            .collect();
        // Each position's level and the slope of every seed mean on it.
        let mut by_pos: BTreeMap<Pos, Vec<(f64, [f64; 40])>> = BTreeMap::new();
        for row in rows.iter().filter(|r| r.reference) {
            if let Some(overall) = row.overall {
                let dist = reference.seed_distribution(row);
                by_pos
                    .entry(row.primary)
                    .or_default()
                    .push((reference.overall_z(f64::from(overall)), dist.map(|d| d.0)));
            }
        }
        reference.cohorts = by_pos
            .into_iter()
            .filter(|(_, list)| list.len() >= 10)
            .map(|(pos, list)| {
                let n = list.len() as f64;
                let level = list.iter().map(|(z, _)| z).sum::<f64>() / n;
                let var = list.iter().map(|(z, _)| (z - level) * (z - level)).sum::<f64>();
                let mut means = [0.0; 40];
                let mut slopes = [0.0; 40];
                for i in 0..40 {
                    means[i] = list.iter().map(|(_, m)| m[i]).sum::<f64>() / n;
                    let cov =
                        list.iter().map(|(z, m)| (z - level) * (m[i] - means[i])).sum::<f64>();
                    // Long throw is a specialist skill, not level.
                    slopes[i] = if i == 11 || var <= 0.0 { 0.0 } else { cov / var };
                }
                (pos, Cohort { level, means, slopes })
            })
            .collect();
        // On the engine's scale a generated player's skills spread `SD_GENERATED` about
        // their position's line, and the engine is calibrated on that. EA's shape already
        // explains part of a real player's departure from the line, so his draw takes only
        // the rest (at least `SD_LEVEL_FLOOR`): EA's signal replaces noise rather than
        // adding to it.
        for i in 0..40 {
            let shape = reference.shape_spread(rows, i);
            reference.level_sd[i] = libm::sqrt(
                (SD_GENERATED * SD_GENERATED - shape * shape).max(SD_LEVEL_FLOOR * SD_LEVEL_FLOOR),
            );
        }
        reference
    }

    /// EA overall's z on the reference population, interpolated for a fractional rating.
    pub fn overall_z(&self, rating: f64) -> f64 {
        let rating = rating.clamp(0.0, 99.0);
        let low = libm::floor(rating) as usize;
        let high = (low + 1).min(99);
        let t = rating - low as f64;
        self.overall[low] + t * (self.overall[high] - self.overall[low])
    }

    /// A position's reference cohort, or the nearest one with data (EA rates no wing-backs
    /// or centre-forwards in FC 27).
    fn cohort(&self, pos: Pos) -> Option<&Cohort> {
        let near = match pos {
            Pos::RWB => Pos::RB,
            Pos::LWB => Pos::LB,
            Pos::CF => Pos::ST,
            other => other,
        };
        self.cohorts.get(&pos).or_else(|| self.cohorts.get(&near))
    }

    /// The seed distribution of an EA player at a consensus level: EA's shape with EA's
    /// own level taken out and the consensus level put back on the engine's scale.
    pub fn seed_distribution_at(
        &self,
        row: &Parsed,
        level: f64,
        scale: LevelScale,
    ) -> [(f64, f64, Source); 40] {
        let mut dist = self.seed_distribution(row);
        let base = crate::v2::skills::generated_means(row.primary);
        let target = scale.engine(level);
        let cohort = self.cohort(row.primary);
        let own = match (row.overall, cohort) {
            (Some(o), _) => self.overall_z(f64::from(o)),
            (None, Some(c)) => c.level,
            (None, None) => 0.0,
        };
        for (i, slot) in dist.iter_mut().enumerate() {
            // Long throw is a specialist skill: EA's PlayStyle sets it, not level.
            if i == 11 {
                continue;
            }
            // His shape: how he differs from EA's average player at his position at his
            // own EA level.
            let shape = cohort.map_or(0.0, |c| slot.0 - c.means[i] - c.slopes[i] * (own - c.level));
            slot.0 = base[i] + shape + target;
            slot.1 = self.level_sd[i];
        }
        dist
    }

    /// The spread of EA's shape for one attribute: the SD, over reference players at
    /// positions with a cohort, of how their seed means depart from their position's
    /// level line.
    pub fn shape_spread(&self, rows: &[Parsed], index: usize) -> f64 {
        let mut sum = 0.0;
        let mut n = 0.0;
        for row in rows.iter().filter(|r| r.reference) {
            let (Some(cohort), Some(o)) = (self.cohort(row.primary), row.overall) else { continue };
            if (row.primary == Pos::GK) != (index >= 31) {
                continue;
            }
            let own = self.overall_z(f64::from(o));
            let mean = self.seed_distribution(row)[index].0;
            let shape = mean - cohort.means[index] - cohort.slopes[index] * (own - cohort.level);
            sum += shape * shape;
            n += 1.0;
        }
        if n > 0.0 { libm::sqrt(sum / n) } else { 0.0 }
    }

    /// The level line of a position: its cohort's mean overall z, and each attribute's
    /// mean and slope on it (for diagnostics).
    pub fn level_line(&self, pos: Pos) -> Option<(f64, [f64; 40], [f64; 40])> {
        self.cohort(pos).map(|c| (c.level, c.means, c.slopes))
    }

    /// Seed an EA player at his consensus level: EA's shape with EA's own level taken out
    /// and the consensus level put back on the engine's scale.
    pub fn seed_at_level(
        &self,
        world_seed: u64,
        person: PersonId,
        row: &Parsed,
        level: f64,
        scale: LevelScale,
    ) -> SeededPlayer {
        let rng = WorldRng::new(world_seed);
        let dist = self.seed_distribution_at(row, level, scale);
        let mut seeded = self.draw(&rng, person, row.primary, &row.alternates, dist, Facts {
            foot: Some(row.foot),
            foot_source: Source::Ea,
            weak_foot: Some(row.weak_foot),
            height_cm: row.height_cm,
            weight_kg: row.weight_kg,
        });
        seeded.seed = SeedProvenance::Ea { manifest: self.manifest.clone(), mapping: MAPPING_VERSION };
        seeded.level = Some(level);
        seeded
    }

    /// Seed a player EA doesn't cover: his position's mean shape at his consensus level,
    /// every attribute flagged *simulated*.
    pub fn seed_from_prior(
        &self,
        world_seed: u64,
        person: PersonId,
        facts: &PriorFacts,
        level: f64,
        scale: LevelScale,
    ) -> SeededPlayer {
        let rng = WorldRng::new(world_seed);
        let base = crate::v2::skills::generated_means(facts.primary);
        let target = scale.engine(level);
        let mut dist = [(0.0, SD_PRIOR, Source::Simulated); 40];
        for (i, slot) in dist.iter_mut().enumerate() {
            slot.0 = base[i] + target;
        }
        dist[11] = (-0.6, 0.4, Source::Simulated);
        let mut seeded = self.draw(&rng, person, facts.primary, &facts.alternates, dist, Facts {
            foot: facts.foot,
            foot_source: Source::Record,
            weak_foot: None,
            height_cm: facts.height_cm,
            weight_kg: None,
        });
        seeded.seed = SeedProvenance::Prior { generator: PRIOR_GENERATOR };
        seeded.level = Some(level);
        seeded
    }

    /// The z of a raw stat value on its reference.
    pub fn stat_z(&self, k: usize, value: u8) -> f64 {
        self.stats[k][usize::from(value.min(99))]
    }

    /// An attribute's EA signal for a row, and whether it came from the face stats.
    fn signal(&self, row: &Parsed, index: usize) -> Option<(f64, bool)> {
        let rule = rule(index)?;
        let keeper = row.primary == Pos::GK;
        if index >= 31 && !keeper {
            return None;
        }
        let detailed: Option<f64> = rule
            .stats
            .iter()
            .map(|&(k, w)| row.stats[k].map(|v| w * self.stat_z(k, v)))
            .sum();
        if let Some(z) = detailed {
            return Some((z, false));
        }
        // A keeper's face stats are his goalkeeping ones.
        if keeper != (index >= 31) {
            return None;
        }
        let k = rule.face?;
        let table = if keeper { &self.face_keeper } else { &self.face_outfield };
        row.face[k].map(|v| (table[k][usize::from(v.min(99))], true))
    }

    /// The prior mean of an attribute for a position: the reference cohort's mean EA
    /// signal there, or for the attributes EA doesn't rate, the M2 positional prior.
    fn prior(&self, pos: Pos, index: usize) -> f64 {
        if rule(index).is_some() {
            return self.priors.get(&pos).map_or(0.0, |p| p[index]);
        }
        crate::v2::skills::simulated_prior(pos, index)
    }

    /// The seed distribution of each attribute (spec 04 §5.3 `SeedDistribution`): mean,
    /// spread and source.
    pub fn seed_distribution(&self, row: &Parsed) -> [(f64, f64, Source); 40] {
        let mut out = [(0.0, 0.0, Source::Simulated); 40];
        for (i, slot) in out.iter_mut().enumerate() {
            let prior = self.prior(row.primary, i);
            *slot = match (rule(i), self.signal(row, i)) {
                (Some(rule), Some((z, false))) => {
                    let source = if rule.weight == DIRECT { Source::Ea } else { Source::EaProxy };
                    let sd = if source == Source::Ea { SD_EA } else { SD_PROXY };
                    (rule.weight * z + (1.0 - rule.weight) * prior, sd, source)
                }
                (_, Some((z, true))) => {
                    (FALLBACK * z + (1.0 - FALLBACK) * prior, SD_FALLBACK, Source::FaceFallback)
                }
                _ => (prior, SD_SIMULATED, Source::Simulated),
            };
        }
        // Attributes EA doesn't rate lean on the nearest one it does (spec 04 §5.1's "EA
        // seed" column): its signal's departure from the position's prior.
        for (i, j, rho) in RELATED {
            if out[i].2 == Source::Simulated && out[j].2 != Source::Simulated {
                out[i].0 += rho * (out[j].0 - self.prior(row.primary, j));
            }
        }
        // T11 long throw: a rare specialist skill, flagged by EA's PlayStyle.
        out[11] = match row.long_throw {
            2 => (1.8, SD_PROXY, Source::EaProxy),
            1 => (1.2, SD_PROXY, Source::EaProxy),
            _ => (-0.6, 0.4, Source::Simulated),
        };
        out
    }

    /// Seed one player: draw his hidden attributes once from the seed distribution (spec
    /// 04 §5.3), set his positions from EA's list and keep the provenance.
    pub fn seed(&self, world_seed: u64, person: PersonId, row: &Parsed) -> SeededPlayer {
        let rng = WorldRng::new(world_seed);
        self.seed_with(&rng, person, row)
    }

    pub(crate) fn seed_with(
        &self,
        rng: &WorldRng,
        person: PersonId,
        row: &Parsed,
    ) -> SeededPlayer {
        let dist = self.seed_distribution(row);
        let mut seeded = self.draw(rng, person, row.primary, &row.alternates, dist, Facts {
            foot: Some(row.foot),
            foot_source: Source::Ea,
            weak_foot: Some(row.weak_foot),
            height_cm: row.height_cm,
            weight_kg: row.weight_kg,
        });
        seeded.seed = SeedProvenance::Ea { manifest: self.manifest.clone(), mapping: MAPPING_VERSION };
        seeded
    }

    /// Draw a player's hidden attributes once from a seed distribution (spec 04 §5.3) and
    /// set his positions; the caller sets the provenance and level.
    fn draw(
        &self,
        rng: &WorldRng,
        person: PersonId,
        primary: Pos,
        alternates: &[Pos],
        dist: [(f64, f64, Source); 40],
        facts: Facts,
    ) -> SeededPlayer {
        let stream = rng.stream(EA_SEED, person.0, 0, 1);
        let mut k = 0_u32;
        let mut normal = || {
            let n = crate::engine::standard_normal(stream.draw(k), stream.draw(k + 1));
            k += 2;
            n
        };
        // Domain factors with 0.3 between domains: a common factor and one per domain.
        let common = normal();
        let domain: [f64; 4] = std::array::from_fn(|_| {
            libm::sqrt(0.3) * common + libm::sqrt(0.7) * normal()
        });
        let mut z = [0.0; 40];
        for (i, &(mean, sd, _)) in dist.iter().enumerate() {
            let (d, rho) = match CATALOGUE[i].domain {
                Domain::Technical => (0, 0.35),
                Domain::Mental => (1, 0.35),
                Domain::Physical => (2, 0.45),
                Domain::Goalkeeping => (3, 0.4),
            };
            let e = normal();
            z[i] = (mean + sd * (libm::sqrt(rho) * domain[d] + libm::sqrt(1.0 - rho) * e))
                .clamp(-4.0, 4.0);
        }
        let keeper = primary == Pos::GK;
        let mut sources = [Source::Simulated; 44];
        for (i, &(_, _, source)) in dist.iter().enumerate() {
            sources[i] = source;
        }
        let height_z = match facts.height_cm {
            Some(cm) => {
                sources[HEIGHT_SOURCE] = Source::Record;
                (f64::from(cm) - HEIGHT_MEAN_CM) / HEIGHT_SD_CM
            }
            None => crate::v2::skills::height_prior(primary) + normal(),
        };
        let height_m = (HEIGHT_MEAN_CM + HEIGHT_SD_CM * height_z) / 100.0;
        let weight_kg = match facts.weight_kg {
            Some(kg) => {
                sources[WEIGHT_SOURCE] = Source::Record;
                f64::from(kg)
            }
            None => 23.4 * height_m * height_m + 2.5 * z[27] + 2.5 * normal(),
        };
        // Facts the source lacks are drawn after everything else, so a source that has
        // them draws exactly as before.
        let foot = match facts.foot {
            Some(foot) => {
                sources[FOOT_SOURCE] = facts.foot_source;
                foot
            }
            None => {
                let left = positions::left_foot_share(primary);
                if crate::engine::standard_normal(stream.draw(k), stream.draw(k + 1))
                    < inverse_normal(left)
                {
                    Foot::Left
                } else {
                    Foot::Right
                }
            }
        };
        let weak_foot = match facts.weak_foot {
            Some(w) => {
                sources[WEAK_FOOT_SOURCE] = facts.foot_source;
                w
            }
            None => {
                let n = crate::engine::standard_normal(stream.draw(k + 2), stream.draw(k + 3));
                libm::round(3.0 + 0.8 * n).clamp(1.0, 5.0) as u8
            }
        };
        let attributes = Attributes {
            tech: std::array::from_fn(|i| z[i]),
            mental: std::array::from_fn(|i| z[12 + i]),
            phys: std::array::from_fn(|i| z[23 + i]),
            gk: keeper.then(|| std::array::from_fn(|i| z[31 + i])),
            height_z,
            weight_kg,
            foot,
            weak_foot,
            sources: Sources(sources),
        };
        let alternates: Vec<(Pos, f64)> = alternates
            .iter()
            .enumerate()
            .map(|(n, &pos)| (pos, (0.95 - 0.05 * n as f64).max(0.85)))
            .collect();
        let profile = Profile::listed(primary, &alternates);
        SeededPlayer {
            attributes,
            primary: profile.primary,
            familiarity: profile.familiarity,
            seed: SeedProvenance::Prior { generator: PRIOR_GENERATOR },
            level: None,
            simulated: None,
            nation: None,
            trained: None,
        }
    }
}

/// What a source knows about a player beyond his attributes.
struct Facts {
    foot: Option<Foot>,
    foot_source: Source,
    weak_foot: Option<u8>,
    height_cm: Option<u16>,
    weight_kg: Option<u16>,
}

/// (simulated attribute, the attribute it leans on, weight): bravery on aggression, work
/// rate and repeat sprints on stamina, throwing on kicking, claiming on handling, sweeping
/// and communication on positioning.
const RELATED: [(usize, usize, f64); 7] = [
    (19, 18, 0.5),
    (20, 29, 0.3),
    (30, 29, 0.6),
    (36, 35, 0.5),
    (37, 32, 0.5),
    (38, 34, 0.4),
    (39, 34, 0.3),
];

/// Spec 05 §5.7's prior spread by source: an EA-covered field 0.55 (variance 0.30), a
/// proxy and a face-stat fallback wider, and an attribute with no source wide (1.0).
pub const SD_EA: f64 = 0.55;
pub const SD_PROXY: f64 = 0.75;
pub const SD_FALLBACK: f64 = 0.8;
pub const SD_SIMULATED: f64 = 1.0;

/// Read canonical rows, one JSON object a line; blank lines are skipped.
pub fn read_rows(text: &str) -> Result<Vec<EaRow>, serde_json::Error> {
    text.lines().filter(|l| !l.trim().is_empty()).map(serde_json::from_str).collect()
}

/// Familiarity at a position, for checks.
pub fn familiarity(player: &SeededPlayer, pos: Pos) -> f64 {
    positions::Familiarity::at(&player.familiarity, pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic EA file: 400 reference outfielders and 40 keepers whose stats rise
    /// with a latent level, plus non-reference players.
    fn rows() -> Vec<Parsed> {
        let mut out = Vec::new();
        for i in 0..480_u64 {
            let keeper = i % 11 == 0;
            let level = ((i * 7919) % 61) as u8;
            let primary = if keeper {
                Pos::GK
            } else {
                [Pos::CB, Pos::RB, Pos::CM, Pos::DM, Pos::LW, Pos::ST][(i % 6) as usize]
            };
            let mut stats = [None; 34];
            for (k, stat) in stats.iter_mut().enumerate() {
                let tilt = match (primary, k) {
                    (Pos::ST, s::FINISHING) | (Pos::CB, s::DEF_AWARENESS) => 15,
                    (Pos::CB, s::FINISHING) | (Pos::ST, s::DEF_AWARENESS) => 0,
                    _ => 8,
                };
                *stat = Some(30 + level / 2 + tilt + ((i + k as u64 * 13) % 9) as u8);
            }
            out.push(Parsed {
                ea_id: i,
                reference: i < 440,
                primary,
                alternates: if primary == Pos::CB { vec![Pos::RB] } else { vec![] },
                foot: if i % 4 == 0 { Foot::Left } else { Foot::Right },
                weak_foot: 3,
                height_cm: None,
                weight_kg: None,
                long_throw: u8::from(i == 5),
                overall: Some(40 + level / 2),
                stats,
                face: [Some(60); 6],
            });
        }
        out
    }

    #[test]
    fn a_real_player_is_known_by_the_generated_one_who_plays_as_he_does() {
        // Worked by hand: spread 0.25 about 0.85, a level of −0.95 carries 0.25 · −1.8 =
        // −0.45, which a generated man carries at one z below the mean, −0.15.
        let turkey = LevelScale { spread: 0.25, ..ENGINE_SCALE };
        assert!((turkey.generated(-0.95) + 0.15).abs() < 1e-12);
        for spread in [0.23, 0.25, 0.28, 0.34, 0.35, 0.38, 0.45] {
            let scale = LevelScale { spread, ..ENGINE_SCALE };
            // The centre stays where it is, and every level carries the same either way.
            assert!((scale.generated(0.85) - 0.85).abs() < 1e-12);
            for level in (-30..=40).map(|l| f64::from(l) / 10.0) {
                let carried = crate::v2::skills::BASE_SPREAD
                    * (scale.generated(level) - crate::engine::LEAGUE_MEAN_Z);
                assert!((carried - scale.engine(level)).abs() < 1e-12, "{spread} at {level}");
            }
        }
        // At the generated spread the two scales are one.
        let same = LevelScale { spread: crate::v2::skills::BASE_SPREAD, ..ENGINE_SCALE };
        assert!((same.generated(2.3) - 2.3).abs() < 1e-12);
    }

    #[test]
    fn an_average_player_at_his_cohorts_level_seeds_at_the_engines_baseline() {
        let rows = rows();
        let reference = Reference::build("test-manifest", &rows);
        let cohort = reference.cohort(Pos::ST).unwrap().clone();
        // A striker whose seed means are exactly his cohort's, at the cohort's level.
        let row = rows.iter().find(|r| r.reference && r.primary == Pos::ST).unwrap();
        let own = reference.overall_z(f64::from(row.overall.unwrap()));
        let at = reference.seed_distribution_at(row, own, ENGINE_SCALE);
        let base = crate::v2::skills::generated_means(Pos::ST);
        let raw = reference.seed_distribution(row);
        for i in (0..31).filter(|&i| i != 11) {
            let shape = raw[i].0 - cohort.means[i] - cohort.slopes[i] * (own - cohort.level);
            let expected = base[i] + shape + ENGINE_SCALE.engine(own);
            assert!((at[i].0 - expected).abs() < 1e-12, "attribute {i}");
        }
    }

    #[test]
    fn a_player_ea_lacks_is_the_engines_baseline_at_his_level() {
        let rows = rows();
        let reference = Reference::build("test-manifest", &rows);
        let facts =
            PriorFacts { primary: Pos::CM, alternates: vec![], foot: None, height_cm: None };
        let a = reference.seed_from_prior(3, PersonId(77), &facts, 0.85, ENGINE_SCALE);
        // At the engine's centre the level term is zero, so the means are the baseline;
        // a different level moves every drawn attribute but long throw by the same amount.
        let b = reference.seed_from_prior(3, PersonId(77), &facts, 1.85, ENGINE_SCALE);
        let lift = ENGINE_SCALE.spread;
        for i in (0..31).filter(|&i| i != 11) {
            let d = b.attributes.get(i).unwrap() - a.attributes.get(i).unwrap();
            assert!((d - lift).abs() < 1e-9 || b.attributes.get(i).unwrap().abs() >= 4.0, "{i}");
        }
    }

    #[test]
    fn a_higher_consensus_level_lifts_what_tracks_level_and_keeps_the_shape() {
        let rows = rows();
        let reference = Reference::build("test-manifest", &rows);
        let striker = rows.iter().find(|r| r.reference && r.primary == Pos::ST).unwrap();
        let low = reference.seed_distribution_at(striker, -0.5, ENGINE_SCALE);
        let high = reference.seed_distribution_at(striker, 1.5, ENGINE_SCALE);
        let finishing = 6;
        assert!(high[finishing].0 > low[finishing].0);
        // Long throw is a specialist skill, not level.
        assert_eq!(high[11].0, low[11].0);
        // The shape survives: finishing still above tackling for a striker.
        assert!(high[finishing].0 > high[9].0);
    }

    #[test]
    fn a_player_ea_lacks_takes_his_positions_shape_at_his_level() {
        let rows = rows();
        let reference = Reference::build("test-manifest", &rows);
        let facts = PriorFacts {
            primary: Pos::CB,
            alternates: vec![Pos::RB],
            foot: Some(Foot::Left),
            height_cm: Some(190),
        };
        let weak = reference.seed_from_prior(7, PersonId(901), &facts, -1.0, ENGINE_SCALE);
        let strong = reference.seed_from_prior(7, PersonId(901), &facts, 1.5, ENGINE_SCALE);
        assert_eq!(strong.primary, Pos::CB);
        assert_eq!(strong.attributes.foot, Foot::Left);
        assert_eq!(strong.attributes.source(HEIGHT_SOURCE), Source::Record);
        assert!(strong.attributes.source(0) == Source::Simulated);
        assert_eq!(strong.level, Some(1.5));
        assert!(matches!(strong.seed, SeedProvenance::Prior { generator: PRIOR_GENERATOR }));
        // Same draw, higher level: the tackling the CB cohort's level carries rises.
        assert!(strong.attributes.tech[9] > weak.attributes.tech[9]);
    }

    #[test]
    fn inverse_normal_matches_known_quantiles() {
        let known =
            [(0.5, 0.0), (0.975, 1.959_963_985), (0.1, -1.281_551_566), (0.001, -3.090_232_306)];
        for (p, z) in known {
            assert!((inverse_normal(p) - z).abs() < 1e-8, "{p}");
        }
    }

    #[test]
    fn the_midrank_scale_is_monotone_centred_and_capped() {
        let values: Vec<u8> = (0..1000).map(|i| 40 + (i % 41) as u8).collect();
        let t = midrank_table(&values);
        for v in 1..100 {
            assert!(t[v] > t[v - 1] || t[v] == 4.0 || t[v] == -4.0, "monotone at {v}");
        }
        assert!(t[60].abs() < 0.05, "the median value sits near 0: {}", t[60]);
        assert!(t[99] <= 4.0 && t[0] >= -4.0);
        // The tail beyond the population keeps rising, more gently.
        assert!(t[90] > t[80] && t[90] - t[80] < 10.0 * (t[80] - t[79]));
    }

    #[test]
    fn seeding_blends_ea_toward_the_position_and_draws_once() {
        let rows = rows();
        let reference = Reference::build("test-manifest", &rows);
        assert_eq!(reference.keepers, 40);
        assert_eq!(reference.outfielders, 400);
        let striker = rows.iter().find(|r| r.primary == Pos::ST && r.reference).unwrap();
        let dist = reference.seed_distribution(striker);
        // Finishing is a direct field, vision a proxy, bravery has no EA field.
        assert_eq!(dist[6].2, Source::Ea);
        assert_eq!(dist[12].2, Source::EaProxy);
        assert_eq!(dist[19].2, Source::Simulated);
        assert_eq!(dist[31].2, Source::Simulated, "outfielders get no keeping signal");
        // Strikers finish better than centre-backs, so the same EA finishing is shrunk
        // toward a higher prior for a striker.
        let cb = rows.iter().find(|r| r.primary == Pos::CB && r.reference).unwrap();
        assert!(reference.prior(Pos::ST, 6) > reference.prior(Pos::CB, 6) + 0.5);
        let as_cb = Parsed { primary: Pos::CB, ..striker.clone() };
        let shrink = reference.seed_distribution(&as_cb)[6].0;
        let gap = (1.0 - DIRECT) * (reference.prior(Pos::ST, 6) - reference.prior(Pos::CB, 6));
        assert!((dist[6].0 - shrink - gap).abs() < 1e-12);
        // The same seed draws the same player; another world draws another.
        let a = reference.seed(1, PersonId(9), striker);
        assert_eq!(a, reference.seed(1, PersonId(9), striker));
        assert_ne!(a.attributes.tech, reference.seed(2, PersonId(9), striker).attributes.tech);
        assert!(a.attributes.gk.is_none());
        assert_eq!(a.attributes.source(6), Source::Ea);
        assert_eq!(a.attributes.source(HEIGHT_SOURCE), Source::Simulated);
        assert!(matches!(a.seed, SeedProvenance::Ea { mapping: MAPPING_VERSION, .. }));
        let keeper = rows.iter().find(|r| r.primary == Pos::GK).unwrap();
        let k = reference.seed(1, PersonId(1), keeper);
        assert!(k.attributes.gk.is_some());
        assert_eq!(k.attributes.source(32), Source::Ea);
        // Listed alternates seed familiarity; others follow the adjacency prior.
        let c = reference.seed(1, PersonId(3), cb);
        assert_eq!(familiarity(&c, Pos::CB), 1.0);
        assert!((familiarity(&c, Pos::RB) - 0.95).abs() < 1e-12);
        assert!(familiarity(&c, Pos::ST) < 0.5);
    }

    #[test]
    fn a_missing_detailed_stat_falls_back_to_the_face_stat() {
        let rows = rows();
        let reference = Reference::build("m", &rows);
        let mut row = rows[1].clone();
        row.stats[s::SHORT_PASSING] = None;
        assert_eq!(reference.seed_distribution(&row)[0].2, Source::FaceFallback);
        row.face[2] = None;
        assert_eq!(reference.seed_distribution(&row)[0].2, Source::Simulated);
    }

    #[test]
    fn the_long_throw_playstyle_marks_a_specialist() {
        let rows = rows();
        let reference = Reference::build("m", &rows);
        assert_eq!(reference.seed_distribution(&rows[5])[11].2, Source::EaProxy);
        assert!(reference.seed_distribution(&rows[5])[11].0 > 1.0);
        assert!(reference.seed_distribution(&rows[7])[11].0 < 0.0);
    }

    #[test]
    fn canonical_rows_parse_and_reject_bad_values() {
        let line = r#"{"ea_id":7,"name":"A","reference":true,"positions":["CDM","CM"],
            "foot":"Left","weak_foot":4,"playstyles":["Long Throw"],
            "stats":{"short_passing":81,"gk_diving":9},"face":{"pas":80}}"#
            .replace('\n', "");
        let row = &read_rows(&line).unwrap()[0];
        let parsed = row.parse().unwrap();
        assert_eq!(parsed.primary, Pos::DM);
        assert_eq!(parsed.alternates, vec![Pos::CM]);
        assert_eq!(parsed.foot, Foot::Left);
        assert_eq!(parsed.long_throw, 1);
        assert_eq!(parsed.stats[s::SHORT_PASSING], Some(81));
        let mut bad = row.clone();
        bad.stats.insert("pace".into(), 50);
        assert_eq!(bad.parse().unwrap_err(), RowError::UnknownStat(7, "pace".into()));
        let mut bad = row.clone();
        bad.weak_foot = 6;
        assert_eq!(bad.parse().unwrap_err(), RowError::WeakFoot(7, 6));
    }
}
