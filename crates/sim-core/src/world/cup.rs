//! The FA Cup (M4a D5, spec 08 §3.1 and §5.3), from round three: the 44 league clubs
//! and 20 of the pool's 24, single ties settled on the day with extra time and
//! penalties, the semi-finals and the final at Wembley.
//!
//! Each round is drawn and published whole: round three at the first match after its
//! draw date in December, every later round once the round before is settled, so the
//! cup is a pure function of the seed and the results, and the advance stops after each
//! draw like a playoff stage. The draw is spec 08's numbered balls: the clubs still in,
//! sorted by id, shuffled on the cup's stream, and paired in order, the first at home.
//!
//! A tie takes the first kick-off on its weekend that leaves both clubs rested. Where
//! none does, a league match of a club still in the cup moves to the first free
//! midweek after the tie and before its division's final round, as the leagues move
//! a club's match when it has a cup tie (spec 08's cup clash resolution). The other
//! clubs' fixtures stay as published.

use std::collections::BTreeSet;

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Weekday};

use super::{EventId, EventKind, Fixture, ScheduledEvent, World, WorldError, kickoff, season_of};
use crate::rules::RulePayload;
use crate::{SimInstant, TeamId, calendar, league};

/// The FA Cup's model: the first, from round three.
pub(crate) const MODEL: u8 = 1;
/// The cup's random streams: which pool clubs enter, and each round's draw.
const SUB_CUP: u16 = 0x0820;
const ENTRANTS: u16 = 0;
const DRAW: u16 = 1;
/// Pool clubs in round three (64 entrants with the 44 league clubs).
const POOL_ENTRANTS: usize = 20;
/// The rest a moved league match aims for on either side, in hours: a weekend game and
/// a Tuesday or Wednesday evening, as the leagues rearrange them.
const MOVE_REST_HOURS: i64 = 66;

