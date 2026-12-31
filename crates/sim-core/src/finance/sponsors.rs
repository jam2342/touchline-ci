//! Sponsors: the kit maker, the front of the shirt and the sleeve
//! ([plan](../../../../planning/m7-sponsors-plan.md), spec 07 §5.11). This is the arithmetic
//! of a deal, what the market pays a club for one, and the offers it gets. A club's deals sit
//! on its season's `Schedule`; `world/sponsors.rs` reads the tables and posts the money.
//!
//! Every deal runs whole seasons, 1 July to 30 June. It is quoted in the division the club
//! plays in when it signs, and its clauses say what it pays in any other, so a club that goes
//! down and comes back gets the old money again. No sponsor here is a real company, and none
//! is a betting company: the Premier League's clubs took those off the front of the shirt from
//! 2026/27.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::money::Pence;
use super::turn::Turn;
use crate::rng::Stream;
use crate::{SimInstant, TeamId};

/// Where the money of the shirt's front and sleeve goes, where the kit's does, and what is
/// invoiced and not yet earned.
pub const SPONSORSHIP: u16 = 4300;
pub const KIT_DEAL: u16 = 4310;
pub const DEFERRED: u16 = 2035;
/// A sponsor pays a quarter's invoice, or a bonus, this many days after it is raised.
pub const TERMS_DAYS: u64 = 14;
/// The day of June when the season's places are read and the offers for July come in.
pub const OFFERS_DAY: (u32, u32) = (6, 1);

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Space {
    Kit,
    Shirt,
    Sleeve,
}

impl Space {
    pub const ALL: [Space; 3] = [Space::Kit, Space::Shirt, Space::Sleeve];

    pub fn account(self) -> u16 {
        if self == Space::Kit { KIT_DEAL } else { SPONSORSHIP }
    }

    pub fn key(self) -> &'static str {
        match self {
            Space::Kit => "kit",
            Space::Shirt => "shirt",
            Space::Sleeve => "sleeve",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Space::Kit => "kit maker",
            Space::Shirt => "shirt front",
            Space::Sleeve => "sleeve",
        }
    }
}

/// What a bonus is paid for. The simulation settles both itself.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Goal {
    /// Finishing the league season this high or higher.
    Place(u8),
    /// Winning the cup: the FA Cup in England, the national cup elsewhere.
    Cup,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bonus {
    pub goal: Goal,
    pub amount: Pence,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Deal {
    pub space: Space,
    /// Who pays (`sponsor_name`).
    pub sponsor: u32,
    /// The division `annual` and the bonuses are for.
    pub division: u8,
    /// A season's money in that division.
    pub annual: Pence,
    /// Its first and last seasons.
    pub from: u16,
    pub until: u16,
    /// What it pays for each division further down, and further up, in percent.
    pub fall: u16,
    pub rise: u16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bonuses: Vec<Bonus>,
}

impl Deal {
    pub fn seasons(&self) -> u16 {
        self.until - self.from + 1
    }

    /// A season's money in `division`, always worked from what was signed.
    pub fn value_in(&self, division: u8) -> Pence {
        let steps = u32::from(division.abs_diff(self.division));
        let percent = i128::from(if division > self.division { self.fall } else { self.rise });
        let v = i128::from(self.annual.pence()) * percent.pow(steps) / 100i128.pow(steps);
        Pence::new(i64::try_from(v).expect("a deal's clauses keep it in range"))
    }

    /// What it pays at the end of a season in `division` for finishing `place`th there, and
    /// for the cup. Bonuses are for the division it was signed in.
    pub fn bonus(&self, division: u8, place: Option<usize>, cup: bool) -> Pence {
        let met = |goal| match goal {
            Goal::Place(n) => place.is_some_and(|place| place <= usize::from(n)),
            Goal::Cup => cup,
        };
        let owed = self.bonuses.iter().filter(|b| division == self.division && met(b.goal));
        Pence::new(owed.map(|b| b.amount.pence()).sum())
    }

    fn check(&self) -> Result<(), String> {
        let name = self.space.name();
        if self.annual.pence() <= 0 || self.until < self.from || self.division == 0 {
            return Err(format!("the {name}'s deal pays nothing or ends before it starts"));
        }
        if self.fall == 0 || self.fall > 100 || self.rise < 100 || self.rise > 1_000 {
            return Err(format!("the {name}'s clauses are out of range"));
        }
        if self.bonuses.iter().any(|b| b.amount.pence() <= 0 || b.goal == Goal::Place(0)) {
            return Err(format!("the {name}'s bonus pays nothing"));
        }
        Ok(())
    }
}

/// A club's three deals in one season, and what the market thinks of the club.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Sponsors {
    /// The division it plays in this season.
    pub division: u8,
    pub deals: Vec<Deal>,
    /// How big a following it has: the log of what its commercial side would take in the top
    /// division, in £m, in millionths.
    pub following: i32,
    /// How far above its usual place it finished in each of the last two seasons, latest
    /// first, as a share of its table, in millionths.
    pub results: [i32; 2],
}

