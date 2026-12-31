//! The public's ratings and prices, month by month (`crate::editions`, spec 05 §5.13 and
//! §5.16).
//!
//! Nothing is stored. Each edition is worked out from what was known on its day: the
//! public's view under the scouting rule, or the staffs' estimates everybody can read
//! without it, the matches played by then, and the contract of the day. So an edition once
//! printed never changes, and nothing in play reads one (`World::valued`, which the
//! Premier League's tests read, is a figure of its day alone). It is as of the night before, so
//! what happens on the 1st itself, a season's turn among it, waits for the next.

use crate::fmath::Exact as _;
use std::collections::BTreeMap;

use chrono::Datelike;
use serde::Serialize;

use super::market::months;
use super::scouting::Lens;
use super::{History, SimInstant, World, WorldError};
use crate::contract::Contract;
use crate::editions::{self, Price, Rating};
use crate::scouting::View;
use crate::{PersonId, Player, Position, TeamId, market};

/// How surely the staffs' estimates place a player when everybody can read them, in points:
/// the public's best under the scouting rule.
const OPEN: f64 = 0.6;
/// How many players a list shows, and how many of those who moved most.
const LISTED: usize = 20;
const MOVED: usize = 10;

/// What one edition said of a player.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Edition {
    pub published: SimInstant,
    /// `None` while the public has not seen enough of him.
    pub rating: Option<u8>,
    /// What he might cost, in £; `None` without a contract.
    pub price: Option<Price>,
}

/// A player in the lists of an edition.
#[derive(Clone, Debug, Serialize)]
pub struct EditionRow {
    pub person: PersonId,
    pub name: String,
    pub team: TeamId,
    pub club: String,
    pub position: Position,
    pub age: f64,
    pub rating: Option<u8>,
    pub price: Option<Price>,
    /// What the edition before said.
    pub was: Option<Edition>,
}

/// A division's latest edition.
#[derive(Clone, Debug, Serialize)]
pub struct EditionsView {
    pub division: u8,
    pub published: SimInstant,
    /// The best rated, and the dearest of those with a contract.
    pub best: Vec<EditionRow>,
    pub dearest: Vec<EditionRow>,
    /// Whose printed number moved, the dearest first.
    pub up: Vec<EditionRow>,
    pub down: Vec<EditionRow>,
}

/// Where a player stands between two editions.
#[derive(Clone, Copy)]
struct File {
    rating: Option<Rating>,
    /// The log of what he is worth, smoothed.
    worth: f64,
    now: Edition,
    before: Option<Edition>,
}

