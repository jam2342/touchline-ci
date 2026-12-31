use super::*;
use crate::v2::career::MatchEngine;
use crate::{Systems, Until, WorkerCount};

const ARS: TeamId = TeamId(102);

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

/// A career at the pack's first club, or at Arsenal.
fn career(pack: &str, seed: u64, rule: bool) -> World {
    let managed = if pack == crate::ENGLAND { ARS } else { crate::league_clubs(pack).unwrap()[0].id };
    career_at(pack, seed, rule, managed)
}

fn career_at(pack: &str, seed: u64, rule: bool, managed: TeamId) -> World {
    let mut world = World::new_league(pack, seed, managed, MatchEngine::V2).unwrap();
    Systems { contracts: true, development: true, youth: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }
        .enable(&mut world).unwrap();
    world.enable_finance().unwrap();
    world.open_books(&crate::world::finance::synthetic_pack(pack).unwrap()).unwrap();
    world.enable_spending().unwrap();
    world.enable_market().unwrap();
    world.enable_staff().unwrap();
    world.enable_tickets().unwrap();
    if rule {
        world.enable_facilities_model(env("WORKS", u64::from(works::MODEL)) as u8).unwrap();
    }
    world
}

/// Play on to `end` on the assistant's sheets.
fn play(world: &mut World, end: SimInstant, until: Until, workers: WorkerCount) {
    while world.now() < end {
        if let Some(view) = world.matchday_view().ok().flatten()
            && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
            && view.at_deadline && !view.sheet_submitted
        {
            world.submit_lineup(fixture.id, lineup).unwrap();
        }
        world.advance(until, workers).unwrap();
    }
}

fn noon(day: NaiveDate) -> SimInstant {
    crate::calendar::instant(day.and_hms_opt(12, 0, 0).unwrap())
}

/// On the first day every club is usual for its size: nobody grows by it, every academy
/// has the category it has without the rule, and a career without the money refuses.
#[test]
fn a_career_opens_as_it_would_have() {
    let (with, without) = (career(crate::ENGLAND, 4, true), career(crate::ENGLAND, 4, false));
    let view = with.facilities(None).unwrap();
    for site in &view.sites {
        assert_eq!((site.stock, site.place, site.of, site.growth, site.coming), (1.0, 1, 68, 0.0, 0.0));
    }
    assert_eq!(view.category, Some(with.youth(None).unwrap().category));
    assert_eq!(view.category, Some(without.youth(None).unwrap().category));
    assert!(view.changes.is_empty() && view.built.is_empty() && !view.said);
    assert!(without.facilities(None).is_err());
    for boys in [with.youth(None).unwrap().boys, without.youth(None).unwrap().boys].windows(2) {
        assert_eq!(serde_json::to_string(&boys[0]).unwrap(), serde_json::to_string(&boys[1]).unwrap());
    }
    let mut poor = World::new_league(crate::ENGLAND, 4, ARS, MatchEngine::V2).unwrap();
    assert!(poor.enable_facilities().is_err());
}

/// The manager's money comes out of his squad budget to the pound and out of the club's
/// cash, the board lets him go no further than it said, and the two sides that remember
/// what was built agree.
#[test]
fn the_managers_project_is_paid_from_his_budget() {
    let of = |code: &str| crate::league_clubs(crate::ENGLAND).unwrap().into_iter().find(|c| c.code == code).unwrap().id;
    // Aston Villa open over their owner's stance, so there is nothing to give up.
    assert_eq!(career_at(crate::ENGLAND, 4, true, of("AVL")).facilities(None).unwrap().most, 0);
    let mut world = career_at(crate::ENGLAND, 4, true, of("BHA"));
    let club = of("BHA").0 as u32;
    let budget = |world: &World| world.board_budget(club, world.now(), &CashIndex::new(world)).headroom;
    let cash = |world: &World| world.books().unwrap().ledger().balance(club, 1000);
    let most = world.facilities(None).unwrap().most;
    assert!(most >= 100_000, "{most}");
    assert!(world.build_now(Site::Academy, most + 1).is_err());
    assert!(world.build_now(Site::Academy, 9_999).is_err());
    let (had, held) = (budget(&world), cash(&world));
    let works = world.build_now(Site::Academy, most / 2).unwrap();
    let pence = most / 2 * 100;
    assert_eq!((works.academy.pence(), works.training.pence()), (pence, 0));
    assert_eq!(had - budget(&world), i128::from(pence));
    assert_eq!(held - cash(&world), i128::from(pence));
    assert!(world.build_now(Site::Academy, 10_000).is_err(), "twice in a day");
    // What is left is no more than the rest of what the board said.
    assert!(world.facilities(None).unwrap().most <= most - most / 2);
    assert_eq!(world.facilities, works::Facilities::read(world.books().unwrap().log()).of_model(works::MODEL));
    world.lean(800).unwrap();
    let view = world.facilities(None).unwrap();
    assert_eq!((view.leaning, view.said), (800, true));
    assert!(view.sites[1].coming > 0.0 && view.sites[1].growth == 0.0);
    assert!(world.lean(1_001).is_err());
}

