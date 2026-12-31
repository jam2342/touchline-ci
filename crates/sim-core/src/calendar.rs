//! Season calendar template (spec 08 §5.3): round dates and kick-off times for a
//! generated Premier League season, and the checks every fixture list must pass.
//!
//! The rules reproduce the published calendars. Opening and final days fit 2023/24 to
//! 2027/28. The FIFA windows match FIFA's 2023-2030 calendar. The FA Cup weekends match
//! The FA's 2026/27 round dates. For 2026/27 and 2027/28 the template gives the 33
//! weekend and 5 midweek rounds the Premier League confirmed.
//!
//! * Opening: the first Saturday on or after 11 August, or 18 August after a summer
//!   World Cup.
//! * Final day: the last Sunday in May, a week earlier before a summer tournament
//!   (Euros or World Cup), all kick-offs simultaneous.
//! * No league weekend inside a FIFA window, on an FA Cup third-round to quarter-final
//!   weekend, or on Christmas Day; the round on FA Cup final weekend moves to Sunday.
//! * Boxing Day always has a round. Midweek rounds fill the rest in a fixed priority:
//!   the festive midweek, the week before the FA Cup third round, early December, and
//!   the weeks before the fourth round, fifth round and quarter-finals.
//! * Rest: at least 48 hours between a club's matches, 60 over the festive period.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Weekday};

use crate::{
    SimInstant, TeamId,
    rng::{Stream, WorldRng},
    schedule::{KICKOFF_CLASS, Rounds, SCHED},
};

/// Kick-off draws per attempt; a round tries this many draws before everyone kicks off
/// at the round's core time.
const ATTEMPTS: u32 = 16;
const ORDINALS_PER_ATTEMPT: u32 = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RoundKind {
    Weekend,
    Midweek,
    Boxing,
    Final,
    /// A fixed festive round other than Boxing Day (the Championship's 29 December and
    /// New Year's Day), all at its core kick-off.
    Holiday,
}

#[derive(Clone, Debug)]
pub(crate) struct Round {
    pub kind: RoundKind,
    /// Candidate kick-offs, London time, ascending.
    pub classes: Vec<NaiveDateTime>,
    /// A kick-off every fixture of the round can use: it is at least the rest period
    /// after every candidate of the previous round.
    pub core: NaiveDateTime,
}

impl Round {
    pub fn festive(&self) -> bool {
        let date = self.core.date();
        (date.month() == 12 && date.day() >= 26) || (date.month() == 1 && date.day() <= 3)
    }
}

pub(crate) struct Template {
    pub opening: NaiveDate,
    pub final_day: NaiveDate,
    pub windows: [(NaiveDate, NaiveDate); 3],
    pub cup_rounds: [NaiveDate; 4],
    pub cup_final: NaiveDate,
}

/// The fixed dates of the season that starts in `year`.
pub(crate) fn template(year: i32) -> Template {
    let world_cup_summer = year % 4 == 2;
    let opening = on_or_after(date(year, 8, if world_cup_summer { 18 } else { 11 }), Weekday::Sat);
    let tournament_next_summer = (year + 1) % 2 == 0;
    let final_day = on_or_after(date(year + 1, 5, 25), Weekday::Sun)
        - Duration::days(if tournament_next_summer { 7 } else { 0 });
    let window = |day: NaiveDate, length: i64| {
        let start = on_or_after(day, Weekday::Mon);
        (start, start + Duration::days(length))
    };
    let saturday = |month, day| on_or_after(date(year + 1, month, day), Weekday::Sat);
    Template {
        opening,
        final_day,
        windows: [
            window(date(year, 9, 18), 15),
            window(date(year, 11, 8), 8),
            window(date(year + 1, 3, 18), 8),
        ],
        cup_rounds: [saturday(1, 8), saturday(2, 9), saturday(3, 3), saturday(4, 1)],
        cup_final: final_day - Duration::days(8),
    }
}

/// The rounds of the season that starts in `year`, in date order.
pub(crate) fn rounds(year: i32, count: usize) -> Result<Vec<Round>, String> {
    let template = template(year);
    let mut rounds = Vec::new();
    let mut saturday = template.opening;
    while saturday <= template.cup_final {
        let in_window = template
            .windows
            .iter()
            .any(|&(start, end)| start <= saturday && saturday <= end);
        if !in_window && !template.cup_rounds.contains(&saturday) {
            rounds.extend(weekend(saturday, &template));
        }
        saturday += Duration::days(7);
    }
    let last = at(template.final_day, 16, 0);
    rounds.push(Round {
        kind: RoundKind::Final,
        classes: vec![last],
        core: last,
    });
    let boxing = date(year, 12, 26);
    if matches!(boxing.weekday(), Weekday::Tue | Weekday::Wed | Weekday::Thu) {
        rounds.push(boxing_round(boxing));
    }
    rounds.sort_by_key(|round| round.core);
    if rounds.len() > count {
        return Err(format!("{year}: {} weekend rounds for {count} rounds", rounds.len()));
    }
    let boxing_core = rounds
        .iter()
        .find(|round| round.kind == RoundKind::Boxing)
        .map(|round| round.core)
        .ok_or_else(|| format!("{year}: no Boxing Day round"))?;
    let after_boxing = boxing_core + Duration::hours(60);
    let festive = if after_boxing.time() <= time(19, 30) {
        after_boxing.date()
    } else {
        after_boxing.date() + Duration::days(1)
    };
    let tuesday = |day: NaiveDate| on_or_after(day, Weekday::Tue);
    let candidates = [
        festive,
        template.cup_rounds[0] - Duration::days(4),
        tuesday(date(year, 11, 29)),
        template.cup_rounds[1] - Duration::days(4),
        template.cup_rounds[2] - Duration::days(4),
        template.cup_rounds[3] - Duration::days(4),
        on_or_after(date(year + 1, 4, 24), Weekday::Sat) + Duration::days(3),
        template.windows[1].0 - Duration::days(6),
        template.windows[0].0 - Duration::days(6),
    ];
    for first in candidates {
        if rounds.len() == count {
            break;
        }
        if let Some(round) = midweek(first, &template)
            && fits(&round, &rounds)
        {
            rounds.push(round);
            rounds.sort_by_key(|round| round.core);
        }
    }
    if rounds.len() != count {
        return Err(format!("{year}: only {} of {count} rounds have dates", rounds.len()));
    }
    normalise(&mut rounds).map_err(|error| format!("{year}: {error}"))?;
    Ok(rounds)
}