impl World {
    /// When each edition came out: the opening one, and the first of every month since.
    fn edition_days(&self) -> Vec<SimInstant> {
        let opened = self.contracts_rule().map_or_else(|| self.career_start().min(self.now),
            |(at, _)| at);
        let mut days = vec![opened];
        let from = opened.to_london().date();
        let (mut year, mut month) = (from.year(), from.month());
        loop {
            (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
            let day = super::london_time(year, month, 1, 0);
            if day > self.now {
                return days;
            }
            days.push(day);
        }
    }

    /// Everything the editions so far say of the players `whom` picks; `each` is called
    /// after every one of them.
    fn read_editions(&self, whom: impl Fn(&Player) -> bool, mut each: impl FnMut(&BTreeMap<PersonId, File>)) -> Result<(), WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let players: Vec<&Player> = state.players.values().filter(|p| whom(p)).collect();
        let mut contracts: BTreeMap<PersonId, Vec<Contract>> = players.iter().map(|p| (p.id, Vec::new())).collect();
        for contract in &state.contracts {
            if let Some(his) = contracts.get_mut(&contract.person) {
                his.push(*contract);
            }
        }
        // While he is lent out, the deal that matters is the one with his own club.
        let mut lent: BTreeMap<PersonId, Vec<_>> = BTreeMap::new();
        for loan in self.books().into_iter().flat_map(|books| books.lent()) {
            lent.entry(PersonId(loan.loan.person)).or_default().push(loan);
        }
        let history = self.history();
        let mut files: BTreeMap<PersonId, File> = BTreeMap::new();
        let mut last = None;
        for published in self.edition_days() {
            let day = if last.is_none() { published } else { SimInstant::from_seconds(published.seconds() - 1) };
            let teams = state.teams_at(day);
            let lens = self.lens_on(day, |player| teams[&player.id]);
            let date = day.to_london().date();
            for &player in &players {
                let team = teams[&player.id];
                if team == TeamId::NONE {
                    files.remove(&player.id);
                    continue;
                }
                let known = self.estimate_at(player, day);
                let view = lens.as_ref().map_or(View { mean: f64::from(known), sd: OPEN }, |lens| {
                    // As he was then: his staff's estimate stands for the level itself.
                    let mut then = player.clone();
                    (then.ability, then.team) = (known, team);
                    self.public_view(lens, &history, &then)
                });
                let played = history.appearances(player.id);
                let before = played.partition_point(|(kickoff, _)| *kickoff < day);
                let file = files.get(&player.id).copied();
                let rating = match file.and_then(|file| file.rating) {
                    Some(rating) => {
                        let since = last.map_or(0, |last| played.partition_point(|(kickoff, _)| *kickoff < last));
                        Some(rating.next((before - since >= editions::MATCHES).then_some(view.mean)))
                    }
                    None => editions::rated(view, before, player.joined.is_none()).then(|| Rating::first(view.mean)),
                };
                let (age, keeper) = (self.age_at(player, day), player.position == Position::Goalkeeper);
                let target = editions::worth(rating.map_or(view.mean, |r| r.level), age, keeper, self.price_here());
                let worth = file.zip(last).map_or(target, |(file, last): (File, SimInstant)| {
                    editions::smoothed(file.worth, target, (day.seconds() - last.seconds()) as f64 / 86_400.0)
                });
                let own = lent.get(&player.id).into_iter().flatten()
                    .find(|l| l.loan.from <= date && l.ended.is_none_or(|ended| date < ended))
                    .map(|l| TeamId(u64::from(l.loan.parent)));
                let contract = contracts[&player.id].iter()
                    .filter(|c| c.signed <= day && day < c.expires && own.is_none_or(|own| c.team == own))
                    .max_by_key(|c| c.signed);
                let now = Edition {
                    published,
                    rating: rating.map(|r| r.printed),
                    price: contract.map(|c| editions::price(worth, months(day, c.expires), view.sd)),
                };
                files.insert(player.id, File { rating, worth, now, before: file.map(|file| file.now) });
            }
            each(&files);
            last = Some(day);
        }
        Ok(())
    }

    /// What a player costs in this country against England (`Country::price`), where there
    /// is a market, and 1 elsewhere.
    fn price_here(&self) -> f64 {
        if self.market_rule().is_some() { self.price() } else { 1.0 }
    }

    /// What the public makes of `player` at `at`, in £, by his level, age and contract on
    /// that day alone: a valuer's figure, which no earlier edition smooths. `lens` is of
    /// the same moment.
    pub(super) fn valued(&self, player: &Player, team: TeamId, expires: SimInstant, at: SimInstant, lens: Option<&Lens>, history: &History) -> f64 {
        let known = self.estimate_at(player, at);
        let level = lens.map_or(f64::from(known), |lens| {
            let mut then = player.clone();
            (then.ability, then.team) = (known, team);
            self.public_view(lens, history, &then).mean
        });
        let keeper = player.position == Position::Goalkeeper;
        let worth = editions::worth(level, self.age_at(player, at), keeper, self.price_here());
        worth.exact_exp() * market::contract_curve(months(at, expires))
    }

    /// Every edition with `person` in it, oldest first.
    pub fn editions_of(&self, person: PersonId) -> Result<Vec<Edition>, WorldError> {
        let mut found = Vec::new();
        self.read_editions(|p| p.id == person, |files| found.extend(files.get(&person).map(|file| file.now)))?;
        Ok(found)
    }

