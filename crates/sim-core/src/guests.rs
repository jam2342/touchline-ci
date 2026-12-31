//! Clubs from abroad, for the matches they play against ours in Europe
//! (`planning/m8-europe-plan.md`, E2).
//!
//! A guest is no club of the world: it has no league, books, staff or market here, and it is
//! in neither `MatchdayState::clubs` nor `players`. Its squad for a season is made up from the
//! seed, as strong as the quick results abroad have the club that season (`europe::abroad`),
//! so nothing of it is saved: the calendar says who comes, and that is enough to make it
//! again. Every player is made up.
//!
//! `MatchdayState::cast` is a state with the players of one match, guests or not, for the code
//! that plays, replays and checks a match.

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::condition::Readiness;
use crate::europe::{self, Association, abroad};
use crate::medical;
use crate::matchday::{Club, MatchdayState, Player, squad};
use crate::names::{HOMES, NameGenerator};
use crate::rng::WorldRng;
use crate::{EventId, Fixture, PersonId, SimInstant, TeamId};

/// Set in a guest player's id: with it, the season, the club and his number make it up.
const GUEST: u64 = 1 << 50;
const SEASON: u64 = 1_000_000;
/// *Prior*: a man is at his club about this many seasons, and one in so many leaves a summer.
const STAYS: u64 = 4;
/// Keeps a guest's names and levels off every other player's draws.
const WHO: u64 = 1 << 51;

/// How a guest's players come to a match: as a side rested for a week does, whoever they
/// played last. Condition 88 is the middle of `calibrate`'s band at kick-off.
pub(crate) fn ready() -> Readiness {
    let condition = 88.0;
    Readiness {
        condition, sharpness: 80.0, reported: condition, risk: medical::kickoff_load(condition, None),
        profile: medical::Profile::NEUTRAL, confidence: 0.0,
    }
}

impl PersonId {
    /// Whether he plays for a club from abroad (`guests`).
    pub fn is_guest(self) -> bool {
        self.0 & GUEST != 0
    }

    /// The club from abroad he plays for, if he does.
    pub fn guest_of(self) -> Option<TeamId> {
        self.is_guest().then(|| TeamId::guest(TeamId((self.0 - GUEST) % SEASON / 100)))
    }
}

/// The clubs that have come, and their squads season by season.
#[derive(Clone, Debug, Default)]
pub struct Guests {
    clubs: BTreeMap<TeamId, Club>,
    players: BTreeMap<PersonId, Player>,
}

fn first_of(team: TeamId, year: i32) -> u64 {
    GUEST + year as u64 * SEASON + team.in_europe().0 * 100
}

impl Guests {
    pub(crate) fn has(&self, team: TeamId, year: i32) -> bool {
        self.players.contains_key(&PersonId(first_of(team, year) + 1))
    }

    /// Make up `team`'s squad for the season that begins in `year`, for a world of `own`'s
    /// clubs whose real squads, if it has them, put a guest `shift` goals from its strength
    /// (`real_squads::guest_shift`). A place in the squad keeps its man for about four
    /// seasons, by name and quality.
    pub(crate) fn invite(&mut self, rng: &WorldRng, own: Association, team: TeamId, year: i32, estimated_at: SimInstant, shift: f64) {
        let id = team.in_europe();
        let known = europe::club(id);
        let name = known.map_or_else(|| format!("Club {}", id.0), |club| club.name.clone());
        let home = known.and_then(|club| HOMES.iter().find(|home| Association::of_pack(home.pack) == Some(club.association)));
        let strength = abroad::strength_in(abroad::level(rng, id, year), own).unwrap_or(0.0) + shift;
        let mut names = NameGenerator::new(rng, home).with_double(true);
        let first = first_of(team, year);
        let who = |index: usize| {
            let index = index as u64;
            // Places turn over in different summers.
            let came = (year as u64 + index + id.0) / STAYS;
            WHO + came * SEASON + id.0 * 100 + index
        };
        for player in squad(rng, team, strength, estimated_at, |index| (PersonId(first + index as u64 + 1), who(index)), &mut names) {
            self.players.insert(player.id, player);
        }
        self.clubs.entry(team).or_insert_with(|| Club {
            id: team, code: code(&name), short_name: name.clone(), name,
        });
    }

