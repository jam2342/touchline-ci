//! Spec 04 §5.1's attribute catalogue: 40 attributes in four domains, plus the stored
//! facts (height, weight, foot, weak foot). Every attribute is a truth `z` on the
//! reference scale, shown as `clamp(round(10.5 + 3z), 1, 20)`. What a manager may see
//! is spec 05's knowledge layer; these are the hidden values.
//!
//! Generated players get their attributes from the M2 adapter (`v2::skills::generate`),
//! and the engine reads `Skills`, which copies one catalogue attribute per engine skill
//! (`Skills::from_attributes`). Attributes the engine doesn't read yet are drawn from
//! positional priors and flagged *simulated*.

use serde::{Deserialize, Serialize};

use crate::positions::{Familiarity, Pos};

/// The four domains, each with its own development ceiling (spec 04 §5.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Domain {
    Technical,
    Mental,
    Physical,
    Goalkeeping,
}

impl Domain {
    pub fn label(self) -> &'static str {
        match self {
            Domain::Technical => "Technical",
            Domain::Mental => "Mental",
            Domain::Physical => "Physical",
            Domain::Goalkeeping => "Goalkeeping",
        }
    }
}

/// Indices into `Attributes::tech` (T0-T11).
pub mod tech {
    pub const PASS_SHORT: usize = 0;
    pub const PASS_LONG: usize = 1;
    pub const CROSS: usize = 2;
    pub const DEAD_BALL: usize = 3;
    pub const FIRST_TOUCH: usize = 4;
    pub const CARRY: usize = 5;
    pub const FINISH: usize = 6;
    pub const LONG_SHOT: usize = 7;
    pub const HEADING: usize = 8;
    pub const TACKLE: usize = 9;
    pub const PENALTY: usize = 10;
    pub const LONG_THROW: usize = 11;
}

/// Indices into `Attributes::mental` (M0-M10).
pub mod mental {
    pub const VISION: usize = 0;
    pub const DECISIONS: usize = 1;
    pub const COMPOSURE: usize = 2;
    pub const ANTICIPATION: usize = 3;
    pub const OFF_BALL: usize = 4;
    pub const DEF_POS: usize = 5;
    pub const AGGRESSION: usize = 6;
    pub const BRAVERY: usize = 7;
    pub const WORK_RATE: usize = 8;
    pub const CONCENTRATION: usize = 9;
    pub const REACTIONS: usize = 10;
}

/// Indices into `Attributes::phys` (P0-P7).
pub mod phys {
    pub const ACCEL: usize = 0;
    pub const TOP_SPEED: usize = 1;
    pub const AGILITY: usize = 2;
    pub const BALANCE: usize = 3;
    pub const STRENGTH: usize = 4;
    pub const JUMP: usize = 5;
    pub const STAMINA: usize = 6;
    pub const REPEAT_SPRINT: usize = 7;
}

/// Indices into `Attributes::gk` (G0-G8).
pub mod gk {
    pub const DIVE_REACH: usize = 0;
    pub const HANDLING: usize = 1;
    pub const REFLEXES: usize = 2;
    pub const GK_POS: usize = 3;
    pub const KICKING: usize = 4;
    pub const THROWING: usize = 5;
    pub const CLAIMING: usize = 6;
    pub const SWEEPING: usize = 7;
    pub const COMMS: usize = 8;
}

/// One catalogue entry.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct AttrDef {
    /// Spec 04's id: T0-T11, M0-M10, P0-P7, G0-G8.
    pub id: &'static str,
    pub name: &'static str,
    pub label: &'static str,
    pub domain: Domain,
}

const fn def(id: &'static str, name: &'static str, label: &'static str, domain: Domain) -> AttrDef {
    AttrDef { id, name, label, domain }
}

