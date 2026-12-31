//! What a player is worth to a club, and what he costs (spec 06 §5.5-§5.9 and spec 05
//! §5.16, in the forms the market step uses; `planning/m5-market-plan.md`). Pure
//! arithmetic on public estimates: `world::market` reads the squads and settles the deals.
//!
//! One function, `keep`, values having a player: the league points he adds, less his
//! wages, plus what he would sell for later. A buyer's ceiling and a seller's floor are
//! both that function, so neither side has a rule the other lacks.
//!
//! Every number here is a *prior* unless it says where it was fitted.

use crate::fmath::Exact as _;
pub mod agents;
pub mod country;
pub mod fifa;
pub mod permits;

use chrono::{Months, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::finance::approval::Because;
use crate::finance::deal::Instalment;
use crate::finance::money::Pence;
use crate::{PersonId, SimInstant, TeamId};

/// The market model new careers get: 2 adds clubs abroad (step T3) to model 1's English
/// clubs, 3 loans (T4), 4 agents, clauses, medicals and deadline day (T5), 5 squad lists,
/// homegrown players and work permits (T6), 6 academies that bring up mostly English players
/// and boards that spend what the club can spare (T7), 7 each country's own prices, 8 FIFA's
/// shares of a fee and its rules for the young (T8), 9 a January as quiet as in life (T9)
/// and cover on the day for a club that its recalls leave short of a side, and 10 players who
/// sign elsewhere before their contracts are up, and free ones from abroad (T10), and 11 squads
/// counted by their men of 21 or more, as a squad list is (T11), and 12 contracts, prices
/// and men abroad fitted to each country, and clubs that seldom hear of far divisions (T12),
/// and 13 clubs that want a player more the more money they have left (T13), and 14 men
/// abroad as old as those each country's clubs really sign (T14), and 15 clubs that leave a
/// man out of a full list for a better one (T15).
pub const MODEL: u8 = 15;

/// Spec 06 §8.6's market subsystem, and its draw kinds.
pub(crate) const SUB_MARKET: u16 = 0x0605;
/// Whether a club works on a signing this Monday.
pub(crate) const ACT: u16 = 1;
/// Whether a player is on a club's list this window.
pub(crate) const NOTICE: u16 = 2;
/// A club's own view of another club's player.
pub(crate) const VIEW: u16 = 3;
/// Where in the bargaining range a price lands.
pub(crate) const PRICE: u16 = 4;
/// A player's ambition, and his mood towards one club in one window.
pub(crate) const AMBITION: u16 = 5;
pub(crate) const MOOD: u16 = 6;
pub(crate) const LENGTH: u16 = 7;
/// A player on offer from abroad: his club, place and contract, his level, and wages there.
pub(crate) const ABROAD: u16 = 8;
pub(crate) const ABROAD_LEVEL: u16 = 9;
pub(crate) const ABROAD_WAGE: u16 = 10;
/// Whether a club looks for a loan this Monday, and whether it has seen a player for one.
pub(crate) const LOOKS: u16 = 11;
pub(crate) const LOAN_NOTICE: u16 = 12;
/// Whether a club looks this Monday for men whose contracts are ending, whether it has seen
/// one, and whether and when a club abroad calls him.
pub(crate) const AHEAD: u16 = 19;
pub(crate) const AHEAD_NOTICE: u16 = 20;
pub(crate) const AHEAD_ABROAD: u16 = 21;

/// Players clubs abroad would sell in a window, for each English club (*prior*), and how
/// far they lean to the big clubs' level (the power of the draw of a club's rank).
pub const FOREIGN: usize = 14;
pub const FOREIGN_SKEW: f64 = 1.6;
/// Their level about that club's best fourteen, mean and sd in points of estimate.
pub const FOREIGN_LEVEL: (f64, f64) = (-0.6, 1.6);
/// The same at 27, from model 11, which takes off what a younger or an older man is usually
/// short of that (*fitted*: the best players here stay as good as they opened, and as many
/// points clear, over fourteen seasons).
pub const FOREIGN_LEVEL_11: (f64, f64) = (-0.85, 1.6);
/// What clubs abroad pay for the same player, against England.
pub const FOREIGN_PAY: f64 = 0.75;
/// How often a club looks, from the day it may to the end of June, for men whose contracts
/// are ending, and the share of them it knows (*priors*): it is no secret who is out of
/// contract, so more than the third it knows of the rest.
pub const LOOKS_AHEAD: f64 = 0.6;
pub const KNOWN_AHEAD: f64 = 0.6;
/// From market model 12, how much a club hears of a man no, one, two and three divisions away,
/// against one in its own, to buy him or to borrow him (**fitted** in six countries, with
/// `diag_world_health`'s moves by division, to Transfermarkt's from 2022/23 to 2025/26: outside
/// Turkey half a man to three a season go from a top division to the third, where 8 to 15 go to
/// the second, and 1 to 16 on loan, where 15 to 43 do).
pub const HEARD: [f64; 4] = [1.0, 1.0, 0.1, 0.05];
pub const HEARD_LOANS: [f64; 4] = [1.0, 1.0, 0.2, 0.05];
/// The chance a club abroad wants a player in the last six months of his contract (*prior*).
pub const SUITORS_AHEAD: f64 = 0.15;
/// The least they take for him, as a share of what they ask (`country::Country::abroad`).
pub const FOREIGN_FLOOR: f64 = 0.85;
/// The share of players here a club abroad would buy in a window (*prior*), the spread of
/// what it goes to against the usual fee, whose mean is `country::Country::abroad`'s, and
/// what it pays against his wage now (log mean and sd).
pub const SUITORS: f64 = 0.07;
pub const SUITOR_FEE: f64 = 0.30;
pub const SUITOR_PAY: (f64, f64) = (-0.05, 0.30);

/// League points a season that one more point of estimate is worth across a whole eleven,
/// shared over its places (spec 02's slope: about 7.5 a season for the side).
pub const POINTS: f64 = 7.5 / 11.0;
/// The share of a season's football his place in the side plays, and his cover.
pub const STARTER: f64 = 0.85;
pub const COVER: f64 = 0.15;
/// The same for a goalkeeper, who is hardly rotated.
pub const KEEPER: f64 = 0.96;

/// One league point's worth, as a share of the club's yearly football revenue. Clubs
/// spend about three quarters of it on wages and fees, for a side some 28 points a season
/// better than one picked up for nothing. That is about £6m a point at a mid-table Premier
/// League club, the top of spec 06 §5.6's worked range (£3.1m in the safe middle, £5.6m
/// in a relegation fight).
pub const POINT_SHARE: f64 = 0.026;
/// What a season's wait takes off a pound.
pub const DISCOUNT: f64 = 0.90;
/// What a later sale brings after its costs, and the chance it happens.
pub const RESALE: f64 = 0.85 * 0.9;
/// The longest a club looks ahead before it would sell him on, in years.
pub const HOLD: f64 = 3.0;
/// The chance a contract still running down is renewed, so its last year is not the end.
pub const RENEWS: f64 = 0.6;

/// The usual fee for a 27-year-old of estimate 10.5 with three years left, in £, and how
/// it grows with each step of latent level (3 points of estimate). Spec 05 has two terms
/// here, a seller's-market base and a slope of 0.65; one steeper slope over the whole
/// English scale stands in for both.
pub const BASE_FEE: f64 = 2.5e6;
pub const LEVEL_FEE: f64 = 1.25;
/// The spread of fees about the usual one (log sd).
pub const FEE_SD: f64 = 0.20;
/// The least a club bothers to sell for.
pub const LEAST_FEE: f64 = 25_000.0;
/// No club can hold out past this many times the usual fee: it would find another.
pub const FLOOR_CAP: f64 = 1.5;
/// A club parts with a first-choice player in January only for this much more.
pub const MIDSEASON: f64 = 1.4;
/// The same from model 9.
pub const MIDSEASON_9: f64 = 1.7;
/// The agent's fee and other costs of a signing, as a share of the fee, before market
/// model 4 (`agents::Agent::rate`).
pub const AGENT: f64 = 0.08;

/// Spec 05 §5.16's age curve, in log fee relative to 27; a keeper ages two years later.
pub fn age_curve(age: f64, keeper: bool) -> f64 {
    const KNOTS: [(f64, f64); 10] = [
        (17.0, 1.00), (19.0, 0.85), (21.0, 0.60), (23.0, 0.35), (25.0, 0.12),
        (27.0, 0.0), (29.0, -0.20), (31.0, -0.55), (33.0, -1.00), (35.0, -1.60),
    ];
    let age = if keeper { age - 2.0 } else { age };
    if age <= KNOTS[0].0 {
        return KNOTS[0].1;
    }
    for pair in KNOTS.windows(2) {
        let ((a, fa), (b, fb)) = (pair[0], pair[1]);
        if age <= b {
            return fa + (fb - fa) * (age - a) / (b - a);
        }
    }
    // On at the last knots' slope.
    -1.60 - 0.30 * (age - 35.0)
}

/// Spec 05 §5.16's contract factor: 1 at 36 months, nothing with none left.
pub fn contract_curve(months: f64) -> f64 {
    (1.0 - (-months.max(0.0) / 18.0).exact_exp()) / (1.0 - (-2.0f64).exact_exp())
}

/// The usual fee for a player of `level` (on the 1-20 scale), in £.
pub fn fee(level: f64, age: f64, keeper: bool, months: f64) -> f64 {
    BASE_FEE * (LEVEL_FEE * (level - 10.5) / 3.0 + age_curve(age, keeper)).exact_exp() * contract_curve(months)
}

/// What a club expects a player's level to change by in a year.
pub fn growth(age: f64, keeper: bool) -> f64 {
    match if keeper { age - 2.0 } else { age } {
        a if a < 20.0 => 0.6,
        a if a < 23.0 => 0.35,
        a if a < 26.0 => 0.1,
        a if a < 30.0 => 0.0,
        a if a < 32.0 => -0.3,
        _ => -0.6,
    }
}

/// What a season of regular football away adds to a young player's level against one spent
/// watching, in points of estimate (*prior*).
pub fn lent_growth(age: f64) -> f64 {
    match age {
        a if a < 20.0 => 0.5,
        a if a < 22.0 => 0.35,
        a if a < 24.0 => 0.2,
        _ => 0.0,
    }
}

/// The least a loan must be worth to the two clubs together, in £.
pub const LEAST_LOAN: f64 = 10_000.0;
/// The borrower pays at least this share of the wage.
pub const LEAST_SHARE: f64 = 0.05;
/// A loan fee is never more than this share of what he would sell for, and one under
/// `LEAST_LOAN_FEE` is not asked for (*prior*).
pub const LOAN_FEE: f64 = 0.08;
pub const LEAST_LOAN_FEE: f64 = 50_000.0;

/// What a loan does for its two clubs to the end of the season, in £.
#[derive(Clone, Copy, Debug)]
pub struct Lending {
    /// What the points he adds are worth to the borrower.
    pub host: f64,
    /// What the football adds to his price, less what his own club would miss.
    pub parent: f64,
    /// His wage over the loan, with employer's tax.
    pub wage: f64,
    pub usual: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Terms {
    /// The borrower's part of his wage, £ a week.
    pub weekly: u32,
    /// £.
    pub fee: u64,
    pub joint: f64,
}

/// What the borrower pays: half of what is in it for the two clubs together (spec 06
/// §5.13's Nash split), first towards the wage and then as a fee. `None` if they have
/// nothing to agree.
pub fn lend(lending: &Lending, weekly: u32) -> Option<Terms> {
    let joint = lending.host + lending.parent;
    if joint < LEAST_LOAN || lending.wage <= 0.0 {
        return None;
    }
    let pays = ((-lending.parent).max(0.0) + lending.host) / 2.0;
    let share = (pays / lending.wage).min(1.0);
    if share < LEAST_SHARE {
        return None;
    }
    let fee = (pays - lending.wage).min(LOAN_FEE * lending.usual);
    let fee = if fee < LEAST_LOAN_FEE { 0 } else { (quoted(fee).pence() / 100) as u64 };
    // To £50 a week, or £10 for a small wage.
    let step = if weekly >= 1_000 { 50.0 } else { 10.0 };
    let part = ((share * f64::from(weekly) / step).round() * step) as u32;
    Some(Terms { weekly: part.clamp(100.min(weekly), weekly), fee, joint })
}

/// A player at a club, as its staff see him.
#[derive(Clone, Copy, Debug)]
pub struct Stake {
    /// Points a season he adds over who would play instead.
    pub points: f64,
    /// £ a point.
    pub per_point: f64,
    /// £ a year, with employer's tax.
    pub wage: f64,
    pub level: f64,
    pub age: f64,
    pub keeper: bool,
    /// Months left on the contract he would be on.
    pub months: f64,
    /// Whether players develop in this career.
    pub develops: bool,
    /// What he would sell for against England's prices (`country::Country::price`), less the
    /// part of a fee other clubs are owed for training him (`fifa::solidarity`).
    pub price: f64,
}

/// What having him is worth to the club, in £ today: the best of selling him on after
/// one, two or three years, with at least a year of his contract left. One already in his
/// last year sees it out.
pub fn keep(stake: &Stake) -> f64 {
    let years = stake.months / 12.0;
    let longest = if years > 1.0 { (years - 1.0).min(HOLD) } else { years.max(0.0) };
    let mut best = held(stake, longest);
    let mut hold = 1.0;
    while hold < longest {
        best = best.max(held(stake, hold));
        hold += 1.0;
    }
    best
}

/// What he is worth if the club sells him on after `hold` years.
fn held(stake: &Stake, hold: f64) -> f64 {
    let yearly = if stake.develops { growth(stake.age, stake.keeper) } else { 0.0 };
    let mut worth = 0.0;
    let mut from = 0.0;
    while from < hold {
        let part = (hold - from).min(1.0);
        let middle = from + part / 2.0;
        // Only a player who plays gains or loses the club points by changing.
        let points = if stake.points > 0.0 { (stake.points + POINTS * STARTER * yearly * middle).max(0.0) } else { 0.0 };
        worth += DISCOUNT.exact_powf(middle) * part * (stake.per_point * points - stake.wage);
        from += part;
    }
    let left = stake.months - 12.0 * hold;
    worth + DISCOUNT.exact_powf(hold) * RESALE * stake.price * fee(stake.level + yearly * hold, stake.age + hold, stake.keeper, left)
}

/// The months a seller counts on: what is left and, most likely, a renewal to three years.
pub fn retained(months: f64) -> f64 {
    months + RENEWS * (36.0 - months).max(0.0)
}

/// A fee in the usual parts (spec 06 §5.8): half at once and a quarter on each of the next
/// two anniversaries above £10m, 70/30 above £3m, and all of it at once below that. The
/// first part falls due on the 1st of the next month, when owners put their money in.
pub fn schedule(fee: Pence, day: NaiveDate) -> Vec<Instalment> {
    let shares: &[(u32, i64)] = match fee.pence() {
        p if p > 1_000_000_000 => &[(0, 50), (12, 25), (24, 25)],
        p if p > 300_000_000 => &[(0, 70), (12, 30)],
        _ => &[(0, 100)],
    };
    let first = crate::finance::ledger::Period::of(day).next().first_day();
    let mut left = fee.pence();
    let last = shares.len() - 1;
    shares
        .iter()
        .enumerate()
        .map(|(k, &(months, percent))| {
            let amount = if k == last { left } else { fee.pence() / 100 * percent };
            left -= amount;
            Instalment { date: first.checked_add_months(Months::new(months)).expect("a date"), amount: Pence::new(amount) }
        })
        .collect()
}

/// A fee as clubs quote it: to the nearest £25,000 below £1m, £100,000 below £10m and
/// £500,000 above.
pub fn quoted(fee: f64) -> Pence {
    let step = match fee {
        f if f < 1e6 => 25_000.0,
        f if f < 1e7 => 100_000.0,
        _ => 500_000.0,
    };
    Pence::new((((fee / step).round() * step).max(LEAST_FEE) * 100.0) as i64)
}

/// The share of a season he can expect to start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    Starts,
    Cover,
    Spare,
}

impl Standing {
    pub fn share(self) -> f64 {
        match self {
            Standing::Starts => STARTER,
            Standing::Cover => COVER,
            Standing::Spare => 0.03,
        }
    }
}

/// What a player weighs in a move (spec 06 §5.9), in log-wage points.
#[derive(Clone, Copy, Debug)]
pub struct Choice {
    pub age: f64,
    /// 0.5 to 1.5.
    pub ambition: f64,
    pub here: Standing,
    pub there: Standing,
    /// The buying club's level less his own club's, in steps of latent level.
    pub level: f64,
    /// What the buying club's place in Europe draws him by, less his own club's
    /// (`european_pull`).
    pub europe: f64,
    /// Years on the new contract beyond those left on this one.
    pub years: f64,
    /// His mood towards this club this window, a standard normal.
    pub mood: f64,
}

/// What it takes to move at all.
const SWITCH: f64 = 0.05;
const MOOD_SD: f64 = 0.15;

/// What playing in one of UEFA's competitions is worth to a player of usual ambition, in
/// log-wage points: spec 06 §5.9's 0.10 for European football in the middle of the three.
pub fn european_pull(competition: crate::europe::Competition) -> f64 {
    use crate::europe::Competition::{Champions, Conference, Europa};
    match competition {
        Champions => 0.15,
        Europa => 0.10,
        Conference => 0.05,
    }
}

/// The least he would move for, as a multiple of the wage he is on.
pub fn demand(choice: &Choice) -> f64 {
    let minutes = 0.60 * match choice.age {
        a if a < 24.0 => 1.4,
        a if a < 31.0 => 1.0,
        _ => 0.7,
    };
    let level = 0.35 * choice.ambition * if choice.level < 0.0 { 1.5 * choice.level } else { choice.level };
    let security = if choice.age >= 30.0 { 0.12 } else { 0.03 } * choice.years.clamp(-3.0, 3.0);
    let gain = minutes * (choice.there.share() - choice.here.share()) + level + security + MOOD_SD * choice.mood + choice.ambition * choice.europe;
    (SWITCH - gain).exact_exp()
}

/// The wage a club offers him against his fair one there, or `None` if he wants more than
/// its pay scale stretches to.
pub fn offer(least: f64, fair: f64) -> Option<f64> {
    (least <= fair * STRETCH.1).then(|| least.max(fair * STRETCH.0))
}

/// How many times its usual price a club puts on a league point, when its board would still
/// let it spend `idle` of its yearly income on the squad. Fitted to how far apart a top
/// division's clubs finish (step T13): money that no signing seemed worth used to lie there
/// for years, mostly at the richest clubs, and the others caught them up.
pub fn keener(idle: f64) -> f64 {
    1.0 + KEENER * idle.clamp(0.0, 0.5)
}

const KEENER: f64 = 3.0;

/// How far from its own pay scale a club goes for a signing.
pub const STRETCH: (f64, f64) = (0.9, 1.3);

/// Whether `at` is the last Monday of its window: the next one falls outside it.
pub fn last_review(at: SimInstant) -> bool {
    !crate::contract::window_open(SimInstant::from_seconds(at.seconds() + 7 * 86_400))
}

/// How long an approach for one of the manager's players stands, in weekly reviews.
pub const PATIENCE: i64 = 2;
const WEEK: i64 = 7 * 86_400;

/// The manager's business at the market (step T2): dated facts, each acted on at the next
/// review, and the replies as they were given.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Dealings {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bids: Vec<Bid>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub listings: Vec<Listing>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub approaches: Vec<Approach>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<Answered>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub replies: Vec<Replied>,
    /// The manager's players put up for loan, or taken off that list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub for_loan: Vec<(SimInstant, PersonId, bool)>,
    /// The manager's players left out of his squad list if anyone must be, or put back.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<(SimInstant, PersonId, bool)>,
    /// Players he has called back from loan.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recalls: Vec<(SimInstant, PersonId)>,
    /// From each moment, whether the assistant trades for the managed club (`false` until
    /// the manager hands it over).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub assistant: Vec<(SimInstant, bool)>,
}

