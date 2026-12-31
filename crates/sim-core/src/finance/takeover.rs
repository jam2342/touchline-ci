//! Clubs that change hands (spec 07 §5.21's sale hazard and §5.22's takeover, owners model
//! 1, `planning/m7-owners-plan.md`). Pure: how likely an owner is to sell, who may buy and
//! what he pays, how long it takes, and the books' own record of it. The world supplies the
//! draws, the club's figures and the days (`world::owners`).
//!
//! What a buyer pays goes to the man who sells, so no price touches a club's books. The
//! old owner's loan goes with the club, and the new one's giving is counted from nothing.

use crate::fmath::Exact as _;
use std::collections::BTreeMap;

use chrono::{Days, NaiveDate};
use serde::{Deserialize, Serialize};

use super::FinanceError;
use super::books::Books;
use super::command::Command;
use super::ledger::ClubId;
use super::money::Pence;
use super::owner::{Owner, OwnerKind};
use OwnerKind::*;

/// The owners' model new careers get.
pub const MODEL: u8 = 1;

/// What spec 07's yearly hazards are multiplied by. The 20 clubs of 2025/26 and the three
/// that came up had had their owners for 206 years between them, so a top club is sold once
/// in nine years (`planning/rules/ifr.md`). With the Premier League's mix of owners as a
/// career opens this makes it so (`a_premier_league_club_is_sold_once_in_nine_years`).
pub const HAZARD_FIT: f64 = 2.2;
/// The mean years an owner has had his club when a career opens.
pub const YEARS_HELD: f64 = 9.0;
/// Nobody has had his club longer than this.
const LONGEST: f64 = 45.0;
/// A fund that plans to sell in five to seven years has had its club for up to six.
const FUND_YEARS: f64 = 6.0;

/// How long from the day a club is for sale to a deal, in days (spec 07 §5.22).
pub const TALKS: (f64, f64, f64) = (60.0, 150.0, 400.0);
/// How long the league and the regulator take over the buyer: 90 days, or up to 60 more
/// (`planning/rules/ifr.md`).
pub const REVIEW: (f64, f64, f64) = (30.0, 75.0, 150.0);
/// The share of agreed deals that fall through there, because the buyer is not suitable or
/// cannot show the money (*prior*).
pub const FALLS_THROUGH: f64 = 0.10;
/// How many times a sale may come to nothing before the owner keeps the club.
pub const TRIES: u8 = 2;
/// How far a bidder's own idea of a club's worth lies from the formula's, either way.
pub const OPINION: f64 = 0.2;
/// The days from a sale to the new owner's first say over the manager. The books are never
/// further behind the boards' reviews than this (`World::owner_at`).
pub const SEAT_DAYS: i64 = 8;

/// Spec 07 §5.21's yearly hazard of a sale, before `HAZARD_FIT`: `years` held, `fatigue`
/// what he has put in over his tolerance, and `trouble` whether the club pays its bills a
/// month late. A multi-club group sells like a multi-sport one: the table leaves it out.
/// Supporters and members never sell.
pub fn hazard(kind: OwnerKind, years: f64, fatigue: f64, trouble: bool) -> f64 {
    let (base, exit) = match kind {
        Billionaire => (0.03, 0.0),
        LocalBusiness => (0.05, 0.0),
        StateLinked => (0.01, 0.0),
        MultiSport | MultiClub => (0.06, 0.0),
        PrivateEquity => (0.10, 0.25 * (years - 5.0).max(0.0)),
        FanTrust => return 0.0,
    };
    let pushed = 1.2 * (fatigue - 1.0).max(0.0) + if trouble { 0.6 } else { 0.0 };
    base * pushed.min(3.0).exact_exp() + exit
}

/// The chance that he puts his club up for sale on a given 1st.
pub fn monthly(hazard: f64) -> f64 {
    1.0 - (-HAZARD_FIT * hazard / 12.0).exact_exp()
}

/// How long an owner has had his club when a career opens, from a uniform draw.
pub fn years_held(kind: OwnerKind, u: f64) -> f64 {
    if kind == PrivateEquity { FUND_YEARS * u } else { (-YEARS_HELD * (1.0 - u).exact_ln()).min(LONGEST) }
}

/// The inverse of the triangular distribution on `(min, mode, max)`.
pub fn triangular(u: f64, (min, mode, max): (f64, f64, f64)) -> f64 {
    let split = (mode - min) / (max - min);
    if u < split {
        min + (u * (max - min) * (mode - min)).sqrt()
    } else {
        max - ((1.0 - u) * (max - min) * (max - mode)).sqrt()
    }
}

/// The day `days` whole days after `from`.
pub fn after(from: NaiveDate, days: f64) -> NaiveDate {
    from + Days::new(days as u64)
}

