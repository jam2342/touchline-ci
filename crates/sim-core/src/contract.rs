//! Contracts (spec 06 §5.11): each club's first-team wage bill, each player's share of
//! it, and how long his deal runs (model 1). Opening contracts are drawn once, when a
//! career is created, and kept as facts; from model 2 clubs renew them and players whose
//! contracts run out become free agents.
//!
//! Nothing here has a per-player source. The bills are priors on each league's
//! first-team wage bills, interpolated by the club's opening strength, and the shares come
//! from the public ability estimate (spec 06 §5.11's share model), fitted so the top
//! earner holds 9-12% of the bill and the median player 2.5-3.5% on the real squads.

use crate::fmath::Exact as _;
use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::positions::Pos;
use crate::{PersonId, SimInstant, TeamId};

/// Contracts model 4 (new careers): model 1's seeded opening contracts, renewed by the
/// clubs and, when they run out, ended: the player leaves as a free agent (model 2).
/// Model 3 fills a squad short of a side as soon as it is short, at the season's turn as
/// well as at a review, with as many signings as it takes; model 2 waited for the
/// reviews, two signings at a time, and model 2 careers keep that. Model 4 counts a
/// squad's available players, not its heads: one injured past `AVAILABLE_DAYS` leaves
/// the club short, and nobody signs a free agent who is. Model 3 careers keep heads.
/// Model 5 prices every new deal from the player's level now on his club's pay scale
/// (`world::wages`), where model 4 multiplied the last one, and wages wasted away.
/// Model 6 lets a player decide when to stop (spec 04 §5.20, `retires`): he tells his club
/// in the spring and goes on 1 July whatever is left of his contract. Clubs then keep a
/// man past the old ages while he is good enough for the side (`keeps_on`).
pub const MODEL: u8 = 6;

/// Spec 06 §8.6's `CONTRACT` subsystem.
pub(crate) const SUB_CONTRACT: u16 = 0x0604;
/// Draw kinds under `SUB_CONTRACT`.
pub(crate) const BILL: u16 = 1;
pub(crate) const WAGE: u16 = 2;
pub(crate) const LENGTH: u16 = 3;

/// One contract: the player is employed by `team` from `signed` until `expires` (the end
/// of 30 June, 1 July at midnight in London) at `weekly` pounds a week, all in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Contract {
    pub person: PersonId,
    pub team: TeamId,
    pub signed: SimInstant,
    pub expires: SimInstant,
    pub weekly: u32,
}

