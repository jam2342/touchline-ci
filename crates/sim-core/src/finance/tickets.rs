//! Ticket prices, season-ticket holders and the waiting list (spec 07 §5.8-§5.10; plan in
//! planning/m7-tickets-plan.md). Pure: the world gives a club's season of demand and its
//! prices, and this says who holds a season ticket, who waits for one, who pays at the gate
//! and what that does to the three matchday incomes.
//!
//! Everything is measured against the same club had it never changed a price, worked out
//! beside it by the same steps. So a club that leaves its prices alone earns the opening
//! pack's figures exactly, whatever its support does, and the pack never has to say how many
//! holders it had in mind.
//!
//! Walk-up sales are the crowd less the holders: `min(D, seats) − min(D, holders)` for a
//! demand `D`, so their mean is the difference of two of the crowd model's closed forms
//! (planning/proofs/Tickets.lean).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::books::{Books, Schedule};
use super::ledger::ClubId;
use super::money::Pence;
use super::owner::OwnerKind;
use super::turn::{MATCHDAY, STAFF};
use super::{FinanceError, chart};
use crate::crowds::mean_crowd;
use crate::medical::normal_cdf;

/// The model new careers get.
pub const MODEL: u8 = 1;
/// The opening pack's price, in thousandths.
pub const PAR: u16 = 1_000;
/// Prices stay between half and twice the pack's.
pub const RANGE: (u16, u16) = (500, 2_000);
/// The most a manager may change a price in a year, in thousandths: as far as the board has
/// figures for.
pub const MOST: i16 = 100;
/// The most supporters who own their club let a price rise in a year (spec 07 §5.9).
pub const TRUST_MOST: i16 = 20;

/// What a season ticket costs a match, against the price at the gate (a *prior*). With the
/// pack's split of 40 to 45 it puts 64 of 100 of a usual crowd on season tickets.
const DISCOUNT: f64 = 0.5;
/// The most of a ground held on season tickets.
const HELD: f64 = 0.80;
/// Holders who renew at last year's price, and what a price and a season do to that.
const RENEW: f64 = 0.90;
const LOYALTY: f64 = 0.35;
const FORM: f64 = 0.10;
const RENEWED: (f64, f64) = (0.60, 0.985);
/// Who is still on the waiting list a year later, and who joins it of those turned away.
const WAITS: f64 = 0.90;
const JOINS: f64 = 0.30;
/// Hospitality's occupancy: where it starts, what demand and the visitor add. The logistic
/// curve is read as a normal's (a logit is 1.702 probits, never 0.01 apart), whose mean over
/// a normal demand has a closed form.
const BOXES: [f64; 3] = [-0.4, 0.9, 0.4];
const PROBIT: f64 = 1.702;

/// What walk-up demand loses to a price, in the third division and below more and at the
/// country's six biggest clubs less.
pub fn elasticity(division: u8, big: bool) -> f64 {
    0.9 + if division >= 3 { 0.2 } else { 0.0 } - if big { 0.2 } else { 0.0 }
}

/// The share of a usual crowd on season tickets, from what the pack earns on them and at the
/// gate.
pub fn holding(season_tickets: Pence, gate: Pence) -> f64 {
    let heads = [season_tickets.pence() as f64 / DISCOUNT, gate.pence() as f64];
    if heads[0] + heads[1] > 0.0 { heads[0] / (heads[0] + heads[1]) } else { 0.0 }
}

/// A club's two prices, in thousandths of the opening pack's.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Prices {
    pub season_ticket: u16,
    pub walk_up: u16,
}

impl Default for Prices {
    fn default() -> Self {
        Self { season_ticket: PAR, walk_up: PAR }
    }
}

impl Prices {
    fn parts(self) -> [f64; 2] {
        [self.season_ticket, self.walk_up].map(|p| f64::from(p) / f64::from(PAR))
    }

    /// Both moved by the log `change`, inside `RANGE`.
    pub fn moved(self, change: f64) -> Self {
        let to = |p: u16| (f64::from(p) * libm::exp(change)).round().clamp(f64::from(RANGE.0), f64::from(RANGE.1)) as u16;
        Self { season_ticket: to(self.season_ticket), walk_up: to(self.walk_up) }
    }
}

