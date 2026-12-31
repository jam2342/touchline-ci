//! The public's monthly ratings and prices (spec 05 §5.13 and §5.16).
//!
//! On the 1st of each month the papers print what they make of every player: an ability on
//! the 1-20 scale and what he might cost. An edition moves slowly. It opens on two matches,
//! goes half of the way to what the public now sees and never more than 0.75 of a point a
//! month, and a longer way is finished in the months after without new matches. The number
//! printed changes only once the rating is clearly over the line between two.
//!
//! Pure arithmetic: `world::editions` finds out what the public sees each month. Levels are
//! in points, three to a z. The numbers are spec 05's *design* unless they say otherwise.

use crate::fmath::Exact as _;
use crate::market;
use crate::scouting::{POINT, View};

/// The furthest a rating moves in a month, in points.
pub const STEP: f64 = 0.25 * POINT;
/// Matches since the last edition that open a new look at a player.
pub const MATCHES: usize = 2;
/// How far past the halfway line a rating goes before the printed number follows it.
const CLEAR: f64 = 0.15;
/// A correction under way is dropped if the public comes back to within this, in points.
const SETTLED: f64 = 0.1 * POINT;
/// A player is not rated until the public's error is under this, in points, and he has
/// played this often. The players there when a career opens have played before.
pub const UNRATED: f64 = 0.55 * POINT;
pub const SEEN: usize = 4;

/// A player's rating between editions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rating {
    /// What the editions have worked round to, in points, before rounding.
    pub level: f64,
    /// The number in print.
    pub printed: u8,
    /// Where a move too long for one month is heading.
    towards: Option<f64>,
}

impl Rating {
    /// His first edition.
    pub fn first(level: f64) -> Rating {
        Rating { level, printed: level.round().clamp(1.0, 20.0) as u8, towards: None }
    }

    /// The next month's: `seen` is what the public makes of him now, if he has played
    /// enough since the last one for it to look again.
    pub fn next(self, seen: Option<f64>) -> Rating {
        let mut now = self;
        if let Some(seen) = seen {
            let gap = seen - self.level;
            now.towards = match self.towards {
                Some(_) if gap.abs() <= SETTLED => None,
                Some(_) => Some(seen),
                None if gap.abs() > STEP => Some(seen),
                None => {
                    now.level += gap / 2.0;
                    None
                }
            };
        }
        if let Some(towards) = now.towards {
            let gap = towards - now.level;
            // The first month goes half of the way at most, which past `STEP` twice over is
            // the whole step.
            let most = if self.towards.is_none() { STEP.min(gap.abs() / 2.0) } else { STEP };
            now.level += gap.clamp(-most, most);
            if (towards - now.level).abs() < 1e-9 {
                now.towards = None;
            }
        }
        if (now.level - f64::from(self.printed)).abs() > 0.5 + CLEAR {
            now.printed = now.level.round().clamp(1.0, 20.0) as u8;
        }
        now
    }
}

/// The spread of real fees about a model of them (log sd, spec 05 §5.16).
const SPREAD: f64 = 0.35;
/// The width of a price's range, a fifth to four fifths.
const FIFTH: f64 = 0.8416;
/// Half of a change in what a player is worth is in his price after this many days.
const HALF: f64 = 60.0;

/// What a player might cost: the middle, and the fees a fifth and four fifths of the way up.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct Price {
    pub low: f64,
    pub middle: f64,
    pub high: f64,
}

/// What he is worth for his level and age alone, as a log: his price with three years left.
pub fn worth(level: f64, age: f64, keeper: bool, country: f64) -> f64 {
    (country * market::fee(level, age, keeper, 36.0)).exact_ln()
}

/// That worth `days` later, when it should be `target`.
pub fn smoothed(worth: f64, target: f64, days: f64) -> f64 {
    worth + (1.0 - (-days / HALF).exact_exp2()) * (target - worth)
}

/// The price of a player worth `worth` with `months` left on his contract, when the public
/// knows his level to within `sd` points. His contract counts at once, his form slowly.
pub fn price(worth: f64, months: f64, sd: f64) -> Price {
    let middle = worth.exact_exp() * market::contract_curve(months);
    let spread = SPREAD.exact_hypot(market::LEVEL_FEE * sd / POINT) * if months < 12.0 { 1.3 } else { 1.0 };
    let side = (FIFTH * spread).exact_exp();
    Price { low: middle / side, middle, high: middle * side }
}

