//! Europe from one season to the next: who holds what, every coefficient, and who enters.
//!
//! A `Continent` stands for one season. It begins as 2026/27 did and `turn`s into the next
//! when all three finals are played and our own league and cups are over. It is made of the
//! seed and our own clubs' results alone, so a career that has them can build it again.

use std::collections::BTreeMap;

use super::abroad::{self, Domestic};
use super::access::{self, Field, Summer};
use super::coefficients::{Ledger, Run};
use super::edition::{Edition, MatchKey, Season, edition};
use super::{Association, Competition, OPENING, Played, associations, data};
use crate::rng::WorldRng;
use crate::{SimInstant, TeamId};

#[derive(Debug)]
pub struct Continent {
    rng: WorldRng,
    /// The year this season begins in.
    pub year: i32,
    pub own: Association,
    pub field: Field,
    /// Every season before this one.
    pub ledger: Ledger,
    /// The holders of the three titles.
    pub holders: [(TeamId, Association); 3],
}

impl Continent {
    /// 2026/27, with the clubs that really entered. `own` is the association whose clubs are
    /// in the world.
    pub fn opening(seed: u64, own: Association) -> Self {
        let holder = |name: &str| {
            let club = data::data().clubs.iter().find(|c| c.name == name).expect("the holders are in the pools");
            (club.id, club.association)
        };
        Self {
            rng: WorldRng::new(seed),
            year: OPENING,
            own,
            field: access::opening(),
            ledger: Ledger::opening(),
            holders: ["Paris Saint-Germain", "Aston Villa", "Crystal Palace"].map(holder),
        }
    }

    /// The season as it stands at `now`, given our own clubs' results so far.
    pub fn edition(&self, played: &BTreeMap<MatchKey, Played>, now: SimInstant) -> Edition {
        edition(&Season {
            rng: &self.rng, year: self.year, own: self.own, field: &self.field, ledger: &self.ledger,
            holder: self.holders[0].0, played, now,
        })
    }

    /// The next season, once this one is over. `own` is how our league and cups ended.
    pub fn turn(&self, done: &Edition, own: Domestic) -> Self {
        assert!(done.is_over() && done.year == self.year, "the season is over");
        let mut ledger = self.ledger.clone();
        let entered: Vec<(TeamId, Association, Run)> =
            done.runs().into_iter().map(|(club, run)| (club, done.entered[&club], run)).collect();
        ledger.close(self.year, &entered);
        let year = self.year + 1;
        let mut domestic: BTreeMap<Association, Domestic> = associations()
            .filter(|&a| a != self.own && a != Association::russia())
            .map(|a| (a, abroad::domestic(&self.rng, a, self.year)))
            .collect();
        domestic.insert(self.own, own);
        let holders = Competition::ALL.map(|c| {
            let club = done.winner(c).expect("it is over");
            (club, done.entered[&club])
        });
        let field = access::field(&Summer {
            ranking: &ledger.access_ranking(year),
            domestic: &domestic,
            holders,
            spots: ledger.performance_spots(year),
            coefficient: &|club, association| ledger.club_five(club, association, year),
        });
        Self { rng: self.rng.clone(), year, own: self.own, field, ledger, holders }
    }

    /// Another club's level this season, in the unit of `abroad`.
    pub fn level(&self, club: TeamId) -> f64 {
        abroad::level(&self.rng, club, self.year)
    }