/// A league's first-team player wage bills, in £m a season: the weakest club's and the
/// strongest's (*prior*: published 2023/24-2024/25 accounts put Premier League staff costs
/// at about £90m-£410m, of which first-team players are roughly three quarters; the other
/// leagues are scaled from the same sources). Spec 08's packs will carry each club's own.
/// The English world's Championship and League One pool (`tier` 2 and 3) are priors from
/// the same accounts: Championship wage bills run from about £10m to £85m, parachute
/// clubs at the top, and League One's from about £3m to £25m.
pub fn bills(league: Option<&str>, tier: u8) -> (f64, f64) {
    match (league, tier) {
        (Some(crate::ENGLAND), 2) => return (8.0, 65.0),
        (Some(crate::ENGLAND), 3) => return (2.0, 18.0),
        // League Two, the pool below a three-tier English world (M4c P1): published
        // accounts put its wage bills at about £1.5m-£8m, parachute-free (*prior*).
        (Some(crate::ENGLAND), 4) => return (1.0, 6.0),
        // The German divisions below the Bundesliga (M4c P2, *prior*): staff costs in the
        // DFL's and DFB's published season reports put 2. Bundesliga squads at about
        // £8m-£45m, the 3. Liga's at £2.5m-£10m and the leading Regionalliga clubs' below.
        (Some(crate::GERMANY), 2) => return (8.0, 45.0),
        (Some(crate::GERMANY), 3) => return (2.5, 10.0),
        (Some(crate::GERMANY), 4) => return (0.8, 4.0),
        // The French ones (M4c P3, *prior*): the DNCG's published accounts put Ligue 2
        // squads at about £3m-£30m; the National's and the fourth tier's sit well below.
        (Some(crate::FRANCE), 2) => return (3.5, 28.0),
        (Some(crate::FRANCE), 3) => return (1.2, 6.0),
        (Some(crate::FRANCE), 4) => return (0.5, 2.5),
        // Spain's (M4c P4, *prior*): LaLiga's published squad cost limits put the Segunda at
        // about £3m-£25m; Primera Federación's budgets run from under £1m to about £5m.
        (Some(crate::SPAIN), 2) => return (3.0, 25.0),
        (Some(crate::SPAIN), 3) => return (0.6, 5.0),
        (Some(crate::SPAIN), 4) => return (0.25, 1.5),
        // Turkey's (M4c P5, *prior*): no club accounts below the Süper Lig were found.
        (Some(crate::TURKEY), 2) => return (1.5, 14.0),
        (Some(crate::TURKEY), 3) => return (0.4, 3.0),
        (Some(crate::TURKEY), 4) => return (0.2, 1.0),
        // Italy's (M4c P6, *prior*): published accounts put Serie B squads at about £5m-£35m
        // and Serie C's at £1m-£8m; Serie D is amateur, its leading clubs well under £2m.
        (Some(crate::ITALY), 2) => return (4.5, 32.0),
        (Some(crate::ITALY), 3) => return (0.8, 6.5),
        (Some(crate::ITALY), 4) => return (0.25, 1.2),
        _ => {}
    }
    match league {
        Some("la-liga" | crate::SPAIN) => (15.0, 320.0),
        Some("serie-a" | crate::ITALY) => (15.0, 240.0),
        Some("bundesliga" | crate::GERMANY) => (20.0, 300.0),
        Some("ligue-1" | crate::FRANCE) => (12.0, 330.0),
        Some("super-lig" | crate::TURKEY) => (6.0, 110.0),
        _ => (55.0, 330.0),
    }
}

/// How the bill rises with strength: `low·(high/low)^(p^BILL_CURVE)` at strength
/// percentile `p`, so the top few clubs stand clear of the rest, as in every league.
pub const BILL_CURVE: f64 = 1.6;
/// The spread of a club's bill about its strength's (log sd).
pub const BILL_SD: f64 = 0.10;

/// A club's first-team wage bill, in £ a season, at strength percentile `p` (0 the
/// weakest, 1 the strongest) and with its own draw `z`.
pub fn bill(range: (f64, f64), p: f64, z: f64) -> f64 {
    let (low, high) = range;
    1e6 * low * (high / low).exact_powf(p.clamp(0.0, 1.0).exact_powf(BILL_CURVE)) * (BILL_SD * z).exact_exp()
}

/// Spec 06 §5.11's share model: `share ∝ exp(η·ẑ)`, with ẑ the public level
/// (`(estimate − 10.5)/3`), less for young players on their first deals, and an
/// individual draw for everything the estimate doesn't see. Fitted on the six leagues'
/// real squads (14 Dec 2026): the top earner holds 9.9-11.3% of a bill and the median
/// player 3.0-3.5%, inside spec 06's 9-12% and 2.5-3.5%. Generated squads have 21
/// players, so their mean share is 4.8% and the median 4.3%; their top earner 11.1%.
pub const ETA: f64 = 0.8;
/// Log wage lost per year under `YOUNG` (first professional deals).
pub const YOUTH: f64 = 0.20;
pub const YOUNG: f64 = 23.0;
/// The individual spread (log sd) of a wage about the share model.
pub const WAGE_SD: f64 = 0.30;

/// A player's wage score: the log of his share before normalising.
pub fn score(estimate: u8, age: f64, z: f64) -> f64 {
    let level = (f64::from(estimate) - 10.5) / 3.0;
    ETA * level - YOUTH * (YOUNG - age).max(0.0) + WAGE_SD * z
}