impl Sponsors {
    /// The club's season's money from the deals that go to `account`.
    pub fn on(&self, account: u16) -> Pence {
        let deals = self.deals.iter().filter(|d| d.space.account() == account);
        Pence::new(deals.map(|d| d.value_in(self.division).pence()).sum())
    }

    pub fn deal(&self, space: Space) -> Option<&Deal> {
        self.deals.iter().find(|d| d.space == space)
    }

    /// Whether the deals can stand on a schedule for `season` whose accounts hold `annual`.
    pub fn check(&self, season: u16, annual: impl Fn(u16) -> Pence) -> Result<(), String> {
        if !self.deals.iter().map(|d| d.space).eq(Space::ALL) {
            return Err("a club has one kit maker, one shirt front and one sleeve".into());
        }
        for deal in &self.deals {
            deal.check()?;
            if !(deal.from..=deal.until).contains(&season) {
                return Err(format!("the {}'s deal does not run in {season}", deal.space.name()));
            }
        }
        for account in [SPONSORSHIP, KIT_DEAL] {
            if self.on(account) > annual(account) {
                return Err(format!("account {account} holds less than its deals pay"));
            }
        }
        Ok(())
    }
}

/// The first day of `season`, and how many days it has.
fn year(season: u16) -> (NaiveDate, i128) {
    let first = |year: i32| NaiveDate::from_ymd_opt(year, 7, 1).expect("a date");
    let start = first(i32::from(season));
    (start, i128::from((first(i32::from(season) + 1) - start).num_days()))
}

/// What a deal worth `value` in `season` earns from `from` to `to`, both included: day by
/// day, and to the penny over any split of the season.
pub fn earned(value: Pence, season: u16, from: NaiveDate, to: NaiveDate) -> Pence {
    let (start, days) = year(season);
    let by = |days_in: i64| i128::from(value.pence()) * i128::from(days_in).clamp(0, days) / days;
    let (before, after) = ((from - start).num_days(), (to - start).num_days() + 1);
    Pence::new((by(after) - by(before.min(after))) as i64)
}

/// The invoices of `season` for a schedule that starts on `from`: each quarter's first and
/// last day, paid in advance. `from` cuts the first one short.
pub fn quarters(season: u16, from: NaiveDate) -> impl Iterator<Item = (NaiveDate, NaiveDate)> {
    let (start, _) = year(season);
    let on = move |k: u32| start.checked_add_months(chrono::Months::new(3 * k)).expect("a date");
    (0..4).map(move |k| (on(k).max(from), on(k + 1).pred_opt().expect("a date"))).filter(|(a, b)| a <= b)
}

/// Each deal's obligation for the quarter that starts on `day`.
pub fn invoice_key(club: u32, space: Space, day: NaiveDate) -> String {
    format!("sponsor/{club}/{}/{day}", space.key())
}

// ---------------------------------------------------------------------------------------
// What the market pays
// ---------------------------------------------------------------------------------------

