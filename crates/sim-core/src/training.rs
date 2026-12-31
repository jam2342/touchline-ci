//! Training loads, the staff's microcycle and the daily load model (spec 04 §5.6-§5.8, M4).
//!
//! The staff plan each club's week from its fixtures alone (§5.7): recovery the day after
//! a match, a day off two days after it when the gap allows, then strength, endurance,
//! tactical and activation days counting down to the next kick-off. Sessions carry spec
//! 04's load points (LP) and high-speed points (HS); a full match is 100 of each. Each
//! player then carries a fatigue debt `f` (condition `100·(1 − f/(f + 80))`) that decays
//! with a 1.2-day half-life, and 7- and 28-day EWMA acute and chronic loads. Fitter
//! players, with a higher chronic load, tire less per LP. The acute:chronic high-speed
//! ratio enters injury risk only as a spike on a low base (`spike`, §5.10).
//!
//! Spec 04 adopts Banister's two-compartment idea, and one compartment cannot meet its
//! targets: the table's loads leave a one-match week's kick-off at 92 (its worked numbers
//! say 84-86), and the lighter training of a congested week makes a third match in eight
//! days only 1.5 points worse. So half of a match's debt is a slow residual with a
//! 3.5-day half-life: the muscle damage and soreness that outlast the 72 hours sprint
//! ability needs (Silva et al. 2018). Training adds only fast debt. With the spec's own
//! `κ0` and half-life this gives a one-match-week kick-off of 87, a midweek kick-off 72
//! hours after a full match of 81, and a third match in eight days 6.5 points down.
//!
//! Like M1's condition this is a pure function of the fixture list, saved appearances and
//! injuries, and each club's saved workload, so it needs no stored state and a reload
//! replays it exactly. Match loads use minutes only (spec 04 risk 6: the engines do not
//! report sprints and accelerations per player), so HS from a match is `100·min/90`.

use serde::{Deserialize, Serialize};

/// The load model's version, saved with the rule that switches it on. Model 2 (13 Dec
/// 2026) draws training injuries from each session's load and runs the season burden
/// day by day (`condition::Track`); model 1 careers keep M1's constant-rate injuries.
/// Model 3 adds each player's own risk (susceptibility, age, burden and recurrence:
/// `medical::Profile`), longer spells with age and for a recurrence, and graded rehab
/// loads (spec 04 §5.10-§5.12). Model 4 adds rehab setbacks and the staff's clearance,
/// early (a hidden rush) or late (`medical::recover`).
pub const MODEL: u8 = 4;

pub(crate) const DAY: i64 = 86_400;
/// Team sessions start at 10:00 UTC (about 11:00 in the UK), after the 06:00 update.
const SESSION_AT: i64 = 10 * 3_600;
/// Debt half-life in days for an average player with average staff (§5.8).
const HALF_LIFE_DAYS: f64 = 1.2;
pub(crate) const DEBT_SCALE: f64 = 80.0;
/// `κ0`: debt per LP from matches and from training, at the reference chronic load.
const KAPPA_MATCH: f64 = 0.40;
const KAPPA_TRAINING: f64 = 0.18;
/// The share of a match's debt that is the slow residual, and its half-life in days.
const RESIDUAL_SHARE: f64 = 0.5;
const RESIDUAL_HALF_LIFE_DAYS: f64 = 3.5;
/// The chronic load at which `κ = 0.85·κ0` (a regular starter's steady state: a
/// one-match week averages 44 LP a day).
const CHRONIC_REFERENCE: f64 = 44.0;
/// EWMA weights: 7-day acute (α = 2/8) and 28-day chronic (α = 2/29).
const ACUTE_ALPHA: f64 = 0.25;
const CHRONIC_ALPHA: f64 = 2.0 / 29.0;
/// Sharpness (§5.8): training holds 75, matches add towards 100, five days without a
/// match lose 0.8 a day down to the training level, injury loses 0.8 a day to 20.
pub(crate) const TRAINING_SHARPNESS: f64 = 75.0;
pub(crate) const PRESEASON_SHARPNESS: f64 = 80.0;
const SHARPNESS_MINUTES: f64 = 360.0;
const TRAINING_SHARPNESS_RATE: f64 = 0.012;
const IDLE_GRACE_DAYS: i64 = 5;
const IDLE_LOSS_PER_DAY: f64 = 0.8;
const INJURED_FLOOR: f64 = 20.0;
/// The usual department (`q_sci = q_recov = 0.5`, coach quality 0.5), which every club has
/// without the staff rule (`staff`).
const STAFF_QUALITY: f64 = 0.5;
/// Season burden: `w = clamp((minutes in 365 days − 3600)/2400, 0, 1)` lengthens the
/// half-life by up to 15%.
const WEAR_FROM: f64 = 3_600.0;
const WEAR_SPAN: f64 = 2_400.0;
/// Loads at the start of a season, after pre-season (M7 models pre-season itself): a
/// regular one-match week's steady state, 44 LP and 29 HS a day.
const PRESEASON_LOAD: f64 = 44.0;
const PRESEASON_HS: f64 = 29.0;
/// The staff's spike guard for a sports-science department of quality `q` (§5.7):
/// `1.30 + 0.90·(1 − q_sci)` on the HS ratio, 0.15 higher on the LP ratio.
fn guard(q: f64) -> f64 {
    1.30 + 0.90 * (1.0 - q)
}
/// Spike risk normalisation: the mean `exp(...)` over match minutes in the calibration
/// world, so the base injury rates stay the ECIS rates (`diag_load_spike`).
const K_SPIKE: f64 = 0.85;

