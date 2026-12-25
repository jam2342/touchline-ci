//! Who each club is on the screen: its ground, its city and its kit colours (spec 08
//! venues; content data, private use). Keyed by the pack's three-letter code, so careers
//! saved before this existed get it too. Clubs outside the file (the four-club test pack)
//! have none, and the desktop falls back to a colour derived from the code.

use std::{collections::BTreeMap, sync::OnceLock};

use serde::{Deserialize, Serialize};

const IDENTITY: &str = include_str!("../../../data/club_identity_2026_27.json");

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClubIdentity {
    pub code: String,
    pub stadium: String,
    pub city: String,
    /// Home shirt colour, `#rrggbb`.
    pub home: String,
    /// Change shirt colour, worn when the home shirt would clash.
    pub change: String,
}

#[derive(Deserialize)]
struct File {
    clubs: Vec<ClubIdentity>,
}

fn table() -> &'static BTreeMap<String, ClubIdentity> {
    static TABLE: OnceLock<BTreeMap<String, ClubIdentity>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let file: File = serde_json::from_str(IDENTITY).expect("bundled club identity parses");
        let leagues = include_str!("../../../data/leagues/identities.json");
        let extra: File = serde_json::from_str(leagues)
            .expect("bundled league identities parse");
        file.clubs.into_iter().chain(extra.clubs)
            .map(|club| (club.code.clone(), club)).collect()
    })
}

/// The club's identity, if the bundled data knows its code.
pub fn club_identity(code: &str) -> Option<&'static ClubIdentity> {
    table().get(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_league_club_has_a_distinct_identity() {
        // Every club of every world, once: the English world repeats the Premier League
        // and adds the Championship and its pool.
        let mut clubs: Vec<_> = crate::world_packs()
            .flat_map(|name| crate::league_clubs(name).expect("pack loads")).collect();
        clubs.extend(crate::league::ImportedWorld::england().expect("england loads").pool.into_values());
        clubs.extend(crate::league::ImportedWorld::england_three().expect("england loads").pool.into_values());
        for nation in [crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::TURKEY, crate::ITALY] {
            clubs.extend(crate::league::ImportedWorld::for_pack(nation).expect("the nation loads").pool.into_values());
        }
        let mut seen = std::collections::BTreeSet::new();
        clubs.retain(|club| seen.insert(club.id));
        for club in &clubs {
            let identity = club_identity(&club.code).expect("identity for every club");
            for colour in [&identity.home, &identity.change] {
                assert!(
                    colour.len() == 7
                        && colour.starts_with('#')
                        && colour[1..].chars().all(|c| c.is_ascii_hexdigit()),
                    "{}: bad colour {colour}",
                    club.code
                );
            }
            assert!(!identity.stadium.is_empty() && !identity.city.is_empty());
        }
        assert_eq!(table().len(), clubs.len());
    }
}