/// The catalogue in spec 04 §5.1's order: technical, mental, physical, goalkeeping. A
/// catalogue index runs 0-39 in this order (`Attributes::get`).
pub const CATALOGUE: [AttrDef; 40] = {
    use Domain::*;
    [
        def("T0", "pass_short", "Short passing", Technical),
        def("T1", "pass_long", "Long passing", Technical),
        def("T2", "cross", "Crossing", Technical),
        def("T3", "dead_ball", "Dead balls", Technical),
        def("T4", "first_touch", "First touch", Technical),
        def("T5", "carry", "Carrying", Technical),
        def("T6", "finish", "Finishing", Technical),
        def("T7", "long_shot", "Long shots", Technical),
        def("T8", "heading", "Heading", Technical),
        def("T9", "tackle", "Tackling", Technical),
        def("T10", "penalty", "Penalties", Technical),
        def("T11", "long_throw", "Long throws", Technical),
        def("M0", "vision", "Vision", Mental),
        def("M1", "decisions", "Decisions", Mental),
        def("M2", "composure", "Composure", Mental),
        def("M3", "anticipation", "Anticipation", Mental),
        def("M4", "off_ball", "Off the ball", Mental),
        def("M5", "def_pos", "Positioning", Mental),
        def("M6", "aggression", "Aggression", Mental),
        def("M7", "bravery", "Bravery", Mental),
        def("M8", "work_rate", "Work rate", Mental),
        def("M9", "concentration", "Concentration", Mental),
        def("M10", "reactions", "Reactions", Mental),
        def("P0", "accel", "Acceleration", Physical),
        def("P1", "top_speed", "Top speed", Physical),
        def("P2", "agility", "Agility", Physical),
        def("P3", "balance", "Balance", Physical),
        def("P4", "strength", "Strength", Physical),
        def("P5", "jump", "Jumping", Physical),
        def("P6", "stamina", "Stamina", Physical),
        def("P7", "repeat_sprint", "Repeat sprints", Physical),
        def("G0", "dive_reach", "Diving reach", Goalkeeping),
        def("G1", "handling", "Handling", Goalkeeping),
        def("G2", "reflexes", "Reflexes", Goalkeeping),
        def("G3", "gk_pos", "Positioning (GK)", Goalkeeping),
        def("G4", "kicking", "Kicking", Goalkeeping),
        def("G5", "throwing", "Throwing", Goalkeeping),
        def("G6", "claiming", "Claiming crosses", Goalkeeping),
        def("G7", "sweeping", "Sweeping", Goalkeeping),
        def("G8", "comms", "Communication", Goalkeeping),
    ]
};

/// Where each domain starts in the catalogue.
const TECH_AT: usize = 0;
const MENTAL_AT: usize = 12;
const PHYS_AT: usize = 23;
const GK_AT: usize = 31;

/// The catalogue index of a technical, mental, physical or goalkeeping attribute.
pub const fn tech_at(k: usize) -> usize {
    TECH_AT + k
}
pub const fn mental_at(k: usize) -> usize {
    MENTAL_AT + k
}
pub const fn phys_at(k: usize) -> usize {
    PHYS_AT + k
}
pub const fn gk_at(k: usize) -> usize {
    GK_AT + k
}

/// The preferred foot (spec 04 `Foot`). EA's "both" is a weak foot of 5 here.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Foot {
    Right,
    Left,
}

impl Foot {
    pub fn label(self) -> &'static str {
        match self {
            Foot::Right => "Right",
            Foot::Left => "Left",
        }
    }
}

/// Height in cm of a height z of 0, and the cm per unit of z (`Skills::height`).
pub const HEIGHT_MEAN_CM: f64 = 181.0;
pub const HEIGHT_SD_CM: f64 = 6.5;

/// Where an attribute or fact came from (spec 04 `SeedProvenance`, design §B).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Source {
    /// Derived from the world seed by the M2 adapter: what a generated player is.
    Generated,
    /// No source: a positional prior, with wide scouting intervals (spec 04 §5.1 "—").
    Simulated,
    /// An EA field mapped directly (0.80 EA weight).
    Ea,
    /// An indirect EA proxy, such as a mental attribute from vision or reactions (0.35).
    EaProxy,
    /// EA's face stat, because the detailed field was missing (0.25).
    FaceFallback,
    /// From a public record other than EA (height from the squad list or Wikidata).
    Record,
}