/// The manager's bid for another club's player.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bid {
    pub at: SimInstant,
    pub person: PersonId,
    /// £.
    pub fee: u64,
    /// £ a week.
    pub weekly: u32,
    pub seasons: u16,
    /// A request to borrow him to the end of the season: the fee is a loan fee, and the
    /// wage the part of his own the borrower would pay.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub loan: bool,
    /// An offer of a contract from the day his own runs out, to one who may sign for whom he
    /// likes: his club has no say, and there is no fee.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ahead: bool,
    /// The share of the profit on his next sale his club would keep, in basis points.
    #[serde(default, skip_serializing_if = "none")]
    pub sell_on: u32,
}

fn none(points: &u32) -> bool {
    *points == 0
}

/// One of the manager's players put on the list at `fee` £ or more, or taken off it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    pub at: SimInstant,
    pub person: PersonId,
    pub fee: Option<u64>,
}

/// A club's offer for one of the manager's players, who has agreed its wage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approach {
    /// The review it was made at.
    pub at: SimInstant,
    pub person: PersonId,
    pub buyer: TeamId,
    pub fee: u64,
    pub weekly: u32,
    pub until: SimInstant,
}

impl Approach {
    /// The last review it can be completed at.
    pub fn last(&self) -> SimInstant {
        SimInstant::from_seconds(self.at.seconds() + PATIENCE * WEEK)
    }
}