impl World {
    /// The FA Cup rule: when it took effect, and its model.
    pub fn fa_cup_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::FaCup { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Play the FA Cup in a new English v2 career, before its first match. Other worlds
    /// are left as they are.
    pub fn enable_fa_cup(&mut self) -> Result<(), WorldError> {
        self.enable_english_rule(RulePayload::FaCup { model: MODEL })
    }

    /// Draw and publish the next FA Cup round if it is due at `at` (the kick-off group
    /// just played). Returns whether a round was published: the advance then stops.
    pub(crate) fn publish_cup(&mut self, at: SimInstant) -> Result<bool, WorldError> {
        if self.fa_cup_rule().is_none() || self.matchday.is_none() {
            return Ok(false);
        }
        let edition = self.current_edition();
        let Some(first) = edition.iter().find(|e| {
            matches!(e.kind, EventKind::Fixture(_)) && league::division_of(e.id).is_some()
        }) else {
            return Ok(false);
        };
        let year = i32::from(season_of(kickoff(first.at)));
        let block = first.id.0 - first.id.0 % super::SEASON_EVENT_SPACING;
        let local = first.id.0 % super::SEASON_EVENT_SPACING;
        let base = block + if local >= 10_000 { 30_000 } else { 3_000 };
        let mut rounds: [Vec<(EventId, Fixture)>; 6] = Default::default();
        let mut league_clubs = BTreeSet::new();
        // A three-tier world's League One clubs take the 20 lower places in round three
        // that the pool takes in a two-tier world.
        let mut third = BTreeSet::new();
        for event in edition {
            let EventKind::Fixture(f) = event.kind else { continue };
            if let Some((round, _)) = league::cup_stage(event.id) {
                rounds[usize::from(round)].push((event.id, f));
            } else if league::division_of(event.id).is_some_and(|d| d <= 2) {
                league_clubs.extend([f.home, f.away]);
            } else if league::division_of(event.id) == Some(3) {
                third.extend([f.home, f.away]);
            }
        }
        let Some(round) = rounds.iter().position(Vec::is_empty) else { return Ok(false) };
        let dates = cup_dates(year);
        let entrants: Vec<TeamId> = if round == 0 {
            if at < london(draw_day(year), 12, 0)? {
                return Ok(false);
            }
            let mut pool: Vec<TeamId> = if third.is_empty() {
                self.pool_clubs_at(at).into_iter().collect()
            } else {
                third.into_iter().collect()
            };
            let stream = self.rng.stream(SUB_CUP, year as u64, 0, ENTRANTS);
            shuffle(&mut pool, |k, n| stream.below(k, n));
            pool.truncate(POOL_ENTRANTS);
            league_clubs.into_iter().chain(pool).collect()
        } else {
            let before = &rounds[round - 1];
            let mut winners = Vec::new();
            for tie in before {
                if !self.results.contains_key(&tie.0) {
                    return Ok(false);
                }
                let Some(winner) = self.tie_winner(tie) else { return Ok(false) };
                winners.push(winner);
            }
            winners
        };
        let ties = (league::CUP_ROUNDS[round + 1] - league::CUP_ROUNDS[round]) as usize;
        if entrants.len() != 2 * ties {
            return Err(WorldError::InvalidLeague(format!(
                "FA Cup round {} has {} clubs for {ties} ties",
                round + 3,
                entrants.len()
            )));
        }
        let mut balls = entrants;
        balls.sort_unstable();
        let stream = self.rng.stream(SUB_CUP, year as u64, round as u64 + 1, DRAW);
        shuffle(&mut balls, |k, n| stream.below(k, n));
        let saturday = dates[round];
        // Wembley hosts one match at a time.
        let mut wembley: Vec<NaiveDateTime> = Vec::new();
        for (k, pair) in balls.chunks(2).enumerate() {
            let fixture = Fixture { home: pair[0], away: pair[1] };
            let slots: Vec<NaiveDateTime> = tie_slots(round, k, saturday).into_iter()
                .filter(|slot| !wembley.contains(slot))
                .collect();
            // A club's league match on the cup weekend moves anyway: the tie's kick-off
            // only has to suit the matches either side of it.
            let rested = |start: NaiveDateTime| {
                [fixture.home, fixture.away].iter().all(|&club| {
                    self.rested_around(club, start, &|e| on_weekend(e, saturday), 48)
                })
            };
            // In a spring with Europe in it there may be no such kick-off: then one that asks
            // only league matches to move.
            let movable = |start: NaiveDateTime| {
                let earliest = at.to_london().date() + Duration::days(7);
                self.europe_rule().is_some() && [fixture.home, fixture.away].iter().all(|&club| {
                    self.rested_around(club, start, &|e| {
                        league::division_of(e.id).is_some() && kickoff(e.at).to_london().date() >= earliest
                    }, calendar::MOVED_REST_HOURS)
                })
            };
            let start = slots.iter().copied().find(|&s| rested(s))
                .or_else(|| slots.iter().copied().find(|&s| movable(s)))
                .unwrap_or(slots[0]);
            if round >= 4 {
                wembley.push(start);
            }
            let id = EventId(base + league::CUP_ROUNDS[round] + k as u64);
            self.calendar.push(ScheduledEvent::at_kickoff(id, calendar::instant(start), fixture));
            for club in [fixture.home, fixture.away] {
                self.move_clashes(club, id, start, saturday, at)?;
            }
        }
        self.calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        Ok(true)
    }

    /// Whether `club` has no fixture within `hours` (or the calendar's rest rule, if
    /// longer) of a kick-off at `start`, leaving out the events `skip` names.
    pub(super) fn rested_around(
        &self,
        club: TeamId,
        start: NaiveDateTime,
        skip: &dyn Fn(&ScheduledEvent) -> bool,
        hours: i64,
    ) -> bool {
        let at = calendar::instant(start).seconds();
        self.calendar.iter().all(|event| {
            let EventKind::Fixture(f) = event.kind else { return true };
            if (f.home != club && f.away != club) || skip(event) {
                return true;
            }
            let other = kickoff(event.at);
            let local = other.to_london();
            let gap = (other.seconds() - at).abs();
            let (first, second) = if other.seconds() <= at { (local, start) } else { (start, local) };
            (hours < 48 || calendar::rested(first, second)) && gap >= hours * 3600
        })
    }

    /// Move each league match of `club` on its cup weekend (Friday to Monday around
    /// `saturday`), or too close to its tie `tie` at `start`, to the first midweek
    /// evening after the tie that leaves both its clubs rested, before its division's
    /// final round and outside the international windows and Christmas; failing that, the
    /// last one before the tie and at least a week after `now`.
    fn move_clashes(
        &mut self,
        club: TeamId,
        tie: EventId,
        start: NaiveDateTime,
        saturday: NaiveDate,
        now: SimInstant,
    ) -> Result<(), WorldError> {
        let clashes: Vec<(usize, EventId, Fixture)> = self.calendar.iter().enumerate()
            .filter_map(|(i, event)| match event.kind {
                EventKind::Fixture(f) if event.id != tie
                    && (f.home == club || f.away == club)
                    && league::division_of(event.id).is_some() =>
                {
                    let local = kickoff(event.at).to_london();
                    let (a, b) = if local <= start { (local, start) } else { (start, local) };
                    (on_weekend(event, saturday) || !calendar::rested(a, b)).then_some((i, event.id, f))
                }
                _ => None,
            })
            .collect();
        for (index, id, fixture) in clashes {
            let division = league::division_of(id);
            let last = self.last_day(id, season_of(kickoff(self.calendar[index].at))).expect("the fixture is in its division");
            let tie_day = start.date();
            // With the other cups on, a day off their rounds before any other.
            let days = self.busy_days(i32::from(season_of(kickoff(self.calendar[index].at))), division.unwrap_or(1));
            let slot = (!days.is_empty())
                .then(|| self.free_slot(id, fixture, tie_day, now, &|day| super::cups::off(&days, day)))
                .flatten()
                .or_else(|| self.free_slot(id, fixture, tie_day, now, &|_| true))
                .or_else(|| self.any_slot(id, fixture, tie_day, now, last));
            let Some(slot) = slot else {
                return Err(WorldError::InvalidLeague(format!(
                    "no free date for fixture {} after a cup tie on {tie_day} (last round {last})",
                    id.0
                )));
            };
            let moved = calendar::instant(slot);
            self.calendar[index] = ScheduledEvent::at_kickoff(id, moved, fixture);
        }
        Ok(())
    }

    /// A free date for a league match that a cup tie on `tie_day` displaces: the first after
    /// the tie and before its division's last round, outside the international windows and
    /// Christmas, or else the last before the tie at least a week from `now`. Only days that
    /// `suits` are looked at.
    pub(super) fn free_slot(
        &self, id: EventId, fixture: Fixture, tie_day: NaiveDate, now: SimInstant, suits: &dyn Fn(NaiveDate) -> bool,
    ) -> Option<NaiveDateTime> {
        let at = self.calendar.iter().find(|event| event.id == id).map(|event| kickoff(event.at))?;
        let last = self.last_day(id, season_of(at))?;
        // The leagues' usual slot first: a Tuesday or Wednesday evening with a
        // weekend's rest either side. A crowded spring relaxes it to any weekday
        // evening with the calendar's minimum rest, then a weekend afternoon. In the
        // last week there may be nothing left but the Thursday before a Saturday
        // lunchtime, 40 hours and three quarters.
        let passes: [(&[Weekday], (u32, u32), i64); 4] = [
            (&[Weekday::Tue, Weekday::Wed], (19, 45), MOVE_REST_HOURS),
            (&[Weekday::Mon, Weekday::Tue, Weekday::Wed, Weekday::Thu], (19, 45), 48),
            (&[Weekday::Sat, Weekday::Sun], (15, 0), 48),
            (&[Weekday::Mon, Weekday::Tue, Weekday::Wed, Weekday::Thu], (19, 45), calendar::MOVED_REST_HOURS),
        ];
        let earliest = now.to_london().date() + Duration::days(7);
        let template = calendar::template(i32::from(season_of(at)));
        passes.iter().find_map(|&(days, (hour, minute), hours)| {
            let fits = |day: NaiveDate| {
                let candidate = day.and_hms_opt(hour, minute, 0).expect("a time");
                days.contains(&day.weekday())
                    && day < last
                    && suits(day)
                    && !calendar::excluded(candidate, &template)
                    && [fixture.home, fixture.away].iter()
                        .all(|&c| self.rested_around(c, candidate, &|e| e.id == id, hours))
            };
            let after = (1..).map(|d| tie_day + Duration::days(d)).take_while(|&d| d < last).find(|&d| fits(d));
            after
                .or_else(|| (1..).map(|d| tie_day - Duration::days(d)).take_while(|&d| d >= earliest).find(|&d| fits(d)))
                .map(|day| day.and_hms_opt(hour, minute, 0).expect("a time"))
        })
    }

    /// Where `free_slot` finds nothing: any day at any usual hour, a Friday or the cup's own
    /// weekend too, with the least rest the calendar takes and a cup tie's notice. The day
    /// nearest the tie that serves, a later one before an earlier one.
    fn any_slot(&self, id: EventId, fixture: Fixture, tie_day: NaiveDate, now: SimInstant, last: NaiveDate) -> Option<NaiveDateTime> {
        let earliest = now.to_london().date() + Duration::days(super::cups::NOTICE);
        (0..=60_i64).flat_map(|d| [d, -d]).map(|d| tie_day + Duration::days(d))
            .filter(|&day| day >= earliest && day < last)
            .flat_map(|day| [(19, 45), (17, 30), (15, 0), (12, 30)].map(|(h, m)| day.and_hms_opt(h, m, 0).expect("a time")))
            .find(|&at| [fixture.home, fixture.away].iter()
                .all(|&club| self.rested_around(club, at, &|e| e.id == id, calendar::MOVED_REST_HOURS)))
    }

    /// Whether a day is on an FA Cup weekend, Friday to Monday, drawn or not.
    pub(super) fn fa_weekend(&self, year: i32, day: NaiveDate) -> bool {
        self.fa_cup_rule().is_some()
            && cup_dates(year).iter().any(|&saturday| (-1..=2).contains(&(day - saturday).num_days()))
    }

    /// The day of the last round of a league fixture's division in `season`.
    fn last_day(&self, id: EventId, season: u16) -> Option<NaiveDate> {
        let division = league::division_of(id);
        self.calendar.iter()
            .filter(|e| matches!(e.kind, EventKind::Fixture(_)) && league::division_of(e.id) == division
                && season_of(kickoff(e.at)) == season)
            .map(|e| kickoff(e.at).to_london().date())
            .max()
    }
}


/// The Saturdays of the FA Cup's rounds in the season that starts in `year`: round
/// three to the quarter-finals from the season template (the FA's 2026/27 dates), the
/// semi-finals on the first weekend from 24 April, and the final on the template's date.
pub(crate) fn cup_dates(year: i32) -> [NaiveDate; 6] {
    let template = calendar::template(year);
    let [r3, r4, r5, qf] = template.cup_rounds;
    let mut semi = NaiveDate::from_ymd_opt(year + 1, 4, 24).expect("a date");
    while semi.weekday() != Weekday::Sat {
        semi += Duration::days(1);
    }
    [r3, r4, r5, qf, semi, template.cup_final]
}

/// Round three's draw: the Monday after the first Saturday in December (the weekend of
/// round two), in the season that starts in `year`.
fn draw_day(year: i32) -> NaiveDate {
    let mut saturday = NaiveDate::from_ymd_opt(year, 12, 1).expect("a date");
    while saturday.weekday() != Weekday::Sat {
        saturday += Duration::days(1);
    }
    saturday + Duration::days(2)
}

/// Whether `event` is a league fixture on the cup weekend around `saturday` (Friday to
/// Monday).
fn on_weekend(event: &ScheduledEvent, saturday: NaiveDate) -> bool {
    let day = kickoff(event.at).to_london().date();
    league::division_of(event.id).is_some()
        && saturday - Duration::days(1) <= day
        && day <= saturday + Duration::days(2)
}

/// The kick-offs a tie may take, in order of preference: Saturday 15:00, Sunday 15:00 or
/// Monday 19:45 up to the quarter-finals; one semi-final on Saturday evening and the
/// other on Sunday; the final on Saturday afternoon.
fn tie_slots(round: usize, tie: usize, saturday: NaiveDate) -> Vec<NaiveDateTime> {
    let at = |days: i64, hour: u32, minute: u32| {
        (saturday + Duration::days(days)).and_hms_opt(hour, minute, 0).expect("a time")
    };
    match round {
        0..=3 => vec![at(0, 15, 0), at(1, 15, 0), at(2, 19, 45)],
        4 if tie == 0 => vec![at(0, 17, 15), at(1, 16, 30)],
        4 => vec![at(1, 16, 30), at(0, 17, 15)],
        _ => vec![at(0, 15, 0)],
    }
}

/// Fisher-Yates from the back, with `below(k, n)` drawing the `k`th uniform index
/// below `n`.
fn shuffle<T>(items: &mut [T], below: impl Fn(u32, usize) -> usize) {
    for (k, i) in (1..items.len()).rev().enumerate() {
        let j = below(k as u32, i + 1);
        items.swap(i, j);
    }
}

fn london(day: NaiveDate, hour: u32, minute: u32) -> Result<SimInstant, WorldError> {
    let local = day.and_hms_opt(hour, minute, 0).expect("a valid time");
    SimInstant::from_london(local)
        .single()
        .ok_or_else(|| WorldError::InvalidLeague(format!("no single London time for {local}")))
}

#[cfg(test)]
mod tests {
    use chrono::Timelike;

