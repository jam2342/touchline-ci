//! The cups' money, worked from planning/rules/cups.md: what a gate leaves each side, what
//! the ladders add up to, and that a forecast is out by exactly what nobody could know.

use super::*;
use crate::cups::{Gate, Prize};
use crate::finance::ledger::Journal;
use crate::v2::career::MatchEngine;
use crate::{CashScenario, Systems, Until, WorkerCount};

const COUNTRIES: [(&str, u64); 6] = [
    (league::ENGLAND, 101), (crate::GERMANY, 409), (crate::FRANCE, 501), (crate::SPAIN, 215), (crate::ITALY, 309),
    (crate::TURKEY, 609),
];

fn career(pack: &str, club: u64, seed: u64) -> World {
    let mut world = World::new_league(pack, seed, TeamId(club), MatchEngine::V2).unwrap();
    Systems { cups: true, contracts: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
    world.enable_finance().unwrap();
    world.open_books(&crate::world::finance::synthetic_pack(pack).unwrap()).unwrap();
    world
}

fn play_to(world: &mut World, end: NaiveDate, workers: WorkerCount) {
    while world.now().to_london().date() < end && !world.season_ended() {
        if let Some(view) = world.matchday_view().unwrap()
            && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
            && view.at_deadline
            && !view.sheet_submitted
        {
            world.submit_lineup(fixture.id, lineup).unwrap();
        }
        world.advance(Until::FullTime, workers).unwrap();
    }
}

/// A gate of £1,000 leaves £780 once 22% has staged the match. In England 45% of that, £351,
/// is the visitor's and a tenth, £78, the organiser's; France halves it, £390; in Turkey the
/// winner has 60%, £468, and the loser £312, whoever was at home.
#[test]
fn a_gate_of_a_thousand_pounds() {
    let left = 100_000 - 22_000;
    assert_eq!(Gate::Shared { visitor: 45, organiser: 10 }.shares(left, true), (35_100, 7_800));
    assert_eq!(Gate::Shared { visitor: 50, organiser: 0 }.shares(left, false), (39_000, 0));
    assert_eq!(Gate::Winner(60).shares(left, true), (46_800, 0));
    assert_eq!(Gate::Winner(60).shares(left, false), (31_200, 0));
    assert_eq!(Gate::Host.shares(left, true), (0, 0));
    // A finalist has the loser's prize whatever happens; a club in the first leg of a
    // semi-final only what it gets for being there.
    let prize = Prize { part: 160, won: 450, lost: 200 };
    assert_eq!([prize.sure(true, false), prize.sure(false, true), prize.sure(true, true)], [160, 200, 360]);
}

/// Pounds in a country's prizes for the rounds from the one a career opens in, in full euros
/// or pounds. Each line is clubs × what each gets (planning/rules/cups.md).
fn ladder(pack: &str, first_ties: i128) -> i128 {
    match pack {
        // Eleven ties of round three are still to play; winners only until the last four.
        "england" => 100 * (11 * 10_000 + 8 * 15_000 + 4 * 25_000 + 4 * 25_000 + 150_000),
        "germany" => 86 * (32 * 456_377 + 16 * 912_755 + 8 * 1_825_509 + 4 * 3_651_019 + 6_040_000 + 4_020_000),
        "france" => 86 * (2 * first_ties * 15_000 + 64 * 30_000 + 32 * 50_000 + 16 * 70_000 + 8 * 135_000
            + 4 * 280_000 + 1_500_000 + 950_000),
        "spain" => 86 * 2_200_000,
        "italy" => 86 * (16 * 400_000 + 8 * 800_000 + 4 * 1_600_000 + 6_500_000),
        _ => 0,
    }
}

/// One cup tie in the books: the host's gate, hospitality and staging, and what it gave the
/// visitor and the organiser, against what the visitor got.
#[derive(Debug, Default)]
struct TieBooks {
    gate: i128,
    hospitality: i128,
    staging: i128,
    given: i128,
    got: i128,
    organiser: i128,
}

fn event_of(journal: &Journal) -> Option<EventId> {
    let mut parts = journal.request.key.split('/');
    (parts.next() == Some("matchday")).then(|| parts.next()?.parse().ok().map(EventId))?
}

/// Every cup tie in the books, and each division's league gates and what the cup brought its
/// clubs, in pence, over the season that starts in `year`.
fn books_of(world: &World, year: i32) -> (BTreeMap<EventId, TieBooks>, BTreeMap<u8, (i128, i128)>) {
    let (mut ties, mut divisions) = (BTreeMap::<EventId, TieBooks>::new(), BTreeMap::<u8, (i128, i128)>::new());
    let tiers = world.cup_tiers(year);
    let (from, until) = (day(year, 7, 1), day(year + 1, 7, 1));
    for journal in world.books().unwrap().ledger().journals().iter().filter(|j| (from..until).contains(&j.request.effective)) {
        let Some(event) = event_of(journal) else { continue };
        let on = |account: u16| -> i128 {
            journal.request.lines.iter().filter(|l| l.account == account).map(|l| -i128::from(l.amount.pence())).sum()
        };
        let club = TeamId(journal.request.club.into());
        let gates = on(4200) + on(4220);
        let division = tiers.get(&club).copied().unwrap_or(u8::MAX);
        if Place::of(event).is_some() {
            let tie = ties.entry(event).or_default();
            match journal.request.key.split('/').nth(3) {
                None => (tie.gate, tie.hospitality) = (on(4200), on(4220)),
                Some("cost") => tie.staging = -on(5400),
                Some("share") if gates < 0 => tie.given = -gates,
                Some("share") => tie.got = gates,
                Some("organiser") => tie.organiser = -gates,
                _ => {}
            }
            divisions.entry(division).or_default().1 += gates;
        } else if league::division_of(event).is_some() {
            divisions.entry(division).or_default().0 += gates;
        }
    }
    (ties, divisions)
}

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// The EFL Cup's third round is drawn when a career opens and played by 17 September, the
/// fourth in the last week of October, the FA Cup's first in January. So up to 14 October the
/// opening forecast is exact for a club that signs nobody, gates, shares, journeys and all;
/// on the 15th the EFL pays the round's winners £10,000 each, the one thing about it that
/// nobody could know.
#[test]
fn a_forecast_is_out_by_the_prize_nobody_could_know() {
    // A renewal or a signing is the other thing it cannot know, and most clubs have one in six
    // weeks, so it takes several worlds.
    let (mut played, mut won) = (0, 0);
    for seed in 1..=5 {
        let mut world = career(league::ENGLAND, 102, seed);
        let clubs: Vec<u32> = world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32).collect();
        let forecasts: Vec<_> = clubs.iter().map(|&c| world.forecast(c, CashScenario::Base).unwrap()).collect();
        play_to(&mut world, day(2026, 10, 25), WorkerCount::ONE);
        let edition = world.cup_edition(2026).unwrap();
        let ties: Vec<(EventId, Fixture)> = edition.ties(2).map(|(_, event, fixture)| (event.id, fixture)).collect();
        assert_eq!(ties.len(), 11);
        let winners: BTreeSet<TeamId> = ties.iter().map(|tie| world.tie_winner(tie).unwrap()).collect();
        let players: BTreeSet<TeamId> = ties.iter().flat_map(|(_, f)| [f.home, f.away]).collect();
        let books = world.books().unwrap();
        // Every winner's £10,000 came on 15 October, and a loser is owed nothing.
        for (id, fixture) in &ties {
            for club in [fixture.home, fixture.away] {
                let prize = books.obligation_by_key(&format!("cup/{}/{}", id.0, club.0));
                assert_eq!(prize.map(|p| p.amount.pence()), winners.contains(&club).then_some(1_000_000));
                assert!(prize.is_none_or(|p| p.outstanding().is_zero() && p.settlements[0].date == day(2026, 10, 15)));
            }
        }
        for forecast in &forecasts {
            let club = TeamId(forecast.club.into());
            let won_it = i128::from(winners.contains(&club));
            for (until, surprise) in [(day(2026, 9, 20), 0), (day(2026, 10, 14), 0), (day(2026, 10, 24), 1_000_000 * won_it)] {
                let signed = world.matchday().unwrap().contracts.iter()
                    .map(|c| (c.team, c.signed.to_london().date())).any(|(team, on)| team == club && on > forecast.start && on <= until);
                // An owner who pays in on 1 October looks at the prize too, and pays that much less.
                let after = |date: NaiveDate| date > day(2026, 9, 9) && date <= until;
                let funded = books.funding(forecast.club).iter().any(|&(date, _)| after(date))
                    || forecast.owner_flows(&[]).iter().any(|flow| after(flow.date));
                if signed || funded {
                    continue;
                }
                let actual: i128 = books.ledger().journals_of(forecast.club).filter(|j| j.request.effective <= until)
                    .flat_map(|j| &j.request.lines).filter(|l| l.account == 1000).map(|l| i128::from(l.amount.pence())).sum();
                let predicted = forecast.path(&[]).into_iter().take_while(|(d, _)| *d <= until).last().unwrap().1;
                assert!((actual - predicted - surprise).abs() <= 200, "club {} by {until}: {predicted} for {actual}", club.0);
                played += usize::from(until < day(2026, 9, 30) && players.contains(&club));
                won += usize::from(surprise > 0);
            }
        }
    }
    assert!(played >= 5 && won >= 1, "{played} clubs with a tie to check, {won} paid a prize");
}