/// The kit's share of a club's commercial income grows with its size, S in £m a year:
/// 0.0503·S^0.3 up to 28%. **Fitted**: £80m or so for a club of £300m, £2.6m for one of £21m.
const KIT: (f64, f64, f64) = (0.0503, 0.3, 0.28);
/// The shirt front's is 0.174·(S/100)^0.1: £444m between the Premier League's twenty.
const SHIRT: (f64, f64) = (0.174, 0.1);
/// The same on finance model 5, fitted to a pack whose commercial income was spread more
/// evenly than it is.
const SHIRT_5: f64 = 0.223;
/// The finance model from which the front's share is `SHIRT`.
pub const REFIT: u8 = 6;
/// The sleeve's, as a share of the front's (18 to 65 at Arsenal, 9 to 50 at Liverpool).
const SLEEVE: f64 = 0.22;
/// How far a club's place by following tells where it finishes: a club ten places above the
/// middle by following usually finishes this much of ten above it (`diag_sponsors`).
const TELLS: f64 = 0.45;
/// What two seasons' places do to a price: a club that finishes a tenth of its table below
/// its usual place twice loses a ninth. From Tottenham's front, which the market marked from
/// £49.3m to £29.8m after two seasons in 17th with a following for sixth, whose usual place
/// is 8.475: ln(29.8/49.3) = −0.503 = −1.181 × 8.525/20.
const RESULTS: f64 = 1.181;
/// How much of the way a following goes in a season to that of the place earned (*prior*).
const DRIFT: f64 = 0.05;
/// Deals for clubs alike differ by about this much (one sd), and no opening deal by more
/// than twice it. At a renewal most of it is what the market is like that summer, and the
/// rest is between the bids, small enough for length, clauses and bonuses to matter (*prior*).
const SPREAD: f64 = 0.10;
const SUMMER: f64 = 0.08;
const BID: f64 = 0.05;
/// The best of three bids is above the usual one, so each starts this far under it and what
/// a club signs for averages the market (`the_best_of_three_bids_averages_the_market`).
const SHADE: f64 = 0.062;
/// How much more a sponsor who is already there bids, and how often it bids in the top
/// division and below (**fitted** to stays of 5.2 and 2.7 years on the front of the shirt).
const LOYALTY: f64 = 0.045;
const STAYS: [f64; 2] = [0.90, 0.63];
/// A year more than usual costs this much of the yearly money, and a year less brings it.
const YEAR: f64 = 0.03;
/// A bonus for a place pays this share of the deal's worth, and one for the cup this.
const PLACE_BONUS: f64 = 0.40;
const CUP_BONUS: f64 = 0.10;
/// How often a club makes them, and what the assistant counts of a bonus he expects: money
/// that may not come is worth less than money that will.
pub(crate) const PLACE_CHANCE: f64 = 0.35;
pub(crate) const CUP_CHANCE: f64 = 0.10;
const COUNTED: f64 = 0.80;
/// One sd of a club's place about its usual one, as a share of its table (`diag_sponsors`).
const PLACES: f64 = 0.26;
/// A club among this many in the top division may be offered a cup bonus.
const CUP_CLUBS: usize = 8;
/// At the opening the three deals take no more than this share of the pack's sponsorship and
/// kit income: the rest is training wear, partners and boards.
const MOST: f64 = 0.90;

const MILLION: f64 = 1e6;

/// How the commercial market differs between a country's divisions, from what the pack says
/// a move does to a club's commercial income.
#[derive(Clone, Debug)]
pub struct Market {
    /// The log of what a club takes in each division, as against the one above it.
    steps: Vec<f64>,
    /// The shirt front's share at a club of £100m.
    front: f64,
}

impl Market {
    /// Going down and coming back is not a round trip in every pack, so a step is the mean of
    /// the two ways. `model` is the career's finance model.
    pub fn new(turn: &Turn, model: u8) -> Market {
        let share = |from: u8, to: u8| turn.moves.iter().find(|m| (m.from, m.to) == (from, to)).map(|m| f64::from(m.commercial) / 100.0);
        let steps = (1u8..)
            .map_while(|d| Some((libm::log(share(d, d + 1)?) - libm::log(share(d + 1, d)?)) / 2.0))
            .map(|step| step.min(0.0))
            .collect();
        Market { steps, front: if model >= REFIT { SHIRT.0 } else { SHIRT_5 } }
    }