    use super::*;
    use crate::v2::career::MatchEngine;

    /// Round three's draw: 64 distinct clubs (the 44 league clubs and 20 from the pool)
    /// in 32 ties on its weekend, each club rested either side, nothing published before
    /// the draw date or twice, the same draw from the same seed, and no cup outside the
    /// English world.
    #[test]
    fn round_three_draws_sixty_four_clubs_on_its_weekend() {
        let new = || {
            let mut world = World::new_league(league::ENGLAND, 5, TeamId(101), MatchEngine::V2).unwrap();
            crate::Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
            world
        };
        let mut world = new();
        assert!(world.fa_cup_rule().is_some());
        let before = world.calendar.clone();
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        assert!(!world.publish_cup(london(day(2026, 12, 6), 12, 0).unwrap()).unwrap());
        let at = london(day(2026, 12, 8), 21, 45).unwrap();
        assert!(world.publish_cup(at).unwrap());
        let ties: Vec<(&ScheduledEvent, Fixture)> = world.calendar.iter()
            .filter_map(|e| match e.kind {
                EventKind::Fixture(f) if league::cup_stage(e.id).is_some() => Some((e, f)),
                _ => None,
            })
            .collect();
        assert_eq!(ties.len(), 32);
        let clubs: BTreeSet<TeamId> = ties.iter().flat_map(|(_, f)| [f.home, f.away]).collect();
        assert_eq!(clubs.len(), 64);
        let pool = world.pool_clubs_at(at);
        assert_eq!(clubs.intersection(&pool).count(), 20);
        for (event, f) in &ties {
            assert_eq!(league::cup_stage(event.id).unwrap().0, 0);
            let start = kickoff(event.at).to_london();
            assert!((day(2027, 1, 9)..=day(2027, 1, 11)).contains(&start.date()), "{start}");
            for club in [f.home, f.away] {
                assert!(world.rested_around(club, start, &|e| e.id == event.id, 48), "club {} at {start}", club.0);
            }
        }
        let moved = before.iter().filter(|e| world.calendar.iter().any(|n| n.id == e.id && n.at != e.at)).count();
        println!("round three: {moved} league matches moved");
        world.check().unwrap();
        assert!(!world.publish_cup(at).unwrap(), "round four waits for round three");
        let mut again = new();
        again.publish_cup(at).unwrap();
        assert_eq!(again.calendar, world.calendar);
        let mut premier = World::new_league(crate::PREMIER_LEAGUE, 5, TeamId(101), MatchEngine::V2).unwrap();
        crate::Systems::new_career(MatchEngine::V2).enable(&mut premier).unwrap();
        assert!(premier.fa_cup_rule().is_none());
    }

