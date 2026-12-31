//! Set-piece routines and defensive setups from rules revision 5 (spec 03 §5.5): who
//! stands where for a corner or a crossed free kick, the delivery, and the first contact
//! (spec 01 §5.11) with screens, timed runs and markers. Spots are in the attacking side's
//! own frame for a delivery from its left (y = 0) and mirrored for one from the right.

use super::*;
use crate::v2::tactics::{CornerRoutine, FreeKickChoice, Marking};

/// Draw keys of their own, so the routines leave the other draws where they were.
const DK_CORNER: u16 = 32;
const DK_CONTEST: u16 = 33;
const DK_FK_SHORT: u16 = 34;

/// C7: how often a side that takes corners quickly finds the defence not yet set (spec
/// 03: about 3% of all corners are quick, from the sides that look for them).
const P_QUICK: f64 = 0.12;
/// A screen is called as a foul this often (*prior*): one on the keeper more often.
const P_SCREEN_FOUL: f64 = 0.04;
const P_KEEPER_SCREEN_FOUL: f64 = 0.08;
/// A defender on a post keeps out this share of goal-bound shots (*prior*).
pub(super) const P_LINE_CLEAR: f64 = 0.12;
/// How far a timed run has carried the runner toward the ball as it is struck: spec 01
/// §5.11's −0.4 s head start. A marker holding him cuts it.
const RUN_START: f64 = 0.6;
const RUN_HELD: f64 = 0.5;
/// A screened player is this much later to the ball (spec 01 §5.11: +0.3 s).
const SCREENED: f64 = 0.3;
/// A tight marker's cost to his man's first-contact utility (spec 01 §5.11 `α_m`).
const MARKED: f64 = 0.1;
/// A marker tracking a runner reacts to the run, a step behind it.
const FOLLOW: f64 = 0.3;
/// A zonal defender set in the zone the ball arrives in attacks it first.
const ZONE_SET: f64 = 0.5;
const ZONE_REACH: f64 = 2.0;
/// An attacker on a timed run jumps with momentum; a set defender jumps from standing.
const RUN_JUMP: f64 = 0.25;
/// A rehearsed delivery gives its assigned targets a head start on first contact.
const TARGET_READY: f64 = 0.30;
/// Keeper claims (spec 01 §5.11; `g0` refit to about 8-12% of corners claimed, PL).
const CLAIM_G0: f64 = -0.4;
const CLAIM_FALLOFF: f64 = 0.45;
const CLAIM_SCREEN: f64 = 0.8;
/// A defender arriving within this long of the winner challenges the header.
const CHALLENGED: f64 = 0.35;
/// Share of won first contacts that are headed at goal, by where the contact is.
const HEADED_SIX: f64 = 0.75;
const HEADED_SPOT: f64 = 0.6;
const HEADED_DEEP: f64 = 0.4;
/// Interceptions in the box sometimes fall back to an attacker (spec 01 §5.11).
const P_WEAK_CLEARANCE: f64 = 0.15;

pub(crate) fn free_kick_in_range(own: Pt) -> bool {
    own.x >= 75.0 && (own.y - 34.0).abs() < 16.0 && own.goal_dist() < 32.0
}

/// How the ball travels (spec 01 §5.11's keeper-claim terms).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Swing {
    /// Curling toward goal: the keeper's ball if it is close enough.
    In,
    /// Curling away: the keeper cannot come for it; defenders turn to meet it.
    Out,
    /// Low and hard: no claim, little time to react.
    Driven,
    /// A flat ball from an angle or a central free kick.
    Flat,
    /// The second ball of a flick-on.
    Flick,
}

impl Swing {
    /// Spec 01 §5.11's claim terms: −0.5 for an out-swinger, +0.3 for a high ball.
    fn claim(self) -> f64 {
        match self {
            Self::In => 0.3,
            Self::Out => -0.2,
            Self::Driven => -1.5,
            Self::Flat => -0.3,
            Self::Flick => f64::NEG_INFINITY,
        }
    }

    /// Extra arrival time for defenders, who meet a ball curling away or driven at them.
    fn defender_delay(self) -> f64 {
        match self {
            Self::Out => 0.15,
            Self::Driven => 0.2,
            Self::Flick => 0.3,
            Self::In | Self::Flat => 0.0,
        }
    }
}

/// A player's part in a staged set piece.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Job {
    Free,
    Taker,
    /// Attacks the delivery from his spot; a runner arrives on the move.
    Attack { run: bool },
    /// Screens one opponent (a defender or the keeper) and does not go for the ball.
    Screen(u8),
    /// Waits at the edge of the box for a pull-back or the second ball.
    Edge,
    /// The short option by the corner flag (C4).
    Short,
    /// Rest defence.
    Back,
    Zone,
    Mark(u8),
    Post,
    /// Left upfield for the counter.
    Up,
}

#[derive(Clone, Copy)]
enum Slot {
    Header(f64, f64),
    Runner(f64, f64),
    ScreenKeeper(f64, f64),
    ScreenGuard(f64, f64),
    Edge(f64, f64),
    Short(f64, f64),
}

