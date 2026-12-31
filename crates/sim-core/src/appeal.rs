//! The manager's appeals against scripted cases (M4b; planning/design-eras-ratings-cases.md,
//! "Records and state machine" and "Outcome draws"). He files within fourteen days of an
//! order. Only the filing is kept, as a dated fact: the ruling on a stay, the hearing and
//! its remedy are drawn from the world's seed and the filing, so a reload and a skip give
//! the same outcome, and nobody can file again for a better one. It belongs to the club:
//! it runs on if he leaves, and only the manager of the day can file or withdraw it.
//!
//! Every rate here is a prior, not a measurement.

use serde::{Deserialize, Serialize};

use crate::{Decision, SimInstant, rng::WorldRng, world::season_of};

const SUB_APPEAL: u16 = 0x0750;
const DAY: i64 = 86_400;
const HOUR: i64 = 3_600;

/// The days a club has to appeal an order (the Premier League's Section W).
pub const WINDOW: i64 = 14 * DAY;
/// In the first cases model an appeal needs this long before the club's last league match
/// to be heard at all.
pub const NOTICE: i64 = 3 * DAY;
/// Days from filing to decision, and from a remittal to its fresh finding: the shortest,
/// the likeliest and the longest.
const HEARING: (f64, f64, f64) = (21.0, 55.0, 120.0);
const REHEARING: (f64, f64, f64) = (21.0, 60.0, 150.0);
/// How an ordinary appeal ends: affirmed, varied, sent back or set aside. A branch the
/// tribunal cannot take here leaves its share to the others.
const REMEDIES: [f64; 4] = [0.60, 0.25, 0.10, 0.05];
/// The chance that a stay is granted: seldom for points, which can be put back, and more
/// often for a ban, whose windows cannot.
const STAY_POINTS: f64 = 0.10;
const STAY_BAN: f64 = 0.40;
/// The chance that a rehearing finds against the club again.
const UPHELD_AGAIN: f64 = 0.70;
/// The share of a points order that a varied one keeps, at least and at most.
const KEPT: (f64, f64) = (0.40, 0.80);

/// One filing.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Appeal {
    pub case: u32,
    pub at: SimInstant,
    /// Whether he also asked for the order to wait.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stay: bool,
    /// The first cases model alone: the club's last league kick-off of the opening season,
    /// and everything is settled a day before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<SimInstant>,
    /// The kick-off after which points would come off another season's table. The hearing
    /// is brought forward to beat it, as the guidance under the Premier League's Rule W.86
    /// allows; a rehearing is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<SimInstant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn: Option<SimInstant>,
}

/// An order of a tribunal.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Order {
    /// `from` is the first season whose table they may come off.
    Points { points: u8, from: u16 },
    Ban { until: SimInstant, renewals: bool },
}

impl Appeal {
    /// Bring a hearing forward to `kickoff` if even the shortest one would end before it.
    pub(crate) fn hurried(self, kickoff: SimInstant) -> Self {
        let beats = after(self.at.seconds(), HEARING.0) <= kickoff.seconds() - DAY;
        Self { before: beats.then_some(kickoff), ..self }
    }

    /// The last moment any ruling can come, and the last for the first decision.
    fn last(&self) -> (i64, i64) {
        let a_day_before = |at: Option<SimInstant>| at.map_or(i64::MAX, |at| at.seconds() - DAY);
        let last = a_day_before(self.by);
        (last, last.min(a_day_before(self.before)))
    }

    /// Whether there is time left to hear it.
    pub(crate) fn in_time(&self) -> bool {
        self.at.seconds() + NOTICE <= self.last().0
    }

    /// The first and last days its decision can come on.
    pub fn expected(&self) -> (SimInstant, SimInstant) {
        let on = |days: f64| SimInstant::from_seconds(after(self.at.seconds(), days).min(self.last().1));
        (on(HEARING.0), on(HEARING.2))
    }