    /// The latest edition of a division's players.
    pub fn editions(&self, division: u8) -> Result<EditionsView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let clubs = self.divisions_by_season().range(..=super::season_of(self.now)).next_back()
            .map(|(_, divisions)| divisions.clone()).unwrap_or_default();
        let mut latest = BTreeMap::new();
        self.read_editions(|p| clubs.get(&p.team) == Some(&division), |files| latest.clone_from(files))?;
        let published = *self.edition_days().last().expect("an opening edition");
        let rows: Vec<EditionRow> = latest.iter().map(|(person, file)| {
            let player = &state.players[person];
            EditionRow {
                person: *person,
                name: player.name.clone(),
                team: player.team,
                club: state.clubs[&player.team].code.clone(),
                position: player.position,
                age: self.age_at(player, self.now),
                rating: file.now.rating,
                price: file.now.price,
                was: file.before,
            }
        }).collect();
        let worth = |row: &EditionRow| row.price.map_or(0.0, |p| p.middle);
        let mut dearest = rows;
        dearest.sort_by(|a, b| worth(b).total_cmp(&worth(a)).then(a.person.cmp(&b.person)));
        let mut best: Vec<EditionRow> = dearest.iter().filter(|r| r.rating.is_some()).cloned().collect();
        best.sort_by_key(|row| std::cmp::Reverse(row.rating));
        best.truncate(LISTED);
        let moved = |way: std::cmp::Ordering| {
            dearest.iter().filter(|row| row.was.and_then(|was| was.rating).zip(row.rating).is_some_and(|(was, is)| is.cmp(&was) == way))
                .take(MOVED).cloned().collect()
        };
        let (up, down) = (moved(std::cmp::Ordering::Greater), moved(std::cmp::Ordering::Less));
        dearest.retain(|row| row.price.is_some());
        dearest.truncate(LISTED);
        Ok(EditionsView { division, published, best, dearest, up, down })
    }
}

#[cfg(test)]
mod tests {
    use super::super::market::tests::{career_in, london, play_until};
    use super::*;
    use crate::Until;

    fn all(world: &World) -> BTreeMap<PersonId, Vec<Edition>> {
        let mut found: BTreeMap<PersonId, Vec<Edition>> = BTreeMap::new();
        world.read_editions(|_| true, |files| for (&person, file) in files {
            found.entry(person).or_default().push(file.now);
        }).unwrap();
        found
    }

    /// A season and its turn in a career with a transfer market, scouted and not: what an
    /// edition said is said again ever after, no printed number moves by more than one a
    /// month, a price's middle is between its ends, and asking about one player gives what
    /// asking about all does.
    #[test]
    #[ignore = "two years of a whole country, in release"]
    fn an_edition_once_printed_stands() {
        for scouting in [false, true] {
            let managed = crate::league_clubs("turkey").unwrap()[0].id;
            let mut world = career_in("turkey", 3, managed);
            world.set_market_assistant(true).unwrap();
            if scouting {
                world.enable_scouting().unwrap();
            }
            let mut before = all(&world);
            assert!(before.len() > 1_000);
            for (year, month) in (10..=12).map(|m| (2026, m)).chain((1..=8).map(|m| (2027, m))) {
                play_until(&mut world, london(year, month, 2), Until::FullTime);
                let now = all(&world);
                for (person, old) in &before {
                    // One who has left the game is in no edition since.
                    assert_eq!(&now[person][..old.len()], &old[..], "player {}", person.0);
                }
                before = now;
            }
            let (mut moved, mut priced) = (0, 0);
            for (person, editions) in &before {
                for pair in editions.windows(2) {
                    let [Some(a), Some(b)] = [pair[0].rating, pair[1].rating] else { continue };
                    assert!(a.abs_diff(b) <= 1, "player {}: {a} then {b}", person.0);
                    moved += usize::from(a != b);
                }
                for price in editions.iter().filter_map(|e| e.price) {
                    assert!(price.low <= price.middle && price.middle <= price.high);
                    priced += 1;
                }
            }
            assert!(moved > 0 && priced > 5_000);
            for (&person, editions) in before.iter().step_by(97) {
                assert_eq!(&world.editions_of(person).unwrap(), editions);
            }
            let view = world.editions(1).unwrap();
            assert!(view.best.windows(2).all(|w| w[0].rating >= w[1].rating));
            assert_eq!(view.published, before.values().next().unwrap().last().unwrap().published);
        }
    }
}