/// The weekly workload control (§5.6): it scales every session's load.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Workload {
    Light,
    #[default]
    Normal,
    Heavy,
}

impl Workload {
    pub fn factor(self) -> f64 {
        match self {
            Self::Light => 0.8,
            Self::Normal => 1.0,
            Self::Heavy => 1.2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Normal => "normal",
            Self::Heavy => "heavy",
        }
    }
}

/// A day's session kind (§5.6 table).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Session {
    Match,
    Recovery,
    TopUp,
    Off,
    Strength,
    Endurance,
    Tactical,
    Activation,
    Merged,
    Development,
    /// Injured: no team training.
    Rehab,
}

impl Session {
    /// Load points, high-speed points and tactical minutes at Normal workload.
    pub fn base(self) -> (f64, f64, f64) {
        match self {
            Self::Match => (100.0, 100.0, 0.0),
            Self::Recovery => (15.0, 4.0, 0.0),
            Self::TopUp => (45.0, 25.0, 10.0),
            Self::Off | Self::Rehab => (0.0, 0.0, 0.0),
            Self::Strength => (60.0, 25.0, 20.0),
            Self::Endurance => (70.0, 50.0, 35.0),
            Self::Tactical => (40.0, 15.0, 45.0),
            Self::Activation => (22.0, 12.0, 20.0),
            Self::Merged => (25.0, 10.0, 12.0),
            // The middle of the table's 55-75 LP and 30-55 HS.
            Self::Development => (65.0, 42.0, 40.0),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Recovery => "recovery",
            Self::TopUp => "top-up",
            Self::Off => "off",
            Self::Strength => "strength",
            Self::Endurance => "endurance",
            Self::Tactical => "tactical",
            Self::Activation => "activation",
            Self::Merged => "recovery and activation",
            Self::Development => "development",
            Self::Rehab => "rehab",
        }
    }
}

/// The staff's plan for a day `n` whole days before the next match and `p` after the
/// last (`None`: none within ten days, or none yet), for a player who played the last
/// match (`started`, at least 45 minutes) or did not. Returns the session and a scale on
/// its load (§5.7). In a long gap the staff keep one day off a week (an assumption: the
/// spec's rules alone would train every day of a fortnight's break).
pub fn plan(n: Option<i64>, p: Option<i64>, started: bool) -> (Session, f64) {
    let n = n.filter(|&n| n <= 10).unwrap_or(i64::MAX);
    let p = p.unwrap_or(i64::MAX);
    match () {
        _ if n == 0 => (Session::Match, 1.0),
        _ if p == 1 && n >= 2 => (if started { Session::Recovery } else { Session::TopUp }, 1.0),
        _ if p == 1 && n == 1 => (Session::Merged, 1.0),
        _ if n >= 4 && p != i64::MAX && p >= 2 && (p - 2) % 7 == 0 => (Session::Off, 1.0),
        _ if n >= 5 => (Session::Development, 1.0),
        _ if n == 4 => (Session::Strength, 1.0),
        _ if n == 3 => (Session::Endurance, if p <= 2 { 0.8 } else { 1.0 }),
        _ if n == 2 => (Session::Tactical, 1.0),
        _ => (Session::Activation, 1.0),
    }
}