/// The same September money under both models: the training ground's and the academy's parts
/// are equal, and the ground's is spent on the day under model 1, whose works say nothing of
/// it, and put by from model 2. The three add up to the money.
#[test]
fn the_grounds_half_is_put_by_from_model_2() {
    let mut old = career(crate::ENGLAND, 4, false);
    old.enable_facilities_model(1).unwrap();
    let new = career(crate::ENGLAND, 4, true);
    let (club, day, money) = (ARS.0 as u32, NaiveDate::from_ymd_opt(2026, 9, 1).unwrap(), 1_234_567_891);
    let (spent, then) = old.september(club, day, money, &CashIndex::new(&old)).unwrap();
    let (nothing, now) = new.september(club, day, money, &CashIndex::new(&new)).unwrap();
    let (then, now) = (then.unwrap(), now.unwrap());
    assert_eq!((then.training, then.academy, nothing), (now.training, now.academy, 0));
    assert_eq!((spent, i128::from(now.ground.pence())), (money / 2, money / 2));
    assert_eq!((spent + then.total(), now.total()), (money, money));
    assert!(!serde_json::to_string(&then).unwrap().contains("ground"));
    assert!(old.facilities(None).unwrap().ground.is_none() && new.facilities(None).unwrap().ground.is_some());
}

/// The ground's half is put by only if some stand would pay for itself in the board's years.
/// Otherwise it goes to the other two, and either way the parts are the money to the penny.
/// From model 3 a board asks that with nothing in hand; under model 2 it asks once it has the
/// money for a stand and puts by until then. Checked at every club that opens with books, of
/// which some are each way.
#[test]
fn a_ground_with_room_gets_no_more() {
    let (day, money) = (NaiveDate::from_ymd_opt(2026, 9, 1).unwrap(), 1_234_567_891);
    for (model, rich) in [(3, false), (3, true), (2, false), (2, true)] {
        let mut world = career(crate::ENGLAND, 4, false);
        world.enable_facilities_model(model).unwrap();
        let clubs: Vec<u32> = world.facilities.clubs().filter(|&c| world.seats(c).is_some()).collect();
        for &club in clubs.iter().filter(|_| rich) {
            let dearest = world.stand_cost(club, world.seats(club).unwrap());
            world.facilities.add(Works {
                club, date: world.today(), training: Pence::ZERO, academy: Pence::ZERO,
                ground: to_pence(dearest).unwrap(), asked: false,
            });
        }
        let index = CashIndex::new(&world);
        let mut each = [0, 0];
        for &club in &clubs {
            let offers = world.stand_offers(club, &index);
            let pays = offers.iter().any(|&(_, cost, more)| PAYS * more > cost) || (model == 2 && !rich);
            let works = world.september(club, day, money, &index).unwrap().1.unwrap();
            assert_eq!(works.total(), money);
            let by = if pays { money / 2 } else { 0 };
            assert_eq!(i128::from(works.ground.pence()), by, "club {club}");
            each[usize::from(pays)] += 1;
        }
        assert!(each[1] > 0 && (each[0] > 0 || (model == 2 && !rich)), "{each:?}");
    }
}

/// A stand from the order to its first season, at the smallest ground's club (its stand is
/// the cheapest). It costs what was put by, there is one at a time, its seats are on sale
/// from the second 1 July and not a day before, and only the club that built has more.
#[test]
fn a_stand_opens_on_its_day() {
    let small = crate::league_clubs(crate::ENGLAND).unwrap().into_iter().map(|c| c.id)
        .filter(|&id| career_at(crate::ENGLAND, 4, true, id).facilities(None).unwrap().most > 0)
        .min_by_key(|id| crate::crowds::grounds()[id].capacity).unwrap();
    let (mut world, club) = (career_at(crate::ENGLAND, 4, true, small), small.0 as u32);
    let had = crate::crowds::grounds()[&small].capacity;
    let seats = had * 125 / 1_000;
    assert!(world.order_stand(seats).is_err(), "nothing is put by yet");
    let cost = world.stand_cost(club, seats);
    let paid = Works {
        club, date: world.today(), training: Pence::ZERO, academy: Pence::ZERO, ground: to_pence(cost).unwrap(), asked: false,
    };
    world.build(paid).unwrap();
    for wrong in [had * 99 / 1_000, had * 251 / 1_000 + 1, seats + 1] {
        assert!(world.order_stand(wrong).is_err(), "{wrong} seats");
    }
    let stand = world.order_stand(seats).unwrap();
    assert_eq!((i128::from(stand.cost.pence()), world.facilities.saved(club)), (cost, 0));
    assert!(world.order_stand(seats).is_err(), "one at a time");
    assert_eq!(world.facilities, works::Facilities::read(world.books().unwrap().log()).of_model(works::MODEL));
    let opens = stand.season();
    assert_eq!(july(opens).years_since(world.today()), Some(1), "between one year and two away");
    for (season, more) in [(opens - 1, 0), (opens, seats), (opens + 9, seats)] {
        let of = |team: &TeamId| world.facilities.added(team.0 as u32, season);
        let clubs = &world.matchday().unwrap().clubs;
        assert_eq!(clubs.keys().map(of).sum::<u32>(), more);
        assert_eq!(of(&small), more);
    }
    let ground = world.facilities(None).unwrap().ground.unwrap();
    assert_eq!((ground.seats, ground.opened_with, ground.saved), (had, had, 0));
    assert!(ground.offers.is_empty() && ground.stands.len() == 1 && ground.stands[0].asked);
}