    /// The log of what a club takes in `division` as against the top one.
    fn level(&self, division: u8) -> f64 {
        self.steps.iter().take(usize::from(division) - 1).sum()
    }

    /// The following of a club whose commercial side takes `commercial` in `division`.
    pub fn following(&self, commercial: Pence, division: u8) -> i32 {
        let millions = commercial.pence() as f64 / (100.0 * MILLION);
        ((libm::log(millions) - self.level(division)) * MILLION).round() as i32
    }

    /// What a club's following brings its commercial side in `division`, in £m a year.
    fn size(&self, following: i32, division: u8) -> f64 {
        libm::exp(f64::from(following) / MILLION + self.level(division))
    }

    /// What the market pays a club for `space`, in £m a year.
    fn price(&self, club: &Client, space: Space) -> f64 {
        let size = self.size(club.following, club.division);
        let share = match space {
            Space::Kit => (KIT.0 * libm::pow(size, KIT.1)).min(KIT.2),
            Space::Shirt => self.front * libm::pow(size / 100.0, SHIRT.1),
            Space::Sleeve => SLEEVE * self.front * libm::pow(size / 100.0, SHIRT.1),
        };
        let gap = f64::from(club.results[0] + club.results[1]) / 2.0 / MILLION;
        size * share * libm::exp(RESULTS * gap)
    }

    /// The clauses for going down and up from `division`, `keen` of the way to the market's
    /// own step: percent for each division.
    fn clauses(&self, division: u8, keen: f64) -> (u16, u16) {
        let percent = |step: Option<&f64>, sign: f64| step.map_or(100, |s| (100.0 * libm::exp(sign * keen * s)).round() as u16);
        let above = division.checked_sub(2).and_then(|d| self.steps.get(usize::from(d)));
        (percent(self.steps.get(usize::from(division) - 1), 1.0).max(1), percent(above, -1.0).min(1_000))
    }
}

/// Where a club that is `rank`th of `size` by following usually finishes, from 1.
fn usual_place(rank: usize, size: usize) -> f64 {
    let middle = (size as f64 + 1.0) / 2.0;
    middle + TELLS * (rank as f64 - middle)
}

/// How far above its usual place a club finished, as a share of its table in millionths.
pub fn gap(rank: usize, place: usize, size: usize) -> i32 {
    ((usual_place(rank, size) - place as f64) / size as f64 * MILLION).round() as i32
}

/// The followings after a season. `held` has everybody's, `slots` the opening's from the
/// largest down, and `earned` where among those each club's season puts it, from 0: a club
/// goes part of the way there. The country's mean and spread are then put back to the
/// opening's, so a good season somewhere is a poor one elsewhere and the big stay big.
pub fn drift(held: &[i32], earned: &[f64], slots: &[i32]) -> Vec<i32> {
    let slot = |at: f64| {
        let at = at.clamp(0.0, slots.len() as f64 - 1.0);
        let (low, part) = (at.floor() as usize, at - at.floor());
        let next = f64::from(slots[(low + 1).min(slots.len() - 1)]);
        f64::from(slots[low]) + part * (next - f64::from(slots[low]))
    };
    let moved: Vec<f64> = held.iter().zip(earned).map(|(&f, &at)| f64::from(f) + DRIFT * (slot(at) - f64::from(f))).collect();
    let shape = |of: &[f64]| {
        let mean = of.iter().sum::<f64>() / of.len() as f64;
        (mean, libm::sqrt(of.iter().map(|f| (f - mean) * (f - mean)).sum::<f64>() / of.len() as f64))
    };
    let (mean, sd) = shape(&moved);
    let (was, spread) = shape(&slots.iter().map(|&f| f64::from(f)).collect::<Vec<f64>>());
    let wider = if sd > 0.0 { spread / sd } else { 1.0 };
    moved.iter().map(|f| (was + wider * (f - mean)).round() as i32).collect()
}