    /// The filing and all that follows from it, in time order.
    pub(crate) fn course(&self, rng: &WorldRng, order: Order) -> Vec<(SimInstant, Decision)> {
        let draws = rng.stream(SUB_APPEAL, u64::from(self.case), self.at.seconds() as u64, 1);
        let unit = |k: u32| draws.unit(k);
        let decided = after(self.at.seconds(), triangular(unit(0), HEARING)).min(self.last().1);
        let mut out = vec![(self.at.seconds(), Decision::Appeal)];
        let ruling = after(self.at.seconds(), 3.0 + (unit(1) * 5.0).floor());
        if self.stay && ruling < decided {
            let chance = if matches!(order, Order::Points { .. }) { STAY_POINTS } else { STAY_BAN };
            out.push((ruling, if unit(2) < chance { Decision::Stay } else { Decision::StayRefused }));
        }
        let reheard = after(decided, triangular(unit(3), REHEARING)).min(self.last().0);
        // A ban that has run out by then has nothing left to hear.
        let time = match order {
            Order::Points { .. } => reheard > decided,
            Order::Ban { until, .. } => reheard > decided && until.seconds() >= reheard + HOUR + DAY,
        };
        let mut shares = REMEDIES;
        if !matches!(order, Order::Points { points: 2.., .. }) {
            shares[1] = 0.0;
        }
        if !time {
            shares[2] = 0.0;
        }
        match pick(unit(4), shares) {
            0 => out.push((decided, Decision::Affirm)),
            1 => {
                let Order::Points { points, .. } = order else { unreachable!("only points are varied") };
                out.push((decided, Decision::Vary(varied(points, unit(5)))));
            }
            2 => {
                out.push((decided, Decision::Remit));
                if unit(6) < UPHELD_AGAIN {
                    out.push((reheard, Decision::Upheld));
                    let served = reheard + HOUR;
                    out.push((served, match order {
                        // Points named for a season still to come wait for it as before.
                        Order::Points { points, from } if season_of(SimInstant::from_seconds(served)) < from => {
                            Decision::DeductNext(points)
                        }
                        Order::Points { points, .. } => Decision::Deduct(points),
                        // What was left of it, to the day it was always to end.
                        Order::Ban { until, renewals } => Decision::RegistrationBan {
                            days: ((until.seconds() - served) / DAY) as u16,
                            renewals,
                        },
                    }));
                } else {
                    out.push((reheard, Decision::Dismissed));
                }
            }
            _ => out.push((decided, Decision::Vacate)),
        }
        if let Some(withdrawn) = self.withdrawn {
            out.retain(|&(at, _)| at < withdrawn.seconds());
            out.push((withdrawn.seconds(), Decision::Withdraw));
        }
        out.into_iter().map(|(at, decision)| (SimInstant::from_seconds(at), decision)).collect()
    }
}

/// The points a varied order takes: fewer than before, and at least one.
fn varied(points: u8, u: f64) -> u8 {
    let kept = f64::from(points) * (KEPT.0 + (KEPT.1 - KEPT.0) * u);
    (kept.ceil() as u8).clamp(1, points - 1)
}

/// Noon in London, `days` whole days after the day of `from`.
fn after(from: i64, days: f64) -> i64 {
    let date = SimInstant::from_seconds(from).to_london().date() + chrono::Days::new(days as u64);
    SimInstant::from_london(date.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon").seconds()
}

/// The inverse of the triangular distribution on `(min, mode, max)`.
fn triangular(u: f64, (min, mode, max): (f64, f64, f64)) -> f64 {
    let split = (mode - min) / (max - min);
    if u < split {
        min + (u * (max - min) * (mode - min)).sqrt()
    } else {
        max - ((1.0 - u) * (max - min) * (max - mode)).sqrt()
    }
}

/// The branch `u` falls in, each as likely as its share of the whole.
fn pick(u: f64, shares: [f64; 4]) -> usize {
    let mut left = u * shares.iter().sum::<f64>();
    for (k, share) in shares.into_iter().enumerate() {
        if left < share {
            return k;
        }
        left -= share;
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The triangle on (0, 1, 4) has area 1/4 left of its mode, so u = 1/4 gives 1. Left
    /// of it F(x) = x²/4, so 1/16 gives 1/2; right of it 1 - F(x) = (4 - x)²/12, so 11/12
    /// gives 3.
    #[test]
    fn the_triangle_is_inverted_by_hand() {
        let shape = (0.0, 1.0, 4.0);
        for (u, x) in [(0.0, 0.0), (1.0 / 16.0, 0.5), (0.25, 1.0), (11.0 / 12.0, 3.0), (1.0, 4.0)] {
            assert!((triangular(u, shape) - x).abs() < 1e-12, "{u}: {}", triangular(u, shape));
        }
    }

    /// A branch that is closed leaves its share to the rest: without a variation the other
    /// three split 60, 10 and 5 parts of 75.
    #[test]
    fn a_closed_branch_is_never_picked() {
        let n = 75_000;
        let mut seen = [0; 4];
        for k in 0..n {
            seen[pick((f64::from(k) + 0.5) / f64::from(n), [0.60, 0.0, 0.10, 0.05])] += 1;
        }
        assert_eq!(seen, [60_000, 0, 10_000, 5_000]);
    }

    /// A varied order always takes less and always takes something, and ten points become
    /// four to eight.
    #[test]
    fn a_varied_order_is_smaller_and_not_empty() {
        for points in 2..=u8::MAX {
            for k in 0..100 {
                let left = varied(points, f64::from(k) / 100.0);
                assert!(left >= 1 && left < points, "{points} became {left}");
            }
        }
        assert_eq!((varied(10, 0.0), varied(10, 0.999)), (4, 8));
    }
}
