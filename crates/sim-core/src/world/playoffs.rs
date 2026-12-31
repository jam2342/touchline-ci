//! The Championship playoffs (M4a D3, spec 08 §3.3, from 2026/27): the clubs finishing
//! 3rd to 8th. Single-leg eliminators, 5th v 8th and 6th v 7th at the higher-placed
//! club; two-legged semi-finals in which 3rd plays the lower-placed survivor and 4th the
//! other, the higher-placed club at home in the second leg; and a final at Wembley.
//! Every tie is settled on the day with extra time and penalties, the semi-finals on
//! aggregate.
//!
//! Each stage is published once the one before it is settled, at fixed ids
//! (`league::playoff_stage`) and on dates set from the regular season's last round, so a
//! season's playoffs are a pure function of its results. The EFL has not confirmed the
//! 2026/27 dates; these are provisional: the eliminators the Saturday after the last
//! round, the first legs on the Tuesday and Wednesday after, the second legs that
//! weekend, and the final on the Saturday of the late-May bank holiday weekend.

use std::{cmp::Reverse, collections::BTreeMap};

use chrono::{Datelike, Duration, NaiveDate, Weekday};

use super::{
    EventId, EventKind, Fixture, ScheduledEvent, World, WorldError,
    divisions::{DRAW_CUP, DRAW_TIES, SUB_DIVISIONS},
    kickoff,
};
use crate::{
    SimInstant, Standing, TeamId,
    competitions::{self, BarrageRule, Challenger, Slot, TierFormat},
    league,
};

/// The Championship's division number.
const CHAMPIONSHIP: u8 = 2;
/// League One's, in a three-tier world (M4c P1).
const LEAGUE_ONE: u8 = 3;

impl World {
    /// Publish the next playoff stage of each division that has playoffs, if the one
    /// before it is settled. Returns whether a stage was published: the advance then
    /// stops, so the next one sees the new fixtures (a team sheet for a managed tie, and
    /// the stage's draws).
    pub(crate) fn publish_playoffs(&mut self) -> Result<bool, WorldError> {
        let Some(state) = self.matchday.as_ref() else { return Ok(false) };
        let Ok(pack) = league::league_of(&state.clubs) else { return Ok(false) };
        let Some(format) = league::format_of(pack, &state.clubs) else { return Ok(false) };
        let mut published = false;
        for (tier, rule) in (1..).zip(&format.tiers) {
            if !rule.bracket.is_empty() {
                published |= self.publish_bracket(tier, rule)?;
            } else if rule.playoff_up > 0 {
                published |= self.publish_division_playoffs(tier)?;
            }
            if !rule.playouts.is_empty() {
                published |= self.publish_playouts(tier, rule)?;
            }
            if let Some(barrage) = rule.barrage {
                published |= self.publish_barrage(tier, rule, barrage)?;
            }
        }
        Ok(published)
    }

    /// How division `tier` finished, once its last league match has been played.
    pub(super) fn finish(&self, tier: u8, rule: &TierFormat) -> Result<Option<Finish>, WorldError> {
        let mut league = self.current_edition().iter().filter(|event| {
            matches!(event.kind, EventKind::Fixture(_)) && league::division_of(event.id) == Some(tier)
        });
        let Some(first) = league.clone().next().map(|event| event.id) else { return Ok(None) };
        if !league.clone().all(|event| self.results.contains_key(&event.id)) {
            return Ok(None);
        }
        let last = league.next_back().map(|event| kickoff(event.at)).expect("checked above");
        let mut finish = Finish { first, last, tables: Vec::new(), open: Vec::new(), ranks: BTreeMap::new() };
        for group in 0..rule.groups.len() as u8 {
            let table = self.group_table(tier, group)?;
            for (place, row) in table.iter().enumerate() {
                let goals = i64::from(row.goals_for);
                let next = if rule.by_wins {
                    (i64::from(row.won), goals)
                } else {
                    (goals - i64::from(row.goals_against), goals)
                };
                finish.ranks.insert(row.team, (place, Reverse((row.points, next)), row.team));
            }
            // Places count without the second teams that may not go up.
            let mut open = Vec::new();
            for row in &table {
                if self.may_go_up(row.team, tier)? {
                    open.push(row.team);
                }
            }
            finish.open.push(open);
            finish.tables.push(table);
        }
        Ok(Some(finish))
    }