/// Where a season puts a club of a table of `size` in its division's `clubs`, which come
/// after `above` others: its own place by following, moved by how far from its usual place it
/// finished. No club leaves its division's part of the country that way.
pub fn earned_slot(rank: usize, place: usize, size: usize, clubs: usize, above: usize) -> f64 {
    let place = (rank as f64 + place as f64 - usual_place(rank, size)).clamp(1.0, size as f64);
    let last = clubs as f64 - 1.0;
    above as f64 + ((place - 0.5) / size as f64 * clubs as f64 - 0.5).clamp(0.0, last)
}

/// What a sponsor looks at.
#[derive(Clone, Copy, Debug)]
pub struct Client {
    pub division: u8,
    pub following: i32,
    pub results: [i32; 2],
    /// Its place in its table by following, and the table's size: none in the pool.
    pub rank: Option<(usize, usize)>,
    /// Whether its world plays a cup.
    pub cup: bool,
}

/// The three shapes a deal comes in.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Shape {
    /// More seasons, less a season.
    Long,
    /// Fewer seasons, more a season.
    Short,
    /// Less a season, and a bonus for a good one.
    Bonus,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Offer {
    pub deal: Deal,
    pub shape: Shape,
    /// Whether it comes from the sponsor who is there now.
    pub staying: bool,
    /// A season's worth in the assistant's eyes: what a deal of the usual length without
    /// bonuses would have to pay to be as good.
    pub worth: Pence,
}

/// Three significant figures, as deals are quoted.
fn quoted(millions: f64) -> Pence {
    let pence = (millions * 100.0 * MILLION).max(100.0).round() as i64;
    let digits = pence.ilog10();
    let unit = 10i64.pow(digits.saturating_sub(2));
    Pence::new((pence + unit / 2) / unit * unit)
}

fn normal(stream: Stream, ordinal: u32) -> f64 {
    crate::engine::standard_normal(stream.draw(ordinal), stream.draw(ordinal + 1))
}

/// How many seasons `space` is usually sold for: 5.2 on average for a kit; for a shirt front
/// four in the top half of the top division and one or two below that, three on average.
fn usual_term(space: Space, club: &Client, stream: Stream, ordinal: u32) -> u16 {
    let big = club.division == 1 && club.rank.is_some_and(|(rank, size)| 2 * rank <= size);
    let of: &[u16] = match space {
        Space::Kit => &[4, 5, 5, 6, 6],
        Space::Shirt if big => &[3, 4, 5],
        Space::Shirt => &[1, 2],
        Space::Sleeve => &[1, 2, 3],
    };
    of[stream.below(ordinal, of.len())]
}

fn term(space: Space, shape: Shape, usual: u16) -> u16 {
    let by = if space == Space::Kit { 2 } else { 1 };
    match shape {
        Shape::Long => usual + by,
        Shape::Short => usual.saturating_sub(by).max(1),
        Shape::Bonus => usual,
    }
}

fn keenness(stream: Stream, ordinal: u32) -> f64 {
    [0.5, 0.75, 1.0][stream.below(ordinal, 3)]
}

/// The place a club makes about `PLACE_CHANCE` of the time: 0.385 of an sd above its usual
/// one, P(Z < −0.385) = 0.35. Finishing nth or higher is everything up to n + ½.
fn target((rank, size): (usize, usize)) -> u8 {
    (usual_place(rank, size) - 0.385 * PLACES * size as f64 - 0.5).round().max(1.0) as u8
}