    /// The FA Cup over `SEASONS` seasons (default 3) of `N` seeds (default 1) with every
    /// system on: each edition's 63 ties all played, the round each division's clubs
    /// went out in, extra time and shootouts, the league matches moved for ties, the
    /// shortest rest any club had, and the winner. Run in release.
    #[test]
    #[ignore]
    fn diag_fa_cup_three_seasons() {
        use crate::{Systems, Until, WorkerCount};
        let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        let seasons: u32 = std::env::var("SEASONS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        let england = league::ImportedWorld::england().unwrap();
        let managed = *england.divisions[0].strengths.iter()
            .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0)))
            .unwrap().0;
        for seed in 1..=n {
            let mut world = World::new_league(league::ENGLAND, seed, managed, MatchEngine::V2).unwrap();
            Systems { contracts: true, development: true, ..Systems::new_career(MatchEngine::V2) }
                .enable(&mut world).unwrap();
            for season in 0..seasons {
                if season > 0 {
                    world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
                }
                let mut moved = 0;
                while !world.season_ended() {
                    if let Some(view) = world.matchday_view().unwrap()
                        && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                        && view.at_deadline
                        && !view.sheet_submitted
                    {
                        world.submit_lineup(fixture.id, lineup).unwrap();
                    }
                    let times: std::collections::BTreeMap<EventId, SimInstant> =
                        world.calendar.iter().map(|e| (e.id, e.at)).collect();
                    world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
                    moved += world.calendar.iter().filter(|e| times.get(&e.id).is_some_and(|&at| at != e.at)).count();
                }
                world.check().unwrap();
                let state = world.matchday().unwrap();
                let edition = world.current_edition();
                let ties: Vec<(EventId, Fixture)> = edition.iter()
                    .filter_map(|e| match e.kind {
                        EventKind::Fixture(f) if league::cup_stage(e.id).is_some() => Some((e.id, f)),
                        _ => None,
                    })
                    .collect();
                assert_eq!(ties.len(), 63, "seed {seed} season {season}");
                assert!(ties.iter().all(|t| world.results.contains_key(&t.0)));
                let mut division = std::collections::BTreeMap::new();
                for e in edition {
                    if let (EventKind::Fixture(f), Some(d)) = (e.kind, league::division_of(e.id)) {
                        division.insert(f.home, d);
                        division.insert(f.away, d);
                    }
                }
                // The round each club went out in (6 for the winner), by division (3 = pool).
                let mut out: [[u32; 7]; 3] = [[0; 7]; 3];
                let (mut extra, mut shootouts) = (0, 0);
                for tie in &ties {
                    let round = usize::from(league::cup_stage(tie.0).unwrap().0);
                    let winner = world.tie_winner(tie).unwrap();
                    let loser = if winner == tie.1.home { tie.1.away } else { tie.1.home };
                    let d = |team: TeamId| usize::from(division.get(&team).copied().unwrap_or(3)) - 1;
                    out[d(loser)][round] += 1;
                    if round == 5 {
                        out[d(winner)][6] += 1;
                    }
                    let decided = state.played[&tie.0].knockout().unwrap();
                    extra += u32::from(decided.extra_time);
                    shootouts += u32::from(decided.shootout.is_some());
                }
                // The shortest rest between any club's matches this season, in hours.
                let mut by_club: std::collections::BTreeMap<TeamId, Vec<i64>> = Default::default();
                for e in edition {
                    if let EventKind::Fixture(f) = e.kind {
                        for c in [f.home, f.away] {
                            by_club.entry(c).or_default().push(kickoff(e.at).seconds());
                        }
                    }
                }
                let rest = by_club.values_mut().filter_map(|k| {
                    k.sort_unstable();
                    k.windows(2).map(|w| w[1] - w[0]).min()
                }).min().unwrap_or(0) / 3600;
                let final_tie = ties.iter().find(|t| league::cup_stage(t.0).unwrap().0 == 5).unwrap();
                let winner = world.tie_winner(final_tie).unwrap();
                println!(
                    "seed {seed} season {season}: winner {} (division {}); out by round (R3 R4 R5 QF SF F W) PL {:?} Ch {:?} pool {:?}; extra time {extra}, shootouts {shootouts}; {moved} league matches moved; shortest rest {rest} h",
                    state.clubs[&winner].code, division.get(&winner).copied().unwrap_or(3), out[0], out[1], out[2],
                );
            }
        }
    }

    /// A semi-finalist's league match with no 48 hours free on either side before the last
    /// round. These are the spring dates of two clubs that stopped a career in its tenth
    /// season, moved to 2027. Only Thursday 29 April is left, 40 hours and 45 minutes
    /// before Saturday's 12:30.
    #[test]
    fn a_match_with_no_free_date_goes_two_nights_before_the_last() {
        let home = [(4, 6, 19, 45), (4, 11, 12, 0), (4, 16, 20, 0), (4, 20, 20, 0), (4, 27, 19, 45), (5, 1, 12, 30)];
        let away = [(4, 7, 19, 45), (4, 10, 15, 0), (4, 13, 19, 45), (4, 17, 15, 0), (4, 20, 19, 45), (5, 1, 12, 30)];
        assert_eq!(moved_for_a_semi_final(&home, &away), (4, 29, 19, 45));
    }

    /// One that has not even that. Nothing lies 40 hours from every match but Friday 16
    /// April from 11:45, which is 40 after Wednesday's, to 23:00, 40 before Sunday's.
    #[test]
    fn a_match_with_nowhere_else_to_go_is_played_on_a_friday() {
        let home = [(4, 6, 19, 45), (4, 11, 12, 0), (4, 14, 19, 45), (4, 18, 15, 0), (4, 20, 19, 45), (4, 22, 19, 45),
            (4, 27, 19, 45), (4, 29, 19, 45), (5, 1, 12, 30)];
        assert_eq!(moved_for_a_semi_final(&home, &[(5, 1, 12, 30)]), (4, 16, 19, 45));
    }

    /// Where the league match of two clubs on Saturday 24 April 2027 goes when the home side
    /// has a semi-final at 17:15 that day, and these are the pair's other matches after Easter.
    fn moved_for_a_semi_final(at_home: &[(u32, u32, u32, u32)], at_away: &[(u32, u32, u32, u32)]) -> (u32, u32, u32, u32) {
        let mut world =
            World::new_league(league::ENGLAND, 5, TeamId(101), MatchEngine::V2).unwrap();
        crate::Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
        let local = |(m, d, h, min)| {
            NaiveDate::from_ymd_opt(2027, m, d).unwrap().and_hms_opt(h, min, 0).unwrap()
        };
        let league_match = |e: &ScheduledEvent| match e.kind {
            EventKind::Fixture(f) if league::division_of(e.id) == Some(2) => Some(f),
            _ => None,
        };
        let (id, fixture) =
            world.calendar.iter().find_map(|e| Some((e.id, league_match(e)?))).unwrap();
        let (home, away) = (fixture.home, fixture.away);
        let crowded = [(home, at_home), (away, at_away)];
        let start = local((4, 24, 17, 15));
        // Their other games after Easter come out of the way first.
        world.calendar.retain(|e| {
            let theirs = |f: Fixture| [f.home, f.away].iter().any(|c| [home, away].contains(c));
            e.id == id || !league_match(e).is_some_and(theirs)
                || kickoff(e.at).to_london() < local((3, 28, 0, 0))
        });
        for event in &mut world.calendar {
            if event.id == id {
                let at = calendar::instant(local((4, 24, 15, 0)));
                *event = ScheduledEvent::at_kickoff(id, at, fixture);
            }
        }
        for (k, (club, days)) in crowded.into_iter().enumerate() {
            let opponents = world.calendar.iter().filter_map(league_match)
                .map(|f| f.home).filter(|c| ![home, away].contains(c)).collect::<BTreeSet<_>>();
            for (j, (&day, other)) in days.iter().zip(opponents).enumerate() {
                let event = EventId(id.0 + 400 - (10 * k + j) as u64);
                world.calendar.retain(|e| e.id != event);
                let game = Fixture { home: club, away: other };
                let at = calendar::instant(local(day));
                world.calendar.push(ScheduledEvent::at_kickoff(event, at, game));
            }
        }
        let now = calendar::instant(local((4, 3, 17, 0)));
        let tie = EventId(30_060);
        let semi = Fixture { home, away: TeamId(101) };
        world.calendar.push(ScheduledEvent::at_kickoff(tie, calendar::instant(start), semi));
        world.move_clashes(home, tie, start, start.date(), now).unwrap();
        let moved = world.calendar.iter().find(|e| e.id == id).unwrap();
        let at = kickoff(moved.at).to_london();
        (at.month(), at.day(), at.hour(), at.minute())
    }

    #[test]
    fn cup_dates_follow_the_fa_for_2026_27() {
        let d = |m, day| NaiveDate::from_ymd_opt(if m > 7 { 2026 } else { 2027 }, m, day).unwrap();
        assert_eq!(cup_dates(2026), [d(1, 9), d(2, 13), d(3, 6), d(4, 3), d(4, 24), d(5, 22)]);
        assert_eq!(draw_day(2026), d(12, 7));
        assert_eq!(draw_day(2028), NaiveDate::from_ymd_opt(2028, 12, 4).unwrap());
        assert_eq!(cup_dates(2027)[4], NaiveDate::from_ymd_opt(2028, 4, 29).unwrap());
    }
}
