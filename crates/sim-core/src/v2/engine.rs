//! The v2 step loop (spec 01 §5-§6, M2 slice).
//!
//! One step resolves one on-ball action or restart: update pressure and assignments,
//! enumerate the carrier's options, score each in goal units with the value table,
//! sample with a decision temperature, resolve with the success models, then move every
//! player toward the target of their phase, run or assignment. Players hold continuous
//! positions, so cells, separation, cover and exposure come from geometry; every
//! instruction acts through positions, runs and choice biases (spec 01 §5.9).
//!
//! Draws are keyed by (fixture, seq, kind, ordinal) on subsystem 0x0100, so a draw added
//! to one action never shifts another, and the event stream is a pure function of the
//! input.

use serde::Serialize;

pub(super) mod set_play;

use super::{
    MatchInput,
    ideas::{Idea, Situation},
    geom::{Cell, FURTHER, LENGTH, NEARER, Pt, WIDTH},
    skills::{Skills, throw_range},
    tactics::{self, Instructions, Phase, Plan, Role, SetPiece, ShapeFrame, SlotDef, Triggers},
    value::{self, ValueTable},
};
use crate::{
    PersonId,
    fmath::{self, logit, sigmoid},
    positions::{self, Pos},
    rng::{Stream, WorldRng},
};

const SUB_MATCH_V2: u16 = 0x0100;
const DK_TEMPO: u16 = 1;
const DK_SEE: u16 = 2;
const DK_PERC: u16 = 3;
const DK_ACTION: u16 = 4;
const DK_PASS: u16 = 5;
const DK_DUEL: u16 = 6;
const DK_ARRIVE: u16 = 7;
const DK_PRESS: u16 = 8;
const DK_MARK_LOST: u16 = 9;
const DK_SHOT: u16 = 10;
const DK_SAVE: u16 = 14;
const DK_FOUL: u16 = 16;
const DK_CARD: u16 = 17;
const DK_RESTART_T: u16 = 21;
const DK_JUDGE: u16 = 22;
const DK_PEN: u16 = 25;
const DK_OFFSIDE: u16 = 26;
const DK_RUN: u16 = 28;
const DK_SETPIECE: u16 = 29;
const DK_ADDED: u16 = 30;
const DK_FK_CHOICE: u16 = 31;
const DK_LINE: u16 = 35;
const DK_SHOOTOUT: u16 = 36;
const DK_IDEA: u16 = 37;

const HALF_S: f64 = 45.0 * 60.0;
const FULL_S: f64 = 90.0 * 60.0;
/// Each half of extra time (IFAB Law 7): 15 minutes.
const EXTRA_S: f64 = 15.0 * 60.0;
/// A shootout kick's base conversion: about three in four of shootout kicks are
/// scored, a little under the in-play penalty's 0.77.
const SHOOTOUT_P: f64 = 0.75;
/// The logit cost of a kick that must be scored to stay alive, for a taker of average
/// composure; each z of composure takes back `SHOOTOUT_COMPOSURE` of it (spec 01 §5.20).
const SHOOTOUT_MUST_SCORE: f64 = -0.30;
const SHOOTOUT_COMPOSURE: f64 = 0.15;
const N: usize = 22;


/// In-game posture (spec 03 §5.10): an AI manager protects a lead or chases the game.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Posture {
    Protect,
    #[default]
    Level,
    Chase,
}

/// A side's posture and the hysteresis around it (spec 03 §5.10).
#[derive(Clone, Copy, Debug, Default)]
struct Stance {
    posture: Posture,
    since: f64,
    changes: u8,
    next_eval: f64,
}

/// Manager reactivity and conservatism (spec 03 §5.10, 0..0.6 by archetype). v2 has no
/// manager traits yet, so every AI manager sits mid-range (*prior*).
const REACTIVITY: f64 = 0.2;
const CONSERVATISM: f64 = 0.2;

impl Posture {
    /// Spec 03 §5.10. English careers use the original half-strength Protect
    /// and quarter-strength Chase. A directness notch remains the proxy for risk.
    fn apply(self, plan: Plan, protect: Protect) -> Plan {
        let (line, press, direct) = match self {
            Posture::Protect if protect == Protect::Original => (-0.25, -0.1, 0),
            Posture::Protect if protect == Protect::Patient => (-0.5, -0.2, -1),
            Posture::Protect => (-0.5, -0.2, 0),
            Posture::Level => (0.0, 0.0, 0),
            Posture::Chase => (0.125, 0.05, 1),
        };
        Plan {
            line: (plan.line + line).clamp(-1.0, 1.0),
            press: (plan.press + press).clamp(0.0, 1.0),
            directness: (plan.directness + direct).clamp(-2, 2),
            ..plan
        }
    }

    /// Tempo: a chasing side plays quicker, a protecting side slows the game.
    fn tempo(self) -> f64 {
        match self {
            Posture::Protect => 0.9,
            Posture::Level => 1.0,
            Posture::Chase => 1.0375,
        }
    }

    /// Forward runs in behind (`trans_fwd`).
    fn runs(self) -> f64 {
        match self {
            Posture::Protect => 0.8,
            Posture::Level => 1.0,
            Posture::Chase => 1.05,
        }
    }
}

/// A turn-and-shoot with a marker on his back: lower chance quality and rarely chosen
/// over a lay-off or a turn (*prior*; strikers take about a quarter of a PL side's shots).
const TURN_XG: f64 = 0.6;
const TURN_BIAS: f64 = 1.2;
const TURN_CARRY: f64 = 1.2;
/// Runs in behind started per decision, per unit of the role's run rate (*prior*).
const RUN_FREQ: f64 = 0.035;
/// Rules 10 sweeper-keeper (spec 01 §5.10 `gk_sweeping`, *prior*): in defence the keeper
/// stands this far behind his deepest outfielder (m), at most `SWEEP_MAX` off his line; he
/// runs at `KEEPER_SPEED` (m/s, by pace) and, standing up, a ball in behind he reaches
/// first costs the pass up to `SWEEP_LOGIT`. A 16 m cap with 2.5 logit made a full high
/// line a free +0.25 xG for Arsenal against Chelsea; a 6 m one let the AI's high lines
/// take the career to 3.03 goals. At 8 m a full line nets +0.06 there and the career passes.
const SWEEP_GAP: f64 = 18.0;
const SWEEP_MAX: f64 = 8.0;
const KEEPER_SPEED: f64 = 6.4;
const SWEEP_LOGIT: f64 = 1.25;
/// Rules 10: fewer runs in behind. With breaks driven home, the old rate made about 51
/// through balls a match and 5.6 offsides (PL about 3.5-4).
const RUN_FREQ_R10: f64 = 0.028;
/// Rules 10: logit off the offside chance of a ball to a runner while the passer's side is
/// in transition. A line turning to run back cannot step up. Without it, counter runs at the
/// old rate (which show the full-backs' channels as the board does) made 5.0 offsides a match;
/// with it 3.8. Halving the counter runs instead hid the channels: the quieter flank saw 1.26
/// times the centre's transition entries rather than 1.6.
const OFFSIDE_TRANSITION_R10: f64 = 0.5;
/// Rules 11, ball side first: a zonal or mixed marker whose man is this far across from
/// the ball (m) starts to leave him for his slid zone, and holds the zone `FAR_FADE`
/// metres further across. Man-oriented marking stays with the man.
const FAR_FROM: f64 = 20.0;
const FAR_FADE: f64 = 15.0;
/// Rules 12, third-man runs (spec 03 T17's vacated zone): a centre-back, full-back or
/// holder at least `DRAG_MIN` metres (m) from his slid zone, pulled out by the man he
/// follows, leaves it open, and with chance `THIRD_MAN` at a decision the nearest attacker
/// other than that man runs into it. At 8 m the default marking was dragged so often
/// that goals rose 0.29 a match and zonal marking came out 0.10 xG ahead; at 12 m and
/// 0.3, zonal and man-oriented are within 0.03 net xG of mixed against Chelsea.
const DRAG_MIN: f64 = 12.0;
const THIRD_MAN: f64 = 0.3;
/// Rules 12 refit of the open-play xG intercept (on top of revisions 5, 9 and 10):
/// third-man runs added 0.14 goals and 0.9 shots a match. Refitted: 2.64 goals and 24.6
/// shots (5,000 matches) against 2.64 and 24.8 under revision 11.
const OPEN_SHOT_R12: f64 = -0.07;
/// Rules 13: a shot clean through, with no outfield opponent goal-side of the shooter and
/// inside `CLEAN_D`, gains `CLEAN_SHOT` logit. About 6% of shots are clean (1.6 a match,
/// from about 10 m), and they were worth 0.14 xG, where a one-on-one is nearer 0.3; now
/// 0.18. So a break that gets away is priced, and with it a high line and a side caught
/// upfield. Carriers drive into those spots rather than shoot from range, so the open-play
/// intercept (`OPEN_SHOT_R13`) and the shot choice (`K_SHOT_R13`) are refitted on the
/// career, where mismatches and high-press sides make most clean breaks: 2.79 goals, 25.4
/// shots and 0.105 xG a shot over 20 seasons (revision 12: 2.82, 24.9 and 0.109). Equal
/// 4-3-3 sides in `v2 calibrate` now make 2.52 goals and 25.0 shots (2.64 and 24.6).
const CLEAN_SHOT: f64 = 0.7;
const CLEAN_D: f64 = 20.0;
const OPEN_SHOT_R13: f64 = -0.45;
const K_SHOT_R13: f64 = 0.6;
/// The open-play logit in the nations' lower divisions while the tie is level (M4c). Over
/// two seasons of ten real second and third divisions, second halves that start level see
/// 0.92-0.96 as many goals as those that start a goal apart, where the sim gave 1.03, so
/// its draws and 0-0s could not both fit. This brings the sim's ratio into that range; the
/// division's own intercept takes the goals back up.
const LEVEL_SHOT: f64 = -0.35;
/// The offside logit a high line adds on a ball to a runner (spec 01 §5.13). Before rules
/// 13 any line past 0.3 had all of it, which gave a half-high line the whole trap; from 13
/// it grows with the line from 0.3 to 1.
const OFFSIDE_LINE: f64 = 0.9;
/// How often the striker leaves the near post to an arriving midfielder and takes the
/// penalty spot (*prior*: strikers take about a quarter of a PL side's shots).
const STRIKER_SPOT: f64 = 0.75;
/// How much more a side picks a long ball to its target forward (spec 03 ST-T, *prior*):
/// the choice bias of an overlap run.
const TARGET_PULL: f64 = 0.4;
/// Follow weight per point of runner tracking share above the slot default's (rules 8).
const TRACK_W: f64 = 1.0;
/// A band of spec 03's shape grid in metres (six bands over the pitch's length).
const BAND_M: f64 = LENGTH / 6.0;

// Event flags.
pub const F_OVERLAP: u16 = 1;
pub const F_THROUGH: u16 = 2;
pub const F_TRANSITION: u16 = 4;
pub const F_LONG_THROW: u16 = 8;
pub const F_NEAR_POST_GUARD: u16 = 16;
pub const F_SHORT_RELEASE: u16 = 32;
pub const F_SET_PIECE: u16 = 64;
pub const F_HEADER: u16 = 128;
pub const F_CLEAN_CONTACT: u16 = 256;
pub const F_RUN_OVERLAP: u16 = 512;
pub const F_FREE_SHORT: u16 = 1024;
pub const F_REBOUND: u16 = 2048;
pub const F_PENALTY: u16 = 4096;
/// An overlap run was live when the carrier decided (an overlap opportunity).
pub const F_OVERLAP_LIVE: u16 = 8192;
/// A transition action into a cell the other side left exposed when it lost the ball
/// (spec 01 `TransitionState.exposed_cells`).
pub const F_EXPOSED: u16 = 16384;
/// A completed pass reached a man with his back to goal and a marker goal-side.
pub const F_BACK_TO_GOAL: u16 = 32768;

// Decision model (spec 01 §5.9). *Prior.*
const TAU0: f64 = 0.013;
const C_TIME: f64 = 0.0006;
/// Kind intercepts in logit units, tuned on shot and pass volumes (spec 02 levers).
const K_SHOT: f64 = -0.33;
/// Open-play xG intercept after fitting the new restart model (rules revision 5).
const OPEN_SHOT_R5: f64 = -0.035;
/// Rules 9 refit of the open-play xG intercept (on top of revision 5's) and the shot
/// intercept: movement in behind made chances in the box better (goals 2.67 to 2.88 a
/// match in `v2 calibrate`, 2.90 to 3.14 in the career), and the pair restores goals and
/// shots (2.65 and 24.5 against 2.67 and 24.5 before, 5,000 matches; career 2.93).
const OPEN_SHOT_R9: f64 = -0.12;
const K_SHOT_R9: f64 = 0.2;
/// Rules 10 refit of the open-play xG and shot intercepts (on top of revisions 5 and 9):
/// keepers who sweep behind their line take away more goals than breaks driven home add.
/// Refitted: 2.63 goals and 24.7 shots (5,000 matches) against 2.65 and 24.5 under
/// revision 9; the career scores 2.85 a match over 20 seasons.
const OPEN_SHOT_R10: f64 = 0.10;
const K_SHOT_R10: f64 = -0.08;
/// Logit per metre beyond 16 m on a shot, for midfielders and for the rest, before and from
/// rules revision 4. Revision 4 stopped every free kick in range being shot, which took
/// shots from outside the box from 40% to 35% (PL about 38%) and shots from 25.4 to 24.1 a
/// match; the lighter penalty restores 38% and 25.6 with goals unchanged in the career.
const RANGE_PENALTY: [[f64; 2]; 2] = [[0.08, 0.18], [0.05, 0.12]];
/// A direct free kick's goal chance per unit of the taker's free-kick skill (logit): from
/// 20 m central a specialist (skill +2) scores about 9-10% and a stand-in (0) about 4-5%,
/// around the usual 5-7% league-wide with the best specialists near 10%. *Prior.*
const K_FREE_KICK: f64 = 0.4;
/// The usual taker's free-kick skill, the best of ten outfielders: the shot model's xG is
/// fitted on the free kicks clubs' chosen takers take, so he converts at the model's rate.
const FREE_KICK_REF: f64 = 1.3;
/// Of the free kicks in shooting range, the share shot at goal by the usual taker (spec 02
/// §5.8 `p_dir = 0.30`); the rest are delivered into the box. A specialist shoots more
/// often and a stand-in less: logit `K_DIRECT` per unit of free-kick skill. *Prior.*
const P_DIRECT: f64 = 0.30;
const K_DIRECT: f64 = 0.8;
const K_CROSS: f64 = 2.0;
const K_CARRY: f64 = 0.3;
/// A carrier is clear for a breakaway when no outfield opponent is within this (m); from
/// rules 9 nobody goal-side is enough.
const BREAKAWAY_CLEAR: f64 = 4.0;
/// Rules 9 (spec 01 §5.10 defending model): a run in behind aims this far past the
/// offside line (7 m before), into the space a through ball leads him to.
const RUN_DEPTH: f64 = 16.0;
/// Rules 9: a marker turns and sprints with a man running in behind after this lag (s).
const TURN_LAG: f64 = 0.4;
/// Rules 9: a breakaway carrier's top speed (m/s, at average pace and full legs); 5.6
/// before. About nine tenths of a chaser's sprint.
const BREAKAWAY_PACE: f64 = 6.2;
/// Rules 9: a defender this far behind the carrier (m) no longer blocks his carry; he has
/// to win the race to the landing spot instead.
const BEATEN_BY: f64 = 2.5;
/// Energy cost of one high-intensity effort before stamina and role load (spec 01 §5.12).
const EFFORT: f64 = 0.004;
/// A run (in behind, into the box, a counter) is a shorter effort than a press; so is
/// sprinting back when the ball is lost upfield. *Prior.*
const RUN_EFFORT: f64 = 0.0008;
const RECOVERY_EFFORT: f64 = 0.0012;
const K_DRIBBLE: f64 = -2.4;
const K_CLEAR: f64 = 0.0;
/// Home edge on pass and duel success (spec 01 §10.2 `β_home`, *prior*).
const HOME_EDGE: f64 = 0.05;
/// The Championship's home edge (rules 14 and later; only the English world plays it).
const CHAMPIONSHIP_HOME: f64 = 0.09;
/// League One's profile (M4c P1, played from rules revision 18 in three-tier worlds).
const LEAGUE_ONE: &str = "league-one";
const LEAGUE_ONE_HOME: f64 = 0.07;
const LEAGUE_ONE_OPEN_SHOT: f64 = 0.17;

#[derive(Clone, Copy, PartialEq)]
enum Protect {
    Original,
    Deep,
    Patient,
}

/// Domestic pass/duel advantage and open-play shot logit offset. Never change a
/// published profile without a rules bump. Neutral experiments keep the base rates.
#[derive(Clone, Copy)]
pub(super) struct Environment {
    home: f64,
    open_shot: f64,
    /// A further shift while the tie is level: sides with a point to lose take fewer risks.
    level: f64,
    protect: Protect,
    /// Rules revision 15's domestic referees: a logit shift on the caution for a foul,
    /// and a multiplier on straight reds.
    caution: f64,
    red: f64,
}

/// What a lower division's real squads change in its home edge and open-play shot logit:
/// at the same levels they have other shapes of player, and score less. Fitted on the
/// 2026/27 packs over 20 seasons a setting (`planning/m4c-lower-squads-data.md`).
fn real(pack: &str) -> (f64, f64) {
    match pack {
        "2-bundesliga" => (0.0, 0.12),
        "3-liga" => (0.0, 0.12),
        "ligue-2" => (0.0, 0.12),
        "ligue-3" => (0.02, 0.15),
        "segunda" => (0.015, 0.0),
        "1-lig" => (0.0, 0.10),
        "serie-b" => (0.01, 0.12),
        LEAGUE_ONE => (0.0, 0.10),
        _ => (0.0, 0.0),
    }
}

/// What rules 19 moves in a division's open-play shot logit, and what its real squads move
/// on top: refitted over 20 seasons a division on generated squads, and on the 2026/27
/// packs for the top flights, whose generated squads spread wider than the real ones
/// (`planning/m6-ideas-plan.md`, Calibration).
fn refit_r19(pack: &str) -> (f64, f64) {
    match pack {
        "bundesliga" => (-0.155, 0.155),
        "2-bundesliga" => (-0.02, 0.0),
        "3-liga" => (-0.02, 0.0),
        "la-liga" => (-0.02, 0.0),
        "super-lig" => (-0.02, 0.08),
        "segunda" => (-0.03, 0.0),
        "primera-federacion" => (-0.03, 0.0),
        "ligue-1" => (0.0, 0.05),
        "ligue-2" => (-0.025, 0.0),
        "ligue-3" => (0.02, 0.0),
        "serie-a" => (0.015, 0.045),
        "serie-b" => (-0.015, 0.0),
        "serie-c" => (-0.05, 0.0),
        "1-lig" => (-0.04, 0.0),
        "2-lig" => (-0.05, 0.0),
        crate::league::CHAMPIONSHIP => (0.01, 0.0),
        _ => (0.0, 0.0),
    }
}

/// `MatchInput::division` of a match in one of UEFA's competitions.
pub(crate) const EUROPE: u8 = u8::MAX;
/// Its home edge and open-play shot logit: fitted with `diag_engine_against_quick` to the
/// 1,813 matches of 2024 to 2026 (`europe::abroad`), 1.68 goals to 1.19.
const EUROPE_HOME: f64 = 0.14;
const EUROPE_OPEN_SHOT: f64 = 0.23;

impl Environment {
    fn for_match(input: &MatchInput, rules: u8) -> Self {
        if input.division == EUROPE {
            return Self {
                home: EUROPE_HOME, open_shot: EUROPE_OPEN_SHOT, level: 0.0, protect: Protect::Patient,
                caution: if rules >= 15 { CAUTION_R15 } else { 0.0 }, red: 1.0,
            };
        }
        let teams = [input.teams[0].team, input.teams[1].team];
        let pack = match rules {
            ..14 => None,
            _ if input.division == 2 => Some(crate::league::CHAMPIONSHIP),
            // League One, only in a three-tier English world (M4c P1). It arrived after
            // revision 18 was published, but no career played division 3 before it had
            // its own profile, so it needs no bump of its own.
            _ if input.division == 3 && rules >= ENVIRONMENT_RULES => Some(LEAGUE_ONE),
            _ => crate::league::domestic_pack(teams),
        };
        // The nations' lower divisions (M4c P2 on); no career played them before. A top
        // division has its own pack's profile.
        let nation = crate::league::nation_of(teams).filter(|_| rules >= 14);
        let in_nation = nation.is_some();
        let pack = match nation {
            Some(nation) => Some(nation.division(input.division)),
            _ => pack,
        };
        // The nations' lower divisions are fitted on their real 2024/25 and 2025/26 results,
        // over 20 seasons a setting (`planning/m4c-national-pyramids-plan.md`, Profiles).
        let lower = |home, open_shot| (home, open_shot, Protect::Patient);
        let (home, open_shot, protect) = match pack {
            Some("la-liga") => (0.09, 0.05, Protect::Patient),
            Some("serie-a") => (0.036, -0.15, Protect::Deep),
            Some("bundesliga") => (0.05, 0.41, Protect::Deep),
            Some("2-bundesliga") => lower(0.075, 0.50),
            Some("3-liga") => lower(0.080, 0.60),
            Some("ligue-1") => (0.074, 0.17, Protect::Deep),
            Some("ligue-2") => lower(0.080, 0.25),
            Some("ligue-3") => lower(0.040, 0.15),
            Some("super-lig") => (0.080, 0.09, Protect::Deep),
            Some("segunda") => lower(0.100, 0.28),
            Some("primera-federacion") => lower(0.100, 0.22),
            Some("1-lig") => lower(0.110, 0.34),
            Some("2-lig") => lower(0.080, 0.33),
            Some("serie-b") => lower(0.090, 0.21),
            Some("serie-c") => lower(0.055, 0.25),
            Some(crate::league::CHAMPIONSHIP) if rules >= ENVIRONMENT_RULES => {
                (CHAMPIONSHIP_HOME, 0.07, Protect::Patient)
            }
            Some(crate::league::CHAMPIONSHIP) => (CHAMPIONSHIP_HOME, 0.0, Protect::Original),
            // The Championship's lead protection, a smaller home edge (0.27 goals a match to
            // the Championship's 0.31) and more shots (2.61 goals to 2.53; 2024/25-2025/26).
            Some(LEAGUE_ONE) => (LEAGUE_ONE_HOME, LEAGUE_ONE_OPEN_SHOT, Protect::Patient),
            _ => (HOME_EDGE, 0.0, Protect::Original),
        };
        // Real squads' shift on that, by how many of them are playing.
        let shift = pack.map_or((0.0, 0.0), real);
        let (home, open_shot) = (home + input.real * shift.0, open_shot + input.real * shift.1);
        let refit = pack.filter(|_| rules >= IDEAS_RULES).map_or((0.0, 0.0), refit_r19);
        let open_shot = open_shot + refit.0 + input.real * refit.1;
        // Referees by league (provisional: statpair's 2025/26 cards per match and share of
        // matches with a red; verify against season totals). The PL is the cleanest
        // league; La Liga and the Süper Lig book most, and La Liga and Ligue 1 send off
        // most.
        let (caution, red) = match pack {
            _ if rules < 15 => (0.0, 1.0),
            Some("la-liga" | "segunda" | "primera-federacion") => (CAUTION_LALIGA, RED_LALIGA),
            Some("serie-a" | "serie-b" | "serie-c") => (0.0, RED_SERIEA),
            Some("bundesliga" | "2-bundesliga" | "3-liga") => (0.0, RED_BUNDESLIGA),
            Some("ligue-1" | "ligue-2" | "ligue-3") => (0.0, RED_LIGUE1),
            Some("super-lig" | "1-lig" | "2-lig") => (CAUTION_SUPERLIG, RED_SUPERLIG),
            _ => (0.0, 1.0),
        };
        let caution = caution + if rules >= 15 { CAUTION_R15 } else { 0.0 };
        let level = if in_nation && input.division > 1 { LEVEL_SHOT } else { 0.0 };
        Self { home, open_shot, level, protect, caution, red }
    }

    /// The home edge and the open-play logit of a match, with the tie level and not.
    #[cfg(test)]
    pub(super) fn shots(input: &MatchInput, rules: u8) -> (f64, f64, f64) {
        let e = Self::for_match(input, rules);
        (e.home, e.open_shot + e.level, e.open_shot)
    }

