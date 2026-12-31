//! When everything is played: the dates of any season and the kick-offs of a night.
//!
//! 2026/27 and 2027/28 are in calendar.json, except the Europa League's 2027/28, which nobody
//! has printed: it follows the Conference League's Thursdays and 2026/27's own shape (D).
//! Later seasons are one of the two moved by whole weeks, so that the first Tuesday is the one
//! from 5 to 11 September, as it was in both (*prior*): 2027/28 before a summer with a World
//! Cup or a European Championship, and 2026/27, which ends a week later, before one without.
//! A night that then falls in a national teams' break is played a week later, and a round of
//! 16 a week earlier, with its draw and the play-offs before it, so that nobody is drawn to play
//! that same week.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use chrono::{Datelike, Duration, NaiveDate, NaiveTime};

use super::draw::Dice;
use super::{Association, Competition, OPENING, Round};
use crate::rng::Stream;
use crate::{SimInstant, TeamId};

/// The draws of a season, each a day. The round of 16's draw also gives the bracket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Draws {
    /// Q1, Q2, Q3 and the play-offs, for every competition.
    pub qualifying: [NaiveDate; 4],
    /// By competition.
    pub league: [NaiveDate; 3],
    pub play_offs: [NaiveDate; 3],
    pub sixteen: NaiveDate,
}

/// One season's dates.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Calendar {
    pub year: i32,
    /// The days of each leg or matchday; the final has one leg of one day.
    rounds: BTreeMap<(Competition, Round), Vec<Vec<NaiveDate>>>,
    pub draws: Draws,
    pub super_cup: NaiveDate,
    /// National teams' breaks, first and last day.
    pub windows: Vec<[NaiveDate; 2]>,
}

impl Calendar {
    /// The days a leg (0 or 1) or a matchday (from 0) is spread over.
    pub fn days(&self, competition: Competition, round: Round, leg: usize) -> &[NaiveDate] {
        &self.rounds[&(competition, round)][leg]
    }

    /// Every day of UEFA's in the season, in order.
    pub fn all_days(&self) -> Vec<(NaiveDate, Competition, Round)> {
        let mut days: Vec<_> =
            self.rounds.iter().flat_map(|(&(c, r), legs)| legs.iter().flatten().map(move |&d| (d, c, r))).collect();
        days.sort();
        days
    }

    fn moved(&self, year: i32, by: Duration) -> Self {
        let on = |d: NaiveDate| d + by;
        let breaks = crate::calendar::template(year).windows.map(|(start, end)| [start, end]);
        let mut season = Self {
            year,
            rounds: self
                .rounds
                .iter()
                .map(|(&k, legs)| (k, legs.iter().map(|l| l.iter().map(|&d| on(d)).collect()).collect()))
                .collect(),
            draws: Draws {
                qualifying: self.draws.qualifying.map(on),
                league: self.draws.league.map(on),
                play_offs: self.draws.play_offs.map(on),
                sixteen: on(self.draws.sixteen),
            },
            super_cup: on(self.super_cup),
            windows: breaks.to_vec(),
        };
        let in_a_break = |leg: &[NaiveDate]| leg.iter().any(|day| breaks.iter().any(|b| (b[0]..=b[1]).contains(day)));
        let shift = |leg: &mut Vec<NaiveDate>, weeks: i64| leg.iter_mut().for_each(|day| *day += Duration::weeks(weeks));
        let clear = |round: Round| Competition::ALL.iter().all(|&c| !season.rounds[&(c, round)].iter().any(|leg| in_a_break(leg)));
        let early = !clear(Round::Sixteen);
        if early {
            season.draws.sixteen -= Duration::weeks(1);
        }
        for (&(_, round), legs) in &mut season.rounds {
            if matches!(round, Round::KnockoutPlayOff | Round::Sixteen) && early {
                legs.iter_mut().for_each(|leg| shift(leg, -1));
            }
            legs.iter_mut().filter(|leg| in_a_break(leg)).for_each(|leg| shift(leg, 1));
        }
        season
    }
}

/// The Tuesday of 5 to 11 September.
fn first_tuesday(year: i32) -> NaiveDate {
    let fifth = NaiveDate::from_ymd_opt(year, 9, 5).expect("a date");
    fifth + Duration::days((9 - i64::from(fifth.weekday().number_from_monday())) % 7)
}

/// The dates of the season that begins in `year`, from 2026 on.
pub fn calendar(year: i32) -> Calendar {
    let [first, second] = printed();
    match year {
        ..=OPENING => first.clone(),
        2027 => second.clone(),
        _ => {
            let like = if year % 2 == 0 { first } else { second };
            like.moved(year, first_tuesday(year) - first_tuesday(like.year))
        }
    }
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap_or_else(|_| panic!("{text} is a date"))
}

