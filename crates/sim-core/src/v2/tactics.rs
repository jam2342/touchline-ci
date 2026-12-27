//! M2 tactics slice (spec 03 §5.1-§5.5): three formations with hand-written phase shapes,
//! the default role of each slot, and the instructions the slice ships with. Each
//! instruction acts through positions, assignments and choice biases; none touches the
//! success models or the value table (spec 01 §5.9).

use serde::{Deserialize, Serialize};

use super::{Skills, engine::IDEAS_RULES, geom::Pt};
use crate::{PersonId, positions::Pos};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum Formation {
    #[default]
    #[serde(rename = "4-3-3")]
    F433,
    #[serde(rename = "4-2-3-1")]
    F4231,
    #[serde(rename = "4-4-2")]
    F442,
    #[serde(rename = "3-4-3")]
    F343,
    #[serde(rename = "3-5-2")]
    F352,
    #[serde(rename = "5-3-2")]
    F532,
}

impl Formation {
    /// Every shape a manager can pick: the AI's three back fours, then the back threes
    /// and the back five (spec 03 §5.1's 3-4-3, 3-5-2 and 5-3-2).
    pub const ALL: [Self; 6] =
        [Self::F433, Self::F4231, Self::F442, Self::F343, Self::F352, Self::F532];

    pub fn label(self) -> &'static str {
        match self {
            Self::F433 => "4-3-3",
            Self::F4231 => "4-2-3-1",
            Self::F442 => "4-4-2",
            Self::F343 => "3-4-3",
            Self::F352 => "3-5-2",
            Self::F532 => "5-3-2",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "4-3-3" | "433" => Some(Self::F433),
            "4-2-3-1" | "4231" => Some(Self::F4231),
            "4-4-2" | "442" => Some(Self::F442),
            "3-4-3" | "343" => Some(Self::F343),
            "3-5-2" | "352" => Some(Self::F352),
            "5-3-2" | "532" => Some(Self::F532),
            _ => None,
        }
    }

    /// Three centre-backs: the wing-backs stand in slots 1 and 4, where a back four has
    /// its full-backs, and the middle centre-back in slot 5.
    pub fn back_three(self) -> bool {
        matches!(self, Self::F343 | Self::F352 | Self::F532)
    }

    pub fn slots(self) -> &'static [SlotDef; 11] {
        self.slots_under(super::engine::RULES)
    }

    /// The slot table under an engine rules revision (replays of saved matches). From
    /// revision 3 the 4-2-3-1 follows spec 03 §5.1's table in possession: an inside
    /// forward on the left coming in off the line and the touchline winger on the right,
    /// both dropping to a 4-4-1-1 without the ball; and the 4-4-2's left midfielder
    /// plays inside while its holder screens the middle lane in front of the centre-backs,
    /// as the other shapes' holders do. Before it, both shapes played touchline wingers on
    /// the left.
    pub fn slots_under(self, rules: u8) -> &'static [SlotDef; 11] {
        match self {
            Self::F433 => &F433,
            Self::F4231 if rules >= 3 => &F4231,
            Self::F4231 => &F4231_R2,
            Self::F442 if rules >= 3 => &F442,
            Self::F442 => &F442_R2,
            Self::F343 => &F343,
            Self::F352 => &F352,
            Self::F532 => &F532,
        }
    }

    /// Outfield units (defenders, midfielders, forwards) the formation needs. Wing-backs
    /// count as defenders.
    pub fn units(self) -> [usize; 3] {
        match self {
            Self::F433 => [4, 3, 3],
            Self::F4231 => [4, 5, 1],
            Self::F442 => [4, 4, 2],
            Self::F343 => [5, 2, 3],
            Self::F352 | Self::F532 => [5, 3, 2],
        }
    }

    /// The position each slot asks for (spec 04 §5.5), in slot order. The 4-2-3-1's
    /// wide attacking midfielders are wingers, its double pivot a holder (right) beside
    /// a box-to-box midfielder; the 4-4-2's holder is a central midfielder.
    pub fn positions(self) -> [Pos; 11] {
        use Pos::*;
        match self {
            Self::F433 => [GK, LB, CB, CB, RB, DM, CM, CM, LW, ST, RW],
            Self::F4231 => [GK, LB, CB, CB, RB, CM, DM, LW, AM, RW, ST],
            Self::F442 => [GK, LB, CB, CB, RB, LM, CM, CM, RM, ST, ST],
            Self::F343 => [GK, LWB, CB, CB, RWB, CB, CM, DM, LW, ST, RW],
            Self::F352 | Self::F532 => [GK, LWB, CB, CB, RWB, CB, DM, CM, CM, ST, ST],
        }
    }
}

/// Role families with the default role each slot plays in the slice (spec 03 §5.2:
/// GK-L, CB-C, FB-O, H-A, CM-B, CR-A, WA-I, WA-T, ST-F). The full-backs stand where the
/// spec's 4-3-3 anchor puts its overlapping full-backs; their load and choice weights
/// were set before roles and sit between FB-O's and FB-H's.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Role {
    Keeper,
    FullBack,
    CentreBack,
    Holder,
    Midfielder,
    Creator,
    InsideForward,
    Winger,
    Striker,
}

impl Role {
    /// Action modifiers in logit units, spec 03 §5.2 `Logit` column:
    /// short pass, progressive pass, long ball, cross, carry, dribble, shot, hold-up.
    pub fn logit(self) -> [f64; 8] {
        match self {
            Self::Keeper => [0.1, 0.0, 0.2, 0.0, -1.0, -2.0, -3.0, 0.0],
            Self::CentreBack => [0.15, -0.15, 0.2, -0.5, 0.0, -1.0, -0.8, 0.0],
            Self::FullBack => [0.3, -0.1, 0.0, 0.3, 0.2, 0.0, -0.6, 0.0],
            Self::Holder => [0.4, -0.1, 0.0, -0.4, 0.0, -0.5, 0.5, 0.0],
            Self::Midfielder => [0.0, 0.1, 0.0, 0.0, 0.3, 0.0, 1.3, 0.0],
            Self::Creator => [0.0, 0.6, 0.0, 0.0, 0.1, 0.1, 1.3, 0.0],
            Self::InsideForward => [0.0, 0.0, 0.0, -0.5, 0.3, 0.3, 0.8, 0.0],
            Self::Winger => [0.0, 0.0, 0.0, 0.5, 0.4, 0.5, -0.2, 0.0],
            Self::Striker => [0.1, -0.2, 0.0, 0.0, 0.0, 0.0, -1.6, 0.4],
        }
    }

    /// Spec 03's role code for the slice's default duty.
    pub fn code(self) -> &'static str {
        match self {
            Self::Keeper => "GK-L",
            Self::CentreBack => "CB-C",
            Self::FullBack => "FB-O",
            Self::Holder => "H-A",
            Self::Midfielder => "CM-B",
            Self::Creator => "CR-A",
            Self::InsideForward => "WA-I",
            Self::Winger => "WA-T",
            Self::Striker => "ST-F",
        }
    }

    /// How hard the role works its legs (spec 03 §5.2 `Load`): a multiplier on every
    /// energy cost, for the slice's default roles (GK-L, CB-C, FB-O, H-A, CM-B, CR-A,
    /// WA-I, WA-T, ST-F).
    pub fn load(self) -> f64 {
        match self {
            Self::Keeper => 0.6,
            Self::CentreBack | Self::FullBack | Self::Holder => 0.95,
            Self::Midfielder => 1.3,
            Self::Creator => 1.0,
            Self::InsideForward | Self::Winger => 1.15,
            Self::Striker => 0.9,
        }
    }

    /// Runs in behind per settled-attack possession (spec 03 §5.2 `IB` + `BS`).
    pub fn run_rate(self) -> f64 {
        match self {
            Self::InsideForward => 0.65,
            Self::Winger => 0.45,
            Self::Striker => 0.7,
            Self::Midfielder => 0.3,
            Self::Creator => 0.2,
            _ => 0.0,
        }
    }

    pub fn defends_box(self) -> bool {
        matches!(self, Self::CentreBack | Self::FullBack | Self::Holder)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Left,
    Centre,
    Right,
}

/// One slot with its shapes in the team's own frame, `(band, lane)` grid units
/// (spec 03 §5.1): build (ball in bands 0-2), attack (bands 3-5), settled defence
/// (mid block, line height 0) and attacking transition.
#[derive(Clone, Copy, Debug)]
pub struct SlotDef {
    pub label: &'static str,
    pub role: Role,
    pub side: Side,
    pub build: (f64, f64),
    pub attack: (f64, f64),
    pub defence: (f64, f64),
    pub transition: (f64, f64),
    /// Recovery priority in defensive transition (spec 03 `rec`).
    pub recovery: f64,
    /// The role the slot's shapes were drawn for, its default: the family's default
    /// role, except a back three's wing-backs (FB-W) and outer centre-backs (CB-W).
    pub anchor: RoleId,
    /// What the slot's role and duty change from its family's default play (rules
    /// revision 7); neutral in the formation tables.
    pub tune: Tune,
}

/// How a role and duty change the play of a slot's family (spec 03 §5.2), against the
/// family's default role at its default duty. Neutral for the default.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tune {
    /// Added to the family's action logits: short pass, progressive pass, long ball,
    /// cross, carry, dribble, shot, and hold-up (a lay-off with his back to goal).
    pub logit: [f64; 8],
    /// Multiplies the family's energy load.
    pub load: f64,
    /// Runs in behind per settled attack, in place of the family's rate.
    pub runs: Option<f64>,
    /// Multiplies the run rate (the duty's run-rate factor).
    pub run_scale: f64,
    /// A full-back who overlaps the wide man on his flank (FB-O).
    pub overlap: bool,
    /// A striker his side looks for with long balls (ST-T).
    pub target: bool,
    /// Runner tracking share less the slot default's (spec 03 §5.2 `Def` `trk`).
    pub track: f64,
    /// Bands deeper than the slot default he recovers to when the ball is lost (spec 03
    /// §5.2's DT shift; negative stays further forward).
    pub depth: f64,
}

impl Tune {
    pub const NEUTRAL: Self = Self {
        logit: [0.0; 8],
        load: 1.0,
        runs: None,
        run_scale: 1.0,
        overlap: false,
        target: false,
        track: 0.0,
        depth: 0.0,
    };
}