    /// A neutral venue has no home edge.
    fn at_venue(self, input: &MatchInput) -> Self {
        match input.knockout {
            Some(k) if k.neutral => Self { home: 0.0, ..self },
            _ => self,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum EventKind {
    KickOff,
    Pass,
    Carry,
    Dribble,
    Cross,
    Shot,
    Clearance,
    LooseBall,
    ThrowIn,
    GoalKick,
    Corner,
    FreeKick,
    Penalty,
    Foul,
    Yellow,
    Red,
    Offside,
    Goal,
    Run,
    MarkLost,
    Press,
    Contact,
    HalfTime,
    FullTime,
    /// A substitution: `actor` is the slot, `target` the bench index coming on.
    Sub,
    /// A touchline plan change for the acting team.
    Instruction,
    /// An AI manager's posture change (spec 03 §5.10): `target` is 0 protect, 1 level,
    /// 2 chase.
    Posture,
    /// The start of a half of extra time: `target` is 3 or 4.
    ExtraTime,
    /// A kick from the penalty mark in a shootout (IFAB Law 10): `actor` the taker,
    /// `target` the kick's number from 1, outcome `Goal`, `Saved` or `OffTarget`. Not a
    /// shot: it counts in no score, shot or xG total.
    Shootout,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Outcome {
    None,
    Complete,
    Intercepted,
    Blocked,
    Out,
    Loose,
    Won,
    Lost,
    Goal,
    Saved,
    OffTarget,
    Offside,
    Reversed,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Event {
    pub seq: u32,
    /// Match seconds.
    pub t: f32,
    pub chain: u32,
    /// 0 = home.
    pub team: u8,
    pub kind: EventKind,
    /// Player index: 0..11 home slots, 11..22 away slots.
    pub actor: u8,
    pub target: Option<u8>,
    /// Cells in the acting team's frame.
    pub from: Cell,
    pub to: Cell,
    /// Ball position when the event starts, metres in the home attacking frame.
    pub at: (f32, f32),
    pub outcome: Outcome,
    /// Reference-player success probability (spec 01 §5.0; the only one explanations use).
    pub p_ref: f32,
    pub xg: f32,
    pub v_pre: f32,
    pub v_post: f32,
    pub flags: u16,
    /// Carrier pressure at the decision (0 none, 1 light, 2 heavy).
    pub pressure: u8,
    /// Opponent outfielders goal-side of the ball at the decision.
    pub ahead: u8,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Considered {
    pub kind: EventKind,
    pub target: Option<u8>,
    pub to: Cell,
    pub p_ref: f32,
    pub utility: f32,
    pub prob: f32,
    pub chosen: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Frame {
    pub seq: u32,
    pub t: f32,
    pub ball: (f32, f32),
    pub carrier: Option<u8>,
    pub players: Vec<(f32, f32)>,
    /// What each has left in his legs, in percent. Kept out of `v2 match`'s output, whose
    /// digest is a reference value.
    #[serde(skip)]
    pub energy: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct TeamStats {
    pub goals: u32,
    pub shots: u32,
    pub on_target: u32,
    pub xg: f64,
    pub passes: u32,
    pub completed: u32,
    pub possession_s: f64,
    pub corners: u32,
    pub fouls: u32,
    pub yellows: u32,
    pub reds: u32,
    pub crosses: u32,
    pub offsides: u32,
    pub throw_ins: u32,
    pub long_throws: u32,
    pub set_piece_goals: u32,
    pub penalties: u32,
    pub box_entries: u32,
    pub possessions: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Chain {
    pub id: u32,
    pub team: u8,
    pub start: f32,
    pub events: Vec<Event>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MatchOutput {
    /// The engine rules revision the match was played under (`RULES` unless replayed).
    #[serde(skip)]
    pub rules: u8,
    pub score: [u8; 2],
    pub stats: [TeamStats; 2],
    pub events: Vec<Event>,
    /// Options considered per decision seq (chain inspector), when recorded.
    pub options: Vec<(u32, Vec<Considered>)>,
    pub frames: Vec<Frame>,
    pub ball_in_play_s: f64,
    /// When the second half kicked off (event time): first-half added time ends here.
    pub second_half_at: f64,
    /// Added minutes announced at 45:00 and 90:00 (spec 01 §5.20).
    pub added_min: [u8; 2],
    pub value_table: String,
    pub hash: String,
    /// `(state index, discounted return)` per decision, for `fit-value`.
    #[serde(skip)]
    pub returns: Vec<(u32, f32)>,
    /// Every time an idea could have been used (rules revision 19).
    #[serde(skip)]
    pub situations: Vec<Situation>,
    /// Each slot's energy at full time (whoever holds it then), for diagnostics.
    #[serde(skip)]
    pub energy: [f32; N],
    /// How a knockout match was settled; `None` for a match without a `knockout` input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knockout: Option<Settled>,
}

/// How a knockout match ended: the score after 90 minutes, extra time if it was played,
/// the shootout if there was one, and the side that won the tie (`None` for a first leg).
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Settled {
    pub score_90: [u8; 2],
    /// When each half of extra time kicked off (event time).
    pub extra_at: Option<[f64; 2]>,
    /// Added minutes announced at 105:00 and 120:00.
    pub extra_added: [u8; 2],
    pub shootout: Option<[u8; 2]>,
    pub winner: Option<u8>,
}

impl MatchOutput {
    /// An event time on the match clock: first-half added time folds onto 45:00, and
    /// second-half added time runs on past 5400 (90:00) unless extra time follows, when
    /// it folds onto 90:00 like the first half's; extra time's first half folds onto
    /// 105:00 and its second runs on past 120:00.
    pub fn clock(&self, t: f32) -> f64 {
        let t = f64::from(t);
        let extra = self.knockout.and_then(|k| k.extra_at);
        match extra {
            Some([_, second]) if t >= second => FULL_S + EXTRA_S + (t - second),
            Some([first, _]) if t >= first => (FULL_S + (t - first)).min(FULL_S + EXTRA_S - 1e-3),
            _ if t < self.second_half_at => t.min(HALF_S - 1e-3),
            // Before extra time, the second half's added time folds onto 90:00.
            Some(_) => (HALF_S + (t - self.second_half_at)).min(FULL_S - 1e-3),
            _ => HALF_S + (t - self.second_half_at),
        }
    }

    pub fn chain(&self, id: u32) -> Option<Chain> {
        let events: Vec<Event> = self.events.iter().filter(|e| e.chain == id).copied().collect();
        let first = events.first()?;
        Some(Chain { id, team: first.team, start: first.t, events })
    }
}

#[derive(Clone, Copy, Debug)]
struct Run {
    to: Pt,
    /// When the run began (rules 9: a marker turns to chase a run in behind after a lag).
    start: f64,
    until: f64,
    overlap: bool,
    /// Attacking a delivery (near post, spot, far post) rather than running in behind.
    box_run: bool,
    /// Rules 12: a third-man run into a vacated zone, aimed at a spot in front of the
    /// line, so a ball to it carries no offside prior.
    onside: bool,
}

#[derive(Clone, Copy, Debug)]
struct Live {
    pos: Pt,
    energy: f64,
    on: bool,
    yellow: u8,
    run: Option<Run>,
    press_until: f64,
    /// For defenders: the attacker currently marked.
    marks: Option<u8>,
    tight: f64,
    lost_until: f64,
    /// T20: a back-line defender stepping up for a trap until then; he turns after.
    stepped_until: f64,
    /// Received a forward pass with a marker goal-side: he has to turn before he can
    /// shoot (a lay-off or a turn comes first).
    back_to_goal: bool,
    /// The same reception anywhere on the pitch: the T14 press trigger (only tracked
    /// while the opponent presses on it).
    facing_back: bool,
}

#[derive(Clone, Copy, Debug)]
enum Restart {
    KickOff(usize),
    ThrowIn(usize, Pt),
    GoalKick(usize),
    Corner(usize, bool),
    FreeKick(usize, Pt),
    Penalty(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Pass { to: u8, through: bool, cross_lofted: bool },
    Carry,
    Dribble { def: u8 },
    Cross { screen: Option<(u8, f64)> },
    Shot,
    Clear,
}

#[derive(Clone, Copy, Debug)]
struct Cand {
    kind: Kind,
    at: Pt,
    p_act: f64,
    p_ref: f64,
    v_succ: f64,
    v_fail: f64,
    dt: f64,
    bias: f64,
    utility: f64,
    flags: u16,
    xg: f64,
}

/// What a shot inherits from the action that created it.
#[derive(Clone, Copy, Debug, Default)]
struct Assist {
    through: bool,
    cross: bool,
    cutback: bool,
    header: bool,
    set_piece: bool,
    rebound: bool,
    penalty: bool,
    /// A free kick at goal: the taker's free-kick skill, not his finishing, decides it
    /// (rules revision 4).
    free_kick: bool,
}

/// A short list of player indices, without allocating.
#[derive(Clone, Copy, Default)]
struct Few {
    n: usize,
    k: [usize; 12],
}

impl Few {
    fn iter(&self) -> std::slice::Iter<'_, usize> {
        self.k[..self.n].iter()
    }

    fn push(&mut self, k: usize) {
        self.k[self.n] = k;
        self.n += 1;
    }

    /// Insert `k` in front of the entries it comes `before`.
    fn insert_by(&mut self, k: usize, before: impl Fn(usize) -> bool) {
        let mut at = self.n;
        while at > 0 && before(self.k[at - 1]) {
            self.k[at] = self.k[at - 1];
            at -= 1;
        }
        self.k[at] = k;
        self.n += 1;
    }
}

/// What a player's skills, slot and side's plan fix between touchline changes: recomputed
/// by `Sim::refresh_traits` whenever one of them changes.
#[derive(Clone, Copy)]
struct Trait {
    /// Movement: the pace factor, the energy load, and what a second and an effort cost.
    pace: f64,
    load: f64,
    drain: f64,
    pay: f64,
    /// `Sim::press_logit`'s skill terms.
    aggression: f64,
    work_rate: f64,
    /// How fast he closes a carry down.
    close: f64,
    /// Decisions: the base temperature, the composure share and the perception noise.
    tau: f64,
    composure: f64,
    sigma: f64,
    /// The chance he sees an option, by the pressure on him and the cells to it.
    sees: [[f64; 10]; 3],
}

/// The defending side around one decision, laid out for the sweeps over a carrier's
/// options: nobody moves while they are priced. Lanes past `n` stand far off the pitch, as
/// do keepers in the outfield copies, so they pass no distance or position test.
struct Block {
    n: usize,
    k: [usize; LANES],
    keeper: [bool; LANES],
    /// Where they stand, on the pitch and in the attacking side's own frame.
    x: [f64; LANES],
    y: [f64; LANES],
    own: [Pt; LANES],
    /// The outfielders alone.
    out_x: [f64; LANES],
    out_y: [f64; LANES],
    out_own_x: [f64; LANES],
    out_own_y: [f64; LANES],
    /// `Sim::press_logit`'s terms: pressing, aggression, work rate and fatigue.
    press: [[f64; 4]; LANES],
    /// How fast each closes a carry down.
    close: [f64; LANES],
}

const LANES: usize = 12;
const OFF_PITCH: f64 = 1e6;

/// Bounds on a presser's logit for `Block::level`, rounded away from the thresholds (far
/// more than rounding can move them): `logit(0.62)` rounded up and `logit(0.30)` rounded up,
/// and by the number of pressers `logit(0.30 / n)` and `logit(0.62 / n)` rounded down.
const LEVEL_2: f64 = 0.4896;
const LEVEL_1: f64 = -0.8472;
const NO_LEVEL_1: [f64; LANES] =
    [-0.8474, -1.7347, -2.1973, -2.5124, -2.7516, -2.9445, -3.1062, -3.2453, -3.3674, -3.4762, -3.5743, -3.6637];
const NO_LEVEL_2: [f64; LANES] =
    [0.4894, -0.8002, -1.3452, -1.6960, -1.9552, -2.1608, -2.3313, -2.4769, -2.6040, -2.7167, -2.8180, -2.9100];

/// Whether a squared distance is below `r2`, and whether it is too close to call.
#[inline(always)]
fn below(d2: f64, r2: f64) -> (bool, bool) {
    (d2 < r2 * NEARER, (d2 >= r2 * NEARER) & (d2 <= r2 * FURTHER))
}

struct ShapeCtx {
    /// Each side's shape for this ball: the attacking side's phase and the defence's block.
    shape: [ShapeFrame; 2],
    engage: [[Option<usize>; 2]; 2],
    /// The attacking side's.
    offside: f64,
    wide_cover: Option<(usize, Pt)>,
}

struct Sim<'a> {
    environment: Environment,
    input: &'a MatchInput,
    rules: u8,
    flank_defence: bool,
    /// Reference shot quality at each cell centre (own frame).
    centre_xg: [f64; 30],
    /// `TOUCHLINE_V2_DEBUG=<seq>` prints every player's target at that decision.
    debug_seq: Option<u32>,
    rng: WorldRng,
    values: &'a ValueTable,
    skills: [Skills; N],
    /// Who is in each slot, for the ranked set-piece takers.
    ids: [PersonId; N],
    /// Left-footed, by slot: a corner taker's natural swing (rules revision 5).
    left: [bool; N],
    slots: [SlotDef; N],
    plans: [Plan; 2],
    /// The manager's plan before any posture change.
    base: [Plan; 2],
    stance: [Stance; 2],
    /// The last goal or red card: no posture change within two minutes of it.
    trigger_at: f64,
    /// Time lost to stoppages in each half, for the added time (spec 01 §5.20).
    lost: [f64; 4],
    /// Added minutes announced at 45:00 and 90:00 (`None` until announced).
    added: [Option<u8>; 4],
    p: [Live; N],
    /// Each side's men still on the pitch, in index order.
    team: [Few; 2],
    t: f64,
    in_play: f64,
    half: u8,
    seq: u32,
    chain: u32,
    score: [u8; 2],
    poss: usize,
    carrier: usize,
    ball: Pt,
    restart: Option<Restart>,
    trans_until: [f64; 2],
    /// The attacking phase of a set piece in the box (second balls count, as Opta does).
    set_piece_until: f64,
    recover_until: [f64; 2],
    /// Cells (in the side's own frame) left open when it lost the ball: the defensive
    /// lanes of back players caught upfield of the ball (spec 01 §5.11).
    exposed: [u32; 2],
    /// Set-piece positions hold until the delivery arrives.
    staged_until: f64,
    /// Defenders on the posts for the corner in play, until `guards_until`.
    guards: u8,
    guards_until: f64,
    /// When the second half ends: 45 minutes after the half-time whistle, which comes
    /// after the first half's last action (its added time).
    full_end: f64,
    second_half_at: f64,
    /// When each half of extra time kicked off.
    extra_at: [f64; 2],
    score_90: Option<[u8; 2]>,
    shootout: Option<[u8; 2]>,
    /// Touchline commands already applied, by index into `input.commands`.
    applied: Vec<bool>,
    subs: [u8; 2],
    windows: [u8; 2],
    /// Bench players already used, as a bitmask over bench indices.
    bench_used: [u32; 2],
    trans_start: [f64; 2],
    tempo: f64,
    last_back_pass: bool,
    assist: Assist,
    stats: [TeamStats; 2],
    events: Vec<Event>,
    options: Vec<(u32, Vec<Considered>)>,
    frames: Vec<Frame>,
    decisions: Vec<(usize, u32, f64)>,
    situations: Vec<Situation>,
    /// The two men a rehearsed side looks for just after it wins the ball, and until when.
    outlets: [Option<usize>; 2],
    outlets_until: f64,
    /// Scorer, in-play time and the number of decisions made before the goal.
    goals: Vec<(usize, f64, usize)>,
    entered_box: bool,
    traits: [Trait; N],
    /// The carrier's options, kept between decisions for its buffer.
    cands: Vec<Cand>,
}

/// More options than a carrier can have: ten passes, six carries, a take-on, a cross, a
/// shot and a clearance.
const OPTIONS: usize = 24;

/// The engine's rules revision. A saved match records the one it was played under, so a
/// replay reproduces it after the rules move on: 0 the original slice, 1 flank defence
/// (tracking wingers cover and contest crosses, touchline wingers overlap), 2 pace of play
/// with a CV of 8% rather than 16%, 3 formations: the 4-2-3-1 and 4-4-2 with an inside
/// forward on the left (`Formation::slots_under`), AI clubs picking their XI for their own
/// shape (`career::house_formation`; the bench a replay rebuilds depends on it), 4 set-piece
/// takers: the free-kick skill decides direct free kicks, which are shot from about 30% of
/// free kicks in range (the rest are crossed in), the automatic picks rank by the skill each
/// set piece uses (`SetPiece::score`), and a lighter range penalty on open-play shots,
/// 5 set-piece routines (`set_play`): corners and crossed free kicks staged by the
/// attacking routine and the defending setup (zonal, man or hybrid, men left up, post
/// guards), first contact with timed runs, screens and markers, the free-kick book's
/// choice by zone, a wall, and long throws to the far post, 6 detailed positions (spec 04
/// §5.5): skills from a player's position rather than his unit, footedness that leans to
/// his flank, the XI placed and picked by familiarity with each slot's position
/// (`career::arrange_under`, `career::best_xi`), and the familiarity penalty on positional
/// skills in the slot (`placed`), 7 roles and duties (spec 03 §5.2): a plan's role and duty
/// for a slot move its shapes, recovery, action choices, runs and load
/// (`Plan::slots_under`), and an overlapping full-back on Push makes the overlap run on his
/// own flank. A plan with the default roles plays exactly as under revision 6. 8 the
/// roles' defensive columns (spec 03 §5.2 `Def` and DT): a marker follows his man by his
/// role's runner tracking share, and after a turnover he recovers to his settled position
/// moved by his role's recovery depth, both relative to the slot's default role, so a plan
/// with the default roles plays exactly as under revision 7. 9 movement in behind (spec 01
/// §5.10): a run in behind attacks the space well past the line (`RUN_DEPTH`), its marker
/// turns and sprints with him (`TURN_LAG`), and a carrier with nobody goal-side runs on at
/// a breakaway pace (`BREAKAWAY_PACE`) while a man he has beaten (`BEATEN_BY`) must win the
/// race instead of blocking him; the open-play xG and shot intercepts are refitted for it
/// (`OPEN_SHOT_R9`, `K_SHOT_R9`), 10 breaks driven home: clear through on goal, a carry
/// into the box is worth the shot from where it lands, so the carrier drives in and
/// shoots rather than running to the byline; fewer runs in behind (`RUN_FREQ_R10`), T10's
/// counter-run change turned the right way round (`Instructions::counter_run_share`), a
/// line turning back on a counter catches fewer runners offside (`OFFSIDE_TRANSITION_R10`),
/// open-play xG and shot refits (`OPEN_SHOT_R10`,
/// `K_SHOT_R10`), and a sweeper-keeper: in defence he stands behind his back line
/// (`SWEEP_GAP`, `SWEEP_MAX`) and a ball in behind he reaches first, once he is off his line,
/// is his (`Sim::sweeps`), 11 a block that slides as a unit and puts the ball side first:
/// every outfielder slides toward the ball (`tactics::target_under`), and a zonal or mixed
/// marker far across from it holds his zone (`FAR_FROM`, `FAR_FADE`), so a switch of play
/// can find a winger alone, 12 third-man runs: a defender dragged out of his zone by the
/// man he follows leaves it to the nearest other attacker (`DRAG_MIN`, `THIRD_MAN`), with
/// the open-play xG intercept refitted (`OPEN_SHOT_R12`), 13 a shot clean through with
/// nobody goal-side worth its price (`CLEAN_SHOT`), with the open-play intercept and the
/// shot choice refitted (`OPEN_SHOT_R13`, `K_SHOT_R13`), and a high line's share of the
/// offside call growing with the line from 0.3 rather than all of it past 0.3
/// (`OFFSIDE_LINE`).
/// Ranked takers in a plan apply under every revision: a plan without them leaves the
/// automatic pick.
/// 14 adds domestic environments for the five expansion leagues.
pub const RULES: u8 = 14;

/// The revision careers with the discipline rule play under: 14, and a booked player's
/// next foul is cautioned less often (`BOOKED_CARD`). Only those careers keep cards and
/// serve bans, and only they play it, so every other match stays bit-identical.
/// Revision 16 (13 Dec 2026) adds the staff's skill fit in a slot to selection, bench
/// cover and like-for-like substitutes (`career::SLOT_FIT_RULES`); matches played at
/// 15 replay with the old picks.
pub const DISCIPLINE_RULES: u8 = 16;

/// The revision careers with the morale rule play under: 16, and each player starts the
/// match with his confidence's bounded execution shift (spec 04 §5.13,
/// `morale::exec_shift`) on his composure, decisions, finishing, first touch and
/// penalties. The engine itself is unchanged: the career shifts the inputs
/// (`career::match_input`), so matches at 16 replay as they were.
pub const MORALE_RULES: u8 = 17;

/// Revision 18 changes only the Championship's shooting and lead protection.
pub(crate) const ENVIRONMENT_RULES: u8 = 18;

/// The revision careers with the ideas rule play under (spec 03 §5.11-§5.15): 18, and a
/// plan's `Ideas` say how often its long throws and its counter-press are used and how well
/// the counters to them are rehearsed. A counter-press is sent only after a ball lost in
/// midfield or beyond with two men near it, the guard against a long throw puts the best
/// headers at the near post and two men at the edge of the box, and a side that has
/// rehearsed it has two outlets ready when it wins the ball. The match also lists every
/// time either idea could have been used (`MatchOutput::situations`).
pub const IDEAS_RULES: u8 = 19;

/// Rules 19: a pressed man can rarely shape a long ball or one into a runner's path, so each
/// level of pressure costs those as much again. Before it a high line cost the same whether
/// or not anyone closed the passer down, and pressing schools lost half a goal a match
/// (`v2 matrix`).
const HURRIED: f64 = 0.60;
/// The open-play shot intercept with it and with managers who answer a rival's habits
/// (`matchup::answer`, mostly by defending better): a career's goals stay where they were.
const OPEN_SHOT_R19: f64 = 0.14;

/// F2's eligible loss: at least this far up the pitch (spec 03's band B2)...
const PRESS_FROM: f64 = 2.0 * BAND_M;
/// ...with the two nearest men this close to the ball (metres), near enough to be on it
/// before he has looked up. Sending men from further off costs more in their legs than the
/// ball is worth (`v2::ideas::diag_idea_matches`).
const PRESS_REACH: f64 = 14.0;
/// Where the outlets go when the ball is won: one behind it and across, one ahead of it
/// (metres), for this long.
const OUTLET_BACK: (f64, f64) = (7.0, 20.0);
const OUTLET_AHEAD: (f64, f64) = (24.0, 12.0);
const OUTLET_S: f64 = 5.0;
/// Where a long throw must be able to land: in the box, this deep and this near the middle.
const THROW_BOX: (f64, f64) = (LENGTH - 16.5, 20.16);
/// How well the man who gets a short release puts it into the box, before his crossing. At
/// the older 0.9 a guard made a long throw worth three times as much to a side that knew
/// the release, so nobody should ever have guarded one. Now the release wins back what the
/// guard takes (`v2::ideas::diag_idea_values` with `RELEASE`), and no more.
const RELEASED: f64 = -0.6;
/// How much more the carrier looks for them (the choice bias, *prior*: an overlap's),
/// and the time he saves by knowing where they are (seconds).
const OUTLET_PULL: f64 = 0.4;
const OUTLET_TOUCH: f64 = 0.5;

/// Rules revision 15: the caution logit on a foul by a player already booked. Referees
/// are slow to show a second card (spec 02 §5.9's committer weight is 0.7 on a booked
/// player): without it, 0.15 second yellows a match took reds to 0.20 against the PL's
/// 0.10-0.16.
const BOOKED_CARD: f64 = -0.8;
/// Every league books a little more under revision 15 (PL about 3.8 yellows a match).
const CAUTION_R15: f64 = 0.07;
const CAUTION_LALIGA: f64 = 0.22;
const CAUTION_SUPERLIG: f64 = 0.27;
const RED_LALIGA: f64 = 4.0;
const RED_SERIEA: f64 = 2.2;
const RED_BUNDESLIGA: f64 = 2.7;
const RED_LIGUE1: f64 = 4.5;
const RED_SUPERLIG: f64 = 2.8;

/// A player's skills in a slot asking for `pos`: from rules revision 6, spec 04 §5.5's
/// penalty for the familiarity he lacks there on his positional skills (`def_pos`:
/// marking and interceptions; `off_ball`: anticipation, which times runs and reads play).
fn placed(player: &super::PlayerInput, pos: Pos, rules: u8) -> Skills {
    let mut skills = player.skills;
    if rules >= 6 {
        let cut = positions::penalty(player.familiarity.at(pos));
        skills.mark -= cut;
        skills.intercept -= cut;
        skills.anticipation -= cut;
    }
    skills
}

/// Pace of play `ω` (spec 01 §5.3): the per-match draw's CV before and from revision 2.
/// Halving it took the league's goals variance/mean from 1.20 to 1.06 (PL 0.89) and the
/// home-away goals correlation from +0.01 to -0.04 (PL -0.09); team shot P10/P90 barely
/// moved.
const TEMPO_CV: [f64; 2] = [0.158, 0.08];

pub fn simulate(input: &MatchInput, values: &ValueTable) -> MatchOutput {
    simulate_under(input, values, RULES)
}

/// Play a match under an earlier rules revision (replays of saved matches).
pub(crate) fn simulate_under(input: &MatchInput, values: &ValueTable, rules: u8) -> MatchOutput {
    let mut sim = Sim::new(input, values, rules);
    sim.run();
    sim.finish()
}

/// A percentage as a probability.
fn share(percent: u8) -> f64 {
    f64::from(percent) / 100.0
}

/// Reference open-play foot shot quality from a point (own frame), no defenders.
fn ref_xg(at: Pt) -> f64 {
    sigmoid(-4.147 - 0.01463 * at.goal_dist() + 4.552 * at.goal_angle().min(0.9))
}

impl Block {
    /// Outfielders goal-side of depth `x` in the attacking side's frame.
    fn goal_side(&self, x: f64) -> u8 {
        self.out_own_x.iter().map(|&k| u64::from((k > x) & (k < OFF_PITCH))).sum::<u64>() as u8
    }

    /// Bodies in the lane from `ball` to `to`, and the lanes within about 12 m of `to`, as
    /// a mask: visiting only its bits costs one unpredictable branch, not one a lane.
    fn lane(&self, ball: Pt, to: Pt) -> (u32, u32) {
        let (dx, dy) = (to.x - ball.x, to.y - ball.y);
        let len2 = dx * dx + dy * dy;
        let mut apart = 0_u64;
        let (mut cover, mut close) = (0_u64, 0_u64);
        for i in 0..LANES {
            let (x, y) = (self.x[i], self.y[i]);
            let t = (((x - ball.x) * dx + (y - ball.y) * dy) / len2).max(0.0).min(1.0);
            let inside = (t > 0.12) & (t < 0.92);
            let q = Pt::new(x - (ball.x + dx * t), y - (ball.y + dy * t));
            let (hit, unsure) = below(q.x * q.x + q.y * q.y, 9.0);
            cover += u64::from(inside & hit);
            close += u64::from(inside & unsure);
            let (ex, ey) = (x - to.x, y - to.y);
            apart |= u64::from(!(ex * ex + ey * ey > 144.0 * FURTHER)) << i;
        }
        if close > 0 {
            cover = (0..self.n)
                .filter(|&i| {
                    let q = Pt::new(self.x[i], self.y[i]);
                    let t = q.seg_t(ball, to);
                    t > 0.12 && t < 0.92 && q.dist(ball.lerp(to, t)) < 3.0
                })
                .count() as u64;
        }
        (cover as u32, apart as u32)
    }

    /// `Sim::press_logit` for a man who is not engaging the ball.
    fn press_logit(&self, i: usize, d: f64) -> f64 {
        let [pressing, aggression, work, tired] = self.press[i];
        1.6 - 0.5 * d + pressing + aggression + work - tired
    }

    /// The chance nobody presses, from each man's logit.
    fn unpressed(close: &mut [f64]) -> f64 {
        fmath::sigmoid_all(close);
        close.iter().fold(1.0, |none, c| none * (1.0 - c))
    }

    /// The pressure level those logits make. The level rises at intensities of 0.30 and
    /// 0.62, and the intensity lies between the largest sigmoid and `n` of them, so the
    /// largest logit often settles it without an exponential.
    #[inline(always)]
    fn level(close: &mut [f64]) -> u8 {
        let n = close.len();
        if n == 0 {
            return 0;
        }
        let max = close.iter().copied().fold(f64::MIN, f64::max);
        if max > LEVEL_2 {
            2
        } else if max < NO_LEVEL_1[n - 1] {
            0
        } else if max > LEVEL_1 && max < NO_LEVEL_2[n - 1] {
            1
        } else {
            Sim::pressure_level(1.0 - Self::unpressed(close))
        }
    }

    /// The pressure level at `at`, and how many are within 4 m of it.
    fn pressure(&self, at: Pt) -> (u8, u32) {
        let (mut near, mut close) = (0, [0.0; LANES]);
        let mut contested = 0;
        let mut left = 0_u64;
        for i in 0..LANES {
            let (dx, dy) = (self.x[i] - at.x, self.y[i] - at.y);
            let far = (dx * dx + dy * dy > 144.0 * FURTHER) | (dx.abs() > 12.0) | (dy.abs() > 12.0);
            left |= u64::from(!far) << i;
        }
        while left != 0 {
            let i = left.trailing_zeros() as usize;
            left &= left - 1;
            let (dx, dy) = (self.x[i] - at.x, self.y[i] - at.y);
            let d2 = dx * dx + dy * dy;
            contested += u32::from(Pt::new(self.x[i], self.y[i]).within(at, 4.0));
            let d = d2.sqrt();
            if d > 12.0 {
                continue;
            }
            close[near] = self.press_logit(i, d);
            near += 1;
        }
        (Self::level(&mut close[..near]), contested)
    }

    /// Whether an outfielder near the path or the landing spot turns a carry from `ball`
    /// to `at` (`own` to `tgt` in the attacking side's frame) into a take-on.
    fn blocks(&self, ball: Pt, at: Pt, own: Pt, tgt: Pt, leaves_behind: bool) -> bool {
        let (dx, dy) = (at.x - ball.x, at.y - ball.y);
        let len2 = dx * dx + dy * dy;
        let (run, drift) = (tgt.x - own.x, tgt.y - own.y);
        let beaten = if leaves_behind { own.x - BEATEN_BY } else { -OFF_PITCH };
        let (mut hits, mut close) = (0_u64, 0_u64);
        for i in 0..LANES {
            let (rx, ry) = (self.out_own_x[i], self.out_own_y[i]);
            // Passing a defender who is laterally close is a take-on.
            let f = ((rx - own.x) / run).max(0.0).min(1.0);
            let passes =
                (rx > own.x) & (rx < tgt.x + 3.0) & ((ry - (own.y + f * drift)).abs() < 7.0);
            // A man the carrier has left behind (rules 9) does not block the path.
            let behind = rx < beaten;
            let (x, y) = (self.out_x[i], self.out_y[i]);
            let t = (((x - ball.x) * dx + (y - ball.y) * dy) / len2).max(0.0).min(1.0);
            let (px, py) = (x - (ball.x + t * dx), y - (ball.y + t * dy));
            let (path, path_unsure) = below(px * px + py * py, 16.0);
            let (qx, qy) = (x - at.x, y - at.y);
            let (land, land_unsure) = below(qx * qx + qy * qy, 5.5 * 5.5);
            hits += u64::from(passes | (!behind & path) | land);
            close += u64::from((!behind & path_unsure) | land_unsure);
        }
        hits > 0
            || close > 0
                && (0..self.n).filter(|&i| !self.keeper[i]).any(|i| {
                    let q = Pt::new(self.x[i], self.y[i]);
                    !(self.own[i].x < beaten) && q.seg_dist(ball, at) < 4.0 || q.dist(at) < 5.5
                })
    }

    /// Whether a defender can get to the landing spot `at`, or to `mid` halfway, before a
    /// carry that takes `t` seconds does: 0.3 s to react, then his run to within 1.8 m.
    fn reaches(&self, at: Pt, mid: Pt, t: f64, keeper: bool) -> bool {
        let (xs, ys) = if keeper { (&self.x, &self.y) } else { (&self.out_x, &self.out_y) };
        let (whole, half) = (t - 0.3, 0.5 * t - 0.3);
        let mut hits = 0_u64;
        let mut close = u64::from(whole.abs() < 1e-6 || half.abs() < 1e-6);
        for i in 0..LANES {
            let v = self.close[i];
            for (to, time) in [(at, whole), (mid, half)] {
                let reach = if time > 0.0 { 1.8 + time * v } else { 0.0 };
                let (dx, dy) = (xs[i] - to.x, ys[i] - to.y);
                let (hit, unsure) = below(dx * dx + dy * dy, reach * reach);
                hits += u64::from(hit);
                close += u64::from(unsure);
            }
        }
        if close > 0 {
            return (0..self.n).filter(|&i| keeper || !self.keeper[i]).any(|i| {
                let q = Pt::new(self.x[i], self.y[i]);
                let land = 0.3 + (q.dist(at) - 1.8).max(0.0) / self.close[i];
                let halfway = 0.3 + (q.dist(mid) - 1.8).max(0.0) / self.close[i];
                land < t || halfway < 0.5 * t
            });
        }
        hits > 0
    }
}

impl<'a> Sim<'a> {
    fn new(input: &'a MatchInput, values: &'a ValueTable, rules: u8) -> Self {
        let rng = WorldRng::new(input.seed);
        let mut skills = [Skills::default(); N];
        let mut ids = [PersonId(0); N];
        let mut left = [false; N];
        let plans = [input.teams[0].plan, input.teams[1].plan];
        let mut slots = [plans[0].slots_under(rules)[0]; N];
        for side in 0..2 {
            let defs = plans[side].slots_under(rules);
            let wanted = plans[side].formation.positions();
            for k in 0..11 {
                skills[side * 11 + k] = placed(&input.teams[side].players[k], wanted[k], rules);
                ids[side * 11 + k] = input.teams[side].players[k].id;
                left[side * 11 + k] = input.teams[side].players[k].left_footed;
                slots[side * 11 + k] = defs[k];
            }
        }
        let live = Live {
            pos: Pt::default(),
            energy: 1.0,
            on: true,
            yellow: 0,
            run: None,
            press_until: 0.0,
            marks: None,
            tight: 0.8,
            lost_until: 0.0,
            stepped_until: 0.0,
            back_to_goal: false,
            facing_back: false,
        };
        let tempo_stream = rng.stream(SUB_MATCH_V2, input.fixture, 0, DK_TEMPO);
        let z = crate::engine::standard_normal(tempo_stream.draw(0), tempo_stream.draw(1));
        let mut sim = Self {
            environment: Environment::for_match(input, rules).at_venue(input),
            input,
            rules,
            flank_defence: rules >= 1,
            rng,
            centre_xg: std::array::from_fn(|c| {
                let cell = Cell(c as u8);
                ref_xg(Pt::grid(f64::from(cell.band()), f64::from(cell.lane())))
            }),
            debug_seq: std::env::var("TOUCHLINE_V2_DEBUG").ok().and_then(|v| v.parse().ok()),
            values,
            skills,
            ids,
            left,
            slots,
            plans,
            base: plans,
            stance: [Stance::default(); 2],
            trigger_at: f64::MIN,
            lost: [0.0; 4],
            added: [None; 4],
            p: [live; N],
            t: 0.0,
            in_play: 0.0,
            half: 1,
            seq: 0,
            chain: 0,
            score: [0; 2],
            poss: 0,
            carrier: 9,
            ball: Pt::new(LENGTH / 2.0, WIDTH / 2.0),
            restart: Some(Restart::KickOff(0)),
            trans_until: [0.0; 2],
            set_piece_until: 0.0,
            recover_until: [0.0; 2],
            exposed: [0; 2],
            staged_until: 0.0,
            guards: 0,
            guards_until: 0.0,
            full_end: FULL_S,
            second_half_at: HALF_S,
            extra_at: [f64::INFINITY; 2],
            score_90: None,
            shootout: None,
            applied: vec![false; input.commands.len()],
            subs: [0; 2],
            windows: [0; 2],
            bench_used: [0; 2],
            trans_start: [0.0; 2],
            // Pace-of-play draw, normal approximation of a gamma with mean 1.
            tempo: (1.0 + TEMPO_CV[usize::from(rules >= 2)] * z).clamp(0.6, 1.4),
            last_back_pass: false,
            assist: Assist::default(),
            stats: [TeamStats::default(); 2],
            events: Vec::with_capacity(2_400),
            options: Vec::new(),
            frames: Vec::new(),
            decisions: Vec::with_capacity(1_600),
            situations: Vec::new(),
            outlets: [None; 2],
            outlets_until: 0.0,
            goals: Vec::new(),
            entered_box: false,
            team: [Few::default(); 2],
            traits: [Trait {
                pace: 0.0,
                load: 0.0,
                drain: 0.0,
                pay: 0.0,
                aggression: 0.0,
                work_rate: 0.0,
                close: 0.0,
                tau: 0.0,
                composure: 0.0,
                sigma: 0.0,
                sees: [[0.0; 10]; 3],
            }; N],
            cands: Vec::with_capacity(OPTIONS),
        };
        sim.count_teams();
        sim.refresh_traits(0..N);
        for side in 0..2 {
            for k in 0..11 {
                sim.p[side * 11 + k].energy = input.teams[side].players[k].energy.clamp(0.2, 1.0);
            }
        }
        sim.reset_shape();
        sim
    }

    // ---------- helpers ----------

    fn stream(&self, kind: u16) -> Stream {
        self.rng.stream(SUB_MATCH_V2, self.input.fixture, u64::from(self.seq), kind)
    }

    fn side(i: usize) -> usize {
        i / 11
    }

    fn mates(&self, side: usize) -> impl Iterator<Item = usize> + '_ {
        self.team[side].iter().copied()
    }

    fn few(&self, side: usize) -> Few {
        self.team[side]
    }

    /// Lay out `team` again after a man has left the pitch.
    fn count_teams(&mut self) {
        for side in 0..2 {
            self.team[side] = Few::default();
            for i in (side * 11..side * 11 + 11).filter(|&i| self.p[i].on) {
                self.team[side].push(i);
            }
        }
    }

    /// The two of `side`'s players nearest to `at` (ties by index) among those `keep` takes.
    fn nearest_two(&self, side: usize, at: Pt, keep: impl Fn(usize) -> bool) -> Few {
        let mut best = Few::default();
        for k in self.mates(side).filter(|&k| keep(k)) {
            let pos = self.p[k].pos;
            best.insert_by(k, |other| at.nearer(pos, self.p[other].pos).is_lt());
            best.n = best.n.min(2);
        }
        best
    }

    /// The defender who steps out to the ball in settled defence (zonal "engage").
    fn engager(&self, side: usize) -> Option<usize> {
        self.engagers(side)[0]
    }

    /// The defender who steps out to the ball and the one who covers behind him
    /// (spec 01 §5.10: press, then cover). A defender already bypassed cannot engage.
    fn engagers(&self, side: usize) -> [Option<usize>; 2] {
        // Engagement starts at the plan's pressing line and within its radius (spec 03 T13):
        // a mid-block steps out from about 67 m, a high press from 82 m.
        let press = self.plans[side].press;
        if side == self.poss || self.restart.is_some() || self.ball.frame(side).x > 50.0 + 35.0 * press
        {
            return [None, None];
        }
        let ball = self.ball.frame(side).x;
        // A deep block engages hard inside its own zone: its cover is close behind.
        let deep = (-self.plans[side].line).max(0.0);
        let radius = 8.0 + 10.0 * press + 5.0 * deep;
        // The two nearest eligible defenders (ties by index), without allocating.
        let mut best: [Option<(f64, usize)>; 2] = [None, None];
        for k in self.mates(side) {
            if self.role(k) == Role::Keeper || self.own(k).x >= ball + 1.0 {
                continue;
            }
            if !self.p[k].pos.within(self.ball, radius) {
                continue;
            }
            let d = self.p[k].pos.dist(self.ball);
            if best[0].is_none_or(|(b, _)| d < b) {
                best[1] = best[0];
                best[0] = Some((d, k));
            } else if best[1].is_none_or(|(b, _)| d < b) {
                best[1] = Some((d, k));
            }
        }
        let cover = best[1].filter(|&(d, _)| d < 22.0).map(|(_, k)| k);
        [best[0].map(|(_, k)| k), cover]
    }

    /// In a wide attack the winger supports the defender on the ball. If the winger
    /// gets there first, the full-back covers instead.
    fn wide_cover_player(&self, side: usize, engager: usize, ball: Pt) -> Option<usize> {
        let flank = if ball.y < 18.0 {
            tactics::Side::Left
        } else if ball.y > WIDTH - 18.0 {
            tactics::Side::Right
        } else {
            return None;
        };
        if ball.x > 52.5 {
            return None;
        }
        let winger = self.mates(side).find(|&i| {
            self.slots[i].side == flank
                && self.role(i) == Role::Winger
                && self.own(i).x <= ball.x + 10.0
                && self.own(i).within(ball, 20.0)
        })?;
        if winger == engager {
            self.mates(side).find(|&i| {
                self.slots[i].side == flank
                    && self.role(i) == Role::FullBack
                    && self.own(i).within(ball, 20.0)
            })
        } else {
            Some(winger)
        }
    }

    fn wide_cover(&self, side: usize, engager: usize) -> Option<(usize, Pt)> {
        let ball = self.ball.frame(side);
        let cover = self.wide_cover_player(side, engager, ball)?;
        let goal = Pt::new(0.0, WIDTH / 2.0);
        let outlet = self.mates(self.poss).filter(|&j| j != self.carrier)
            .map(|j| self.own_of(j, side))
            .filter(|&at| at.x < ball.x + 4.0 && (at.y - ball.y).abs() < 14.0)
            .map(|at| (at.dist(ball), at))
            .filter(|(distance, _)| *distance < 15.0)
            .min_by(|(a, _), (b, _)| a.total_cmp(b));
        let aim = outlet.map_or_else(
            || ball.toward(goal, 4.0),
            |(_, at)| at.toward(goal, 2.0),
        );
        Some((cover, aim.frame(side)))
    }

    /// In the box, or running into it for a delivery.
    fn attacks_box(&self, j: usize) -> bool {
        let in_box = |q: Pt| q.x >= 88.5 && (q.y - 34.0).abs() < 20.0;
        let side = Self::side(j);
        in_box(self.own(j))
            || self.p[j].run.is_some_and(|r| r.box_run && r.until > self.t && in_box(r.to.frame(side)))
    }

    fn keeper(&self, side: usize) -> Option<usize> {
        (side * 11..side * 11 + 11).find(|&i| self.p[i].on && self.slots[i].role == Role::Keeper)
    }

    /// The match's tempo draw times the side's T2 action time: how long an on-ball
    /// action takes, per second of its nominal duration.
    fn pace(&self, side: usize) -> f64 {
        self.tempo * self.plans[side].instructions.action_time()
    }

    /// The slot's energy load: its family's, scaled by its role and duty (spec 03 `Load`)
    /// and by the side's tempo (T2).
    fn load(&self, i: usize) -> f64 {
        self.role(i).load() * self.slots[i].tune.load
            * self.plans[Self::side(i)].instructions.load()
    }

    fn role(&self, i: usize) -> Role {
        self.slots[i].role
    }

    fn own(&self, i: usize) -> Pt {
        self.p[i].pos.frame(Self::side(i))
    }

    /// A high-intensity effort (spec 01 §5.12 `hi_load`): a press, a run or a recovery
    /// sprint. Fitter players pay less, demanding roles more (spec 03 `Load`).
    fn effort(&mut self, i: usize, cost: f64) {
        let pay = cost * self.traits[i].pay * self.traits[i].load;
        self.p[i].energy = (self.p[i].energy - pay).max(0.2);
    }

    fn fatigue(&self, i: usize) -> f64 {
        let x = 1.0 - self.p[i].energy;
        x * x.sqrt()
    }

    fn home_edge(&self, side: usize) -> f64 {
        if side == 0 { self.environment.home } else { -self.environment.home }
    }

    fn refresh_traits(&mut self, who: std::ops::Range<usize>) {
        for i in who {
            let s = &self.skills[i];
            let quick = 0.88 + 0.12 * s.pace.clamp(-2.0, 2.0);
            self.traits[i] = Trait {
                pace: quick,
                load: self.load(i),
                drain: 1.15 - 0.15 * s.stamina,
                pay: 1.15 - 0.3 * s.stamina,
                aggression: 0.15 * s.aggression,
                work_rate: 0.15 * s.work_rate,
                close: 6.4 * quick,
                tau: TAU0 * fmath::exp(-0.35 * s.decisions),
                composure: sigmoid(s.composure),
                sigma: 0.35 * fmath::exp(-0.4 * s.vision - 0.2 * s.decisions),
                sees: std::array::from_fn(|pressure| {
                    std::array::from_fn(|cells| {
                        sigmoid(2.2 + 0.6 * s.vision - 0.45 * pressure as f64 - 0.3 * cells as f64)
                    })
                }),
            };
        }
    }

    fn reset_shape(&mut self) {
        let centre = Pt::new(LENGTH / 2.0, WIDTH / 2.0);
        for i in 0..N {
            let side = Self::side(i);
            let own = tactics::target(&self.slots[i], &self.plans[side], Phase::Defence, centre);
            self.p[i].pos = Pt::new(own.x.min(LENGTH / 2.0 - 1.0), own.y).frame(side);
            self.p[i].run = None;
            self.p[i].press_until = 0.0;
            self.p[i].marks = None;
        }
        self.restage();
    }

    /// Players were just put into a restart's set-up. The stoppage before it was recorded
    /// as one frame at this instant: show the set-up there instead, so the viewer walks
    /// them into place over the dead time rather than jumping (spec 11 V-TELEPORT).
    /// Recording draws nothing, so the match is the same either way.
    fn restage(&mut self) {
        if !self.input.record_positions {
            return;
        }
        if self.frames.last().is_some_and(|last| last.t == self.t as f32) {
            self.frames.pop();
        }
        self.frame();
    }

    fn emit(&mut self, mut e: Event) {
        e.seq = self.seq;
        e.t = self.t as f32;
        e.chain = self.chain;
        self.events.push(e);
    }

    fn event(&self, kind: EventKind, actor: usize, outcome: Outcome) -> Event {
        let side = Self::side(actor);
        let cell = self.ball.frame(side).cell();
        Event {
            seq: self.seq,
            t: self.t as f32,
            chain: self.chain,
            team: side as u8,
            kind,
            actor: actor as u8,
            target: None,
            from: cell,
            to: cell,
            at: (self.ball.x as f32, self.ball.y as f32),
            outcome,
            p_ref: 1.0,
            xg: 0.0,
            v_pre: 0.0,
            v_post: 0.0,
            flags: 0,
            pressure: 0,
            ahead: 0,
        }
    }

    // ---------- value ----------

    /// Opponent outfielders goal-side of `at` in `side`'s frame.
    fn ahead(&self, side: usize, at: Pt) -> u8 {
        let x = at.frame(side).x;
        self.mates(1 - side)
            .filter(|&k| self.role(k) != Role::Keeper && self.own_of(k, side).x > x)
            .count() as u8
    }

    /// Player `k`'s position in `side`'s frame.
    fn own_of(&self, k: usize, side: usize) -> Pt {
        self.p[k].pos.frame(side)
    }

    /// Whether `k`'s sprint at the ball tells on the man who has it. From a side whose
    /// outlets are ready (rules 19) it does not: he knows where the ball is going before he
    /// wins it, and lets it go first time.
    fn pressing(&self, k: usize) -> bool {
        self.p[k].press_until > self.t && self.t >= self.outlets_until
    }

    /// One defender's contribution to pressure at distance `d` (spec 01 §5.5).
    fn press_logit(&self, k: usize, d: f64, engaging: bool) -> f64 {
        let s = &self.traits[k];
        let pressing = self.pressing(k);
        1.6 - 0.5 * d
            + if pressing { 1.0 } else if engaging { 0.5 } else { 0.0 }
            + s.aggression
            + s.work_rate
            - 1.4 * self.fatigue(k)
    }

    fn pressure_level(intensity: f64) -> u8 {
        if intensity < 0.30 {
            0
        } else if intensity < 0.62 {
            1
        } else {
            2
        }
    }

    /// Each logit of the pressure on `side` at `at`, and how many there are.
    fn pressers(&self, side: usize, at: Pt, carrier: Option<usize>) -> ([f64; LANES], usize) {
        let (mut logits, mut near) = ([0.0; LANES], 0);
        let engager = if carrier.is_some() { self.engager(1 - side) } else { None };
        for k in self.mates(1 - side) {
            let (dx, dy) = (self.p[k].pos.x - at.x, self.p[k].pos.y - at.y);
            if dx.abs() > 12.0 || dy.abs() > 12.0 {
                continue;
            }
            let d = (dx * dx + dy * dy).sqrt();
            if d > 12.0 {
                continue;
            }
            logits[near] = self.press_logit(k, d, engager == Some(k));
            near += 1;
        }
        (logits, near)
    }

    fn pressure_at(&self, side: usize, at: Pt, carrier: Option<usize>) -> (f64, u8) {
        let (mut logits, near) = self.pressers(side, at, carrier);
        let intensity = 1.0 - Block::unpressed(&mut logits[..near]);
        (intensity, Self::pressure_level(intensity))
    }

    fn v_open(&self, side: usize, at: Pt, transition: bool, pressure: u8) -> f64 {
        self.v_open_ahead(side, at, transition, pressure, self.ahead(side, at))
    }

    fn v_open_ahead(&self, side: usize, at: Pt, transition: bool, pressure: u8, ahead: u8) -> f64 {
        self.v_own(at.frame(side), transition, pressure, ahead)
    }

    /// The same for a point already in the side's own frame.
    fn v_own(&self, own: Pt, transition: bool, pressure: u8, ahead: u8) -> f64 {
        let cell = own.cell();
        let v = self.values.get(value::open_index(cell, transition, pressure, ahead));
        if cell.band() >= 4 && v > 0.0 { v * self.local_xg(own, cell) } else { v }
    }

    /// A cell is 17.5 m deep: in the final third the value inside it follows the local
    /// shot quality, so a ball at 16 m is not worth the same as one at 8 m.
    fn local_xg(&self, own: Pt, cell: Cell) -> f64 {
        (ref_xg(own) / self.centre_xg[cell.0 as usize]).clamp(0.35, 2.5)
    }

    fn in_transition(&self, side: usize) -> bool {
        self.t < self.trans_until[side]
    }

    fn record_decision(&mut self, side: usize, index: usize) {
        self.decisions.push((side, index as u32, self.in_play));
    }

    // ---------- clock and movement ----------

    fn tick(&mut self, dt: f64, in_play: bool) {
        let dt = dt.max(0.05);
        if in_play {
            self.in_play += dt;
            self.stats[self.poss].possession_s += dt;
        }
        self.t += dt;
        self.move_players(dt);
        let relax = fmath::exp(-dt / 2.5);
        let caps = [0, 1].map(|side: usize| self.plans[side].instructions.tight_cap());
        for i in 0..N {
            if !self.p[i].on {
                continue;
            }
            let drain = 0.0010 / 60.0 * dt * self.traits[i].drain * self.traits[i].load;
            self.p[i].energy = (self.p[i].energy - drain).max(0.2);
            if let Some(run) = self.p[i].run
                && run.until <= self.t
            {
                self.p[i].run = None;
            }
            let tight = self.p[i].tight;
            let cap = caps[Self::side(i)];
            self.p[i].tight = (1.0 - (1.0 - tight) * relax).min(cap);
        }
        if self.input.record_positions {
            self.frame();
        }
    }

    fn frame(&mut self) {
        let carrier = if self.restart.is_none() { Some(self.carrier as u8) } else { None };
        self.frames.push(Frame {
            seq: self.seq,
            t: self.t as f32,
            ball: (self.ball.x as f32, self.ball.y as f32),
            carrier,
            players: self
                .p
                .iter()
                .map(|l| if l.on { (l.pos.x as f32, l.pos.y as f32) } else { (-1.0, -1.0) })
                .collect(),
            energy: self.p.iter().map(|l| (l.energy * 100.0).round() as u8).collect(),
        });
    }

    /// Per-tick team context shared by every player's target.
    fn shape_ctx(&self) -> ShapeCtx {
        let engage = [self.engagers(0), self.engagers(1)];
        let def = 1 - self.poss;
        let wide_cover = if self.flank_defence {
            engage[def][0].and_then(|engager| self.wide_cover(def, engager))
        } else {
            None
        };
        let shape = [0, 1].map(|side| {
            let phase = match (side == self.poss, self.in_transition(side)) {
                (true, true) => Phase::AttTransition,
                (true, false) => Phase::Possession,
                (false, _) => Phase::Defence,
            };
            ShapeFrame::new(&self.plans[side], phase, self.ball.frame(side), self.rules)
        });
        ShapeCtx {
            shape,
            engage,
            offside: self.offside_line(self.poss),
            wide_cover,
        }
    }

    /// A defender's zone in his own frame: the slot's shape target with recovery depth, the
    /// keeper's sweeping spot and the block's answer to the attack's width (T3).
    /// `shape` is his side's `Phase::Defence` frame for the ball where it is now.
    fn zone(&self, i: usize, shape: &ShapeFrame) -> Pt {
        let side = Self::side(i);
        let slot = &self.slots[i];
        // Rules 11: the block slides toward the ball as a unit (spec 01 §5.10).
        let mut own = shape.target(slot);
        // Recovery depth (rules 8): while the opponent breaks, a role recovers deeper or
        // stays further upfield than the slot default would.
        if self.rules >= 8 && slot.tune.depth != 0.0 && self.in_transition(self.poss) {
            let x = (own.x - BAND_M * slot.tune.depth).clamp(3.0, LENGTH - 3.0);
            own = Pt::new(x, own.y);
        }
        // Rules 10: the keeper sweeps behind his back line (spec 01 §5.10
        // `gk_sweeping`). He stands `SWEEP_GAP` behind the deepest outfielder and at
        // most `SWEEP_MAX` off his line, so a high line has someone behind it.
        if self.rules >= 10 && slot.role == Role::Keeper {
            let deepest = self
                .mates(side)
                .filter(|&k| self.role(k) != Role::Keeper)
                .map(|k| self.own(k).x)
                .fold(LENGTH, f64::min);
            own = Pt::new((deepest - SWEEP_GAP).clamp(3.0, SWEEP_MAX), own.y);
        }
        // T3: the block's width answers the attack's (a narrow attack lets it compact,
        // a wide one stretches it a little).
        let attack = self.plans[self.poss].instructions;
        if attack.width != 0 {
            let y = WIDTH / 2.0 + (own.y - WIDTH / 2.0) * attack.block_width();
            own = Pt::new(own.x, y);
        }
        own
    }

    fn target_of(&self, i: usize, ctx: &ShapeCtx) -> (Pt, f64) {
        let side = Self::side(i);
        let plan = &self.plans[side];
        let slot = &self.slots[i];
        let ball_own = self.ball.frame(side);
        let pace = self.traits[i].pace;
        let legs = 0.75 + 0.25 * self.p[i].energy;
        if side == self.poss {
            if let Some(run) = self.p[i].run {
                return (run.to, 7.4 * pace * legs);
            }
            let mut own = tactics::in_possession_at(&ctx.shape[side], i % 11, slot, plan);
            // Posture rest defence (spec 03 §5.10 `rest_n`): a chasing side sends its
            // full-backs on; a protecting side keeps them and the holder back.
            let rest = match (self.stance[side].posture, slot.role) {
                (Posture::Chase, Role::FullBack) if ball_own.x >= 45.0 => 4.0,
                (Posture::Protect, Role::FullBack | Role::Holder) => -2.0,
                _ => 0.0,
            };
            if rest != 0.0 {
                own = Pt::new((own.x + rest).max(3.0), own.y);
            }
            // Off-ball attackers hold an onside position until they make a run.
            let line = ctx.offside.max(ball_own.x);
            if own.x > line - 0.5 {
                own = Pt::new(line - 0.5, own.y);
            }
            (own.frame(side), 4.6 * legs)
        } else {
            // T20: stepping up for a trap that failed, the wrong way for a moment.
            if self.p[i].stepped_until > self.t {
                let own = self.own(i);
                return (Pt::new((own.x + 3.0).min(LENGTH - 3.0), own.y).frame(side), 4.0);
            }
            if self.p[i].press_until > self.t {
                let goal_side = self.ball.frame(side).lerp(Pt::new(0.0, WIDTH / 2.0), 0.02);
                return (goal_side.frame(side), 7.0 * pace * legs);
            }
            let [engage, cover] = ctx.engage[side];
            if engage == Some(i) {
                let goal_side = self.ball.frame(side).toward(Pt::new(0.0, WIDTH / 2.0), 1.5);
                return (goal_side.frame(side), (4.6 + 2.0 * plan.press) * pace * legs);
            }
            if let Some((cover, target)) = ctx.wide_cover
                && cover == i
            {
                return (target, 6.0 * pace * legs);
            }
            if ctx.wide_cover.is_none() && cover == Some(i) {
                let behind = self.ball.frame(side).toward(Pt::new(0.0, WIDTH / 2.0), 7.0);
                return (behind.frame(side), 6.0 * pace * legs);
            }
            let recovering = self.t < self.recover_until[side];
            let own = self.zone(i, &ctx.shape[side]);
            let mut aim = own;
            if let Some(j) = self.p[i].marks {
                let j = j as usize;
                // Goal-side of the man, pulled from the zonal point (man_orient 0.15).
                let man = self.own_of(j, side).lerp(Pt::new(0.0, WIDTH / 2.0), 0.04);
                let w = if self.p[j].run.is_some() { 0.75 } else { 0.55 };
                // T17: zonal holds the zone, man-oriented stays with the man.
                let w = (w + plan.instructions.follow_shift(man.x)).clamp(0.2, 0.95);
                // Runner tracking share (rules 8): a role that tracks runners more than the
                // slot default stays closer to his man, one that tracks less holds his zone.
                let w = if self.rules >= 8 && slot.tune.track != 0.0 {
                    (w + TRACK_W * slot.tune.track).clamp(0.2, 0.95)
                } else {
                    w
                };
                // Rules 11, ball side first (spec 01 §5.10): far across from the ball, a
                // zonal or mixed marker holds his slid zone and lets the man go until the
                // ball comes; a runner is still tracked.
                let w = if self.rules >= 11
                    && plan.instructions.marking <= 0
                    && self.p[j].run.is_none()
                {
                    let across = (man.y - ball_own.y).abs();
                    w * (1.0 - ((across - FAR_FROM) / FAR_FADE).clamp(0.0, 1.0))
                } else {
                    w
                };
                let follow = own.lerp(man, w);
                // Line discipline: the back four shift across and drop with a runner but
                // never step past their line to follow a man; midfielders track a little.
                // Forwards track only part of the way: a winger follows an overlapping
                // full-back about 7 m below his block position and stays there as the outlet.
                let x = match slot.role {
                    // A centre-back steps out to a striker who comes short in front of
                    // the line (up to 6 m) and stays on his back; his partner holds.
                    Role::CentreBack if self.role(j) == Role::Striker => {
                        let step = plan.instructions.step_out();
                        own.x.min(man.x).max((man.x - 1.2).min(own.x + step))
                    }
                    Role::CentreBack | Role::FullBack => own.x.min(man.x),
                    Role::Winger | Role::InsideForward | Role::Striker => {
                        follow.x.clamp(own.x - 7.0, own.x + 6.0)
                    }
                    _ => follow.x.min(own.x + 6.0),
                };
                aim = Pt::new(x, follow.y);
            }
            // Caught upfield of the ball: sprint back, faster for high recovery roles,
            // after a reaction delay just after losing the ball (spec 01 transition).
            let beyond = self.own(i).x > ball_own.x + 2.0;
            let speed = if recovering || beyond {
                7.4 * pace * legs * (0.6 + 0.4 * slot.recovery)
            } else {
                5.4 * pace * legs
            };
            let reacting = self.t - self.trans_start[self.poss] < 1.2;
            let speed = if reacting && beyond { 0.45 * speed } else { speed };
            // Rules 9: a marker whose man runs in behind turns and sprints with him after a
            // short lag, so pace, not a jog, settles the race.
            let chasing = self.rules >= 9
                && self.p[i].marks.is_some_and(|j| {
                    self.p[j as usize].run.is_some_and(|r| {
                        !r.box_run && !r.overlap && self.t - r.start >= TURN_LAG
                    })
                });
            let speed = if chasing { speed.max(7.4 * pace * legs) } else { speed };
            (aim.frame(side), speed)
        }
    }

    fn move_players(&mut self, dt: f64) {
        if self.t <= self.staged_until {
            return;
        }
        let ctx = self.shape_ctx();
        let targets: [(Pt, f64); N] = std::array::from_fn(|i| self.target_of(i, &ctx));
        for i in 0..N {
            if !self.p[i].on {
                continue;
            }
            if i == self.carrier && self.restart.is_none() {
                self.p[i].pos = self.ball;
                continue;
            }
            let (to, speed) = targets[i];
            self.p[i].pos = self.p[i].pos.toward(to.clamp_pitch(), speed * dt);
        }
    }

    /// A second defender can cut the delivery lane. The engager already affects the
    /// cross through ordinary carrier pressure (spec 01 §5.11).
    fn cross_screen(&self, side: usize, from: Pt, cover: usize) -> Option<(u8, f64)> {
        let target = Pt::new(97.0, WIDTH / 2.0).frame(side);
        let end = from.toward(target, 7.0);
        let at = self.p[cover].pos;
        let depth = at.seg_t(from, end);
        if depth <= 0.0 || depth >= 1.0 {
            return None;
        }
        let clearance = at.dist(from.lerp(end, depth));
        let chance = 0.48 * (1.0 - clearance / 3.2).max(0.0);
        (chance > 0.0).then_some((cover as u8, chance))
    }

    // ---------- assignments ----------

    /// Greedy marking with hysteresis (spec 01 §5.10); a switch resets tightness and can
    /// lose the man (the single source of "unmarked" players).
    fn assign_marks(&mut self) {
        let def = 1 - self.poss;
        // Most dangerous first: closest to the defending goal (ties by index).
        let mut men = Few::default();
        let mut depth = [f64::MIN; LANES];
        for j in self.mates(self.poss) {
            depth[men.n] = self.own(j).x;
            men.k[men.n] = j;
            men.n += usize::from(j != self.carrier && self.role(j) != Role::Keeper);
        }
        // Each man's place is the number who come before him.
        let mut order = [0_usize; LANES];
        for (n, &j) in men.iter().enumerate() {
            let x = depth[n];
            let before: u64 = depth[..n].iter().map(|&d| u64::from(d >= x)).sum::<u64>()
                + depth[n + 1..men.n].iter().map(|&d| u64::from(d > x)).sum::<u64>();
            order[before as usize] = j;
        }
        let mut free = Few::default();
        for k in self.mates(def) {
            if self.role(k) != Role::Keeper && self.p[k].press_until <= self.t {
                free.push(k);
            }
        }
        // T17: zonal marking only takes a man in the marker's guard zone around his zonal
        // point; man-oriented marking reaches further and hands men on less readily.
        let orders = self.plans[def].instructions;
        let (range, keep_ratio, keep_margin) = orders.mark_hold();
        let zone = orders.guard_zone();
        let ball_own = self.ball.frame(def);
        let mut zonal = [Pt::new(0.0, 0.0); N];
        if zone.is_some() {
            let shape = ShapeFrame::new(&self.plans[def], Phase::Defence, ball_own, self.rules);
            for &k in free.iter() {
                zonal[k] = shape.target(&self.slots[k]);
            }
        }
        let in_zone =
            |k: usize, j: usize| zone.is_none_or(|r| zonal[k].dist(self.own_of(j, def)) <= r);
        // The free defenders by lane, in index order; a lane goes off the pitch once taken.
        let mut at = [Pt::new(OFF_PITCH, OFF_PITCH); LANES];
        for (lane, &k) in free.iter().enumerate() {
            at[lane] = self.p[k].pos;
        }
        // The lane of the first free man already on each attacker.
        let mut held = [LANES; N];
        for (lane, &k) in free.iter().enumerate().rev() {
            if let Some(j) = self.p[k].marks {
                held[j as usize] = lane;
            }
        }
        let mut taken = [None; N];
        for &j in &order[..men.n] {
            let man = self.p[j].pos;
            let mut apart = [0_u64; LANES];
            for (d2, at) in apart.iter_mut().zip(&at) {
                *d2 = at.dist2(man).to_bits();
            }
            if zone.is_some() {
                for (lane, &k) in free.iter().enumerate() {
                    if !in_zone(k, j) {
                        apart[lane] = f64::MAX.to_bits();
                    }
                }
            }
            // Squares are never negative, so their bits sort as they do.
            let least = f64::from_bits(apart.iter().fold(u64::MAX, |a, &b| a.min(b)));
            if least > OFF_PITCH {
                continue;
            }
            // The first of equals wins; near-equals go to the exact distances. Mostly one
            // lane is near the least, so take the lanes to weigh as a mask.
            let mut near = 0_u64;
            for (lane, &d2) in apart.iter().enumerate() {
                near |= u64::from(f64::from_bits(d2) <= least * FURTHER) << lane;
            }
            let mut best = near.trailing_zeros() as usize;
            near &= near - 1;
            while near != 0 {
                let lane = near.trailing_zeros() as usize;
                if man.nearer(at[lane], at[best]).is_lt() {
                    best = lane;
                }
                near &= near - 1;
            }
            // His first present marker who is still free and in reach of his zone.
            let mut current = None;
            if held[j] < LANES {
                current = (held[j]..free.n).find(|&lane| {
                    self.p[free.k[lane]].marks == Some(j as u8)
                        && f64::from_bits(apart[lane]) <= OFF_PITCH
                });
            }
            // His present marker keeps him unless another is clearly nearer (the ratio is
            // above one, so the nearest man always keeps his own).
            let pick = match current {
                Some(lane)
                    if lane == best
                        || at[lane].dist(man) <= keep_ratio * at[best].dist(man) + keep_margin =>
                {
                    lane
                }
                _ => best,
            };
            if !at[pick].within(man, range) && at[pick].dist(man) > range {
                continue;
            }
            taken[free.k[pick]] = Some(j as u8);
            at[pick] = Pt::new(OFF_PITCH, OFF_PITCH);
        }
        let stream = self.stream(DK_MARK_LOST);
        for k in def * 11..def * 11 + 11 {
            if !self.p[k].on {
                continue;
            }
            let new = taken[k];
            if new != self.p[k].marks {
                if let Some(j) = new {
                    let j = j as usize;
                    self.p[k].tight = 0.3;
                    let rho = 0.03 + 0.12 * 0.2 + 0.05 * self.fatigue(k);
                    // T17 zonal: a man handed on between zones is lost only if he is running
                    // through the seam.
                    let seam = zone.is_none() || self.p[j].run.is_some();
                    if stream.unit(k as u32) < rho && self.own(j).x > 52.0 && seam {
                        self.p[j].lost_until = self.t + 2.5;
                        let mut e = self.event(EventKind::MarkLost, k, Outcome::None);
                        e.target = Some(j as u8);
                        e.from = self.own_of(j, def).cell();
                        e.to = e.from;
                        self.emit(e);
                    }
                }
                self.p[k].marks = new;
            }
        }
    }

    fn offside_line(&self, side: usize) -> f64 {
        // Second-deepest opponent (the keeper usually being the deepest).
        let (mut first, mut second) = (f64::MIN, f64::MIN);
        let mut count = 0;
        for k in self.mates(1 - side) {
            let x = self.own_of(k, side).x;
            count += 1;
            if x > first {
                second = first;
                first = x;
            } else if x > second {
                second = x;
            }
        }
        let line = if count >= 2 { second } else { LENGTH };
        line.max(LENGTH / 2.0)
    }

    /// Rules 12: a run into the zone a dragged defender has left (spec 03 T17).
    fn third_man_runs(&mut self, side: usize, ball: Pt, line: f64) {
        let opp = 1 - side;
        let stream = self.stream(DK_RUN);
        let defenders = self.few(opp);
        let shape =
            ShapeFrame::new(&self.plans[opp], Phase::Defence, self.ball.frame(opp), self.rules);
        for (n, &k) in defenders.iter().enumerate() {
            let role = self.role(k);
            if !matches!(role, Role::CentreBack | Role::FullBack | Role::Holder) {
                continue;
            }
            let Some(m) = self.p[k].marks else { continue };
            let m = m as usize;
            // His zone, as he would hold it, in the attacking side's frame.
            let zone = self.zone(k, &shape).frame(opp).frame(side);
            let at = self.own_of(k, side);
            if at.within(zone, DRAG_MIN) || zone.x < ball.x - 5.0 {
                continue;
            }
            // Nobody else is in it.
            let covered = self
                .mates(opp)
                .filter(|&q| q != k && self.role(q) != Role::Keeper)
                .any(|q| self.own_of(q, side).within(zone, 6.0));
            if covered || stream.unit(80 + n as u32) >= THIRD_MAN {
                continue;
            }
            let runner = self
                .mates(side)
                .filter(|&j| {
                    j != self.carrier
                        && j != m
                        && self.p[j].run.is_none()
                        && self.p[j].energy > 0.3
                        && !matches!(
                            self.role(j),
                            Role::Keeper | Role::CentreBack | Role::Holder
                        )
                })
                .filter(|&j| {
                    let own = self.own(j);
                    own.within(zone, 20.0) && own.x < zone.x + 2.0
                })
                .min_by(|&a, &b| {
                    zone.nearer(self.own(a), self.own(b)).then(a.cmp(&b))
                });
            let Some(j) = runner else { continue };
            // He arrives in front of the line, so a ball to him is never offside.
            let to = Pt::new(zone.x.min(line - 0.5), zone.y);
            if to.within(self.own(j), 4.0) {
                continue;
            }
            let to = to.frame(side);
            let until = self.t + 3.0;
            let run =
                Run { to, start: self.t, until, overlap: false, box_run: false, onside: true };
            self.p[j].run = Some(run);
            self.effort(j, RUN_EFFORT);
        }
    }

    /// Runs in behind and overlaps, started at the carrier's decision.
    fn start_runs(&mut self) {
        let side = self.poss;
        let ball = self.ball.frame(side);
        let line = self.offside_line(side);
        let stream = self.stream(DK_RUN);
        // Counter runs: in attacking transition a wide forward attacks the channel behind
        // an opposing full-back caught upfield (the cost of an overlap).
        if self.in_transition(side) {
            let opp = 1 - side;
            let mates = self.few(side);
            for (n, &j) in mates.iter().enumerate() {
                if j == self.carrier
                    || self.p[j].run.is_some()
                    || !matches!(self.role(j), Role::Winger | Role::InsideForward | Role::Striker)
                {
                    continue;
                }
                let own = self.own(j);
                // Our left faces their right-back and vice versa (frames are mirrored).
                let fb = opp * 11 + if own.y < WIDTH / 2.0 { 4 } else { 1 };
                // Open when the full-back is not goal-side of our runner: he has the head
                // start into the space behind.
                if !self.p[fb].on || self.own_of(fb, side).x > own.x + 3.0 {
                    continue;
                }
                let orders = self.plans[side].instructions;
                let share = if self.rules >= 10 {
                    orders.counter_run_share()
                } else {
                    orders.counter_run_cut()
                };
                if (own.y - WIDTH / 2.0).abs() < 8.0 || stream.unit(60 + n as u32) > share {
                    continue;
                }
                let lane_y = if own.y < WIDTH / 2.0 { 9.0 } else { WIDTH - 9.0 };
                let to = Pt::new((own.x + 25.0).min(line + 12.0).min(98.0), lane_y);
                if to.x > own.x + 4.0 {
                    let until = self.t + 5.0;
                    let to = to.frame(side);
                    let run = Run {
                        to,
                        start: self.t,
                        until,
                        overlap: false,
                        box_run: false,
                        onside: false,
                    };
                    self.p[j].run = Some(run);
                    self.effort(j, RUN_EFFORT);
                }
            }
        }
        if ball.x < 40.0 {
            return;
        }
        let mates = self.few(side);
        for (n, &j) in mates.iter().enumerate() {
            if j == self.carrier || self.p[j].run.is_some() {
                continue;
            }
            let role = self.role(j);
            if self.flank_defence && role == Role::Winger {
                let own = self.own(j);
                let left = self.slots[j].side == tactics::Side::Left;
                let lane = if left { ball.y } else { WIDTH - ball.y };
                if (50.0..=85.0).contains(&ball.x)
                    && (8.0..28.0).contains(&lane)
                    && own.x < ball.x + 4.0
                    && own.within(ball, 18.0)
                    && self.p[j].energy > 0.3
                    && stream.unit(52 + n as u32) < 0.15 * self.stance[side].posture.runs()
                {
                    let to = Pt::new((ball.x + 12.0).min(99.0), if left { 3.5 } else { WIDTH - 3.5 });
                    self.start_overlap(j, to);
                    continue;
                }
            }
            // The original rules counted the winger's overlap allowance as runs in behind.
            // A role other than his family's default brings its own rate, and the duty scales
            // it (spec 03 §5.2; rules revision 7).
            let tune = self.slots[j].tune;
            let winger = self.flank_defence && role == Role::Winger;
            let family = if winger { 0.30 } else { role.run_rate() };
            let rate = tune.runs.unwrap_or(family) * tune.run_scale;
            let freq = if self.rules >= 10 { RUN_FREQ_R10 } else { RUN_FREQ };
            let p_run = rate * freq * self.stance[side].posture.runs();
            if rate > 0.0 && stream.unit(n as u32) < p_run {
                let own = self.own(j);
                // Inside forwards run on the diagonal, from the half-space toward goal.
                let pull = if role == Role::InsideForward { 0.6 } else { 0.25 };
                // Rules 9: a run in behind attacks the space past the line, not a spot just
                // beyond it, so a ball into it leads the runner away from his marker.
                let x = if self.rules >= 9 {
                    (line + RUN_DEPTH).min((line + 7.0).max(95.0))
                } else {
                    line + 7.0
                };
                let to = Pt::new(x.min(100.0), own.y + pull * (WIDTH / 2.0 - own.y));
                if to.x > own.x + 4.0 {
                    let until = self.t + 4.0;
                    let to = to.frame(side);
                    let run = Run {
                        to,
                        start: self.t,
                        until,
                        overlap: false,
                        box_run: false,
                        onside: false,
                    };
                    self.p[j].run = Some(run);
                    self.effort(j, RUN_EFFORT);
                }
            }
        }
        // Rules 12: third-man runs (spec 03 T17's vacated zone). A defender dragged out of
        // his slid zone by the man he follows leaves it open, and the nearest attacker
        // other than that man runs into it.
        if self.rules >= 12 {
            self.third_man_runs(side, ball, line);
        }
        // Box occupation: with the ball wide in the final third the far-side forward
        // attacks the far post, and the striker and an arriving midfielder share the near
        // post and the spot, swapping from one attack to the next.
        if ball.x >= 68.0 && (ball.y - 34.0).abs() > 14.0 {
            let near = if ball.y < 34.0 { 30.0 } else { 38.0 };
            let far = WIDTH - near;
            let swap = stream.unit(19) < STRIKER_SPOT;
            let mut spot_taken = false;
            let mut near_taken = swap;
            let mates = self.few(side);
            for (n, &j) in mates.iter().enumerate() {
                if j == self.carrier || self.p[j].run.is_some() {
                    continue;
                }
                let own = self.own(j);
                if own.x < 58.0 || stream.unit(20 + n as u32) > 0.55 {
                    continue;
                }
                let to = match self.role(j) {
                    Role::Striker if !near_taken => {
                        near_taken = true;
                        Pt::new(98.0, near)
                    }
                    Role::Striker => Pt::new(93.0, 34.0),
                    Role::InsideForward | Role::Winger if (own.y - ball.y).abs() > 24.0 => {
                        Pt::new(96.5, far)
                    }
                    Role::Midfielder | Role::Creator if swap && !spot_taken => {
                        spot_taken = true;
                        Pt::new(97.5, near + 0.3 * (34.0 - near))
                    }
                    Role::Midfielder | Role::Creator if !spot_taken => {
                        spot_taken = true;
                        Pt::new(91.0, 34.0 + 0.3 * (far - 34.0))
                    }
                    _ => continue,
                };
                let until = self.t + 4.0;
                self.p[j].run = Some(Run {
                    to: to.frame(side),
                    start: self.t,
                    until,
                    overlap: false,
                    box_run: true,
                    onside: false,
                });
                self.effort(j, RUN_EFFORT);
            }
        }
        // Overlaps (PLAN §13): a full-back runs outside and beyond the wide man on his
        // flank when the ball is on that side in the opponent's half: the left-back under
        // overlap left, and either full-back as an overlapping full-back (FB-O, rules
        // revision 7).
        let plan = self.plans[side];
        for (k, left, draw) in [(1, true, 40), (4, false, 41)] {
            let fb = side * 11 + k;
            let slot = &self.slots[fb];
            let asked =
                slot.role == Role::FullBack && (slot.tune.overlap || left && plan.overlap_left);
            let lane = if left { ball.y } else { WIDTH - ball.y };
            // The run is made past a team-mate on the ball, from behind it, and not on every
            // touch: the full-back has to get there and back.
            if asked
                && ball.x >= 50.0
                && ball.x <= 88.0
                && lane < 27.5
                && self.own(fb).x < ball.x - 2.0
                && stream.unit(draw) < 0.5
            {
                let flank = if left { tactics::Side::Left } else { tactics::Side::Right };
                let wide = (side * 11..side * 11 + 11).find(|&i| {
                    self.slots[i].side == flank
                        && matches!(self.role(i), Role::Winger | Role::InsideForward)
                });
                if self.p[fb].on && fb != self.carrier && self.p[fb].run.is_none() {
                    let ahead = wide.map_or(ball.x, |w| self.own(w).x.max(ball.x));
                    if self.p[fb].energy > 0.3 {
                        let y = if left { 3.5 } else { WIDTH - 3.5 };
                        self.start_overlap(fb, Pt::new((ahead + 9.0).min(99.0), y));
                    }
                }
            }
        }
    }

    fn start_overlap(&mut self, runner: usize, to: Pt) {
        self.p[runner].run = Some(Run {
            to: to.frame(Self::side(runner)),
            start: self.t,
            until: self.t + 6.0,
            overlap: true,
            box_run: false,
            onside: false,
        });
        self.effort(runner, EFFORT);
        let mut e = self.event(EventKind::Run, runner, Outcome::None);
        e.flags = F_RUN_OVERLAP;
        e.to = to.cell();
        self.emit(e);
    }

    fn overlap_running(&self, side: usize, flank: tactics::Side, except: Option<usize>) -> bool {
        (side * 11..side * 11 + 11).any(|i| {
            Some(i) != except
                && self.slots[i].side == flank
                && self.p[i].run.is_some_and(|r| r.overlap && r.until > self.t)
        })
    }

    fn press_triggers(&mut self, pressure_side: usize) {
        let carrier = self.carrier;
        let side = pressure_side;
        let plan = self.plans[side];
        let ball = self.ball.frame(side);
        let start = 3.8 - 2.0 * plan.press;
        if ball.band_f() < start {
            return;
        }
        let carrier_role = self.role(carrier);
        // T14: the moments that send the press (the default set is the first three).
        let t = plan.instructions.triggers;
        let slow = t.slow_carrier && {
            let ball = self.ball;
            self.mates(side)
                .filter(|&k| self.role(k) != Role::Keeper)
                .min_by(|&a, &b| {
                    ball.nearer(self.p[a].pos, self.p[b].pos).then(a.cmp(&b))
                })
                .is_some_and(|k| self.skills[carrier].pace + 0.5 < self.skills[k].pace)
        };
        let x = -1.5
            + if t.back_pass && self.last_back_pass { Triggers::BACK_PASS } else { 0.0 }
            + if t.keeper && matches!(carrier_role, Role::Keeper | Role::CentreBack) {
                Triggers::KEEPER
            } else {
                0.0
            }
            + if t.touchline && self.ball.frame(Self::side(carrier)).cell().wide() {
                Triggers::TOUCHLINE
            } else {
                0.0
            }
            + if t.back_to_goal && self.p[carrier].facing_back {
                Triggers::BACK_TO_GOAL
            } else {
                0.0
            }
            + if slow { Triggers::SLOW_CARRIER } else { 0.0 }
            + 1.6 * (plan.press - 0.5);
        let stream = self.stream(DK_PRESS);
        if stream.unit(0) >= sigmoid(x) {
            return;
        }
        let near = self.nearest_two(side, self.ball, |k| {
            self.role(k) != Role::Keeper && self.p[k].energy > 0.25
        });
        let n = if plan.press > 0.6 { 2 } else { 1 };
        for &k in near.iter().take(n) {
            self.p[k].press_until = self.t + 4.0;
            self.effort(k, EFFORT);
        }
    }

    // ---------- open play ----------

    fn run(&mut self) {
        loop {
            // Added time (spec 01 §5.20): announced at 45:00 and 90:00; the half ends at
            // the first dead ball once it has been played.
            let (period_end, h) = match self.half {
                1 => (HALF_S, 0),
                2 => (self.full_end, 1),
                3 => (self.extra_at[0] + EXTRA_S, 2),
                _ => (self.extra_at[1] + EXTRA_S, 3),
            };
            if self.t >= period_end {
                let added = match self.added[h] {
                    Some(m) => m,
                    None => self.announce(h),
                };
                let end = period_end + 60.0 * f64::from(added);
                if self.t >= end && (self.restart.is_some() || self.t >= end + 20.0) {
                    match self.half {
                        1 => self.half_time(),
                        2 if self.goes_to_extra_time() => self.extra_time(3),
                        3 => self.extra_time(4),
                        _ => break,
                    }
                    continue;
                }
            }
            self.seq += 1;
            self.review_postures();
            if self.immediate_due() {
                self.apply_commands(false);
            }
            if let Some(restart) = self.restart.take() {
                self.apply_commands(false);
                self.do_restart(restart);
            } else {
                self.decide();
            }
        }
        let mut e = self.event(EventKind::FullTime, 0, Outcome::None);
        e.team = 0;
        self.emit(e);
        if self.input.knockout.is_some() {
            self.score_90.get_or_insert(self.score);
            let shootout = self.input.knockout.is_some_and(|k| k.level.shootout());
            if self.tie_level() && self.decides() && shootout {
                self.shootout();
            }
        }
    }

    fn decides(&self) -> bool {
        self.input.knockout.is_some_and(|k| k.decide)
    }

    /// The tie is level: this match's score plus the earlier leg's.
    fn tie_level(&self) -> bool {
        let carry = self.input.knockout.map_or([0; 2], |k| k.carry);
        u32::from(self.score[0]) + u32::from(carry[0])
            == u32::from(self.score[1]) + u32::from(carry[1])
    }

    fn goes_to_extra_time(&self) -> bool {
        self.decides() && self.tie_level()
            && self.input.knockout.is_some_and(|k| k.level.extra_time())
    }

    /// The break before extra time, or the turn at its half-time (IFAB Law 7): a short
    /// rest, then a kick-off. Neither break uses a substitution window.
    fn extra_time(&mut self, half: u8) {
        if half == 3 {
            self.score_90 = Some(self.score);
        }
        self.half = half;
        let start = self.t.max(if half == 3 { self.full_end } else { self.extra_at[0] + EXTRA_S });
        self.t = start;
        self.extra_at[usize::from(half - 3)] = start;
        for st in &mut self.stance {
            st.next_eval = self.t;
        }
        let mut e = self.event(EventKind::ExtraTime, 0, Outcome::None);
        e.target = Some(half);
        self.emit(e);
        self.apply_commands(true);
        // Spec 01 §5.20: +0.03 at the break before extra time; a minute at the turn.
        let rest = if half == 3 { 0.03 } else { 0.005 };
        for l in &mut self.p {
            l.energy = (l.energy + rest).min(1.0);
        }
        self.reset_shape();
        self.restart = Some(Restart::KickOff(usize::from(half - 3)));
    }

    /// Kicks from the penalty mark (IFAB Law 10): the sides take turns, five each unless
    /// one can no longer be caught, then sudden death. Each side's takers are the players
    /// on the pitch, cut to the smaller number, with the designated penalty taker first,
    /// then by penalty skill, and the keeper last; nobody kicks twice before every team-
    /// mate has kicked once. The goals count in no score.
    fn shootout(&mut self) {
        let order: [Vec<usize>; 2] = std::array::from_fn(|side| self.shootout_order(side));
        let n = order[0].len().min(order[1].len()).max(1);
        let mut scored = [0u8; 2];
        let mut taken = [0u8; 2];
        let draws = self.stream(DK_SHOOTOUT);
        let mut kick = 0u32;
        loop {
            let round = usize::from(taken[0].max(taken[1]));
            for side in 0..2 {
                let opp = 1 - side;
                // Decided before this kick: one side can no longer catch the other.
                let left = |s: usize| 5u8.saturating_sub(taken[s]);
                if taken[0] < 5 || taken[1] < 5 {
                    if scored[0] + left(0) < scored[1] || scored[1] + left(1) < scored[0] {
                        break;
                    }
                }
                let taker = order[side].get(round % n).copied().unwrap_or(side * 11);
                let gk = self.keeper(opp).map_or(-2.0, |k| self.skills[k].gk_reflex);
                // Must score to stay alive: the other side would be out of reach after a miss.
                let must = {
                    let after = left(side).saturating_sub(1);
                    let sudden = taken[0] >= 5 && taken[1] >= 5;
                    (sudden && side == 1 && scored[0] > scored[1])
                        || (!sudden && scored[side] + after < scored[opp])
                };
                let p = sigmoid(
                    logit(SHOOTOUT_P) + 0.35 * self.skills[taker].penalty - 0.30 * gk
                        + if must {
                            (SHOOTOUT_MUST_SCORE + SHOOTOUT_COMPOSURE * self.skills[taker].composure)
                                .min(0.0)
                        } else {
                            0.0
                        },
                );
                kick += 1;
                taken[side] += 1;
                let outcome = if draws.unit(2 * kick) < p {
                    scored[side] += 1;
                    Outcome::Goal
                } else if draws.unit(2 * kick + 1) < 0.45 {
                    Outcome::OffTarget
                } else {
                    Outcome::Saved
                };
                let mut e = self.event(EventKind::Shootout, taker, outcome);
                e.team = side as u8;
                e.target = Some(kick.min(255) as u8);
                self.emit(e);
            }
            let decided = if taken[0] >= 5 && taken[1] >= 5 {
                taken[0] == taken[1] && scored[0] != scored[1]
            } else {
                let left = |s: usize| 5u8.saturating_sub(taken[s]);
                scored[0] + left(0) < scored[1] || scored[1] + left(1) < scored[0]
            };
            if decided || kick >= 200 {
                break;
            }
        }
        self.shootout = Some(scored);
    }

    /// A side's shootout takers in order.
    fn shootout_order(&self, side: usize) -> Vec<usize> {
        let first = self.best_taker(side, SetPiece::Penalty);
        let keeper = self.keeper(side);
        let mut rest: Vec<usize> = self
            .mates(side)
            .filter(|&k| k != first && Some(k) != keeper)
            .collect();
        let s = |k: usize| self.skills[k].penalty + 0.5 * self.skills[k].finish;
        rest.sort_by(|&a, &b| s(b).total_cmp(&s(a)).then(a.cmp(&b)));
        let mut order = vec![first];
        order.extend(rest);
        order.extend(keeper.filter(|&k| k != first));
        // The side with more players on the pitch reduces to the other's number.
        let other = self.mates(1 - side).count();
        if order.len() > other {
            let keep = other.max(1);
            if let Some(k) = keeper.filter(|&k| k != first) {
                order.retain(|&i| i != k);
                order.truncate(keep.saturating_sub(1));
                order.push(k);
            } else {
                order.truncate(keep);
            }
        }
        order
    }

    /// Announce the added minutes for half `h`: the time lost to stoppages, rounded up,
    /// and a minute more one time in four (spec 01 §5.20).
    fn announce(&mut self, h: usize) -> u8 {
        let extra = self.stream(DK_ADDED).unit(h as u32) < 0.25;
        let m = (libm::ceil(self.lost[h] / 60.0) as u8 + u8::from(extra)).min(15);
        self.added[h] = Some(m);
        m
    }

    /// Time lost to a stoppage, for the added time.
    fn lose(&mut self, s: f64) {
        let h = usize::from(self.half.saturating_sub(1).min(3));
        self.lost[h] += s.max(0.0);
    }

    /// Re-evaluate each AI side's posture every 5 game minutes (spec 03 §5.10).
    fn review_postures(&mut self) {
        for side in 0..2 {
            if !self.input.adapt[side] || self.t < self.stance[side].next_eval {
                continue;
            }
            if self.t < self.trigger_at + 120.0 {
                self.stance[side].next_eval = self.trigger_at + 120.0;
                continue;
            }
            self.stance[side].next_eval = self.t + 300.0;
            let minute = self.clock() / 60.0;
            let g = 0.5 + ((minute - 45.0) / 45.0).clamp(0.0, 1.0);
            let opp = 1 - side;
            let carry = self.input.knockout.filter(|tie| tie.aggregate).map_or([0, 0], |tie| tie.carry);
            let goals = |side: usize| f64::from(self.score[side]) + f64::from(carry[side]);
            let need = (goals(opp) - goals(side)).clamp(-2.0, 2.0);
            let men = (self.mates(side).count() as f64 - self.mates(opp).count() as f64)
                .clamp(-2.0, 2.0);
            let raw = 0.55 * need * g + 0.25 * men;
            // With the full Protect plan a one-goal lead can trigger a switch
            // before half-time (0.275 × 1.3 exceeds the 0.35 entry threshold).
            let response = if raw > 0.0 {
                REACTIVITY
            } else if self.environment.protect != Protect::Original {
                0.3
            } else {
                CONSERVATISM
            };
            let pi = (raw * (1.0 + response)).clamp(-1.0, 1.0);
            let st = self.stance[side];
            // Schmitt trigger: enter at |pi| >= 0.35, leave below 0.15.
            let want = match st.posture {
                Posture::Chase if pi >= 0.15 => Posture::Chase,
                Posture::Protect if pi <= -0.15 => Posture::Protect,
                _ if pi >= 0.35 => Posture::Chase,
                _ if pi <= -0.35 => Posture::Protect,
                _ => Posture::Level,
            };
            let dwelt = self.t - st.since >= 480.0 || pi.abs() >= 0.6;
            if want != st.posture && st.changes < 3 && dwelt {
                self.stance[side] = Stance {
                    posture: want,
                    since: self.t,
                    changes: st.changes + 1,
                    next_eval: self.t + 300.0,
                };
                self.plans[side] = want.apply(self.base[side], self.environment.protect);
                self.refresh_traits(side * 11..side * 11 + 11);
                let mut e = self.event(EventKind::Posture, side * 11, Outcome::None);
                e.team = side as u8;
                e.target = Some(want as u8);
                self.emit(e);
            }
        }
    }

    /// A goal or a red card: managers react about two minutes later (spec 03 §5.10).
    fn trigger_review(&mut self) {
        self.trigger_at = self.t;
        for st in &mut self.stance {
            st.next_eval = st.next_eval.min(self.t + 120.0);
        }
    }

    fn half_time(&mut self) {
        self.half = 2;
        // The clock never runs back: a restart that ran past 45:00 is added time.
        self.t = self.t.max(HALF_S);
        self.full_end = self.t + HALF_S;
        self.second_half_at = self.t;
        for st in &mut self.stance {
            st.next_eval = self.t;
        }
        let e = self.event(EventKind::HalfTime, 0, Outcome::None);
        self.emit(e);
        self.apply_commands(true);
        for l in &mut self.p {
            l.energy = (l.energy + 0.06).min(1.0);
        }
        self.reset_shape();
        self.restart = Some(Restart::KickOff(1));
    }

    /// The defensive cells `side` leaves open at a turnover: a full-back caught upfield
    /// of the ball opens his flank in our half, a centre-back or holder the middle.
    fn exposed_cells(&self, side: usize) -> u32 {
        let ball = self.ball.frame(side);
        let mut mask = 0_u32;
        for i in self.mates(side) {
            let lanes = tactics::covers(&self.slots[i]);
            if lanes.is_empty() || !self.p[i].on || !tactics::caught_ahead(self.own(i), ball) {
                continue;
            }
            for band in 0..3_u8 {
                for &lane in lanes {
                    mask |= 1 << (band * 5 + lane);
                }
            }
        }
        mask
    }

    /// Apply the touchline commands that are due at this stoppage (spec 11 §5.4). A side
    /// has 5 substitutions in 3 windows; half-time does not use a window. An invalid
    /// change (a player already off, a bench player already used) is dropped.
    fn apply_commands(&mut self, half_time: bool) {
        let input = self.input;
        let mut opened = [false; 2];
        let clock = self.clock();
        for (n, cmd) in input.commands.iter().enumerate() {
            if self.applied[n] || !self.due(cmd, clock) {
                continue;
            }
            self.applied[n] = true;
            let side = usize::from(cmd.side.min(1));
            match cmd.change {
                super::Change::Sub { off, on } => {
                    let i = side * 11 + usize::from(off.min(10));
                    let bench = &input.teams[side].bench;
                    let fresh_window = !half_time && !opened[side];
                    let ok = self.p[i].on
                        && usize::from(on) < bench.len().min(32)
                        && self.bench_used[side] & (1 << on) == 0
                        && self.subs[side] < 5 + u8::from(self.half >= 3)
                        && (!fresh_window || self.windows[side] < 3 + u8::from(self.half >= 3));
                    if !ok {
                        continue;
                    }
                    if fresh_window {
                        self.windows[side] += 1;
                        opened[side] = true;
                        self.lose(30.0);
                    }
                    self.subs[side] += 1;
                    self.bench_used[side] |= 1 << on;
                    let wanted = self.plans[side].formation.positions()[usize::from(off.min(10))];
                    self.skills[i] = placed(&bench[usize::from(on)], wanted, self.rules);
                    self.refresh_traits(i..i + 1);
                    self.ids[i] = bench[usize::from(on)].id;
                    self.left[i] = bench[usize::from(on)].left_footed;
                    let pos = self.p[i].pos;
                    self.p[i] = Live {
                        pos,
                        energy: bench[usize::from(on)].energy.clamp(0.2, 1.0),
                        on: true,
                        yellow: 0,
                        run: None,
                        press_until: 0.0,
                        marks: None,
                        tight: 0.8,
                        lost_until: 0.0,
                        stepped_until: 0.0,
                        back_to_goal: false,
                        facing_back: false,
                    };
                    for k in 0..N {
                        if self.p[k].marks == Some(i as u8) {
                            self.p[k].marks = None;
                        }
                    }
                    let mut e = self.event(EventKind::Sub, i, Outcome::None);
                    e.target = Some(on);
                    self.emit(e);
                }
                super::Change::Plan(plan) => {
                    let formation = self.plans[side].formation;
                    self.base[side] = super::Plan { formation, ..plan };
                    self.plans[side] = self.stance[side].posture
                        .apply(self.base[side], self.environment.protect);
                    // New roles and duties take effect from the stop (rules revision 7).
                    let defs = self.base[side].slots_under(self.rules);
                    self.slots[side * 11..side * 11 + 11].copy_from_slice(&defs);
                    self.refresh_traits(side * 11..side * 11 + 11);
                    let mut e = self.event(EventKind::Instruction, side * 11, Outcome::None);
                    e.team = side as u8;
                    self.emit(e);
                }
            }
        }
    }

    /// The match clock: added time at the end of the first half stays on 45:00.
    fn clock(&self) -> f64 {
        match self.half {
            1 => self.t.min(HALF_S - 1e-3),
            2 => HALF_S + (self.t - self.second_half_at),
            3 => (FULL_S + (self.t - self.extra_at[0])).min(FULL_S + EXTRA_S - 1e-3),
            _ => FULL_S + EXTRA_S + (self.t - self.extra_at[1]),
        }
    }

    fn immediate_due(&self) -> bool {
        let clock = self.clock();
        self.input
            .commands
            .iter()
            .zip(&self.applied)
            .any(|(cmd, &done)| !done && cmd.immediate && self.due(cmd, clock))
    }

    /// A command is due once the clock reaches it. In a knockout, one timed at 90:00 or
    /// later waits for extra time: the second half's added time runs on past 90:00.
    fn due(&self, cmd: &super::Command, clock: f64) -> bool {
        cmd.after_s <= clock
            && !(self.input.knockout.is_some() && cmd.after_s >= FULL_S && self.half <= 2)
    }

    fn new_chain(&mut self, side: usize) {
        self.chain += 1;
        self.stats[side].possessions += 1;
        self.entered_box = false;
    }

    fn turnover(&mut self, to: usize, carrier: usize, at: Pt) {
        let from = 1 - to;
        self.poss = to;
        self.carrier = carrier;
        self.ball = at.clamp_pitch();
        self.p[carrier].pos = self.ball;
        self.new_chain(to);
        self.set_piece_until = 0.0;
        self.guards = 0;
        self.trans_until[to] = self.t + 6.0;
        self.trans_start[to] = self.t;
        self.recover_until[from] = self.t + 6.0;
        self.exposed[to] = 0;
        self.exposed[from] = self.exposed_cells(from);
        // Everyone caught upfield of the ball whose defensive post is behind it sprints
        // back; a forward whose post is upfield anyway stays.
        let ball_own = self.ball.frame(from);
        for i in from * 11..from * 11 + 11 {
            if self.p[i].on && tactics::caught_ahead(self.own(i), ball_own) {
                let plan = &self.plans[from];
                let post = tactics::target(&self.slots[i], plan, Phase::Defence, ball_own);
                if post.x < ball_own.x {
                    self.effort(i, RECOVERY_EFFORT);
                }
            }
        }
        self.assist = Assist::default();
        self.last_back_pass = false;
        self.outlets_until = 0.0;
        for i in 0..N {
            self.p[i].run = None;
            self.p[i].facing_back = false;
            if Self::side(i) == to {
                self.p[i].press_until = 0.0;
            }
        }
        // Counter-press: the nearest two chase the carrier and the outlet (spec 03 T15).
        let window = self.plans[from].counter_press_s;
        let (pressed, outlet) = if self.rules >= IDEAS_RULES {
            self.answer_loss(from, to, window > 0.0)
        } else {
            (window > 0.0, false)
        };
        if outlet {
            self.send_outlets(to);
        }
        if pressed {
            let near = self.nearest_two(from, self.ball, |k| {
                self.role(k) != Role::Keeper && self.p[k].energy > 0.25
            });
            // Rules 19 sends only men who are close already, so it costs them less.
            let cost = if self.rules >= IDEAS_RULES { EFFORT } else { 1.5 * EFFORT };
            for &k in near.iter().take(2) {
                self.p[k].press_until = self.t + window;
                self.effort(k, cost);
            }
        }
    }

    /// Rules 19: whether the side that lost the ball presses at once (spec 03 F2: only where
    /// it is eligible, as often as its plan says), and whether the side that won it has its
    /// outlets ready.
    fn answer_loss(&mut self, from: usize, to: usize, on: bool) -> (bool, bool) {
        let draws = self.stream(DK_IDEA);
        let theirs = self.plans[to].ideas;
        let outlet = theirs.outlets && draws.unit(1) < share(theirs.outlet);
        let near = self.nearest_two(from, self.ball, |k| self.role(k) != Role::Keeper);
        let eligible = self.ball.frame(from).x >= PRESS_FROM
            && near.iter().filter(|&&k| self.p[k].pos.within(self.ball, PRESS_REACH)).count() >= 2;
        let used = eligible && on && draws.unit(0) < share(self.plans[from].ideas.presses);
        if eligible {
            self.situations.push(Situation {
                t: self.t, side: from as u8, idea: Idea::CounterPress, used, countered: outlet,
            });
        }
        (used, outlet)
    }

    /// The rehearsed way out of a counter-press (spec 03 F2's third man and long escape):
    /// the nearest midfielder or full-back drops behind the ball and across, away from the
    /// touchline, and the most advanced forward shows ahead of it. They go whether or not the
    /// press comes, which is what it costs: neither joins a counter.
    fn send_outlets(&mut self, side: usize) {
        let ball = self.ball.frame(side);
        let inside = if ball.y < WIDTH / 2.0 { 1.0 } else { -1.0 };
        let free = |sim: &Self, k: usize| k != sim.carrier && sim.p[k].energy > 0.25;
        let third = self
            .mates(side)
            .filter(|&k| {
                free(self, k)
                    && matches!(self.role(k), Role::Holder | Role::Midfielder | Role::FullBack)
            })
            .min_by(|&a, &b| {
                self.ball.nearer(self.p[a].pos, self.p[b].pos).then(a.cmp(&b))
            });
        let ahead = self
            .mates(side)
            .filter(|&k| {
                free(self, k)
                    && matches!(self.role(k), Role::Striker | Role::Winger | Role::InsideForward)
            })
            .max_by(|&a, &b| self.own(a).x.total_cmp(&self.own(b).x).then(b.cmp(&a)));
        let line = self.offside_line(side);
        let spots = [
            (third, Pt::new((ball.x - OUTLET_BACK.0).max(8.0), ball.y + inside * OUTLET_BACK.1)),
            (
                ahead,
                Pt::new(
                    (ball.x + OUTLET_AHEAD.0).min(line - 1.0).max(ball.x),
                    ball.y + inside * OUTLET_AHEAD.1,
                ),
            ),
        ];
        self.outlets = [third, ahead];
        self.outlets_until = self.t + OUTLET_S;
        for (who, spot) in spots {
            if let Some(k) = who {
                self.p[k].run = Some(Run {
                    to: spot.frame(side),
                    start: self.t,
                    until: self.t + OUTLET_S,
                    overlap: false,
                    box_run: false,
                    onside: true,
                });
                self.effort(k, RUN_EFFORT);
            }
        }
    }

    fn decide(&mut self) {
        if self.debug_seq == Some(self.seq) {
            let ctx = self.shape_ctx();
            for i in 0..N {
                let (to, speed) = self.target_of(i, &ctx);
                eprintln!(
                    "{i:>2} {:>4} pos ({:5.1},{:5.1}) target ({:5.1},{:5.1}) speed {speed:.1} marks {:?}",
                    self.slots[i].label, self.p[i].pos.x, self.p[i].pos.y, to.x, to.y, self.p[i].marks
                );
            }
            eprintln!("ball ({:.1},{:.1}) poss {}", self.ball.x, self.ball.y, self.poss);
        }
        let c = self.carrier;
        let side = Self::side(c);
        if self.p[c].press_until > 0.0 {
            self.p[c].press_until = 0.0;
        }
        self.assign_marks();
        self.press_triggers(1 - side);
        self.start_runs();
        let (mut logits, near) = self.pressers(side, self.ball, Some(c));
        let pressure = Block::level(&mut logits[..near]);
        let transition = self.in_transition(side);
        let ahead = self.ahead(side, self.ball);
        let v_pre = self.v_open_ahead(side, self.ball, transition, pressure, ahead);
        let idx = value::open_index(self.ball.frame(side).cell(), transition, pressure, ahead);
        self.record_decision(side, idx);
        let mut cands = std::mem::take(&mut self.cands);
        self.enumerate(c, pressure, &mut cands);
        if cands.is_empty() {
            self.cands = cands;
            // Shield and hold: a short carry backwards.
            self.tick(1.0, true);
            return;
        }
        let mut weights = [0.0; OPTIONS];
        let weights = &mut weights[..cands.len()];
        self.logits(c, pressure, &mut cands, true, weights);
        let max = weights.iter().copied().fold(f64::MIN, f64::max);
        for w in weights.iter_mut() {
            *w -= max;
        }
        fmath::exp_all(weights);
        let total: f64 = weights.iter().sum();
        let draw = self.stream(DK_ACTION).unit(0) * total;
        let mut acc = 0.0;
        let mut chosen = cands.len() - 1;
        for (n, w) in weights.iter().enumerate() {
            acc += w;
            if draw < acc {
                chosen = n;
                break;
            }
        }
        if self.input.record_options {
            let mut order: Vec<usize> = (0..cands.len()).collect();
            order.sort_by(|&a, &b| weights[b].total_cmp(&weights[a]).then(a.cmp(&b)));
            let mut list: Vec<Considered> = order
                .iter()
                .take(4)
                .map(|&n| self.option(&cands[n], weights[n] / total, n == chosen))
                .collect();
            if !order.iter().take(4).any(|&n| n == chosen) {
                list.push(self.option(&cands[chosen], weights[chosen] / total, true));
            }
            self.options.push((self.seq, list));
        }
        let cand = cands[chosen];
        self.cands = cands;
        self.resolve(c, cand, v_pre, transition, pressure, ahead);
    }

    /// Softmax logits of the carrier's candidates (spec 01 §5.9): utility over the
    /// temperature plus the choice bias. `noisy` adds the carrier's perception noise;
    /// without it the logits are the reference decision.
    fn logits(&self, c: usize, pressure: u8, cands: &mut [Cand], noisy: bool, logits: &mut [f64]) {
        let side = Self::side(c);
        let s = &self.traits[c];
        let orders = self.plans[side].instructions;
        // T2: a high tempo decides on a shorter scan, which costs most under pressure.
        let tau = s.tau
            * (1.0
                + 0.45 * orders.haste() * f64::from(pressure) * (1.0 - 0.5 * s.composure));
        let deficit = f64::from(self.score[1 - side]) - f64::from(self.score[side]);
        // `tanh(0)` is 0, and most of a match is level.
        let rho = if deficit == 0.0 {
            1.0
        } else {
            1.0 + 0.25 * libm::tanh(deficit * (1.0 + self.t / FULL_S))
        };
        // T6 risk weights the failure state; T2 tempo prices the time an action takes.
        let w_fail = orders.fail_weight();
        let c_time = C_TIME * orders.time_cost();
        // T19: the defending side shows the carrier wide (−1) or inside (+1); options the
        // other way lose `FUNNEL_LOGIT`.
        let funnel = self.plans[1 - side].instructions.funnel;
        let inward = |at: Pt| {
            (self.ball.y - WIDTH / 2.0).abs() - (at.y - WIDTH / 2.0).abs()
        };
        let pace = self.tempo * self.stance[side].posture.tempo();
        // His perceived chance of each option: the odds shifted by his noise.
        let mut odds = [0.0; OPTIONS];
        let odds = &mut odds[..cands.len()];
        for (value, cand) in odds.iter_mut().zip(cands.iter()) {
            *value = cand.p_act;
        }
        fmath::logit_all(odds);
        if noisy {
            let mut perc = [0.0; OPTIONS];
            let perc = &mut perc[..cands.len()];
            self.stream(DK_PERC).units(perc);
            for value in perc.iter_mut() {
                *value = value.clamp(1e-4, 1.0 - 1e-4);
            }
            fmath::logit_all(perc);
            for (value, noise) in odds.iter_mut().zip(perc) {
                *value += s.sigma * 0.55 * *noise;
            }
        }
        fmath::sigmoid_all(odds);
        for ((logit, cand), &p) in logits.iter_mut().zip(cands).zip(odds.iter()) {
            let u = p * cand.v_succ + (1.0 - p) * cand.v_fail / rho * w_fail
                - c_time * cand.dt / pace;
            cand.utility = u;
            let steer = match (funnel, cand.kind) {
                (0, _) | (_, Kind::Shot | Kind::Cross { .. } | Kind::Clear) => 0.0,
                (..=-1, _) if inward(cand.at) > 3.0 => -Instructions::FUNNEL_LOGIT,
                (1.., _) if inward(cand.at) < -3.0 => -Instructions::FUNNEL_LOGIT,
                _ => 0.0,
            };
            *logit = u / tau + cand.bias + steer;
        }
    }

    fn option(&self, cand: &Cand, prob: f64, chosen: bool) -> Considered {
        let side = self.poss;
        let (kind, target) = match cand.kind {
            Kind::Pass { to, .. } => (EventKind::Pass, Some(to)),
            Kind::Carry => (EventKind::Carry, None),
            Kind::Dribble { def } => (EventKind::Dribble, Some(def)),
            Kind::Cross { .. } => (EventKind::Cross, None),
            Kind::Shot => (EventKind::Shot, None),
            Kind::Clear => (EventKind::Clearance, None),
        };
        Considered {
            kind,
            target,
            to: cand.at.frame(side).cell(),
            p_ref: cand.p_ref as f32,
            utility: cand.utility as f32,
            prob: prob as f32,
            chosen,
        }
    }

    /// Pass completion logit (spec 01 §5.6 with its *prior* coefficients).
    #[allow(clippy::too_many_arguments)]
    /// Rules 10: how far a ball in behind is the keeper's (spec 01 §5.10 `gk_sweeping`),
    /// in logit. He claims it when he reaches the landing spot before both the runner and
    /// the ball, and his command of the area gets him off his line sooner.
    fn sweeps(&self, k: usize, j: usize, to: Pt, d: f64) -> f64 {
        let g = &self.skills[k];
        let v_k = KEEPER_SPEED * (0.9 + 0.1 * g.pace.clamp(-2.0, 2.0));
        let start = 0.5 - 0.1 * g.gk_command.clamp(-2.0, 2.0);
        let t_k = start + (self.p[k].pos.dist(to) - 3.0).max(0.0) / v_k;
        let v_r = 7.4 * (0.88 + 0.12 * self.skills[j].pace.clamp(-2.0, 2.0));
        let t_r = self.p[j].pos.dist(to) / v_r;
        let t_b = 0.3 + d / 20.0;
        // A keeper at home guards his goal and comes only for the deepest balls (the old
        // rule); one standing up behind his line is committed to sweeping.
        let committed = ((self.own(k).x - 3.0) / (SWEEP_MAX - 3.0)).clamp(0.0, 1.0);
        committed * SWEEP_LOGIT * sigmoid((t_r.max(t_b) - t_k) / 0.4)
    }

    fn pass_logit(
        &self,
        d: f64,
        fwd: i8,
        long: bool,
        air: bool,
        pressure: u8,
        sep: f64,
        att3rd: bool,
        cover: u32,
        into_box: bool,
    ) -> f64 {
        3.75 - 0.50 * fmath::log(1.0 + d)
            - 0.35 * f64::from(fwd)
            - if long { 1.10 } else { 0.0 }
            - if air { 0.40 } else { 0.0 }
            - 0.60 * f64::from(pressure)
            + 0.30 * sep.min(6.0)
            - if att3rd { 1.05 } else { 0.0 }
            - 0.25 * f64::from(cover)
            // Passes into the box meet the deepest, tightest defending (PL ~55% complete).
            - if into_box { 1.75 } else { 0.0 }
    }

    /// The opponents of `side` as its carrier's options see them.
    fn block(&self, side: usize) -> Block {
        let mut b = Block {
            n: 0,
            k: [usize::MAX; LANES],
            keeper: [false; LANES],
            x: [OFF_PITCH; LANES],
            y: [OFF_PITCH; LANES],
            own: [Pt::new(OFF_PITCH, OFF_PITCH); LANES],
            out_x: [OFF_PITCH; LANES],
            out_y: [OFF_PITCH; LANES],
            out_own_x: [OFF_PITCH; LANES],
            out_own_y: [OFF_PITCH; LANES],
            press: [[0.0; 4]; LANES],
            close: [1.0; LANES],
        };
        for k in self.mates(1 - side) {
            let (n, s) = (b.n, &self.traits[k]);
            let (at, own) = (self.p[k].pos, self.own_of(k, side));
            b.k[n] = k;
            b.keeper[n] = self.role(k) == Role::Keeper;
            (b.x[n], b.y[n], b.own[n]) = (at.x, at.y, own);
            if !b.keeper[n] {
                (b.out_x[n], b.out_y[n]) = (at.x, at.y);
                (b.out_own_x[n], b.out_own_y[n]) = (own.x, own.y);
            }
            b.press[n] = [
                if self.pressing(k) { 1.0 } else { 0.0 },
                s.aggression,
                s.work_rate,
                1.4 * self.fatigue(k),
            ];
            b.close[n] = s.close;
            b.n += 1;
        }
        b
    }

    fn enumerate(&self, c: usize, pressure: u8, out: &mut Vec<Cand>) {
        let side = Self::side(c);
        let plan = self.plans[side];
        let s = self.skills[c];
        let role = self.role(c);
        let tune = self.slots[c].tune;
        let mut rl = role.logit();
        for (value, delta) in rl.iter_mut().zip(tune.logit) {
            *value += delta;
        }
        let ball = self.ball;
        let own = ball.frame(side);
        let transition = self.in_transition(side);
        let age = self.t - self.trans_start[side];
        out.clear();
        let mut see = [0.0; 11];
        self.stream(DK_SEE).units(&mut see);
        let block = self.block(side);
        let edge = self.home_edge(side);
        let fat = self.fatigue(c);
        let opp = 1 - side;
        let ahead_of = |own: Pt| block.goal_side(own.x);
        let v_at = |at: Pt, transition: bool, pressure: u8| {
            let own = at.frame(side);
            self.v_own(own, transition, pressure, ahead_of(own))
        };
        let flank = self.slots[c].side;
        let overlap_live = flank != tactics::Side::Centre && self.overlap_running(side, flank, None);
        // Failure value for losing the ball around `at`: our outfielders goal-side of it, in
        // the opponent's frame.
        let mut ours = [f64::MIN; LANES];
        for (depth, j) in ours.iter_mut().zip(self.mates(side)) {
            if self.role(j) != Role::Keeper {
                *depth = self.own_of(j, opp).x;
            }
        }
        let fail = |at: Pt| -> f64 {
            let own = at.frame(opp);
            let a = ours.iter().map(|&x| u64::from(x > own.x)).sum::<u64>() as u8;
            let cell = own.cell();
            let quick = self.values.get(value::open_index(cell, true, 1, a));
            let slow = self.values.get(value::open_index(cell, false, 0, a));
            let (quick, slow) = if cell.band() >= 4 && (quick > 0.0 || slow > 0.0) {
                let local = self.local_xg(own, cell);
                let scale = |v: f64| if v > 0.0 { v * local } else { v };
                (scale(quick), scale(slow))
            } else {
                (quick, slow)
            };
            -0.85 * quick - 0.15 * slow
        };
        let (mut fail_ball, mut fresh) = (None, None);
        // How tight each of our men's marker is on him.
        let mut tightness = [None; N];
        for (&k, &keeper) in block.k[..block.n].iter().zip(&block.keeper) {
            if let (false, Some(j)) = (keeper, self.p[k].marks) {
                tightness[j as usize] = Some(self.p[k].tight);
            }
        }
        let orders_against = self.plans[opp].instructions;
        let sees = &self.traits[c].sees[usize::from(pressure)];
        let max_d = if role == Role::Keeper { 75.0 } else { 58.0 };
        let offside = self.offside_line(side);
        for (n, j) in self.mates(side).enumerate() {
            if j == c {
                continue;
            }
            let run = self.p[j].run.filter(|r| r.until > self.t);
            // Runners attacking the box are targets for a delivery, not a pass.
            if run.is_some_and(|r| r.box_run) {
                continue;
            }
            // Nobody plays a ball to a team-mate standing offside.
            if run.is_none() && self.own(j).x > offside.max(own.x) + 0.5 {
                continue;
            }
            let (to, through) = match run {
                Some(r) if r.overlap => (r.to, true),
                // A ball into a runner's path leads him at most 28 m, not to the end of
                // a long counter run.
                Some(r) if r.to.frame(side).x > self.own(j).x + 2.0 => {
                    let from = self.p[j].pos;
                    let len = from.dist(r.to);
                    (if len > 28.0 { from.lerp(r.to, 28.0 / len) } else { r.to }, true)
                }
                _ => (self.p[j].pos, false),
            };
            let tgt = to.frame(side);
            let d = own.dist(tgt);
            if !(3.0..=max_d).contains(&d) {
                continue;
            }
            if self.role(j) == Role::Keeper && (own.x > 45.0 || pressure == 0 && own.x > 30.0) {
                continue;
            }
            let dx = tgt.x - own.x;
            let fwd: i8 = if dx < -5.0 {
                -1
            } else if dx < 8.0 {
                0
            } else if dx < 22.0 {
                1
            } else {
                2
            };
            let long = d >= 32.0;
            let air = long || (through && d > 25.0);
            let (own_cell, tgt_cell) = (own.cell(), tgt.cell());
            let cell_dist = (i32::from(own_cell.band()) - i32::from(tgt_cell.band())).abs()
                + (i32::from(own_cell.lane()) - i32::from(tgt_cell.lane())).abs();
            let p_see = sees[cell_dist as usize];
            // Only a short, square or backward pass can be "safe" (always seen); test the
            // vision draw first for the rest, before the costlier geometry.
            let could_be_safe = fwd <= 0 && d < 22.0;
            if !could_be_safe && see[n] > p_see {
                continue;
            }
            // One sweep over the defenders: lane cover, separation, crowding at the
            // reception point and pressure there.
            let (cover, apart) = block.lane(ball, to);
            let mut nearest = f64::MAX;
            let mut crowd = 0.0_f64;
            let (mut near, mut close) = (0, [0.0; LANES]);
            // Beyond 12 m there's no pressure or crowding and separation is already
            // capped. Lane cover and marking still count above.
            let mut left = apart;
            while left != 0 {
                let i = left.trailing_zeros() as usize;
                left &= left - 1;
                let dk = Pt::new(block.x[i], block.y[i]).dist(to);
                if dk > 12.0 {
                    continue;
                }
                close[near] = block.press_logit(i, dk);
                near += 1;
                if !block.keeper[i] {
                    nearest = nearest.min(dk);
                    if dk < 7.0 {
                        crowd += 1.0;
                    }
                }
            }
            let is_safe = could_be_safe && cover == 0;
            if could_be_safe && !is_safe && see[n] > p_see {
                continue;
            }
            let lost = if self.p[j].lost_until > self.t { 2.0 } else { 0.0 };
            let sep = if through {
                nearest.min(8.0) * 0.8 + 1.5 + lost
            } else {
                // Spec 01 §5.5 separation: nearest defender, marker tightness, run, lost.
                let tight = tightness[j].unwrap_or(0.5);
                let run_bonus = if self.p[j].run.is_some() { 1.5 } else { 0.0 };
                (nearest - 0.5 + 2.6 * (1.0 - tight) + run_bonus + lost).clamp(0.0, 8.0)
            };
            let into_box = tgt.x >= 88.5 && (tgt.y - 34.0).abs() < 20.16
                && !(own.x >= 88.5 && (own.y - 34.0).abs() < 20.16);
            let mut base =
                self.pass_logit(d, fwd, long, air, pressure, sep, tgt.x >= 70.0, cover, into_box);
            if self.rules >= IDEAS_RULES && (long || through) {
                base -= HURRIED * f64::from(pressure);
            }
            if through && !run.is_some_and(|r| r.overlap) {
                // Weighted into space past the line; the keeper sweeps the deepest ones,
                // and from rules 10 any he reaches before the runner and the ball.
                let deep: f64 = if tgt.x > 94.0 { 1.0 } else { 0.0 };
                let sweep = if self.rules >= 10 {
                    self.keeper(opp).map_or(deep, |k| deep.max(self.sweeps(k, j, to, d)))
                } else {
                    deep
                };
                base -= 0.7 + sweep;
            }
            // Crowding at the reception point: the cell's other defenders close the
            // receiver and contest the ball (spec 01 §5.5 `s_cell`, same-cell density).
            base -= 0.35 * (crowd - 1.0).max(0.0);
            let hard = ((-base) / 3.0).clamp(0.0, 1.0);
            let h = 0.6 + 0.4 * hard;
            let r = &self.skills[j];
            // T18: a side that gets stuck in challenges a receiver it is close to more often.
            let duel = if orders_against.tackling != 0 && nearest < 3.0 {
                orders_against.duel_logit()
            } else {
                0.0
            };
            let act = base + 0.18 * (if long { s.long_pass } else { s.pass }) * h
                + 0.08 * r.first_touch
                - 0.9 * fat
                + edge
                + duel;
            let [p_ref, p_act] = fmath::sigmoid_pair([base, act]);
            let p_tgt = Block::level(&mut close[..near]);
            let v_succ = v_at(to, transition, p_tgt);
            let v_fail = fail(ball.lerp(to, 0.6));
            let known = self.t < self.outlets_until && self.outlets.contains(&Some(j));
            let dt = 0.9 + 0.6 + 0.045 * d + if pressure == 2 { 0.4 } else { 0.0 }
                - if known { OUTLET_TOUCH } else { 0.0 };
            let mut bias = if long {
                rl[2]
            } else if fwd >= 1 {
                rl[1]
            } else {
                rl[0]
            };
            let skipped = i32::from(tgt_cell.band()) - i32::from(own_cell.band()) >= 2;
            if skipped {
                bias += 0.35 * f64::from(plan.directness);
            }
            // T10: the first forward pass after a regain.
            if plan.instructions.counter != 0 && transition && age < 4.0 && fwd >= 1 {
                bias += plan.instructions.counter_logit();
            }
            // A target forward is looked for with long balls, and one who receives with his
            // back to goal lays it off (spec 03 ST-T `HU`; rules revision 7).
            if long && self.slots[j].tune.target {
                bias += TARGET_PULL;
            }
            if known {
                bias += OUTLET_PULL;
            }
            if !long && fwd <= 0 && self.p[c].back_to_goal {
                bias += tune.logit[7];
            }
            let mut flags = 0;
            if through {
                flags |= F_THROUGH;
            }
            if run.is_some_and(|r| r.overlap) {
                flags |= F_OVERLAP;
                bias += 0.4;
            }
            if transition && fwd >= 1 {
                bias += *fresh.get_or_insert_with(|| 0.5 * fmath::exp(-age / 6.0));
            }
            out.push(Cand {
                kind: Kind::Pass { to: j as u8, through, cross_lofted: false },
                at: to,
                p_act,
                p_ref,
                v_succ,
                v_fail,
                dt,
                bias,
                utility: 0.0,
                flags,
                xg: 0.0,
            });
        }
        // Carries: forward, inside and outside, about 10 m.
        if role != Role::Keeper {
            // Rules 9: nobody goal-side is enough; a chaser at his heels has to win the race
            // (the reach check below), he does not slow the carrier to a dribble.
            let breakaway = self.ahead(side, ball) == 0
                && (self.rules >= 9
                    || self
                        .mates(opp)
                        .filter(|&k| self.role(k) != Role::Keeper)
                        .all(|k| !self.p[k].pos.within(ball, BREAKAWAY_CLEAR)));
            for (dx, dy) in [(10.0, 0.0), (8.0, 6.0), (8.0, -6.0), (5.0, 0.0), (4.0, 3.5), (4.0, -3.5)] {
                let toward_centre = if own.y < WIDTH / 2.0 { dy } else { -dy };
                let tgt = Pt::new(own.x + dx, own.y + toward_centre);
                if tgt.x > 102.0 || tgt.y < 1.0 || tgt.y > WIDTH - 1.0 {
                    continue;
                }
                let at = tgt.frame(side);
                // A defender near the path or the landing spot turns the carry into a
                // take-on: free carries only go into space.
                if block.blocks(ball, at, own, tgt, self.rules >= 9) {
                    continue;
                }
                let d = tgt.dist(own);
                // Clear through on goal (no outfielder goal-side or close by), a carrier
                // runs nearly flat out and chasers rarely catch him: the space behind a
                // high line costs (spec 03 T12). Otherwise he carries at a dribbling pace.
                let speed = if breakaway {
                    let legs = 0.75 + 0.25 * self.p[c].energy;
                    let top = if self.rules >= 9 { BREAKAWAY_PACE } else { 5.6 };
                    top * (0.88 + 0.12 * s.pace.clamp(-2.0, 2.0)) * legs
                } else {
                    4.6 * (0.9 + 0.1 * s.dribble)
                };
                // Reach: a defender who can get to the path or the landing spot before the
                // carrier makes it a duel, not a free carry (pitch-control style).
                let t_carry = d / speed;
                let mid = ball.lerp(at, 0.5);
                // The keeper comes off his line for a carry into the box.
                let box_target = tgt.x >= 88.5 && (tgt.y - 34.0).abs() < 20.16;
                let reached = block.reaches(at, mid, t_carry, box_target);
                if reached {
                    continue;
                }
                let (p_tgt, contested) = block.pressure(at);
                let contested = f64::from(contested);
                // Turning with a marker on his back is a contest, not a free carry.
                let turn = if self.p[c].back_to_goal { TURN_CARRY } else { 0.0 };
                let base = 3.2 - 0.035 * d - 0.55 * f64::from(pressure.max(p_tgt))
                    - 0.6 * contested
                    - turn;
                let duel = if orders_against.tackling != 0 && contested > 0.0 {
                    orders_against.duel_logit()
                } else {
                    0.0
                };
                let act = base + 0.25 * s.dribble - 0.9 * fat + edge + duel;
                let [p_ref, p_act] = fmath::sigmoid_pair([base, act]);
                let mut bias = K_CARRY + rl[4];
                if overlap_live && side == self.poss {
                    bias -= 0.3; // the winger waits for the overlap
                }
                // Rules 10: clear through on goal, a carry into the box is worth the shot
                // he will have where it lands, not the cell's average, so he drives in
                // rather than running the ball to the byline (breaks reach their shot in
                // about 5 s, not 7). Once inside, the shot he has now is the bird in the
                // hand: walking it in from 8 m gains little, so the old valuation stands.
                let in_box = |q: Pt| q.x >= 88.5 && (q.y - WIDTH / 2.0).abs() < 20.16;
                let v_succ = if self.rules >= 10 && breakaway && in_box(tgt) && !in_box(own) {
                    self.xg_act(c, self.xg(c, tgt, p_tgt, false))
                } else {
                    v_at(at, transition, p_tgt)
                };
                out.push(Cand {
                    kind: Kind::Carry,
                    at,
                    p_act,
                    p_ref,
                    v_succ,
                    v_fail: *fail_ball.get_or_insert_with(|| fail(ball)),
                    dt: d / speed,
                    bias,
                    utility: 0.0,
                    flags: 0,
                    xg: 0.0,
                });
            }
        }
        // Take-on of the nearest defender in front.
        if role != Role::Keeper {
            let front = self
                .mates(opp)
                .filter(|&k| self.role(k) != Role::Keeper)
                .filter(|&k| {
                    let q = self.own_of(k, side);
                    q.x > own.x - 1.0 && q.within(own, 7.0)
                })
                .min_by(|&a, &b| {
                    ball.nearer(self.p[a].pos, self.p[b].pos).then(a.cmp(&b))
                });
            if let Some(k) = front {
                let q = self.own_of(k, side);
                let d = &self.skills[k];
                // T17: a zonal block covers from further; a man-marker tight on his own man
                // is not covering.
                let orders = self.plans[opp].instructions;
                let reach = orders.cover_radius();
                let busy = orders.busy_marking();
                let cover = self
                    .mates(opp)
                    .filter(|&m| m != k && self.role(m) != Role::Keeper)
                    .filter(|&m| {
                        busy.is_none_or(|near| {
                            self.p[m].marks.is_none_or(|j| {
                                !self.p[m].pos.within(self.p[j as usize].pos, near)
                            })
                        })
                    })
                    .any(|m| {
                        let r = self.own_of(m, side);
                        r.x > q.x && r.within(q, reach) || r.within(Pt::new(q.x + 6.0, own.y), 9.0)
                    });
                // Beating a covered defender only buys a yard; an uncovered one is through,
                // but the last man can give ground and wait for help, so he is harder to
                // beat.
                let gain = if cover { 2.5 } else { 6.0 };
                let last_man = !cover
                    && self.mates(opp).filter(|&m| m != k && self.role(m) != Role::Keeper)
                        .all(|m| self.own_of(m, side).x < q.x);
                let tgt = Pt::new((q.x + gain).min(102.0), own.y).frame(side);
                let base = -0.45 - 0.35 * f64::from(pressure.saturating_sub(1))
                    - if last_man { 0.6 } else { 0.0 };
                let p_ref = sigmoid(base);
                // T18: a side that gets stuck in wins a few more of these duels.
                let hard = self.plans[opp].instructions;
                let duel = if hard.tackling != 0 { hard.duel_logit() } else { 0.0 };
                let p_act = sigmoid(
                    base + 0.35 * (s.dribble + 0.4 * (s.pace - d.pace) + 0.2 * (s.strength - d.strength))
                        - 0.35 * (d.tackle + 0.3 * d.anticipation)
                        - 0.9 * fat
                        + edge
                        + duel,
                );
                let (p_tgt, _) = block.pressure(tgt);
                let v_succ = if cover {
                    v_at(tgt, transition, p_tgt.max(1))
                } else {
                    v_at(tgt, true, p_tgt)
                };
                out.push(Cand {
                    kind: Kind::Dribble { def: k as u8 },
                    at: tgt,
                    p_act,
                    p_ref,
                    v_succ,
                    v_fail: *fail_ball.get_or_insert_with(|| fail(ball)),
                    dt: 2.0,
                    bias: K_DRIBBLE + rl[5],
                    utility: 0.0,
                    flags: 0,
                    xg: 0.0,
                });
            }
        }
        // Cross from wide in the final third.
        let in_box = self.mates(side).filter(|&j| j != c && self.attacks_box(j)).count();
        let lane = own.lane();
        let wide = (own.y - WIDTH / 2.0).abs() > 16.0;
        let orders = plan.instructions;
        let cross_from = orders.cross_from();
        if own.x >= cross_from && in_box >= 1 && (wide || (own.x >= 88.5 && lane != 2)) {
            // Delivery beats the first defender (PL: ~22% of crosses find a team-mate,
            // after the aerial contest below).
            let cover = if self.flank_defence {
                self.engager(opp)
                    .and_then(|engager| self.wide_cover_player(opp, engager, ball.frame(opp)))
            } else {
                None
            };
            let screen = cover.and_then(|defender| self.cross_screen(side, ball, defender));
            // A covering player close to the crosser can hurry the release even when
            // his body does not lie directly between the ball and the target.
            let hurry = cover.map_or(0.0, |i| (1.0 - self.p[i].pos.dist(ball) / 9.0).max(0.0));
            let clear = 1.0 - screen.map_or(0.0, |(_, chance)| chance);
            // An early cross from deeper has further to travel: the keeper and the back
            // line meet more of them (T5's cost).
            let far = 0.06 * (72.0 - own.x).max(0.0);
            let base = 0.3 - 0.4 * f64::from(pressure) - 0.65 * hurry - far;
            let p_ref = clear * sigmoid(base);
            let p_act = clear * sigmoid(base + 0.35 * s.cross + edge);
            let q_att = self.box_share(side, 0.0);
            let header = 0.09 + 0.015 * f64::from(in_box as u8).min(4.0);
            // First contact won: a header (55%) or a knock-down/second ball in the box.
            let v_succ = q_att * (0.55 * header + 0.45 * 0.06) - (1.0 - q_att) * 0.004;
            out.push(Cand {
                kind: Kind::Cross { screen },
                at: Pt::new(97.0, WIDTH / 2.0).frame(side),
                p_act,
                p_ref,
                v_succ,
                v_fail: fail(Pt::new(92.0, WIDTH / 2.0).frame(side)) * 0.6,
                dt: 1.6,
                bias: K_CROSS + rl[3] + orders.cross_logit(),
                utility: 0.0,
                flags: 0,
                xg: 0.0,
            });
        }
        // Shot.
        if own.x >= 70.0 && own.goal_dist() < 32.0 {
            let turning = self.p[c].back_to_goal;
            let xg = self.xg(c, own, pressure, false) * if turning { TURN_XG } else { 1.0 };
            // Shooting from range is a last resort for most players (PL: ~38% of shots
            // from outside the box, nearly all within 30 m); central midfielders arrive at
            // the edge of the box to shoot.
            let mid = matches!(self.role(c), Role::Midfielder | Role::Creator | Role::Holder);
            let [mid_range, other_range] = RANGE_PENALTY[usize::from(self.rules >= 4)];
            let per_metre = if mid { mid_range } else { other_range };
            let range = per_metre * (own.goal_dist() - 16.0).max(0.0);
            // T4: shoot on sight or work the ball, on shots from outside the box.
            let outside = own.x < LENGTH - 16.5 || (own.y - WIDTH / 2.0).abs() > 20.16;
            let range = if outside { range - orders.shot_logit_out() } else { range };
            let p_act = self.xg_act(c, xg);
            out.push(Cand {
                kind: Kind::Shot,
                at: Pt::new(LENGTH, WIDTH / 2.0).frame(side),
                p_act,
                p_ref: xg,
                v_succ: 1.0,
                v_fail: -0.004,
                dt: 1.2,
                bias: K_SHOT + if self.rules >= 9 { K_SHOT_R9 } else { 0.0 }
                    + if self.rules >= 10 { K_SHOT_R10 } else { 0.0 }
                    + if self.rules >= 13 { K_SHOT_R13 } else { 0.0 }
                    + rl[6]
                    - range
                    - if turning { TURN_BIAS } else { 0.0 },
                utility: 0.0,
                flags: 0,
                xg,
            });
        }
        // Clearance under pressure deep in one's own half.
        if own.x < 35.0 && pressure >= 1 {
            let tgt = Pt::new(own.x + 40.0, own.y + 0.3 * (WIDTH / 2.0 - own.y)).frame(side);
            let share = 0.42;
            out.push(Cand {
                kind: Kind::Clear,
                at: tgt,
                p_act: share,
                p_ref: share,
                v_succ: v_at(tgt, false, 2),
                v_fail: -self.v_open(opp, tgt, false, 1),
                dt: 1.0,
                bias: K_CLEAR,
                utility: 0.0,
                flags: 0,
                xg: 0.0,
            });
        }
        // T19's cost: a side that shows the carrier wide gives him the touchline. His
        // options toward it, and his crosses, succeed more.
        if self.plans[opp].instructions.funnel < 0 {
            let edge_of = |at: Pt| (ball.y - WIDTH / 2.0).abs() - (at.y - WIDTH / 2.0).abs();
            for cand in out.iter_mut() {
                let conceded = match cand.kind {
                    Kind::Shot | Kind::Clear => false,
                    Kind::Cross { .. } => true,
                    _ => edge_of(cand.at) < -3.0,
                };
                if conceded {
                    let give = Instructions::FUNNEL_GIVE;
                    cand.p_act = sigmoid(logit(cand.p_act.clamp(1e-6, 1.0 - 1e-6)) + give);
                    cand.p_ref = sigmoid(logit(cand.p_ref.clamp(1e-6, 1.0 - 1e-6)) + give);
                }
            }
        }
    }

    /// Share of first contacts the attacking side wins in the box (reference skills).
    fn box_share(&self, side: usize, guard: f64) -> f64 {
        let att = self
            .mates(side)
            .filter(|&j| j != self.carrier)
            .filter(|&j| {
                self.own(j).x >= 86.0 && (self.own(j).y - 34.0).abs() < 22.0 || self.attacks_box(j)
            })
            .count() as f64;
        let def = self
            .mates(1 - side)
            .filter(|&k| self.own_of(k, side).x >= 86.0 && (self.own_of(k, side).y - 34.0).abs() < 22.0)
            .count() as f64;
        (att / (att + 1.6 * def + 1.0 + guard)).clamp(0.05, 0.6)
    }

    /// Pre-shot xG for the reference shooter (spec 01 §5.19.1, M2 quick prior fitted to
    /// 0.20 at 11 m, 0.07 at 18 m and 0.03 at 30 m, central, foot, open play).
    fn xg(&self, c: usize, own: Pt, pressure: u8, header: bool) -> f64 {
        let side = Self::side(c);
        let d = own.goal_dist();
        let angle = own.goal_angle().min(0.9);
        let shooter = self.p[c].pos;
        let blockers = self
            .mates(1 - side)
            .filter(|&k| self.role(k) != Role::Keeper)
            .filter(|&k| self.own_of(k, side).in_shot_cone(own))
            .count()
            .min(3) as f64;
        let keeper_out = self
            .mates(1 - side)
            .find(|&k| self.role(k) == Role::Keeper)
            .is_none_or(|k| self.own_of(k, side).dist(Pt::new(LENGTH, WIDTH / 2.0)) > 9.0);
        let one_on_one = blockers == 0.0 && pressure == 0 && d < 18.0;
        let a = self.assist;
        // Bodies in the cone barely matter for a ball in the air.
        let cone = if header || a.header { 0.15 } else { 0.50 };
        let mut x = -4.147 - 0.01463 * d + 4.552 * angle - 0.45 * f64::from(pressure)
            - cone * blockers;
        if self.rules >= 5 && !a.set_piece && self.t >= self.set_piece_until {
            x += OPEN_SHOT_R5;
            if self.rules >= 9 {
                x += OPEN_SHOT_R9;
            }
            if self.rules >= 10 {
                x += OPEN_SHOT_R10;
            }
            if self.rules >= 12 {
                x += OPEN_SHOT_R12;
            }
            if self.rules >= 13 {
                x += OPEN_SHOT_R13 + self.environment.open_shot;
                if self.tie_level() {
                    x += self.environment.level;
                }
            }
            if self.rules >= IDEAS_RULES {
                x += OPEN_SHOT_R19;
            }
        }
        if header || a.header {
            // Set-piece headers are attacked with a run-up and a planned delivery.
            x -= if a.set_piece { 0.5 } else { 1.5 };
        }
        if one_on_one {
            x += 0.6;
        }
        // Rules 13: clean through, with no outfield opponent goal-side, inside `CLEAN_D`.
        if self.rules >= 13
            && !header
            && !a.header
            && d < CLEAN_D
            && self
                .mates(1 - side)
                .filter(|&k| self.role(k) != Role::Keeper)
                .all(|k| self.own_of(k, side).x < own.x)
        {
            x += CLEAN_SHOT;
        }
        if keeper_out && d < 25.0 {
            x += 0.8;
        }
        if a.through {
            x += 0.25;
        }
        if a.cutback {
            x += 0.3;
        }
        if a.cross && !(header || a.header) {
            x -= 0.2;
        }
        if a.rebound {
            x += 0.2;
        }
        if self.in_transition(side) {
            x += 0.15;
        }
        let _ = shooter;
        sigmoid(x).clamp(0.005, 0.85)
    }

    fn xg_act(&self, c: usize, xg: f64) -> f64 {
        let side = Self::side(c);
        let keeper = self
            .mates(1 - side)
            .find(|&k| self.role(k) == Role::Keeper)
            .map_or(-1.0, |k| self.skills[k].gk_reflex);
        let skill = if self.assist.free_kick && self.rules >= 4 {
            K_FREE_KICK * (self.skills[c].free_kick - FREE_KICK_REF)
        } else {
            0.12 * self.skills[c].finish
        };
        sigmoid(logit(xg) + skill - 0.12 * keeper)
    }

    /// The set piece's taker: the first ranked player on the pitch (spec 03 §5.5), else
    /// the automatic pick. Keepers never take one.
    fn taker(&self, side: usize, kind: SetPiece, auto: impl FnOnce(&Self) -> usize) -> usize {
        self.plans[side]
            .takers
            .ranked(kind)
            .find_map(|id| {
                self.mates(side).find(|&k| self.ids[k] == id && self.role(k) != Role::Keeper)
            })
            .unwrap_or_else(|| auto(self))
    }

    /// The automatic pick from revision 4: the best on the pitch at the skill the set piece
    /// uses. Deliveries skip centre-backs, who are wanted in the box.
    fn best_taker(&self, side: usize, kind: SetPiece) -> usize {
        let delivery = matches!(
            kind,
            SetPiece::CornerLeft | SetPiece::CornerRight | SetPiece::FreeKickCross
        );
        self.mates(side)
            .filter(|&k| {
                self.role(k) != Role::Keeper && !(delivery && self.role(k) == Role::CentreBack)
            })
            .max_by(|&a, &b| {
                let s = |k: usize| kind.score(&self.skills[k]);
                s(a).total_cmp(&s(b)).then(b.cmp(&a))
            })
            .expect("players")
    }

    /// `pressure` and `ahead` are the carrier's at his decision: nothing has moved since.
    fn resolve(
        &mut self,
        c: usize,
        cand: Cand,
        v_pre: f64,
        transition: bool,
        pressure: u8,
        ahead: u8,
    ) {
        let side = Self::side(c);
        // Any action turns him: a carry or dribble faces him up, a pass releases it.
        self.p[c].back_to_goal = false;
        self.p[c].facing_back = false;
        let from = self.ball.frame(side).cell();
        let mut flags = cand.flags;
        if transition {
            flags |= F_TRANSITION;
            // Into a cell the other side left open: in its frame the cell is mirrored.
            let theirs = cand.at.frame(1 - side).cell();
            if self.exposed[1 - side] & (1 << theirs.0) != 0 {
                flags |= F_EXPOSED;
            }
        }
        let ball_y = self.ball.frame(side).y;
        if (ball_y < 27.5 && self.overlap_running(side, tactics::Side::Left, Some(c)))
            || (ball_y > WIDTH - 27.5 && self.overlap_running(side, tactics::Side::Right, Some(c)))
        {
            flags |= F_OVERLAP_LIVE;
        }
        let mut e = self.event(EventKind::Pass, c, Outcome::None);
        e.pressure = pressure;
        e.ahead = ahead;
        e.from = from;
        e.to = cand.at.frame(side).cell();
        e.p_ref = cand.p_ref as f32;
        e.v_pre = v_pre as f32;
        e.flags = flags;
        match cand.kind {
            Kind::Pass { to, through, .. } => self.resolve_pass(c, to as usize, through, cand, e),
            Kind::Carry => {
                e.kind = EventKind::Carry;
                let ok = self.stream(DK_PASS).unit(0) < cand.p_act;
                self.tick(cand.dt * self.pace(side), true);
                let ok = ok || self.stands_off(c, false);
                if ok {
                    self.ball = cand.at;
                    e.outcome = Outcome::Complete;
                    e.v_post = cand.v_succ as f32;
                    self.emit(e);
                    self.note_entry(side);
                } else {
                    e.outcome = Outcome::Lost;
                    self.emit(e);
                    self.tackle(c, false);
                }
            }
            Kind::Dribble { def } => {
                e.kind = EventKind::Dribble;
                e.target = Some(def);
                let ok = self.stream(DK_DUEL).unit(0) < cand.p_act;
                self.tick(cand.dt * self.pace(side), true);
                let ok = ok || self.stands_off(c, true);
                if ok {
                    e.outcome = Outcome::Won;
                    e.v_post = cand.v_succ as f32;
                    self.emit(e);
                    self.ball = cand.at;
                    // The beaten defender is left behind the ball.
                    let d = def as usize;
                    let back = self.p[d].pos.frame(side);
                    let behind = self.plans[1 - side].instructions.beaten_by();
                    self.p[d].pos = Pt::new(back.x - behind, back.y).frame(side).clamp_pitch();
                    self.note_entry(side);
                } else {
                    e.outcome = Outcome::Lost;
                    self.emit(e);
                    self.tackle(c, true);
                }
            }
            Kind::Cross { screen } => {
                e.kind = EventKind::Cross;
                self.stats[side].crosses += 1;
                self.tick(cand.dt * self.pace(side), true);
                let draws = self.stream(DK_PASS);
                let delivery = draws.unit(0);
                if let Some((blocker, chance)) = screen
                    && delivery >= 1.0 - chance
                {
                    e.outcome = Outcome::Blocked;
                    e.target = Some(blocker);
                    e.v_post = cand.v_fail as f32;
                    self.emit(e);
                    let at = self.ball.lerp(self.p[blocker as usize].pos, 0.8);
                    self.loose(at, 1 - side, false);
                    return;
                }
                self.emit(e);
                let reached = delivery < cand.p_act;
                if reached {
                    // Crossers aim at a zone: the near post, the penalty spot or the far
                    // post (about 40 : 25 : 35), so whoever attacks that zone meets it.
                    let from_left = self.ball.frame(side).y < WIDTH / 2.0;
                    let (near, far) = if from_left { (30.0, 39.0) } else { (38.0, 29.0) };
                    let zone = draws.unit(1);
                    let target = if zone < 0.40 {
                        Pt::new(98.0, near)
                    } else if zone < 0.65 {
                        Pt::new(92.5, 34.0)
                    } else {
                        Pt::new(97.0, far)
                    };
                    self.box_contest(side, target, 0, false, false, e.flags, 0.0);
                } else {
                    self.failed_delivery(side);
                }
            }
            Kind::Shot => {
                e.kind = EventKind::Shot;
                e.to = Cell(27);
                self.tick(cand.dt * self.pace(side), true);
                self.shoot(c, cand.xg, e);
            }
            Kind::Clear => {
                e.kind = EventKind::Clearance;
                self.tick(cand.dt * self.pace(side), true);
                self.emit(e);
                // About a quarter of hurried clearances go out for a throw.
                if self.stream(DK_PASS).unit(0) < 0.25 {
                    let at = cand.at;
                    let out = Pt::new(at.x, if at.y < WIDTH / 2.0 { 0.0 } else { WIDTH });
                    self.out_of_play(out, side);
                } else {
                    self.loose(cand.at, side, true);
                }
            }
        }
    }

    /// A ball into a man with his back to goal: the nearest central midfielder (or an
    /// inside forward) arrives in front of him for the lay-off.
    fn support_layoff(&mut self, j: usize, at: Pt) {
        let side = Self::side(j);
        let pick = self
            .mates(side)
            .filter(|&k| k != j && self.p[k].run.is_none())
            .filter(|&k| {
                matches!(self.role(k), Role::Midfielder | Role::Creator | Role::InsideForward)
            })
            .filter(|&k| {
                let q = self.own(k);
                q.x < at.x && q.within(at, 30.0)
            })
            .min_by(|&a, &b| {
                // Central midfielders first: they arrive from behind the play.
                let rank = |k: usize| {
                    let wide = matches!(self.role(k), Role::InsideForward);
                    self.own(k).dist(at) + if wide { 8.0 } else { 0.0 }
                };
                rank(a).total_cmp(&rank(b)).then(a.cmp(&b))
            });
        if let Some(k) = pick {
            let q = self.own(k);
            let to = Pt::new((at.x - 4.0).clamp(78.0, 90.0), 34.0 + 0.5 * (q.y - 34.0));
            self.p[k].run =
                Some(Run {
                    to: to.frame(side),
                    start: self.t,
                    until: self.t + 3.0,
                    overlap: false,
                    box_run: false,
                    onside: false,
                });
            self.effort(k, RUN_EFFORT);
        }
    }

    fn note_entry(&mut self, side: usize) {
        let own = self.ball.frame(side);
        if !self.entered_box && own.x >= 88.5 && (own.y - 34.0).abs() < 20.16 {
            self.entered_box = true;
            self.stats[side].box_entries += 1;
        }
    }

    fn resolve_pass(&mut self, c: usize, j: usize, through: bool, cand: Cand, mut e: Event) {
        let side = Self::side(c);
        let mut stepping = false;
        e.kind = EventKind::Pass;
        e.target = Some(j as u8);
        self.stats[side].passes += 1;
        let back = cand.at.frame(side).x < self.ball.frame(side).x - 5.0;
        // Offside on passes to runners in behind (spec 01 §5.13, *prior* ~12%).
        if through && !self.p[j].run.is_some_and(|r| r.overlap || r.onside) {
            let line = self.plans[1 - side].line;
            // Rules 13: the trap's share of the call grows with the line from 0.3 to 1,
            // rather than all of it from just past 0.3.
            let trap = if self.rules >= 13 {
                OFFSIDE_LINE * ((line - 0.3) / 0.7).clamp(0.0, 1.0)
            } else if line > 0.3 {
                OFFSIDE_LINE
            } else {
                0.0
            };
            let turning = if self.rules >= 10 && self.in_transition(side) {
                OFFSIDE_TRANSITION_R10
            } else {
                0.0
            };
            // T20: a trapping side steps up as the ball is played, which catches more
            // runners. One defender stepping late plays the runner onside, and a runner who
            // beats the trap finds the back line going the wrong way (`Instructions::TRAP_STEP`).
            let def = 1 - side;
            let sprung = self.plans[def].instructions.traps(self.plans[def].line);
            let missed = sprung && self.stream(DK_OFFSIDE).unit(1) < Instructions::TRAP_MISS;
            // The line's own term and the trap add at most `TRAP_CEIL` together: a line
            // already squeezing high has less to gain from a coordinated step.
            let sprung_logit = if sprung {
                Instructions::TRAP_LOGIT.min(Instructions::TRAP_CEIL - trap).max(0.0)
            } else {
                0.0
            };
            let p_off = sigmoid(
                -2.0 + trap + sprung_logit - 0.45 * self.skills[j].anticipation
                    - turning,
            );
            if !missed && self.stream(DK_OFFSIDE).unit(0) < p_off {
                e.outcome = Outcome::Offside;
                self.stats[side].offsides += 1;
                self.tick(1.5, true);
                self.emit(e);
                let spot = self.p[j].pos;
                self.ball = spot;
                self.restart = Some(Restart::FreeKick(1 - side, spot));
                return;
            }
            stepping = sprung;
        }
        let draws = self.stream(DK_PASS);
        let ok = draws.unit(0) < cand.p_act;
        let flight = cand.dt * self.pace(side);
        if stepping {
            // The beaten trap: the back line steps up for the first part of the flight and
            // only then turns to chase.
            let step = Instructions::TRAP_STEP.min(flight);
            let until = self.t + step + 0.01;
            for k in (1 - side) * 11..(1 - side) * 11 + 11 {
                if matches!(self.role(k), Role::CentreBack | Role::FullBack) {
                    self.p[k].stepped_until = until;
                }
            }
            self.tick(step, true);
            self.tick(flight - step, true);
        } else {
            self.tick(flight, true);
        }
        if ok {
            self.stats[side].completed += 1;
            e.outcome = Outcome::Complete;
            e.v_post = cand.v_succ as f32;
            let own_from = self.ball.frame(side);
            // A forward ball into a man who is not running, with a marker tight and
            // goal-side, arrives at his back: he must turn or lay it off.
            let at = cand.at.frame(side);
            let running = through || self.p[j].run.is_some();
            // T14: a side that presses a man facing his own goal tracks it anywhere.
            let press_turn = self.plans[1 - side].instructions.triggers.back_to_goal;
            let marked = !running
                && (at.x >= 70.0 || press_turn)
                && at.x > own_from.x + 3.0
                && self.mates(1 - side).any(|k| {
                    let q = self.own_of(k, side);
                    self.role(k) != Role::Keeper && q.x > at.x - 1.0 && q.within(at, 4.0)
                });
            let back_to_goal = marked && at.x >= 70.0;
            if back_to_goal {
                e.flags |= F_BACK_TO_GOAL;
            }
            self.emit(e);
            self.carrier = j;
            self.ball = cand.at.clamp_pitch();
            self.p[j].pos = self.ball;
            self.p[j].run = None;
            self.p[j].back_to_goal = back_to_goal;
            self.p[j].facing_back = marked;
            if back_to_goal {
                self.support_layoff(j, at);
            }
            self.last_back_pass = back;
            // Fouls on the receiver: a trip or a pull as he turns (with tackles, PL ~21
            // fouls a match).
            let (heat, _) = self.pressure_at(side, self.ball, Some(j));
            let orders = self.plans[1 - side].instructions;
            let hazard = orders.foul_mult() * orders.marking_foul_mult();
            if draws.unit(5) < (0.007 + 0.03 * heat * heat) * hazard {
                let k = self
                    .mates(1 - side)
                    .filter(|&k| self.role(k) != Role::Keeper)
                    .min_by(|&a, &b| {
                        let ball = self.ball;
                        ball.nearer(self.p[a].pos, self.p[b].pos)
                            .then(a.cmp(&b))
                    })
                    .expect("defenders");
                let own = self.ball.frame(side);
                let in_box = own.x >= 88.5 && (own.y - 34.0).abs() < 20.16;
                let careful = if in_box { 0.25 } else { 1.0 }
                    * if self.p[k].yellow > 0 { 0.2 } else { 1.0 };
                if draws.unit(6) < careful {
                    self.foul(k, j, false);
                    return;
                }
            }
            let tgt = self.ball.frame(side);
            self.assist = Assist {
                through,
                cutback: own_from.x >= 86.0
                    && (own_from.y - 34.0).abs() > 9.0
                    && tgt.x < own_from.x
                    && (tgt.y - 34.0).abs() < 12.0,
                ..Assist::default()
            };
            self.note_entry(side);
            return;
        }
        // Failure split (spec 01 §5.6).
        let opp = 1 - side;
        let to = cand.at;
        let d = self.ball.dist(to);
        let cover = self
            .mates(opp)
            .filter(|&k| self.p[k].pos.seg_dist(self.ball, to) < 3.0)
            .count() as f64;
        let wide = to.frame(side).cell().wide();
        let long = d >= 32.0;
        let l = [
            0.4 + 0.5 * cover,
            0.2,
            -0.5 + if wide { 0.9 } else { 0.0 } + if long { 0.5 } else { 0.0 },
            0.6 + if long { 0.4 } else { 0.0 },
        ];
        let w: Vec<f64> = l.iter().map(|x| fmath::exp(*x)).collect();
        let total: f64 = w.iter().sum();
        let r = draws.unit(1) * total;
        let pick = if r < w[0] {
            0
        } else if r < w[0] + w[1] {
            1
        } else if r < w[0] + w[1] + w[2] {
            2
        } else {
            3
        };
        let ball = self.ball;
        match pick {
            0 => {
                e.outcome = Outcome::Intercepted;
                e.v_post = -(self.v_open(opp, ball.lerp(to, 0.6), true, 1)) as f32;
                self.emit(e);
                let k = self
                    .mates(opp)
                    .min_by(|&a, &b| {
                        self.p[a].pos.seg_dist(ball, to).total_cmp(&self.p[b].pos.seg_dist(ball, to))
                            .then(a.cmp(&b))
                    })
                    .expect("defenders");
                let at = Pt::new(0.0, 0.0).lerp(Pt::default(), 0.0);
                let _ = at;
                let spot = ball.lerp(to, self.p[k].pos.seg_t(ball, to).clamp(0.2, 0.95));
                self.turnover(opp, k, spot);
            }
            1 => {
                e.outcome = Outcome::Blocked;
                self.emit(e);
                let spot = ball.lerp(to, 0.15);
                self.loose(spot, side, false);
            }
            2 => {
                e.outcome = Outcome::Out;
                self.emit(e);
                self.out_of_play(to, side);
            }
            _ => {
                e.outcome = Outcome::Loose;
                self.emit(e);
                self.loose(to, side, long);
            }
        }
    }

    /// Ball out of play last touched by `side`.
    fn out_of_play(&mut self, at: Pt, side: usize) {
        let opp = 1 - side;
        let own = at.frame(side);
        if own.x > LENGTH - 2.0 {
            self.restart = Some(Restart::GoalKick(opp));
        } else if own.x < 2.0 {
            self.restart = Some(Restart::Corner(opp, own.y > WIDTH / 2.0));
        } else {
            let y = if at.y < WIDTH / 2.0 { 0.5 } else { WIDTH - 0.5 };
            self.restart = Some(Restart::ThrowIn(opp, Pt::new(at.x.clamp(1.0, LENGTH - 1.0), y)));
        }
        self.ball = at.clamp_pitch();
    }

    /// The challenge on a lost carry or take-on: the nearest defender, whether he is the
    /// last man, and the logit that he fouls (before T18).
    fn challenge(&self, c: usize, duel: bool) -> (usize, bool, f64) {
        let side = Self::side(c);
        let opp = 1 - side;
        let ball = self.ball;
        let k = self
            .mates(opp)
            .filter(|&k| self.role(k) != Role::Keeper)
            .min_by(|&a, &b| {
                ball.nearer(self.p[a].pos, self.p[b].pos).then(a.cmp(&b))
            })
            .expect("defenders");
        let d = &self.skills[k];
        let last_man = self
            .mates(opp)
            .filter(|&m| m != k && self.role(m) != Role::Keeper)
            .all(|m| self.own_of(m, side).x < self.own_of(k, side).x);
        let pressing = self.pressing(k);
        let spot = ball.frame(side);
        let in_box = spot.x >= 88.5 && (spot.y - 34.0).abs() < 20.16;
        let x = -0.65 + 0.6 * d.aggression + if last_man { 0.4 } else { 0.0 } - 0.5 * d.tackle
            + if duel { 0.25 } else { 0.0 }
            + if pressing { 0.3 } else { 0.0 }
            + if opp == 1 { 0.1 } else { -0.1 }
            // Defenders stay on their feet in their own box (PL: ~2% of fouls are pens).
            - if in_box { 1.2 } else { 0.0 }
            // A booked player stops diving in.
            - if self.p[k].yellow > 0 { 1.6 } else { 0.0 };
        (k, last_man, x)
    }

    /// T18: a defender told to stay on his feet pulls out of a challenge he would have
    /// fouled in, and the carrier gets away. The fouls a lower hazard saves become
    /// escapes, never clean tackles. Same draw as `tackle`.
    fn stands_off(&self, c: usize, duel: bool) -> bool {
        let mult = self.plans[1 - Self::side(c)].instructions.foul_mult();
        if mult >= 1.0 {
            return false;
        }
        let (_, _, x) = self.challenge(c, duel);
        let u = self.stream(DK_FOUL).unit(0);
        u >= sigmoid(x + fmath::log(mult)) && u < sigmoid(x)
    }

    /// A lost carry or take-on: the nearest defender wins it, sometimes with a foul.
    fn tackle(&mut self, c: usize, duel: bool) {
        let opp = 1 - Self::side(c);
        let ball = self.ball;
        let (k, last_man, x) = self.challenge(c, duel);
        // T18: getting stuck in fouls more, staying on your feet less.
        let mult = self.plans[opp].instructions.foul_mult();
        let x = if mult != 1.0 { x + fmath::log(mult) } else { x };
        let foul = self.stream(DK_FOUL).unit(0) < sigmoid(x);
        if foul {
            self.foul(k, c, last_man);
        } else {
            self.turnover(opp, k, ball);
        }
    }

    fn foul(&mut self, k: usize, victim: usize, last_man: bool) {
        let side = Self::side(victim);
        let opp = 1 - side;
        self.stats[opp].fouls += 1;
        let mut e = self.event(EventKind::Foul, k, Outcome::None);
        e.target = Some(victim as u8);
        self.emit(e);
        let tactical = self.in_transition(side);
        let draws = self.stream(DK_CARD);
        let at = self.ball.frame(side);
        let dogso = last_man && at.x > 70.0 && (at.y - 34.0).abs() < 20.0;
        let p_red = (if dogso { 0.02 } else { 0.002 }) * self.environment.red;
        let hard = self.plans[opp].instructions;
        let card = if hard.tackling != 0 { hard.card_logit() } else { 0.0 };
        let booked = if self.rules >= 15 && self.p[k].yellow > 0 { BOOKED_CARD } else { 0.0 };
        let p_yellow = sigmoid(
            -1.55 + if tactical { 0.4 } else { 0.0 } + 0.3 * self.skills[k].aggression + card
                + booked + self.environment.caution,
        );
        let r = draws.unit(0);
        if r < p_red {
            self.send_off(k);
        } else if r < p_red + p_yellow {
            self.p[k].yellow += 1;
            self.stats[opp].yellows += 1;
            self.tick(20.0, false);
            self.lose(25.0);
            let e = self.event(EventKind::Yellow, k, Outcome::None);
            self.emit(e);
            if self.p[k].yellow >= 2 {
                self.send_off(k);
            }
        }
        let spot = self.ball.frame(side);
        let in_box = spot.x >= 88.5 && (spot.y - 34.0).abs() < 20.16;
        self.restart = Some(if in_box {
            Restart::Penalty(side)
        } else {
            Restart::FreeKick(side, self.ball)
        });
    }

    fn send_off(&mut self, k: usize) {
        let side = Self::side(k);
        self.p[k].on = false;
        self.count_teams();
        self.p[k].marks = None;
        self.stats[side].reds += 1;
        let e = self.event(EventKind::Red, k, Outcome::None);
        self.emit(e);
        self.lose(25.0);
        self.trigger_review();
        if self.carrier == k {
            let next = self.mates(side).next().expect("players");
            self.carrier = next;
        }
    }

    /// Recovery race for a loose ball at `at` (spec 01 §6.1 `resolve_loose_ball`).
    fn loose(&mut self, at: Pt, last: usize, air: bool) {
        let at = at.clamp_pitch();
        if at.x <= 0.5 || at.x >= LENGTH - 0.5 || at.y <= 0.5 || at.y >= WIDTH - 0.5 {
            self.out_of_play(at, last);
            return;
        }
        // A contested ball near a touchline often goes out (PL ~40 throw-ins a match).
        let edge = at.y.min(WIDTH - at.y);
        let draws = self.stream(DK_ARRIVE);
        if edge < 7.0 && draws.unit(30) < 0.45 * (1.0 - edge / 7.0) {
            let side = if draws.unit(31) < 0.5 { last } else { 1 - last };
            let out = Pt::new(at.x, if at.y < WIDTH / 2.0 { 0.0 } else { WIDTH });
            self.tick(1.0, true);
            self.out_of_play(out, side);
            return;
        }
        let mut cands = Few::default();
        for side in 0..2 {
            for &k in self.nearest_two(side, at, |_| true).iter() {
                cands.push(k);
            }
        }
        let mut best = (f64::MIN, cands.k[0]);
        for (n, &k) in cands.iter().enumerate() {
            let s = &self.skills[k];
            let tau = self.p[k].pos.dist(at) / (6.5 * (0.88 + 0.12 * s.pace))
                - 0.25 * s.anticipation;
            let skill = if air { 0.3 * s.aerial + 0.2 * s.height } else { 0.25 * s.strength };
            // Gumbel noise turns the arrival utilities into a softmax draw.
            let g = -fmath::log(-fmath::log(draws.unit(n as u32).clamp(1e-9, 1.0 - 1e-9)));
            let u = -1.3 * tau + skill + g;
            if u > best.0 {
                best = (u, k);
            }
        }
        let winner = best.1;
        let side = Self::side(winner);
        self.tick(1.0, true);
        let mut e = self.event(EventKind::LooseBall, winner, Outcome::Won);
        e.from = at.frame(side).cell();
        e.to = e.from;
        if side == self.poss {
            self.emit(e);
            self.carrier = winner;
            self.ball = at;
            self.p[winner].pos = at;
            self.assist = Assist::default();
        } else {
            self.turnover(side, winner, at);
            e.chain = self.chain;
            self.emit(e);
        }
    }

    // ---------- shots and the box ----------

    fn shoot(&mut self, c: usize, xg: f64, mut e: Event) {
        let side = Self::side(c);
        let opp = 1 - side;
        let p_goal = self.xg_act(c, xg);
        self.stats[side].shots += 1;
        self.stats[side].xg += xg;
        e.xg = xg as f32;
        if self.assist.header {
            e.flags |= F_HEADER;
        }
        if self.assist.set_piece || self.t < self.set_piece_until {
            e.flags |= F_SET_PIECE;
        }
        if self.assist.rebound {
            e.flags |= F_REBOUND;
        }
        if self.assist.penalty {
            e.flags |= F_PENALTY;
        }
        let draws = self.stream(DK_SHOT);
        let r = draws.unit(0);
        let own = self.ball.frame(side);
        let blockers = self
            .mates(opp)
            .filter(|&k| self.role(k) != Role::Keeper && self.own_of(k, side).in_shot_cone(own))
            .count() as f64;
        let keeper = self.keeper(opp);
        // A defender on a post keeps some out (rules revision 5).
        let cleared = r < p_goal
            && self.rules >= 5
            && self.guards > 0
            && self.t < self.guards_until
            && own.goal_dist() < 16.0
            && self.stream(DK_LINE).unit(0) < set_play::P_LINE_CLEAR * f64::from(self.guards);
        if cleared {
            e.outcome = Outcome::Blocked;
            self.emit(e);
            self.restart = Some(Restart::Corner(side, own.y > WIDTH / 2.0));
            return;
        }
        if r < p_goal {
            e.outcome = Outcome::Goal;
            self.stats[side].on_target += 1;
            self.emit(e);
            self.goal(c, e.flags);
            return;
        }
        // PL: about a quarter of all shots are blocked.
        let p_block = sigmoid(-0.9 + 0.6 * blockers - 0.03 * own.goal_dist())
            * if self.assist.header || self.assist.penalty { 0.3 } else { 1.0 };
        let r2 = draws.unit(1);
        if r2 < p_block {
            e.outcome = Outcome::Blocked;
            self.emit(e);
            if draws.unit(2) < 0.4 {
                self.restart = Some(Restart::Corner(side, own.y > WIDTH / 2.0));
            } else {
                let spot = Pt::new(own.x - 4.0, own.y).frame(side);
                self.loose(spot, side, false);
            }
            return;
        }
        // On target given not scored and not blocked: about 45% (PL ~33% of all shots
        // on target, goals included).
        let on_target = draws.unit(3) < 0.47;
        if !on_target {
            e.outcome = Outcome::OffTarget;
            self.emit(e);
            self.tick(2.0, false);
            self.restart = Some(Restart::GoalKick(opp));
            return;
        }
        e.outcome = Outcome::Saved;
        self.stats[side].on_target += 1;
        self.emit(e);
        let save = self.stream(DK_SAVE);
        let handling = keeper.map_or(0.0, |k| self.skills[k].gk_handling);
        let held = sigmoid(0.2 + 0.4 * handling - 2.0 * xg);
        let r3 = save.unit(0);
        if r3 < held {
            if let Some(k) = keeper {
                self.turnover(opp, k, Pt::new(6.0, 34.0).frame(opp));
                self.trans_until[opp] = self.t;
                self.tick(3.0, false);
            }
        } else if r3 < held + (1.0 - held) * 0.55 {
            self.restart = Some(Restart::Corner(side, own.y > WIDTH / 2.0));
        } else {
            // Parried into play: a real rebound state, usually pushed wide of the posts.
            let wide = if save.unit(3) < 0.5 { -1.0 } else { 1.0 };
            let y = 34.0 + wide * (6.0 + 14.0 * save.unit(2));
            let spot = Pt::new(92.0 + 8.0 * save.unit(1), y).frame(side);
            self.loose(spot, side, false);
            if self.poss == side {
                self.assist = Assist { rebound: true, ..Assist::default() };
            }
        }
    }

    fn goal(&mut self, c: usize, flags: u16) {
        let side = Self::side(c);
        self.score[side] += 1;
        self.stats[side].goals += 1;
        if flags & (F_SET_PIECE | F_LONG_THROW) != 0 && flags & F_PENALTY == 0 {
            self.stats[side].set_piece_goals += 1;
        }
        self.goals.push((side, self.in_play, self.decisions.len()));
        let mut e = self.event(EventKind::Goal, c, Outcome::Goal);
        e.flags = flags;
        self.emit(e);
        self.tick(55.0, false);
        // Celebration and any check: about 55 s (15 s SD) goes on the added time.
        let d = self.stream(DK_ADDED);
        self.lose(55.0 + 15.0 * crate::engine::standard_normal(d.draw(2), d.draw(3)));
        self.trigger_review();
        self.reset_shape();
        self.restart = Some(Restart::KickOff(1 - side));
    }

    /// A delivery that failed to reach a target: blocked, over-hit or claimed.
    fn failed_delivery(&mut self, side: usize) {
        let opp = 1 - side;
        let r = self.stream(DK_PASS).unit(1);
        if r < 0.35 {
            let own = self.ball.frame(side);
            self.restart = Some(Restart::Corner(side, own.y > WIDTH / 2.0));
        } else if r < 0.5 {
            self.restart = Some(Restart::GoalKick(opp));
        } else if r < 0.65 {
            if let Some(k) = self.keeper(opp) {
                self.turnover(opp, k, Pt::new(8.0, 34.0).frame(opp));
            }
        } else {
            self.loose(Pt::new(80.0, 34.0).frame(side), side, true);
        }
    }

    /// First contact in the box (spec 01 §5.11): attackers in the box against defenders
    /// and the keeper; arrival order, aerial skill and height decide it.
    #[allow(clippy::too_many_arguments)]
    fn box_contest(
        &mut self,
        side: usize,
        target: Pt,
        set_piece: u8,
        long_throw: bool,
        guard: bool,
        flags: u16,
        claim_bias: f64,
    ) {
        let opp = 1 - side;
        let draws = self.stream(DK_SETPIECE);
        let keeper = self.keeper(opp);
        // Keeper claim first for deliveries into the six-yard area.
        let bodies = self
            .mates(side)
            .filter(|&j| self.own(j).x >= 94.0)
            .count() as f64;
        if let Some(k) = keeper {
            let s = &self.skills[k];
            let claim = sigmoid(
                -0.6 + 0.6 * s.gk_handling + 0.4 * s.gk_command - 0.25 * bodies
                    + if long_throw { -0.3 } else { 0.0 }
                + claim_bias,
            );
            if draws.unit(0) < claim * 0.5 {
                let mut e = self.event(EventKind::Contact, k, Outcome::Won);
                e.flags = flags;
                self.emit(e);
                self.turnover(opp, k, Pt::new(6.0, 34.0).frame(opp));
                self.trans_until[opp] = self.t;
                self.tick(3.0, false);
                return;
            }
        }
        let mut cont: Vec<(usize, f64)> = Vec::new();
        for j in self.mates(side) {
            let q = self.own(j);
            if q.x >= 84.0 && (q.y - 34.0).abs() < 22.0 || self.attacks_box(j) {
                cont.push((j, 0.0));
            }
        }
        for k in self.mates(opp) {
            let q = self.own_of(k, side);
            if q.x >= 84.0 && (q.y - 34.0).abs() < 22.0 && self.role(k) != Role::Keeper {
                // Defenders face the ball; set-piece attackers run rehearsed routes.
                cont.push((k, if set_piece > 0 || long_throw { 0.0 } else { 0.55 }));
            }
        }
        if cont.is_empty() {
            self.loose(target.frame(side), side, true);
            return;
        }
        let near_post = |q: Pt| q.dist(Pt::new(99.0, if target.y < 34.0 { 30.0 } else { 38.0 }));
        let mut best = (f64::MIN, cont[0].0);
        for (n, &(k, bonus)) in cont.iter().enumerate() {
            let s = &self.skills[k];
            let mut q = self.own_of(k, side);
            // A box runner is already on the move toward his spot as the ball arrives.
            if let Some(r) = self.p[k].run.filter(|r| r.box_run && r.until > self.t) {
                q = q.lerp(r.to.frame(side), 0.7);
            }
            let mut tau = q.dist(target) / (6.0 * (0.88 + 0.12 * s.pace)) - 0.6 * s.anticipation * 0.5;
            let released = flags & F_SHORT_RELEASE != 0;
            if guard && Self::side(k) == opp && near_post(q) < 6.0 {
                // The near-post guards win the throw at the near post, and are out of
                // position for a delivery to the spot after a short release.
                // Rules 19: they stand where they stand, and that is enough.
                tau += match released {
                    true if self.rules >= IDEAS_RULES => 0.0,
                    true => 0.5,
                    false => -0.4,
                };
            }
            if guard && !released && Self::side(k) == side && near_post(q) < 6.0 {
                tau += 0.6;
            }
            let g = -fmath::log(-fmath::log(draws.unit(10 + n as u32).clamp(1e-9, 1.0 - 1e-9)));
            // In open play a marked attacker has a defender on his shoulder for the ball:
            // the striker is the most closely marked man in the box. Set pieces are
            // staged afresh, so open-play marking does not carry over.
            let marked = set_piece == 0
                && !long_throw
                && Self::side(k) == side
                && self.mates(opp).any(|d| {
                    self.p[d].marks == Some(k as u8) && self.own_of(d, side).within(q, 3.0)
                });
            let u = 0.6 * s.aerial + 0.4 * s.height - 0.8 * tau + bonus + g
                - if marked { 0.8 } else { 0.0 };
            if u > best.0 {
                best = (u, k);
            }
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
        let spot = self.own(winner).frame(side);
        let _ = spot;
        if attacker_won {
            let r = draws.unit(1);
            self.carrier = winner;
            // Contact happens where the ball arrives, not where the winner stood.
            let q = self.own(winner).lerp(target, 0.8);
            let at = Pt::new(q.x.max(90.0), q.y).frame(side);
            self.ball = at;
            self.p[winner].pos = at;
            // Open play: a won cross is often a flick-on or a knock-down rather than a
            // header at goal (PL: about 15% of shots are headed).
            let header_share = if set_piece > 0 || long_throw { 0.7 } else { 0.45 };
            if r < header_share {
                self.assist = Assist {
                    header: true,
                    cross: true,
                    set_piece: set_piece > 0 || long_throw,
                    ..Assist::default()
                };
                let mut shot = self.event(EventKind::Shot, winner, Outcome::None);
                shot.flags = flags | F_HEADER;
                let xg = self.xg(winner, self.own(winner), 1, true);
                self.tick(0.6, true);
                self.shoot(winner, xg, shot);
            } else {
                // Flick-on to the far post, or a knock-down into the area in front of the
                // contest where midfielders arrive.
                let second = if draws.unit(4) < 0.5 {
                    Pt::new(97.0, if target.y < 34.0 { 40.0 } else { 28.0 })
                } else {
                    Pt::new(target.x - 7.0 - 4.0 * draws.unit(5), 34.0 + 0.5 * (target.y - 34.0))
                };
                self.loose(second.frame(side), side, true);
                if self.poss == side {
                    self.assist = Assist {
                        set_piece: set_piece > 0 || long_throw,
                        ..Assist::default()
                    };
                }
            }
        } else {
            // Cleared: second ball around the edge of the box.
            let edge = Pt::new(78.0 + 8.0 * draws.unit(2), 20.0 + 28.0 * draws.unit(3));
            self.loose(edge.frame(side), opp, true);
        }
    }

    // ---------- restarts ----------

    fn do_restart(&mut self, restart: Restart) {
        match restart {
            Restart::KickOff(side) => {
                self.reset_shape();
                self.poss = side;
                let taker = side * 11 + 9;
                let taker = if self.p[taker].on { taker } else { self.mates(side).last().unwrap() };
                self.ball = Pt::new(LENGTH / 2.0, WIDTH / 2.0);
                self.carrier = taker;
                self.p[taker].pos = self.ball;
                self.restage();
                self.new_chain(side);
                let e = self.event(EventKind::KickOff, taker, Outcome::None);
                self.emit(e);
                self.record_decision(side, value::KICK_OFF);
                self.tick(1.0, true);
                // A forced pass back to a midfielder.
                let back = self
                    .mates(side)
                    .filter(|&j| matches!(self.role(j), Role::Holder | Role::Midfielder))
                    .min_by(|&a, &b| {
                        self.ball.nearer(self.p[a].pos, self.p[b].pos)
                            .then(a.cmp(&b))
                    })
                    .unwrap_or(taker);
                self.carrier = back;
                self.ball = self.p[back].pos;
                self.stats[side].passes += 1;
                self.stats[side].completed += 1;
            }
            Restart::GoalKick(side) => {
                let keeper = self.keeper(side);
                let k = keeper.unwrap_or_else(|| self.mates(side).next().unwrap());
                self.restart_wait(side, 7.0, 20.0, true);
                self.set_piece_chain(side, k, Pt::new(5.5, 34.0).frame(side), EventKind::GoalKick);
                self.record_decision(side, value::GOAL_KICK);
            }
            Restart::ThrowIn(side, at) => self.throw_in(side, at),
            Restart::Corner(side, right) => self.corner(side, right),
            Restart::FreeKick(side, at) => self.free_kick(side, at),
            Restart::Penalty(side) => self.penalty(side),
        }
    }

    /// Readiness time for a restart; the 2026/27 five-second countdown can reverse a
    /// clearly delayed throw-in or goal kick (spec 01 §5.15). Returns false on reversal.
    /// `dead` is the stoppage before readiness counts: fetching the ball, placing it,
    /// players taking up positions (PL ball in play ~55-60 min).
    fn restart_wait(&mut self, side: usize, mean: f64, dead: f64, countdown: bool) -> bool {
        let draws = self.stream(DK_RESTART_T);
        // Gamma with CV 0.35, by the Wilson-Hilferty normal approximation.
        let z = crate::engine::standard_normal(draws.draw(0), draws.draw(1));
        let k = 1.0 / (0.35 * 0.35);
        let r = mean * libm::pow(1.0 - 1.0 / (9.0 * k) + z * libm::sqrt(1.0 / (9.0 * k)), 3.0);
        // A side protecting a lead takes its time over restarts and the referee adds it
        // on; a chasing side hurries (spec 01 §5.15 readiness by situation, *prior*).
        let pace = match self.stance[side].posture {
            Posture::Protect => 1.15,
            Posture::Level => 1.0,
            Posture::Chase => 0.925,
        };
        let r = (r * pace).max(2.0);
        if pace > 1.0 {
            self.lose(r * (1.0 - 1.0 / pace));
        }
        self.tick(r + dead, false);
        if countdown && r > 9.0 {
            let judged = self.stream(DK_JUDGE).unit(0) < sigmoid(-2.5 + 0.5 * (r - 9.0));
            let _ = side;
            if judged && r - 9.0 > 5.0 {
                return false;
            }
        }
        true
    }

    fn set_piece_chain(&mut self, side: usize, taker: usize, at: Pt, kind: EventKind) {
        if self.poss != side {
            self.poss = side;
        }
        self.new_chain(side);
        self.carrier = taker;
        self.ball = at.clamp_pitch();
        self.p[taker].pos = self.ball;
        self.restage();
        self.trans_until = [0.0; 2];
        self.recover_until = [0.0; 2];
        self.guards = 0;
        self.assist = Assist::default();
        for i in 0..N {
            self.p[i].press_until = 0.0;
            self.p[i].run = None;
        }
        let mut e = self.event(kind, taker, Outcome::None);
        e.from = self.ball.frame(side).cell();
        e.to = e.from;
        self.emit(e);
        let deep = if kind == EventKind::ThrowIn { 4 } else { 3 };
        self.set_piece_until = if e.from.band() >= deep { self.t + 12.0 } else { 0.0 };
    }

    fn nearest(&self, side: usize, at: Pt, outfield: bool) -> usize {
        self.mates(side)
            .filter(|&k| !outfield || self.role(k) != Role::Keeper)
            .min_by(|&a, &b| {
                at.nearer(self.p[a].pos, self.p[b].pos).then(a.cmp(&b))
            })
            .expect("players on the pitch")
    }

    fn throw_in(&mut self, side: usize, at: Pt) {
        self.stats[side].throw_ins += 1;
        let own = at.frame(side);
        let plan = self.plans[side];
        let thrower =
            self.taker(side, SetPiece::LongThrow, |sim| sim.best_taker(side, SetPiece::LongThrow));
        let near_post = Pt::new(99.5, if own.y < WIDTH / 2.0 { 30.0 } else { 38.0 });
        // L2 (rules revision 5): beyond the far post, out of the near-post guards' reach,
        // when the thrower can get it there.
        let far_post = Pt::new(97.0, if own.y < WIDTH / 2.0 { 38.0 } else { 30.0 });
        let range = throw_range(self.skills[thrower].long_throw) + 8.0;
        let far = self.rules >= 5
            && plan.set_plays.throw_far_post
            && range >= own.dist(far_post);
        let near_post = if far { far_post } else { near_post };
        let ideas = self.rules >= IDEAS_RULES;
        let reach = own.dist(near_post);
        // Rules 19: a thrower who cannot find the near post puts it as far into the box as he
        // can, where a header is worth less.
        let near_post = if ideas && range < reach { own.toward(near_post, range) } else { near_post };
        let reach = reach.min(if ideas { range } else { f64::MAX });
        let boxed = near_post.x >= THROW_BOX.0 && (near_post.y - WIDTH / 2.0).abs() <= THROW_BOX.1;
        let eligible = own.x >= 72.0 && if ideas { boxed } else { range >= reach };
        let long = plan.long_throw
            && eligible
            && (!ideas || self.stream(DK_IDEA).unit(2) < share(plan.ideas.throws));
        let rival = &self.plans[1 - side];
        let guard = rival.near_post_counter
            && (!ideas || self.stream(DK_IDEA).unit(3) < share(rival.ideas.guard));
        let taker = if long { thrower } else { self.nearest(side, at, true) };
        let mean = if long { 11.0 } else { 8.0 };
        if ideas && eligible {
            self.situations.push(Situation {
                t: self.t, side: side as u8, idea: Idea::LongThrow, used: long, countered: guard,
            });
        }
        if !self.restart_wait(side, mean, 8.5, true) {
            // Countdown expired: throw to the opponent.
            let mut e = self.event(EventKind::ThrowIn, taker, Outcome::Reversed);
            e.from = own.cell();
            self.emit(e);
            self.restart = Some(Restart::ThrowIn(1 - side, at));
            return;
        }
        self.set_piece_chain(side, taker, at, EventKind::ThrowIn);
        self.record_decision(side, value::THROW_IN + own.cell().0 as usize);
        if ideas && eligible && let Some(last) = self.situations.last_mut() {
            last.t = self.t;
        }
        // Both teams set up in the box for a long throw.
        if long {
            self.stage_box(side, own.y > WIDTH / 2.0);
            if ideas && guard {
                self.guard_throw(side, own.y > WIDTH / 2.0);
            }
        }
        if !long {
            // Short throw to the nearest team-mate; play on.
            let receiver = self
                .mates(side)
                .filter(|&j| j != taker && self.role(j) != Role::Keeper)
                .min_by(|&a, &b| {
                    at.nearer(self.p[a].pos, self.p[b].pos).then(a.cmp(&b))
                })
                .expect("players");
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
        self.stats[side].long_throws += 1;
        let mut flags = F_LONG_THROW | F_SET_PIECE;
        if guard {
            flags |= F_NEAR_POST_GUARD;
        }
        // Short release (routine L3): the near-post guard leaves the short option free.
        let short = self
            .mates(side)
            .filter(|&j| j != taker && self.role(j) == Role::FullBack)
            .min_by(|&a, &b| {
                at.nearer(self.p[a].pos, self.p[b].pos).then(a.cmp(&b))
            });
        let free_short = guard && short.is_some();
        if free_short {
            flags |= F_FREE_SHORT;
        }
        let draws = self.stream(DK_SETPIECE);
        // Routine L3 (spec 03): with the near-post counter set, the taker mostly
        // releases to the free full-back (`b_instr` +0.8), who delivers at once to the
        // spot and far post that the guards have left.
        if plan.short_release
            && let Some(j) = short
            && free_short
            && draws.unit(5) < 0.85
        {
            let mut e = self.event(EventKind::ThrowIn, taker, Outcome::Complete);
            e.flags = flags | F_SHORT_RELEASE;
            e.target = Some(j as u8);
            self.emit(e);
            let wide = if own.y < 34.0 { 7.0 } else { WIDTH - 7.0 };
            let spot = Pt::new(own.x - 6.0, wide);
            self.carrier = j;
            self.ball = spot.frame(side);
            self.p[j].pos = self.ball;
            // The box holds its set-up until the delivery arrives.
            self.staged_until = self.staged_until.max(self.t + 3.0);
            self.tick(1.5, true);
            self.assist = Assist { set_piece: true, ..Assist::default() };
            let mut cross = self.event(EventKind::Cross, j, Outcome::None);
            cross.flags = flags | F_SHORT_RELEASE;
            // Rules 19: a side ready for the throw sends a man out to him as he turns.
            let free = if ideas { RELEASED } else { 0.9 };
            let p_reach = sigmoid(free + 0.4 * self.skills[j].cross);
            self.tick(1.4, true);
            // Into the six-yard box between the posts, a step to the near side (the
            // contest reads the near post from it).
            let target = Pt::new(98.5, if own.y < 34.0 { 33.6 } else { 34.4 });
            if draws.unit(6) < p_reach {
                cross.outcome = Outcome::Complete;
                self.emit(cross);
                self.box_contest(side, target, 1, true, true, flags | F_SHORT_RELEASE, 0.0);
            } else {
                cross.outcome = Outcome::Intercepted;
                self.emit(cross);
                self.loose(Pt::new(88.0, 34.0).frame(side), side, true);
            }
            return;
        }
        let mut e = self.event(EventKind::ThrowIn, taker, Outcome::None);
        e.flags = flags;
        let z = self.skills[taker].long_throw;
        let p_reach = sigmoid(0.8 + 0.9 * z - 0.12 * (reach - 20.0));
        e.p_ref = sigmoid(0.8 - 0.12 * (reach - 20.0)) as f32;
        self.tick(2.0, true);
        if draws.unit(0) < p_reach {
            e.outcome = Outcome::Complete;
            self.emit(e);
            // A long, high ball to the far post is the keeper's to come for.
            let claim = if far { 0.6 } else { 0.0 };
            self.box_contest(side, near_post, 1, true, guard && !far, flags, claim);
        } else {
            e.outcome = Outcome::Intercepted;
            self.emit(e);
            self.loose(Pt::new(92.0, own.y + 0.5 * (34.0 - own.y)).frame(side), side, true);
        }
    }

    /// Move players into set-piece positions: attackers into the box (centre-backs and
    /// the best headers), defenders onto the six-yard line and the posts. The spots are
    /// for a delivery from the left and mirrored for one from the right; they hold until
    /// the ball arrives.
    fn stage_box(&mut self, side: usize, right: bool) {
        let place = |x: f64, y: f64| Pt::new(x, if right { WIDTH - y } else { y }).frame(side);
        let opp = 1 - side;
        let mut att: Vec<usize> = self
            .mates(side)
            .filter(|&j| self.role(j) != Role::Keeper && j != self.carrier)
            .collect();
        att.sort_by(|&a, &b| {
            let s = |k: usize| self.skills[k].aerial + 0.5 * self.skills[k].height;
            s(b).total_cmp(&s(a)).then(a.cmp(&b))
        });
        let spots = [(98.0, 30.0), (99.5, 35.0), (98.0, 41.0), (94.0, 34.0), (89.0, 30.0)];
        for (k, &j) in att.iter().take(5).enumerate() {
            let (x, y) = spots[k];
            self.p[j].pos = place(x, y);
        }

        let def_spots = [
            (99.5, 30.5), (99.0, 34.0), (99.0, 37.5), (96.5, 29.0), (96.0, 34.0),
            (96.5, 39.0), (93.0, 31.0), (93.0, 37.0), (89.0, 34.0),
        ];
        let defs: Vec<usize> = self.mates(opp).filter(|&k| self.role(k) != Role::Keeper).collect();
        for (k, &d) in defs.iter().take(9).enumerate() {
            let (x, y) = def_spots[k];
            self.p[d].pos = place(x, y);
        }
        if let Some(k) = self.keeper(opp) {
            self.p[k].pos = place(103.5, 34.0);
        }
        self.staged_until = self.t + 2.5;
        self.restage();
    }

    /// Rules 19: the rehearsed set-up against a long throw (spec 03 F1's near-post counter
    /// and second-ball screen). The two best headers of the defending side stand where the
    /// throw lands, and two of its midfielders wait for the clearance at the edge of the box.
    fn guard_throw(&mut self, side: usize, right: bool) {
        let place = |x: f64, y: f64| Pt::new(x, if right { WIDTH - y } else { y }).frame(side);
        let opp = 1 - side;
        let mut heads: Vec<usize> =
            self.mates(opp).filter(|&k| self.role(k) != Role::Keeper).collect();
        heads.sort_by(|&a, &b| {
            let s = |k: usize| self.skills[k].aerial + 0.5 * self.skills[k].height;
            s(b).total_cmp(&s(a)).then(a.cmp(&b))
        });
        let mut screen: Vec<usize> = heads
            .iter()
            .skip(2)
            .copied()
            .filter(|&k| matches!(self.role(k), Role::Holder | Role::Midfielder))
            .collect();
        screen.truncate(2);
        // Whoever stood there takes the place of the man who comes.
        let swap = |sim: &mut Self, k: usize, at: Pt| {
            let there = (0..N).find(|&j| Self::side(j) == opp && j != k && sim.p[j].pos.within(at, 0.5));
            if let Some(j) = there {
                sim.p[j].pos = sim.p[k].pos;
            }
            sim.p[k].pos = at;
        };
        for (&k, (x, y)) in heads.iter().zip([(99.5, 30.5), (96.5, 29.0)]) {
            swap(self, k, place(x, y));
        }
        for (&k, (x, y)) in screen.iter().zip([(82.0, 28.0), (82.0, 40.0)]) {
            swap(self, k, place(x, y));
        }
        self.restage();
    }

    fn corner(&mut self, side: usize, right: bool) {
        if self.rules >= 5 {
            return self.corner_r5(side, right);
        }
        self.stats[side].corners += 1;
        let at = Pt::new(104.5, if right { WIDTH - 0.5 } else { 0.5 }).frame(side);
        // `right` is the attacking side's right, its own frame (y = WIDTH).
        let kind = if right { SetPiece::CornerRight } else { SetPiece::CornerLeft };
        let taker = self.taker(side, kind, |sim| sim.best_taker(side, kind));
        self.carrier = taker;
        self.restart_wait(side, 14.0, 27.0, false);
        self.set_piece_chain(side, taker, at, EventKind::Corner);
        self.stage_box(side, right);
        self.record_decision(side, value::CORNER);
        let flags = F_SET_PIECE;
        let draws = self.stream(DK_SETPIECE);
        let p_reach = sigmoid(0.6 + 0.4 * self.skills[taker].cross);
        self.tick(1.6, true);
        let target = Pt::new(97.0 + 2.0 * draws.unit(7), if right { 38.0 } else { 30.0 });
        if draws.unit(6) < p_reach {
            self.box_contest(side, target, 2, false, false, flags, 0.0);
        } else {
            self.loose(Pt::new(92.0, if right { 50.0 } else { 18.0 }).frame(side), side, true);
        }
    }

    fn free_kick(&mut self, side: usize, at: Pt) {
        if self.rules >= 5 {
            return self.free_kick_r5(side, at);
        }
        let own = at.frame(side);
        let in_range = own.x >= 75.0 && (own.y - 34.0).abs() < 16.0 && own.goal_dist() < 32.0;
        // Before revision 4 every free kick in range was shot.
        let direct = in_range
            && (self.rules < 4 || {
                let kind = SetPiece::FreeKickShot;
                let shooter = self.taker(side, kind, |sim| sim.best_taker(side, kind));
                let z = self.skills[shooter].free_kick - FREE_KICK_REF;
                let p = sigmoid(logit(P_DIRECT) + K_DIRECT * z);
                self.stream(DK_FK_CHOICE).unit(0) < p
            });
        let cross = !direct && own.x >= 66.0;
        let kind = if direct { SetPiece::FreeKickShot } else { SetPiece::FreeKickCross };
        let taker = self.taker(side, kind, |sim| {
            if sim.rules >= 4 {
                return sim.best_taker(side, kind);
            }
            sim.mates(side)
                .filter(|&k| sim.role(k) != Role::Keeper)
                .max_by(|&a, &b| {
                    let s = |k: usize| sim.skills[k].cross + sim.skills[k].finish;
                    s(a).total_cmp(&s(b)).then(b.cmp(&a))
                })
                .expect("players")
        });
        self.restart_wait(side, 12.0, 20.0, false);
        let taker = if direct || cross { taker } else { self.nearest(side, at, false) };
        self.set_piece_chain(side, taker, at, EventKind::FreeKick);
        if cross {
            self.stage_box(side, own.y > WIDTH / 2.0);
        }
        self.record_decision(side, value::FREE_KICK + own.cell().0 as usize);
        if direct {
            // Direct free kick (spec 01 §5.15): ~6.5% at 20 m central.
            let d = own.goal_dist();
            let xg = sigmoid(-2.66 - 0.10 * (d - 20.0) - 1.2 * (own.y - 34.0).abs() / 34.0)
                .clamp(0.01, 0.15);
            self.assist = Assist { set_piece: true, free_kick: true, ..Assist::default() };
            let mut e = self.event(EventKind::Shot, taker, Outcome::None);
            e.flags = F_SET_PIECE;
            self.tick(1.0, true);
            self.shoot(taker, xg, e);
        } else if cross {
            let p_reach = sigmoid(0.4 + 0.4 * self.skills[taker].cross);
            self.tick(1.8, true);
            let draws = self.stream(DK_SETPIECE);
            if draws.unit(6) < p_reach {
                self.box_contest(side, Pt::new(95.0, 34.0), 3, false, false, F_SET_PIECE, 0.0);
            } else {
                self.loose(Pt::new(90.0, 34.0).frame(side), side, true);
            }
        }
    }

    fn penalty(&mut self, side: usize) {
        self.stats[side].penalties += 1;
        let taker = self.taker(side, SetPiece::Penalty, |sim| {
            if sim.rules >= 4 {
                return sim.best_taker(side, SetPiece::Penalty);
            }
            sim.mates(side)
                .filter(|&k| sim.role(k) != Role::Keeper)
                .max_by(|&a, &b| {
                    let s = |k: usize| sim.skills[k].penalty + 0.5 * sim.skills[k].finish;
                    s(a).total_cmp(&s(b)).then(b.cmp(&a))
                })
                .expect("players")
        });
        self.restart_wait(side, 45.0, 17.0, false);
        let spot = Pt::new(94.0, 34.0).frame(side);
        self.set_piece_chain(side, taker, spot, EventKind::Penalty);
        self.record_decision(side, value::PENALTY);
        let opp = 1 - side;
        let keeper = self.keeper(opp);
        let gk = keeper.map_or(-2.0, |k| self.skills[k].gk_reflex);
        let p = sigmoid(logit(0.77) + 0.35 * self.skills[taker].penalty - 0.30 * gk);
        self.stats[side].shots += 1;
        self.stats[side].xg += 0.77;
        let mut e = self.event(EventKind::Shot, taker, Outcome::None);
        e.xg = 0.77;
        e.flags = F_PENALTY | F_SET_PIECE;
        e.p_ref = 0.77;
        let draws = self.stream(DK_PEN);
        self.tick(1.0, true);
        if draws.unit(0) < p {
            e.outcome = Outcome::Goal;
            self.stats[side].on_target += 1;
            self.emit(e);
            self.goal(taker, F_PENALTY);
        } else if draws.unit(1) < 0.45 {
            e.outcome = Outcome::OffTarget;
            self.emit(e);
            self.restart = Some(Restart::GoalKick(opp));
        } else {
            e.outcome = Outcome::Saved;
            self.stats[side].on_target += 1;
            self.emit(e);
            self.loose(Pt::new(98.0, 34.0).frame(side), side, false);
        }
    }

    // ---------- output ----------

    fn finish(self) -> MatchOutput {
        let mut returns = Vec::with_capacity(self.decisions.len());
        // Discounted next-goal return (spec 01 §5.18): the first goal after the decision,
        // ordered by decision count so a kick-off never sees the goal before it.
        for (n, &(side, index, at)) in self.decisions.iter().enumerate() {
            let g = self.goals.iter().find(|&&(_, _, before)| before > n).map_or(
                0.0,
                |&(scorer, when, _)| {
                    let sign = if scorer == side { 1.0 } else { -1.0 };
                    sign * fmath::exp(-(when - at).max(0.0) / value::HORIZON_S)
                },
            );
            returns.push((index, g as f32));
        }
        let mut hasher = xxhash_rust::xxh3::Xxh3::new();
        for e in &self.events {
            hasher.update(&e.seq.to_le_bytes());
            hasher.update(&e.t.to_le_bytes());
            hasher.update(&[e.kind as u8, e.actor, e.target.unwrap_or(255), e.outcome as u8]);
            hasher.update(&e.flags.to_le_bytes());
            hasher.update(&[e.pressure, e.ahead]);
        }
        hasher.update(&self.score);
        MatchOutput {
            rules: self.rules,
            score: self.score,
            stats: self.stats,
            events: self.events,
            options: self.options,
            frames: self.frames,
            ball_in_play_s: self.in_play,
            second_half_at: self.second_half_at,
            added_min: [self.added[0].unwrap_or(0), self.added[1].unwrap_or(0)],
            value_table: self.values.id.clone(),
            hash: format!("{:032x}", hasher.digest128()),
            returns,
            situations: self.situations,
            energy: std::array::from_fn(|i| self.p[i].energy as f32),
            knockout: self.input.knockout.map(|k| {
                let carry = k.carry;
                let total = |s: usize| u32::from(self.score[s]) + u32::from(carry[s]);
                let winner = if !k.decide {
                    None
                } else if let Some([h, a]) = self.shootout {
                    Some(u8::from(a > h))
                } else {
                    // Still level, the home side goes through (`Level::Home`, `HomeAfterExtraTime`).
                    Some(u8::from(total(1) > total(0)))
                };
                Settled {
                    score_90: self.score_90.unwrap_or(self.score),
                    extra_at: self.extra_at[0].is_finite().then_some(self.extra_at),
                    extra_added: [self.added[2].unwrap_or(0), self.added[3].unwrap_or(0)],
                    shootout: self.shootout,
                    winner,
                }
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    //! Spec 01 §5.9 decision gates (T-OPEN, T-SPEC, T-RISK): reference choice
    //! probabilities from staged positions, without the carrier's perception noise.

    use super::*;
    use crate::v2::{Plan, Squads};

    fn input() -> MatchInput {
        let squads = Squads::premier_league(1).expect("pack");
        let team = |code: &str| squads.team(squads.club(code).expect("club"), Plan::default());
        MatchInput {
            fixture: 1,
            seed: 1,
            teams: [team("ARS"), team("CHE")],
            record_positions: false,
            record_options: false,
            commands: Vec::new(),
            adapt: [true; 2],
            division: 1,
            real: 0.0,
            knockout: None,
        }
    }

    /// Put every player somewhere, give `carrier` the ball in open play and return the
    /// probability of each candidate.
    fn decide_at(
        sim: &mut Sim,
        carrier: usize,
        ball: Pt,
        place: &[(usize, (f64, f64))],
    ) -> Vec<(Cand, f64)> {
        sim.t = 600.0;
        sim.restart = None;
        sim.trans_until = [0.0; 2];
        for &(i, (x, y)) in place {
            sim.p[i].pos = Pt::new(x, y);
        }
        sim.poss = Sim::side(carrier);
        sim.carrier = carrier;
        sim.ball = ball;
        sim.p[carrier].pos = ball;
        sim.assign_marks();
        let (_, pressure) = sim.pressure_at(sim.poss, ball, Some(carrier));
        let mut cands = Vec::new();
        sim.enumerate(carrier, pressure, &mut cands);
        let mut logits = vec![0.0; cands.len()];
        sim.logits(carrier, pressure, &mut cands, false, &mut logits);
        let max = logits.iter().copied().fold(f64::MIN, f64::max);
        let w: Vec<f64> = logits.iter().map(|l| fmath::exp(l - max)).collect();
        let total: f64 = w.iter().sum();
        cands.into_iter().zip(w).map(|(c, w)| (c, w / total)).collect()
    }

    fn p_of(probs: &[(Cand, f64)], f: impl Fn(&Cand) -> bool) -> f64 {
        probs.iter().filter(|(c, _)| f(c)).map(|(_, p)| p).sum()
    }

    /// Home players 1-10 in a settled attacking shape, away players in a deep block.
    fn shape() -> Vec<(usize, (f64, f64))> {
        vec![
            (0, (20.0, 34.0)),
            (1, (60.0, 8.0)),
            (2, (45.0, 24.0)),
            (3, (45.0, 44.0)),
            (4, (60.0, 60.0)),
            (5, (58.0, 34.0)),
            (6, (66.0, 22.0)),
            (7, (66.0, 46.0)),
            (8, (80.0, 10.0)),
            (9, (84.0, 34.0)),
            (10, (80.0, 58.0)),
            (11, (103.0, 34.0)),
            (12, (92.0, 12.0)),
            (13, (93.0, 28.0)),
            (14, (93.0, 40.0)),
            (15, (92.0, 56.0)),
            (16, (86.0, 34.0)),
            (17, (82.0, 24.0)),
            (18, (82.0, 44.0)),
            (19, (72.0, 18.0)),
            (20, (70.0, 34.0)),
            (21, (72.0, 50.0)),
        ]
    }

    #[test]
    fn tracking_winger_covers_the_wide_outlet() {
        let mut input = input();
        input.teams[1].plan.formation = super::super::Formation::F442;
        let values = ValueTable::shipped();
        let mut sim = Sim::new(&input, &values, RULES);
        let mut place = shape();
        // Away right-back (15) faces the carrier. The right winger (19) is close enough
        // to take the overlapping left-back (1).
        place.extend([(15, (83.0, 10.0)), (19, (76.0, 12.0)), (1, (87.0, 4.0))]);
        decide_at(&mut sim, 8, Pt::new(80.0, 10.0), &place);
        let (cover, target) = sim.wide_cover(1, 15).expect("a winger can get across");
        assert_eq!(cover, 19);
        assert!(target.within(sim.p[1].pos, 3.0));
        assert!(target.dist(sim.ball) > 4.0);
        assert_eq!(sim.shape_ctx().wide_cover.map(|(i, _)| i), Some(19));
    }

    #[test]
    fn wide_cover_in_the_delivery_lane_lowers_cross_completion() {
        let mut input = input();
        input.teams[1].plan.formation = super::super::Formation::F442;
        let values = ValueTable::shipped();
        let ball = Pt::new(80.0, 10.0);
        let screen = ball.toward(Pt::new(97.0, WIDTH / 2.0), 3.0);
        let mut place = shape();
        place.extend([(9, (95.0, 34.0)), (15, (82.0, 8.0)), (19, (screen.x, screen.y))]);
        let cross = |flanks| {
            let mut sim = Sim::new(&input, &values, flanks);
            decide_at(&mut sim, 8, ball, &place)
                .into_iter()
                .find(|(cand, _)| matches!(cand.kind, Kind::Cross { .. }))
                .expect("a cross is an option")
                .0
        };
        let open = cross(0);
        let closed = cross(RULES);
        assert!(matches!(closed.kind, Kind::Cross { screen: Some((19, _)) }));
        assert!(closed.p_ref < 0.6 * open.p_ref);
        assert!(closed.p_act < 0.6 * open.p_act);
    }

    #[test]
    fn t_open_open_goal_is_taken() {
        let input = input();
        let values = ValueTable::shipped();
        let mut sim = Sim::new(&input, &values, RULES);
        let mut place = shape();
        // Keeper stranded wide, every defender outside the shooting cone and away.
        place.extend([
            (11, (96.0, 60.0)),
            (12, (75.0, 10.0)),
            (13, (76.0, 20.0)),
            (14, (76.0, 48.0)),
            (15, (75.0, 58.0)),
            (16, (70.0, 30.0)),
            (17, (68.0, 22.0)),
            (18, (68.0, 46.0)),
            (5, (85.0, 34.0)),
        ]);
        let probs = decide_at(&mut sim, 9, Pt::new(97.0, 34.0), &place);
        let shoot = p_of(&probs, |c| matches!(c.kind, Kind::Shot));
        assert!(shoot > 0.9, "P(shoot) {shoot:.3} at an open goal");
    }

    #[test]
    fn t_spec_no_speculative_long_shots() {
        let input = input();
        let values = ValueTable::shipped();
        let mut sim = Sim::new(&input, &values, RULES);
        let place = shape();
        // Central, 31 m out, nobody within 12 m: a recycle is free.
        let probs = decide_at(&mut sim, 6, Pt::new(74.0, 34.0), &place);
        assert!(probs.iter().any(|(c, _)| matches!(c.kind, Kind::Shot)), "shot considered");
        let shoot = p_of(&probs, |c| matches!(c.kind, Kind::Shot));
        assert!(shoot < 0.15, "P(shoot) {shoot:.3} from 31 m unpressed");
    }

    /// Rules 19 takes `HURRIED` a level off every long ball and ball into a run from a
    /// pressed man, and touches no other pass: each option's reference logit in the same
    /// picture differs by exactly that, and by nothing when nobody presses him.
    #[test]
    fn a_pressed_man_hurries_his_long_balls() {
        let input = input();
        let values = ValueTable::shipped();
        let ball = Pt::new(45.0, 24.0);
        for presser in [None, Some((20, (46.2, 24.6)))] {
            let place: Vec<_> = shape().into_iter().chain(presser).collect();
            let options = |rules: u8| {
                let mut sim = Sim::new(&input, &values, rules);
                sim.p[9].run = Some(Run {
                    to: Pt::new(98.0, 34.0), start: 600.0, until: 900.0, overlap: false,
                    box_run: false, onside: false,
                });
                let probs = decide_at(&mut sim, 2, ball, &place);
                (sim.pressure_at(0, ball, Some(2)).1, probs)
            };
            let ((level, old), (_, new)) = (options(18), options(IDEAS_RULES));
            assert_eq!(level > 0, presser.is_some());
            let logit = |c: &Cand| (c.p_ref / (1.0 - c.p_ref)).ln();
            let (mut long, mut short) = (0, 0);
            for (was, is) in old.iter().map(|o| &o.0).zip(new.iter().map(|n| &n.0)) {
                let Kind::Pass { to, through, .. } = was.kind else { continue };
                assert!(matches!(is.kind, Kind::Pass { to: other, .. } if other == to));
                let hurried = through || was.at.dist(ball) >= 32.0;
                let cost = if hurried { HURRIED * f64::from(level) } else { 0.0 };
                assert!((logit(was) - logit(is) - cost).abs() < 1e-9, "to {to}");
                if hurried { long += 1 } else { short += 1 }
            }
            assert!(long > 0 && short > 0, "{long} long and {short} short");
        }
    }

    #[test]
    fn t_risk_safe_under_pressure_deep() {
        let input = input();
        let values = ValueTable::shipped();
        let mut sim = Sim::new(&input, &values, RULES);
        let own = Pt::new(10.0, 30.0);
        let place = vec![
            (0, (3.0, 34.0)),
            (1, (14.0, 6.0)),
            (3, (12.0, 46.0)),
            (4, (18.0, 62.0)),
            (5, (30.0, 34.0)),
            (6, (34.0, 22.0)),
            (7, (36.0, 46.0)),
            (8, (45.0, 8.0)),
            (9, (48.0, 34.0)),
            (10, (45.0, 60.0)),
            // Three pressers on the carrier, a screen across the lines.
            (20, (11.5, 31.0)),
            (19, (9.0, 28.5)),
            (21, (11.0, 28.0)),
            (16, (24.0, 30.0)),
            (17, (26.0, 22.0)),
            (18, (26.0, 42.0)),
            (12, (40.0, 12.0)),
            (13, (40.0, 30.0)),
            (14, (40.0, 40.0)),
            (15, (40.0, 56.0)),
            (11, (100.0, 34.0)),
        ];
        let probs = decide_at(&mut sim, 2, own, &place);
        let into_lines = p_of(&probs, |c| {
            matches!(c.kind, Kind::Pass { .. }) && c.at.x > own.x + 8.0 && own.within(c.at, 32.0)
        });
        assert!(
            1.0 - into_lines > 0.8,
            "P(safe or clear) {:.3}: {:?}",
            1.0 - into_lines,
            probs.iter().map(|(c, p)| (c.kind, c.at, *p)).collect::<Vec<_>>()
        );
    }
}