/// The attacking spots of each routine, filled in order up to the men it commits; the
/// best headers take the header and runner spots.
fn slots(routine: CornerRoutine) -> &'static [Slot] {
    use Slot::*;
    match routine {
        CornerRoutine::Mixed => &[
            Header(96.5, 31.5),
            Runner(97.0, 35.5),
            Header(97.0, 40.5),
            Header(93.0, 34.0),
            Header(89.0, 30.0),
            Edge(87.5, 38.0),
            Edge(85.5, 26.0),
        ],
        CornerRoutine::NearPost => &[
            ScreenKeeper(103.0, 33.4),
            Runner(95.5, 32.0),
            Header(99.5, 34.5),
            ScreenGuard(98.6, 30.8),
            Header(98.5, 39.0),
            Header(93.5, 35.0),
            Edge(87.5, 36.0),
            Edge(85.5, 26.0),
        ],
        CornerRoutine::FarPost => &[
            Runner(94.5, 36.0),
            Header(96.0, 44.0),
            Header(99.0, 31.0),
            Header(99.5, 35.0),
            Header(93.5, 33.0),
            Edge(87.5, 38.0),
            Edge(85.5, 28.0),
        ],
        CornerRoutine::Flick => &[
            Runner(96.0, 29.0),
            Runner(95.0, 38.0),
            Runner(93.0, 41.5),
            Header(99.5, 34.5),
            Header(93.5, 33.0),
            Edge(87.5, 37.0),
            Edge(85.5, 27.0),
        ],
        CornerRoutine::Short => &[
            Short(101.0, 9.0),
            Header(98.0, 31.0),
            Header(99.5, 35.0),
            Header(97.5, 40.0),
            Edge(88.0, 33.0),
            Header(93.5, 36.0),
            Edge(86.0, 40.0),
        ],
        CornerRoutine::PullBack => &[
            Edge(87.5, 31.0),
            Edge(88.0, 37.5),
            Header(99.0, 31.0),
            Header(99.5, 35.0),
            Header(98.0, 40.0),
            Header(93.5, 34.0),
            Edge(85.0, 25.0),
        ],
        CornerRoutine::Stack => &[
            Runner(93.0, 36.0),
            Runner(93.6, 37.2),
            Runner(92.4, 38.4),
            ScreenGuard(97.2, 33.6),
            ScreenGuard(97.2, 36.6),
            Edge(87.5, 34.0),
            Header(99.0, 31.0),
        ],
        CornerRoutine::Driven => &[
            Runner(96.0, 31.0),
            Header(99.5, 34.5),
            Runner(91.5, 34.0),
            Header(98.0, 40.0),
            Edge(87.5, 37.0),
            Header(93.0, 29.0),
            Edge(85.5, 26.0),
        ],
    }
}

/// Zones in the order a zonal side fills them, the best headers first.
const ZONES: [(f64, f64); 10] = [
    (99.0, 34.0),
    (99.5, 30.5),
    (99.0, 37.5),
    (96.0, 34.0),
    (96.5, 29.0),
    (96.5, 39.0),
    (93.0, 31.0),
    (93.0, 37.0),
    (89.0, 34.0),
    (97.0, 22.0),
];

/// The staged set piece.
pub(super) struct Setup {
    pub(super) job: [Job; N],
    routine: CornerRoutine,
    keeper_screened: bool,
    screened: [bool; N],
    right: bool,
}

impl Setup {
    /// The defender marking attacker `j`, if a marker is on him and free of screens.
    fn marker(&self, j: usize) -> Option<usize> {
        (0..N).find(|&d| self.job[d] == Job::Mark(j as u8) && !self.screened[d])
    }
}

fn aerial(s: &Skills) -> f64 {
    s.aerial + 0.5 * s.height
}

