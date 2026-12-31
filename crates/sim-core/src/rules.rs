use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::SimInstant;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct RuleId(pub u64);

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct CompetitionId(pub u64);

pub const STUB_COMPETITION: CompetitionId = CompetitionId(1);

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RuleKind {
    LawsOfGame,
    TransferRegulations,
    Development,
    Discipline,
    Training,
    Morale,
    Board,
    Contracts,
    FaCup,
    Environment,
    Finance,
    Spending,
    Regulation,
    Market,
    Scouting,
    Staff,
    Youth,
    Owners,
    Cases,
    Ideas,
    Tickets,
    Cups,
    Europe,
    Facilities,
    Challenge,
    CaseDecision(u32),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub enum RulePayload {
    LawsOfGame {
        named_substitutes: u8,
        substitutions: u8,
        substitution_windows: u8,
    },
    TransferRegulations {
        clearance_days: u8,
    },
    /// Weekly player development (spec 04 §5.4) under model `model`. Careers created
    /// before it, or without it, keep the attributes they started with.
    Development {
        model: u8,
    },
    /// Cards kept on the match record and suspensions from them (`discipline`), under
    /// model `model`. Careers without it show cards in the match but serve no bans.
    Discipline {
        model: u8,
    },
    /// The staff's microcycle and the daily load model (`training`, spec 04 §5.6-§5.8)
    /// under model `model`. Careers without it keep M1's condition from appearances.
    Training {
        model: u8,
    },
    /// Confidence's bounded effect on execution (spec 04 §5.13, `morale::exec_shift`)
    /// under model `model`. Careers without it keep morale on display only.
    Morale {
        model: u8,
    },
    /// Owners sack AI clubs' managers and appoint new ones (`board`, board model
    /// `model` from 2). Careers without it keep the board on display only.
    Board {
        model: u8,
    },
    /// Contracts (`contract`, spec 06 §5.11) under model `model`: wages, expiry and,
    /// from model 2, renewals and free agents. Careers without it keep every squad.
    Contracts {
        model: u8,
    },
    /// The FA Cup (M4a D5, `world/cup.rs`) under model `model`, in the English world.
    /// Careers without it play no cup and keep their published calendars.
    FaCup {
        model: u8,
    },
    /// Domestic match profiles for new English careers, starting with the Championship.
    Environment {
        model: u8,
    },
    /// The club's books (`crate::finance`, finance plan step F2) under model `model`.
    /// Model 1 keeps the books commands post and nothing else: nothing in the world
    /// posts yet. Careers without it have no books.
    Finance {
        model: u8,
    },
    /// The clubs' boards approve every wage before it is agreed (`crate::finance::approval`,
    /// finance plan step F7) under model `model`. Careers without it keep the books on
    /// observation: they record what is spent and refuse nothing.
    Spending {
        model: u8,
    },
    /// The leagues' squad-cost tests, filed on their dates (finance plan step F8); when
    /// enforced, with the orders and refusals that follow.
    Regulation {
        model: u8,
        enforced: bool,
    },
    /// Clubs buy and sell contracted players (M5, `planning/m5-market-plan.md`).
    Market {
        model: u8,
    },
    /// Clubs know one another's players only by reading them (spec 05,
    /// `planning/m5-scouting-plan.md`).
    Scouting {
        model: u8,
    },
    /// Every club has named staff who come and go (spec 09, `planning/m5-staff-plan.md`).
    Staff {
        model: u8,
    },
    /// Every club has an academy of named boys (spec 09, `planning/m7-youth-plan.md`) under
    /// model `model`. Careers without it get nameless graduates each July.
    Youth {
        model: u8,
    },
    /// Clubs change hands (spec 07 §5.21-§5.22, `planning/m7-owners-plan.md`).
    Owners {
        model: u8,
    },
    /// How the scripted cases run (`world/cases.rs`) under model `model`. Careers with cases
    /// but without it are model 1, whose cases all settle inside the opening season.
    Cases {
        model: u8,
    },
    /// Clubs take up, answer and drop tactical ideas (spec 03 §5.11-§5.15,
    /// `planning/m6-ideas-plan.md`); their matches play rules revision 19.
    Ideas {
        model: u8,
    },
    /// The gate follows the crowd, and clubs set their ticket prices each summer (spec 07
    /// §5.9, `planning/m7-tickets-plan.md`). Careers without it keep the pack's prices.
    Tickets {
        model: u8,
    },
    /// The country's domestic cup, and the EFL Cup beside the FA Cup (spec 08 §5.4,
    /// `planning/m8-cups-plan.md`), with cards counted in each competition apart.
    Cups {
        model: u8,
    },
    /// The country's clubs play in UEFA's three competitions (spec 08 §5.5,
    /// `planning/m8-europe-plan.md`).
    Europe {
        model: u8,
    },
    /// What clubs spend on their training grounds and academies changes how players grow
    /// (spec 09 §5.1 and §5.7, `planning/m7-facilities-plan.md`).
    Facilities {
        model: u8,
    },
    /// What the career set out to do (spec 10 §5.12, `planning/m9-challenges-plan.md`).
    Challenge {
        model: u8,
        kind: crate::challenge::Kind,
    },
    CaseDecision {
        id: u32,
        team: crate::TeamId,
        decision: crate::Decision,
    },
}

impl RulePayload {
    pub fn kind(self) -> RuleKind {
        match self {
            Self::LawsOfGame { .. } => RuleKind::LawsOfGame,
            Self::TransferRegulations { .. } => RuleKind::TransferRegulations,
            Self::Development { .. } => RuleKind::Development,
            Self::Discipline { .. } => RuleKind::Discipline,
            Self::Training { .. } => RuleKind::Training,
            Self::Morale { .. } => RuleKind::Morale,
            Self::Board { .. } => RuleKind::Board,
            Self::Contracts { .. } => RuleKind::Contracts,
            Self::FaCup { .. } => RuleKind::FaCup,
            Self::Environment { .. } => RuleKind::Environment,
            Self::Finance { .. } => RuleKind::Finance,
            Self::Spending { .. } => RuleKind::Spending,
            Self::Regulation { .. } => RuleKind::Regulation,
            Self::Market { .. } => RuleKind::Market,
            Self::Scouting { .. } => RuleKind::Scouting,
            Self::Staff { .. } => RuleKind::Staff,
            Self::Youth { .. } => RuleKind::Youth,
            Self::Owners { .. } => RuleKind::Owners,
            Self::Cases { .. } => RuleKind::Cases,
            Self::Ideas { .. } => RuleKind::Ideas,
            Self::Tickets { .. } => RuleKind::Tickets,
            Self::Cups { .. } => RuleKind::Cups,
            Self::Europe { .. } => RuleKind::Europe,
            Self::Facilities { .. } => RuleKind::Facilities,
            Self::Challenge { .. } => RuleKind::Challenge,
            Self::CaseDecision { id, .. } => RuleKind::CaseDecision(id),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleRow {
    pub id: RuleId,
    pub competition: Option<CompetitionId>,
    pub effective_from: SimInstant,
    pub effective_to: Option<SimInstant>,
    pub public_at: SimInstant,
    pub payload: RulePayload,
}

#[derive(Debug, thiserror::Error)]
pub enum RuleError {
    #[error("invalid or duplicate dated rule {0:?}")]
    Invalid(RuleId),
    #[error("no {kind:?} rule at {at}")]
    Missing { kind: RuleKind, at: SimInstant },
}

#[derive(Debug)]
pub struct RuleSet(Vec<RuleRow>);

impl RuleSet {
    pub fn new(mut rows: Vec<RuleRow>) -> Result<Self, RuleError> {
        rows.sort_unstable_by_key(|row| row.id);
        let mut ids = BTreeSet::new();
        let mut dates = BTreeSet::new();
        for row in &rows {
            if row.id.0 == 0
                || row.id.0 >= (1 << 62)
                || !ids.insert(row.id)
                || row
                    .effective_to
                    .is_some_and(|end| end <= row.effective_from)
                || !dates.insert((row.payload.kind(), row.competition, row.effective_from))
            {
                return Err(RuleError::Invalid(row.id));
            }
        }
        Ok(Self(rows))
    }

    pub fn rows(&self) -> &[RuleRow] {
        &self.0
    }

    pub fn at(
        &self,
        kind: RuleKind,
        competition: Option<CompetitionId>,
        at: SimInstant,
        known_at: SimInstant,
    ) -> Result<&RuleRow, RuleError> {
        self.0
            .iter()
            .filter(|row| {
                row.payload.kind() == kind
                    && (row.competition.is_none() || row.competition == competition)
                    && row.effective_from <= at
                    && row.effective_to.is_none_or(|end| at < end)
                    && row.public_at <= known_at
            })
            .max_by_key(|row| (row.competition.is_some(), row.effective_from))
            .ok_or(RuleError::Missing { kind, at })
    }
}