/// How many times its year's income a club of `division` is worth, with its debts and
/// without its squad: England's from spec 07 §5.22, and other countries' two thirds of them
/// (*prior*).
pub fn multiple(english: bool, division: u8) -> f64 {
    let m = match division {
        1 => 3.2,
        2 => 1.6,
        3 => 0.9,
        _ => 0.6,
    };
    if english { m } else { m * 2.0 / 3.0 }
}

/// What the shares are worth in pence: the club's worth, `multiple · income + 0.4 · squad`,
/// scaled by the bidder's `opinion`, less what it owes over what it has. Never below £1.
pub fn price(multiple: f64, income: i128, squad: i128, net_debt: i128, opinion: f64) -> i128 {
    let worth = (multiple * income as f64 + 0.4 * squad as f64) * opinion;
    // Round sums, as in the papers: £10,000.
    let step = 1_000_000;
    ((worth as i128 - net_debt).max(0) / step * step).max(100)
}

/// Whether a bidder can pay `price` and cover the club for two years at `support` a year,
/// what its owner has put in over the last.
pub fn can_pay(owner: &Owner, price: i128, support: i128) -> bool {
    i128::from(owner.wealth.pence()) >= price + 2 * support
}

/// How many look at a club: one, and `0.8 · attraction` more on average.
pub fn bidders(division: u8, u: f64) -> u32 {
    let mean: f64 = 0.8 * match division { 1 => 1.5, 2 => 1.0, _ => 0.5 };
    let (mut k, mut term) = (0, (-mean).exact_exp());
    let mut below = term;
    while u >= below && k < 10 {
        k += 1;
        term *= mean / f64::from(k);
        below += term;
    }
    1 + k
}

/// Who buys clubs in a division, in percent: the mix the opening pack draws its owners from
/// (`data/build_finance_pack.py` and `build_finance_abroad.py`), without the supporters and
/// members, who take a club over only when it fails. `None` where clubs are not for sale:
/// in Germany the members keep the vote (50+1).
pub fn buyers(nation: &str, division: u8) -> Option<&'static [(OwnerKind, u32)]> {
    Some(match (nation, division) {
        ("GER", _) => return None,
        ("FRA", 1) => &[(Billionaire, 35), (PrivateEquity, 25), (MultiClub, 15), (LocalBusiness, 20), (StateLinked, 5)],
        ("FRA", 2) => &[(LocalBusiness, 50), (Billionaire, 20), (MultiClub, 15), (PrivateEquity, 15)],
        ("ESP", 1) => &[(LocalBusiness, 31), (Billionaire, 31), (MultiSport, 19), (PrivateEquity, 19)],
        ("ESP", 2) => &[(LocalBusiness, 52), (MultiSport, 16), (Billionaire, 16), (PrivateEquity, 16)],
        ("ITA", 1) => &[(Billionaire, 40), (PrivateEquity, 20), (MultiSport, 15), (LocalBusiness, 25)],
        ("ITA", 2) => &[(LocalBusiness, 45), (Billionaire, 25), (MultiClub, 15), (PrivateEquity, 15)],
        ("ITA", 3) => &[(LocalBusiness, 90), (MultiClub, 10)],
        ("TUR", 1) => &[(LocalBusiness, 64), (Billionaire, 36)],
        ("TUR", 2) => &[(LocalBusiness, 85), (Billionaire, 15)],
        ("FRA" | "ESP" | "ITA" | "TUR", _) => &[(LocalBusiness, 100)],
        (_, 1) => &[(Billionaire, 35), (MultiSport, 35), (PrivateEquity, 10), (StateLinked, 10), (MultiClub, 10)],
        (_, 2) => &[(Billionaire, 25), (MultiSport, 20), (LocalBusiness, 35), (MultiClub, 10), (PrivateEquity, 10)],
        (_, 3) => &[(LocalBusiness, 67), (Billionaire, 11), (MultiSport, 17), (MultiClub, 5)],
        _ => &[(LocalBusiness, 83), (MultiSport, 11), (Billionaire, 6)],
    })
}

/// A deal between a club's owner and a buyer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bid {
    pub owner: Owner,
    /// What he pays the man who sells.
    pub price: Pence,
    /// The day the league and the regulator decide.
    #[serde(with = "super::date")]
    pub decision: NaiveDate,
}

/// What happens to a club that may be sold (`Command::Ownership`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum Step {
    /// Its owner puts it up for sale.
    Listed,
    /// A buyer has agreed a deal and is being looked at.
    Agreed { bid: Bid },
    /// Nobody can pay for it, or the buyer is turned down. It is still for sale.
    Failed,
    /// The owner keeps it.
    Withdrawn,
    /// The buyer is its owner from here.
    Sold,
}