/// The session the staff plan for a day (`plan`) at `workload`, before the spike guard.
/// A club's match day is an off day for a player who did not play.
pub fn planned(next: Option<i64>, last: Option<i64>, started: bool, workload: Workload) -> DayLoad {
    let (session, scale) = match plan(next, last, started) {
        (Session::Match, _) => (Session::Off, 0.0),
        // On a heavy workload the day off after a match becomes a light recovery session.
        (Session::Off, _) if workload == Workload::Heavy => {
            (Session::Recovery, Workload::Light.factor() / Workload::Heavy.factor())
        }
        planned => planned,
    };
    let (lp, hs, tactical) = session.base();
    // Between two matches four or fewer days apart, tactical and technical work falls to
    // at most 0.15 of the time against a normal 0.30 (§5.7).
    let tactical = match (next, last) {
        (Some(n), Some(p)) if n + p <= 4 => 0.5 * tactical,
        _ => tactical,
    };
    let volume = lp * scale;
    let intensity = if lp > 0.0 { workload.factor() } else { 0.0 };
    let scale = scale * workload.factor();
    DayLoad {
        session,
        lp: lp * scale,
        hs: hs * scale,
        tactical: tactical * scale.min(1.0),
        volume,
        intensity,
        condition: 0.0,
        spike: 0.0,
    }
}

/// One player's load state.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Load {
    /// Fast fatigue debt, the slow match residual, and when both were last brought up
    /// to date (seconds).
    pub debt: f64,
    pub residual: f64,
    pub debt_at: i64,
    pub acute: f64,
    pub chronic: f64,
    pub acute_hs: f64,
    pub chronic_hs: f64,
    pub sharpness: f64,
}

impl Load {
    /// After pre-season, at `at`.
    pub fn preseason(at: i64, sharpness: f64) -> Self {
        Self {
            debt: 0.0,
            residual: 0.0,
            debt_at: at,
            acute: PRESEASON_LOAD,
            chronic: PRESEASON_LOAD,
            acute_hs: PRESEASON_HS,
            chronic_hs: PRESEASON_HS,
            sharpness,
        }
    }

    /// Condition, 0-100.
    pub fn condition(&self) -> f64 {
        let debt = self.debt + self.residual;
        100.0 * (1.0 - debt / (debt + DEBT_SCALE))
    }

    /// Bring the debt forward to `at`, the fast part with half-life `half_life` days and
    /// the residual proportionally slower.
    fn decay(&mut self, at: i64, half_life: f64) {
        if at > self.debt_at {
            let days = (at - self.debt_at) as f64 / DAY as f64;
            self.debt *= libm::exp2(-days / half_life);
            self.residual *= libm::exp2(-days / (half_life * RESIDUAL_HALF_LIFE_DAYS / HALF_LIFE_DAYS));
            self.debt_at = at;
        }
    }

    fn kappa(&self, base: f64) -> f64 {
        base * (1.30 - 0.45 * (self.chronic / CHRONIC_REFERENCE).min(1.4))
    }

    /// End-of-day EWMA update with the day's loads.
    fn close_day(&mut self, lp: f64, hs: f64) {
        self.acute += ACUTE_ALPHA * (lp - self.acute);
        self.chronic += CHRONIC_ALPHA * (lp - self.chronic);
        self.acute_hs += ACUTE_ALPHA * (hs - self.acute_hs);
        self.chronic_hs += CHRONIC_ALPHA * (hs - self.chronic_hs);
    }

    /// The acute:chronic ratios after a day of `lp` and `hs` (the staff's prediction).
    fn ratios_after(&self, lp: f64, hs: f64) -> (f64, f64) {
        let mut next = *self;
        next.close_day(lp, hs);
        (next.acute / next.chronic.max(10.0), next.acute_hs.max(10.0) / next.chronic_hs.max(10.0))
    }

    /// Spec 04 §5.10's spike multiplier on non-contact risk: high acute high-speed
    /// load on a low chronic base raises it (RR 2.55 at a ratio of 1.65), a high base
    /// protects (RR 0.47), and there is no sweet spot.
    pub fn spike(&self) -> f64 {
        let acute = self.acute_hs.max(10.0);
        let chronic = self.chronic_hs.max(10.0);
        let low = sigmoid((20.0 - self.chronic_hs) / 5.0);
        let high = sigmoid((self.chronic_hs - 32.0) / 5.0);
        libm::exp(1.87 * libm::log(acute / chronic).max(0.0) * (0.4 + 0.6 * low) - 0.755 * high)
            / K_SPIKE
    }
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + libm::exp(-x))
}

/// What the load model needs about one day of a player's life.
#[derive(Clone, Copy, Debug)]
pub struct Day {
    /// Midnight UTC of the day, in seconds.
    pub start: i64,
    /// Whole days to the club's next match and since its last (`plan`).
    pub next: Option<i64>,
    pub last: Option<i64>,
    /// Whether he played at least 45 minutes of the club's last match.
    pub started: bool,
    /// His own match today, if he played.
    pub played: Option<Played>,
    /// Days since his own last appearance (sharpness idles after five).
    pub idle: Option<i64>,
    /// Out injured at the day's session, and how his rehab runs.
    pub injured: Fitness,
    pub workload: Workload,
    /// How well the club's fitness coach brings players back, 0 to 1.
    pub recovery: f64,
    /// Season burden `w` (§5.8).
    pub wear: f64,
}