/// Spec 03 §5.2's roles in the M2 slice (§12's row): the job a slot's player does
/// within his family. The serde names are the spec's codes.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum RoleId {
    #[serde(rename = "GK-L")]
    GkL,
    #[serde(rename = "CB-C")]
    CbC,
    #[serde(rename = "CB-P")]
    CbP,
    #[serde(rename = "CB-W")]
    CbW,
    #[serde(rename = "FB-H")]
    FbH,
    #[serde(rename = "FB-O")]
    FbO,
    #[serde(rename = "FB-W")]
    FbW,
    #[serde(rename = "H-A")]
    HA,
    #[serde(rename = "CM-B")]
    CmB,
    #[serde(rename = "CM-C")]
    CmC,
    #[serde(rename = "CR-A")]
    CrA,
    #[serde(rename = "WA-I")]
    WaI,
    #[serde(rename = "WA-T")]
    WaT,
    #[serde(rename = "ST-F")]
    StF,
    #[serde(rename = "ST-T")]
    StT,
}

/// A role's duty (spec 03 §5.2): how far forward he goes and how hard he recovers.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Duty {
    Hold,
    Mix,
    Push,
}

/// One row of spec 03 §5.2's table, as the slice uses it.
struct RoleSpec {
    family: Role,
    duties: &'static [Duty],
    /// `(Δband, Δin)` for build, attack, settled defence and attacking transition.
    shifts: [(f64, f64); 4],
    logit: [f64; 8],
    recovery: f64,
    load: f64,
    /// Runs in behind per settled attack (the engine's `run_rate`).
    runs: f64,
    /// Runner tracking share (`trk`; the cover defender's line discipline counts as 0.6).
    track: f64,
    /// Depth held on recovery relative to settled defence, in bands (DT; deeper > 0).
    depth: f64,
}

impl RoleId {
    pub const ALL: [Self; 15] = [
        Self::GkL,
        Self::CbC,
        Self::CbP,
        Self::CbW,
        Self::FbH,
        Self::FbO,
        Self::FbW,
        Self::HA,
        Self::CmB,
        Self::CmC,
        Self::CrA,
        Self::WaI,
        Self::WaT,
        Self::StF,
        Self::StT,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::GkL => "GK-L",
            Self::CbC => "CB-C",
            Self::CbP => "CB-P",
            Self::CbW => "CB-W",
            Self::FbH => "FB-H",
            Self::FbO => "FB-O",
            Self::FbW => "FB-W",
            Self::HA => "H-A",
            Self::CmB => "CM-B",
            Self::CmC => "CM-C",
            Self::CrA => "CR-A",
            Self::WaI => "WA-I",
            Self::WaT => "WA-T",
            Self::StF => "ST-F",
            Self::StT => "ST-T",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::GkL => "Line keeper",
            Self::CbC => "Cover defender",
            Self::CbP => "Ball-playing centre-back",
            Self::CbW => "Wide centre-back",
            Self::FbH => "Holding full-back",
            Self::FbO => "Overlapping full-back",
            Self::FbW => "Wing-back",
            Self::HA => "Anchor",
            Self::CmB => "Box-to-box midfielder",
            Self::CmC => "Controller",
            Self::CrA => "Advanced playmaker",
            Self::WaI => "Inside forward",
            Self::WaT => "Touchline winger",
            Self::StF => "Finisher",
            Self::StT => "Target forward",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| role.code().eq_ignore_ascii_case(text))
    }

    /// The role a family's slots play unless the manager names another: the role the
    /// formation tables were drawn and calibrated for.
    pub const fn default_for(family: Role) -> Self {
        match family {
            Keeper => Self::GkL,
            CentreBack => Self::CbC,
            FullBack => Self::FbO,
            Holder => Self::HA,
            Midfielder => Self::CmB,
            Creator => Self::CrA,
            InsideForward => Self::WaI,
            Winger => Self::WaT,
            Striker => Self::StF,
        }
    }

    /// The roles a slot drawn for `family` may hold (spec 03 §5.2 rule 1): the slice's
    /// roles of the same family, and on the flanks either wide role. A wide centre-back
    /// plays only on the outside of a back three (`allowed_in`).
    pub fn allowed(family: Role) -> &'static [Self] {
        match family {
            Keeper => &[Self::GkL],
            CentreBack => &[Self::CbC, Self::CbP],
            FullBack => &[Self::FbH, Self::FbO, Self::FbW],
            Holder => &[Self::HA],
            Midfielder => &[Self::CmB, Self::CmC],
            Creator => &[Self::CrA],
            InsideForward | Winger => &[Self::WaI, Self::WaT],
            Striker => &[Self::StF, Self::StT],
        }
    }

    /// The roles this slot may hold: its family's, and CB-W where the slot was drawn for
    /// one.
    pub fn allowed_in(slot: &SlotDef) -> &'static [Self] {
        match slot.role {
            CentreBack if slot.anchor == Self::CbW => &[Self::CbC, Self::CbP, Self::CbW],
            family => Self::allowed(family),
        }
    }

    /// The duties the role allows (spec 03 §5.2 `Duties`).
    pub fn duties(self) -> &'static [Duty] {
        self.spec().duties
    }

    /// The duty the role plays unless the manager names another: his family's usual duty
    /// where the role allows it (a target forward pushes on like a finisher), else Mix
    /// where allowed.
    pub fn default_duty(self) -> Duty {
        let usual =
            |duties: &[Duty]| if duties.contains(&Duty::Mix) { Duty::Mix } else { duties[0] };
        let family = usual(Self::default_for(self.spec().family).duties());
        let duties = self.duties();
        if duties.contains(&family) { family } else { usual(duties) }
    }

    /// Spec 03 §5.2's row. Logits are in the engine's order (short, progressive, long,
    /// cross, carry, dribble, shot, hold-up).
    fn spec(self) -> RoleSpec {
        use Duty::{Hold, Mix, Push};
        let row = |family, duties, shifts, logit, recovery, load, runs, (track, depth)| {
            RoleSpec { family, duties, shifts, logit, recovery, load, runs, track, depth }
        };
        let z = (0.0, 0.0);
        match self {
            Self::GkL => row(Keeper, &[Mix], [z; 4], [0.1, 0.0, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0],
                1.0, 0.6, 0.0, (0.0, 0.0)),
            Self::CbC => row(CentreBack, &[Hold, Mix], [z, (-0.2, 0.0), (-0.2, 0.0), z],
                [0.2, -0.1, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0.85, 0.9, 0.0, (0.6, 0.2)),
            Self::CbP => row(CentreBack, &[Mix, Push], [(0.1, 0.1), (0.6, 0.1), z, z],
                [0.1, 0.5, 0.1, 0.0, 0.3, 0.0, 0.0, 0.0], 0.65, 1.0, 0.0, (0.4, -0.1)),
            Self::CbW => row(CentreBack, &[Mix, Push],
                [(0.3, -0.3), (0.9, -0.5), (0.1, -0.3), (0.3, -0.2)],
                [0.0, 0.3, 0.0, 0.1, 0.4, 0.0, 0.0, 0.0], 0.6, 1.1, 0.0, (0.6, 0.0)),
            Self::FbH => row(FullBack, &[Hold, Mix], [(-0.1, 0.0), (0.1, 0.1), z, z],
                [0.3, -0.1, 0.0, -0.2, 0.0, 0.0, 0.0, 0.0], 0.85, 0.95, 0.0, (0.7, 0.2)),
            Self::FbO => row(FullBack, &[Hold, Mix, Push], [z, (1.0, -0.1), z, (0.8, 0.0)],
                [0.0, 0.1, 0.0, 0.5, 0.4, 0.0, 0.0, 0.0], 0.45, 1.2, 0.1, (0.5, -0.2)),
            Self::FbW => row(FullBack, &[Mix, Push],
                [(0.5, 0.0), (1.8, -0.1), (0.3, 0.0), (1.3, 0.0)],
                [0.0, 0.0, 0.0, 0.5, 0.5, 0.2, 0.0, 0.0], 0.35, 1.35, 0.2, (0.6, -0.5)),
            Self::HA => row(Holder, &[Hold, Mix], [z, (0.2, 0.0), (0.1, 0.0), z],
                [0.4, -0.1, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 0.9, 0.95, 0.0, (0.8, 0.3)),
            Self::CmB => row(Midfielder, &[Mix, Push], [z, (1.2, 0.0), (0.2, 0.0), (0.9, 0.0)],
                [0.0, 0.1, 0.0, 0.0, 0.3, 0.0, 0.2, 0.0], 0.55, 1.3, 0.3, (0.5, -0.1)),
            Self::CmC => row(Midfielder, &[Hold, Mix], [z, (0.2, 0.0), z, z],
                [0.5, 0.2, 0.0, 0.0, -0.1, 0.0, 0.0, 0.0], 0.7, 0.95, 0.05, (0.5, 0.2)),
            Self::CrA => row(Creator, &[Mix, Push], [z, (0.5, 0.0), (0.2, 0.0), (0.6, 0.0)],
                [0.0, 0.6, 0.0, 0.0, 0.1, 0.0, 0.1, 0.0], 0.4, 1.0, 0.2, (0.2, -0.4)),
            Self::WaI => row(InsideForward, &[Mix, Push],
                [(0.2, 0.2), (0.9, 0.9), (0.1, 0.1), (1.0, 0.8)],
                [0.0, 0.0, 0.0, -0.5, 0.3, 0.3, 0.6, 0.0], 0.35, 1.15, 0.65, (0.3, -0.3)),
            Self::WaT => row(Winger, &[Mix, Push],
                [(0.2, -0.3), (0.8, -0.3), (0.1, -0.2), (1.0, -0.2)],
                [0.0, 0.0, 0.0, 0.5, 0.4, 0.5, -0.2, 0.0], 0.4, 1.15, 0.45, (0.4, -0.3)),
            Self::StF => row(Striker, &[Push], [(0.3, 0.0), (1.2, 0.0), (0.2, 0.0), (1.0, 0.0)],
                [-0.2, -0.2, 0.0, 0.0, 0.0, 0.0, 0.8, -0.3], 0.25, 0.9, 0.7, (0.0, -0.4)),
            Self::StT => row(Striker, &[Mix, Push],
                [(0.2, 0.0), (1.1, 0.0), (0.1, 0.0), (0.6, 0.0)],
                [0.0, -0.1, 0.0, 0.0, -0.3, 0.0, 0.1, 0.6], 0.3, 1.0, 0.25, (0.0, -0.2)),
        }
    }
}

/// Spec 03 §5.2's global duty deltas: attack-phase band, transition band, recovery,
/// run-rate and load factors, and the risk logit on progressive passes, dribbles and
/// shots.
struct DutyDelta {
    attack: f64,
    transition: f64,
    recovery: f64,
    runs: f64,
    load: f64,
    risk: f64,
}

impl Duty {
    pub const ALL: [Self; 3] = [Self::Hold, Self::Mix, Self::Push];

    pub fn key(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Mix => "mix",
            Self::Push => "push",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|duty| duty.key().eq_ignore_ascii_case(text))
    }

    fn delta(self) -> DutyDelta {
        match self {
            Self::Hold => DutyDelta {
                attack: -0.6,
                transition: -0.5,
                recovery: 0.2,
                runs: 0.5,
                load: 0.9,
                risk: -0.1,
            },
            Self::Mix => DutyDelta {
                attack: 0.0,
                transition: 0.0,
                recovery: 0.0,
                runs: 1.0,
                load: 1.0,
                risk: 0.0,
            },
            Self::Push => DutyDelta {
                attack: 0.6,
                transition: 0.7,
                recovery: -0.2,
                runs: 1.5,
                load: 1.12,
                risk: 0.1,
            },
        }
    }
}