/// Whether the public has seen enough of a player to rate him.
pub fn rated(view: View, matches: usize, there_from_the_start: bool) -> bool {
    view.sd < UNRATED && (there_from_the_start || matches >= SEEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} is not {b}");
    }

    /// Spec 05 §5.13's worked example: a player rated in the middle starts six matches and
    /// the public now has him 0.95 z up, at 13.35. He then plays no more.
    #[test]
    fn a_rating_works_round_to_what_the_public_saw() {
        let seen = 10.5 + 3.0 * 0.95;
        let opening = Rating::first(10.5);
        assert_eq!(opening.printed, 11);
        let one = opening.next(Some(seen));
        close(one.level, 11.25);
        assert_eq!(one.printed, 11);
        let two = one.next(None);
        close(two.level, 12.0);
        assert_eq!(two.printed, 12);
        let three = two.next(None);
        close(three.level, 12.75);
        assert_eq!(three.printed, 13);
        let four = three.next(None);
        close(four.level, 13.35);
        assert_eq!((four.printed, four.towards), (13, None));
        assert_eq!(four.next(None), four);
    }

    /// Whatever the public sees, a rating moves a step a month at most, never past what it
    /// is heading for, and the printed number stays within 0.65 of the rating.
    #[test]
    fn a_rating_never_jumps_or_overshoots() {
        let mut rating = Rating::first(10.0);
        let mut heading = 10.0;
        for month in 0..5_000u32 {
            // A plain walk over the whole scale, with a look two months in three.
            let seen = 1.0 + f64::from(month.wrapping_mul(2_654_435_761) >> 8) / f64::from(1u32 << 24) * 19.0;
            let look = (month % 3 != 0).then_some(seen);
            if let Some(seen) = look { heading = seen; }
            let next = rating.next(look);
            assert!((next.level - rating.level).abs() <= STEP + 1e-12);
            let (before, after) = (heading - rating.level, heading - next.level);
            assert!(before * after >= -1e-12 && after.abs() <= before.abs() + 1e-12, "{before} then {after}");
            assert!((next.level - f64::from(next.printed)).abs() <= 0.65 + 1e-12);
            // It was within 0.65 and moved 0.75 at most, and 1.4 rounds to one.
            assert!(next.printed.abs_diff(rating.printed) <= 1);
            rating = next;
        }
    }

    /// A small change is met half way and leaves nothing to finish; a correction under way is
    /// dropped when the public comes back to where the rating has got to.
    #[test]
    fn a_correction_ends_when_the_public_comes_back() {
        let small = Rating::first(12.0).next(Some(12.6));
        close(small.level, 12.3);
        close(small.next(None).level, 12.3);
        let moving = Rating::first(12.0).next(Some(15.0));
        close(moving.level, 12.75);
        let back = moving.next(Some(12.9));
        assert_eq!((back.level, back.towards), (moving.level, None));
    }

    /// Spec 05 §5.16's contract factors at 18 and 6 months, 0.731 and 0.328, the 1.3 of a
    /// contract in its last year, and a range that says how well he is known: with an error
    /// of 0.35 z it is √(0.35² + (1.25·0.35)²) = 0.5603 wide in logs.
    #[test]
    fn a_price_follows_the_contract_and_what_is_known() {
        let worth = worth(10.5, 27.0, false, 1.0);
        close(worth.exp(), market::fee(10.5, 27.0, false, 36.0));
        let (long, middling, short) = (price(worth, 36.0, 1.05), price(worth, 18.0, 1.05), price(worth, 6.0, 1.05));
        assert!((middling.middle / long.middle - 0.731).abs() < 1e-3);
        assert!((short.middle / long.middle - 0.328).abs() < 1e-3);
        let wide = |p: Price| (p.high / p.middle).ln() / FIFTH;
        assert!((wide(long) - 0.5603).abs() < 1e-4);
        assert!((wide(short) / wide(long) - 1.3).abs() < 1e-9);
        close((long.low * long.high).sqrt(), long.middle);
        close(price(worth, 0.0, 1.0).middle, 0.0);
    }

    /// Two steps of a month are one of two, and half of a change is in after sixty days.
    #[test]
    fn a_worth_follows_with_a_half_life() {
        close(smoothed(0.0, 1.0, 60.0), 0.5);
        close(smoothed(smoothed(3.0, 1.0, 30.0), 1.0, 31.0), smoothed(3.0, 1.0, 61.0));
        // A fifth and four fifths of a normal are 0.8416 deviations out.
        assert!((crate::medical::normal_cdf(FIFTH) - 0.8).abs() < 1e-4);
    }
}