/// The manager's answer to the approach open for a player then.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answered {
    pub at: SimInstant,
    pub person: PersonId,
    pub accept: bool,
}

/// What came of a bid, or of an approach the manager accepted, at the review `at`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replied {
    pub at: SimInstant,
    pub person: PersonId,
    pub reply: Reply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Reply {
    /// The deal is done.
    Done,
    /// His club wants this much; another club is in for him if `rival`.
    Price { wants: u64, rival: bool },
    /// The clubs agree, and he wants this much a week.
    Wage { wants: u32 },
    /// His club would lend him for this much of his wage a week and this fee.
    Lend { weekly: u32, fee: u64 },
    /// The clubs agree, and he would not come at any wage the club would think of.
    Unwilling,
    /// The buyer's board would not pay on the day.
    Board { because: Because },
    /// His club will not sell now: he is injured, has just moved or signed, or it would be
    /// short of players.
    NotForSale,
    /// The buyer may not register players.
    Blocked { case: u32 },
    /// He would not get a work permit: what he scores with the FA, of the 15 he needs.
    Permit { points: u8 },
    /// He is from outside the European Union, and the club may bring no more from abroad this
    /// season than `most`.
    Arrivals { most: usize },
    /// The deal was agreed until his medical: the buyer's doctors failed him if `fail`, and
    /// otherwise found something that takes money off. The manager can still sign him by
    /// bidding `wants` or more this window.
    Medical { fail: bool, wants: u64 },
    /// Another club matched the fee and he chose it.
    Hijacked { by: TeamId },
    /// The window shut first, or one side is no longer there to deal.
    Closed,
}