/// A club up for sale.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Listing {
    pub club: ClubId,
    pub since: NaiveDate,
    /// The day of its last step.
    pub last: NaiveDate,
    /// How often a sale has come to nothing.
    pub failed: u8,
    pub bid: Option<Bid>,
}

/// A club that has changed hands.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Change {
    pub club: ClubId,
    pub date: NaiveDate,
    pub from: Option<OwnerKind>,
    pub to: Owner,
    /// What was paid for the shares; `None` when an administrator sold it.
    pub price: Option<Pence>,
}

/// The owners after each club's first: the day each took over and his ambition in
/// thousandths, oldest first.
pub type Seats = BTreeMap<ClubId, Vec<(NaiveDate, u16)>>;

/// Who took each club over since the books opened, from the saved commands: the days and
/// the new owners' ambition in thousandths, oldest first.
pub fn seats(commands: &[Command]) -> Seats {
    let mut agreed: BTreeMap<ClubId, u16> = BTreeMap::new();
    let mut out: BTreeMap<ClubId, Vec<(NaiveDate, u16)>> = BTreeMap::new();
    for command in commands {
        match command {
            Command::Ownership { club, step: Step::Agreed { bid }, .. } => {
                agreed.insert(*club, bid.owner.ambition);
            }
            Command::Ownership { club, date, step: Step::Sold } => {
                if let Some(ambition) = agreed.remove(club) {
                    out.entry(*club).or_default().push((*date, ambition));
                }
            }
            Command::Takeover { club, sale } => out.entry(*club).or_default().push((sale.date, sale.owner.ambition)),
            _ => {}
        }
    }
    out
}

impl Books {
    /// Every club up for sale, by id.
    pub fn listings(&self) -> impl Iterator<Item = &Listing> {
        self.listings.values()
    }

    pub fn listing(&self, club: ClubId) -> Option<&Listing> {
        self.listings.get(&club)
    }

    /// Every change of hands since the books opened, oldest first.
    pub fn owner_changes(&self) -> &[Change] {
        &self.owner_changes
    }

    /// Record a step of a sale. The same step again changes nothing.
    pub(super) fn ownership(&mut self, club: ClubId, date: NaiveDate, step: &Step) -> Result<bool, FinanceError> {
        let refuse = |why: &str| Err(FinanceError::BadSale(club, why.into()));
        self.ledger().opened(club).ok_or(FinanceError::NotOpen(club))?;
        if self.in_administration(club).is_some() {
            return refuse("an administrator has it");
        }
        let listing = self.listings.get(&club).copied();
        if listing.is_some_and(|l| date < l.last) {
            return refuse("a sale's steps come in order");
        }
        match (step, listing) {
            (Step::Listed, None) => {
                self.listings.insert(club, Listing { club, since: date, last: date, failed: 0, bid: None });
            }
            (Step::Listed, Some(listing)) if listing.since == date => return Ok(false),
            (Step::Listed, Some(_)) => return refuse("it is for sale already"),
            (Step::Sold, None) if self.owner_changes.iter().any(|c| (c.club, c.date) == (club, date)) => return Ok(false),
            (_, None) => return refuse("it is not for sale"),
            (Step::Agreed { bid }, Some(listing)) => match listing.bid {
                Some(now) if now == *bid => return Ok(false),
                Some(_) => return refuse("a deal is agreed already"),
                None => {
                    bid.owner.check().map_err(|e| FinanceError::BadOwner(club, e))?;
                    if !bid.price.is_positive() || bid.decision <= date {
                        return refuse("a deal needs a price and a later day to decide it");
                    }
                    self.listings.insert(club, Listing { last: date, bid: Some(*bid), ..listing });
                }
            },
            (Step::Failed, Some(listing)) if listing.failed > 0 && listing.last == date => return Ok(false),
            (Step::Failed, Some(listing)) => {
                self.listings.insert(club, Listing { last: date, failed: listing.failed + 1, bid: None, ..listing });
            }
            (Step::Withdrawn, Some(_)) => {
                self.listings.remove(&club);
            }
            (Step::Sold, Some(listing)) => {
                let Some(bid) = listing.bid else { return refuse("no deal is agreed") };
                if date < bid.decision {
                    return refuse("the deal is not decided yet");
                }
                self.hand_over(club, date, bid.owner, Some(bid.price))?;
                self.restart_funding(club, None);
            }
        }
        Ok(true)
    }

    /// The new owner's name goes over the door, and the club is not for sale.
    pub(super) fn hand_over(&mut self, club: ClubId, date: NaiveDate, to: Owner, price: Option<Pence>) -> Result<(), FinanceError> {
        let from = self.owner(club).map(|o| o.kind);
        self.set_owner(club, to)?;
        self.owner_changes.push(Change { club, date, from, to, price });
        self.listings.remove(&club);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
