use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, de::DeserializeOwned};

use crate::{
    PersonId, RealPlayer, TeamId, WorldError,
    attributes::Foot,
    ea::{ENGINE_SCALE, LevelScale, Parsed, PriorFacts, Reference, read_rows},
    names::NameGenerator,
    positions::Pos,
    rng::WorldRng,
};

pub type RealSquads = BTreeMap<TeamId, Vec<RealPlayer>>;

/// What a club needs to name a matchday squad: players, keepers and outfielders.
const SQUAD_MIN: usize = 20;
const KEEPERS_MIN: usize = 2;
const OUTFIELD_MIN: usize = 18;
/// The positions generated fill takes in turn.
const FILL: [Pos; 10] = [
    Pos::CB, Pos::CM, Pos::ST, Pos::RB, Pos::DM, Pos::RW, Pos::LB, Pos::AM, Pos::LW, Pos::CB,
];

/// A league squad pack and the EA reference it seeds from, loaded once.
pub struct SquadSource {
    league: String,
    reference: Reference,
    rows: BTreeMap<u64, Parsed>,
    clubs: BTreeMap<String, Vec<PackPlayer>>,
}

#[derive(Deserialize)]
struct Pack {
    league: String,
    clubs: BTreeMap<String, Vec<PackPlayer>>,
}

#[derive(Deserialize)]
struct PackPlayer {
    name: String,
    age: Option<f64>,
    level: f64,
    ea_id: Option<u64>,
    height_cm: Option<u64>,
    positions: Option<Vec<String>>,
    foot: Option<String>,
    nation: Option<String>,
    trained: Option<crate::attributes::Trained>,
}

#[derive(Deserialize)]
struct Manifest {
    sha256: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SquadSourceError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot parse {path}: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{0} contains no club squads")]
    EmptyPack(PathBuf),
    #[error("{0} has no usable EA reference players")]
    NoReference(PathBuf),
}

fn read<T>(
    path: &Path,
    parse: impl FnOnce(&str) -> Result<T, serde_json::Error>,
) -> Result<T, SquadSourceError> {
    let text = fs::read_to_string(path).map_err(|source| SquadSourceError::Read {
        path: path.to_owned(),
        source,
    })?;
    parse(&text).map_err(|source| SquadSourceError::Parse {
        path: path.to_owned(),
        source,
    })
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, SquadSourceError> {
    read(path, |text| serde_json::from_str(text))
}

/// The real Championship's lift in the English world, in consensus z. EA and market values
/// put it 0.52 position-score skill below the Premier League (`diag_division_gap`), but
/// the strength priors, fitted on promoted clubs' Premier League results, put generated
/// squads 0.38 below, and at the wider gap the Championship scored 2.41 goals a match
/// against 2.53. The lift restores the priors' gap. Fitted on the squads, never on a
/// match result.
pub const CHAMPIONSHIP_LIFT: f64 = 0.37;
/// The real Championship's stretch about its own mean, refit on the career like the other
/// leagues' spreads: unstretched, its clubs' goal difference ran 0.76 to the prior over six
/// seasons; over 20, 1.15 gave 1.13 and 1.25 gave 1.26, and 1.1 gives 1.12.
pub const CHAMPIONSHIP_STRETCH: f64 = 1.1;

/// How far each country's real top division stands from its generated one, in position-score
/// skill (`diag_division_gap`, three seeds). The strength priors' gap from the first to the
/// second division agrees with the ratings' to within 0.03 to 0.09, so in a career on real squads the
/// clubs that keep generated ones move with the top, and the gap below the lowest real
/// division is the priors'. England's top is where the priors put it.
const TOPS: [(&str, f64); 5] = [
    (crate::GERMANY, -0.135),
    (crate::FRANCE, -0.211),
    (crate::SPAIN, -0.051),
    (crate::TURKEY, -0.260),
    (crate::ITALY, -0.107),
];

/// Lifts for real lower divisions whose ratings put them further below the division above
/// than the priors do by more than 0.04 of position-score skill, in consensus z, by pack
/// and tier (0 at the top). A third division's players are the ones EA and the markets
/// know least. Fitted on the squads, never on a match result.
const LIFTS: [(&str, usize, f64); 5] = [
    (crate::GERMANY, 1, 0.13),
    (crate::GERMANY, 2, 0.23),
    (crate::FRANCE, 2, 0.30),
    (crate::ITALY, 1, 0.27),
    (crate::ENGLAND_THREE, 2, 0.40),
];

/// How far a generated club's strength moves in a career on `pack`'s real squads, in the
/// ability scale's z.
pub(crate) fn generated_shift(pack: &str) -> f64 {
    TOPS.iter().find(|(name, _)| *name == pack).map_or(0.0, |(_, skill)| skill / crate::v2::skills::BASE_SPREAD)
}

/// The same for the clubs that come from abroad (`guests`), in goals a match: how far each
/// country's real top division stands from the generated sides its strengths describe, over
/// 100 worlds and 3,600 or more matches (`diag_ours_against_guests`; standard error 0.03).
/// England's fall short of the scale too, by an eighth of a goal. The gap between two clubs
/// is as wide as their strengths say everywhere but in Germany, whose Bayern are half of
/// what their results are.
const ABROAD: [(&str, f64); 6] = [
    (crate::ENGLAND, -0.12),
    (crate::GERMANY, -0.64),
    (crate::FRANCE, -0.77),
    (crate::SPAIN, -0.49),
    (crate::ITALY, -0.44),
    (crate::TURKEY, -1.10),
];

/// What a guest's strength moves by in a career on `pack`'s real squads, so that it is as
/// far from our clubs as it would be from generated ones.
pub(crate) fn guest_shift(pack: &str) -> f64 {
    let pack = if pack == crate::ENGLAND_THREE { crate::ENGLAND } else { pack };
    ABROAD.iter().find(|(name, _)| *name == pack).map_or(0.0, |(_, goals)| *goals)
}

fn home(pack: &str) -> Option<&'static crate::names::Home> {
    crate::names::HOMES.iter().find(|home| home.pack == pack)
}