/// Shares of the bill from scores.
pub fn shares(scores: &[f64]) -> Vec<f64> {
    let top = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let weights: Vec<f64> = scores.iter().map(|s| (s - top).exact_exp()).collect();
    let total: f64 = weights.iter().sum();
    weights.iter().map(|w| w / total).collect()
}

/// A weekly wage in whole pounds, rounded to £100 (to £1,000 above £20,000).
pub fn weekly(annual: f64) -> u32 {
    let week = annual / 52.0;
    let step = if week >= 20_000.0 { 1_000.0 } else { 100.0 };
    ((week / step).round() * step).max(step) as u32
}

/// Seasons left on an opening contract, 1 for one ending this coming 30 June: uniform
/// over 1-5 under 24, 1-4 at 24-28, 1-3 at 29-32 and 1-2 from 33 (*prior*; the real
/// spread of expiry years in a squad is close to flat). A minor's contract runs at most
/// three years (spec 06 §5.11, before the 2027 rule).
pub fn opening_seasons(age: f64, unit: f64) -> u16 {
    let most = match age {
        a if a < 18.0 => 3.0,
        a if a < 24.0 => 5.0,
        a if a < 29.0 => 4.0,
        a if a < 33.0 => 3.0,
        _ => 2.0,
    };
    1 + (unit * most).floor().min(most - 1.0) as u16
}

/// The end of the 30 June closing the season in progress at `at` (the coming one from
/// July on), `seasons − 1` years later: 1 July at midnight in London, when the season
/// turns. A contract covers every moment before it.
pub fn expiry(at: SimInstant, seasons: u16) -> SimInstant {
    let local = at.to_london().date();
    let ending = if local.month() >= 7 { local.year() + 1 } else { local.year() };
    let date = NaiveDate::from_ymd_opt(ending + i32::from(seasons) - 1, 7, 1).expect("1 July");
    crate::calendar::instant(date.and_hms_opt(0, 0, 0).expect("a time"))
}

/// The last day a contract covers, for display: the day before it expires.
pub fn last_day(expires: SimInstant) -> SimInstant {
    SimInstant::from_seconds(expires.seconds() - 1)
}

/// Spec 06 §8.6's `NEG` subsystem: the player's side of a negotiation.
pub(crate) const SUB_NEG: u16 = 0x0601;
/// Draw kinds under `SUB_NEG`.
pub(crate) const MOOD: u16 = 1;
/// Draw kinds under `SUB_CONTRACT` from model 2.
pub(crate) const RENEWAL_LENGTH: u16 = 4;
pub(crate) const RETIREMENT: u16 = 5;

/// A player's role in his squad, by the staff's estimate: the first eleven, the rest of
/// a matchday squad, or a reserve.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Role {
    First,
    Rotation,
    Reserve,
}

impl Role {
    pub fn of(rank: usize) -> Self {
        match rank {
            0..11 => Self::First,
            11..18 => Self::Rotation,
            _ => Self::Reserve,
        }
    }

    /// Months before expiry the club opens talks (spec 06 §5.11's triggers: 18 for key
    /// and first-choice players, 12 for rotation, 9 for backups).
    pub fn trigger_months(self) -> f64 {
        match self {
            Self::First => 18.0,
            Self::Rotation => 12.0,
            Self::Reserve => 9.0,
        }
    }
}

/// A club tries again this many months after an offer is turned down, up to `ATTEMPTS`
/// offers on one contract.
pub const RETRY_MONTHS: f64 = 4.0;
pub const ATTEMPTS: u32 = 3;
/// Each new attempt adds this to the raise.
pub const RAISE_STEP: f64 = 0.04;