/// A player's state at a day's session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fitness {
    Fit,
    /// Injured, with no team training and no rehab load (training models 1 and 2).
    Out,
    /// Injured, on spec 04 §5.12's graded rehab, this share of the planned time out gone.
    Rehab(f64),
}

impl Fitness {
    pub fn injured(self) -> bool {
        self != Self::Fit
    }
}

/// Spec 04 §5.12's rehab phases by the share of the planned time out gone: load points
/// and high-speed points a day. Acute (0.15 of the time): none; rehab in the gym and pool
/// (0.35): 20 LP; return to running (0.25): 35; non-contact team training (0.15): 55;
/// full team training (0.10): 80. High-speed points are priors: none in the gym, then
/// about half a team session's share.
pub fn rehab(progress: f64) -> (f64, f64) {
    match progress {
        p if p < 0.15 => (0.0, 0.0),
        p if p < 0.50 => (20.0, 0.0),
        p if p < 0.75 => (35.0, 15.0),
        p if p < 0.90 => (55.0, 25.0),
        _ => (80.0, 40.0),
    }
}

/// What happened on a day: the session and its loads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayLoad {
    pub session: Session,
    pub lp: f64,
    pub hs: f64,
    pub tactical: f64,
    /// The session's volume in load points at Normal intensity (training exposure for
    /// §5.10), its intensity (the workload), and the player's condition and spike
    /// multiplier as it started.
    pub volume: f64,
    pub intensity: f64,
    pub condition: f64,
    pub spike: f64,
}

impl DayLoad {
    fn rest(session: Session) -> Self {
        Self { session, lp: 0.0, hs: 0.0, tactical: 0.0, volume: 0.0, intensity: 0.0, condition: 0.0, spike: 0.0 }
    }
}

/// The half-life for a player with season burden `wear` under a fitness coach of quality `q`.
pub fn half_life(wear: f64, q: f64) -> f64 {
    HALF_LIFE_DAYS / ((0.85 + 0.30 * q) * (1.0 - 0.15 * wear))
}

/// Season burden from league minutes in the last 365 days.
pub fn wear(minutes: f64) -> f64 {
    ((minutes - WEAR_FROM) / WEAR_SPAN).clamp(0.0, 1.0)
}

/// Run one day, up to `until` (seconds; the end of the day for a whole day). Returns the
/// day's session and loads when the session or match fell before `until`.
pub fn step(load: &mut Load, day: &Day, until: i64) -> Option<DayLoad> {
    let half_life = half_life(day.wear, day.recovery);
    let guard = guard(day.recovery);
    let whole = until >= day.start + DAY;
    let mut done = None;
    if let Some(Played { kickoff, minutes, lp: lp_factor, hs: hs_factor }) = day.played {
        if kickoff < until {
            load.decay(kickoff, half_life);
            let share = f64::from(minutes) / 90.0;
            let (lp, hs) = (100.0 * share * lp_factor, 100.0 * share * hs_factor);
            let debt = load.kappa(KAPPA_MATCH) * lp;
            load.debt += (1.0 - RESIDUAL_SHARE) * debt;
            load.residual += RESIDUAL_SHARE * debt;
            if minutes > 0 {
                load.sharpness += (100.0 - load.sharpness)
                    * (1.0 - libm::exp(-f64::from(minutes) / SHARPNESS_MINUTES));
            }
            done = Some(DayLoad { lp, hs, ..DayLoad::rest(Session::Match) });
        }
    } else {
        let at = day.start + SESSION_AT;
        if at < until {
            load.decay(at, half_life);
            let (condition, spike) = (load.condition(), load.spike());
            let planned = match day.injured {
                Fitness::Fit => planned(day.next, day.last, day.started, day.workload),
                Fitness::Out => DayLoad::rest(Session::Rehab),
                Fitness::Rehab(progress) => {
                    let (lp, hs) = rehab(progress);
                    DayLoad { lp, hs, ..DayLoad::rest(Session::Rehab) }
                }
            };
            // The spike guard trims the session until the predicted ratios are inside it.
            // A rehab plan is graded already.
            let mut scale = 1.0;
            for _ in 0..if day.injured.injured() { 0 } else { 6 } {
                let (ratio, ratio_hs) = load.ratios_after(planned.lp * scale, planned.hs * scale);
                if ratio_hs <= guard && ratio <= guard + 0.15 {
                    break;
                }
                scale *= 0.85;
            }
            let (session, lp, hs) = (planned.session, planned.lp * scale, planned.hs * scale);
            load.debt += load.kappa(KAPPA_TRAINING) * lp;
            if day.injured.injured() && lp < 35.0 {
                load.sharpness = (load.sharpness - IDLE_LOSS_PER_DAY).max(INJURED_FLOOR);
            } else if day.injured.injured() {
                // Back on the pitch in rehab: sharpness returns towards the training level.
                if load.sharpness < TRAINING_SHARPNESS {
                    load.sharpness += (TRAINING_SHARPNESS - load.sharpness)
                        * TRAINING_SHARPNESS_RATE * lp / 50.0;
                }
            } else {
                if load.sharpness < TRAINING_SHARPNESS {
                    load.sharpness += (TRAINING_SHARPNESS - load.sharpness)
                        * TRAINING_SHARPNESS_RATE * lp / 50.0;
                }
                if day.idle.is_none_or(|idle| idle >= IDLE_GRACE_DAYS)
                    && load.sharpness > TRAINING_SHARPNESS
                {
                    load.sharpness = (load.sharpness - IDLE_LOSS_PER_DAY).max(TRAINING_SHARPNESS);
                }
            }
            done = Some(DayLoad {
                session,
                lp,
                hs,
                tactical: planned.tactical * scale,
                volume: planned.volume * scale,
                intensity: planned.intensity,
                condition,
                spike,
            });
        }
    }
    if whole {
        let (lp, hs) = done.map_or((0.0, 0.0), |d| (d.lp, d.hs));
        load.close_day(lp, hs);
    }
    load.decay(until, half_life);
    done
}