/// Provisional domestic weekends outside England. Keep the international breaks,
/// leave a winter break, then fill any shortage with rested midweeks. Local broadcast
/// windows will come with each competition's rules.
pub(crate) fn domestic_rounds(year: i32, count: usize) -> Result<Vec<Round>, String> {
    domestic_season(template(year), year, count, &[])
}

/// As `domestic_rounds`, off the rounds of a cup that start on `cup_days` (M8): those
/// weekends are closed and midweeks near them are passed over. A season that will not fit
/// takes the midweeks back first and the weekends after them, and its clashes move.
pub(crate) fn rounds_off_the_cup(year: i32, count: usize, cup_days: &[NaiveDate]) -> Result<Vec<Round>, String> {
    let weekends: Vec<NaiveDate> = cup_days.iter().copied().filter(|day| day.weekday() == Weekday::Sat).collect();
    domestic_season(template(year), year, count, cup_days)
        .or_else(|_| domestic_season(template(year), year, count, &weekends))
        .or_else(|_| domestic_rounds(year, count))
}

/// As `domestic_rounds`, with no round on or near any of `days`, or an error.
pub(crate) fn rounds_off(year: i32, count: usize, days: &[NaiveDate]) -> Result<Vec<Round>, String> {
    domestic_season(template(year), year, count, days)
}

/// As `domestic_rounds`, but through the international breaks and over by late April, as
/// Serie C plays to make room for its playoffs (M4c P6).
pub(crate) fn early_rounds(year: i32, count: usize) -> Result<Vec<Round>, String> {
    let season = template(year);
    // Windows that hold no day.
    let nowhere = (season.opening, season.opening - Duration::days(1));
    let final_day = on_or_after(date(year + 1, 4, 20), Weekday::Sun);
    domestic_season(Template { final_day, windows: [nowhere; 3], ..season }, year, count, &[])
}

fn domestic_season(season: Template, year: i32, count: usize, cup_days: &[NaiveDate]) -> Result<Vec<Round>, String> {
    let winter = date(year, 12, 31);
    let mut rounds = Vec::new();
    let mut day = season.opening;
    while day + Duration::days(1) < season.final_day {
        if (day - winter).num_days().abs() > 7 && !cup_days.contains(&day) {
            let classes: Vec<_> = [
                at(day, 14, 30), at(day, 17, 0), at(day, 19, 45),
                at(day + Duration::days(1), 14, 0), at(day + Duration::days(1), 17, 0),
                at(day + Duration::days(1), 19, 45),
            ].into_iter().filter(|c| !excluded(*c, &season)).collect();
            if let Some(&core) = classes.first() {
                rounds.push(Round { kind: RoundKind::Weekend, core, classes });
            }
        }
        day += Duration::days(7);
    }
    // Shorter seasons get a longer winter break.
    rounds.sort_by_key(|r| (r.core.date() - winter).num_days().abs());
    let surplus = (rounds.len() + 1).saturating_sub(count);
    rounds.drain(..surplus);
    let core = at(season.final_day, 16, 0);
    rounds.push(Round { kind: RoundKind::Final, core, classes: vec![core] });
    rounds.sort_by_key(|r| r.core);
    // A season kept off a cup looks at the later weeks of each month as well.
    let weeks: &[u32] = if cup_days.is_empty() { &[4] } else { &[4, 11, 18, 25] };
    let months = [(year, 12), (year + 1, 4), (year, 10), (year + 1, 2), (year, 9),
                  (year + 1, 1), (year + 1, 5), (year, 11), (year + 1, 3)];
    for (from, (y, month)) in weeks.iter().flat_map(|&from| months.map(|month| (from, month))) {
        if rounds.len() == count {
            break;
        }
        let first = on_or_after(date(y, month, from), Weekday::Tue);
        if cup_days.iter().any(|&day| (-2..=3).contains(&(first - day).num_days())) || first >= season.final_day {
            continue;
        }
        if let Some(round) = midweek(first, &season)
            && fits(&round, &rounds)
        {
            rounds.push(round);
            rounds.sort_by_key(|r| r.core);
        }
    }
    if rounds.len() != count {
        return Err(format!("{year}: only {} of {count} domestic rounds fit", rounds.len()));
    }
    normalise(&mut rounds)?;
    Ok(rounds)
}