/// Whether the club wants to keep a player whose contract is running down (spec 06
/// §5.11's `V_renew ≥ V_free`, M4 form: no valuation yet). It keeps its first eleven to
/// 34, its rotation to 31 and its reserves only while they are prospects (under 24), and
/// always its two best keepers to 36.
pub fn keeps(role: Role, age: f64, keeper_rank: Option<usize>) -> bool {
    if keeper_rank.is_some_and(|rank| rank < 2) && age < 36.0 {
        return true;
    }
    match role {
        Role::First => age < 34.0,
        Role::Rotation => age < 31.0,
        Role::Reserve => age < 24.0,
    }
}

/// `keeps` from model 6: a man in the first eleven at any age, and one of the squad to 33.
/// He decides when to stop, not his birthday; a man past his best is out of the eleven.
pub fn keeps_on(role: Role, age: f64, keeper_rank: Option<usize>) -> bool {
    keeper_rank.is_some_and(|rank| rank < 2) || match role {
        Role::First => true,
        Role::Rotation => age < 33.0,
        Role::Reserve => age < 24.0,
    }
}

/// What a player over 30 weighs when he decides whether to play on (spec 04 §5.20).
#[derive(Clone, Copy, Debug)]
pub struct Veteran {
    pub age: f64,
    pub position: Pos,
    /// The share of his club's league matches this season he has started.
    pub started: f64,
    /// Whether an injury has cost him 90 days or more in the last year.
    pub hurt: bool,
    /// 0 to 1, 0.5 for the usual man.
    pub ambition: f64,
}

/// The youngest a player with a club thinks of stopping.
pub const VETERAN: f64 = 30.0;
/// An injury that long in the last year weighs on it.
pub const HURT_DAYS: i64 = 90;

/// The chance that he stops at the season's end: 4% at 33, 9% at 35, 18% at 37 and 34% at
/// 39 for a full-back who starts under half the matches; keepers three years later
/// (*priors*, spec 04 §5.20, which has no published source for them either).
pub fn retires(v: &Veteran) -> f64 {
    if v.age < VETERAN {
        return 0.0;
    }
    let place = match v.position {
        Pos::GK => -1.4,
        Pos::CB => -0.5,
        Pos::RM | Pos::LM | Pos::RW | Pos::LW | Pos::CF | Pos::ST => 0.2,
        _ => 0.0,
    };
    let z = -3.2 + 0.42 * (v.age - 33.0) + place
        + if v.hurt && v.age >= 31.0 { 0.6 } else { 0.0 }
        - if v.started >= 0.5 { 0.35 } else { 0.0 }
        - 0.6 * (v.ambition - 0.5);
    1.0 / (1.0 + libm::exp(-z))
}

/// A player who has told his club he stops at the season's end.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Farewell {
    pub person: PersonId,
    pub at: SimInstant,
    /// What he will be if he goes into coaching (spec 09 §5.16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coach: Option<crate::staff::Coach>,
}

/// Draw kind under `SUB_CONTRACT`: whether a veteran stops in a year, and in which week of
/// that spring he says so.
pub(crate) const FAREWELL: u16 = 9;
/// He says so at one of this many Monday reviews from 1 March.
pub(crate) const FAREWELL_WEEKS: usize = 8;

/// Seasons on a renewal (spec 06 §5.11's length rule): 1 from 33, 2-3 at 29-32, 3-5 at
/// 24-28 and 4-5 under 24, at most three for minors.
pub fn renewal_seasons(age: f64, unit: f64) -> u16 {
    let (low, high) = match age {
        a if a < 18.0 => (3, 3),
        a if a < 24.0 => (4, 5),
        a if a < 29.0 => (3, 5),
        a if a < 33.0 => (2, 3),
        _ => (1, 1),
    };
    low + (unit * f64::from(high - low + 1)).floor().min(f64::from(high - low)) as u16
}