    /// Publish every tie of a declared bracket whose two clubs are known (M4c P3), once
    /// the division has finished. Returns whether any was.
    fn publish_bracket(&mut self, tier: u8, rule: &TierFormat) -> Result<bool, WorldError> {
        let edition = self.current_edition();
        let published = |k: u8| edition.iter().find_map(|event| match event.kind {
            EventKind::Fixture(f) if league::playoff_of(event.id) == Some((tier, k)) => Some((event.id, f)),
            _ => None,
        });
        if (0..rule.bracket.len() as u8).all(|k| published(k).is_some()) {
            return Ok(false);
        }
        let Some(finish) = self.finish(tier, rule)? else { return Ok(false) };
        if finish.clear_of_the_rest(rule).is_some() {
            return Ok(false);
        }
        // Serie C's cup is not played: its finalists are drawn by squad level, and the club
        // that takes its berth leaves its own place to the next.
        let mut open = finish.open.clone();
        let mut cup = None;
        if rule.draws.iter().any(|draw| draw.seeds.contains(&Slot::Cup)) {
            let tables: Vec<Vec<TeamId>> =
                finish.tables.iter().map(|table| table.iter().map(|row| row.team).collect()).collect();
            let entrants = tables.iter().flatten().copied().collect();
            let finalists = self.draw_clubs(&entrants, finish.last, 2, DRAW_CUP)?;
            // Two legs a pair of clubs: as many clubs as legs.
            let safe = rule.groups[0] - rule.down - rule.playouts.len() / rule.groups.len();
            cup = competitions::cup_berth(&tables, safe, &finalists, |team| open.iter().flatten().any(|&t| t == team));
            for table in &mut open {
                table.retain(|&team| Some(team) != cup);
            }
        }
        let bracket = Bracket {
            open,
            cup,
            ranks: &finish.ranks,
            draws: rule.draws,
            winner: &|k| published(k).and_then(|tie| self.tie_winner(&tie)),
            unit: &|draw, k| {
                let season = u64::from(super::season_of(finish.last));
                self.rng.stream(SUB_DIVISIONS, season, u64::from(tier) << 8 | u64::from(draw), DRAW_TIES).unit(k)
            },
        };
        let mut new = Vec::new();
        for (k, tie) in (0_u8..).zip(rule.bracket) {
            if published(k).is_none()
                && let (Some(home), Some(away)) = (bracket.club(tie.home), bracket.club(tie.away))
            {
                new.push((k, tie.days, Fixture { home, away }));
            }
        }
        let (block, opening) = block_of(finish.first);
        self.publish_ties(block + competitions::bracket_base(tier, opening), finish.last, new)
    }

    /// Publish both legs of a division's playouts (Italy, M4c P6) once it has finished.
    fn publish_playouts(&mut self, tier: u8, rule: &TierFormat) -> Result<bool, WorldError> {
        if self.current_edition().iter().any(|event| league::playout_of(event.id).is_some_and(|(t, _)| t == tier)) {
            return Ok(false);
        }
        let Some(finish) = self.finish(tier, rule)? else { return Ok(false) };
        let mut new = Vec::new();
        for (k, pair) in (0_u8..).zip(finish.playouts(rule)) {
            if let Playout::Tie { lower, upper } = pair {
                for (leg, home, away) in [(2 * k, lower, upper), (2 * k + 1, upper, lower)] {
                    new.push((leg, rule.playouts[usize::from(leg)].days, Fixture { home, away }));
                }
            }
        }
        let (block, opening) = block_of(finish.first);
        self.publish_ties(block + competitions::playout_base(tier, opening), finish.last, new)
    }

    /// Put end-of-season ties in the calendar, each at its offset from `base` and its days
    /// after the Sunday on or after `last`. Returns whether there were any.
    fn publish_ties(&mut self, base: u64, last: SimInstant, ties: Vec<(u8, i64, Fixture)>) -> Result<bool, WorldError> {
        let sunday = sunday_after(last);
        let any = !ties.is_empty();
        for (k, days, fixture) in ties {
            let start = self.clear_of_cups(london(sunday + Duration::days(days), 19, 30)?, fixture);
            self.calendar.push(ScheduledEvent::at_kickoff(EventId(base + u64::from(k)), start, fixture));
        }
        self.calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        Ok(any)
    }