/// A slot's role and duty in a plan.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SlotRole {
    pub role: RoleId,
    pub duty: Duty,
}

impl SlotRole {
    /// The default role of a slot drawn for `family`, at its default duty.
    pub fn default_for(family: Role) -> Self {
        let role = RoleId::default_for(family);
        Self { role, duty: role.default_duty() }
    }

    /// A slot's default: the role its shapes were drawn for, at that role's default duty.
    pub fn anchor_of(slot: &SlotDef) -> Self {
        Self { role: slot.anchor, duty: slot.anchor.default_duty() }
    }

    /// Whether the slot may hold this role at this duty.
    pub fn fits(self, slot: &SlotDef) -> bool {
        RoleId::allowed_in(slot).contains(&self.role) && self.role.duties().contains(&self.duty)
    }

    /// The slot played in this role and duty. Shapes and recovery move by the spec's
    /// difference from the slot's own default role and duty (the formation tables were
    /// drawn for those); logits, load and runs by the difference from the default role of
    /// the family the slot now plays in (the engine's family values are that role's).
    fn apply(self, def: &SlotDef) -> SlotDef {
        let slot_default = Self::anchor_of(def);
        // A slot drawn for its family's default role plays the table as it is; one drawn
        // for another role (a wing-back) takes that role's play from the family's.
        if self == slot_default && def.anchor == RoleId::default_for(def.role) {
            return *def;
        }
        let (new, old) = (self.role.spec(), slot_default.role.spec());
        let family = RoleId::default_for(new.family).spec();
        let (duty, old_duty) = (self.duty.delta(), slot_default.duty.delta());
        let inward = match def.side {
            Side::Left => 1.0,
            Side::Right => -1.0,
            Side::Centre => 0.0,
        };
        let shift = |(band, lane): (f64, f64), k: usize, duty_band: f64| {
            // No net shift keeps the table's point exactly (a wing-back in his own slot).
            let moved = new.shifts[k].0 - old.shifts[k].0 + duty_band;
            let band = if moved == 0.0 {
                band
            } else {
                band + new.shifts[k].0 - old.shifts[k].0 + duty_band
            };
            let lane = lane + inward * (new.shifts[k].1 - old.shifts[k].1);
            (band.clamp(0.0, 5.0), lane.clamp(0.0, 4.0))
        };
        let recovery = if def.role == Keeper {
            def.recovery
        } else {
            let moved = new.recovery - old.recovery + duty.recovery - old_duty.recovery;
            (def.recovery + moved).clamp(0.10, 0.95)
        };
        let mut logit = [0.0; 8];
        for (k, value) in logit.iter_mut().enumerate() {
            *value = new.logit[k] - family.logit[k];
        }
        for k in [1, 5, 6] {
            logit[k] += duty.risk - old_duty.risk;
        }
        let family_default = self.role == RoleId::default_for(new.family);
        SlotDef {
            role: new.family,
            build: shift(def.build, 0, 0.0),
            attack: shift(def.attack, 1, duty.attack - old_duty.attack),
            defence: shift(def.defence, 2, 0.0),
            transition: shift(def.transition, 3, duty.transition - old_duty.transition),
            recovery,
            tune: Tune {
                logit,
                load: new.load / family.load * duty.load / old_duty.load,
                runs: (!family_default).then_some(new.runs),
                run_scale: duty.runs / old_duty.runs,
                // FB-W's overlap rate (OV .6) is his job at any duty; FB-O's only on Push.
                overlap: self.role == RoleId::FbW
                    || self.role == RoleId::FbO && self.duty == Duty::Push,
                target: self.role == RoleId::StT,
                track: new.track - old.track,
                depth: new.depth - old.depth,
            },
            ..*def
        }
    }
}

/// The plan's role and duty for each slot (spec 03 §5.2), `None` for the slot's
/// default. They take effect under engine rules revision 7, and their tracking share and
/// recovery depth under 8.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct Roles(pub [Option<SlotRole>; 11]);

impl Roles {
    pub fn is_default(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    /// Every named role fits its slot in `formation` at a duty it allows.
    pub fn valid(&self, formation: Formation) -> bool {
        self.0
            .iter()
            .zip(formation.slots())
            .all(|(choice, def)| choice.is_none_or(|c| c.fits(def)))
    }

    /// The role and duty a slot plays: the named one, or the slot's default.
    pub fn of(&self, formation: Formation, slot: usize) -> SlotRole {
        let def = &formation.slots()[slot];
        self.0[slot].filter(|c| c.fits(def)).unwrap_or(SlotRole::anchor_of(def))
    }
}

/// The slot's in-possession target with the instructions that reassign it. Overlap
/// left is an assignment, not only a run: with the ball in the opponent's half the
/// left-back (slot 1) holds a higher, touchline position (spec 01 §4: instructions
/// change assignments and leave exposed states). An overlapping full-back (FB-O) does
/// the same on his own flank.
pub fn in_possession(index: usize, slot: &SlotDef, plan: &Plan, phase: Phase, ball: Pt) -> Pt {
    in_possession_at(&ShapeFrame::new(plan, phase, ball, 0), index, slot, plan)
}

/// `in_possession` for the ball and phase of `shape`.
pub(super) fn in_possession_at(shape: &ShapeFrame, index: usize, slot: &SlotDef, plan: &Plan) -> Pt {
    let own = shape.target(slot);
    let ball = shape.ball;
    let overlap = slot.role == FullBack && (slot.tune.overlap || plan.overlap_left && index == 1);
    if overlap && ball.x >= 45.0 {
        let push = ((ball.x - 45.0) / 15.0).min(1.0);
        let touchline = 4.0 + (1.0 - push) * 6.0;
        let y = if slot.side == Side::Right {
            own.y.max(super::geom::WIDTH - touchline)
        } else {
            own.y.min(touchline)
        };
        return Pt::new(own.x + 10.0 * push, y);
    }
    own
}

/// The lanes of the own half a defender covers when possession is lost (engine's
/// exposed states): full-backs their flank and half-space, centre-backs their side of
/// the middle, a holder or central centre-back the middle. Others cover nothing.
pub fn covers(slot: &SlotDef) -> &'static [u8] {
    match (slot.role, slot.side) {
        (FullBack, Side::Left) => &[0, 1],
        (FullBack, _) => &[3, 4],
        (CentreBack, Side::Left) => &[1, 2],
        (CentreBack, Side::Right) => &[2, 3],
        (CentreBack | Holder, _) => &[2],
        _ => &[],
    }
}

/// A covering defender is caught upfield when he is more than 2 m ahead of the ball as
/// possession is lost: his lanes of the own half are open (bands 0-2).
pub fn caught_ahead(at: Pt, ball: Pt) -> bool {
    at.x > ball.x + 2.0
}

const fn slot(
    label: &'static str,
    role: Role,
    side: Side,
    shapes: [(f64, f64); 4],
    recovery: f64,
) -> SlotDef {
    SlotDef {
        label,
        role,
        side,
        build: shapes[0],
        attack: shapes[1],
        defence: shapes[2],
        transition: shapes[3],
        recovery,
        anchor: RoleId::default_for(role),
        tune: Tune::NEUTRAL,
    }
}

/// A slot drawn for a role other than its family's default (a back three's wing-backs
/// and outer centre-backs).
const fn slot_as(
    label: &'static str,
    role: Role,
    side: Side,
    shapes: [(f64, f64); 4],
    recovery: f64,
    anchor: RoleId,
) -> SlotDef {
    SlotDef { anchor, ..slot(label, role, side, shapes, recovery) }
}

use Role::*;
use Side::*;

const GK: SlotDef = slot("GK", Keeper, Centre, [(0.3, 2.0), (0.9, 2.0), (0.0, 2.0), (0.6, 2.0)], 1.0);
const LB: SlotDef =
    slot("LB", FullBack, Left, [(1.3, 0.2), (3.7, 0.2), (1.0, 0.4), (2.6, 0.2)], 0.55);
const LCB: SlotDef =
    slot("LCB", CentreBack, Left, [(0.9, 1.1), (1.8, 1.3), (0.8, 1.5), (1.4, 1.3)], 0.85);
const RCB: SlotDef =
    slot("RCB", CentreBack, Right, [(0.9, 2.9), (1.8, 2.7), (0.8, 2.5), (1.4, 2.7)], 0.85);
const RB: SlotDef =
    slot("RB", FullBack, Right, [(1.3, 3.8), (3.7, 3.8), (1.0, 3.6), (2.6, 3.8)], 0.55);

static F433: [SlotDef; 11] = [
    GK,
    LB,
    LCB,
    RCB,
    RB,
    slot("DM", Holder, Centre, [(1.1, 2.0), (2.0, 2.0), (1.7, 2.0), (2.1, 2.0)], 0.9),
    slot("LCM", Midfielder, Left, [(2.0, 1.3), (3.8, 1.4), (2.1, 1.4), (3.3, 1.4)], 0.6),
    slot("RCM", Midfielder, Right, [(2.0, 2.7), (3.7, 2.6), (2.1, 2.6), (3.2, 2.6)], 0.65),
    slot("LW", InsideForward, Left, [(2.8, 0.2), (4.3, 0.9), (2.2, 0.4), (4.2, 0.4)], 0.4),
    slot("ST", Striker, Centre, [(3.4, 2.0), (4.7, 2.0), (3.1, 2.0), (4.6, 2.0)], 0.3),
    slot("RW", InsideForward, Right, [(2.8, 3.8), (4.3, 3.1), (2.2, 3.6), (4.2, 3.6)], 0.4),
];