/// Two seasons with everything the boards build: the same however they are played, the
/// growth of all the clubs together comes to nothing on every first of a month, and every
/// category still has the academies it opened with.
#[test]
#[ignore = "two seasons twice: run in release"]
fn two_built_seasons_skip_exactly() {
    let end = noon(NaiveDate::from_ymd_opt(2028, 8, 1).unwrap());
    // The first club whose board would let him spend something worth the builders.
    let clubs = crate::league_clubs(crate::ENGLAND).unwrap().into_iter().map(|c| c.id);
    let managed = clubs.into_iter().find(|&club| career_at(crate::ENGLAND, 6, true, club).facilities(None).unwrap().most > 300_000).unwrap();
    let run = |until: Until, workers: WorkerCount| {
        let mut world = career_at(crate::ENGLAND, 6, true, managed);
        world.set_market_assistant(true).unwrap();
        let most = world.facilities(None).unwrap().most;
        world.build_now(Site::Training, most / 3).unwrap();
        world.lean(300).unwrap();
        play(&mut world, end, until, workers);
        world
    };
    let (whole, steps) = (run(Until::FullTime, WorkerCount::all()), run(Until::NextStop, WorkerCount::ONE));
    assert_eq!((whole.now(), whole.state_hash()), (steps.now(), steps.state_hash()));
    let books = whole.books().unwrap();
    assert_eq!(whole.facilities, works::Facilities::read(books.log()).of_model(works::MODEL));
    let boards = books.ledger().clubs().flat_map(|(club, _)| books.works(club)).filter(|w| !w.asked).count();
    assert!(boards > 0, "no board built anything");
    // Nobody spends more on stands than was put by, and every ground is what it was and its
    // stands.
    for club in whole.facilities.clubs() {
        assert!(whole.facilities.saved(club) >= 0, "club {club}");
        let row = whole.ground_row(club).unwrap();
        let open: u32 = row.stands.iter().filter(|s| s.season <= 2028).map(|s| s.seats).sum();
        assert_eq!(row.seats, row.opened_with + open);
    }
    for month in (0..24).map(|k| july(2026) + chrono::Months::new(k)) {
        for site in Site::ALL {
            let effects = whole.facility_effects(site, month);
            assert_eq!(effects.len(), 68);
            assert!(effects.values().sum::<f64>().abs() < 1e-10);
        }
    }
    let order: Vec<TeamId> = whole.matchday().unwrap().clubs.keys().copied().collect();
    let mut counts: BTreeMap<u16, BTreeMap<u8, usize>> = BTreeMap::new();
    for team in order {
        for (season, category) in whole.category_history(team) {
            *counts.entry(season).or_default().entry(category).or_default() += 1;
        }
    }
    let opening = counts[&0].clone();
    assert!(counts.len() == 3 && counts.values().all(|c| *c == opening), "{counts:?}");
}