impl SquadSource {
    pub fn load(squads: &Path, rows: &Path) -> Result<Self, SquadSourceError> {
        let Pack { league, clubs } = read_json(squads)?;
        if clubs.is_empty() {
            return Err(SquadSourceError::EmptyPack(squads.to_owned()));
        }
        let manifest: Manifest = read_json(&rows.with_extension("manifest.json"))?;
        let parsed: Vec<_> = read(rows, read_rows)?
            .iter()
            .filter_map(|row| row.parse().ok())
            .collect();
        if !parsed.iter().any(|row| row.reference) {
            return Err(SquadSourceError::NoReference(rows.to_owned()));
        }
        let reference = Reference::build(&manifest.sha256, &parsed);
        let rows = parsed.into_iter().map(|row| (row.ea_id, row)).collect();
        Ok(Self { league, reference, rows, clubs })
    }

    /// Draw each player's attributes at his consensus level for this world seed.
    /// Players without a matched EA row use the positional prior (design §B).
    pub fn seed(&self, seed: u64) -> Result<(RealSquads, String), WorldError> {
        self.seed_for(crate::PREMIER_LEAGUE, seed)
    }

    pub fn seed_for(&self, league: &str, seed: u64) -> Result<(RealSquads, String), WorldError> {
        if self.league != league {
            return Err(WorldError::InvalidSeed(format!(
                "{} squad pack cannot be used for {league}", self.league
            )));
        }
        let divisions = crate::league::divisions_of(league)?;
        let clubs: Vec<_> = divisions.iter().flatten().cloned().collect();
        // In a world of several divisions a short squad is filled with generated players.
        let world = crate::is_world(league);
        // Keep the consensus z and the reference player fixed. Regress the seed's
        // level contribution where the English spread exaggerates club differences.
        // This is fitted on the career, before the draw, never on a match result.
        // A country's world takes its top division's spread in every division, so the top
        // plays as its single league does and the gaps between divisions are as measured.
        let spread = match crate::league::top_of(league) {
            "la-liga" => 0.23,
            "super-lig" => 0.25,
            "ligue-1" => 0.28,
            "bundesliga" => 0.35,
            "serie-a" => 0.34,
            _ => ENGINE_SCALE.spread,
        };
        let scale = LevelScale { spread, ..ENGINE_SCALE };
        // Beside generated players a man is known by the level a generated one would need to
        // play as he does. Where every squad is real his own level says the same of him.
        let known = |seeded: &crate::attributes::SeededPlayer| {
            let level = seeded.level.unwrap_or(0.0);
            if world { scale.generated(level) } else { level }
        };
        let mut squads = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let rng = WorldRng::new(seed);
        let taken = self.clubs.values().flatten().map(|player| player.name.clone());
        let mut names = NameGenerator::excluding(&rng, home(league), taken);
        let mut filled = Vec::new();
        let (mut from_ea, mut from_prior) = (0, 0);
        let english = league == crate::ENGLAND || league == crate::ENGLAND_THREE;
        let second = |code: &str| english && clubs.iter().any(|club| {
            club.code.eq_ignore_ascii_case(code) && crate::league::opens_in_championship(club.id)
        });
        // The Championship's mean level, about which its stretch applies.
        let second_levels: Vec<f64> = self.clubs.iter().filter(|(code, _)| second(code))
            .flat_map(|(_, players)| players.iter().map(|p| self.reference.overall_z(p.level)))
            .collect();
        let second_mean = second_levels.iter().sum::<f64>() / second_levels.len().max(1) as f64;
        for (code, players) in &self.clubs {
            let club = clubs
                .iter()
                .find(|club| club.code.eq_ignore_ascii_case(code))
                .ok_or_else(|| {
                    WorldError::InvalidSeed(format!("the squad pack names an unknown club {code}"))
                })?;
            let tier = divisions.iter().position(|division| division.iter().any(|c| c.id == club.id));
            let lift = LIFTS.iter().find(|(pack, of, _)| *pack == league && Some(*of) == tier).map_or(0.0, |(.., z)| *z);
            let least = if world { 1 } else { SQUAD_MIN };
            if squads.contains_key(&club.id) || !(least..=99).contains(&players.len()) {
                return Err(WorldError::InvalidSeed(format!("invalid squad for {code}")));
            }
            let mut squad = Vec::with_capacity(players.len());
            for (index, player) in players.iter().enumerate() {
                if player.name.trim().is_empty() || !(1.0..=99.0).contains(&player.level)
                    || player.ea_id.is_some_and(|id| !seen.insert(id))
                {
                    return Err(WorldError::InvalidSeed(format!(
                        "{code}: invalid or duplicate player at row {}", index + 1
                    )));
                }
                let height_cm = player.height_cm.and_then(|height| u16::try_from(height).ok());
                let person = PersonId(club.id.0 * 100 + index as u64 + 1);
                let mut level = self.reference.overall_z(player.level);
                if second(code) {
                    level = second_mean + CHAMPIONSHIP_STRETCH * (level - second_mean)
                        + CHAMPIONSHIP_LIFT;
                }
                level += lift;
                let mut seeded = match player.ea_id.and_then(|id| self.rows.get(&id)) {
                    Some(row) => {
                        from_ea += 1;
                        let mut row = row.clone();
                        row.height_cm = height_cm.or(row.height_cm);
                        self.reference.seed_at_level(seed, person, &row, level, scale)
                    }
                    None => {
                        from_prior += 1;
                        let positions: Vec<_> = player
                            .positions
                            .iter()
                            .flatten()
                            .filter_map(|position| Pos::parse(position))
                            .collect();
                        let (&primary, alternates) = positions.split_first().ok_or_else(|| {
                            WorldError::InvalidSeed(format!("{}: no known position", player.name))
                        })?;
                        let facts = PriorFacts {
                            primary,
                            alternates: alternates.to_vec(),
                            foot: match player.foot.as_deref() {
                                Some("Left") => Some(Foot::Left),
                                Some("Right") => Some(Foot::Right),
                                _ => None,
                            },
                            height_cm,
                        };
                        self.reference.seed_from_prior(seed, person, &facts, level, scale)
                    }
                };
                if player.age.is_some_and(|age| !(0.0..=100.0).contains(&age)) {
                    return Err(WorldError::InvalidSeed(format!("invalid age in {code}")));
                }
                seeded.simulated = Some(Box::new(crate::hidden::Simulated::draw(
                    seed, person, player.age, seeded.primary, &seeded.attributes,
                )));
                seeded.nation = player.nation.clone();
                seeded.trained = player.trained;
                squad.push(RealPlayer { name: player.name.clone(), latent: known(&seeded), seeded });
            }
            if world {
                let short = self.fill(seed, league, club.id, &mut squad, &mut names, scale, &known);
                if short > 0 {
                    filled.push(format!("{} {short}", club.code));
                }
            }
            let keepers = squad.iter().filter(|p| p.seeded.primary == Pos::GK).count();
            if keepers < KEEPERS_MIN || squad.len() - keepers < OUTFIELD_MIN {
                return Err(WorldError::InvalidSeed(format!(
                    "{code} needs two keepers and 18 outfield players for a full matchday squad"
                )));
            }
            squads.insert(club.id, squad);
        }
        // The top division must be whole. A lower one is whole or left out altogether, and
        // then its clubs keep generated squads, as the pool does.
        for (tier, division) in divisions.iter().enumerate() {
            let named = division.iter().filter(|club| squads.contains_key(&club.id)).count();
            if named != division.len() && (tier == 0 || named > 0) {
                return Err(WorldError::InvalidSeed("incomplete league squad pack".into()));
            }
        }
        let mut summary = format!(
            "Real squads for {} clubs: {from_ea} players seeded from EA, {from_prior} from the positional prior.",
            squads.len()
        );
        if squads.len() < clubs.len() {
            summary += &format!(" The other {} clubs keep generated squads.",
                clubs.len() - squads.len());
        }
        if !filled.is_empty() {
            summary += &format!(" Short squads filled with generated players: {}.",
                filled.join(", "));
        }
        Ok((squads, summary))
    }