static F4231: [SlotDef; 11] = [
    GK,
    LB,
    LCB,
    RCB,
    RB,
    slot("LDM", Midfielder, Left, [(1.5, 1.6), (3.4, 1.5), (1.8, 1.5), (2.4, 1.6)], 0.75),
    slot("RDM", Holder, Right, [(1.5, 2.4), (2.0, 2.4), (1.7, 2.1), (2.1, 2.4)], 0.9),
    slot("LAM", InsideForward, Left, [(2.6, 1.0), (4.0, 1.2), (2.0, 0.4), (4.2, 1.0)], 0.45),
    slot("CAM", Creator, Centre, [(2.6, 2.0), (3.9, 2.0), (2.8, 2.0), (4.0, 2.0)], 0.4),
    slot("RAM", Winger, Right, [(2.8, 3.8), (4.4, 3.9), (2.0, 3.6), (4.4, 3.7)], 0.4),
    slot("ST", Striker, Centre, [(3.5, 2.0), (4.8, 2.0), (3.3, 2.0), (4.7, 2.0)], 0.3),
];

/// The 4-2-3-1 before rules revision 3: a touchline winger on the left.
static F4231_R2: [SlotDef; 11] = [
    GK,
    LB,
    LCB,
    RCB,
    RB,
    slot("LDM", Midfielder, Left, [(1.5, 1.6), (3.4, 1.5), (1.8, 1.5), (2.4, 1.6)], 0.75),
    slot("RDM", Holder, Right, [(1.5, 2.4), (2.0, 2.4), (1.7, 2.1), (2.1, 2.4)], 0.9),
    slot("LAM", Winger, Left, [(2.6, 0.3), (4.0, 0.3), (2.0, 0.4), (4.2, 0.4)], 0.45),
    slot("CAM", Creator, Centre, [(2.6, 2.0), (3.9, 2.0), (2.8, 2.0), (4.0, 2.0)], 0.4),
    slot("RAM", InsideForward, Right, [(2.8, 3.7), (4.3, 3.1), (2.0, 3.6), (4.3, 3.6)], 0.4),
    slot("ST", Striker, Centre, [(3.5, 2.0), (4.8, 2.0), (3.3, 2.0), (4.7, 2.0)], 0.3),
];

static F442: [SlotDef; 11] = [
    GK,
    LB,
    LCB,
    RCB,
    RB,
    slot("LM", InsideForward, Left, [(2.3, 0.8), (4.0, 1.1), (2.0, 0.4), (3.9, 0.8)], 0.5),
    slot("LCM", Midfielder, Left, [(1.9, 1.5), (3.6, 1.5), (1.9, 1.5), (3.0, 1.5)], 0.7),
    slot("RCM", Holder, Right, [(1.9, 2.5), (2.8, 2.5), (1.7, 2.1), (2.8, 2.5)], 0.8),
    slot("RM", Winger, Right, [(2.3, 3.8), (4.0, 3.7), (2.0, 3.6), (3.9, 3.6)], 0.5),
    slot("LS", Striker, Left, [(3.4, 1.6), (4.7, 1.6), (3.0, 1.6), (4.6, 1.6)], 0.3),
    slot("RS", Striker, Right, [(3.4, 2.4), (4.7, 2.4), (3.0, 2.4), (4.6, 2.4)], 0.3),
];

/// The 4-4-2 before rules revision 3: touchline wingers on both flanks.
static F442_R2: [SlotDef; 11] = [
    GK,
    LB,
    LCB,
    RCB,
    RB,
    slot("LM", Winger, Left, [(2.3, 0.2), (4.0, 0.3), (2.0, 0.4), (3.9, 0.4)], 0.5),
    slot("LCM", Midfielder, Left, [(1.9, 1.5), (3.6, 1.5), (1.9, 1.5), (3.0, 1.5)], 0.7),
    slot("RCM", Holder, Right, [(1.9, 2.5), (2.8, 2.5), (1.9, 2.5), (2.8, 2.5)], 0.8),
    slot("RM", Winger, Right, [(2.3, 3.8), (4.0, 3.7), (2.0, 3.6), (3.9, 3.6)], 0.5),
    slot("LS", Striker, Left, [(3.4, 1.6), (4.7, 1.6), (3.0, 1.6), (4.6, 1.6)], 0.3),
    slot("RS", Striker, Right, [(3.4, 2.4), (4.7, 2.4), (3.0, 2.4), (4.6, 2.4)], 0.3),
];

// Back threes (spec 03 §5.1): the wing-backs give the width, in slots 1 and 4 where a
// back four has its full-backs, and drop into a back five without the ball; the outer
// centre-backs step into the half-spaces to build, the middle one (slot 5) holds.
const LWB: SlotDef = slot_as("LWB", FullBack, Left,
    [(2.0, 0.2), (4.1, 0.2), (1.2, 0.3), (3.3, 0.2)], 0.45, RoleId::FbW);
const RWB: SlotDef = slot_as("RWB", FullBack, Right,
    [(2.0, 3.8), (4.1, 3.8), (1.2, 3.7), (3.3, 3.8)], 0.45, RoleId::FbW);
const LCB3: SlotDef = slot_as("LCB", CentreBack, Left,
    [(1.1, 0.8), (1.9, 1.0), (0.85, 1.1), (1.4, 1.0)], 0.8, RoleId::CbW);
const RCB3: SlotDef = slot_as("RCB", CentreBack, Right,
    [(1.1, 3.2), (1.9, 3.0), (0.85, 2.9), (1.4, 3.0)], 0.8, RoleId::CbW);
const CB3: SlotDef =
    slot("CB", CentreBack, Centre, [(0.9, 2.0), (1.5, 2.0), (0.75, 2.0), (1.2, 2.0)], 0.85);

/// 3-4-3: a box-to-box midfielder and a holder in front of the three, inside forwards
/// in the half-spaces outside the striker (build 3-2, attack 3-2-5 with the two central
/// midfielders as the 2, defence 5-2-3).
static F343: [SlotDef; 11] = [
    GK,
    LWB,
    LCB3,
    RCB3,
    RWB,
    CB3,
    slot("LCM", Midfielder, Left, [(1.8, 1.5), (2.7, 1.6), (1.9, 1.5), (2.7, 1.5)], 0.65),
    slot("RCM", Holder, Right, [(1.6, 2.5), (2.2, 2.5), (1.8, 2.4), (2.2, 2.5)], 0.9),
    slot("LW", InsideForward, Left, [(2.8, 0.9), (4.3, 1.1), (2.3, 0.8), (4.2, 0.9)], 0.4),
    slot("ST", Striker, Centre, [(3.4, 2.0), (4.7, 2.0), (3.1, 2.0), (4.6, 2.0)], 0.3),
    slot("RW", InsideForward, Right, [(2.8, 3.1), (4.3, 2.9), (2.3, 3.2), (4.2, 3.1)], 0.4),
];

/// 3-5-2: a holder and two box-to-box midfielders behind two strikers.
static F352: [SlotDef; 11] = [
    GK,
    LWB,
    LCB3,
    RCB3,
    RWB,
    CB3,
    slot("DM", Holder, Centre, [(1.4, 2.0), (2.1, 2.0), (1.7, 2.0), (2.1, 2.0)], 0.9),
    slot("LCM", Midfielder, Left, [(2.1, 1.3), (3.9, 1.3), (2.0, 1.3), (3.4, 1.4)], 0.6),
    slot("RCM", Midfielder, Right, [(2.1, 2.7), (3.8, 2.7), (2.0, 2.7), (3.3, 2.6)], 0.65),
    slot("LS", Striker, Left, [(3.3, 1.6), (4.7, 1.6), (3.0, 1.6), (4.6, 1.6)], 0.3),
    slot("RS", Striker, Right, [(3.3, 2.4), (4.7, 2.4), (3.0, 2.4), (4.6, 2.4)], 0.3),
];

/// 5-3-2: the 3-5-2's personnel set deeper, wing-backs in the back line and a flatter
/// three in midfield (5-3-2 → 3-4-3 in possession).
static F532: [SlotDef; 11] = [
    GK,
    slot_as("LWB", FullBack, Left, [(1.7, 0.2), (3.8, 0.2), (1.05, 0.45), (3.0, 0.2)], 0.55,
        RoleId::FbW),
    slot_as("LCB", CentreBack, Left, [(1.1, 0.8), (1.8, 1.0), (0.8, 1.1), (1.3, 1.0)], 0.85,
        RoleId::CbW),
    slot_as("RCB", CentreBack, Right, [(1.1, 3.2), (1.8, 3.0), (0.8, 2.9), (1.3, 3.0)], 0.85,
        RoleId::CbW),
    slot_as("RWB", FullBack, Right, [(1.7, 3.8), (3.8, 3.8), (1.05, 3.55), (3.0, 3.8)], 0.55,
        RoleId::FbW),
    slot("CB", CentreBack, Centre, [(0.9, 2.0), (1.4, 2.0), (0.7, 2.0), (1.1, 2.0)], 0.9),
    slot("DM", Holder, Centre, [(1.4, 2.0), (2.0, 2.0), (1.6, 2.0), (2.0, 2.0)], 0.9),
    slot("LCM", Midfielder, Left, [(2.0, 1.3), (4.0, 1.4), (1.8, 1.2), (3.3, 1.3)], 0.65),
    slot("RCM", Midfielder, Right, [(2.0, 2.7), (3.6, 2.7), (1.8, 2.8), (3.0, 2.7)], 0.7),
    slot("LS", Striker, Left, [(3.3, 1.6), (4.6, 1.6), (2.9, 1.6), (4.5, 1.6)], 0.3),
    slot("RS", Striker, Right, [(3.3, 2.4), (4.6, 2.4), (2.9, 2.4), (4.5, 2.4)], 0.3),
];

