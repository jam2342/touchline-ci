//! Club and association coefficients (rules/uefa.md, from Annex D of the Champions League
//! regulations), in exact thousandths.
//!
//! What a club gets and what its association gets are not the same. A club has nothing for a
//! match in qualifying or in February's play-offs, but something for going out of the
//! Conference League's qualifying, and a least figure for a league phase. Its association
//! counts every match, qualifying at half, and neither of those two.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use super::data::data;
use super::{Association, Competition, Round, associations};
use crate::TeamId;

/// Seasons in a five-year figure.
pub const WINDOW: i32 = 5;

/// What one club did in one European season.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Run {
    /// Won and drawn in qualifying and August's play-offs, in any competition.
    pub qualifying: [u32; 2],
    /// The round of the Conference League's qualifying it went out in.
    pub out: Option<Round>,
    pub league: Option<LeagueRun>,
}

/// From the league phase on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LeagueRun {
    pub competition: Competition,
    /// 0 for first.
    pub place: usize,
    /// Won and drawn in the league phase and from the round of 16 on. A match level after
    /// extra time is a draw, whoever wins the shoot-out.
    pub matches: [u32; 2],
    /// Won and drawn in the knockout phase play-offs.
    pub play_offs: [u32; 2],
    /// Rounds reached from the round of 16 to the final.
    pub rounds: u32,
}

/// For a place in the league phase, in thousandths.
pub fn place_bonus(competition: Competition, place: usize) -> i64 {
    let place = place as i64;
    match competition {
        Competition::Champions => (12_000 - 250 * place).max(6_000),
        Competition::Europa => (6_000 - 250 * place).max(0),
        // A quarter of a point a place to 9th, an eighth after it.
        Competition::Conference if place <= 8 => 4_000 - 250 * place,
        Competition::Conference => (2_000 - 125 * (place - 8)).max(0),
    }
}

/// For each round from the round of 16 on.
pub fn round_bonus(competition: Competition) -> i64 {
    [1_500, 1_000, 500][competition as usize]
}

/// The least a club has for a season with a league phase.
pub fn minimum(competition: Competition) -> i64 {
    [0, 3_000, 2_500][competition as usize]
}

fn points([won, drawn]: [u32; 2]) -> i64 {
    2_000 * i64::from(won) + 1_000 * i64::from(drawn)
}

impl LeagueRun {
    fn bonus(&self) -> i64 {
        place_bonus(self.competition, self.place) + round_bonus(self.competition) * i64::from(self.rounds)
    }
}

impl Run {
    /// The club's own season.
    pub fn club(&self) -> i64 {
        if let Some(league) = &self.league {
            return (points(league.matches) + league.bonus()).max(minimum(league.competition));
        }
        match self.out {
            Some(Round::Q1) => 1_000,
            Some(Round::Q2) => 1_500,
            Some(Round::Q3) => 2_000,
            Some(Round::PlayOff) => 2_500,
            _ => 0,
        }
    }

    /// What it brings its association.
    pub fn association(&self) -> i64 {
        let league = self.league.map_or(0, |l| points(l.matches) + points(l.play_offs) + l.bonus());
        points(self.qualifying) / 2 + league
    }
}

/// An association's season: its clubs' points over the clubs that entered, cut to three
/// decimals and never rounded up.
pub fn association_season(points: i64, entered: usize) -> i64 {
    if entered == 0 { 0 } else { points / entered as i64 }
}

/// A fifth of the association's five years, cut: the least any of its clubs is ranked on.
pub fn floor(association_five: i64) -> i64 {
    association_five / 5
}

/// Every season of every club and association so far, by the year it began.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Ledger {
    associations: BTreeMap<Association, BTreeMap<i32, i64>>,
    clubs: BTreeMap<TeamId, BTreeMap<i32, i64>>,
}

/// Better figures first, for a sort: the total, then the latest season, and back.
fn better(a: (i64, [i64; 5]), b: (i64, [i64; 5])) -> Ordering {
    b.cmp(&a)
}

impl Ledger {
    /// As it stood in the summer of 2026.
    pub fn opening() -> Self {
        let data = data();
        Self {
            associations: associations().map(|a| (a, data.associations[usize::from(a.0)].seasons.clone())).collect(),
            clubs: data
                .clubs
                .iter()
                .map(|c| (c.id, (2021..).zip(c.seasons).filter(|&(_, v)| v > 0).collect()))
                .collect(),
        }
    }

    /// The latest season first, for the five that ended by the summer of `year`.
    fn latest(seasons: Option<&BTreeMap<i32, i64>>, year: i32) -> [i64; 5] {
        std::array::from_fn(|i| {
            seasons.and_then(|s| s.get(&(year - 1 - i as i32))).copied().unwrap_or(0)
        })
    }