fn weekend(saturday: NaiveDate, template: &Template) -> Option<Round> {
    let sunday = saturday + Duration::days(1);
    if saturday == template.cup_final {
        let classes = vec![at(sunday, 14, 0), at(sunday, 16, 30)];
        return Some(Round {
            kind: RoundKind::Weekend,
            core: classes[0],
            classes,
        });
    }
    let boxing = date(saturday.year(), 12, 26);
    if saturday.month() == 12
        && saturday - Duration::days(1) <= boxing
        && boxing <= saturday + Duration::days(2)
    {
        return Some(boxing_round(boxing));
    }
    let friday = saturday - Duration::days(1);
    let monday = saturday + Duration::days(2);
    let classes: Vec<_> = [
        at(friday, 20, 0),
        at(saturday, 12, 30),
        at(saturday, 15, 0),
        at(saturday, 17, 30),
        at(saturday, 20, 0),
        at(sunday, 14, 0),
        at(sunday, 16, 30),
        at(monday, 20, 0),
    ]
    .into_iter()
    .filter(|&class| !excluded(class, template))
    .collect();
    let core = [
        at(saturday, 15, 0),
        at(sunday, 14, 0),
        at(saturday, 12, 30),
        at(sunday, 16, 30),
    ]
    .into_iter()
    .find(|core| classes.contains(core))
    .or_else(|| classes.first().copied())?;
    Some(Round {
        kind: RoundKind::Weekend,
        classes,
        core,
    })
}

/// Boxing Day itself, the day after, and the Sunday when Boxing Day is a Friday.
fn boxing_round(boxing: NaiveDate) -> Round {
    let mut classes = vec![
        at(boxing, 12, 30),
        at(boxing, 15, 0),
        at(boxing, 17, 30),
        at(boxing, 20, 0),
    ];
    let next = boxing + Duration::days(1);
    classes.extend(day_classes(next));
    if boxing.weekday() == Weekday::Fri {
        classes.extend(day_classes(next + Duration::days(1)));
    }
    Round {
        kind: RoundKind::Boxing,
        core: at(boxing, 15, 0),
        classes,
    }
}

fn day_classes(day: NaiveDate) -> Vec<NaiveDateTime> {
    match day.weekday() {
        Weekday::Sat => vec![at(day, 12, 30), at(day, 15, 0), at(day, 17, 30)],
        Weekday::Sun => vec![at(day, 14, 0), at(day, 16, 30), at(day, 19, 0)],
        // The 27th or 28th of December is a bank holiday when it falls on a Monday.
        Weekday::Mon => vec![at(day, 15, 0), at(day, 17, 30), at(day, 20, 0)],
        _ => vec![at(day, 19, 30), at(day, 20, 0)],
    }
}

/// Two evenings from `first`; most kick-offs at 19:30, some at 20:00 and 20:15.
fn midweek(first: NaiveDate, template: &Template) -> Option<Round> {
    let second = first + Duration::days(1);
    let classes: Vec<_> = [first, second]
        .into_iter()
        .flat_map(|day| [at(day, 19, 30), at(day, 20, 0), at(day, 20, 15)])
        .filter(|&class| !excluded(class, template))
        .collect();
    let core = [at(second, 19, 30), at(first, 19, 30)]
        .into_iter()
        .find(|core| classes.contains(core))?;
    Some(Round {
        kind: RoundKind::Midweek,
        classes,
        core,
    })
}

/// A midweek round fits if it shares no day with another round and its core is the
/// rest period clear of its neighbours' cores.
fn fits(round: &Round, rounds: &[Round]) -> bool {
    let days: BTreeSet<_> = round.classes.iter().map(|class| class.date()).collect();
    if rounds
        .iter()
        .flat_map(|other| &other.classes)
        .any(|class| days.contains(&class.date()))
    {
        return false;
    }
    let previous = rounds.iter().rev().find(|other| other.core < round.core);
    let next = rounds.iter().find(|other| other.core > round.core);
    previous.is_none_or(|previous| rested(previous.core, round.core))
        && next.is_none_or(|next| rested(round.core, next.core))
}

/// Make every core reachable from the previous round's candidates and drop candidates
/// nobody could use.
fn normalise(rounds: &mut [Round]) -> Result<(), String> {
    for index in 1..rounds.len() {
        let previous = rounds[index - 1].core;
        let round = &mut rounds[index];
        if !rested(previous, round.core) {
            round.core = round
                .classes
                .iter()
                .copied()
                .find(|&class| rested(previous, class))
                .ok_or_else(|| format!("round on {} is too close to {previous}", round.core))?;
        }
    }
    for index in 0..rounds.len() - 1 {
        let next = rounds[index + 1].core;
        rounds[index].classes.retain(|&class| rested(class, next));
    }
    for index in 1..rounds.len() {
        let earliest = rounds[index - 1].classes[0];
        rounds[index].classes.retain(|&class| rested(earliest, class));
    }
    for round in rounds.iter() {
        if !round.classes.contains(&round.core) {
            return Err(format!("round on {} lost its core kick-off", round.core));
        }
    }
    Ok(())
}

pub(crate) fn excluded(class: NaiveDateTime, template: &Template) -> bool {
    let day = class.date();
    (day.month() == 12 && day.day() == 25)
        || (day.month() == 12 && day.day() == 24 && class.time() > time(17, 30))
        || template
            .windows
            .iter()
            .any(|&(start, end)| start <= day && day <= end + Duration::days(3))
}

/// Minimum hours between a club's matches: 60 over the festive period (Premier League
/// commitment), 48 otherwise (spec 08 §5.3).
pub(crate) fn rest_hours(previous: NaiveDate, next: NaiveDate) -> i64 {
    let festive = |day: NaiveDate| {
        (day.month() == 12 && day.day() >= 26) || (day.month() == 1 && day.day() <= 6)
    };
    if festive(previous) && festive(next) && (next - previous).num_days() < 20 {
        60
    } else {
        48
    }
}