/// What a manager submits for a v2 match: the slice's formations and instructions.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Plan {
    pub formation: Formation,
    /// T12 defensive line, −1 (deep) .. +1 (very high), bands.
    pub line: f64,
    /// T13 press intensity, 0..1.
    pub press: f64,
    /// T1 build-up directness, −2..+2 notches (+0.35 logit per notch on band-skipping passes).
    pub directness: i8,
    /// T15 counter-press window in seconds (0 = off).
    pub counter_press_s: f64,
    /// Left-back overlaps beyond the left winger when the run is viable (PLAN §13).
    pub overlap_left: bool,
    /// Long throws into the box from the attacking third (spec 03 F1, routine L1).
    pub long_throw: bool,
    /// Throw-in defence: two players guard the near post against long throws.
    pub near_post_counter: bool,
    /// Long-throw routine L3: the taker releases short when the box is crowded.
    pub short_release: bool,
    /// Ranked set-piece takers (spec 03 §5.5). Empty lists leave the choice to the
    /// engine's automatic pick.
    #[serde(default, skip_serializing_if = "Takers::is_empty")]
    pub takers: Takers,
    /// Set-piece routines and defensive setups (spec 03 §5.5); they take effect under
    /// engine rules revision 5.
    #[serde(default, skip_serializing_if = "SetPlays::is_default")]
    pub set_plays: SetPlays,
    /// Roles and duties by slot (spec 03 §5.2); they take effect under engine rules
    /// revision 7.
    #[serde(default, skip_serializing_if = "Roles::is_default")]
    pub roles: Roles,
    /// Team instructions (spec 03 §5.3). All zero plays exactly as before them.
    #[serde(default, skip_serializing_if = "Instructions::is_default")]
    pub instructions: Instructions,
    /// How far the club has taken up the idea families and their counters (spec 03 §5.12);
    /// they take effect under engine rules revision 19.
    #[serde(default, skip_serializing_if = "Ideas::is_default")]
    pub ideas: Ideas,
}

/// The use of spec 03 §5.12's idea families in one match, and how well the club has
/// rehearsed the counters to them, all in percent. The default plays `long_throw` and
/// `counter_press_s` every time and a near-post guard that always holds, as every plan did
/// before revision 19.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Ideas {
    /// F1: the share of the deep throw-ins in range thrown long, with `long_throw` on.
    pub throws: u8,
    /// F2: the share of the balls lost in midfield or beyond that are pressed at once,
    /// with `counter_press_s` on.
    pub presses: u8,
    /// How often the near-post guard and the men at the edge of the box take up their
    /// places against a long throw, with `near_post_counter` on.
    pub guard: u8,
    /// The answer to a counter-press: two men ready to be found the moment the ball is won.
    pub outlets: bool,
    /// How often they are where they should be, with `outlets` on.
    pub outlet: u8,
}

impl Default for Ideas {
    fn default() -> Self {
        Self { throws: 100, presses: 100, guard: 100, outlets: false, outlet: 100 }
    }
}

impl Ideas {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn valid(&self) -> bool {
        [self.throws, self.presses, self.guard, self.outlet].into_iter().all(|share| share <= 100)
    }
}


/// Spec 03 §5.3's team instructions, in UI notches: T2-T6, T10, T16-T20, and T14's
/// press triggers. Zero (and the default trigger set) is the Balanced default, and
/// each notch moves one engine parameter by the spec's amount.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Instructions {
    /// T2 tempo: −1 slower, +1 higher.
    pub tempo: i8,
    /// T3 width in possession: −2 narrow … +2 wide.
    pub width: i8,
    /// T4 shooting: −1 work the ball into the box, +1 shoot on sight.
    pub shooting: i8,
    /// T5 crossing: −1 work it to the by-line, +1 cross early.
    pub crossing: i8,
    /// T6 risk: −2 cautious … +2 adventurous.
    pub risk: i8,
    /// T10 counter on regain: −1 keep the ball, +1 go forward at once.
    pub counter: i8,
    /// T16 compactness out of possession: −1 stretched, +1 compact.
    pub compact: i8,
    /// T19 force play: −1 show them wide, +1 show them inside.
    pub funnel: i8,
    /// T18 tackling: −1 stay on your feet, +1 get stuck in.
    pub tackling: i8,
    /// T17 marking in open play: −1 zonal, +1 man-oriented (0 is the engine's mix).
    pub marking: i8,
    /// T20 offside trap: 1 steps up on a ball to a runner (with a line of 0 or higher).
    pub trap: i8,
    /// T14: the moments that send the press.
    pub triggers: Triggers,
}

/// T14 press triggers (spec 03 §5.3): moments that make the nearest players go to the
/// ball, on top of the press's own rate. Each one on presses more at that moment, at the
/// price of legs and of the cover the pressers leave; each one off saves both and lets the
/// opponent build. The default set is the engine's own: a back pass, a keeper or
/// centre-back on the ball, and the ball by the touchline.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Triggers {
    pub back_pass: bool,
    /// A keeper or centre-back on the ball (spec 03's `GKPass`).
    pub keeper: bool,
    pub touchline: bool,
    /// A receiver who had to take it with his back to goal (spec 03's `PoorTouch`).
    pub back_to_goal: bool,
    /// A carrier who is slower than the nearest of us (spec 03's `SlowCarrier`).
    pub slow_carrier: bool,
}

impl Default for Triggers {
    fn default() -> Self {
        Self {
            back_pass: true,
            keeper: true,
            touchline: true,
            back_to_goal: false,
            slow_carrier: false,
        }
    }
}

impl Triggers {
    /// Choice-free logit each trigger adds to the press's engage chance. *Prior* for the
    /// two the engine did not have.
    pub const BACK_PASS: f64 = 1.2;
    pub const KEEPER: f64 = 0.8;
    pub const TOUCHLINE: f64 = 0.6;
    pub const BACK_TO_GOAL: f64 = 0.9;
    pub const SLOW_CARRIER: f64 = 0.7;

    /// The triggers as (key, on) pairs, in the order the CLI and the board show them.
    pub fn list(self) -> [(&'static str, bool); 5] {
        [
            ("back-pass", self.back_pass),
            ("keeper", self.keeper),
            ("touchline", self.touchline),
            ("back-to-goal", self.back_to_goal),
            ("slow-carrier", self.slow_carrier),
        ]
    }

    /// The set from CLI keys, e.g. `back-pass+back-to-goal`, or `none`.
    pub fn parse(text: &str) -> Option<Self> {
        let mut out = Self {
            back_pass: false,
            keeper: false,
            touchline: false,
            back_to_goal: false,
            slow_carrier: false,
        };
        if text.eq_ignore_ascii_case("none") {
            return Some(out);
        }
        for key in text.split('+') {
            match key.trim().to_ascii_lowercase().as_str() {
                "back-pass" => out.back_pass = true,
                "keeper" => out.keeper = true,
                "touchline" => out.touchline = true,
                "back-to-goal" => out.back_to_goal = true,
                "slow-carrier" => out.slow_carrier = true,
                _ => return None,
            }
        }
        Some(out)
    }

    /// `back-pass+keeper+touchline` (the default), or `none`.
    pub fn key(self) -> String {
        let on: Vec<&str> = self.list().iter().filter(|(_, on)| *on).map(|(k, _)| *k).collect();
        if on.is_empty() { "none".into() } else { on.join("+") }
    }
}

impl Instructions {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Clamps each notch to its range.
    pub fn clamped(self) -> Self {
        Self {
            tempo: self.tempo.clamp(-1, 1),
            width: self.width.clamp(-2, 2),
            shooting: self.shooting.clamp(-1, 1),
            crossing: self.crossing.clamp(-1, 1),
            risk: self.risk.clamp(-2, 2),
            counter: self.counter.clamp(-1, 1),
            compact: self.compact.clamp(-1, 1),
            funnel: self.funnel.clamp(-1, 1),
            tackling: self.tackling.clamp(-1, 1),
            marking: self.marking.clamp(-1, 1),
            trap: self.trap.clamp(0, 1),
            triggers: self.triggers,
        }
    }

    /// T2 `time_cost_mult`: the price of time in the carrier's utility.
    pub fn time_cost(self) -> f64 {
        match self.tempo {
            ..=-1 => 0.85,
            0 => 1.0,
            _ => 1.2,
        }
    }

    /// T2: a high tempo releases the ball sooner, so each on-ball action takes less time
    /// and the defence has less of it to set; a slow one gives it more. *Prior.*
    pub fn action_time(self) -> f64 {
        match self.tempo {
            ..=-1 => 1.08,
            0 => 1.0,
            _ => 0.92,
        }
    }

    /// T2's cost: a high tempo's carrier feels pressure more (the pressure term of the
    /// decision temperature ×1.35). A slow tempo gets no better decisions for it. *Prior.*
    pub fn haste(self) -> f64 {
        if self.tempo > 0 { 1.35 } else { 1.0 }
    }

    /// Spec 03's `load_mult` tempo terms (+0.15 high, −0.10 slow) and its +0.08 for
    /// getting stuck in.
    pub fn load(self) -> f64 {
        let tempo = match self.tempo {
            ..=-1 => 0.9,
            0 => 1.0,
            _ => 1.15,
        };
        if self.tackling > 0 { tempo + 0.08 } else { tempo }
    }

    /// T3 `width_scale`: lane offsets from the centre in possession, 0.8 … 1.2.
    pub fn width_scale(self) -> f64 {
        1.0 + 0.1 * f64::from(self.width)
    }

    /// How an opposing block's lanes scale against this attack's width (T3): it squeezes
    /// in three-quarters of the way against a narrow attack, since nobody is outside to
    /// guard, and follows a wide one a quarter of the way, keeping the middle first.
    pub fn block_width(self) -> f64 {
        let s = self.width_scale();
        if s < 1.0 { 1.0 + 0.75 * (s - 1.0) } else { 1.0 + 0.25 * (s - 1.0) }
    }

    /// T4 `shot_logit_out`: choice logit on shots from outside the box.
    pub fn shot_logit_out(self) -> f64 {
        match self.shooting {
            ..=-1 => -0.6,
            0 => 0.0,
            _ => 0.8,
        }
    }

    /// T5 `cross_logit`: choice logit on crosses.
    pub fn cross_logit(self) -> f64 {
        match self.crossing {
            ..=-1 => -0.5,
            0 => 0.0,
            _ => 0.6,
        }
    }

    /// T5: the deepest point (m from own goal line) a cross is considered from. Early
    /// crosses come from up to 40 m out; working it to the by-line waits for the box.
    pub fn cross_from(self) -> f64 {
        match self.crossing {
            ..=-1 => 82.0,
            0 => 72.0,
            _ => 64.0,
        }
    }

    /// T6 `risk_rho` (±1 at ±2 notches) as the loss weight `w_fail = 1 − 0.25ρ`.
    pub fn fail_weight(self) -> f64 {
        1.0 - 0.25 * f64::from(self.risk) / 2.0
    }

    /// T10 `trans_fwd`: choice logit on forward passes in the first 4 s after a regain.
    pub fn counter_logit(self) -> f64 {
        match self.counter {
            ..=-1 => -0.4,
            0 => 0.0,
            _ => 0.5,
        }
    }