fn printed() -> &'static [Calendar; 2] {
    static PRINTED: OnceLock<[Calendar; 2]> = OnceLock::new();
    PRINTED.get_or_init(|| {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../../../../data/uefa/calendar.json")).expect("calendar.json is valid");
        let rounds = |season: &str, competitions: &[Competition]| {
            let mut rounds = BTreeMap::new();
            for &c in competitions {
                for (key, value) in file[season][c.key()].as_object().expect("a competition's rounds") {
                    let Some(round) = Round::from_key(key) else { continue };
                    let legs = if round == Round::Final {
                        vec![vec![day(value["date"].as_str().expect("the final's date"))]]
                    } else {
                        value.as_array().expect("legs").iter()
                            .map(|leg| leg.as_array().expect("days").iter().map(|d| day(d.as_str().expect("a day"))).collect())
                            .collect()
                    };
                    rounds.insert((c, round), legs);
                }
            }
            rounds
        };
        let season = &file["2026/27"];
        let of = |key: &str| day(season["draws"][key].as_str().expect("a draw's day"));
        let first = Calendar {
            year: OPENING,
            rounds: rounds("2026/27", &Competition::ALL),
            draws: Draws {
                qualifying: ["Q1", "Q2", "Q3", "PO"].map(of),
                league: [of("ucl_league_phase"), of("uel_uecl_league_phase"), of("uel_uecl_league_phase")],
                play_offs: [of("ucl_uel_KPO"), of("ucl_uel_KPO"), of("uecl_KPO")],
                sixteen: of("R16_to_final"),
            },
            super_cup: day(season["super_cup"].as_str().expect("a day")),
            windows: season["national_team_windows"].as_array().expect("windows").iter()
                .map(|w| [0, 1].map(|i| day(w[i].as_str().expect("a day")))).collect(),
        };
        // 52 weeks on, then what is printed for the year in its place.
        let mut second = first.moved(OPENING + 1, Duration::weeks(52));
        second.rounds.extend(rounds("2027/28", &[Competition::Champions, Competition::Conference]));
        // The Europa League in 2027/28 (D). From October to December it plays on the
        // Conference League's Thursdays, as in 2026/27; everything else moves with the year,
        // and that already agrees with the Conference League's.
        let thursdays: Vec<Vec<NaiveDate>> = second.rounds[&(Competition::Conference, Round::League)][..5].to_vec();
        let league = second.rounds.get_mut(&(Competition::Europa, Round::League)).expect("moved");
        league.splice(1..6, thursdays);
        // Its final keeps the week between it and the Conference League's.
        let last = second.rounds[&(Competition::Conference, Round::Final)][0][0] - Duration::weeks(1);
        second.rounds.insert((Competition::Europa, Round::Final), vec![vec![last]]);
        [first, second]
    })
}

/// A kick-off by Central European time. London is an hour behind all year round.
pub(super) fn at(day: NaiveDate, (hour, minute): (u32, u32)) -> SimInstant {
    let time = NaiveTime::from_hms_opt(hour - 1, minute, 0).expect("a time of day");
    SimInstant::from_london(day.and_time(time)).single().expect("no clock changes in the evening")
}

const EARLY: (u32, u32) = (18, 45);
const LATE: (u32, u32) = (21, 0);
/// *Prior*: qualifying has no one time.
const SUMMER: (u32, u32) = (20, 0);

/// Clubs that share a town or a ground, by their names in data/uefa/ (*prior*, from the
/// clubs' addresses): they are not at home on the same night if it can be helped.
const TOWNS: [&[&str]; 22] = [
    &["Arsenal", "Chelsea", "Tottenham Hotspur", "West Ham United", "Crystal Palace", "Fulham", "Brentford"],
    &["Manchester City", "Manchester United"],
    &["Liverpool", "Everton"],
    &["Real Madrid", "Atlético Madrid", "Rayo Vallecano", "Getafe"],
    &["Barcelona", "Espanyol"],
    &["Sevilla", "Real Betis"],
    &["Milan", "Inter Milan", "Monza"],
    &["Roma", "Lazio"],
    &["Juventus", "Torino"],
    &["Paris Saint-Germain", "Paris FC"],
    &["Beşiktaş", "Fenerbahçe", "Galatasaray", "İstanbul Başakşehir", "Kasımpaşa", "Eyüpspor"],
    &["Benfica", "Sporting CP"],
    &["Celtic", "Rangers"],
    &["Hibernian", "Heart of Midlothian"],
    &["Slavia Prague", "Sparta Prague"],
    &["Red Star Belgrade", "Partizan"],
    &["AEK Athens", "Olympiacos", "Panathinaikos"],
    &["Austria Wien", "Rapid Wien"],
    &["Club Brugge", "Cercle Brugge"],
    &["Anderlecht", "Union Saint-Gilloise"],
    &["CSKA Sofia", "Levski Sofia", "CSKA 1948"],
    &["AIK", "Djurgårdens IF", "Hammarby IF"],
];