/// The raise a club offers on attempt `attempt` (0 first), as a multiple of the current
/// wage: young players' wages rise fastest, older ones' fall, the first eleven earn a
/// premium, and in the final year the player's leverage adds spec 06 §5.11's free-agency
/// share (`f_free`, 0.25 of a fee saved: about 5% on the wage). Fitted to spec 06's
/// median renewal uplift of +5-25%.
pub fn raise(age: f64, role: Role, final_year: bool, attempt: u32) -> f64 {
    let by_age = match age {
        a if a < 21.0 => 1.35,
        a if a < 24.0 => 1.20,
        a if a < 28.0 => 1.08,
        a if a < 31.0 => 1.00,
        _ => 0.90,
    };
    let role = if role == Role::First { 1.03 } else { 1.0 };
    let leverage = if final_year { 1.05 } else { 1.0 };
    by_age * role * leverage * (1.0 + RAISE_STEP * f64::from(attempt))
}

/// How far a renewal moves the old wage towards the fair one (model 5, *prior*: a club
/// neither ignores what he earns nor holds him to it).
pub const REBASE: f64 = 0.7;
/// The most a renewal cuts or raises a wage by (model 5), as multiples of it.
pub const REBASED: (f64, f64) = (0.6, 3.0);

/// The weekly wage a club offers on a renewal from model 5: most of the way from the old
/// wage to the fair one, with the final year's leverage and more on each attempt.
pub fn renewal_wage(now: f64, fair: f64, final_year: bool, attempt: u32) -> f64 {
    let leverage = if final_year { 1.05 } else { 1.0 };
    let rebased = (fair.max(1.0) / now.max(1.0)).exact_powf(REBASE).clamp(REBASED.0, REBASED.1);
    now * rebased * leverage * (1.0 + RAISE_STEP * f64::from(attempt))
}

/// What a move to another division does to every wage at the club (model 5, spec 06
/// §6.6's promotion rises and relegation cuts, *prior*: no public contract states its
/// clause; reported ones run from a fifth to a half in the top division). A club's deals
/// all carry its division's standard clause.
pub fn division_clause(from: u8, to: u8) -> f64 {
    match (from, to) {
        (1, to) if to > 1 => 0.6,
        (from, to) if to > from => 0.7,
        (from, 1) if from > 1 => 1.25,
        (from, to) if to < from => 1.15,
        _ => 1.0,
    }
}

/// The player's lean towards staying, before the offer (spec 06 §5.9 in log-wage
/// points, M4 form): minutes matter (a reserve wants to play), older players value the
/// security. Fitted so 55-70% of expiring first-team contracts are renewed.
pub const STAY: [f64; 3] = [-0.2, -0.35, -0.6];
pub const SECURITY: f64 = 0.45;
/// How much a raise counts against the lean (per log point).
pub const PAY: f64 = 2.5;
/// The spread of a player's mood (logistic scale `τ` in the lean's units).
pub const MOOD_SCALE: f64 = 0.6;

/// Whether the player signs: his lean, the offer and his mood for this contract
/// (`unit`, drawn once per contract so a retry can't re-roll it) clear zero.
pub fn accepts(role: Role, age: f64, raise: f64, unit: f64) -> bool {
    let unit = unit.clamp(1e-9, 1.0 - 1e-9);
    let mood = MOOD_SCALE * (unit / (1.0 - unit)).exact_ln();
    let security = if age >= 30.0 { SECURITY } else { 0.0 };
    STAY[role as usize] + security + PAY * raise.exact_ln() + mood > 0.0
}

/// A free agent's asking wage falls 2% a week unsigned, to 35% off (spec 06 §5.16).
pub const ASK_DECAY: f64 = 0.02;
pub const ASK_FLOOR: f64 = 0.35;
/// A club's weekly bill may grow to 110% of its opening bill through signings.
pub const PAYROLL_CEILING: f64 = 1.10;
/// Signings a club makes at most at one review.
pub const SIGNINGS_PER_REVIEW: usize = 2;
/// From model 4, a player the staff expect back within this many days still counts
/// towards a squad's two keepers and fourteen outfielders; one out for longer does not.
pub const AVAILABLE_DAYS: i64 = 14;
/// The places a signing must beat to walk into the side, by position (keeper, defence,
/// midfield, attack): the keeper, the fourth defender, the third midfielder and forward.
pub const STARTERS: [usize; 4] = [1, 4, 3, 3];
/// The chance a free agent agrees to join: likelier where he would start.
pub const JOIN_STARTER: f64 = 0.85;
pub const JOIN_SQUAD: f64 = 0.6;
/// Draw kind under `SUB_NEG`: a free agent's mood towards one club in one season.
pub(crate) const SIGNING_MOOD: u16 = 2;