/// Who set a club's prices for a season.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Setter {
    Board,
    Manager,
}

/// A club's prices for the season that starts in `season`, set before its season tickets go
/// on sale.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub club: ClubId,
    pub season: u16,
    pub prices: Prices,
    pub by: Setter,
}

/// Every policy set, by season and club.
pub type Policies = BTreeMap<(u16, ClubId), Policy>;

impl Books {
    /// Set a club's prices for a season; the same again changes nothing. Until the season
    /// starts they can be set again (the world keeps the dates).
    pub(super) fn set_prices(&mut self, policy: Policy) -> Result<bool, FinanceError> {
        self.ledger().opened(policy.club).ok_or(FinanceError::NotOpen(policy.club))?;
        let out = |p: u16| !(RANGE.0..=RANGE.1).contains(&p);
        if out(policy.prices.season_ticket) || out(policy.prices.walk_up) {
            return Err(FinanceError::BadPrices(policy.club));
        }
        Ok(self.policies.insert((policy.season, policy.club), policy) != Some(policy))
    }

    /// The policy set for that season, if one has been.
    pub fn policy(&self, club: ClubId, season: u16) -> Option<&Policy> {
        self.policies.get(&(season, club))
    }

    /// What the club charges in `season`: its latest policy by then, or the pack's prices.
    pub fn prices(&self, club: ClubId, season: u16) -> Prices {
        let from = season.saturating_sub(BACK);
        (from..=season).rev().find_map(|s| self.policy(club, s)).map(|p| p.prices).unwrap_or_default()
    }

    /// Whether every club's prices for `season` are set.
    pub fn priced(&self, season: u16) -> bool {
        self.policies.range((season, 0)..=(season, ClubId::MAX)).count() == self.ledger().clubs().count()
    }
}

/// Every club's prices are set every year, so the latest is never further back than this.
const BACK: u16 = 2;

/// A club's league season at home: who would come at the opening pack's prices.
#[derive(Clone, Debug, PartialEq)]
pub struct House {
    /// The middle of the log of demand for each visitor, and that visitor's size against the
    /// others' as a log, held to ±1.
    pub visits: Vec<(f64, f64)>,
    pub noise: f64,
    pub seats: f64,
    /// The seats it had when the career opened, before any new stand.
    pub opened: f64,
    /// `holding`, and `elasticity`.
    pub share: f64,
    pub elasticity: f64,
    /// How far its support has wandered since the career opened, already in the middles.
    pub drift: f64,
}

impl House {
    /// The same season in the ground the club opened with.
    fn unbuilt(&self) -> House {
        House { seats: self.opened, ..self.clone() }
    }

    fn mean(&self, of: impl Fn(f64, f64) -> f64) -> f64 {
        self.visits.iter().map(|&(middle, size)| of(middle, size)).sum::<f64>() / self.visits.len().max(1) as f64
    }

    /// The mean crowd with demand moved by the log `shift`.
    pub fn crowd(&self, shift: f64) -> f64 {
        self.mean(|middle, _| mean_crowd(middle + shift, self.noise, self.seats))
    }

    /// The mean demand, those with no seat to be had counted too.
    pub fn demand(&self, shift: f64) -> f64 {
        self.mean(|middle, _| libm::exp(middle + shift + self.noise * self.noise / 2.0))
    }

    /// The mean of those who come beyond the season-ticket holders.
    pub fn walk_ups(&self, shift: f64, holders: f64) -> f64 {
        self.mean(|middle, _| {
            mean_crowd(middle + shift, self.noise, self.seats) - mean_crowd(middle + shift, self.noise, holders.min(self.seats))
        })
    }

    /// How full hospitality is when the log of demand is `demand`, exactly.
    pub fn boxes(&self, demand: f64, size: f64) -> f64 {
        normal_cdf((BOXES[0] + BOXES[1] * (demand - libm::log(self.seats)) + BOXES[2] * size) / PROBIT)
    }