    /// Whether a club of division `tier` may play in the one above next season, as things
    /// stand: a second team may not go higher than its country allows, nor unless its first
    /// team is on course to play above it (in a division above, outside the places that go
    /// straight down, or in this one's straight-up places).
    fn may_go_up(&self, team: TeamId, tier: u8) -> Result<bool, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(&first) = league::first_teams(&state.clubs).get(&team) else { return Ok(true) };
        let format = league::format_of(league::league_of(&state.clubs)?, &state.clubs)
            .ok_or_else(|| WorldError::InvalidLeague("a playoff needs two divisions".into()))?;
        let to = tier - 1;
        if to < format.second_teams {
            return Ok(false);
        }
        for above in 1..=to {
            for group in 0..format.tiers[usize::from(above) - 1].groups.len() as u8 {
                let table = self.group_table(above, group)?;
                if let Some(place) = table.iter().position(|row| row.team == first) {
                    let rule = &format.tiers[usize::from(above) - 1];
                    return Ok(if above == to { place < rule.up } else { above + 1 < to || place + rule.down < table.len() });
                }
            }
        }
        Ok(false)
    }

    /// Publish both legs of the relegation playoff below division `tier` (M4c P2) once
    /// both divisions, and any playoffs that choose the challenger, have finished: the
    /// club just above the relegation places against the one `BarrageRule` names.
    fn publish_barrage(&mut self, tier: u8, rule: &TierFormat, barrage: BarrageRule) -> Result<bool, WorldError> {
        let edition = self.current_edition();
        let mut first = None;
        let mut last = None;
        for event in edition {
            if league::barrage_of(event.id).is_some_and(|(t, _)| t == tier) {
                return Ok(false);
            }
            if !matches!(event.kind, EventKind::Fixture(_))
                || league::division_of(event.id).is_none_or(|t| t != tier && t != tier + 1)
            {
                continue;
            }
            if !self.results.contains_key(&event.id) {
                return Ok(false);
            }
            first = first.or(Some(event.id));
            last = last.max(Some(kickoff(event.at)));
        }
        let (Some(first), Some(last)) = (first, last) else { return Ok(false) };
        let order = |tier| -> Result<Vec<TeamId>, WorldError> {
            Ok(self.division_table(tier)?.iter().map(|row| row.team).collect())
        };
        let (upper, lower) = (order(tier)?, order(tier + 1)?);
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let format = league::format_of(league::league_of(&state.clubs)?, &state.clubs)
            .ok_or_else(|| WorldError::InvalidLeague("a barrage needs two divisions".into()))?;
        let below = &format.tiers[usize::from(tier)];
        let holder = upper[rule.size() - rule.down - 1];
        let challenger = match barrage.challenger {
            Challenger::Place => {
                let mut open = Vec::new();
                for &team in &lower {
                    if self.may_go_up(team, tier + 1)? {
                        open.push(team);
                    }
                }
                *open.get(below.up).ok_or_else(|| WorldError::InvalidLeague("nobody may go up".into()))?
            }
            Challenger::Playoff(stage) => {
                let tie = edition.iter().find_map(|event| match event.kind {
                    EventKind::Fixture(f) if league::playoff_of(event.id) == Some((tier + 1, stage)) => Some((event.id, f)),
                    _ => None,
                });
                let Some(winner) = tie.and_then(|tie| self.tie_winner(&tie)) else { return Ok(false) };
                winner
            }
        };
        let sunday = sunday_after(last);
        let (home, away) = if barrage.upper_first { (holder, challenger) } else { (challenger, holder) };
        let (block, opening) = block_of(first);
        let id = block + if opening { 50_000 } else { 5_000 } + 10 * (u64::from(tier) - 1);
        let [one, two] = barrage.days.map(|days| sunday + Duration::days(days));
        let legs = [(id, one, home, away), (id + 1, two, away, home)];
        for (id, day, home, away) in legs {
            let fixture = Fixture { home, away };
            let start = self.clear_of_cups(london(day, 19, 30)?, fixture);
            self.calendar.push(ScheduledEvent::at_kickoff(EventId(id), start, fixture));
        }
        self.calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        Ok(true)
    }

    fn publish_division_playoffs(&mut self, tier: u8) -> Result<bool, WorldError> {
        let edition = self.current_edition();
        let league: Vec<(&ScheduledEvent, Fixture)> = edition
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::Fixture(f) if league::division_of(event.id) == Some(tier) => {
                    Some((event, f))
                }
                _ => None,
            })
            .collect();
        let Some(&(first, _)) = league.first() else { return Ok(false) };
        if league.iter().any(|(event, _)| !self.results.contains_key(&event.id)) {
            return Ok(false);
        }
        let count = league::playoff_stages(tier);
        let stages: Vec<Option<(EventId, Fixture)>> = (0..count as u8)
            .map(|k| {
                edition.iter().find_map(|event| match event.kind {
                    EventKind::Fixture(f) if league::playoff_of(event.id) == Some((tier, k)) => {
                        Some((event.id, f))
                    }
                    _ => None,
                })
            })
            .collect();
        let block = first.id.0 - first.id.0 % super::SEASON_EVENT_SPACING;
        let local = first.id.0 % super::SEASON_EVENT_SPACING;
        let (opening, later) = if tier == CHAMPIONSHIP { (29_000, 2_900) } else { (49_000, 4_900) };
        let id = |k: u8| EventId(block + if local >= 20_000 { opening } else { later } + u64::from(k));
        let last = league.iter().map(|(event, _)| kickoff(event.at)).max().expect("checked above");
        let day0 = saturday_after(last.to_london().date());
        let mut table = crate::standings::table(
            league.iter().flat_map(|(_, f)| [f.home, f.away]).collect::<std::collections::BTreeSet<_>>(),
            league.iter().map(|(event, f)| (*f, self.results[&event.id].score)),
        )?;
        self.adjust_table(&mut table, super::season_of(last), last);
        let place = |team: TeamId| table.iter().position(|row| row.team == team).expect("in the table");
        let mut new = Vec::new();
        if tier == LEAGUE_ONE {
            // 3rd v 6th and 4th v 5th over two legs, the higher-placed club at home in the
            // second; the final at Wembley on the bank holiday Sunday (provisional dates).
            let at = |n: usize| table[n - 1].team;
            match stages.as_slice() {
                [None, ..] => {
                    new.push((0, day0, (12, 30), at(6), at(3)));
                    new.push((1, day0, (17, 30), at(5), at(4)));
                }
                [Some(s0), Some(s1), None, ..] => {
                    if !self.results.contains_key(&s0.0) || !self.results.contains_key(&s1.0) {
                        return Ok(false);
                    }
                    new.push((2, day0 + Duration::days(4), (19, 45), at(3), at(6)));
                    new.push((3, day0 + Duration::days(5), (19, 45), at(4), at(5)));
                }
                [_, _, Some(s2), Some(s3), None] => {
                    let (Some(w2), Some(w3)) = (self.tie_winner(s2), self.tie_winner(s3)) else {
                        return Ok(false);
                    };
                    let mut final_day = bank_holiday_saturday(day0.year()) + Duration::days(1);
                    while final_day < day0 + Duration::days(14) {
                        final_day += Duration::days(7);
                    }
                    new.push((4, final_day, (16, 30), w2, w3));
                }
                _ => return Ok(false),
            }
        } else { match stages.as_slice() {
            [None, None, ..] => {
                let at = |n: usize| table[n - 1].team;
                new.push((0, day0, (12, 30), at(5), at(8)));
                new.push((1, day0, (17, 30), at(6), at(7)));
            }
            [Some(e0), Some(e1), None, ..] => {
                let (Some(w0), Some(w1)) = (self.tie_winner(e0), self.tie_winner(e1)) else {
                    return Ok(false);
                };
                let (low, high) = if place(w0) > place(w1) { (w0, w1) } else { (w1, w0) };
                let (third, fourth) = (table[2].team, table[3].team);
                new.push((2, day0 + Duration::days(3), (19, 45), low, third));
                new.push((3, day0 + Duration::days(4), (19, 45), high, fourth));
                new.push((4, day0 + Duration::days(7), (12, 30), third, low));
                new.push((5, day0 + Duration::days(8), (12, 0), fourth, high));
            }
            [_, _, Some(_), Some(_), Some(s4), Some(s5), None] => {
                let (Some(w4), Some(w5)) = (self.tie_winner(s4), self.tie_winner(s5)) else {
                    return Ok(false);
                };
                if !self.results.contains_key(&s4.0) || !self.results.contains_key(&s5.0) {
                    return Ok(false);
                }
                let mut final_day = bank_holiday_saturday(day0.year());
                while final_day < day0 + Duration::days(14) {
                    final_day += Duration::days(7);
                }
                new.push((6, final_day, (16, 30), w4, w5));
            }
            _ => return Ok(false),
        } }
        for (k, mut day, (hour, minute), home, away) in new {
            // A club still in the FA Cup may have a tie too close: the playoff tie then
            // moves a day at a time (never without the cup, whose ties are the only
            // other matches after the league's last round).
            for _ in 0..3 {
                let start = day.and_hms_opt(hour, minute, 0).expect("a valid time");
                if [home, away].iter().all(|&club| self.rested_around(club, start, &|_| false, 48)) {
                    break;
                }
                day += Duration::days(1);
            }
            let start = london(day, hour, minute)?;
            self.calendar.push(ScheduledEvent::at_kickoff(id(k), start, Fixture { home, away }));
        }
        self.calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        Ok(true)
    }

    /// The club that won the tie a played playoff fixture settled.
    pub(super) fn tie_winner(&self, &(id, fixture): &(EventId, Fixture)) -> Option<TeamId> {
        let played = self.matchday.as_ref()?.played.get(&id)?;
        let decided = played.knockout()?;
        Some(if decided.winner == 0 { fixture.home } else { fixture.away })
    }
}