    pub(crate) fn rng(&self) -> &WorldRng {
        &self.rng
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::collections::BTreeSet;

    use super::super::access::Stage;
    use super::super::{Round, clubs_of};
    use super::*;

    pub(crate) const SIX: [&str; 6] = ["England", "Spain", "Italy", "Germany", "France", "Turkey"];

    /// A result for one of our matches, as if both clubs were abroad: what the engine will
    /// give in its place.
    pub(crate) fn stand_in(continent: &Continent, edition: &Edition, key: &MatchKey) -> Played {
        let fixture = edition.fixtures.iter().find(|f| f.key == *key).unwrap();
        let stream = continent.rng.stream(0xfff2, key.home.0 << 32 | key.away.0, continent.year as u64, key.round as u16);
        let levels = [continent.level(key.home), continent.level(key.away)];
        let ninety = abroad::quick(stream, levels, fixture.neutral);
        match fixture.ahead {
            Some(ahead) => abroad::settle(stream, levels, fixture.neutral, ahead, ninety),
            None => ninety,
        }
    }

    pub(crate) fn end() -> SimInstant {
        SimInstant::from_seconds(i64::from(i32::MAX) * 4)
    }

    /// Plays a season to its end, all our due matches at a time.
    pub(crate) fn finish(continent: &Continent) -> (Edition, BTreeMap<MatchKey, Played>) {
        let mut played = BTreeMap::new();
        loop {
            let now = continent.edition(&played, end());
            if now.is_over() {
                assert!(now.due().is_empty() && now.next.is_none());
                return (now, played);
            }
            // A second leg waits for the first.
            let ready: Vec<MatchKey> = now.due().iter().filter(|f| f.number == 1 || f.tie.is_none() || f.ahead.is_some()).map(|f| f.key).collect();
            assert!(!ready.is_empty(), "{} waits for nothing", continent.year);
            for key in ready {
                played.insert(key, stand_in(continent, &now, &key));
            }
        }
    }

    /// Our own league and cups, drawn as those abroad are.
    pub(crate) fn own_domestic(continent: &Continent) -> Domestic {
        abroad::domestic(&continent.rng, continent.own, continent.year)
    }

    /// What every season must be.
    fn check(continent: &Continent, e: &Edition) {
        let clubs_in = |s: &Stage| e.ties.iter().filter(|t| t.stage == *s).count() * 2;
        for c in Competition::ALL {
            let league = e.leagues[c as usize].as_ref().unwrap();
            let clubs: BTreeSet<TeamId> = league.clubs.iter().copied().collect();
            assert_eq!((clubs.len(), league.clubs.len(), league.eased), (36, 36, league.eased.min(2)));
            assert!(league.table.iter().all(|r| r.played as usize == c.matchdays()));
            let count = |r: Round| e.fixtures.iter().filter(|f| f.key.competition == c && f.key.round == r).count();
            assert_eq!(count(Round::League), 18 * c.matchdays());
            assert_eq!(Round::KNOCKOUTS.map(count), [16, 16, 8, 4, 1]);
            // The better side at home second, all the way, by the inherited seed.
            let place = |t: TeamId| league.table.iter().position(|r| r.club == t).unwrap();
            for tie in e.ties.iter().filter(|t| t.stage == Stage { competition: c, champions: false, round: Round::Sixteen }) {
                assert!(place(tie.clubs[1].unwrap()) < 8 && (8..24).contains(&place(tie.clubs[0].unwrap())));
            }
        }
        for (key, n) in [("ucl.champions_path.Q2", 24), ("ucl.champions_path.PO", 10), ("uel.play_offs.PO", 24), ("uecl.main_path.PO", 38)] {
            assert_eq!(clubs_in(&Stage::from_key(key).unwrap()), n, "{} {key}", continent.year);
        }
        // Everyone in a league phase, or beaten in qualifying on the way: nobody is lost.
        let runs = e.runs();
        assert_eq!(runs.values().filter(|r| r.league.is_some()).count(), 108);
        for (club, run) in &runs {
            assert!(run.league.is_some() != run.out.is_some(), "{} {club:?} {run:?}", continent.year);
        }
        // No club is asked to play twice in a night, or nearer than two days.
        let mut nights: BTreeMap<TeamId, Vec<SimInstant>> = BTreeMap::new();
        for f in &e.fixtures {
            for t in [f.key.home, f.key.away] {
                nights.entry(t).or_default().push(f.at);
            }
        }
        for (club, mut times) in nights {
            times.sort();
            assert!(times.windows(2).all(|w| w[1].seconds() - w[0].seconds() >= 5 * 86_400), "{} {club:?}", continent.year);
        }
    }

    /// 2026/27 begins as it was: 237 clubs, 214 qualifying ties with their real scores, whose
    /// winners and losers make up exactly the real league phases (`draw_league` insists).
    #[test]
    fn the_first_season_begins_as_it_was() {
        for name in SIX {
            let own = Association::named(name).unwrap();
            let continent = Continent::opening(1, own);
            let start = continent.edition(&BTreeMap::new(), "2026-09-01T12:00:00Z".parse().unwrap());
            assert_eq!(start.entered.len(), 237);
            assert_eq!(start.ties.iter().filter(|t| t.winner.is_some()).count(), 214);
            assert!(start.ties.iter().all(|t| t.stage.round.is_qualifying()));
            let due = start.due();
            let ours: BTreeSet<TeamId> = clubs_of(own).map(|c| c.id).filter(|t| start.leagues.iter().flatten().any(|l| l.clubs.contains(t))).collect();
            // Eight matches each (six in the Conference League), none between two of them.
            let want: usize = Competition::ALL.iter().map(|&c| c.matchdays() * start.leagues[c as usize].as_ref().unwrap().clubs.iter().filter(|t| ours.contains(t)).count()).sum();
            assert_eq!(due.len(), want, "{name}");
            // Its points before the league phases, as the pools' script counted them.
            let qualifying: i64 = start.runs().iter().filter(|(c, _)| start.entered[c] == own)
                .map(|(_, r)| 1_000 * i64::from(r.qualifying[0]) + 500 * i64::from(r.qualifying[1])).sum();
            let file: serde_json::Value = serde_json::from_str(include_str!("../../../../data/uefa/pools.json")).unwrap();
            assert_eq!(file["qualifying"][name].as_i64().unwrap_or(0), qualifying, "{name}");
        }
    }

    /// Going day by day and going straight to the end are the same season: with our results
    /// handed in one at a time, no draw, date or score that was told ever changes.
    #[test]
    fn stepping_and_skipping_are_the_same() {
        let mut continent = Continent::opening(4, Association::named("Turkey").unwrap());
        for _ in 0..2 {
            let (whole, all) = finish(&continent);
            let mut played = BTreeMap::new();
            let mut told: BTreeMap<MatchKey, (SimInstant, Option<Played>)> = BTreeMap::new();
            let mut now: SimInstant = format!("{}-06-10T12:00:00Z", continent.year).parse().unwrap();
            let mut steps = 0;
            loop {
                let seen = continent.edition(&played, now);
                for f in &seen.fixtures {
                    if let Some((at, result)) = told.insert(f.key, (f.at, f.result)) {
                        assert!(at == f.at && (result.is_none() || result == f.result), "{:?}", f.key);
                    }
                }
                // Nothing is told before it is over.
                assert!(seen.fixtures.iter().all(|f| f.result.is_none() || f.at <= now || continent.year == OPENING));
                let Some(next) = seen.next else { break };
                // The world plays a match of ours when its time comes.
                if let Some(f) = seen.due().into_iter().find(|f| f.at <= now) {
                    played.insert(f.key, all[&f.key]);
                } else {
                    now = SimInstant::from_seconds(next.seconds().max(now.seconds() + 3_600));
                }
                steps += 1;
            }
            assert!(steps > 100);
            assert_eq!(continent.edition(&played, now), whole);
            continent = continent.turn(&whole, own_domestic(&continent));
        }
    }

    /// A match of ours comes to be known only at one of `moments`, or in the hours before it
    /// if a match of ours settles a tie that evening: so a career that looks only at the
    /// moments misses nothing, and is late by an evening at most.
    #[test]
    fn our_matches_are_told_only_at_the_moments() {
        for name in ["England", "Turkey"] {
            let mut continent = Continent::opening(6, Association::named(name).unwrap());
            for _ in 0..2 {
                let (whole, all) = finish(&continent);
                let kick_off: BTreeMap<MatchKey, SimInstant> = whole.fixtures.iter().map(|f| (f.key, f.at)).collect();
                let known = |at: SimInstant| -> BTreeSet<MatchKey> {
                    let played = all.iter().filter(|(key, _)| kick_off[key] <= at).map(|(k, p)| (*k, *p)).collect();
                    let seen = continent.edition(&played, at);
                    seen.fixtures.iter().filter(|f| seen.ours(f)).map(|f| f.key).collect()
                };
                let moments = super::super::edition::moments(continent.year);
                for two in moments.windows(2) {
                    let noon = SimInstant::from_seconds(two[1].seconds() / 86_400 * 86_400 + 11 * 3_600);
                    let before = noon.min(SimInstant::from_seconds(two[1].seconds() - 1)).max(two[0]);
                    assert!(known(two[0]) == known(before), "{name} {} after {}", continent.year, two[0]);
                }
                assert!(known(*moments.last().unwrap()) == known(end()));
                continent = continent.turn(&whole, own_domestic(&continent));
            }
        }
    }

    /// What a look at a season costs, early and late in it.
    #[test]
    #[ignore = "a measurement"]
    fn diag_what_a_look_costs() {
        let mut continent = Continent::opening(4, Association::named("England").unwrap());
        for _ in 0..3 {
            let (done, played) = finish(&continent);
            for (what, now) in [("August", format!("{}-08-10T12:00:00Z", continent.year)), ("November", format!("{}-11-01T12:00:00Z", continent.year)), ("June", format!("{}-06-20T12:00:00Z", continent.year + 1))] {
                let start = std::time::Instant::now();
                for _ in 0..20 {
                    std::hint::black_box(continent.edition(&played, now.parse().unwrap()));
                }
                println!("{} {what}: {:.2} ms", continent.year, start.elapsed().as_secs_f64() * 50.0);
            }
            let start = std::time::Instant::now();
            continent = continent.turn(&done, own_domestic(&continent));
            println!("turning: {:.2} ms", start.elapsed().as_secs_f64() * 1_000.0);
        }
    }

    fn years(own: &str, seed: u64, seasons: usize) -> Vec<String> {
        let mut continent = Continent::opening(seed, Association::named(own).unwrap());
        let mut winners = Vec::new();
        for _ in 0..seasons {
            let (done, _) = finish(&continent);
            check(&continent, &done);
            // From the second season the qualifying is ours to draw, whatever was moved up or
            // down: the first rounds differ in size, 195 clubs or so start in it.
            winners.push(Competition::ALL.map(|c| super::super::club(done.winner(c).unwrap()).map_or("ours".into(), |k| k.name.clone())).join(", "));
            continent = continent.turn(&done, own_domestic(&continent));
        }
        winners
    }

    /// Who wins, and where the associations end up: 60 careers of 20 seasons, our own clubs
    /// playing as they would abroad.
    #[test]
    #[ignore = "a measurement"]
    fn diag_who_wins() {
        use rayon::prelude::*;
        let own = Association::named("England").unwrap();
        let ends: Vec<_> = (0..60_u64).into_par_iter().map(|seed| {
            let mut continent = Continent::opening(seed, own);
            let mut won = Vec::new();
            for _ in 0..20 {
                let (done, _) = finish(&continent);
                won.push(Competition::ALL.map(|c| done.entered[&done.winner(c).unwrap()]));
                continent = continent.turn(&done, own_domestic(&continent));
            }
            (won, continent.ledger.access_ranking(continent.year))
        }).collect();
        for c in Competition::ALL {
            let mut count: BTreeMap<Association, usize> = BTreeMap::new();
            ends.iter().flat_map(|(won, _)| won).for_each(|w| *count.entry(w[c as usize]).or_default() += 1);
            let mut count: Vec<_> = count.into_iter().collect();
            count.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
            let of: usize = count.iter().map(|&(_, n)| n).sum();
            let shares: Vec<String> = count.iter().take(8).map(|&(a, n)| format!("{} {:.0}%", a.name(), 100.0 * n as f64 / of as f64)).collect();
            println!("{}: {}", c.name(), shares.join(", "));
        }
        let start = Continent::opening(0, own).ledger.access_ranking(2026);
        for (i, a) in start.iter().take(12).enumerate() {
            let mean = ends.iter().map(|(_, r)| r.iter().position(|b| b == a).unwrap() as f64 + 1.0).sum::<f64>() / ends.len() as f64;
            println!("{} {}: on average {mean:.1} after 20 seasons", i + 1, a.name());
        }
    }

    #[test]
    fn four_seasons_of_each_country_are_whole() {
        for (i, own) in SIX.into_iter().enumerate() {
            years(own, i as u64, 4);
        }
    }

    #[test]
    #[ignore = "fifty seasons in each of the six countries"]
    fn fifty_seasons_of_each_country_are_whole() {
        use rayon::prelude::*;
        (0..18_u64).into_par_iter().for_each(|k| {
            years(SIX[k as usize % 6], 100 + k, 50);
        });
    }
}