    /// And over a season: for a normal `Z`, the mean of `Φ(a + bZ)` is `Φ(a/√(1 + b²))`.
    pub fn mean_boxes(&self, shift: f64) -> f64 {
        let b = BOXES[1] * self.noise / PROBIT;
        self.mean(|middle, size| {
            let a = (BOXES[0] + BOXES[1] * (middle + shift - libm::log(self.seats)) + BOXES[2] * size) / PROBIT;
            normal_cdf(a / libm::sqrt(1.0 + b * b))
        })
    }

    /// How many want a season ticket at `price`: their share of the crowd that price would
    /// draw, up to `HELD` of the ground.
    pub fn wanted(&self, price: f64) -> f64 {
        (self.share * self.crowd(-self.elasticity * libm::log(price))).min(HELD * self.seats)
    }

    /// How many would hold one if there were places for all of them.
    fn seekers(&self, price: f64) -> f64 {
        self.share * self.demand(-self.elasticity * libm::log(price))
    }

    /// The log of demand against the seats at the price the club charges: above nothing when
    /// people are turned away.
    pub fn excess(&self, shift: f64) -> f64 {
        libm::log(self.demand(shift) / self.seats)
    }
}

/// Season-ticket holders and the waiting list behind them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Holders {
    pub holders: f64,
    pub waiting: f64,
}

impl Holders {
    /// Spec 07 §5.9's year. Holders renew by the price's change and the season's `form` (in
    /// standard deviations). What they leave of the places `wanted` goes to the waiting list
    /// first and then to anyone else who buys one, as many as leave in a usual year. The list
    /// loses a tenth and takes in three in ten of those turned away.
    pub fn next(self, house: &House, wanted: f64, price: f64, form: f64, turned_away: f64) -> Self {
        let rate = (RENEW * libm::pow(price, -LOYALTY) * libm::exp(FORM * form)).clamp(RENEWED.0, RENEWED.1);
        let kept = (rate * self.holders).min(HELD * house.seats);
        let places = (wanted - kept).max(0.0);
        let listed = places.min(self.waiting);
        let others = (places - listed).min((1.0 - RENEW) * wanted);
        Self {
            holders: kept + listed + others,
            waiting: (WAITS * self.waiting - listed + JOINS * turned_away).max(0.0),
        }
    }
}

/// One club's season of ticket sales, beside the same season had it never changed a price or
/// built a stand.
#[derive(Clone, Debug, PartialEq)]
pub struct Sale {
    pub house: House,
    pub prices: Prices,
    pub sold: Holders,
    pub unchanged: Holders,
    /// What its prices do to the log of demand.
    pub shift: f64,
}

impl Sale {
    /// The season the career opens in: the pack's prices, as many holders as want to be, and
    /// a waiting list where its own rule keeps it. A year of `J` joiners and `L` places left
    /// takes a list of `W` to `0.9·W − min(L, W) + J`, which stands still at `(J − L)/0.1` if
    /// that is `L` or more, and otherwise, with places for all of it, at `J/1.1`.
    pub fn opening(house: House) -> Self {
        let holders = house.wanted(1.0);
        let joins = JOINS * (house.demand(0.0) - house.crowd(0.0));
        let left = (1.0 - RENEW) * holders;
        let listed = (joins - left) / (1.0 - WAITS);
        let waiting = if listed >= left { listed } else { joins / (2.0 - WAITS) };
        let sold = Holders { holders, waiting };
        Self { house, prices: Prices::default(), sold, unchanged: sold, shift: 0.0 }
    }

    /// The season after: its demand, its prices and how the last one went.
    pub fn next(&self, house: House, prices: Prices, form: f64) -> Self {
        let away = |house: &House, shift: f64| house.demand(shift) - house.crowd(shift);
        let [season, gate] = prices.parts();
        let sold = self.sold.next(&house, house.wanted(season), season / self.prices.parts()[0], form, away(&self.house, self.shift));
        let unbuilt = house.unbuilt();
        let unchanged = self.unchanged.next(&unbuilt, unbuilt.wanted(1.0), 1.0, form, away(&self.house.unbuilt(), 0.0));
        // The ticketed part of demand is the holders, or everyone who would be one where
        // there are not the places: where a price only shortens the queue, the queue moves.
        let asked = |held: Holders, price: f64| held.holders.max(house.seekers(price));
        let still = if house.share > 0.0 { asked(sold, season) / asked(unchanged, 1.0) } else { 1.0 };
        let walk_up = libm::pow(gate, -house.elasticity);
        let shift = libm::log(house.share * still + (1.0 - house.share) * walk_up);
        Self { house, prices, sold, unchanged, shift }
    }