impl Source {
    const CODES: [(Source, char); 6] = [
        (Source::Generated, 'g'),
        (Source::Simulated, 's'),
        (Source::Ea, 'e'),
        (Source::EaProxy, 'p'),
        (Source::FaceFallback, 'f'),
        (Source::Record, 'r'),
    ];

    fn code(self) -> char {
        Self::CODES.iter().find(|(s, _)| *s == self).expect("every source has a code").1
    }

    fn from_code(c: char) -> Option<Self> {
        Self::CODES.iter().find(|(_, code)| *code == c).map(|(s, _)| *s)
    }

    pub fn label(self) -> &'static str {
        match self {
            Source::Generated => "generated",
            Source::Simulated => "simulated",
            Source::Ea => "EA",
            Source::EaProxy => "EA proxy",
            Source::FaceFallback => "EA face stat",
            Source::Record => "record",
        }
    }
}

/// The source of each catalogue attribute, then of height, weight, foot and weak foot,
/// kept in the save as one code per entry ("gggs…").
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Sources(pub [Source; 44]);

/// Where height, weight, foot and weak foot sit in `Sources`.
pub const HEIGHT_SOURCE: usize = 40;
pub const WEIGHT_SOURCE: usize = 41;
pub const FOOT_SOURCE: usize = 42;
pub const WEAK_FOOT_SOURCE: usize = 43;

impl Serialize for Sources {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.iter().map(|s| s.code()).collect::<String>())
    }
}

impl<'de> Deserialize<'de> for Sources {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let codes: Vec<Source> = text
            .chars()
            .map(|c| {
                Source::from_code(c)
                    .ok_or_else(|| serde::de::Error::custom(format!("unknown source {c}")))
            })
            .collect::<Result<_, _>>()?;
        let sources: [Source; 44] = codes
            .try_into()
            .map_err(|_| serde::de::Error::custom("an attribute source for each of 44"))?;
        Ok(Sources(sources))
    }
}

/// A player's attributes and stored facts (spec 04 `AttrSet` and the facts beside it).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Attributes {
    pub tech: [f64; 12],
    pub mental: [f64; 11],
    pub phys: [f64; 8],
    /// Keepers only; outfielders carry none (spec 04 §5.1).
    pub gk: Option<[f64; 9]>,
    /// Height as a z-score (`HEIGHT_SD_CM` around `HEIGHT_MEAN_CM`): the engine reads the
    /// z, so the stored fact keeps it exactly rather than as whole centimetres.
    pub height_z: f64,
    pub weight_kg: f64,
    pub foot: Foot,
    /// Two-footedness 1-5 (spec 04; off-foot penalties per design §B).
    pub weak_foot: u8,
    /// Where each attribute and fact came from.
    pub sources: Sources,
}

impl Attributes {
    /// The attribute at a catalogue index (0-39); `None` for an outfielder's keeping.
    pub fn get(&self, index: usize) -> Option<f64> {
        match index {
            i if i < MENTAL_AT => Some(self.tech[i - TECH_AT]),
            i if i < PHYS_AT => Some(self.mental[i - MENTAL_AT]),
            i if i < GK_AT => Some(self.phys[i - PHYS_AT]),
            i if i < CATALOGUE.len() => self.gk.map(|g| g[i - GK_AT]),
            _ => None,
        }
    }

    /// The source of a catalogue attribute (0-39) or a fact (`HEIGHT_SOURCE` etc.).
    pub fn source(&self, index: usize) -> Source {
        self.sources.0[index]
    }

    /// Drawn from a positional prior with no source behind it: scouts will get wide
    /// intervals on it.
    pub fn is_simulated(&self, index: usize) -> bool {
        self.source(index) == Source::Simulated
    }