/// A season in every country: each tie's gate leaves the two clubs and the organiser what the
/// rules say, no penny lost between them, and the prizes add up to the published ladder. It
/// prints what the cup brought each division against its league gates (`Cup::in_pack`):
/// `PACK=germany SEASONS=3 SEED=1` measures it, from the second season on, whose cup is whole.
#[test]
#[ignore]
fn diag_cup_money() {
    let env = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
    let (seasons, seed) = (env("SEASONS").unwrap_or(1), env("SEED").unwrap_or(1));
    let workers = env("WORKERS").map_or(WorkerCount::ONE, |n| crate::world::WorkerCount(n as usize));
    let only = std::env::var("PACK").ok();
    // Three divisions in England only when asked for by name.
    let worlds = COUNTRIES.into_iter().filter(|(pack, _)| only.as_deref().is_none_or(|only| only == *pack))
        .chain(only.iter().filter(|only| *only == league::ENGLAND_THREE).map(|_| (league::ENGLAND_THREE, 101)));
    for (pack, club) in worlds {
        let mut world = career(pack, club, seed);
        let pack = pack.trim_end_matches("-3");
        for season in 0..seasons as i32 {
            let year = cups::OPENING + season;
            if season > 0 {
                world.advance(Until::FullTime, workers).unwrap();
            }
            play_to(&mut world, day(year + 1, 7, 1), workers);
            check_money(&world, pack, year);
        }
    }
}