    /// The association's five seasons ended by the summer of `year`, added up.
    pub fn association_five(&self, association: Association, year: i32) -> i64 {
        Self::latest(self.associations.get(&association), year).iter().sum()
    }

    pub fn association_in(&self, association: Association, year: i32) -> i64 {
        self.associations.get(&association).and_then(|s| s.get(&year)).copied().unwrap_or(0)
    }

    pub fn club_in(&self, club: TeamId, year: i32) -> i64 {
        self.clubs.get(&club).and_then(|s| s.get(&year)).copied().unwrap_or(0)
    }

    /// The figure a club is seeded on in the season that begins in `year`: its five seasons
    /// just ended, or the floor of its association.
    pub fn club_five(&self, club: TeamId, association: Association, year: i32) -> i64 {
        let own: i64 = Self::latest(self.clubs.get(&club), year).iter().sum();
        own.max(floor(self.association_five(association, year)))
    }

    /// Associations by the five seasons ended by the summer of `year`. Level ones go by the
    /// latest season, then the one before, and so on.
    pub fn ranking(&self, year: i32) -> Vec<Association> {
        let mut all: Vec<Association> = associations().collect();
        let key = |a: &Association| {
            let seasons = Self::latest(self.associations.get(a), year);
            (seasons.iter().sum::<i64>(), seasons)
        };
        all.sort_by(|a, b| better(key(a), key(b)).then(a.cmp(b)));
        all
    }

    /// The table the access list for the season beginning in `year` is drawn on: it closed a
    /// year before.
    pub fn access_ranking(&self, year: i32) -> Vec<Association> {
        self.ranking(year - 1)
    }

    /// The associations with the best single season just ended, whose leagues each get a
    /// European Performance Spot in the season beginning in `year`.
    pub fn performance_spots(&self, year: i32) -> [Association; 2] {
        let rank = self.ranking(year);
        // They go to leagues, which Liechtenstein has not, and Russia may not enter.
        let barred = [Association::liechtenstein(), Association::russia()];
        let mut all: Vec<Association> = rank.iter().copied().filter(|a| !barred.contains(a)).collect();
        all.sort_by_key(|&a| (-self.association_in(a, year - 1), rank.iter().position(|&r| r == a)));
        [all[0], all[1]]
    }