/// The offers for `space` from `season` on, in the order they are shown. `current` is the deal
/// that is running out.
pub(crate) fn offers(market: &Market, club: &Client, space: Space, season: u16, current: Option<&Deal>, stream: Stream) -> Vec<Offer> {
    let price = market.price(club, space) * libm::exp(SUMMER * normal(stream, 4) - SHADE);
    let usual = usual_term(space, club, stream, 0);
    let stays = STAYS[usize::from(club.division > 1)];
    let staying = current.filter(|_| stream.unit(1) < stays).map(|deal| (stream.below(2, 3), deal.sponsor));
    let mut bidders: Vec<u32> = Vec::new();
    [Shape::Long, Shape::Short, Shape::Bonus]
        .into_iter()
        .enumerate()
        .map(|(i, shape)| {
            let at = 10 + 10 * i as u32;
            let stays = staying.filter(|&(slot, _)| slot == i).map(|(_, sponsor)| sponsor);
            let sponsor = stays.unwrap_or_else(|| {
                // Somebody new: not another bidder, nor the one who is going.
                let of = pool(space);
                let taken = |id: u32| bidders.contains(&id) || current.is_some_and(|deal| deal.sponsor == id);
                let first = stream.below(at, of.len()) as u32;
                (0..of.len() as u32).map(|k| of.start + (first + k) % of.len() as u32).find(|&id| !taken(id)).expect("enough sponsors")
            });
            bidders.push(sponsor);
            let bid = BID * normal(stream, at + 2) + if stays.is_some() { LOYALTY } else { 0.0 };
            let worth = price * libm::exp(bid);
            let seasons = term(space, shape, usual);
            let mut bonuses = Vec::new();
            let annual = match shape {
                Shape::Bonus => {
                    let mut left = 1.0;
                    let mut promise = |goal, share: f64, chance: f64| {
                        bonuses.push(Bonus { goal, amount: quoted(worth * share) });
                        left -= COUNTED * share * chance;
                    };
                    if let Some(rank) = club.rank {
                        promise(Goal::Place(target(rank)), PLACE_BONUS, PLACE_CHANCE);
                    }
                    if club.cup && club.division == 1 && club.rank.is_some_and(|(rank, _)| rank <= CUP_CLUBS) {
                        promise(Goal::Cup, CUP_BONUS, CUP_CHANCE);
                    }
                    worth * left
                }
                _ => worth * (1.0 - YEAR * (f64::from(seasons) - f64::from(usual))),
            };
            let (fall, rise) = market.clauses(club.division, keenness(stream, at + 4));
            let deal = Deal {
                space, sponsor, division: club.division, annual: quoted(annual),
                from: season, until: season + seasons - 1, fall, rise, bonuses,
            };
            Offer { deal, shape, staying: stays.is_some(), worth: quoted(worth) }
        })
        .collect()
}

/// The offer the assistant and every AI club take: the one worth most, whatever its shape.
pub fn best(offers: &[Offer]) -> usize {
    (0..offers.len()).max_by_key(|&i| (offers[i].worth, std::cmp::Reverse(i))).unwrap_or(0)
}

/// An offer as it starts. One quoted before the club changed division starts at what the
/// market pays in the new one; its bonuses were for the old table, so what the assistant
/// counted them for is in the money instead.
pub fn start(market: &Market, offer: &Offer, division: u8) -> Deal {
    let mut deal = offer.deal.clone();
    if division != deal.division {
        let usual = if deal.bonuses.is_empty() { deal.annual } else { offer.worth };
        let step = libm::exp(market.level(division) - market.level(deal.division));
        let keen = 0.75;
        (deal.fall, deal.rise) = market.clauses(division, keen);
        deal.annual = quoted(usual.pence() as f64 * step / (100.0 * MILLION));
        deal.division = division;
        deal.bonuses.clear();
    }
    deal
}

/// What a forecast puts in for a deal nobody has offered yet: the market's price, a season
/// at a time.
pub fn guess(market: &Market, club: &Client, space: Space, season: u16) -> Deal {
    let annual = quoted(market.price(club, space));
    Deal { space, sponsor: pool(space).start, division: club.division, annual, from: season, until: season, fall: 100, rise: 100, bonuses: Vec::new() }
}