/// The least rest a league match moved for a cup tie may leave in a crowded last week: a
/// Thursday evening before a Saturday lunchtime is 40 hours and three quarters.
pub(crate) const MOVED_REST_HOURS: i64 = 40;

/// Whether a club can play at `next` after playing at `previous`, in real elapsed time.
pub(crate) fn rested(previous: NaiveDateTime, next: NaiveDateTime) -> bool {
    let hours = rest_hours(previous.date(), next.date());
    instant(next).seconds() - instant(previous).seconds() >= hours * 3600
}

pub(crate) fn instant(local: NaiveDateTime) -> SimInstant {
    SimInstant::from_london(local)
        .earliest()
        .expect("kick-offs avoid the skipped clock-change hour")
}

/// Kick-off times by round, in the order of each round's fixtures. Each round draws how
/// many games take each slot, then fills the slots earliest first, choosing at random
/// among fixtures whose clubs are rested; that keeps every later slot fillable.
pub(crate) fn kickoffs(
    rng: &WorldRng,
    edition: u64,
    rounds: &[Round],
    fixtures: &Rounds,
    clubs: usize,
) -> Vec<Vec<NaiveDateTime>> {
    kickoffs_with(rng, edition, rounds, fixtures, clubs, quota)
}

/// The Championship's kick-offs: its own slot quotas (`championship_quota`).
pub(crate) fn championship_kickoffs(
    rng: &WorldRng,
    edition: u64,
    rounds: &[Round],
    fixtures: &Rounds,
    clubs: usize,
) -> Vec<Vec<NaiveDateTime>> {
    kickoffs_with(rng, edition, rounds, fixtures, clubs, championship_quota)
}

type Quota = fn(&Round, usize, Stream, u32) -> Vec<NaiveDateTime>;

fn kickoffs_with(
    rng: &WorldRng,
    edition: u64,
    rounds: &[Round],
    fixtures: &Rounds,
    clubs: usize,
    quota: Quota,
) -> Vec<Vec<NaiveDateTime>> {
    let mut last: Vec<Option<NaiveDateTime>> = vec![None; clubs];
    let mut out = Vec::with_capacity(rounds.len());
    for (index, (round, matches)) in rounds.iter().zip(fixtures).enumerate() {
        let stream = rng.stream(SCHED, edition, index as u64, KICKOFF_CLASS);
        let times = (0..ATTEMPTS)
            .find_map(|attempt| {
                let base = attempt * ORDINALS_PER_ATTEMPT;
                let slots = quota(round, matches.len(), stream, base);
                assign(&slots, matches, &last, stream, base + ORDINALS_PER_ATTEMPT / 2)
            })
            .unwrap_or_else(|| vec![round.core; matches.len()]);
        for (&(home, away), &time) in matches.iter().zip(&times) {
            last[home] = Some(time);
            last[away] = Some(time);
        }
        out.push(times);
    }
    out
}

/// How many fixtures take each candidate kick-off, as a sorted list of slots.
fn quota(round: &Round, count: usize, stream: Stream, base: u32) -> Vec<NaiveDateTime> {
    let chance = |ordinal: u32, p: f64| usize::from(stream.unit(base + ordinal) < p);
    let mut counts: BTreeMap<NaiveDateTime, usize> = BTreeMap::new();
    match round.kind {
        RoundKind::Final | RoundKind::Holiday => {
            counts.insert(round.core, count);
        }
        RoundKind::Midweek => {
            let days: Vec<NaiveDate> = round
                .classes
                .iter()
                .map(|class| class.date())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let first = if days.len() == 2 {
                (2 + stream.below(base, 4)).min(count)
            } else {
                count
            };
            for (index, day) in days.iter().enumerate() {
                let games = if index == 0 { first } else { count - first };
                let slots: Vec<_> = round.classes.iter().filter(|c| c.date() == *day).collect();
                let late = usize::from(games >= 2) + chance(1 + index as u32, 0.4) * usize::from(games >= 4);
                let eight = chance(3 + index as u32, 0.3).min(games - late.min(games));
                let main = games - late.min(games) - eight;
                for (slot, n) in [(slots[0], main), (slots[slots.len() - 1], late.min(games))] {
                    *counts.entry(*slot).or_default() += n;
                }
                if eight > 0 {
                    let slot = slots.get(1).copied().unwrap_or(slots[0]);
                    *counts.entry(*slot).or_default() += eight;
                }
            }
        }
        RoundKind::Weekend | RoundKind::Boxing => {
            for (index, &class) in round.classes.iter().enumerate() {
                if class == round.core {
                    continue;
                }
                let ordinal = 4 + 2 * index as u32;
                let n = match (class.weekday(), class.format("%H:%M").to_string().as_str()) {
                    (Weekday::Fri, "20:00") => chance(ordinal, 0.45),
                    (Weekday::Mon, "20:00") => chance(ordinal, 0.6),
                    (Weekday::Sat, "20:00") => chance(ordinal, 0.25),
                    (Weekday::Sun, "19:00") => chance(ordinal, 0.3),
                    (Weekday::Sun, "14:00") => 1 + stream.below(base + ordinal, 3),
                    _ => 1,
                };
                if n > 0 {
                    counts.insert(class, n);
                }
            }
            // The core slot keeps at least three games (Saturday 15:00 in a normal week).
            let keep = 3.min(count);
            while counts.values().sum::<usize>() > count - keep {
                let (&slot, _) = counts
                    .iter()
                    .rev()
                    .max_by_key(|(_, n)| **n)
                    .expect("non-core slots remain while over quota");
                let n = counts.get_mut(&slot).expect("present");
                *n -= 1;
                if *n == 0 {
                    counts.remove(&slot);
                }
            }
            let used: usize = counts.values().sum();
            counts.insert(round.core, count - used);
        }
    }
    counts
        .into_iter()
        .flat_map(|(slot, n)| std::iter::repeat_n(slot, n))
        .collect()
}