impl Sim<'_> {
    fn place(side: usize, right: bool, x: f64, y: f64) -> Pt {
        Pt::new(x, if right { WIDTH - y } else { y }).frame(side)
    }

    /// Take the best of `pool` by `score` (ties to the lower index).
    fn pick(&self, pool: &mut Vec<usize>, score: impl Fn(&Skills, Role) -> f64) -> Option<usize> {
        let (n, _) = pool.iter().enumerate().max_by(|&(_, &a), &(_, &b)| {
            let s = |k: usize| score(&self.skills[k], self.role(k));
            s(a).total_cmp(&s(b)).then(b.cmp(&a))
        })?;
        Some(pool.remove(n))
    }

    /// Stage a corner or a crossed free kick: the routine's spots for the attackers, the
    /// rest defence against the men left up, and the defending side's setup.
    pub(super) fn stage_routine(
        &mut self,
        side: usize,
        right: bool,
        routine: CornerRoutine,
    ) -> Setup {
        let opp = 1 - side;
        let def = self.plans[opp].set_plays;
        let place = |x, y| Self::place(side, right, x, y);
        let mut job = [Job::Free; N];
        job[self.carrier] = Job::Taker;
        let mut pool: Vec<usize> = self
            .mates(side)
            .filter(|&j| self.role(j) != Role::Keeper && j != self.carrier)
            .collect();
        // Keep at least two more back than they leave up. With nobody up, commit
        // one more to the box.
        let rest = (routine.rest_defence() - u8::from(def.left_up == 0)).max(def.left_up + 2);
        let commit = pool.len().saturating_sub(usize::from(rest));
        let spots = &slots(routine)[..commit.min(slots(routine).len())];
        // Headers first, so the screens and the edge go to the others.
        let mut screens = Vec::new();
        for &slot in spots {
            if let Slot::Header(x, y) | Slot::Runner(x, y) = slot
                && let Some(j) = self.pick(&mut pool, |s, _| aerial(s))
            {
                job[j] = Job::Attack { run: matches!(slot, Slot::Runner(..)) };
                self.p[j].pos = place(x, y);
            }
        }
        for &slot in spots {
            let (j, at) = match slot {
                Slot::ScreenKeeper(x, y) | Slot::ScreenGuard(x, y) => {
                    let j = self.pick(&mut pool, |s, _| s.strength + 0.3 * s.height);
                    if let Some(j) = j {
                        screens.push((j, matches!(slot, Slot::ScreenKeeper(..))));
                    }
                    (j, (x, y))
                }
                Slot::Edge(x, y) => {
                    (self.pick(&mut pool, |s, _| s.finish + 0.3 * s.composure), (x, y))
                }
                Slot::Short(x, y) => (self.pick(&mut pool, |s, _| s.cross + 0.5 * s.pass), (x, y)),
                Slot::Header(..) | Slot::Runner(..) => continue,
            };
            if let Some(j) = j {
                job[j] = match slot {
                    Slot::Edge(..) => Job::Edge,
                    Slot::Short(..) => Job::Short,
                    _ => Job::Free,
                };
                self.p[j].pos = place(at.0, at.1);
            }
        }

        // The defending side: the men left up, the posts, then its marking.
        let mut defs: Vec<usize> =
            self.mates(opp).filter(|&k| self.role(k) != Role::Keeper).collect();
        let ups: &[(f64, f64)] = match def.left_up {
            0 => &[],
            1 => &[(52.0, 34.0)],
            _ => &[(50.0, 25.0), (50.0, 43.0)],
        };
        let mut up_at = Vec::new();
        for &(x, y) in ups.iter().take(defs.len().saturating_sub(5)) {
            let forward = |r: Role| match r {
                Role::Striker => 3.0,
                Role::InsideForward | Role::Winger => 2.0,
                Role::Creator => 1.0,
                _ => 0.0,
            };
            if let Some(k) = self.pick(&mut defs, |s, r| forward(r) + 0.3 * s.pace) {
                job[k] = Job::Up;
                self.p[k].pos = place(x, y);
                up_at.push((x, y));
            }
        }
        for g in 0..def.post_guards.min(2) {
            if defs.len() <= 4 {
                break;
            }
            if let Some(k) = self.pick(&mut defs, |s, _| -aerial(s)) {
                job[k] = Job::Post;
                self.p[k].pos = place(104.2, if g == 0 { 30.7 } else { 37.3 });
            }
        }
        let mut zones = ZONES.iter();
        let mut zone = |sim: &mut Self, defs: &mut Vec<usize>, job: &mut [Job; N]| {
            let Some(&(x, y)) = zones.next() else { return false };
            let Some(k) = sim.pick(defs, |s, _| aerial(s)) else { return false };
            job[k] = Job::Zone;
            sim.p[k].pos = place(x, y);
            true
        };
        let threats = |sim: &Self, job: &[Job; N]| {
            let mut list: Vec<usize> = sim
                .mates(side)
                .filter(|&j| matches!(job[j], Job::Attack { .. } | Job::Screen(_)))
                .collect();
            list.extend(sim.mates(side).filter(|&j| matches!(job[j], Job::Edge | Job::Short)));
            list
        };
        // Screens are not yet resolved: mark them as screeners for now.
        for &(j, _) in &screens {
            job[j] = Job::Screen(u8::MAX);
        }
        let mark = |sim: &mut Self, defs: &mut Vec<usize>, job: &mut [Job; N], j: usize| {
            let Some(k) = sim.pick(defs, |s, _| aerial(s) + 0.5 * s.mark) else {
                return;
            };
            job[k] = Job::Mark(j as u8);
            let at = sim.p[j].pos.frame(side);
            sim.p[k].pos = at.toward(Pt::new(104.0, 34.0), 1.0).frame(side);
        };
        match def.marking {
            Marking::Zonal => {
                while !defs.is_empty() && zone(self, &mut defs, &mut job) {}
            }
            Marking::Man => {
                let mut targets = threats(self, &job);
                targets.sort_by(|&a, &b| {
                    let heads = |j: usize| matches!(job[j], Job::Attack { .. });
                    heads(b)
                        .cmp(&heads(a))
                        .then(aerial(&self.skills[b]).total_cmp(&aerial(&self.skills[a])))
                        .then(a.cmp(&b))
                });
                for j in targets {
                    mark(self, &mut defs, &mut job, j);
                }
                while !defs.is_empty() && zone(self, &mut defs, &mut job) {}
            }
            Marking::Hybrid => {
                for _ in 0..3 {
                    zone(self, &mut defs, &mut job);
                }
                let mut targets: Vec<usize> = threats(self, &job)
                    .into_iter()
                    .filter(|&j| matches!(job[j], Job::Attack { .. }))
                    .collect();
                targets.sort_by(|&a, &b| {
                    aerial(&self.skills[b]).total_cmp(&aerial(&self.skills[a])).then(a.cmp(&b))
                });
                for j in targets.into_iter().take(4) {
                    mark(self, &mut defs, &mut job, j);
                }
                while !defs.is_empty() && zone(self, &mut defs, &mut job) {}
            }
        }
        let keeper = self.keeper(opp);
        if let Some(k) = keeper {
            self.p[k].pos = place(103.5, 34.0);
        }

        // Each screen takes the keeper or the nearest defender to its spot.
        let mut screened = [false; N];
        let mut keeper_screened = false;
        for &(j, on_keeper) in &screens {
            let at = self.own(j);
            let target = if on_keeper {
                keeper
            } else {
                self.mates(opp)
                    .filter(|&k| matches!(job[k], Job::Zone | Job::Mark(_)) && !screened[k])
                    .min_by(|&a, &b| {
                        let d = |k: usize| self.own_of(k, side).dist(at);
                        d(a).total_cmp(&d(b)).then(a.cmp(&b))
                    })
            };
            match target {
                Some(k) => {
                    job[j] = Job::Screen(k as u8);
                    screened[k] = true;
                    keeper_screened |= on_keeper;
                }
                None => job[j] = Job::Attack { run: false },
            }
        }

        // Our rest defence: goal-side of each man left up, the others higher up to win
        // the clearances back.
        let mut backs: Vec<usize> =
            self.mates(side).filter(|&j| job[j] == Job::Free && self.role(j) != Role::Keeper)
                .filter(|&j| j != self.carrier)
                .collect();
        let mut spots: Vec<(f64, f64)> = up_at.iter().map(|&(x, y)| (x - 5.0, y)).collect();
        spots.extend(match def.left_up {
            0 => [(68.0, 30.0), (68.0, 40.0), (62.0, 18.0), (62.0, 50.0), (56.0, 34.0)],
            1 => [(44.0, 38.0), (64.0, 22.0), (64.0, 46.0), (60.0, 34.0), (70.0, 34.0)],
            _ => [(42.0, 34.0), (62.0, 24.0), (62.0, 44.0), (58.0, 34.0), (68.0, 34.0)],
        });
        for &(x, y) in &spots {
            let Some(j) = self.pick(&mut backs, |s, r| {
                let back = matches!(r, Role::CentreBack | Role::FullBack | Role::Holder);
                f64::from(u8::from(back)) + 0.3 * s.pace
            }) else {
                break;
            };
            job[j] = Job::Back;
            self.p[j].pos = place(x, y);
        }
        self.staged_until = self.t + 2.5;
        self.restage();
        Setup { job, routine, keeper_screened, screened, right }
    }

    /// The taker's natural swing from this corner: a right-footer's ball curls in from
    /// the left.
    fn natural_swing(&self, taker: usize, right: bool) -> Swing {
        if self.left[taker] == right { Swing::In } else { Swing::Out }
    }

    /// The automatic corner taker from revision 5: the best delivery, with a bonus for
    /// the foot the routine wants.
    fn corner_taker(&self, side: usize, right: bool, want: Option<Swing>) -> usize {
        self.mates(side)
            .filter(|&k| self.role(k) != Role::Keeper && self.role(k) != Role::CentreBack)
            .max_by(|&a, &b| {
                let s = |k: usize| {
                    self.skills[k].cross
                        + if want == Some(self.natural_swing(k, right)) { 0.35 } else { 0.0 }
                };
                s(a).total_cmp(&s(b)).then(b.cmp(&a))
            })
            .expect("players")
    }

    pub(super) fn corner_r5(&mut self, side: usize, right: bool) {
        self.stats[side].corners += 1;
        let sp = self.plans[side].set_plays;
        let at = Pt::new(104.5, if right { WIDTH - 0.5 } else { 0.5 }).frame(side);
        let kind = if right { SetPiece::CornerRight } else { SetPiece::CornerLeft };
        let routine = sp.corner;
        let want = match routine {
            CornerRoutine::NearPost | CornerRoutine::Stack => Some(Swing::In),
            CornerRoutine::FarPost => Some(Swing::Out),
            _ => None,
        };
        let taker = self.taker(side, kind, |sim| sim.corner_taker(side, right, want));
        self.carrier = taker;
        let draws = self.stream(DK_CORNER);
        // C7: caught before the defence is set, the corner is played short at once.
        if sp.quick_corners && draws.unit(0) < P_QUICK {
            self.restart_wait(side, 3.0, 9.0, false);
            self.set_piece_chain(side, taker, at, EventKind::Corner);
            self.record_decision(side, value::CORNER);
            let receiver = self.nearest_mate(side, taker, at);
            // Taken before the markers have picked up their men.
            for j in self.mates(side).collect::<Vec<_>>() {
                if self.p[j].pos.dist(at) < 35.0 {
                    self.p[j].lost_until = self.t + 5.0;
                }
            }
            self.tick(1.5, true);
            let to = self.p[receiver].pos.toward(at, 2.0);
            if draws.unit(1) < 0.92 {
                self.carrier = receiver;
                self.ball = to;
                self.p[receiver].pos = to;
                self.assist = Assist { set_piece: true, ..Assist::default() };
            } else {
                self.loose(to, side, false);
            }
            return;
        }
        self.restart_wait(side, 14.0, 27.0, false);
        self.set_piece_chain(side, taker, at, EventKind::Corner);
        let setup = self.stage_routine(side, right, routine);
        self.record_decision(side, value::CORNER);
        self.guards = setup.job.iter().filter(|&&j| j == Job::Post).count() as u8;
        self.guards_until = self.t + 10.0;
        if self.screen_foul(side, &setup, &draws) {
            return;
        }
        let natural = self.natural_swing(taker, right);
        let cross = self.skills[taker].cross;
        // A routine asking for the other foot's swing is hit less cleanly.
        let off_foot = if want.is_some_and(|w| w != natural) { 0.5 } else { 0.0 };
        let place = |x, y| Pt::new(x, if right { WIDTH - y } else { y });
        let u = |k: u32| draws.unit(k);
        match routine {
            CornerRoutine::Short => return self.short_corner(side, taker, &setup, &draws),
            CornerRoutine::PullBack => {
                self.tick(1.4, true);
                return self.pull_back(side, taker, &setup, 0.5 + 0.4 * cross, &draws);
            }
            _ => {}
        }
        let (target, swing, p_reach) = match routine {
            CornerRoutine::NearPost => (
                place(99.6 + 1.0 * u(3), 31.0 + 3.0 * u(4)),
                Swing::In,
                // The hard ball across the keeper has a small delivery window.
                sigmoid(-0.2 + 0.65 * cross - off_foot),
            ),
            CornerRoutine::FarPost => (
                place(96.5 + 2.0 * u(3), 39.5 + 3.0 * u(4)),
                Swing::Out,
                sigmoid(0.4 + 0.4 * cross - off_foot),
            ),
            CornerRoutine::Flick => (
                place(97.0 + 1.5 * u(3), 29.5 + 2.0 * u(4)),
                natural,
                sigmoid(0.7 + 0.4 * cross),
            ),
            CornerRoutine::Stack => (
                place(95.8 + 1.4 * u(3), 35.2 + 2.0 * u(4)),
                Swing::In,
                sigmoid(0.5 + 0.4 * cross - off_foot),
            ),
            CornerRoutine::Driven => {
                let spot = if u(5) < 0.55 { place(99.0, 31.5) } else { place(94.5, 34.0) };
                (spot, Swing::Driven, sigmoid(-0.1 + 0.9 * cross))
            }
            _ => {
                // No routine: the taker picks an area, and the headers are where they are.
                let r = u(4);
                let (x, y) = if r < 0.4 {
                    (98.0, 30.5)
                } else if r < 0.65 {
                    (98.3, 34.5)
                } else if r < 0.85 {
                    (98.0, 40.0)
                } else {
                    (94.5, 34.0)
                };
                let jitter = |k: u32| 3.0 * (u(k) - 0.5);
                (place(x + jitter(3), y + jitter(5)), natural, sigmoid(0.85 + 0.4 * cross))
            }
        };
        self.tick(1.6, true);
        if u(6) < p_reach {
            self.routine_contest(side, &setup, target, swing, F_SET_PIECE, 0);
        } else {
            self.loose(Pt::new(92.0, if right { 50.0 } else { 18.0 }).frame(side), side, true);
        }
    }

    fn nearest_mate(&self, side: usize, taker: usize, at: Pt) -> usize {
        self.mates(side)
            .filter(|&j| j != taker && self.role(j) != Role::Keeper)
            .min_by(|&a, &b| {
                self.p[a].pos.dist(at).total_cmp(&self.p[b].pos.dist(at)).then(a.cmp(&b))
            })
            .expect("players")
    }

    /// A screen called as a foul gives the defending side a free kick in its box.
    fn screen_foul(&mut self, side: usize, setup: &Setup, draws: &Stream) -> bool {
        let screens: Vec<usize> =
            (0..N).filter(|&j| matches!(setup.job[j], Job::Screen(_))).collect();
        for (n, &j) in screens.iter().enumerate() {
            let Job::Screen(k) = setup.job[j] else { continue };
            let p = if self.role(usize::from(k)) == Role::Keeper {
                P_KEEPER_SCREEN_FOUL
            } else {
                P_SCREEN_FOUL
            };
            if draws.unit(20 + n as u32) < p {
                self.tick(1.6, true);
                self.stats[side].fouls += 1;
                let mut e = self.event(EventKind::Foul, j, Outcome::None);
                e.target = Some(k);
                e.flags = F_SET_PIECE;
                self.emit(e);
                let spot = Pt::new(99.0, if setup.right { WIDTH - 32.0 } else { 32.0 });
                self.restart = Some(Restart::FreeKick(1 - side, spot.frame(side)));
                return true;
            }
        }
        false
    }

    /// First contact for a staged delivery (spec 01 §5.11): the keeper's claim, then
    /// arrival, aerial skill and height, with timed runs, screens and markers. `phase` 1
    /// is the second ball of a flick-on.
    fn routine_contest(
        &mut self,
        side: usize,
        setup: &Setup,
        target: Pt,
        swing: Swing,
        flags: u16,
        phase: u32,
    ) {
        let opp = 1 - side;
        let draws = self.stream(DK_CONTEST);
        let o = 40 * phase;
        if let Some(k) = self.keeper(opp)
            && swing.claim().is_finite()
        {
            // Spec 01 §5.11: the keeper comes for a ball in his six-yard box, less often the
            // further out it drops, and less through a crowd or a man screening him.
            let six = |q: Pt| q.x >= 99.5 && (q.y - 34.0).abs() <= 9.2;
            let bodies = (0..N)
                .filter(|&j| self.p[j].on && j != k && six(self.own_of(j, side)))
                .count() as f64;
            let s = &self.skills[k];
            let reach = fmath::exp(-CLAIM_FALLOFF * (99.5 - target.x).max(0.0));
            let claim = reach
                * sigmoid(
                    CLAIM_G0 + 0.6 * s.gk_handling + 0.4 * s.gk_command - 0.4 * bodies
                        + swing.claim()
                        - if setup.keeper_screened { CLAIM_SCREEN } else { 0.0 },
                );
            if draws.unit(o) < claim {
                let mut e = self.event(EventKind::Contact, k, Outcome::Won);
                e.flags = flags;
                self.emit(e);
                self.turnover(opp, k, Pt::new(6.0, 34.0).frame(opp));
                self.trans_until[opp] = self.t;
                self.tick(3.0, false);
                return;
            }
        }
        let in_area = |q: Pt| q.x >= 84.0 && (q.y - 34.0).abs() < 22.0;
        let reach = if phase == 1 { 9.0 } else { f64::MAX };
        let mut best = (f64::MIN, usize::MAX);
        // Arrival times, for how hard the winner was challenged.
        let mut arrive = [f64::MAX; N];
        let mut n = 0;
        for k in (side * 11..side * 11 + 11).chain(opp * 11..opp * 11 + 11) {
            let q = self.own_of(k, side);
            let ours = Self::side(k) == side;
            let eligible = self.p[k].on
                && self.role(k) != Role::Keeper
                && in_area(q)
                && q.dist(target) < reach
                && if ours {
                    matches!(setup.job[k], Job::Attack { .. } | Job::Edge | Job::Free)
                } else {
                    matches!(setup.job[k], Job::Zone | Job::Mark(_))
                };
            if !eligible {
                continue;
            }
            let s = &self.skills[k];
            let marked = ours && setup.marker(k).is_some();
            // A runner is already on his way to the ball as it is struck.
            let from = if ours && setup.job[k] == (Job::Attack { run: true }) {
                q.lerp(target, if marked { RUN_HELD } else { RUN_START })
            } else {
                q
            };
            let mut tau =
                from.dist(target) / (6.0 * (0.88 + 0.12 * s.pace)) - 0.3 * s.anticipation;
            if !ours {
                tau += swing.defender_delay();
                if setup.screened[k] {
                    tau += SCREENED;
                }
                match setup.job[k] {
                    Job::Zone if q.dist(target) < ZONE_REACH => tau -= ZONE_SET,
                    Job::Mark(j) if setup.job[usize::from(j)] == (Job::Attack { run: true }) => {
                        tau += FOLLOW;
                    }
                    _ => {}
                }
            }
            let g = -fmath::log(-fmath::log(draws.unit(o + 10 + n).clamp(1e-9, 1.0 - 1e-9)));
            n += 1;
            let skill = if swing == Swing::Driven {
                0.3 * s.aerial + 0.15 * s.height + 0.3 * s.anticipation
            } else {
                0.6 * s.aerial + 0.4 * s.height
            } + if ours && setup.job[k] == (Job::Attack { run: true }) { RUN_JUMP } else { 0.0 };
            let ready = matches!(setup.job[k], Job::Attack { .. }) && phase == 0;
            let u = skill - 0.8 * tau + g + if ready { TARGET_READY } else { 0.0 }
                - if marked { MARKED } else { 0.0 };
            arrive[k] = tau;
            if u > best.0 {
                best = (u, k);
            }
        }
        if best.1 == usize::MAX {
            self.loose(target.frame(side), side, true);
            return;
        }
        let winner = best.1;
        self.tick(1.2, true);
        let mut e = self.event(EventKind::Contact, winner, Outcome::Won);
        e.flags = flags;
        let attacker_won = Self::side(winner) == side;
        if attacker_won {
            e.flags |= F_CLEAN_CONTACT;
        }
        e.from = target.cell();
        e.to = e.from;
        self.emit(e);
        if !attacker_won {
            let second = if draws.unit(o + 7) < P_WEAK_CLEARANCE {
                Pt::new(target.x - 4.0, target.y + 0.3 * (34.0 - target.y))
            } else {
                Pt::new(78.0 + 8.0 * draws.unit(o + 2), 20.0 + 28.0 * draws.unit(o + 3))
            };
            self.loose(second.frame(side), opp, true);
            return;
        }
        let q = self.own(winner).lerp(target, 0.9);
        let at = Pt::new(q.x.max(90.0), q.y);
        self.carrier = winner;
        self.ball = at.frame(side);
        self.p[winner].pos = self.ball;
        let flick = setup.routine == CornerRoutine::Flick && phase == 0;
        // Won beyond the far post: headed back across the six-yard box as often as at goal.
        let back_post = phase == 0 && at.x < 99.5 && (at.y - 34.0).abs() > 4.5
            && (at.y > 34.0) != setup.right;
        let headed = if flick {
            0.2
        } else if swing == Swing::Driven {
            0.55
        } else if at.x >= 99.0 {
            HEADED_SIX
        } else if at.x >= 93.5 {
            HEADED_SPOT
        } else {
            HEADED_DEEP
        };
        if draws.unit(o + 1) < headed {
            let header = swing != Swing::Driven;
            self.assist = Assist { header, cross: true, set_piece: true, ..Assist::default() };
            let mut shot = self.event(EventKind::Shot, winner, Outcome::None);
            shot.flags = flags | if header { F_HEADER } else { 0 };
            // With his marker on him, or a defender arriving close behind, the header is
            // challenged; a run into space wins a free one (spec 01 §5.11).
            let challenger = (opp * 11..opp * 11 + 11).map(|k| arrive[k]).fold(f64::MAX, f64::min);
            let pressure = u8::from(
                setup.marker(winner).is_some() || challenger - arrive[winner] < CHALLENGED,
            );
            let xg = self.xg(winner, at, pressure, header);
            self.tick(0.6, true);
            self.shoot(winner, xg, shot);
        } else if flick {
            // C3: flicked on across the six-yard box to the far-post runners.
            let far = Pt::new(99.0, if setup.right { WIDTH - 39.5 } else { 39.5 });
            self.tick(0.5, true);
            self.routine_contest(side, setup, far, Swing::Flick, flags, 1);
        } else if back_post && draws.unit(o + 6) < 0.7 {
            // Headed back across goal to whoever attacks the six-yard box.
            let across = Pt::new(100.0, if setup.right { WIDTH - 33.0 } else { 33.0 });
            self.tick(0.5, true);
            self.routine_contest(side, setup, across, Swing::Flick, flags, 1);
        } else {
            // A knock-down or a flick-on that nobody attacks first.
            let second = if draws.unit(o + 4) < 0.5 {
                Pt::new(97.0, if target.y < 34.0 { 40.0 } else { 28.0 })
            } else {
                Pt::new(target.x - 7.0 - 4.0 * draws.unit(o + 5), 34.0 + 0.5 * (target.y - 34.0))
            };
            self.loose(second.frame(side), side, true);
            if self.poss == side {
                self.assist = Assist { set_piece: true, ..Assist::default() };
            }
        }
    }

    /// C4: played short to the man by the flag, returned and crossed from a better angle
    /// while the defence steps out, or worked inside to the edge. A zonal side leaves the
    /// pair two against none; a man-marker follows the short man.
    fn short_corner(&mut self, side: usize, taker: usize, setup: &Setup, draws: &Stream) {
        let Some(short) = (0..N).find(|&j| setup.job[j] == Job::Short) else {
            return self.pull_back(side, taker, setup, 1.1, draws);
        };
        let pressed = setup.marker(short).is_some();
        self.tick(1.5, true);
        if draws.unit(7) >= if pressed { 0.85 } else { 0.96 } {
            let at = self.p[short].pos;
            self.loose(at, side, false);
            return;
        }
        self.stats[side].passes += 1;
        self.stats[side].completed += 1;
        let mut e = self.event(EventKind::Pass, taker, Outcome::Complete);
        e.target = Some(short as u8);
        e.flags = F_SET_PIECE;
        self.emit(e);
        // The return: the better crosser delivers from the edge of the box.
        let crosser =
            if self.skills[short].cross > self.skills[taker].cross { short } else { taker };
        let from = Pt::new(98.5, if setup.right { WIDTH - 14.0 } else { 14.0 });
        self.carrier = crosser;
        self.ball = from.frame(side);
        self.p[crosser].pos = self.ball;
        // The line steps out as the ball goes short.
        for k in 0..N {
            if !self.p[k].on {
                continue;
            }
            let shift = match setup.job[k] {
                Job::Zone | Job::Mark(_) => -2.0,
                Job::Attack { .. } => -1.5,
                _ => continue,
            };
            let q = self.own_of(k, side);
            self.p[k].pos = Pt::new(q.x + shift, q.y).frame(side);
        }
        self.staged_until = self.staged_until.max(self.t + 3.0);
        self.tick(2.0, true);
        if draws.unit(8) < 0.35 {
            let base = 1.0 + 0.3 * self.skills[crosser].pass;
            return self.pull_back(side, crosser, setup, base, draws);
        }
        let mut cross = self.event(EventKind::Cross, crosser, Outcome::None);
        cross.flags = F_SET_PIECE;
        let penalty = if pressed { 0.4 } else { 0.0 };
        let p_reach = sigmoid(0.9 + 0.4 * self.skills[crosser].cross - penalty);
        let target = Pt::new(
            95.5 + 2.0 * draws.unit(9),
            if setup.right { WIDTH - 37.0 } else { 37.0 } + 2.0 * (draws.unit(10) - 0.5),
        );
        self.tick(1.2, true);
        if draws.unit(11) < p_reach {
            cross.outcome = Outcome::Complete;
            self.emit(cross);
            self.routine_contest(side, setup, target, Swing::Flat, F_SET_PIECE, 0);
        } else {
            cross.outcome = Outcome::Intercepted;
            self.emit(cross);
            self.loose(Pt::new(90.0, 34.0).frame(side), side, true);
        }
    }

    /// C5 (and C4 worked inside): a low ball to a shooter at the edge of the box, struck
    /// first time; defenders near the lane cut it out, a marker closes the shot.
    fn pull_back(&mut self, side: usize, passer: usize, setup: &Setup, base: f64, draws: &Stream) {
        let opp = 1 - side;
        let shooters: Vec<usize> = (0..N)
            .filter(|&j| setup.job[j] == Job::Edge && self.p[j].on)
            .collect();
        let Some(&shooter) = shooters.iter().max_by(|&&a, &&b| {
            let s = |k: usize| {
                self.skills[k].finish - if setup.marker(k).is_some() { 1.0 } else { 0.0 }
            };
            s(a).total_cmp(&s(b)).then(b.cmp(&a))
        }) else {
            self.loose(Pt::new(88.0, 34.0).frame(side), side, false);
            return;
        };
        let from = self.own(passer);
        let to = self.own(shooter);
        let lane = self
            .mates(opp)
            .filter(|&k| matches!(setup.job[k], Job::Zone | Job::Mark(_)))
            .filter(|&k| self.own_of(k, side).seg_dist(from, to) < 2.5)
            .count() as f64;
        let mut e = self.event(EventKind::Pass, passer, Outcome::None);
        e.target = Some(shooter as u8);
        e.flags = F_SET_PIECE;
        e.to = to.cell();
        self.stats[side].passes += 1;
        self.tick(1.0, true);
        if draws.unit(12) >= sigmoid(base - 0.8 * lane) {
            e.outcome = Outcome::Intercepted;
            self.emit(e);
            self.loose(to.lerp(from, 0.3).frame(side), opp, false);
            return;
        }
        e.outcome = Outcome::Complete;
        self.emit(e);
        self.stats[side].completed += 1;
        self.carrier = shooter;
        self.ball = to.frame(side);
        self.p[shooter].pos = self.ball;
        // A heavy first touch or a man across him: he keeps it rather than shooting.
        if draws.unit(13) < 0.25 {
            self.assist = Assist { set_piece: true, ..Assist::default() };
            return;
        }
        let close = self
            .mates(opp)
            .filter(|&k| self.role(k) != Role::Keeper)
            .any(|k| self.own_of(k, side).dist(to) < 3.0);
        let pressure = if setup.marker(shooter).is_some() { 2 } else { u8::from(close) };
        self.assist = Assist { cutback: true, set_piece: true, ..Assist::default() };
        let shot = self.event(EventKind::Shot, shooter, Outcome::None);
        let xg = self.xg(shooter, to, pressure, false);
        self.tick(0.5, true);
        self.shoot(shooter, xg, shot);
    }

    /// Free kicks from revision 5: the book's choice for the zone (spec 03 §5.5), a wall
    /// for a shot, the box staged for a cross, a lay-off for one worked short.
    pub(super) fn free_kick_r5(&mut self, side: usize, at: Pt) {
        let own = at.frame(side);
        let sp = self.plans[side].set_plays;
        let in_range = free_kick_in_range(own);
        let wide = !in_range && own.x >= 66.0;
        let book = if in_range {
            sp.free_kick_range
        } else if wide {
            sp.free_kick_wide
        } else {
            FreeKickChoice::Short
        };
        let shoot = match book {
            FreeKickChoice::Auto if in_range => {
                let kind = SetPiece::FreeKickShot;
                let shooter = self.taker(side, kind, |sim| sim.best_taker(side, kind));
                let z = self.skills[shooter].free_kick - FREE_KICK_REF;
                self.stream(DK_FK_CHOICE).unit(0) < sigmoid(logit(P_DIRECT) + K_DIRECT * z)
            }
            FreeKickChoice::Shoot => in_range,
            _ => false,
        };
        let cross = !shoot && matches!(book, FreeKickChoice::Auto | FreeKickChoice::Cross)
            && own.x >= 66.0;
        if !shoot && !cross {
            return self.short_free_kick(side, at, in_range);
        }
        let kind = if shoot { SetPiece::FreeKickShot } else { SetPiece::FreeKickCross };
        let taker = self.taker(side, kind, |sim| sim.best_taker(side, kind));
        self.restart_wait(side, 12.0, 20.0, false);
        self.set_piece_chain(side, taker, at, EventKind::FreeKick);
        self.record_decision(side, value::FREE_KICK + own.cell().0 as usize);
        if shoot {
            self.stage_wall(side, own);
            // Direct free kick (spec 01 §5.15): ~6.5% at 20 m central.
            let d = own.goal_dist();
            let xg = sigmoid(-2.66 - 0.10 * (d - 20.0) - 1.2 * (own.y - 34.0).abs() / 34.0)
                .clamp(0.01, 0.15);
            self.assist = Assist { set_piece: true, free_kick: true, ..Assist::default() };
            let mut e = self.event(EventKind::Shot, taker, Outcome::None);
            e.flags = F_SET_PIECE;
            self.tick(1.0, true);
            self.shoot(taker, xg, e);
            return;
        }
        let right = own.y > WIDTH / 2.0;
        let setup = self.stage_routine(side, right, CornerRoutine::Mixed);
        self.guards = setup.job.iter().filter(|&&job| job == Job::Post).count() as u8;
        self.guards_until = self.t + 10.0;
        let swing = if (own.y - 34.0).abs() > 16.0 { self.natural_swing(taker, right) } else {
            Swing::Flat
        };
        let p_reach = sigmoid(0.65 + 0.4 * self.skills[taker].cross);
        self.tick(1.8, true);
        let draws = self.stream(DK_SETPIECE);
        if draws.unit(6) < p_reach {
            // Runners attack a ball between the penalty spot and the six-yard line.
            let target = Pt::new(96.5 + 1.5 * draws.unit(7), 32.5 + 3.0 * draws.unit(8));
            self.routine_contest(side, &setup, target, swing, F_SET_PIECE, 0);
        } else {
            self.loose(Pt::new(90.0, 34.0).frame(side), side, true);
        }
    }

    /// The wall (spec 01 §5.15): two to four men 9.15 m off the ball on the line to goal,
    /// the nearest outfielders. It moves bodies only: the direct shot's chance has the wall
    /// in it already, a lay-off has to get round it.
    fn stage_wall(&mut self, side: usize, own: Pt) {
        let opp = 1 - side;
        let d = own.goal_dist();
        let n = if d < 22.0 { 4 } else if d < 27.0 { 3 } else { 2 };
        let goal = Pt::new(LENGTH, WIDTH / 2.0);
        let centre = own.toward(goal, 9.15);
        let (dx, dy) = ((goal.x - own.x) / d.max(0.1), (goal.y - own.y) / d.max(0.1));
        let mut pool: Vec<usize> =
            self.mates(opp).filter(|&k| self.role(k) != Role::Keeper).collect();
        pool.sort_by(|&a, &b| {
            let dist = |k: usize| self.own_of(k, side).dist(centre);
            dist(a).total_cmp(&dist(b)).then(a.cmp(&b))
        });
        for (i, &k) in pool.iter().take(n).enumerate() {
            let off = 0.7 * (i as f64 - (n as f64 - 1.0) / 2.0);
            self.p[k].pos = Pt::new(centre.x - dy * off, centre.y + dx * off).frame(side);
        }
        if let Some(k) = self.keeper(opp) {
            self.p[k].pos = Pt::new(104.0, 34.0 + 0.15 * (own.y - 34.0)).frame(side);
        }
        self.staged_until = self.t + 1.5;
        self.restage();
    }

    /// A free kick worked short: in range, a lay-off to the best finisher a few metres
    /// square for a first-time shot round the wall, or kept; elsewhere a pass to the
    /// nearest man and play on.
    fn short_free_kick(&mut self, side: usize, at: Pt, in_range: bool) {
        let own = at.frame(side);
        self.restart_wait(side, 12.0, 20.0, false);
        let taker = self.nearest(side, at, true);
        self.set_piece_chain(side, taker, at, EventKind::FreeKick);
        self.record_decision(side, value::FREE_KICK + own.cell().0 as usize);
        if !in_range {
            let receiver = self.nearest_mate(side, taker, at);
            self.tick(1.5, true);
            let to = self.p[receiver].pos.toward(at, 2.0);
            if self.stream(DK_PASS).unit(0) < 0.92 {
                self.carrier = receiver;
                self.ball = to;
                self.p[receiver].pos = to;
            } else {
                self.loose(to, side, false);
            }
            return;
        }
        self.stage_wall(side, own);
        let receiver = self
            .mates(side)
            .filter(|&j| j != taker && self.role(j) != Role::Keeper)
            .max_by(|&a, &b| {
                self.skills[a].finish.total_cmp(&self.skills[b].finish).then(b.cmp(&a))
            })
            .expect("players");
        // Square toward the middle, opening the angle round the wall.
        let step = if own.y < WIDTH / 2.0 { 5.0 } else { -5.0 };
        let spot = Pt::new(own.x + 0.5, own.y + step);
        let draws = self.stream(DK_FK_SHORT);
        self.stats[side].passes += 1;
        self.stats[side].completed += 1;
        let mut e = self.event(EventKind::Pass, taker, Outcome::Complete);
        e.target = Some(receiver as u8);
        e.flags = F_SET_PIECE;
        e.to = spot.cell();
        self.emit(e);
        self.tick(1.0, true);
        self.carrier = receiver;
        self.ball = spot.frame(side);
        self.p[receiver].pos = self.ball;
        if draws.unit(0) < 0.6 {
            self.assist = Assist { set_piece: true, ..Assist::default() };
            let shot = self.event(EventKind::Shot, receiver, Outcome::None);
            let xg = self.xg(receiver, spot, 1, false);
            self.tick(0.5, true);
            self.shoot(receiver, xg, shot);
        }
    }
}