/// A number for the club's town if another of its clubs may play in Europe too.
pub(super) fn town(id: TeamId) -> Option<usize> {
    static BY_CLUB: OnceLock<BTreeMap<TeamId, usize>> = OnceLock::new();
    BY_CLUB
        .get_or_init(|| {
            super::associations()
                .flat_map(super::clubs_of)
                .filter_map(|c| Some((c.id, TOWNS.iter().position(|t| t.contains(&c.name.as_str()))?)))
                .collect()
        })
        .get(&id)
        .copied()
}

/// Gives every match of one matchday its kick-off. The matches are split evenly over the
/// nights, clubs of one town at home and clubs of one association kept apart as far as it goes.
/// In the Champions League two matches a night start at 18:45, on a Thursday half of them, and
/// on the last matchday none. `opener` is the Champions League's holder, who from 2027/28
/// hosts the first match alone.
pub(super) fn matchday(
    calendar: &Calendar, competition: Competition, number: usize, matches: &[(TeamId, TeamId)],
    country: &dyn Fn(TeamId) -> Association, opener: Option<TeamId>, stream: Stream,
) -> Vec<SimInstant> {
    let days = calendar.days(competition, Round::League, number);
    let last = number + 1 == competition.matchdays();
    let alone = opener.and_then(|o| matches.iter().position(|m| m.0 == o));
    let mut dice = Dice::new(stream);
    // Clubs with a neighbour at home on this matchday choose their night first.
    let mut order: Vec<usize> = (0..matches.len()).filter(|&m| Some(m) != alone).collect();
    dice.shuffle(&mut order);
    let shared = |m: usize| {
        let own = town(matches[m].0);
        own.is_some() && matches.iter().filter(|o| town(o.0) == own).count() > 1
    };
    order.sort_by_key(|&m| !shared(m));
    let nights: Vec<usize> = if alone.is_some() { (1..days.len()).collect() } else { (0..days.len()).collect() };
    let mut on: Vec<Vec<usize>> = vec![Vec::new(); days.len()];
    let mut time = vec![at(days[0], LATE); matches.len()];
    for (n, &m) in order.iter().enumerate() {
        let room = |d: usize| {
            let place = nights.iter().position(|&x| x == d).expect("a night of this matchday");
            // 17 over two nights are 9 and 8.
            (order.len() + nights.len() - 1 - place) / nights.len()
        };
        let cost = |d: usize| {
            let same_town = on[d].iter().filter(|&&o| town(matches[o].0).is_some() && town(matches[o].0) == town(matches[m].0)).count();
            let of = |x: usize| [country(matches[x].0), country(matches[x].1)];
            let same_country = on[d].iter().flat_map(|&o| of(o)).filter(|a| of(m).contains(a)).count();
            (same_town, same_country, on[d].len())
        };
        let night = nights.iter().copied().filter(|&d| on[d].len() < room(d)).min_by_key(|&d| cost(d));
        let night = night.unwrap_or_else(|| panic!("the nights have room for match {n}"));
        on[night].push(m);
    }
    for (d, night) in on.iter_mut().enumerate() {
        dice.shuffle(night);
        // Neighbours on one night start at different times.
        night.sort_by_key(|&m| !shared(m));
        let early = match competition {
            _ if last => 0,
            Competition::Champions => 2.min(night.len() / 2),
            _ => night.len() / 2,
        };
        for (i, &m) in night.iter().enumerate() {
            time[m] = at(days[d], if i % 2 == 0 && i / 2 < early { EARLY } else { LATE });
        }
    }
    time
}

/// The kick-off of leg `leg` of tie `slot` among `ties` in a round. A tie on one of the
/// Champions League's two nights has its second leg on the other (23.01).
pub(super) fn tie(calendar: &Calendar, competition: Competition, round: Round, slot: usize, ties: usize, leg: usize) -> SimInstant {
    let days = calendar.days(competition, round, leg);
    let night = (slot * days.len() / ties.max(1) + leg) % days.len();
    let within = slot % ties.div_ceil(days.len()).max(1);
    let time = match (competition, round) {
        (_, r) if r.is_qualifying() => SUMMER,
        // *Prior*: one early match a night in the Champions League, half of a Thursday's, the
        // other half when the second legs come.
        (Competition::Champions, Round::KnockoutPlayOff | Round::Sixteen) if within == leg => EARLY,
        (Competition::Champions, _) | (_, Round::Semi | Round::Final) => LATE,
        _ if (slot + leg) % 2 == 0 => EARLY,
        _ => LATE,
    };
    at(days[night], time)
}