    /// Before rules 10, the chance a wide forward starts a counter run at a decision in
    /// transition (0.7). T10 moved it the wrong way: countering made fewer runs.
    pub fn counter_run_cut(self) -> f64 {
        match self.counter {
            ..=-1 => 0.85,
            0 => 0.7,
            _ => 0.5,
        }
    }

    /// From rules 10, the chance a wide forward starts a counter run at a decision in
    /// transition: T10's counter makes more of them, keeping the ball fewer. The default
    /// is the old rate.
    pub fn counter_run_share(self) -> f64 {
        match self.counter {
            ..=-1 => 0.5,
            0 => 0.7,
            _ => 0.85,
        }
    }

    /// T10's cost, in metres: to counter, the forwards stay upfield out of possession
    /// (+6 m). Dropping them to keep the ball cost 0.06 xG for nothing, so they don't.
    pub fn forwards_hold(self) -> f64 {
        match self.counter {
            ..=-1 => 0.0,
            0 => 0.0,
            _ => 6.0,
        }
    }

    /// T16: the gap between the defending lines, ×(1 − 0.12c).
    pub fn line_gaps(self) -> f64 {
        1.0 - 0.12 * f64::from(self.compact)
    }

    /// T16: the block's shift across to the ball's side, ×(1 + 0.3c), and from rules 19
    /// ×(1 + 0.25c).
    pub fn shift_across(self, rules: u8) -> f64 {
        let across = if rules >= IDEAS_RULES { 0.25 } else { 0.3 };
        1.0 + across * f64::from(self.compact)
    }

    /// T16 from rules 19: how far each man comes in from the flanks, as a share of his way to
    /// the middle. Until then a compact block only slid further to the ball, which left the
    /// far side open and gained nothing in the middle: 0.09 expected goals a match worse
    /// than the default against anybody, and a stretched one 0.04 better.
    pub fn narrowed(self, rules: u8) -> f64 {
        if rules >= IDEAS_RULES { 0.08 * f64::from(self.compact) } else { 0.0 }
    }

    /// T19: choice logit an opposing carrier loses on options toward the side we deny.
    pub const FUNNEL_LOGIT: f64 = 0.6;
    /// T19's cost when showing him wide: his options toward the touchline, and his
    /// crosses, gain this success logit. Shown inside, he meets our midfield's numbers, so
    /// the middle needs no extra concession. *Prior.*
    pub const FUNNEL_GIVE: f64 = 0.2;

    /// T18: logit on an opposing carrier's take-ons and contested carries, and on passes
    /// to a man we are within 3 m of (spec 03's +0.03·a duel win, about 0.15 logit near
    /// even, and its `p_attempt`).
    pub fn duel_logit(self) -> f64 {
        -0.15 * f64::from(self.tackling)
    }

    /// T18: the foul hazard in odds. Spec 03's ×(1 + 0.6a) took the cleanest side to
    /// under 5 fouls a match, where Premier League sides commit roughly 8 to 13, so ×0.7
    /// and ×1.35. *Prior.*
    pub fn foul_mult(self) -> f64 {
        match self.tackling {
            ..=-1 => 0.7,
            0 => 1.0,
            _ => 1.35,
        }
    }

    /// T18: card logit on a foul.
    pub fn card_logit(self) -> f64 {
        0.3 * f64::from(self.tackling)
    }

    /// T18: how far a defender beaten in a take-on is left behind, metres.
    pub fn beaten_by(self) -> f64 {
        if self.tackling > 0 { 6.0 } else { 4.0 }
    }

    /// T17 zonal: a marker only takes a man inside this radius of his zonal point (m), so a
    /// man who moves on is handed to the next zone (spec 01 §5.10 `GuardZone`).
    pub fn guard_zone(self) -> Option<f64> {
        (self.marking < 0).then_some(12.0)
    }

    /// T17: how far a defender will be assigned a man (m), and how much nearer another
    /// defender must be before he hands him on: (range, keep ratio, keep margin m).
    pub fn mark_hold(self) -> (f64, f64, f64) {
        if self.marking > 0 { (40.0, 1.7, 3.5) } else { (28.0, 1.4, 2.0) }
    }

    /// T17: the change to a marker's follow weight on his man (0.55, 0.75 on a run), given
    /// how far the man is from our goal line (m). Spec 03's `man_orient` 0.15 is the mix.
    /// Man-oriented follows closer everywhere. Zonal stands off a man in front of the
    /// defensive third and holds its zones inside it, so it gives up ground, not the box.
    pub fn follow_shift(self, depth: f64) -> f64 {
        match self.marking {
            ..=-1 if depth >= 33.0 => -0.35,
            ..=0 => 0.0,
            _ => 0.25,
        }
    }

    /// T17: how tight a marker can get on his man (the separation model's ceiling).
    pub fn tight_cap(self) -> f64 {
        match self.marking {
            ..=-1 => 0.75,
            0 => 0.85,
            _ => 0.92,
        }
    }

    /// T17: how far a covering team-mate can be from a beaten defender (m): a zonal block
    /// keeps its men near one another.
    pub fn cover_radius(self) -> f64 {
        if self.marking < 0 { 15.0 } else { 12.0 }
    }

    /// T17 man-oriented: a team-mate this close to his own man (m) is marking, not
    /// covering, so he does not count as cover for a beaten defender.
    pub fn busy_marking(self) -> Option<f64> {
        (self.marking > 0).then_some(4.0)
    }

    /// T17: the foul hazard on a receiver, ×1.15 in odds for tight man-marking (spec 03:
    /// "foul/card hazard up").
    pub fn marking_foul_mult(self) -> f64 {
        if self.marking > 0 { 1.15 } else { 1.0 }
    }

    /// T17: how far a centre-back steps out with a striker who comes short (m).
    pub fn step_out(self) -> f64 {
        match self.marking {
            ..=-1 => 3.0,
            0 => 6.0,
            _ => 10.0,
        }
    }

    /// T20: whether the trap is sprung. Spec 03 has it only with a line of 0 or higher.
    pub fn traps(self, line: f64) -> bool {
        self.trap > 0 && line >= 0.0
    }

    /// T20's offside logit on a ball to a runner when the trap is sprung.
    pub const TRAP_LOGIT: f64 = 0.8;
    /// The most the line's offside term and the trap add together (logit).
    pub const TRAP_CEIL: f64 = 1.2;
    /// How long the back line steps up while a ball that beat the trap is in flight,
    /// before it turns to chase (s).
    pub const TRAP_STEP: f64 = 1.0;
    /// T20's misstep (spec 03 §5.6 `offside_trap_misstep` = 0.25·(1 − C_back)^1.5): one
    /// defender steps late and plays the runner onside. Back-line cohesion is not modelled
    /// yet, so this is the spec's value at C_back = 0.5.
    pub const TRAP_MISS: f64 = 0.088;

    /// Words for the set notches, e.g. `higher tempo`, `very wide`.
    pub fn labels(self) -> Vec<&'static str> {
        let pick = |n: i8, words: [&'static str; 5]| words[(n.clamp(-2, 2) + 2) as usize];
        [
            pick(self.tempo, ["", "slower tempo", "", "higher tempo", ""]),
            pick(self.width, ["very narrow", "narrow", "", "wide", "very wide"]),
            pick(self.shooting, ["", "work the ball in", "", "shoot on sight", ""]),
            pick(self.crossing, ["", "work it to the by-line", "", "cross early", ""]),
            pick(self.risk, ["very cautious", "cautious", "", "adventurous", "very adventurous"]),
            pick(self.counter, ["", "keep the ball on regain", "", "counter on regain", ""]),
            pick(self.compact, ["", "stretched block", "", "compact block", ""]),
            pick(self.funnel, ["", "show them wide", "", "show them inside", ""]),
            pick(self.tackling, ["", "stay on your feet", "", "get stuck in", ""]),
            pick(self.marking, ["", "zonal marking", "", "man-oriented marking", ""]),
            pick(self.trap, ["", "", "", "offside trap", ""]),
        ]
        .into_iter()
        .chain(self.trigger_labels())
        .filter(|word| !word.is_empty())
        .collect()
    }

    /// Words for the press triggers that differ from the default set.
    fn trigger_labels(self) -> [&'static str; 5] {
        let t = self.triggers;
        let d = Triggers::default();
        let word = |on: bool, default: bool, yes: &'static str, no: &'static str| {
            if on == default { "" } else if on { yes } else { no }
        };
        [
            word(t.back_pass, d.back_pass, "press back passes", "no press on back passes"),
            word(t.keeper, d.keeper, "press the keeper", "no press on the keeper"),
            word(t.touchline, d.touchline, "press at the touchline", "no touchline press"),
            word(t.back_to_goal, d.back_to_goal, "press a man facing his goal", ""),
            word(t.slow_carrier, d.slow_carrier, "press slow carriers", ""),
        ]
    }
}

/// A set piece with its own ranked takers in spec 03 §5.5's book.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetPiece {
    CornerLeft,
    CornerRight,
    /// A free kick in shooting range (spec 01 §5.15: central, within about 32 m).
    FreeKickShot,
    /// A free kick crossed into the box from wide or deeper.
    FreeKickCross,
    Penalty,
    /// A long throw into the box (routine L1); short throws go to the nearest player.
    LongThrow,
}

impl SetPiece {
    pub const ALL: [Self; 6] = [
        Self::CornerLeft,
        Self::CornerRight,
        Self::FreeKickShot,
        Self::FreeKickCross,
        Self::Penalty,
        Self::LongThrow,
    ];

    /// The CLI flag and JSON name.
    pub fn key(self) -> &'static str {
        match self {
            Self::CornerLeft => "corner-left",
            Self::CornerRight => "corner-right",
            Self::FreeKickShot => "free-kick-shot",
            Self::FreeKickCross => "free-kick-cross",
            Self::Penalty => "penalty",
            Self::LongThrow => "long-throw",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CornerLeft => "Corners from the left",
            Self::CornerRight => "Corners from the right",
            Self::FreeKickShot => "Free kicks at goal",
            Self::FreeKickCross => "Free kicks into the box",
            Self::Penalty => "Penalties",
            Self::LongThrow => "Long throws",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.key() == key)
    }

    /// The skill a taker is ranked by: the one the engine resolves the set piece with
    /// (spec 03 §5.5 `score_*`; delivery for corners and crossed free kicks, the
    /// free-kick skill for shots, the penalty skill, the throw).
    pub fn score(self, skills: &Skills) -> f64 {
        match self {
            Self::CornerLeft | Self::CornerRight | Self::FreeKickCross => skills.cross,
            Self::FreeKickShot => skills.free_kick,
            Self::Penalty => skills.penalty,
            Self::LongThrow => skills.long_throw,
        }
    }

    /// How many players the book ranks: five penalty takers (spec 03 §5.5), three for
    /// the rest.
    pub fn depth(self) -> usize {
        if self == Self::Penalty { 5 } else { 3 }
    }
}