    /// What the prices and the new seats do to the gate, season tickets and hospitality: each
    /// income over what it would be had neither changed. A new stand has boxes like the rest.
    pub fn effects(&self) -> [f64; 3] {
        let [season, gate] = self.prices.parts();
        let over = |now: f64, then: f64| if then > 0.0 { now / then } else { 1.0 };
        let (house, unbuilt) = (&self.house, self.house.unbuilt());
        [
            gate * over(house.walk_ups(self.shift, self.sold.holders), unbuilt.walk_ups(0.0, self.unchanged.holders)),
            season * over(self.sold.holders, self.unchanged.holders),
            house.seats / house.opened * over(house.mean_boxes(self.shift), unbuilt.mean_boxes(0.0)),
        ]
    }

    /// A match's gate and hospitality over the season's mean, when the log of its demand,
    /// the prices' part in it, was `demand` and at most `room` could come.
    pub fn takings(&self, demand: f64, size: f64, room: f64) -> [f64; 2] {
        let over = |now: f64, mean: f64| if mean > 0.0 { now / mean } else { 1.0 };
        let paid = (libm::exp(demand).min(room) - self.sold.holders).max(0.0);
        [
            over(paid, self.house.walk_ups(self.shift, self.sold.holders)),
            over(self.house.boxes(demand, size), self.house.mean_boxes(self.shift)),
        ]
    }
}

impl Sale {
    /// The same for a night in Europe, when everyone buys a ticket: its crowd over the
    /// season's mean, and hospitality's.
    pub fn night(&self, demand: f64) -> [f64; 2] {
        [
            libm::exp(demand).min(self.house.seats) / self.house.crowd(self.shift),
            self.house.boxes(demand, 0.0) / self.house.mean_boxes(self.shift),
        ]
    }
}

/// How a board moves its prices for the next season (spec 07 §5.9), as a log: half the way
/// to where `demand` (`House::excess`) would meet the seats, no more than 5% down or 8% up,
/// times the owner's wish for profit. A club that opened with seats to spare chose its price
/// knowing it, so it answers only to being emptier or fuller than its `usual`. Supporters who
/// own their club let nothing rise more than 2%.
pub fn board_moves(demand: f64, usual: f64, elasticity: f64, owner: OwnerKind) -> f64 {
    let excess = demand - usual.min(0.0);
    let change = (0.5 * excess / elasticity).clamp(-0.05, 0.08) * owner.profit();
    if owner == OwnerKind::FanTrust { change.min(f64::from(TRUST_MOST) / 1_000.0) } else { change }
}

/// `amount` times a share, to the penny, the share read to a millionth.
pub fn part(amount: i128, share: f64) -> i128 {
    amount * millionths(share) / 1_000_000
}

pub fn millionths(share: f64) -> i128 {
    (share * 1e6).round() as i128
}

/// Put a season's matchday income at `amounts`, in `MATCHDAY`'s order, with the non-playing
/// staff kept at their share of revenue as the season turn keeps them.
pub fn reprice(schedule: &mut Schedule, amounts: [i128; 3]) -> Result<(), FinanceError> {
    let revenue = |s: &Schedule| -> i128 {
        s.annual.iter().filter(|(code, _)| chart::lookup(**code).is_some_and(|c| c.kind == chart::Kind::Revenue))
            .map(|(_, p)| i128::from(p.pence())).sum()
    };
    let pence = |amount: i128| i64::try_from(amount).map(Pence::new).map_err(|_| FinanceError::Overflow);
    let before = revenue(schedule);
    for (account, amount) in MATCHDAY.into_iter().zip(amounts) {
        if schedule.annual.contains_key(&account) {
            schedule.annual.insert(account, pence(amount)?);
        }
    }
    let after = revenue(schedule);
    if before > 0 && let Some(staff) = schedule.annual.get_mut(&STAFF) {
        *staff = pence(i128::from(staff.pence()) * after / before)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