/// Whether every club named in `TOWNS` is one of ours.
#[cfg(test)]
fn unknown_towns() -> Vec<&'static str> {
    let names: Vec<&str> = super::associations().flat_map(super::clubs_of).map(|c| c.name.as_str()).collect();
    TOWNS.iter().copied().flatten().copied().filter(|n| !names.contains(n)).collect()
}

#[cfg(test)]
mod tests {
    use chrono::Weekday;

    use super::super::club;
    use super::super::data::league_fixtures;
    use super::*;
    use crate::rng::WorldRng;

    /// From 2026 to 2090: rounds follow one another, the Champions League plays from Tuesday
    /// to Thursday and the others on a Thursday (the Europa League's first matchday on a
    /// Wednesday too), finals apart, nothing falls in a national teams' break, and the season
    /// opens on the Tuesday of 5 to 11 September.
    #[test]
    fn every_season_has_its_dates_in_order() {
        for year in 2026..=2090 {
            let calendar = calendar(year);
            assert_eq!(calendar.year, year);
            for c in Competition::ALL {
                let mut last = calendar.draws.qualifying[0];
                for round in Round::QUALIFYING.into_iter().chain([Round::League]).chain(Round::KNOCKOUTS) {
                    let legs = &calendar.rounds[&(c, round)];
                    assert_eq!(legs.len(), match round { Round::League => c.matchdays(), Round::Final => 1, _ => 2 });
                    for (n, leg) in legs.iter().enumerate() {
                        for (i, &day) in leg.iter().enumerate() {
                            assert!(day > last || (i > 0 && day == last + Duration::days(1)), "{year} {c:?} {round:?} {n}");
                            last = day;
                            assert!(!calendar.windows.iter().any(|w| (w[0]..=w[1]).contains(&day)), "{day} {c:?}");
                            let allowed: &[Weekday] = match (c, round) {
                                (Competition::Champions, Round::Final) => &[Weekday::Sat],
                                (_, Round::Final) => &[Weekday::Wed],
                                (Competition::Champions, Round::League) if n == 0 => &[Weekday::Tue, Weekday::Wed, Weekday::Thu],
                                (Competition::Champions, _) => &[Weekday::Tue, Weekday::Wed],
                                (Competition::Europa, Round::League) if n == 0 => &[Weekday::Wed, Weekday::Thu],
                                _ => &[Weekday::Thu],
                            };
                            assert!(allowed.contains(&day.weekday()), "{day} {c:?} {round:?}");
                        }
                    }
                }
            }
            // The Champions League's final is after the leagues' last day, on its Saturday or
            // the next one (30 May and 5 June 2027, 21 and 27 May 2028), and no night is in a
            // break the leagues keep.
            let ours = crate::calendar::template(year);
            let gap = (calendar.days(Competition::Champions, Round::Final, 0)[0] - ours.final_day).num_days();
            assert!([6, 13].contains(&gap), "{year}: {gap} days");
            assert!(calendar.all_days().iter().all(|&(day, ..)| !ours.windows.iter().any(|&(a, b)| a <= day && day <= b)), "{year}");
            let first = calendar.days(Competition::Champions, Round::League, 0)[0];
            assert!(first.weekday() == Weekday::Tue && (5..=11).contains(&first.day()) && first.month() == 9);
            // Each draw after the round it needs and before the one it makes.
            for (i, c) in Competition::ALL.into_iter().enumerate() {
                let end = |r: Round| *calendar.rounds[&(c, r)].last().unwrap().last().unwrap();
                let start = |r: Round| calendar.rounds[&(c, r)][0][0];
                let q = calendar.draws.qualifying;
                assert!(q[2] > end(Round::Q1) && q[2] < start(Round::Q3) && q[3] > end(Round::Q2) && q[3] < start(Round::PlayOff));
                assert!(calendar.draws.league[i] > end(Round::PlayOff) && calendar.draws.league[i] < start(Round::League));
                assert!(calendar.draws.play_offs[i] > end(Round::League) && calendar.draws.play_offs[i] < start(Round::KnockoutPlayOff));
                assert!(calendar.draws.sixteen > end(Round::KnockoutPlayOff) && calendar.draws.sixteen < start(Round::Sixteen));
                // Whoever is drawn, or goes through, has a week or more before he plays: a league
                // match in the way needs five days' notice.
                assert!(start(Round::League) - calendar.draws.league[i] >= Duration::weeks(1), "{year} {c:?}");
                assert!(start(Round::KnockoutPlayOff) - calendar.draws.play_offs[i] >= Duration::weeks(1), "{year} {c:?}");
                assert!(start(Round::Sixteen) - calendar.draws.sixteen >= Duration::weeks(1), "{year} {c:?}");
                for two in Round::KNOCKOUTS[1..].windows(2) {
                    assert!(start(two[1]) - end(two[0]) >= Duration::weeks(1), "{year} {c:?} {two:?}");
                }
            }
        }
    }