/// The Championship's kick-off slots, from the 2026/27 list's confirmed dates (GPT
/// Astra 6.3's measurement of the 16 ordinary weekends before Christmas: 48 Saturday
/// 12:30s, 13 Friday 20:00s, one Saturday 17:30, and Saturday 15:00 for the rest):
/// Friday 20:00 13 weekends in 16, three Saturday 12:30s, Saturday 17:30 one weekend in
/// 16, Sunday 12:00 one in two; midweeks mostly Tuesday 19:45, a few Wednesday games;
/// Boxing Day two 12:30s; fixed festive rounds and the last day all at the core.
fn championship_quota(round: &Round, count: usize, stream: Stream, base: u32) -> Vec<NaiveDateTime> {
    let day = round.core.date();
    let mut slots = Vec::with_capacity(count);
    let mut add = |slot: NaiveDateTime, n: usize| {
        if round.classes.contains(&slot) && slot != round.core {
            slots.extend(std::iter::repeat_n(slot, n));
        }
    };
    match round.kind {
        RoundKind::Weekend => {
            if stream.below(base, 16) < 13 {
                add(at(day - Duration::days(1), 20, 0), 1);
            }
            add(at(day, 12, 30), 3);
            if stream.below(base + 1, 16) == 0 {
                add(at(day, 17, 30), 1);
            }
            if stream.below(base + 2, 2) == 0 {
                add(at(day + Duration::days(1), 12, 0), 1);
            }
        }
        RoundKind::Midweek => {
            let wed = day + Duration::days(1);
            add(at(day, 20, 0), 1);
            add(at(wed, 19, 45), 3);
            add(at(wed, 20, 0), 1);
        }
        RoundKind::Boxing => add(at(day, 12, 30), 2),
        RoundKind::Holiday | RoundKind::Final => {}
    }
    slots.truncate(count);
    slots.resize(count, round.core);
    slots.sort_unstable();
    slots
}

/// The Championship's 46 rounds for the season starting in `year` (M4a D3; GPT Astra
/// 6.3's design from the 2026/27 list): from the first Saturday in August to the first
/// Saturday in May, no round in a FIFA window or on the FA Cup third-round weekend
/// (the Championship plays through the later cup weekends), Boxing Day, 29 December and
/// New Year's Day fixed, and nine or ten midweeks. The last round kicks off together at
/// 12:30, a week before the playoff eliminators.
pub(crate) fn championship_rounds(year: i32) -> Result<Vec<Round>, String> {
    use RoundKind::*;
    let season = template(year);
    let days = Duration::days;
    let august = date(year, 8, 1);
    let last = on_or_after(date(year + 1, 5, 1), Weekday::Sat);
    let boxing = date(year, 12, 26);
    let new_year = date(year + 1, 1, 1);
    let fixed = |kind, core| Round { kind, core, classes: vec![core] };
    let mut rounds = vec![
        Round { kind: Boxing, core: at(boxing, 15, 0), classes: vec![at(boxing, 12, 30), at(boxing, 15, 0)] },
        fixed(Holiday, at(boxing + days(3), 19, 45)),
        fixed(Holiday, at(new_year, 15, 0)),
        fixed(Final, at(last, 12, 30)),
    ];
    let mut sat = on_or_after(august, Weekday::Sat);
    while sat < last {
        let core = at(sat, 15, 0);
        if sat != season.cup_rounds[0]
            && (sat < boxing - days(1) || sat >= new_year + days(3))
            && !excluded(core, &season)
        {
            let classes = [
                at(sat - days(1), 20, 0),
                at(sat, 12, 30),
                core,
                at(sat, 17, 30),
                at(sat + days(1), 12, 0),
            ]
            .into_iter()
            .filter(|&t| t.date() >= august && !excluded(t, &season))
            .collect();
            rounds.push(Round { kind: Weekend, core, classes });
        }
        sat += days(7);
    }
    rounds.sort_by_key(|r| r.core);
    let tue = |month, day| {
        let y = year + i32::from(month < 8);
        on_or_after(date(y, month, day), Weekday::Tue)
    };
    let candidates = [
        tue(9, 1),
        season.windows[0].1 + days(7),
        season.windows[1].1 + days(7),
        tue(12, 6),
        tue(1, 22),
        tue(2, 13),
        tue(3, 1),
        tue(4, 4),
        tue(4, 18),
        season.windows[1].0 - days(6),
    ];
    for first in candidates {
        if rounds.len() == 46 {
            break;
        }
        let classes: Vec<_> =
            [first, first + days(1)].into_iter().flat_map(|d| [at(d, 19, 45), at(d, 20, 0)]).collect();
        if classes.iter().any(|&t| excluded(t, &season)) {
            continue;
        }
        let round = Round { kind: Midweek, core: classes[0], classes };
        if fits(&round, &rounds) {
            rounds.push(round);
            rounds.sort_by_key(|r| r.core);
        }
    }
    if rounds.len() != 46 {
        return Err(format!("{year}: only {} of 46 Championship rounds fit", rounds.len()));
    }
    normalise(&mut rounds)?;
    Ok(rounds)
}