/// The deals a club already has when its books open in `season`, some way through: at most
/// `MOST` of the `income` its pack says it takes for them.
pub(crate) fn opening(market: &Market, club: &Client, season: u16, income: Pence, stream: impl Fn(Space) -> Stream) -> Vec<Deal> {
    let mut deals: Vec<(Deal, f64)> = Space::ALL
        .into_iter()
        .map(|space| {
            let stream = stream(space);
            let shape = [Shape::Long, Shape::Short, Shape::Bonus][stream.below(1, 3)];
            let seasons = term(space, shape, usual_term(space, club, stream, 0));
            let from = season - stream.below(2, usize::from(seasons)) as u16;
            let noise = (SPREAD * normal(stream, 4)).clamp(-2.0 * SPREAD, 2.0 * SPREAD);
            let sponsor = pool(space).start + stream.below(3, pool(space).len()) as u32;
            let (fall, rise) = market.clauses(club.division, keenness(stream, 6));
            let value = market.price(club, space) * libm::exp(noise);
            let deal = Deal {
                space, sponsor, division: club.division, annual: quoted(value),
                from, until: from + seasons - 1, fall, rise, bonuses: Vec::new(),
            };
            (deal, value)
        })
        .collect();
    let most = income.pence() as f64 / (100.0 * MILLION) * MOST;
    let all: f64 = deals.iter().map(|(_, value)| value).sum();
    if all > most {
        for (deal, value) in &mut deals {
            deal.annual = quoted(*value * most / all);
        }
    }
    deals.into_iter().map(|(deal, _)| deal).collect()
}

/// The manager's word on one of his club's offers.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Choice {
    pub at: SimInstant,
    pub team: TeamId,
    /// The season the deal starts in.
    pub season: u16,
    pub space: Space,
    /// Which offer, from 0.
    pub offer: u8,
}

// ---------------------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------------------

/// Invented kit makers.
const MAKERS: [&str; 12] = [
    "Corvane", "Tessaro", "Brellix", "Ostrava Nine", "Halvik", "Zuvento",
    "Marrowby", "Pelitra", "Quenford", "Sorrano Sport", "Vantrell", "Ekkoro",
];
/// Invented companies: a name and what it does. No betting companies.
const STEMS: [&str; 40] = [
    "Alvarine", "Bexmoor", "Calstryde", "Dorvane", "Elmarque", "Fennimar", "Gildane", "Harquist",
    "Ilvaro", "Jorvane", "Kestermont", "Lumeridge", "Mondarra", "Norvelle", "Ondarre", "Pellworth",
    "Quillane", "Ravenmoor", "Silvarne", "Tarquell", "Umbrane", "Velmora", "Wexhollow", "Xandrel",
    "Yarrowden", "Zephrane", "Ardenvale", "Brisk Harbour", "Copperlane", "Duskfield", "Everlode", "Foxglen",
    "Greywick", "Hollinmere", "Irongate", "Junoray", "Kingsmere", "Larkhaven", "Millbrane", "Nettlecombe",
];
const TRADES: [&str; 12] = [
    "Airways", "Bank", "Insurance", "Mobile", "Motors", "Energy",
    "Travel", "Software", "Foods", "Logistics", "Payments", "Homes",
];
/// Ids: kit makers, then the companies, the first half of them on fronts and the rest on
/// sleeves, so no club wears one company twice.
const COMPANIES: u32 = 100;
const HALF: u32 = (STEMS.len() * TRADES.len() / 2) as u32;

fn pool(space: Space) -> std::ops::Range<u32> {
    match space {
        Space::Kit => 0..MAKERS.len() as u32,
        Space::Shirt => COMPANIES..COMPANIES + HALF,
        Space::Sleeve => COMPANIES + HALF..COMPANIES + 2 * HALF,
    }
}

/// An invented company.
pub fn sponsor_name(id: u32) -> String {
    if let Some(maker) = MAKERS.get(id as usize) {
        return (*maker).to_string();
    }
    let n = id.saturating_sub(COMPANIES) as usize % (STEMS.len() * TRADES.len());
    format!("{} {}", STEMS[n % STEMS.len()], TRADES[n / STEMS.len()])
}

/// A sponsor in the books.
pub fn party(sponsor: u32) -> super::ledger::Party {
    super::ledger::Party::External(20_000 + sponsor)
}

#[cfg(test)]
mod tests;