    /// 21:00 in Paris is 20:00 in London in September, in January and on 31 March.
    #[test]
    fn kick_offs_are_an_hour_earlier_in_london() {
        for (day, zone) in [("2026-09-08", "+01:00"), ("2027-01-27", "+00:00"), ("2027-03-31", "+01:00")] {
            assert_eq!(at(super::day(day), LATE).to_string(), format!("{day}T20:00:00{zone}"));
        }
    }

    /// The nights of a matchday: 9 and 9, or 6, 6 and 6, two early ones each in the Champions
    /// League, half on Thursdays, none on the last. No two neighbours at home on one night in
    /// the Champions League, and the holder alone on the first Tuesday from 2027/28.
    #[test]
    fn matchdays_fill_their_nights() {
        let calendar = calendar(2027);
        assert!(unknown_towns().is_empty(), "{:?}", unknown_towns());
        for c in Competition::ALL {
            for n in 1..=c.matchdays() {
                let matches: Vec<_> = league_fixtures(c).iter().filter(|m| usize::from(m.matchday) == n).map(|m| (m.home, m.away)).collect();
                let opener = (c == Competition::Champions && n == 1).then(|| matches[3].0);
                let times = matchday(&calendar, c, n - 1, &matches, &|t| club(t).unwrap().association, opener, WorldRng::new(9).stream(1, 2, n as u64, 3));
                let mut nights: BTreeMap<NaiveDate, Vec<usize>> = BTreeMap::new();
                for (m, t) in times.iter().enumerate() {
                    nights.entry(t.date()).or_default().push(m);
                }
                let days = calendar.days(c, Round::League, n - 1);
                assert_eq!(nights.keys().copied().collect::<Vec<_>>(), days);
                let sizes: Vec<usize> = nights.values().map(Vec::len).collect();
                assert_eq!(sizes, match (days.len(), opener) { (3, Some(_)) => vec![1, 9, 8], (2, _) => vec![9, 9], _ => vec![18] });
                for (day, night) in &nights {
                    let early = night.iter().filter(|&&m| times[m] == at(*day, EARLY)).count();
                    let want = if n == c.matchdays() || night.len() == 1 { 0 } else if c == Competition::Champions { 2 } else { night.len() / 2 };
                    assert_eq!(early, want, "{c:?} {n} {day}");
                    for &m in night {
                        let same = night.iter().filter(|&&o| town(matches[o].0).is_some() && town(matches[o].0) == town(matches[m].0)).count();
                        assert!(same <= 1 || c != Competition::Champions || days.len() == 1);
                    }
                }
                if let Some(o) = opener {
                    assert_eq!(matches[nights[&days[0]][0]].0, o);
                }
            }
        }
    }

    /// Two-legged ties: four a night, each on the other night for its second leg.
    #[test]
    fn ties_change_nights() {
        let calendar = calendar(2028);
        for (round, ties) in [(Round::KnockoutPlayOff, 8), (Round::Sixteen, 8), (Round::Quarter, 4), (Round::Semi, 2)] {
            let on = |slot, leg| tie(&calendar, Competition::Champions, round, slot, ties, leg);
            for leg in 0..2 {
                let first = (0..ties).filter(|&s| on(s, leg).date().weekday() == Weekday::Tue).count();
                assert_eq!(first, ties / 2);
            }
            for slot in 0..ties {
                let gap = on(slot, 1).date() - on(slot, 0).date();
                assert!((gap - Duration::days(7)).abs() == Duration::days(1));
            }
        }
        let on = |slot, leg| tie(&calendar, Competition::Europa, Round::Quarter, slot, 4, leg);
        assert_eq!((0..4).filter(|&s| on(s, 0) == at(on(s, 0).date(), EARLY)).count(), 2);
        assert!((0..4).all(|s| on(s, 1).seconds() - on(s, 0).seconds() != 7 * 86_400));
    }
}