fn assign(
    slots: &[NaiveDateTime],
    matches: &[(usize, usize)],
    last: &[Option<NaiveDateTime>],
    stream: Stream,
    base: u32,
) -> Option<Vec<NaiveDateTime>> {
    let mut times = vec![None; matches.len()];
    for (index, &slot) in slots.iter().enumerate() {
        let eligible: Vec<usize> = (0..matches.len())
            .filter(|&m| times[m].is_none())
            .filter(|&m| {
                let (home, away) = matches[m];
                [home, away]
                    .iter()
                    .all(|&club| last[club].is_none_or(|previous| rested(previous, slot)))
            })
            .collect();
        if eligible.is_empty() {
            return None;
        }
        let pick = eligible[stream.below(base + index as u32, eligible.len())];
        times[pick] = Some(slot);
    }
    times.into_iter().collect()
}

/// Checks every Premier League fixture list must pass, imported or generated (spec 08
/// §10.1 `schedule::verify`): each pairing once each way, phased halves, simultaneous
/// final round, and the rest periods.
pub(crate) fn verify(
    fixtures: &[(NaiveDateTime, TeamId, TeamId)],
    clubs: &BTreeSet<TeamId>,
) -> Result<(), String> {
    verify_with(fixtures, clubs, true, false)
}

/// As `verify`, with the halves rule optional: an imported real calendar (League One's
/// 2026/27 list has return fixtures three weeks apart around new year) is checked for
/// its round robin, final day and rest, while every generated one keeps its halves.
/// Where a cup has `moved` league matches, two may be as close as `MOVED_REST_HOURS`.
pub(crate) fn verify_with(
    fixtures: &[(NaiveDateTime, TeamId, TeamId)],
    clubs: &BTreeSet<TeamId>,
    halves: bool,
    moved: bool,
) -> Result<(), String> {
    let n = clubs.len();
    if fixtures.len() != n * (n - 1) {
        return Err(format!("expected {} fixtures, found {}", n * (n - 1), fixtures.len()));
    }
    let mut pairs = BTreeSet::new();
    let mut by_club: BTreeMap<TeamId, Vec<(NaiveDateTime, TeamId)>> = BTreeMap::new();
    for &(kickoff, home, away) in fixtures {
        if home == away
            || !clubs.contains(&home)
            || !clubs.contains(&away)
            || !pairs.insert((home, away))
        {
            return Err(format!("invalid fixture {} v {} at {kickoff}", home.0, away.0));
        }
        by_club.entry(home).or_default().push((kickoff, away));
        by_club.entry(away).or_default().push((kickoff, home));
    }
    let last = fixtures.iter().map(|&(kickoff, _, _)| kickoff).max();
    for (club, games) in &mut by_club {
        games.sort_unstable();
        // With an odd number of clubs one has the final round off.
        if n % 2 == 0 && games.last().map(|&(kickoff, _)| kickoff) != last {
            return Err("the final round must kick off together".into());
        }
        let first_half: BTreeSet<_> = games[..n - 1].iter().map(|&(_, other)| other).collect();
        if halves && first_half.len() != n - 1 {
            return Err(format!("club {} meets an opponent twice in one half", club.0));
        }
        for pair in games.windows(2) {
            let (previous, next) = (pair[0].0, pair[1].0);
            let hours = match rest_hours(previous.date(), next.date()) {
                48 if moved => MOVED_REST_HOURS,
                hours => hours,
            };
            if instant(next).seconds() - instant(previous).seconds() < hours * 3600 {
                return Err(format!("club {} has less than {hours} hours between {previous} and {next}", club.0));
            }
        }
    }
    Ok(())
}

/// Partner pairs for the next list: the clubs whose home and away patterns in this list
/// are closest to exact complements, paired greedily. Real Premier League lists pair
/// every club (ARS-TOT, MCI-MUN and so on), so this carries the pairing forward.
pub(crate) fn partners(
    fixtures: &[(SimInstant, TeamId, TeamId)],
    shared: &[(TeamId, TeamId)],
) -> Vec<(TeamId, TeamId)> {
    let mut games: BTreeMap<TeamId, Vec<(SimInstant, bool)>> = BTreeMap::new();
    for &(kickoff, home, away) in fixtures {
        games.entry(home).or_default().push((kickoff, true));
        games.entry(away).or_default().push((kickoff, false));
    }
    let rows: Vec<(TeamId, Vec<bool>)> = games
        .into_iter()
        .map(|(club, mut list)| {
            list.sort_unstable();
            (club, list.into_iter().map(|(_, home)| home).collect())
        })
        .collect();
    let mut candidates = Vec::new();
    for (i, (a, x)) in rows.iter().enumerate() {
        for (b, y) in &rows[i + 1..] {
            if x.len() == y.len() {
                let clashes = x.iter().zip(y).filter(|(p, q)| p == q).count();
                candidates.push((clashes, *a, *b));
            }
        }
    }
    candidates.sort_unstable();
    // Groundshares take priority over inferred complementary pairs.
    let mut taken: BTreeSet<_> = shared.iter().flat_map(|&(a, b)| [a, b]).collect();
    let mut out = shared.to_vec();
    for (_, a, b) in candidates {
        if !taken.contains(&a) && !taken.contains(&b) {
            taken.extend([a, b]);
            out.push((a, b));
        }
    }
    out
}

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("calendar dates are valid")
}

fn time(hour: u32, minute: u32) -> chrono::NaiveTime {
    chrono::NaiveTime::from_hms_opt(hour, minute, 0).expect("valid time")
}

fn at(day: NaiveDate, hour: u32, minute: u32) -> NaiveDateTime {
    day.and_time(time(hour, minute))
}

