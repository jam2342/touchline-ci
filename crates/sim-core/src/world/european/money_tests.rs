use super::*;
use crate::v2::career::MatchEngine;
use crate::world::finance::synthetic_pack;
use crate::{Systems, Until, WorkerCount};

const PACKS: [(&str, u64); 7] = [
    (league::ENGLAND, 101), (league::ENGLAND_THREE, 101), (crate::GERMANY, 409), (crate::FRANCE, 501),
    (crate::SPAIN, 215), (crate::ITALY, 309), (crate::TURKEY, 609),
];
const UEFA_ACCOUNT: u16 = 4130;

/// A career with Europe and every club's books, whose boards ask before they spend.
fn career(pack: &str, club: u64, seed: u64) -> World {
    let mut world = World::new_league(pack, seed, TeamId(club), MatchEngine::V2).unwrap();
    Systems { cups: true, europe: true, contracts: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }
        .enable(&mut world).unwrap();
    world.enable_finance().unwrap();
    world.open_books(&synthetic_pack(pack).unwrap()).unwrap();
    world.enable_spending().unwrap();
    world
}

/// The estimate comes out of the pack and nothing else does: with a mean club's money and
/// nights in Europe put back, a club's gate is the whole one it came with to the penny's
/// rounding, its league money is less by its lump, and its balance sheet balances.
#[test]
fn the_opening_packs_lose_their_stand_in_for_europe() {
    for (pack, club) in PACKS {
        let mut world = World::new_league(pack, 3, TeamId(club), MatchEngine::V2).unwrap();
        Systems { cups: true, europe: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        let before = synthetic_pack(pack).unwrap();
        let after = world.without_europe(&before).unwrap();
        after.check().unwrap();
        let country = lumps(league::league_of(&world.matchday().unwrap().clubs).unwrap());
        assert_eq!(country.is_none(), pack.starts_with("england"));
        let Some(country) = country else {
            assert_eq!(before.clubs[0].run_rates, after.clubs[0].run_rates);
            continue;
        };
        let leagues = world.leagues_at(world.now()).unwrap();
        assert!(leagues.by_club.len() >= 4, "{pack}: {:?}", leagues.by_club);
        let index = CashIndex::new(&world);
        let rate = |club: &crate::finance::pack::ClubOpening, account: u16| {
            club.run_rates.iter().find(|f| f.account == account).map_or(0, |f| f.amount.pence())
        };
        for (was, now) in before.clubs.iter().zip(&after.clubs) {
            let lump = country.clubs.get(&was.club).map_or(0, |p| p.pence());
            assert_eq!(rate(was, 4100) - rate(now, 4100), lump, "{pack} {}", was.club);
            for account in MATCHDAY {
                let (was_rate, now_rate) = (i128::from(rate(was, account)), i128::from(rate(now, account)));
                match leagues.by_club.get(&was.club) {
                    None => assert_eq!(was_rate, now_rate),
                    Some(&c) => {
                        // By hand: a German club in the Champions League has 17 matches at home
                        // and 4 + 44/36 nights; what 17 earn, 17 + 5.222 would earn in all.
                        let homes = index.games(2026, was.club).0;
                        let nights = 4_f64 - if c == Competition::Conference { 1.0 } else { 0.0 } + 44.0 / 36.0;
                        let whole = now_rate as f64 * (homes as f64 + nights) / homes as f64;
                        assert!((whole - was_rate as f64).abs() < was_rate as f64 * 1e-3 + 2.0, "{pack}: {whole} {was_rate}");
                    }
                }
            }
            assert!(now.balances.iter().find(|f| f.account == 1000).unwrap().amount.pence() > 0, "{pack} {}: cash", was.club);
            assert_eq!(now.totals.assets.pence(), now.totals.liabilities.pence() + now.totals.equity.pence());
        }
    }
}

/// What our clubs' books say UEFA paid for a season is what UEFA says it paid them.
fn check_paid(world: &World, year: i32) {
    let books = world.books().unwrap();
    let (continent, edition) = (world.continent(year).unwrap(), world.europe_at(year, world.now()).unwrap());
    assert!(edition.is_over());
    let mut said: BTreeMap<u32, i128> = BTreeMap::new();
    let mut open: BTreeMap<u32, i128> = BTreeMap::new();
    let opened = books.ledger().opened(books.ledger().clubs().next().unwrap().0).unwrap();
    for p in uefa::payments(&continent, &edition).into_iter().filter(|p| edition.entered.get(&p.club) == Some(&edition.own)) {
        let club = p.club.0 as u32;
        if books.schedule_at(club, opened).is_some() && p.on >= opened {
            *said.entry(club).or_default() += pence(p.cents);
            if p.on > world.today() {
                *open.entry(club).or_default() += pence(p.cents);
            }
        }
    }
    let mut raised: BTreeMap<u32, i128> = BTreeMap::new();
    for (club, _) in books.ledger().clubs() {
        for o in books.obligations_of(club).filter(|o| o.key.starts_with(&format!("uefa/{club}/{year}/"))) {
            *raised.entry(club).or_default() += i128::from(o.amount.pence());
            assert_eq!(o.side, Side::Receivable);
        }
    }
    assert!(!said.is_empty());
    assert_eq!(said, raised, "{year}");
    let total: i128 = said.values().sum();
    println!("  {year}: UEFA paid {} clubs £{:.1}m, £{:.1}m still to come", said.len(), total as f64 / 1e8, open.values().sum::<i128>() as f64 / 1e8);
}

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// Play on with the staff's sheets until the clock passes noon of `end`.
pub(in crate::world::european) fn play_until(world: &mut World, end: NaiveDate, until: Until, workers: WorkerCount) {
    let end = crate::calendar::instant(end.and_hms_opt(12, 0, 0).unwrap());
    while world.now() < end {
        if let Some(view) = world.matchday_view().unwrap()
            && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
            && view.at_deadline
            && !view.sheet_submitted
        {
            world.submit_lineup(fixture.id, lineup).unwrap();
        }
        world.advance(until, workers).unwrap();
    }
}

/// The books read a day and never the clock: in the middle of a long advance it still shows
/// the last stop, perhaps months back, and a career played in shorter steps has a later one.
/// `days` are over, and `at` is now or was lately.
fn check_clock(world: &mut World, days: &[NaiveDate], at: SimInstant) {
    let now = world.now;
    let read = |world: &mut World, clock: SimInstant| -> Vec<(u32, Worth, Vec<Worth>)> {
        (world.now, world.europe) = (clock, Default::default());
        let (index, books) = (CashIndex::new(world), world.books().unwrap());
        let clubs: Vec<u32> = world.europe_at(i32::from(season_of(at)), at).unwrap().entered.keys()
            .filter(|club| world.matchday().unwrap().clubs.contains_key(club)).map(|club| club.0 as u32).collect();
        clubs.into_iter().map(|club| {
            let opened = books.ledger().opened(club).unwrap();
            let unbooked = days.iter().map(|&day| {
                let season = i32::from(season_of(crate::calendar::instant(day.and_hms_opt(12, 0, 0).unwrap())));
                let year = (self::day(season, 7, 1), self::day(season + 1, 6, 30));
                world.europe_unbooked(club, year, day, opened, &index).unwrap()
            }).collect();
            let schedule = books.schedule_at(club, at.to_london().date()).unwrap();
            (club, world.usual_year(club, schedule, at), unbooked)
        }).collect()
    };
    let told = read(world, now);
    assert!(told.len() >= 4 && told.iter().any(|(_, usual, _)| *usual != Worth::default()));
    let then = SimInstant::from_seconds(at.seconds() - 50 * 86_400);
    assert_eq!(read(world, then), told);
    (world.now, world.europe) = (now, Default::default());
}

/// The opening's forecast has UEFA's money and every night in it, on its day: to the end of
/// October, when the starting money has been paid and three rounds played, it is what the
/// books' cash says Europe brought each club and cost it.
#[test]
fn the_forecast_has_europe_to_the_penny() {
    let end = day(2026, 10, 31);
    for (pack, club) in [(crate::GERMANY, 409), (crate::TURKEY, 609)] {
        let mut world = career(pack, club, 5);
        let leagues = world.leagues_at(world.now()).unwrap();
        let foreseen: BTreeMap<u32, BTreeMap<NaiveDate, i128>> = leagues.by_club.keys().map(|&c| {
            let mut days = BTreeMap::new();
            let forecast = world.forecast(c, crate::world::CashScenario::Base).unwrap();
            for flow in forecast.flows.iter().filter(|f| f.date <= end) {
                if flow.what == "European night" || flow.what.starts_with("UEFA qualifying") || Competition::ALL.iter().any(|c| flow.what.starts_with(&format!("{}: ", c.name()))) {
                    assert_eq!(flow.basis, Basis::Contracted, "{flow:?}");
                    *days.entry(flow.date).or_default() += flow.amount;
                }
            }
            (c, days)
        }).collect();
        play_until(&mut world, day(2026, 11, 1), Until::FullTime, WorkerCount::ONE);
        // Through the first two weeks of nights, and the days about them.
        let days: Vec<NaiveDate> = day(2026, 9, 5).iter_days().take(28).collect();
        let now = world.now;
        check_clock(&mut world, &days, now);
        let books = world.books().unwrap();
        for (club, foreseen) in foreseen {
            let mut held: BTreeMap<NaiveDate, i128> = BTreeMap::new();
            for journal in books.ledger().journals_of(club).filter(|j| j.request.effective <= end) {
                if journal.request.memo.contains("European night") || journal.request.key.contains("uefa/") {
                    let cash: i128 = journal.request.lines.iter().filter(|l| l.account == 1000).map(|l| i128::from(l.amount.pence())).sum();
                    if cash != 0 {
                        *held.entry(journal.request.effective).or_default() += cash;
                    }
                }
            }
            println!("  {club}: {} days, {:.1}m", held.len(), held.values().sum::<i128>() as f64 / 1e8);
            assert!(held.len() >= 3, "{held:?}");
            let same = held.len() == foreseen.len() && held.iter().zip(&foreseen).all(|(a, b)| a.0 == b.0 && (a.1 - b.1).abs() <= 2);
            assert!(same, "club {club}: forecast {foreseen:?}, books {held:?}");
        }
    }
}

/// A board's guess at a season's money is told and expected money together, and once the
/// season is over it is what was told. By the summer it has the club's own past to go by.
fn check_income(world: &World, year: i32) {
    let index = CashIndex::new(world);
    let books = world.books().unwrap();
    let at = world.now();
    let end = crate::calendar::instant(day(year + 1, 6, 30).and_hms_opt(12, 0, 0).unwrap());
    let purses = world.purses(year, end).unwrap();
    for (&club, dues) in &purses.dues {
        assert!(dues.iter().all(|due| due.sure), "{club}: something still open in June");
        let Some(schedule) = books.schedule_at(club, day(year + 1, 6, 30)) else { continue };
        let homes = index.nights(year as u16, club).iter().filter(|n| n.1).count() as i128;
        let gate = night(schedule, index.games(year as u16, club).0).iter().sum::<i128>() * homes;
        let told: i128 = dues.iter().map(Due::pence).sum();
        assert_eq!(world.europe_income(club, schedule, end, &index), told + gate, "club {club}");
    }
    // The last three seasons, or as many as there are.
    let seasons = (year + 1 - europe::OPENING + 1).min(3);
    for club in world.matchday().unwrap().clubs.keys().map(|t| t.0 as u32) {
        let (seen, of) = world.lately(club, at).unwrap();
        assert_eq!(of, i128::from(seasons));
        assert!(seen.len() as i32 <= seasons);
    }
}

fn two_seasons(pack: &str, club: u64) {
    let workers: WorkerCount = std::env::var("WORKERS").ok().and_then(|n| n.parse().ok()).unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get())).to_string().parse().unwrap();
    let mut world = career(pack, club, 5);
    for year in 2026..2028 {
        play_until(&mut world, day(year + 1, 7, 9), Until::FullTime, workers);
        check_paid(&world, year);
        check_income(&world, year);
        world.check().unwrap();
        // The day the season turned, asked for in the middle of an advance from before it.
        let days = [day(year + 1, 3, 1), day(year + 1, 5, 6), day(year + 1, 6, 30)];
        check_clock(&mut world, &days, crate::world::london_time(year + 1, 7, 1, 0));
        let (books, index) = (world.books().unwrap(), CashIndex::new(&world));
        let edition = world.europe_at(year, world.now()).unwrap();
        for (club, _) in books.ledger().clubs() {
            assert!(books.reconcile(club).is_empty(), "club {club}");
            // Nobody has UEFA's money who was not there.
            let season = day(year, 7, 1)..=day(year + 1, 6, 30);
            let (mut earned, mut nights) = (0, BTreeSet::new());
            for journal in books.ledger().journals_of(club).filter(|j| season.contains(&j.request.effective)) {
                earned -= journal.request.lines.iter().filter(|l| l.account == UEFA_ACCOUNT).map(|l| i128::from(l.amount.pence())).sum::<i128>();
                if journal.request.memo.contains("European night") {
                    // A home night has a journal for its gate and one for its staging.
                    nights.insert(journal.request.key.split('/').nth(1).unwrap().to_string());
                }
            }
            assert!(earned >= 0 && (earned == 0 || edition.entered.contains_key(&TeamId(club.into()))), "club {club}: {earned}");
            let opened = books.ledger().opened(club).unwrap();
            let played = index.nights(year as u16, club).iter().filter(|n| n.0 >= opened).count();
            assert_eq!(nights.len(), played, "club {club}: a night is posted once for each side");
        }
    }
}

macro_rules! in_country {
    ($($name:ident: $pack:expr, $club:expr;)*) => {$(
        #[test]
        #[ignore = "two seasons of a country's books in Europe: run in release"]
        fn $name() {
            two_seasons($pack, $club);
        }
    )*};
}
in_country! {
    two_english_seasons_of_europes_money: league::ENGLAND, 101;
    two_german_seasons_of_europes_money: crate::GERMANY, 409;
    two_french_seasons_of_europes_money: crate::FRANCE, 501;
    two_spanish_seasons_of_europes_money: crate::SPAIN, 215;
    two_italian_seasons_of_europes_money: crate::ITALY, 309;
    two_turkish_seasons_of_europes_money: crate::TURKEY, 609;
}