/// The age a player retires at if he is without a club (33-38, *prior*).
pub fn retirement_age(unit: f64) -> f64 {
    33.0 + 5.0 * unit
}

/// A free agent unsigned this many weeks has left the league: retired, or found a club
/// abroad (*prior*; M4 has no other leagues to move him to).
pub const GONE_WEEKS: f64 = 26.0;

/// The manager's own offers (spec 06 §5.11 for renewals, §5.16 for free agents), and
/// whether the assistant handles the managed club's contracts. Kept as dated facts in
/// the managed club's settings; each offer is answered at the first review after it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Negotiations {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub offers: Vec<Offer>,
    /// From each moment, whether the assistant renews and signs for the managed club
    /// (`true` until the manager takes over).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assistant: Vec<(SimInstant, bool)>,
}

impl Negotiations {
    pub fn is_empty(&self) -> bool {
        self.offers.is_empty() && self.assistant.is_empty()
    }

    /// Whether the assistant handled the managed club's contracts at a review at `at`:
    /// a change made at that very moment counts from the next one.
    pub fn assistant_at(&self, at: SimInstant) -> bool {
        self.assistant.iter().rev().find(|(from, _)| *from < at).is_none_or(|&(_, on)| on)
    }
}

/// One offer the manager made.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub at: SimInstant,
    pub person: PersonId,
    pub kind: OfferKind,
    /// £ a week.
    pub weekly: u32,
    /// Seasons from the one under way (1 ends this coming 30 June).
    pub seasons: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OfferKind {
    /// A new contract for a player at the club.
    Renew,
    /// A contract for a free agent.
    Sign,
}

/// The longest contract a player may sign: five seasons, three for a minor (spec 06
/// §5.11).
pub fn longest(age: f64) -> u16 {
    if age < 18.0 { 3 } else { 5 }
}

/// A free agent's chance of joining at `weekly` against his `ask`, from `base` (where he
/// would start or not): paying above the ask persuades him, and half as much again
/// again always does.
pub fn join_chance(base: f64, weekly: f64, ask: f64) -> f64 {
    if weekly < ask {
        return 0.0;
    }
    base + (1.0 - base) * (2.0 * (weekly / ask.max(1.0) - 1.0)).min(1.0)
}

/// Each season the payroll ceiling grows by this much (wage inflation, *prior*).
pub const CEILING_GROWTH: f64 = 0.06;
/// Academy graduates each club adds to its squad at the turn of a season.
pub const YOUTH_INTAKE: usize = 2;
/// Graduates' and outside signings' level about the club's (latent z, with its spread).
pub const YOUTH_LEVEL: (f64, f64) = (-1.3, 0.5);
pub const OUTSIDE_LEVEL: (f64, f64) = (-0.3, 0.35);
/// The same from model 5, about the club's opening level: fitted with development on
/// (`diag_long_career`) so that graduates, who are nine players in ten after a dozen
/// seasons, keep the leagues at the standard they opened at. At model 4's levels the
/// mean estimate rises two points in twelve seasons.
pub const YOUTH_LEVEL_5: (f64, f64) = (-2.1, 0.5);
/// The same under development model 3, where he has 0.6 as far to grow (**fitted** in the
/// same way: over 14 seasons squads keep their standard and their wages).
pub const YOUTH_LEVEL_D3: (f64, f64) = (-1.37, 0.25);
pub const OUTSIDE_LEVEL_5: (f64, f64) = (-0.7, 0.35);
/// Draw kinds under `SUB_CONTRACT` for players who join a career: their age, level and
/// estimate, and their wage.
pub(crate) const JOIN_AGE: u16 = 6;
pub(crate) const JOIN_LEVEL: u16 = 7;
pub(crate) const JOIN_WAGE: u16 = 8;