    /// Add generated players to a squad too small to play, at the level of its own
    /// lower quarter; returns how many. None of them is a real person.
    fn fill(
        &self,
        seed: u64,
        league: &str,
        club: TeamId,
        squad: &mut Vec<RealPlayer>,
        names: &mut NameGenerator<'_>,
        scale: LevelScale,
        known: &dyn Fn(&crate::attributes::SeededPlayer) -> f64,
    ) -> usize {
        let keepers = squad.iter().filter(|p| p.seeded.primary == Pos::GK).count();
        let outfield = squad.len() - keepers;
        let need_keepers = KEEPERS_MIN.saturating_sub(keepers);
        let need_outfield = OUTFIELD_MIN.saturating_sub(outfield)
            .max(SQUAD_MIN.saturating_sub(squad.len() + need_keepers));
        let need = need_keepers + need_outfield;
        if need == 0 {
            return 0;
        }
        let mut levels: Vec<f64> = squad.iter().filter_map(|p| p.seeded.level).collect();
        levels.sort_by(f64::total_cmp);
        let level = levels.get(levels.len() / 4).copied().unwrap_or(0.0);
        let country = match league {
            crate::GERMANY => Some("GER"),
            crate::FRANCE => Some("FRA"),
            crate::SPAIN => Some("ESP"),
            crate::TURKEY => Some("TUR"),
            crate::ITALY => Some("ITA"),
            _ => None,
        };
        let rng = WorldRng::new(seed);
        for extra in 0..need {
            let person = PersonId(club.0 * 100 + squad.len() as u64 + 1);
            let primary = if extra < need_keepers {
                Pos::GK
            } else {
                FILL[(extra - need_keepers) % FILL.len()]
            };
            let facts = PriorFacts {
                primary, alternates: Vec::new(), foot: None, height_cm: None,
            };
            let mut seeded = self.reference.seed_from_prior(seed, person, &facts, level, scale);
            seeded.simulated = Some(Box::new(crate::hidden::Simulated::draw(
                seed, person, None, seeded.primary, &seeded.attributes,
            )));
            seeded.nation = Some(crate::names::nation(&rng, home(league), person.0, country).into());
            squad.push(RealPlayer { name: names.name_at(person.0, country), latent: known(&seeded), seeded });
        }
        need
    }
}