fn on_or_after(day: NaiveDate, weekday: Weekday) -> NaiveDate {
    let ahead = (7 + i64::from(weekday.num_days_from_monday())
        - i64::from(day.weekday().num_days_from_monday()))
        % 7;
    day + Duration::days(ahead)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_reproduces_published_dates() {
        let season = template(2026);
        assert_eq!(season.opening, date(2026, 8, 22));
        assert_eq!(season.final_day, date(2027, 5, 30));
        assert_eq!(season.cup_final, date(2027, 5, 22));
        assert_eq!(
            season.cup_rounds,
            [date(2027, 1, 9), date(2027, 2, 13), date(2027, 3, 6), date(2027, 4, 3)]
        );
        // Premier League, 19 Nov 2026: Fri 13 Aug 2027 to Sun 21 May 2028.
        let next = template(2027);
        assert_eq!(next.opening, date(2027, 8, 14));
        assert_eq!(next.final_day, date(2028, 5, 21));
        for (year, start, end) in [
            (2024, date(2024, 8, 17), date(2025, 5, 25)),
            (2025, date(2025, 8, 16), date(2026, 5, 24)),
        ] {
            assert_eq!((template(year).opening, template(year).final_day), (start, end));
        }
        // FIFA men's calendar 2023-2030.
        let windows = [
            (2026, [(9, 21), (11, 9), (3, 22)]),
            (2027, [(9, 20), (11, 8), (3, 20)]),
            (2028, [(9, 18), (11, 13), (3, 19)]),
            (2029, [(9, 24), (11, 12), (3, 18)]),
        ];
        for (year, starts) in windows {
            let season = template(year);
            for (index, (month, day)) in starts.into_iter().enumerate() {
                let year = if month == 3 { year + 1 } else { year };
                assert_eq!(season.windows[index].0, date(year, month, day), "{year}");
            }
        }
        assert_eq!(template(2027).windows[0].1, date(2027, 10, 5));
        assert_eq!(template(2027).windows[1].1, date(2027, 11, 16));
    }

    #[test]
    fn template_rounds_match_the_real_2026_27_dates() {
        let rounds = rounds(2026, 38).unwrap();
        let midweek: Vec<_> = rounds
            .iter()
            .filter(|round| round.kind == RoundKind::Midweek)
            .map(|round| round.core.date())
            .collect();
        assert_eq!(
            midweek,
            [
                date(2026, 12, 2),
                date(2026, 12, 30),
                date(2027, 1, 6),
                date(2027, 2, 10),
                date(2027, 3, 3)
            ]
        );
        assert_eq!(rounds.iter().filter(|round| round.festive()).count(), 3);
        let next = super::rounds(2027, 38).unwrap();
        let weekends = next.iter().filter(|round| round.kind != RoundKind::Midweek).count();
        assert_eq!(weekends, 33, "Premier League: 33 weekend and 5 midweek rounds");
    }

    #[test]
    fn real_list_pairs_every_club_with_its_complement() {
        let league = crate::league::ImportedLeague::load().unwrap();
        let fixtures: Vec<_> = league
            .fixtures
            .iter()
            .map(|(event, _)| match event.kind {
                crate::EventKind::Fixture(f) => (event.at, f.home, f.away),
                _ => unreachable!(),
            })
            .collect();
        let code = |team: TeamId| league.clubs[&team].code.clone();
        let mut pairs: Vec<_> = partners(&fixtures, &[])
            .into_iter()
            .map(|(a, b)| {
                let mut pair = [code(a), code(b)];
                pair.sort();
                pair.join("-")
            })
            .collect();
        pairs.sort();
        assert_eq!(
            pairs,
            [
                "ARS-TOT", "AVL-BHA", "BOU-IPS", "BRE-CRY", "CHE-FUL", "COV-NFO", "EVE-LIV",
                "HUL-LEE", "MCI-MUN", "NEW-SUN"
            ]
        );
    }

    #[test]
    fn domestic_templates_cover_both_league_sizes_to_2080() {
        for year in 2027..2080 {
            for count in [34, 38, 42] {
                let rounds = domestic_rounds(year, count).unwrap();
                assert_eq!(rounds.len(), count);
                assert_eq!(rounds.last().unwrap().kind, RoundKind::Final);
                for pair in rounds.windows(2) {
                    assert!(pair[0].classes.iter().all(|&t| rested(t, pair[1].core)));
                }
            }
        }
    }

    /// Serie C's 38 rounds end by 26 April, the last Sunday whose playoffs (42 days) and
    /// a week's rest are over by the 1 July turn.
    #[test]
    fn early_seasons_end_in_april_to_2080() {
        for year in 2027..2080 {
            let rounds = early_rounds(year, 38).unwrap();
            assert_eq!(rounds.len(), 38);
            let last = rounds.last().unwrap();
            assert_eq!((last.kind, last.core.weekday(), last.core.month()), (RoundKind::Final, Weekday::Sun, 4));
            assert!(last.core.day() <= 26);
            for pair in rounds.windows(2) {
                assert!(pair[0].classes.iter().all(|&t| rested(t, pair[1].core)));
            }
        }
    }

    #[test]
    fn every_season_to_2080_has_a_legal_calendar() {
        for year in 2026..2080 {
            let rounds = rounds(year, 38).unwrap_or_else(|error| panic!("{error}"));
            for pair in rounds.windows(2) {
                assert!(rested(pair[0].core, pair[1].core), "{year}: {:?}", pair[1].core);
                for class in &pair[0].classes {
                    assert!(rested(*class, pair[1].core), "{year}: {class}");
                }
            }
            assert!(rounds.iter().any(|round| round.kind == RoundKind::Boxing));
        }
    }

    /// The Championship's calendar (M4a D3, GPT Astra 6.3's checks): 46 rounds from the
    /// first Saturday in August to the first Saturday in May, nine or ten midweeks, the
    /// three fixed festive rounds, nothing in a FIFA window or on FA Cup third-round
    /// weekend, and every round rested from the one before.
    #[test]
    fn championship_calendar_2027_to_2040() {
        for year in 2027..=2040 {
            let season = template(year);
            let rounds = championship_rounds(year).unwrap();
            assert_eq!(rounds.len(), 46, "{year}");
            let (first, last) = (rounds.first().unwrap(), rounds.last().unwrap());
            assert_eq!(first.core.date(), on_or_after(date(year, 8, 1), Weekday::Sat));
            assert_eq!(last.kind, RoundKind::Final);
            assert_eq!(last.core.date(), on_or_after(date(year + 1, 5, 1), Weekday::Sat));
            assert_eq!(last.classes, vec![last.core]);
            assert!((date(year + 1, 5, 31) - last.core.date()).num_days() >= 7);
            let midweeks = rounds.iter().filter(|r| r.kind == RoundKind::Midweek).count();
            assert!((9..=10).contains(&midweeks), "{year}: {midweeks} midweeks");
            let festive: Vec<_> = rounds.iter().filter(|r| r.festive()).map(|r| r.core.date()).collect();
            assert_eq!(festive, [date(year, 12, 26), date(year, 12, 29), date(year + 1, 1, 1)]);
            for round in &rounds {
                assert!(round.classes.contains(&round.core));
                assert!(round.classes.iter().all(|&t| !excluded(t, &season)));
                assert_ne!(round.core.date(), season.cup_rounds[0]);
            }
            for pair in rounds.windows(2) {
                let (a, b) = (&pair[0], &pair[1]);
                assert!(a.core < b.core);
                assert!(rested(a.core, b.core), "{year}: {} then {}", a.core, b.core);
                assert!(a.classes.iter().all(|&t| rested(t, b.core)));
            }
        }
    }

    /// A Championship season's draw and kick-offs pass the checks every fixture list
    /// must pass, for several seasons.
    #[test]
    fn championship_draws_pass_verify() {
        use crate::schedule::{Requirements, generate};
        let rng = WorldRng::new(3);
        let clubs: Vec<TeamId> = (701..725).map(TeamId).collect();
        for year in [2027, 2030, 2033] {
            let rounds = championship_rounds(year).unwrap();
            let requirements = Requirements {
                teams: 24,
                partners: Vec::new(),
                derbies: Vec::new(),
                festive: rounds.iter().enumerate().filter_map(|(i, r)| r.festive().then_some(i)).collect(),
            };
            let key = (2_u64 << 32) | year as u64;
            let (pairings, report) = generate(&rng, key, &requirements).unwrap();
            assert_eq!(report.hard_violations, 0);
            let times = championship_kickoffs(&rng, key, &rounds, &pairings, 24);
            let mut fixtures = Vec::new();
            for (pairs, times) in pairings.iter().zip(&times) {
                assert_eq!(pairs.len(), 12);
                for (&(home, away), &at) in pairs.iter().zip(times) {
                    fixtures.push((at, clubs[home], clubs[away]));
                }
            }
            verify(&fixtures, &clubs.iter().copied().collect()).unwrap();
            // Most games on a Saturday kick off at 15:00.
            let three = fixtures.iter().filter(|(at, _, _)| at.weekday() == Weekday::Sat && at.time() == time(15, 0)).count();
            let saturday = fixtures.iter().filter(|(at, _, _)| at.weekday() == Weekday::Sat).count();
            assert!(three * 10 >= saturday * 6, "{three} of {saturday} at 15:00");
        }
    }

    /// A league match moved for a cup tie to the last Thursday, 40 hours and three quarters
    /// before a Saturday lunchtime, stands in a world with a cup and nowhere else. A minute
    /// under 40 hours stands nowhere.
    #[test]
    fn a_match_moved_for_the_cup_may_leave_a_thursday_and_a_saturday() {
        let clubs: Vec<TeamId> = (1..=4).map(TeamId).collect();
        let day = |n: u32| NaiveDate::from_ymd_opt(2032, 4, n).unwrap();
        let rounds = [[(1, 2), (3, 4)], [(4, 1), (2, 3)], [(1, 3), (4, 2)], [(2, 1), (4, 3)], [(1, 4), (3, 2)], [(3, 1), (2, 4)]];
        let list = |thursday: chrono::NaiveTime| -> Vec<(NaiveDateTime, TeamId, TeamId)> {
            // Three days apart from the 9th, a Friday, to the 24th, a Saturday; the fifth
            // round is on the 22nd, the Thursday before it.
            let days = [day(9), day(12), day(15), day(18), day(22), day(24)];
            rounds.iter().zip(days).enumerate().flat_map(|(k, (games, on))| {
                let at = if k == 4 { on.and_time(thursday) } else { on.and_time(time(12, 30)) };
                games.map(|(home, away)| (at, TeamId(home), TeamId(away)))
            }).collect()
        };
        let members: BTreeSet<TeamId> = clubs.into_iter().collect();
        let evening = list(time(19, 45));
        assert_eq!(instant(evening[10].0).seconds() - instant(evening[8].0).seconds(), 40 * 3600 + 45 * 60);
        assert!(verify(&evening, &members).unwrap_err().contains("less than 48 hours"));
        verify_with(&evening, &members, true, true).unwrap();
        assert!(verify_with(&list(time(20, 31)), &members, true, true).unwrap_err().contains("less than 40 hours"));
        verify_with(&list(time(20, 30)), &members, true, true).unwrap();
    }
}