/// Whether `contract` is in force at `at`: signed, not run out, and not ended early by
/// his leaving (his `releases`, `World::releases`).
pub(crate) fn in_force(contract: &Contract, at: SimInstant, releases: Option<&Vec<SimInstant>>) -> bool {
    contract.signed <= at
        && at < contract.expires
        && !releases.is_some_and(|left| left.iter().any(|&t| contract.signed < t && t <= at))
}

/// Players created during a career: academy graduates and signings from outside the
/// league. Their ids sit above every pack's (`club · 100 + n`): bit 40 marks them, bit
/// 39 an outside signing, then the season, the club and a counter.
const JOINER: u64 = 1 << 40;
const OUTSIDE: u64 = 1 << 39;

/// The id of the `k`th player of its kind to join `team` in `season`.
pub fn joiner_id(outside: bool, season: u16, team: TeamId, k: u8) -> PersonId {
    PersonId(JOINER | if outside { OUTSIDE } else { 0 } | u64::from(season) << 24 | (team.0 & 0xffff) << 8 | u64::from(k))
}

/// The first club of a generated player, by his id.
pub(crate) fn first_club(person: PersonId) -> TeamId {
    TeamId(if person.0 & JOINER != 0 { person.0 >> 8 & 0xffff } else { person.0 / 100 })
}

/// Whether a player joined during the career from outside the league, by his id; `None`
/// for anyone else.
pub fn joined_from_outside(person: PersonId) -> Option<bool> {
    (person.0 & JOINER != 0).then_some(person.0 & OUTSIDE != 0)
}

/// A joiner's age when he joined: 16.5-18 for a graduate, 20-31 for an outside signing
/// (`World::foreign_age` for one from a club abroad, from market model 14).
pub fn join_age(unit: f64, outside: bool) -> f64 {
    if outside { 20.0 + 11.0 * unit } else { 16.5 + 1.5 * unit }
}