/// The set-piece book's ranked takers (spec 03 §5.5): the first listed player on the
/// pitch takes it, so a substitution, injury or red card passes it down the list. A list
/// with no one on the pitch leaves it to the automatic pick.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Takers {
    pub corner_left: [Option<PersonId>; 3],
    pub corner_right: [Option<PersonId>; 3],
    pub free_kick_shot: [Option<PersonId>; 3],
    pub free_kick_cross: [Option<PersonId>; 3],
    pub penalty: [Option<PersonId>; 5],
    pub long_throw: [Option<PersonId>; 3],
}

impl Takers {
    pub fn is_empty(&self) -> bool {
        SetPiece::ALL.into_iter().all(|kind| self.list(kind).iter().all(Option::is_none))
    }

    pub fn list(&self, kind: SetPiece) -> &[Option<PersonId>] {
        match kind {
            SetPiece::CornerLeft => &self.corner_left,
            SetPiece::CornerRight => &self.corner_right,
            SetPiece::FreeKickShot => &self.free_kick_shot,
            SetPiece::FreeKickCross => &self.free_kick_cross,
            SetPiece::Penalty => &self.penalty,
            SetPiece::LongThrow => &self.long_throw,
        }
    }

    fn list_mut(&mut self, kind: SetPiece) -> &mut [Option<PersonId>] {
        match kind {
            SetPiece::CornerLeft => &mut self.corner_left,
            SetPiece::CornerRight => &mut self.corner_right,
            SetPiece::FreeKickShot => &mut self.free_kick_shot,
            SetPiece::FreeKickCross => &mut self.free_kick_cross,
            SetPiece::Penalty => &mut self.penalty,
            SetPiece::LongThrow => &mut self.long_throw,
        }
    }

    /// The ranked players, first choice first.
    pub fn ranked(&self, kind: SetPiece) -> impl Iterator<Item = PersonId> + '_ {
        self.list(kind).iter().flatten().copied()
    }

    /// Replace one list; `None` if it names more players than the book holds or names a
    /// player twice.
    pub fn with(mut self, kind: SetPiece, players: &[PersonId]) -> Option<Self> {
        let list = self.list_mut(kind);
        let distinct = players.iter().enumerate().all(|(i, id)| !players[..i].contains(id));
        if players.len() > list.len() || !distinct {
            return None;
        }
        for (slot, i) in list.iter_mut().zip(0..) {
            *slot = players.get(i).copied();
        }
        Some(self)
    }

    /// Lists in order with no player twice in one list (a gap closes up).
    pub fn valid(&self) -> bool {
        SetPiece::ALL.into_iter().all(|kind| {
            let list = self.list(kind);
            let packed = list.windows(2).all(|pair| pair[0].is_some() || pair[1].is_none());
            let ids: Vec<PersonId> = self.ranked(kind).collect();
            packed && ids.iter().enumerate().all(|(i, id)| !ids[..i].contains(id))
        })
    }
}

/// Corner routines (spec 03 §5.5's library). Each stages the box its own way and aims at
/// its own area; none is free: the six-yard ball is the keeper's to claim, the far post is
/// a long way out, a short corner trades the header for a better angle.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CornerRoutine {
    /// No set routine: the taker's natural delivery to the six-yard area, the best
    /// headers spread across the box.
    #[default]
    Mixed,
    /// C1: an in-swinger into the six-yard box, one man screening the keeper.
    NearPost,
    /// C2: an out-swinger beyond the far post, attacked with staggered runs.
    FarPost,
    /// C3: a near-post flick-on to two runners at the far post.
    Flick,
    /// C4: played short and crossed from a better angle, or worked to the edge.
    Short,
    /// C5: a low ball pulled back to two shooters at the edge of the box.
    PullBack,
    /// C6: three runners break from a stack to the penalty spot, two men blocking.
    Stack,
    /// C8: driven low and hard to the near post or the spot; needs a fine striker of a ball.
    Driven,
}

impl CornerRoutine {
    pub const ALL: [Self; 8] = [
        Self::Mixed,
        Self::NearPost,
        Self::FarPost,
        Self::Flick,
        Self::Short,
        Self::PullBack,
        Self::Stack,
        Self::Driven,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Mixed => "mixed",
            Self::NearPost => "near-post",
            Self::FarPost => "far-post",
            Self::Flick => "flick",
            Self::Short => "short",
            Self::PullBack => "pull-back",
            Self::Stack => "stack",
            Self::Driven => "driven",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mixed => "Mixed deliveries",
            Self::NearPost => "Six-yard in-swinger",
            Self::FarPost => "Far-post out-swinger",
            Self::Flick => "Near-post flick-on",
            Self::Short => "Short corner",
            Self::PullBack => "Edge pull-back",
            Self::Stack => "Stack at the spot",
            Self::Driven => "Low driven",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.key() == key)
    }

    /// Outfielders kept back in the rest defence (spec 03 §5.5 `rd`) against a side that
    /// leaves one man up; each extra man they leave up pins one more back.
    pub fn rest_defence(self) -> u8 {
        match self {
            Self::Mixed | Self::Short | Self::PullBack => 4,
            _ => 3,
        }
    }
}

/// How a side defends corners and crossed free kicks (spec 03 §5.5's setups).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Marking {
    /// Defenders hold zones across the six-yard line and the spot and attack the ball.
    #[default]
    Zonal,
    /// Every attacker in the box has a man; nobody holds the space.
    Man,
    /// Three zonal guards on the six-yard line, the best headers man-marked.
    Hybrid,
}

impl Marking {
    pub const ALL: [Self; 3] = [Self::Zonal, Self::Man, Self::Hybrid];

    pub fn key(self) -> &'static str {
        match self {
            Self::Zonal => "zonal",
            Self::Man => "man",
            Self::Hybrid => "hybrid",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Zonal => "Zonal",
            Self::Man => "Man to man",
            Self::Hybrid => "Hybrid",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.key() == key)
    }
}

/// The free-kick book's choice for one zone class (spec 03 §5.5).
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FreeKickChoice {
    /// The taker decides: a good striker of a ball shoots more often.
    #[default]
    Auto,
    Shoot,
    Cross,
    /// Worked short: a lay-off for a shot from a new angle, or keep the ball.
    Short,
}

impl FreeKickChoice {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Shoot, Self::Cross, Self::Short];

    pub fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Shoot => "shoot",
            Self::Cross => "cross",
            Self::Short => "short",
        }
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == key)
    }
}

/// The routines and defensive setups in a plan's set-piece book (spec 03 §5.5). The
/// default is the engine's behaviour before routines: mixed corner deliveries, zonal
/// marking with one man up, the taker's choice at free kicks, long throws to the near post.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct SetPlays {
    pub corner: CornerRoutine,
    /// C7: take a corner at once when the defence is not yet set.
    pub quick_corners: bool,
    pub marking: Marking,
    /// Outfielders left upfield at the other side's corners, for the counter (0-2).
    pub left_up: u8,
    /// Defenders on the posts at the other side's corners (0-2).
    pub post_guards: u8,
    /// Free kicks in shooting range.
    pub free_kick_range: FreeKickChoice,
    /// Free kicks out wide or too far out to shoot, in crossing range.
    pub free_kick_wide: FreeKickChoice,
    /// L2: long throws aimed beyond the far post rather than at the near post.
    pub throw_far_post: bool,
}

impl Default for SetPlays {
    fn default() -> Self {
        Self {
            corner: CornerRoutine::Mixed,
            quick_corners: false,
            marking: Marking::Zonal,
            left_up: 1,
            post_guards: 0,
            free_kick_range: FreeKickChoice::Auto,
            free_kick_wide: FreeKickChoice::Auto,
            throw_far_post: false,
        }
    }
}

impl SetPlays {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The ranges the engine accepts; a shot is not a choice for a wide free kick.
    pub fn valid(&self) -> bool {
        self.left_up <= 2 && self.post_guards <= 2 && self.free_kick_wide != FreeKickChoice::Shoot
    }

    /// The non-default parts, for a plan's summary.
    pub fn summary(&self) -> Vec<String> {
        let mut parts = Vec::new();
        if self.corner != CornerRoutine::Mixed {
            parts.push(format!("corners: {}", self.corner.label().to_lowercase()));
        }
        if self.quick_corners {
            parts.push("quick corners".to_string());
        }
        if self.marking != Marking::Zonal {
            parts.push(format!("{} marking", self.marking.label().to_lowercase()));
        }
        if self.left_up != 1 {
            parts.push(format!("{} left up", self.left_up));
        }
        if self.post_guards > 0 {
            parts.push(format!("{} on the posts", self.post_guards));
        }
        if self.free_kick_range != FreeKickChoice::Auto {
            parts.push(format!("free kicks in range: {}", self.free_kick_range.key()));
        }
        if self.free_kick_wide != FreeKickChoice::Auto {
            parts.push(format!("wide free kicks: {}", self.free_kick_wide.key()));
        }
        if self.throw_far_post {
            parts.push("long throws to the far post".to_string());
        }
        parts
    }
}

/// Plans hold finite values only (the CLI and commands clamp them), so equality is total.
impl Eq for Plan {}

impl Default for Plan {
    fn default() -> Self {
        Self {
            formation: Formation::F433,
            line: 0.0,
            press: 0.5,
            directness: 0,
            counter_press_s: 0.0,
            overlap_left: false,
            long_throw: false,
            near_post_counter: false,
            short_release: false,
            takers: Takers::default(),
            set_plays: SetPlays::default(),
            roles: Roles::default(),
            instructions: Instructions::default(),
            ideas: Ideas::default(),
        }
    }
}

impl Plan {
    /// The two opposition styles the slice ships (spec 03 §12 M2).
    pub fn style(name: &str) -> Option<Self> {
        let base = Self::default();
        match name {
            "balanced" => Some(base),
            "high-press" => Some(Self {
                line: 0.3,
                press: 0.9,
                counter_press_s: 5.0,
                ..base
            }),
            "low-block" => Some(Self {
                formation: Formation::F442,
                line: -0.7,
                press: 0.2,
                directness: 1,
                ..base
            }),
            _ => None,
        }
    }

