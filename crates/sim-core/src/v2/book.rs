//! The set-piece book as the manager sees it (spec 03 §5.5): who is ranked for each set
//! piece, and the staff's ranking of the squad by the skill it uses.
//!
//! Until spec 05's scouting knowledge exists, the staff read a player's skills exactly
//! (as the engine's automatic pick does), shown on a 1-20 scale.

use serde::Serialize;

use super::{SetPiece, Skills, Takers, skills::throw_range};
use crate::{PersonId, Position};

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookView {
    pub lists: Vec<BookList>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BookList {
    pub key: &'static str,
    pub label: &'static str,
    /// How many players the list holds.
    pub depth: usize,
    /// The manager's ranking, first choice first. Empty leaves it to the automatic pick:
    /// the best player on the pitch at it.
    pub ranked: Vec<Candidate>,
    /// The staff's ranking of every outfield player, best first.
    pub staff: Vec<Candidate>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: PersonId,
    pub name: String,
    pub position: Position,
    /// The skill the set piece uses, 1-20.
    pub rating: u8,
    pub left_footed: bool,
    /// Out injured for the next match.
    pub injured: bool,
    /// For long throws: how far he throws, in metres.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range_m: Option<u8>,
}

/// A skill (league z-score) on the 1-20 scale players see.
pub fn rating(z: f64) -> u8 {
    (10.5 + 3.5 * z).round().clamp(1.0, 20.0) as u8
}

/// One squad member as the book needs him.
pub struct Member<'a> {
    pub id: PersonId,
    pub name: &'a str,
    pub position: Position,
    pub skills: Skills,
    pub left_footed: bool,
    pub injured: bool,
}

/// The book for a squad: each list's ranked players and the staff's ranking.
pub fn view(takers: &Takers, squad: &[Member<'_>]) -> BookView {
    let lists = SetPiece::ALL
        .into_iter()
        .map(|kind| {
            let candidate = |m: &Member<'_>| Candidate {
                id: m.id,
                name: m.name.to_string(),
                position: m.position,
                rating: rating(kind.score(&m.skills)),
                left_footed: m.left_footed,
                injured: m.injured,
                range_m: (kind == SetPiece::LongThrow)
                    .then(|| throw_range(m.skills.long_throw).round().clamp(0.0, 60.0) as u8),
            };
            let mut outfield: Vec<&Member<'_>> =
                squad.iter().filter(|m| m.position != Position::Goalkeeper).collect();
            outfield.sort_by(|a, b| {
                kind.score(&b.skills).total_cmp(&kind.score(&a.skills)).then(a.id.cmp(&b.id))
            });
            BookList {
                key: kind.key(),
                label: kind.label(),
                depth: kind.depth(),
                ranked: takers
                    .ranked(kind)
                    .filter_map(|id| squad.iter().find(|m| m.id == id))
                    .map(candidate)
                    .collect(),
                staff: outfield.into_iter().map(candidate).collect(),
            }
        })
        .collect();
    BookView { lists }
}

/// The staff's book: each list filled with the best fit players, best first.
pub fn suggested(squad: &[Member<'_>]) -> Takers {
    let book = view(&Takers::default(), squad);
    let mut takers = Takers::default();
    for (kind, list) in SetPiece::ALL.into_iter().zip(&book.lists) {
        let best: Vec<PersonId> =
            list.staff.iter().filter(|c| !c.injured).take(kind.depth()).map(|c| c.id).collect();
        takers = takers.with(kind, &best).expect("distinct players within the depth");
    }
    takers
}