/// A club's rank across its division: its place in its group, then its record against the
/// other groups' clubs in that place.
type Rank = (usize, Reverse<(i32, (i64, i64))>, TeamId);

/// How a division finished.
pub(super) struct Finish {
    /// Its first league fixture and its last kick-off.
    first: EventId,
    last: SimInstant,
    /// Each group's final table, and its clubs that may go up, best first.
    tables: Vec<Vec<Standing>>,
    open: Vec<Vec<TeamId>>,
    ranks: BTreeMap<TeamId, Rank>,
}

/// How a pair of clubs settles who goes down.
#[derive(Debug, Eq, PartialEq)]
pub(super) enum Playout {
    Tie { lower: TeamId, upper: TeamId },
    /// They finished too far apart to play.
    Skipped { down: TeamId },
}

impl Finish {
    /// The club that goes up without a playoff, because it finished far enough clear
    /// (`TierFormat::clear`).
    pub fn clear_of_the_rest(&self, rule: &TierFormat) -> Option<TeamId> {
        let (gap, open) = (rule.clear?, self.open.first()?);
        let points = |place: usize| {
            let team = open.get(place)?;
            self.tables[0].iter().find(|row| row.team == *team).map(|row| row.points)
        };
        (points(rule.up)? - points(rule.up + 1)? >= gap).then(|| open[rule.up])
    }