    /// Which shipped style a plan plays, whatever its formation: `None` for a plan that
    /// is none of them (a manager's own).
    pub fn style_name(&self) -> Option<&'static str> {
        ["balanced", "high-press", "low-block"].into_iter().find(|name| {
            Self::style(name).is_some_and(|style| {
                let own = Self { formation: self.formation, takers: self.takers, ..style };
                Self { set_plays: self.set_plays, ..own } == *self
            })
        })
    }

    /// How a scout would describe the plan: a shipped style's name, or the nearest of
    /// them (a deep line is a low block; a high line with a hard press is a high press).
    pub fn approach(&self) -> &'static str {
        self.style_name().unwrap_or(if self.line <= -0.35 {
            "low-block"
        } else if self.line >= 0.15 && self.press >= 0.7 {
            "high-press"
        } else {
            "balanced"
        })
    }

    pub fn summary(&self) -> String {
        let mut parts = vec![self.formation.label().to_string()];
        if self.line != 0.0 {
            parts.push(format!("line {:+.1}", self.line));
        }
        parts.push(format!("press {:.1}", self.press));
        if self.directness != 0 {
            parts.push(format!("direct {:+}", self.directness));
        }
        if self.counter_press_s > 0.0 {
            parts.push(format!("counter-press {:.0}s", self.counter_press_s));
        }
        if self.ideas.outlets {
            parts.push("outlets from a press".to_string());
        }
        parts.extend(self.instructions.labels().into_iter().map(String::from));
        for (on, label) in [
            (self.overlap_left, "overlap left"),
            (self.long_throw, "long throws"),
            (self.near_post_counter, "near-post guard"),
            (self.short_release, "short release"),
        ] {
            if on {
                parts.push(label.to_string());
            }
        }
        parts.extend(self.set_plays.summary());
        let slots = self.formation.slots();
        for (slot, def) in slots.iter().enumerate() {
            let choice = self.roles.of(self.formation, slot);
            if choice != SlotRole::anchor_of(def) {
                parts.push(format!("{} {} {}", def.label, choice.role.code(), choice.duty.key()));
            }
        }
        parts.join(", ")
    }

    /// The slots this plan plays under a rules revision: the formation's table with the
    /// plan's roles and duties from revision 7.
    pub fn slots_under(&self, rules: u8) -> [SlotDef; 11] {
        let mut defs = *self.formation.slots_under(rules);
        if rules >= 7 {
            for (slot, def) in defs.iter_mut().enumerate() {
                *def = self.roles.of(self.formation, slot).apply(def);
            }
        }
        defs
    }

    /// The slots this plan plays now.
    pub fn slots(&self) -> [SlotDef; 11] {
        self.slots_under(super::engine::RULES)
    }
}

/// Phase of play for the team the shape is computed for (spec 03 §5.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Possession,
    Defence,
    AttTransition,
    DefTransition,
}

/// The slot's target point in the team's own frame for a ball at `ball` (own frame).
pub fn target(slot: &SlotDef, plan: &Plan, phase: Phase, ball: Pt) -> Pt {
    ShapeFrame::new(plan, phase, ball, 0).target(slot)
}

/// The slot's target under a rules revision. From rules 11 the defending block slides
/// toward the ball as a unit (spec 01 §5.10), so the far full-back tucks in too.
pub fn target_under(slot: &SlotDef, plan: &Plan, phase: Phase, ball: Pt, rules: u8) -> Pt {
    ShapeFrame::new(plan, phase, ball, rules).target(slot)
}

/// The part of a side's shape that the plan, the phase and the ball settle, shared by its
/// eleven slots.
#[derive(Clone, Copy, Debug)]
pub(super) struct ShapeFrame {
    ball: Pt,
    ball_lane: f64,
    edge: f64,
    play: Play,
}

#[derive(Clone, Copy, Debug)]
enum Play {
    Attack {
        /// From the build-up shape to the attacking one; `None` in transition.
        blend: Option<f64>,
        /// The block's move with the ball.
        depth: f64,
        /// T3's stretch about the middle lane.
        width: Option<f64>,
        /// 0.18 of the ball's distance from the middle lane.
        pull: f64,
    },
    Defend {
        shift: f64,
        deep: f64,
        /// How far the block slides across, and the part every outfielder slides by from
        /// rules 11 (`None` before).
        compact: f64,
        unit: Option<f64>,
        /// T16's gaps between the lines.
        gaps: Option<f64>,
        /// How far T16 draws every man in from the flanks.
        narrow: f64,
        /// T10's change to where the forwards wait.
        hold: Option<f64>,
    },
}

impl ShapeFrame {
    pub(super) fn new(plan: &Plan, phase: Phase, ball: Pt, rules: u8) -> Self {
        let ball_band = ball.band_f().clamp(0.0, 5.0);
        let ball_lane = ball.lane_f().clamp(0.0, 4.0);
        let orders = plan.instructions;
        let attacking = matches!(phase, Phase::Possession | Phase::AttTransition);
        // A wide side's wide men hold the touchline itself (about 3 m in) in possession.
        let edge = if orders.width > 0 && attacking { 0.25 } else { 0.0 };
        let play = if attacking {
            Play::Attack {
                blend: (phase == Phase::Possession)
                    .then_some((ball_band - 1.8).clamp(0.0, 1.4) / 1.4),
                // The block moves with the ball: deeper when the ball is deep, slight
                // ball-side pull so that support stays within passing range.
                depth: 0.35 * (ball_band - 3.0).clamp(-2.0, 2.0),
                width: (orders.width != 0).then(|| orders.width_scale()),
                pull: 0.18 * (ball_lane - 2.0),
            }
        } else {
            // Ball in the opponent's half pushes the block up; the line instruction
            // moves the back line most and the front line least.
            let shift = 0.5 * (ball_band - 2.5).clamp(-2.0, 2.0) + plan.line;
            // A deep block is also a narrow one: it gives up the flanks to fill the
            // middle, and its lines sit closer together (spec 03 T12).
            let deep = (-plan.line).max(0.0);
            let across = |slide: f64| {
                if orders.compact != 0 { slide * orders.shift_across(rules) } else { slide }
            };
            Play::Defend {
                shift,
                deep,
                compact: across(0.35 * (1.0 + 0.3 * plan.press) + 0.3 * deep),
                unit: (rules >= 11).then(|| across(0.35 * (1.0 + 0.3 * plan.press))),
                gaps: (orders.compact != 0).then(|| orders.line_gaps()),
                narrow: orders.narrowed(rules),
                hold: (orders.counter != 0).then(|| orders.forwards_hold()),
            }
        };
        Self { ball, ball_lane, edge, play }
    }

    pub(super) fn target(&self, slot: &SlotDef) -> Pt {
        let (ball, ball_lane, edge) = (self.ball, self.ball_lane, self.edge);
        let (band, lane) = match self.play {
            Play::Attack { blend, depth, width, pull } => {
                let (b, l) = match blend {
                    None => slot.transition,
                    Some(blend) => (
                        slot.build.0 + (slot.attack.0 - slot.build.0) * blend,
                        slot.build.1 + (slot.attack.1 - slot.build.1) * blend,
                    ),
                };
                let depth = if slot.role == Keeper { 0.0 } else { depth };
                // T3 width stretches or squeezes every slot's lane about the middle.
                let l = width.map_or(l, |scale| 2.0 + (l - 2.0) * scale);
                let pull = pull * (1.0 - (l - ball_lane).abs() / 4.0).max(0.0);
                // Nobody parks in the six-yard box: the deepest settled position is about the
                // penalty spot (93 m); getting closer takes a timed run. A striker works
                // across the edge of the box and attacks it with runs, so he settles deeper.
                let deepest = if slot.role == Striker { 87.0 } else { 93.0 };
                (f64::min(b + depth, deepest / 17.5 - 0.5), l + pull)
            }
            Play::Defend { shift, deep, compact, unit, gaps, narrow, hold } => {
                let (b, l) = slot.defence;
                // T16: compact lines sit closer to the block's middle (band 1.6).
                let b = match gaps {
                    Some(gaps) if slot.role != Keeper => 1.6 + (b - 1.6) * gaps,
                    _ => b,
                };
                let row = match slot.role {
                    Keeper => 0.0,
                    CentreBack | FullBack => 1.0,
                    Holder | Midfielder | Creator | Winger => 0.7,
                    InsideForward | Striker => 0.4,
                };
                let b = if slot.role == Keeper {
                    (0.25 * shift).clamp(0.0, 0.8)
                } else {
                    (b + row * shift + (1.0 - row) * 0.4 * shift).max(-0.25)
                };
                // Before rules 11 the slide faded with each slot's distance from the ball, so
                // the far side never moved. From rules 11 the block's own slide moves every
                // outfielder; a deep block's extra pull toward the ball still fades, because
                // it narrows around the ball rather than sliding wholesale.
                let fade = (1.0 - (l - ball_lane).abs() / 4.0).max(0.0);
                let l = match unit {
                    Some(unit) if slot.role != Keeper => {
                        l + unit * (ball_lane - 2.0) + (compact - unit) * (ball_lane - 2.0) * fade
                    }
                    _ => l + compact * (ball_lane - 2.0) * fade,
                };
                let l = l + (0.35 * deep + narrow) * (2.0 - l);
                // Each line stays goal-side of the ball by a gap: the back line about 9 m,
                // midfield 2 m; forwards may stay ahead of it. A deep block screens: its
                // midfield holds the edge of the box rather than stepping to the ball, and its
                // wide forwards track back. The striker stays up as the outlet for the break.
                let gap = match slot.role {
                    Keeper => f64::MAX,
                    CentreBack | FullBack => 9.0 + 4.0 * deep,
                    Holder => 4.0 + 4.0 * deep,
                    Midfielder | Creator | Winger => 1.0 + 5.0 * deep,
                    InsideForward => -12.0 + 10.0 * deep,
                    Striker => -12.0,
                };
                // The back line holds around the penalty spot until the ball is in the box.
                let floor = if row >= 1.0 {
                    (ball.x - 4.0 - 3.0 * deep).clamp(3.0, 12.0 - 3.0 * deep)
                } else {
                    8.0 + 4.0 * deep
                };
                let x = ((b + 0.5) * 17.5).max(floor).min(ball.x - gap).max(3.0);
                // T10: a countering side leaves its forwards upfield; one that keeps the ball
                // brings them back to help.
                let x = match hold {
                    Some(hold) if matches!(slot.role, Winger | InsideForward | Striker) => {
                        (x + hold).clamp(3.0, super::geom::LENGTH - 3.0)
                    }
                    _ => x,
                };
                (x / 17.5 - 0.5, l)
            }
        };
        Pt::grid(band, lane.clamp(-edge, 4.0 + edge))
    }
}