/// Day index (days since the epoch, UTC) of a time in seconds.
pub fn day_of(at: i64) -> i64 {
    at.div_euclid(DAY)
}

/// One of a club's matches as one player saw it: kick-off (seconds), his minutes (0 if
/// he did not play) and his role's load factors (1 without a role record).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Played {
    pub kickoff: i64,
    pub minutes: u8,
    pub lp: f64,
    pub hs: f64,
}

/// Run a player's days from the start of day `from_day` up to `until` (seconds).
/// `fixtures` are his club's matches in kick-off order; `own_last` is his last
/// appearance before `from_day`, if any. `each` sees every day's session.
#[allow(clippy::too_many_arguments)]
pub fn simulate(
    mut load: Load,
    from_day: i64,
    until: i64,
    fixtures: &[Played],
    own_last: Option<i64>,
    injured: &dyn Fn(i64) -> Fitness,
    workload: &dyn Fn(i64) -> Workload,
    recovery: &dyn Fn(i64) -> f64,
    wear: &dyn Fn(i64) -> f64,
    mut each: impl FnMut(i64, DayLoad),
) -> Load {
    let mut next = fixtures.partition_point(|f| day_of(f.kickoff) < from_day);
    let mut own_last = own_last.map(day_of);
    let mut day = from_day;
    while day * DAY < until {
        while next < fixtures.len() && day_of(fixtures[next].kickoff) < day {
            next += 1;
        }
        let previous = next.checked_sub(1).map(|i| fixtures[i]);
        let upcoming = fixtures.get(next).copied();
        let today = upcoming.filter(|f| day_of(f.kickoff) == day);
        let start = day * DAY;
        let info = Day {
            start,
            next: upcoming.map(|f| day_of(f.kickoff) - day),
            last: previous.map(|f| day - day_of(f.kickoff)),
            started: previous.is_some_and(|f| f.minutes >= 45),
            played: today.filter(|f| f.minutes > 0),
            idle: own_last.map(|last| day - last),
            injured: injured(start + SESSION_AT),
            workload: workload(start),
            recovery: recovery(start),
            wear: wear(day),
        };
        if let Some(done) = step(&mut load, &info, until.min(start + DAY)) {
            each(day, done);
        }
        if today.is_some_and(|f| f.minutes > 0 && f.kickoff < until) {
            own_last = Some(day);
        }
        day += 1;
    }
    load
}

/// Tactical install capacity in minutes from a week of sessions (§5.6 hand-off to spec
/// 03: `Σ tactical_min · attend · (0.6 + 0.4·q_cog)`).
pub fn install_capacity(days: &[DayLoad]) -> f64 {
    days.iter().map(|d| d.tactical).sum::<f64>() * (0.6 + 0.4 * STAFF_QUALITY)
}

#[cfg(test)]
mod tests;