impl Dealings {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether the assistant traded for the managed club at a review at `at`.
    pub fn assistant_at(&self, at: SimInstant) -> bool {
        self.assistant.iter().rev().find(|(from, _)| *from < at).is_some_and(|&(_, on)| on)
    }

    /// What `person` was listed at before `at` (or by then, if `now`), in £.
    pub fn listed(&self, person: PersonId, at: SimInstant, now: bool) -> Option<u64> {
        self.listings.iter().rev()
            .find(|l| l.person == person && (l.at < at || now && l.at == at))
            .and_then(|l| l.fee)
    }

    /// Whether `person` was up for loan before `at` (or by then, if `now`).
    pub fn for_loan(&self, person: PersonId, at: SimInstant, now: bool) -> bool {
        self.for_loan.iter().rev()
            .find(|(made, who, _)| *who == person && (*made < at || now && *made == at))
            .is_some_and(|&(_, _, on)| on)
    }

    /// Whether the manager had left `person` out of his list by `at`.
    pub fn left_out(&self, person: PersonId, at: SimInstant) -> bool {
        self.left_out.iter().rev().find(|(made, who, _)| *who == person && *made <= at).is_some_and(|&(_, _, out)| out)
    }

    /// The manager's answer to `approach`, if he gave one while it stood.
    pub fn answered(&self, approach: &Approach) -> Option<Answered> {
        self.answers.iter()
            .find(|a| a.person == approach.person && a.at >= approach.at && a.at < approach.last())
            .copied()
    }