/// What clubs build over a career (`SEASONS`, `PACK`, `SEED`): a line a season with the
/// money, how the stocks spread, the growth of the best and the worst, how much of it is
/// size, and the academies that changed category.
#[test]
#[ignore = "diagnostic: run in release"]
fn diag_facilities() {
    let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
    // The richest club, which is not relegated out of the career.
    let books = crate::world::finance::synthetic_pack(&pack).unwrap();
    let income = |c: &crate::finance::pack::ClubOpening| c.run_rates.iter()
        .filter(|f| crate::finance::books::REVENUE.contains(&f.account)).map(|f| f.amount.pence()).sum::<i64>();
    let richest = books.clubs.iter().max_by_key(|c| income(c)).unwrap().club;
    let mut world = career_at(&pack, env("SEED", 1), true, TeamId(u64::from(richest)));
    world.set_market_assistant(true).unwrap();
    world.enable_owners().unwrap();
    for season in 0..=env("SEASONS", 10) as u16 {
        let at = noon(NaiveDate::from_ymd_opt(2026 + i32::from(season), 8, 5).unwrap());
        play(&mut world, at, Until::FullTime, WorkerCount::all());
        let (today, books) = (world.today(), world.books().unwrap());
        let year = financial_year(today);
        let clubs: Vec<u32> = world.facilities.clubs().collect();
        let spent = |site: usize| clubs.iter().flat_map(|&c| books.works(c)).filter(|w| financial_year(w.date) == year - 1)
            .map(|w| [w.training, w.academy][site].pence() as f64 / 1e8).sum::<f64>();
        let income: Vec<f64> = clubs.iter().map(|&c| libm::log(world.facilities.income(c) as f64)).collect();
        print!("{} £{:.1}m/£{:.1}m", 2026 + season, spent(0), spent(1));
        for site in Site::ALL {
            let mut stocks: Vec<f64> = clubs.iter().map(|&c| world.facilities.stock(c, site, today)).collect();
            let effects: Vec<f64> = world.facility_effects(site, month(world.now())).into_values().collect();
            let size = correlation(&income, &effects);
            stocks.sort_by(f64::total_cmp);
            let n = stocks.len();
            let edge = |f: fn(f64, f64) -> f64, from: f64| 100.0 * effects.iter().copied().fold(from, f);
            print!("  {} stock {:.2}/{:.2}/{:.2} growth {:+.1}..{:+.1}% size {size:.2}", site.title(),
                stocks[n / 10], stocks[n / 2], stocks[9 * n / 10], edge(f64::min, f64::MAX), edge(f64::max, f64::MIN));
        }
        let changes: Vec<String> = world.matchday().unwrap().clubs.values().filter_map(|club| {
            let history = world.category_history(club.id);
            let last = history.windows(2).last().filter(|w| w[1].0 == 2026 + season && w[0].1 != w[1].1)?;
            Some(format!("{} {}→{}", club.code, last[0].1, last[1].1))
        }).collect();
        print!("  changes {}", changes.join(", "));
        let ordered: Vec<(u32, Stand)> = clubs.iter().flat_map(|&c| world.facilities.stands(c).iter().map(move |s| (c, *s)))
            .filter(|(_, s)| financial_year(s.date) == year - 1).collect();
        let name = |c: u32| world.matchday().unwrap().clubs[&TeamId(u64::from(c))].code.clone();
        let stands: Vec<String> = ordered.iter()
            .map(|(c, s)| format!("{} {} for £{:.1}m", name(*c), s.seats, s.cost.pence() as f64 / 1e8)).collect();
        let saved: Vec<f64> = clubs.iter().map(|&c| world.facilities.saved(c) as f64 / 1e8).collect();
        let (seats, now): (Vec<f64>, Vec<f64>) = clubs.iter().filter_map(|&c| {
            Some((f64::from(crate::crowds::grounds().get(&TeamId(u64::from(c)))?.capacity), f64::from(world.seats(c)?)))
        }).unzip();
        // What each stand has brought in a season since it opened, over what it cost.
        let index = CashIndex::new(&world);
        let pays: Vec<String> = clubs.iter().filter_map(|&c| {
            let (stands, season) = (world.facilities.stands(c), 2026 + season);
            let cost: i64 = stands.iter().filter(|s| s.season() <= season).map(|s| s.cost.pence()).sum();
            let brings = world.stands_bring(c, &index).filter(|_| cost > 0)?;
            Some(format!("{} {:.1}%", name(c), 100.0 * brings as f64 / cost as f64))
        }).collect();
        println!("  pays {}", pays.join(", "));
        println!("  stands {}; put by £{:.1}m, most £{:.1}m; seats {:+.1}%", stands.join(", "),
            saved.iter().sum::<f64>(), saved.iter().copied().fold(0.0, f64::max),
            100.0 * (now.iter().sum::<f64>() / seats.iter().sum::<f64>() - 1.0));
    }
}

fn correlation(x: &[f64], y: &[f64]) -> f64 {
    let n = x.len() as f64;
    let (mx, my) = (x.iter().sum::<f64>() / n, y.iter().sum::<f64>() / n);
    let sum = |f: &dyn Fn(f64, f64) -> f64| x.iter().zip(y).map(|(a, b)| f(a - mx, b - my)).sum::<f64>();
    let spread = (sum(&|a, _| a * a) * sum(&|_, b| b * b)).sqrt();
    if spread > 0.0 { sum(&|a, b| a * b) / spread } else { 0.0 }
}