    pub fn height_cm(&self) -> u16 {
        (HEIGHT_MEAN_CM + HEIGHT_SD_CM * self.height_z).round() as u16
    }

    pub fn is_keeper(&self) -> bool {
        self.gk.is_some()
    }
}

/// How a seeded player's record was made (spec 04 `SeedProvenance`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SeedProvenance {
    /// Mapped from an EA ratings file: the frozen snapshot's hash and the mapping's version
    /// (design §B), so a pack refresh that changes neither leaves the player alone.
    Ea { manifest: String, mapping: u16 },
    /// Not covered by any ratings source: the age, position, minutes and league prior.
    Prior { generator: u16 },
    /// A generated player, stored once his attributes start to develop (spec 04 §5.4):
    /// the attributes he was generated with under engine rules `rules`.
    Generated { rules: u8 },
}

impl SeedProvenance {
    /// A real player, rated or placed from his facts; not a generated one.
    pub(crate) fn is_real(&self) -> bool {
        !matches!(self, SeedProvenance::Generated { .. })
    }
}

/// A player whose attributes and positions are stored in the save rather than derived
/// from the world seed: real players seeded once from a source (spec 04 §5.3). The engine
/// reads these in place of the generated ones (`v2::skills::generate`,
/// `positions::profile`).
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SeededPlayer {
    pub attributes: Attributes,
    pub primary: Pos,
    pub familiarity: Familiarity,
    pub seed: SeedProvenance,
    /// The consensus level his attributes were seeded at (design §B amendment): a z on
    /// the reference population's overall scale. `None` for a seed without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<f64>,
    /// Simulated at import. Earlier schema-9 saves omit this field and keep their hash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulated: Option<Box<crate::hidden::Simulated>>,
    /// The country he plays for, where the source says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nation: Option<String>,
    /// His time with English and Welsh clubs before the career, where the source says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trained: Option<Trained>,
}

/// A real player's months with English and Welsh clubs up to July 2026.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trained {
    /// Before the end of the season he turned 21 in.
    pub before21: u16,
    /// Of his unbroken stay here, up to that July.
    pub stay: u16,
    /// From 15 to 21 at the club he opens at; not in packs from before UEFA's lists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub own: Option<u16>,
}

/// The 1-20 display of a truth z (spec 04 §5, PLAN §3).
pub fn display(z: f64) -> u8 {
    (10.5 + 3.0 * z).round().clamp(1.0, 20.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_catalogue_follows_spec_04() {
        let count = |d: Domain| CATALOGUE.iter().filter(|a| a.domain == d).count();
        assert_eq!(count(Domain::Technical), 12);
        assert_eq!(count(Domain::Mental), 11);
        assert_eq!(count(Domain::Physical), 8);
        assert_eq!(count(Domain::Goalkeeping), 9);
        let prefix = |d: Domain| match d {
            Domain::Technical => "T",
            Domain::Mental => "M",
            Domain::Physical => "P",
            Domain::Goalkeeping => "G",
        };
        for (i, a) in CATALOGUE.iter().enumerate() {
            let start = match a.domain {
                Domain::Technical => TECH_AT,
                Domain::Mental => MENTAL_AT,
                Domain::Physical => PHYS_AT,
                Domain::Goalkeeping => GK_AT,
            };
            assert_eq!(a.id, format!("{}{}", prefix(a.domain), i - start));
        }
        assert_eq!(CATALOGUE[phys_at(phys::JUMP)].name, "jump");
        assert_eq!(CATALOGUE[mental_at(mental::REACTIONS)].name, "reactions");
        assert_eq!(CATALOGUE[gk_at(gk::CLAIMING)].name, "claiming");
        assert_eq!(CATALOGUE[tech_at(tech::LONG_THROW)].name, "long_throw");
    }

    #[test]
    fn the_display_is_the_one_to_twenty_scale() {
        assert_eq!(display(0.0), 11);
        assert_eq!(display(-0.17), 10);
        assert_eq!(display(3.2), 20);
        assert_eq!(display(-4.0), 1);
    }
}
