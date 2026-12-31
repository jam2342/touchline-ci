//! Pitch geometry for v2 (spec 01 §4, §5.1; spec 03 §5.1).
//!
//! Every position is stored in absolute metres in the home side's attacking frame:
//! `x` runs 0..105 from the home goal to the away goal and `y` runs 0..68 from the home
//! side's left touchline. A team's own frame mirrors both axes for the away side, so a
//! team's "left" lane is always its own left. Cells are 6 depth bands by 5 lanes.

pub const LENGTH: f64 = 105.0;
pub const WIDTH: f64 = 68.0;
pub const GOAL_WIDTH: f64 = 7.32;
/// Band upper bounds in metres (B5 is the penalty box, 88.5-105).
const BAND_BOUNDS: [f64; 5] = [16.5, 35.0, 52.5, 70.0, 88.5];
/// Lane upper bounds in metres (L1 and L3 are the half-spaces).
const LANE_BOUNDS: [f64; 4] = [13.8, 27.5, 40.5, 54.2];
/// Metres per grid unit, used to place spec 03's `(band, lane)` shape coordinates.
const BAND_M: f64 = 17.5;
const LANE_M: f64 = 13.6;

/// Margins on squared distances, far wider than the rounding of either side: outside them
/// the squares order two distances exactly as the distances themselves do.
pub(crate) const NEARER: f64 = 1.0 - 1e-9;
pub(crate) const FURTHER: f64 = 1.0 + 1e-9;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
}

impl Pt {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// A spec 03 grid coordinate `(band, lane)` in a team's own frame, as metres.
    pub fn grid(band: f64, lane: f64) -> Self {
        Self::new(
            ((band + 0.5) * BAND_M).clamp(0.5, LENGTH - 0.5),
            ((lane + 0.5) * LANE_M).clamp(0.5, WIDTH - 0.5),
        )
    }

    pub fn dist(self, other: Self) -> f64 {
        crate::fmath::hypot(self.x - other.x, self.y - other.y)
    }

    /// `self.dist(to) < r` for `r >= 0`, without the root unless the two are too close to
    /// call from the squares.
    #[inline(always)]
    pub fn within(self, to: Self, r: f64) -> bool {
        let (d2, r2) = (self.dist2(to), r * r);
        if d2 < r2 * NEARER {
            true
        } else if d2 > r2 * FURTHER {
            false
        } else {
            self.dist(to) < r
        }
    }

    /// The squared distance, for screening: compare it only through `NEARER` and `FURTHER`.
    #[inline(always)]
    pub(crate) fn dist2(self, to: Self) -> f64 {
        let (dx, dy) = (self.x - to.x, self.y - to.y);
        dx * dx + dy * dy
    }

    /// `a.dist(self).total_cmp(&b.dist(self))`, from the squares where they settle it.
    #[inline(always)]
    pub(crate) fn nearer(self, a: Self, b: Self) -> std::cmp::Ordering {
        let (da, db) = (a.dist2(self), b.dist2(self));
        if da < db * NEARER {
            std::cmp::Ordering::Less
        } else if db < da * NEARER {
            std::cmp::Ordering::Greater
        } else {
            a.dist(self).total_cmp(&b.dist(self))
        }
    }

    pub fn lerp(self, to: Self, t: f64) -> Self {
        Self::new(self.x + (to.x - self.x) * t, self.y + (to.y - self.y) * t)
    }

    /// Move toward `to` by at most `step` metres.
    #[inline]
    pub fn toward(self, to: Self, step: f64) -> Self {
        // Well within a step, as most moves are: no root needed.
        if step > 0.0 && self.dist2(to) < step * step * NEARER {
            return to;
        }
        let d = self.dist(to);
        if d <= step || d < 1e-9 { to } else { self.lerp(to, step / d) }
    }

    pub fn clamp_pitch(self) -> Self {
        Self::new(self.x.clamp(0.5, LENGTH - 0.5), self.y.clamp(0.5, WIDTH - 0.5))
    }