    pub(crate) fn squad(&self, team: TeamId, year: i32) -> impl Iterator<Item = (&PersonId, &Player)> {
        let first = first_of(team, year);
        self.players.range(PersonId(first)..PersonId(first + 100))
    }
}

/// Three letters for a scoreboard: the first of its longest word's.
fn code(name: &str) -> String {
    let words = name.split(|c: char| !c.is_alphabetic());
    let longest = words.fold("", |best, word| if word.chars().count() > best.chars().count() { word } else { best });
    longest.chars().take(3).flat_map(char::to_uppercase).take(3).collect()
}

impl MatchdayState {
    /// A player of the world or of a guest.
    pub fn person(&self, id: PersonId) -> Option<&Player> {
        self.players.get(&id).or_else(|| self.guests.players.get(&id))
    }

    /// A club of the world or a guest.
    pub fn side(&self, team: TeamId) -> Option<&Club> {
        self.clubs.get(&team).or_else(|| self.guests.clubs.get(&team))
    }

    /// The players a match's record names: the world's, unless a guest is among them.
    pub(crate) fn people(&self, named: impl Iterator<Item = PersonId> + Clone) -> Cow<'_, BTreeMap<PersonId, Player>> {
        if !named.clone().any(PersonId::is_guest) {
            return Cow::Borrowed(&self.players);
        }
        Cow::Owned(named.filter_map(|id| Some((id, self.person(id)?.clone()))).collect())
    }

    /// This state for the match `event` alone, with a guest's club and squad in it as if they
    /// were the world's. The state itself for a match without one.
    pub(crate) fn cast(&self, event: EventId, fixture: Fixture, at: SimInstant) -> Cow<'_, MatchdayState> {
        let teams = [fixture.home, fixture.away];
        if !teams.iter().any(|team| team.is_guest()) {
            return Cow::Borrowed(self);
        }
        let year = i32::from(crate::world::season_of(at));
        let mut players: BTreeMap<PersonId, Player> =
            self.players.iter().filter(|(_, p)| teams.contains(&p.team)).map(|(&id, p)| (id, p.clone())).collect();
        for team in teams.into_iter().filter(|team| team.is_guest()) {
            players.extend(self.guests.squad(team, year).map(|(&id, p)| (id, p.clone())));
        }
        Cow::Owned(MatchdayState {
            managed: self.managed,
            clubs: teams.into_iter().filter_map(|team| Some((team, self.side(team)?.clone()))).collect(),
            players,
            lineups: self.lineups.get(&event).map(|sheet| (event, sheet.clone())).into_iter().collect(),
            played: self.played.get(&event).map(|played| (event, played.clone())).into_iter().collect(),
            paused: self.paused.clone().filter(|paused| paused.fixture == event),
            engines: self.engines.clone(),
            plan: self.plan,
            takers: self.takers,
            spells: self.spells.clone(),
            ..MatchdayState::empty(self.managed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at() -> SimInstant {
        "2026-09-01T00:00:00Z".parse().unwrap()
    }

    /// The same club in the same season is always the same squad, whoever else has come and
    /// whichever came first; no id meets a home player's; and with four seasons a place, 21
    /// men lose five or six a summer.
    #[test]
    fn a_guests_squad_is_its_own() {
        let rng = WorldRng::new(5);
        let own = Association::named("England").unwrap();
        let club = |name: &str| TeamId::guest(europe::associations().flat_map(europe::clubs_of).find(|c| c.name == name).unwrap().id);
        let (paris, benfica) = (club("Paris Saint-Germain"), club("Benfica"));
        let (mut one, mut two) = (Guests::default(), Guests::default());
        one.invite(&rng, own, paris, 2026, at(), 0.0);
        for (team, year) in [(benfica, 2026), (paris, 2027), (paris, 2026)] {
            two.invite(&rng, own, team, year, at(), 0.0);
        }
        let squad = |g: &Guests, team, year| -> Vec<(PersonId, String, u8)> {
            g.squad(team, year).map(|(&id, p)| (id, p.name.clone(), p.ability)).collect()
        };
        assert_eq!(squad(&one, paris, 2026), squad(&two, paris, 2026));
        let (first, second) = (squad(&two, paris, 2026), squad(&two, paris, 2027));
        assert_eq!((first.len(), second.len()), (21, 21));
        let stayed = first.iter().filter(|a| second.iter().any(|b| a.1 == b.1)).count();
        assert!((15..=16).contains(&stayed), "{stayed} of 21");
        assert!(first.iter().chain(&second).all(|p| p.0.is_guest() && !crate::contract::joined_from_outside(p.0).is_some_and(|_| true)));
        assert!(!PersonId(99_921).is_guest() && !PersonId(1 << 40 | 1 << 39).is_guest());
        assert!(two.has(benfica, 2026) && !two.has(benfica, 2027));
        // JSON keeps whole numbers up to 2^53.
        assert!(first_of(TeamId::guest(TeamId(9_999)), 2_999) + 99 < 1 << 53);
    }

    /// A guest's level reaches the pitch: over many clubs and seasons the mean ability of a
    /// squad is the line a home squad's is, 10.5 + 3 (`LEAGUE_MEAN_Z` + 0.7 strength), less
    /// what rounding and the 1-20 scale take.
    #[test]
    fn a_guest_is_as_strong_as_its_level() {
        let rng = WorldRng::new(9);
        let own = Association::named("Germany").unwrap();
        let mut rows = Vec::new();
        for club in europe::associations().flat_map(europe::clubs_of).step_by(4) {
            let team = TeamId::guest(club.id);
            let mut guests = Guests::default();
            guests.invite(&rng, own, team, 2028, at(), 0.0);
            let mean = guests.players.values().map(|p| f64::from(p.ability)).sum::<f64>() / 21.0;
            rows.push((abroad::strength_in(abroad::level(&rng, club.id, 2028), own).unwrap(), mean));
        }
        // Inside the scale: 3 × 0.35 a player is 0.23 a squad's mean.
        let inside: Vec<_> = rows.iter().filter(|(s, _)| s.abs() < 1.5).collect();
        assert!(inside.len() > 30, "{}", inside.len());
        let line = |s: f64| 10.5 + 3.0 * (crate::engine::LEAGUE_MEAN_Z + 0.7 * s);
        let off = inside.iter().map(|(s, mean)| mean - line(*s)).sum::<f64>() / inside.len() as f64;
        // The depth offsets sum to −0.4 over the squad, −0.06 a man on the scale.
        assert!((off + 3.0 * 0.4 / 21.0).abs() < 4.0 * 0.23 / (inside.len() as f64).sqrt(), "off by {off}");
        assert!(inside.iter().all(|(s, mean)| (mean - line(*s)).abs() < 5.0 * 0.24), "{inside:?}");
    }

    /// Against real squads a guest is `guest_shift` goals from its strength, 3 × 0.7 of a
    /// point of ability a goal: the same men, each lower by the same amount before rounding,
    /// which moves a squad's mean by less than a point over 21 men, 4 × 3 × 0.29 × √2 / √21.
    #[test]
    fn a_guest_meets_real_squads_on_their_scale() {
        let rng = WorldRng::new(11);
        let ajax = europe::associations().flat_map(europe::clubs_of).find(|c| c.name == "Ajax").unwrap().id;
        for home in &HOMES {
            let own = Association::of_pack(home.pack).unwrap();
            let shift = crate::real_squads::guest_shift(home.pack);
            assert!((-1.5..0.0).contains(&shift), "{}", home.pack);
            let men = |shift: f64| -> Vec<(String, f64)> {
                let mut guests = Guests::default();
                guests.invite(&rng, own, TeamId::guest(ajax), 2026, at(), shift);
                guests.players.values().map(|p| (p.name.clone(), f64::from(p.ability))).collect()
            };
            let (plain, moved) = (men(0.0), men(shift));
            assert!(plain.iter().zip(&moved).all(|(a, b)| a.0 == b.0 && b.1 <= a.1));
            let fall = plain.iter().zip(&moved).map(|(a, b)| b.1 - a.1).sum::<f64>() / 21.0;
            assert!((fall - 3.0 * 0.7 * shift).abs() < 0.36, "{}: {fall}", home.pack);
        }
        assert_eq!(crate::real_squads::guest_shift(crate::ENGLAND_THREE), crate::real_squads::guest_shift(crate::ENGLAND));
        assert_eq!(crate::real_squads::guest_shift("premier-league"), 0.0);
    }
}