    /// The division's playouts, in the order declared.
    pub fn playouts(&self, rule: &TierFormat) -> Vec<Playout> {
        (0..).zip(&self.tables).flat_map(|(group, table)| playouts(rule, group, table)).collect()
    }
}

/// The playouts of one group with this final table, in the order declared.
fn playouts(rule: &TierFormat, group: u8, table: &[Standing]) -> Vec<Playout> {
    let row = |slot: Slot| match slot {
        Slot::Place(place) if group == 0 => table.get(usize::from(place) - 1),
        Slot::Seat(g, place) if g == group => table.get(usize::from(place) - 1),
        _ => None,
    };
    rule.playouts.iter().step_by(2)
        .filter_map(|first| Some((row(first.home)?, row(first.away)?)))
        .map(|(lower, upper)| if upper.points - lower.points >= rule.playout_gap {
            Playout::Skipped { down: lower.team }
        } else {
            Playout::Tie { lower: lower.team, upper: upper.team }
        })
        .collect()
}

/// The clubs of a group that go down without the playout their place would give them.
pub(super) fn skipped_playouts(rule: &TierFormat, group: u8, table: &[Standing]) -> impl Iterator<Item = TeamId> {
    playouts(rule, group, table).into_iter().filter_map(|pair| match pair {
        Playout::Skipped { down } => Some(down),
        Playout::Tie { .. } => None,
    })
}