/// A division's part of the league gate that its cup brings, in thousandths.
fn check_money(world: &World, pack: &str, year: i32) {
    let (ties, divisions) = books_of(world, year);
    let cup = world.national_cup().unwrap();
    assert!(!ties.is_empty());
    for (&event, tie) in &ties {
        let (place, round) = world.cup_round(event).unwrap();
        // Where the gate goes, by country: the visitor's part and the organiser's.
        let semi = usize::from(place.round) + 2 == cup.rounds.len();
        let two_legs = semi && matches!(pack, "spain" | "italy" | "turkey" | "england");
        assert_eq!(two_legs, round.legs.len() == 2, "{pack}");
        let fixture = world.calendar.iter().find(|e| e.id == event).and_then(|e| match e.kind {
            EventKind::Fixture(f) => Some(f),
            _ => None,
        }).unwrap();
        let away_won = world.tie_winner(&(event, fixture)) == Some(fixture.away);
        let (visitor, organiser) = match pack {
            "england" | "germany" => (45, 10),
            "france" => (50, 0),
            "italy" if !semi => (45, 10),
            "turkey" if !semi => (if away_won { 60 } else { 40 }, 0),
            _ => (0, 0),
        };
        assert_eq!(tie.staging, (tie.gate + tie.hospitality) * 22 / 100, "{pack} {event:?}");
        let left = tie.gate - tie.gate * 22 / 100;
        assert_eq!((tie.given, tie.got, tie.organiser), (left * visitor / 100, left * visitor / 100, left * organiser / 100),
            "{pack} {event:?} {tie:?}");
        assert!(!round.neutral && tie.gate > 0, "{pack} {event:?}");
    }
    let of_cup = |key: &str| {
        let mut parts = key.split('/');
        parts.next() == Some("cup") && parts.next().and_then(|id| id.parse().ok()).is_some_and(|id| {
            Place::of(EventId(id)).is_some() && world.cup_edition(year).unwrap().events.iter().any(|e| e.id == EventId(id))
        })
    };
    let paid: i128 = world.books().unwrap().obligations().iter().filter(|o| of_cup(&o.key)).map(|o| i128::from(o.amount.pence())).sum();
    let first = world.cup_edition(year).unwrap().ties(0).count() as i128;
    if year == cups::OPENING {
        assert_eq!(paid, ladder(pack, first), "{pack}");
    }
    let parts: Vec<String> = divisions.iter().filter(|(d, _)| **d < u8::MAX).map(|(&d, &(league, cup))| {
        let whole = league * 1_000 / world.league_part(Some(d)).max(1);
        format!("division {d}: league £{:.1}m, cup £{:.2}m, {:.0} thousandths", whole as f64 / 1e8, cup as f64 / 1e8,
            1e3 * cup as f64 / whole as f64)
    }).collect();
    println!("{pack} {year}: prizes £{:.2}m; {}", paid as f64 / 1e8, parts.join("; "));
}