    pub fn reply(&self, person: PersonId, at: SimInstant) -> Option<Reply> {
        self.replies.iter().rev().find(|r| r.person == person && r.at == at).map(|r| r.reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mid() -> Stake {
        Stake { points: 0.0, per_point: 3e6, wage: 2e6, level: 14.0, age: 26.0, keeper: false, months: 48.0, develops: false, price: 1.0 }
    }

    /// Spec 05 §5.16's own figures: 0.328 at six months, 0.731 at eighteen, 1 at 36.
    #[test]
    fn the_curves_are_spec_fives() {
        for (months, factor) in [(6.0, 0.328), (18.0, 0.731), (36.0, 1.0)] {
            assert!((contract_curve(months) - factor).abs() < 1e-3);
        }
        assert_eq!(contract_curve(0.0), 0.0);
        assert!((age_curve(24.0, false) - 0.235).abs() < 1e-9);
        assert_eq!(age_curve(29.0, true), 0.0);
        assert!(age_curve(37.0, false) < age_curve(35.0, false));
        assert!((fee(10.5, 27.0, false, 36.0) - BASE_FEE).abs() < 1.0);
    }

    #[test]
    fn a_player_is_worth_more_who_adds_points_costs_less_or_is_tied_down() {
        let worth = keep(&mid());
        assert!(keep(&Stake { points: 1.0, ..mid() }) > worth);
        assert!(keep(&Stake { wage: 1e6, ..mid() }) > worth);
        // One nobody needs is sold on at the first chance; a longer deal is worth more then.
        assert_eq!(worth, held(&mid(), 1.0));
        assert!(keep(&Stake { months: 24.0, ..mid() }) < worth);
        // Two points a season at £3m each, held for three seasons and valued at mid-season.
        let star = Stake { points: 2.0, ..mid() };
        let points = 6e6 * (0.9f64.powf(0.5) + 0.9f64.powf(1.5) + 0.9f64.powf(2.5));
        assert_eq!(keep(&star), held(&star, 3.0));
        assert!((held(&star, 3.0) - held(&mid(), 3.0) - points).abs() < 1.0);
        // In his last year there is nothing to sell at the end of it.
        let last = Stake { months: 12.0, points: 1.0, ..mid() };
        assert!((keep(&last) - 0.9f64.powf(0.5) * 1e6).abs() < 1.0);
        // A boy who will grow is worth more in a career where players do.
        let boy = Stake { age: 18.0, ..mid() };
        assert!(keep(&Stake { develops: true, ..boy }) > keep(&boy));
    }

    /// Two clubs that see the same player alike have no deal to make: the same function
    /// values him on both sides.
    #[test]
    fn identical_clubs_price_a_player_the_same_to_buy_and_to_keep() {
        let buying = Stake { points: 1.5, ..mid() };
        let selling = Stake { points: 1.5, ..mid() };
        assert_eq!(keep(&buying), keep(&selling));
        assert!(keep(&buying) < keep(&selling) + AGENT * fee(14.0, 26.0, false, 48.0));
    }

    /// A league with a tenth of the money, wages and prices is the same market in smaller
    /// coin, so every club there spends the same share of its income. With England's prices
    /// and a tenth of the money, a sale is worth ten times what the football is.
    #[test]
    fn a_poorer_league_is_the_same_market_in_smaller_coin() {
        for (points, months, develops) in [(0.0, 48.0, true), (1.5, 30.0, false), (2.0, 60.0, true), (0.5, 9.0, false)] {
            let rich = Stake { points, months, develops, ..mid() };
            let poor = Stake { per_point: 0.1 * rich.per_point, wage: 0.1 * rich.wage, price: 0.1, ..rich };
            assert!((keep(&poor) - 0.1 * keep(&rich)).abs() < 1e-6 * keep(&rich).abs());
            let dear = Stake { price: 1.0, ..poor };
            assert!(months <= 12.0 || keep(&dear) > keep(&poor));
        }
    }

    #[test]
    fn a_loan_splits_what_is_in_it_and_asks_for_the_wage_first() {
        let boy = Lending { host: 400_000.0, parent: 300_000.0, wage: 1_000_000.0, usual: 5e6 };
        // Half of £400,000 towards a £1m wage; his club pays the rest for his football.
        assert_eq!(lend(&boy, 20_000), Some(Terms { weekly: 4_000, fee: 0, joint: 700_000.0 }));
        // One his club would miss costs more.
        let missed = Lending { parent: -200_000.0, ..boy };
        assert_eq!(lend(&missed, 20_000).unwrap().weekly, 6_000);
        assert_eq!(lend(&Lending { parent: -395_000.0, ..boy }, 20_000), None);
        // A good player pays his way, and the rest is a fee, within reason.
        let fringe = Lending { host: 4e6, ..boy };
        assert_eq!(lend(&fringe, 20_000), Some(Terms { weekly: 20_000, fee: 400_000, joint: 4.3e6 }));
        assert_eq!(lend(&Lending { host: 90_000.0, ..boy }, 20_000), None);
        assert!(lent_growth(18.0) > lent_growth(21.0) && lent_growth(25.0) == 0.0);
    }

    #[test]
    fn instalments_add_to_the_fee_and_fall_on_anniversaries() {
        let day = NaiveDate::from_ymd_opt(2027, 7, 5).unwrap();
        for (pounds, parts) in [(2_000_000.0, 1), (7_300_000.0, 2), (33_333_333.0, 3)] {
            let fee = quoted(pounds);
            let schedule = schedule(fee, day);
            assert_eq!(schedule.len(), parts);
            assert_eq!(schedule.iter().map(|i| i.amount.pence()).sum::<i64>(), fee.pence());
            assert_eq!(schedule[0].date, NaiveDate::from_ymd_opt(2027, 8, 1).unwrap());
            assert!(schedule.windows(2).all(|w| w[1].date == w[0].date.checked_add_months(Months::new(12)).unwrap()));
        }
        assert_eq!(quoted(33_333_333.0), Pence::new(3_350_000_000));
        assert_eq!(quoted(1.0), Pence::new(2_500_000));
    }

    #[test]
    fn a_player_moves_for_less_to_play_and_for_more_to_step_down() {
        let level = Choice {
            age: 26.0, ambition: 1.0, here: Standing::Starts, there: Standing::Starts, level: 0.0, europe: 0.0, years: 0.0, mood: 0.0,
        };
        assert!((demand(&level) - 0.05f64.exp()).abs() < 1e-9);
        let bench = Choice { here: Standing::Cover, ..level };
        assert!(demand(&bench) < 0.75, "{}", demand(&bench));
        assert!(demand(&Choice { level: -1.0, ..level }) > 1.7);
        assert!(demand(&Choice { level: 1.0, ..level }) < 0.8);
        // The Champions League for a man without Europe is worth what 0.15 log points of wage
        // are, twice that to one twice as ambitious, and leaving it costs as much.
        use crate::europe::Competition::{Champions, Conference, Europa};
        let draw = european_pull(Champions);
        let least = |ambition, europe| demand(&Choice { ambition, europe, ..level }).ln();
        assert!((least(1.0, draw) - (0.05 - 0.15)).abs() < 1e-12 && (least(1.0, -draw) - (0.05 + 0.15)).abs() < 1e-12);
        assert!((least(2.0, draw) - (0.05 - 0.30)).abs() < 1e-12);
        // Spec 06's flag of 0.10 is the mean of the three.
        let mean = [Champions, Europa, Conference].map(european_pull).iter().sum::<f64>() / 3.0;
        assert!((mean - 0.10).abs() < 1e-12);
        // A club with a tenth of its income left pays 1.3 times the usual for a point, one
        // with nothing left or over its budget the usual, and past a half it makes no more.
        assert_eq!([-0.2, 0.0, 0.5, 0.9].map(keener), [1.0, 1.0, 2.5, 2.5]);
        assert!((keener(0.1) - 1.3).abs() < 1e-12);
        assert_eq!(offer(100.0, 100.0), Some(100.0));
        assert_eq!(offer(50.0, 100.0), Some(90.0));
        assert_eq!(offer(131.0, 100.0), None);
    }
}