/// What a declared bracket's slots are read from.
struct Bracket<'a> {
    /// Each group's clubs that fill its places.
    open: Vec<Vec<TeamId>>,
    cup: Option<TeamId>,
    ranks: &'a BTreeMap<TeamId, Rank>,
    draws: &'static [competitions::Draw],
    /// The winner of the tie settled at a stage, and the `k`-th number of a draw.
    winner: &'a dyn Fn(u8) -> Option<TeamId>,
    unit: &'a dyn Fn(u8, u32) -> f64,
}

impl Bracket<'_> {
    /// The club that takes a slot, once it is known.
    fn club(&self, slot: Slot) -> Option<TeamId> {
        let seat = |group: u8, place: u8| self.open.get(usize::from(group))?.get(usize::from(place) - 1).copied();
        match slot {
            Slot::Place(n) => seat(0, n),
            Slot::Seat(group, n) => seat(group, n),
            Slot::Winner(k) => (self.winner)(k),
            Slot::Better(a, b) => self.ranked(&[Slot::Winner(a), Slot::Winner(b)])?.first().copied(),
            Slot::Worse(a, b) => self.ranked(&[Slot::Winner(a), Slot::Winner(b)])?.last().copied(),
            Slot::Rank(field, n) => self.ranked(field)?.get(usize::from(n) - 1).copied(),
            Slot::Cup => self.cup,
            Slot::Drawn(index, position) => {
                let draw = self.draws.get(usize::from(index))?;
                let seeds = draw.seeds.iter().map(|&slot| self.club(slot)).collect::<Option<Vec<_>>>()?;
                let order = competitions::draw(seeds, draw.best, self.ranked(draw.others)?, |k| (self.unit)(index, k));
                order.get(usize::from(position)).copied()
            }
        }
    }

    /// The clubs that take these slots, best placed first, once all are known.
    fn ranked(&self, slots: &[Slot]) -> Option<Vec<TeamId>> {
        let mut clubs = slots.iter().map(|&slot| self.club(slot)).collect::<Option<Vec<_>>>()?;
        clubs.sort_by_key(|team| self.ranks[team]);
        Some(clubs)
    }
}

/// A season's block of event ids, and whether it is the opening season's.
fn block_of(id: EventId) -> (u64, bool) {
    let local = id.0 % super::SEASON_EVENT_SPACING;
    (id.0 - local, local >= 10_000)
}

/// The Sunday on or after the day of `at` in London.
fn sunday_after(at: SimInstant) -> NaiveDate {
    let mut day = at.to_london().date();
    while day.weekday() != Weekday::Sun {
        day += Duration::days(1);
    }
    day
}

/// The first Saturday at least a week after `day`.
fn saturday_after(day: NaiveDate) -> NaiveDate {
    let mut d = day + Duration::days(7);
    while d.weekday() != Weekday::Sat {
        d += Duration::days(1);
    }
    d
}

/// The Saturday before the last Monday in May (the Spring Bank Holiday).
fn bank_holiday_saturday(year: i32) -> NaiveDate {
    let mut d = NaiveDate::from_ymd_opt(year, 5, 31).expect("a date");
    while d.weekday() != Weekday::Mon {
        d -= Duration::days(1);
    }
    d - Duration::days(2)
}

fn london(day: NaiveDate, hour: u32, minute: u32) -> Result<SimInstant, WorldError> {
    let local = day.and_hms_opt(hour, minute, 0).expect("a valid time");
    SimInstant::from_london(local)
        .single()
        .ok_or_else(|| WorldError::InvalidLeague(format!("no single London time for {local}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playoff_dates_follow_the_last_round() {
        let last = NaiveDate::from_ymd_opt(2027, 5, 1).unwrap();
        assert_eq!(saturday_after(last), NaiveDate::from_ymd_opt(2027, 5, 8).unwrap());
        assert_eq!(bank_holiday_saturday(2027), NaiveDate::from_ymd_opt(2027, 5, 29).unwrap());
        assert_eq!(bank_holiday_saturday(2028), NaiveDate::from_ymd_opt(2028, 5, 27).unwrap());
    }
}