    /// Clubs in seeding order for the season beginning in `year`. Level ones go by the latest
    /// season, the one before and so on, then by their association, then as they were given,
    /// which should be by league place.
    pub fn seeding(&self, clubs: &[(TeamId, Association)], year: i32) -> Vec<TeamId> {
        let rank = self.ranking(year);
        let mut rows: Vec<_> = clubs
            .iter()
            .enumerate()
            .map(|(i, &(club, association))| {
                let key = (self.club_five(club, association, year), Self::latest(self.clubs.get(&club), year));
                (key, rank.iter().position(|&r| r == association), i, club)
            })
            .collect();
        rows.sort_by(|a, b| better(a.0, b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
        rows.into_iter().map(|r| r.3).collect()
    }

    /// Writes the season that began in `year` down. `entered` has every club that took part.
    pub fn close(&mut self, year: i32, entered: &[(TeamId, Association, Run)]) {
        let mut totals: BTreeMap<Association, (i64, usize)> = BTreeMap::new();
        for (club, association, run) in entered {
            let total = totals.entry(*association).or_default();
            total.0 += run.association();
            total.1 += 1;
            if run.club() > 0 {
                self.clubs.entry(*club).or_default().insert(year, run.club());
            }
        }
        for association in associations() {
            let season = match totals.get(&association) {
                Some(&(points, clubs)) => association_season(points, clubs),
                // Suspended: UEFA gives it its worst of the last five seasons in place of the
                // one it does not play (S; the file's 4.333 a season).
                None if association == Association::russia() => RUSSIA,
                None => 0,
            };
            self.associations.entry(association).or_default().insert(year, season);
        }
        // A figure looks back seven seasons at most: five, a year late, and the one before.
        for seasons in self.associations.values_mut().chain(self.clubs.values_mut()) {
            seasons.retain(|&y, _| y > year - 8);
        }
    }
}

/// What Russia is credited with for each season it is banned.
pub const RUSSIA: i64 = 4_333;

#[cfg(test)]
mod tests {
    use super::super::facts::{facts, runs};
    use super::*;

    fn run_of(year: i32, club: &str) -> Run {
        let id = facts().names[club];
        runs(year).into_iter().find(|r| r.0 == id).unwrap().2
    }

    /// Worked examples 1, 2 and 4 of rules/uefa.md, each added up by hand there.
    #[test]
    fn worked_seasons_of_clubs() {
        let real = run_of(2025, "Real Madrid");
        assert_eq!((real.club(), real.association()), (27_000, 31_000));
        let palace = run_of(2025, "Crystal Palace");
        assert_eq!((palace.club(), palace.association()), (21_875, 26_375));
        let nice = run_of(2025, "Nice");
        assert_eq!(nice.club(), 3_000);
        assert_eq!(nice.league.unwrap().matches, [1, 0]);
    }

    /// Every association's 2024/25 and 2025/26 as UEFA published them, from every result.
    /// Ireland's divisor in 2025/26 has a fifth club, refused its place for sharing an owner.
    #[test]
    fn both_seasons_of_every_association_come_out_as_published() {
        for year in [2024, 2025] {
            let mut totals: BTreeMap<Association, (i64, usize)> = BTreeMap::new();
            for (_, association, run) in runs(year) {
                let t = totals.entry(association).or_default();
                *t = (t.0 + run.association(), t.1 + 1);
            }
            let published = Ledger::opening();
            assert_eq!(totals.len(), 54);
            for (association, (points, clubs)) in totals {
                let refused = usize::from(year == 2025 && association.name() == "Republic of Ireland");
                assert_eq!(
                    association_season(points, clubs + refused),
                    published.association_in(association, year),
                    "{} {year}", association.name(),
                );
            }
        }
    }

    /// The clubs' seasons in pools.json are the same sums done in Python; here from the
    /// results again, for all that entered and are in the pools.
    #[test]
    fn the_pools_have_every_clubs_two_seasons() {
        let mut checked = 0;
        for year in [2024, 2025] {
            for (id, _, run) in runs(year) {
                if let Some(club) = super::super::club(id) {
                    assert_eq!(club.seasons[(year - 2021) as usize], run.club(), "{} {year}", club.name);
                    checked += 1;
                }
            }
        }
        assert!(checked > 400, "{checked}");
    }

    /// The five-year figure of every one of the 237 entrants of 2026/27, as they were seeded,
    /// and worked example 3: a fifth of England's 119.519 is 23.903.
    #[test]
    fn every_entrant_is_seeded_on_its_real_figure() {
        let ledger = Ledger::opening();
        assert_eq!(floor(119_519), 23_903);
        let england = Association::named("England").unwrap();
        assert_eq!(ledger.association_five(england, 2026), 119_519);
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../../../../data/uefa/clubs.json")).unwrap();
        let entrants = file["entrants_2026_27"].as_array().unwrap();
        assert_eq!(entrants.len(), 237);
        for e in entrants {
            let id = facts().names.get(e["club"].as_str().unwrap()).copied()
                .filter(|id| super::super::club(*id).is_some())
                .unwrap_or_else(|| panic!("{} is in the pools", e["club"]));
            let figure = ledger.club_five(id, facts().country[&id], 2026);
            let real = super::super::data::milli(e["coefficient"].as_f64().unwrap());
            assert_eq!(figure, real, "{}", e["club"]);
        }
    }

    /// Both access tables and both pairs of Performance Spots, as published.
    #[test]
    fn the_rankings_are_the_published_ones() {
        let ledger = Ledger::opening();
        assert_eq!(ledger.access_ranking(2026), facts().rankings[&2026]);
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../../../../data/uefa/associations.json")).unwrap();
        for row in file["associations"].as_array().unwrap() {
            let association = Association::named(row["association"].as_str().unwrap()).unwrap();
            for year in [2026, 2027] {
                let rank = row["rank"][format!("{year}/{}", year - 1999)].as_u64().unwrap() as usize;
                assert_eq!(ledger.access_ranking(year)[rank - 1], association, "{} {year}", association.name());
            }
        }
        // 2024/25: England 29.464 and Spain 23.892 were the best; 2025/26 England and Spain.
        let names = ledger.performance_spots(2026).map(Association::name);
        assert_eq!(names, ["England", "Spain"]);
    }

    /// Closing a season writes what the rules give, and the window moves by one year.
    #[test]
    fn a_closed_season_enters_the_window() {
        let mut ledger = Ledger::opening();
        let england = Association::named("England").unwrap();
        let before = ledger.association_five(england, 2026) - ledger.association_in(england, 2021);
        let club = TeamId(1);
        // Out in the Conference League's Q2 after a win and a defeat in Q1 and two defeats.
        let run = Run { qualifying: [2, 1], out: Some(Round::Q2), league: None };
        assert_eq!((run.club(), run.association()), (1_500, 2_500));
        ledger.close(2026, &[(club, england, run), (TeamId(2), england, Run::default())]);
        assert_eq!(ledger.association_in(england, 2026), 1_250);
        assert_eq!(ledger.association_five(england, 2027), before + 1_250);
        assert_eq!(ledger.club_in(club, 2026), 1_500);
        assert_eq!(ledger.association_in(Association::russia(), 2026), 4_333);
        // The access list lags a year: 2027/28's was drawn before this season closed.
        assert_eq!(ledger.access_ranking(2027), Ledger::opening().access_ranking(2027));
    }
}