    /// Mirror between the home frame and the away frame (both directions).
    pub fn mirror(self) -> Self {
        Self::new(LENGTH - self.x, WIDTH - self.y)
    }

    /// The point in `side`'s own attacking frame (0 = home), or back again.
    pub fn frame(self, side: usize) -> Self {
        if side == 0 { self } else { self.mirror() }
    }

    pub fn band(self) -> u8 {
        BAND_BOUNDS.iter().map(|&b| u8::from(self.x >= b)).sum()
    }

    pub fn lane(self) -> u8 {
        LANE_BOUNDS.iter().map(|&b| u8::from(self.y >= b)).sum()
    }

    pub fn cell(self) -> Cell {
        Cell(self.band() * 5 + self.lane())
    }

    /// Continuous band coordinate (cell centres at integers), for shape shifts.
    pub fn band_f(self) -> f64 {
        self.x / BAND_M - 0.5
    }

    pub fn lane_f(self) -> f64 {
        self.y / LANE_M - 0.5
    }

    /// Distance to the centre of the goal this frame attacks, in metres.
    pub fn goal_dist(self) -> f64 {
        crate::fmath::hypot(LENGTH - self.x, self.y - WIDTH / 2.0)
    }

    /// Visible goal angle in radians from this point (spec 01 §5.1).
    pub fn goal_angle(self) -> f64 {
        let dx = (LENGTH - self.x).max(0.1);
        let dy = self.y - WIDTH / 2.0;
        let half = GOAL_WIDTH / 2.0;
        let [left, right] = crate::fmath::atan2_pair([dy + half, dy - half], dx);
        (left - right).abs()
    }

    /// True when the point lies inside the triangle from `from` to the goal posts.
    pub fn in_shot_cone(self, from: Self) -> bool {
        if self.x <= from.x || self.x > LENGTH {
            return false;
        }
        let t = (self.x - from.x) / (LENGTH - from.x).max(0.1);
        let half = (GOAL_WIDTH / 2.0 + 0.6) * t + 0.6 * (1.0 - t);
        let centre = from.y + (WIDTH / 2.0 - from.y) * t;
        (self.y - centre).abs() <= half
    }

    /// Distance from this point to the segment `a`-`b`.
    pub fn seg_dist(self, a: Self, b: Self) -> f64 {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len2 = dx * dx + dy * dy;
        if len2 < 1e-9 {
            return self.dist(a);
        }
        let t = (((self.x - a.x) * dx + (self.y - a.y) * dy) / len2).clamp(0.0, 1.0);
        self.dist(Pt::new(a.x + t * dx, a.y + t * dy))
    }

    /// Position along the segment `a`-`b`, 0..1, of the closest point.
    pub fn seg_t(self, a: Self, b: Self) -> f64 {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len2 = dx * dx + dy * dy;
        if len2 < 1e-9 {
            return 0.0;
        }
        (((self.x - a.x) * dx + (self.y - a.y) * dy) / len2).clamp(0.0, 1.0)
    }
}

/// `band * 5 + lane` in a team's own frame, 0..30.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, serde::Serialize)]
pub struct Cell(pub u8);

impl Cell {
    pub fn band(self) -> u8 {
        self.0 / 5
    }

    pub fn lane(self) -> u8 {
        self.0 % 5
    }

    pub fn label(self) -> String {
        format!("B{}L{}", self.band(), self.lane())
    }

    pub fn wide(self) -> bool {
        matches!(self.lane(), 0 | 4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_and_frames_agree() {
        let p = Pt::new(95.0, 34.0);
        assert_eq!(p.cell(), Cell(27));
        assert_eq!(p.mirror().cell(), Cell(2));
        // A team's left lane stays its own left after mirroring.
        let left = Pt::grid(1.0, 0.0);
        assert_eq!(left.lane(), 0);
        assert_eq!(left.mirror().lane(), 4);
        assert!((Pt::new(94.0, 34.0).goal_angle() - 2.0 * libm::atan(3.66 / 11.0)).abs() < 1e-9);
    }
}