/// Whether the transfer window is open at `at`: 1 July-31 August and January, in London.
pub fn window_open(at: SimInstant) -> bool {
    matches!(at.to_london().date().month(), 1 | 7 | 8)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Spec 04 §5.20's table, worked from its formula: 4, 9, 18, 34 and 54% for an
    /// outfield player at 33 to 41, 5% for a keeper at 37. Each year costs the same odds.
    #[test]
    fn veterans_stop_as_the_spec_has_them() {
        let man = |age, position| Veteran { age, position, started: 0.0, hurt: false, ambition: 0.5 };
        for (age, percent) in [(33.0, 4.0), (35.0, 9.0), (37.0, 18.0), (39.0, 34.0), (41.0, 54.0)] {
            let chance = 100.0 * retires(&man(age, Pos::CM));
            assert!((chance - percent).abs() < 0.5, "{age}: {chance}");
        }
        assert!((100.0 * retires(&man(37.0, Pos::GK)) - 5.0).abs() < 0.5);
        assert_eq!(retires(&man(29.9, Pos::ST)), 0.0);
        let odds = |v: &Veteran| retires(v) / (1.0 - retires(v));
        for position in crate::positions::ALL {
            for tenth in 310..420 {
                let now = man(f64::from(tenth) / 10.0, position);
                let next = Veteran { age: now.age + 1.0, ..now };
                assert!((odds(&next) / odds(&now) - libm::exp(0.42)).abs() < 1e-9);
                assert!(odds(&Veteran { hurt: true, ..now }) > odds(&now));
                assert!(odds(&Veteran { started: 0.5, ..now }) < odds(&now));
                assert!(odds(&Veteran { ambition: 0.9, ..now }) < odds(&now));
            }
        }
        // Whoever the old rule kept is kept.
        for tenth in 160..420 {
            for role in [Role::First, Role::Rotation, Role::Reserve] {
                for rank in [None, Some(0), Some(1), Some(2)] {
                    let age = f64::from(tenth) / 10.0;
                    assert!(keeps_on(role, age, rank) || !keeps(role, age, rank), "{role:?} at {age}");
                }
            }
        }
    }

    #[test]
    fn opening_lengths_follow_the_age_bands() {
        assert_eq!(opening_seasons(20.0, 0.0), 1);
        assert_eq!(opening_seasons(20.0, 0.999), 5);
        assert_eq!(opening_seasons(26.0, 0.999), 4);
        assert_eq!(opening_seasons(31.0, 0.999), 3);
        assert_eq!(opening_seasons(34.0, 0.999), 2);
        assert_eq!(opening_seasons(34.0, 1.0), 2);
        assert_eq!(opening_seasons(17.0, 0.999), 3);
    }

    #[test]
    fn contracts_end_on_30_june() {
        let august = crate::calendar::instant(
            NaiveDate::from_ymd_opt(2026, 8, 15).unwrap().and_hms_opt(12, 0, 0).unwrap(),
        );
        let end = last_day(expiry(august, 1)).to_london();
        assert_eq!((end.year(), end.month(), end.day()), (2027, 6, 30));
        // Signed on the last day of a season, a one-season deal still ends after it.
        let last = SimInstant::from_seconds(expiry(august, 1).seconds() - 1);
        assert!(expiry(last, 1) > last);
        let march = crate::calendar::instant(
            NaiveDate::from_ymd_opt(2027, 3, 1).unwrap().and_hms_opt(12, 0, 0).unwrap(),
        );
        assert_eq!(expiry(march, 3).to_london().year(), 2029);
    }

    #[test]
    fn renewals_follow_the_length_rule_and_the_mood_holds() {
        assert_eq!(renewal_seasons(34.0, 0.9), 1);
        assert_eq!(renewal_seasons(30.0, 0.0), 2);
        assert_eq!(renewal_seasons(30.0, 0.99), 3);
        assert_eq!(renewal_seasons(26.0, 0.99), 5);
        assert_eq!(renewal_seasons(20.0, 0.0), 4);
        assert_eq!(renewal_seasons(17.0, 0.99), 3);
        // A better offer can only win a player over, never lose him.
        for unit in [0.05, 0.3, 0.5, 0.7, 0.95] {
            let first = accepts(Role::Rotation, 26.0, raise(26.0, Role::Rotation, false, 0), unit);
            let last = accepts(Role::Rotation, 26.0, raise(26.0, Role::Rotation, true, 2), unit);
            assert!(!first || last);
        }
    }

    #[test]
    fn shares_sum_to_one_and_rise_with_the_estimate() {
        let s = shares(&[score(15, 27.0, 0.0), score(10, 27.0, 0.0), score(10, 19.0, 0.0)]);
        assert!((s.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        assert!(s[0] > s[1] && s[1] > s[2]);
    }

    /// A renewal goes most of the way to the fair wage, up or down, and settles there.
    #[test]
    fn renewals_settle_at_the_fair_wage() {
        assert_eq!(renewal_wage(10_000.0, 10_000.0, false, 0), 10_000.0);
        assert!((renewal_wage(10_000.0, 10_000.0, true, 1) - 10_920.0).abs() < 1e-6);
        let up = renewal_wage(10_000.0, 20_000.0, false, 0);
        assert!(up > 16_000.0 && up < 16_500.0, "{up}");
        assert_eq!(renewal_wage(10_000.0, 1_000.0, false, 0), 6_000.0);
        assert_eq!(renewal_wage(1_000.0, 100_000.0, false, 0), 3_000.0);
        for start in [2_000.0, 50_000.0] {
            let settled = (0..12).fold(start, |now, _| renewal_wage(now, 10_000.0, false, 0));
            assert!((settled - 10_000.0).abs() < 10.0, "{settled}");
        }
    }
}
