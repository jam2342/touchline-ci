//! The sponsors in whole careers: what the packs say to the penny, every invoice once, and
//! the same books however a career is played. `diag_sponsors` measures the market.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use chrono::Datelike;

use super::*;
use super::super::finance::MODEL;
use crate::finance::sponsors::Goal;
use crate::v2::career::MatchEngine;
use crate::{Until, WorkerCount};

const PACKS: [&str; 6] = [crate::ENGLAND, crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::ITALY, crate::TURKEY];

fn day(y: i32, m: u32, d: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, d).unwrap()
}

fn managed(pack: &str) -> TeamId {
    if pack == crate::ENGLAND { TeamId(102) } else { crate::league_clubs(pack).unwrap()[0].id }
}

/// A career with books under finance model `model`; `full` adds the boards, the leagues'
/// rules, clubs that change hands and the market.
fn career(pack: &str, seed: u64, model: u8, full: bool) -> World {
    career_with(pack, seed, model, full, false)
}

/// With `sackings` the manager can lose his job, and must be able to where his club may leave
/// the divisions played.
fn career_with(pack: &str, seed: u64, model: u8, full: bool, sackings: bool) -> World {
    let mut world = World::new_league(pack, seed, managed(pack), MatchEngine::V2).unwrap();
    let systems = crate::Systems { contracts: true, development: full, sackings, ..crate::Systems::new_career(MatchEngine::V2) };
    systems.enable(&mut world).unwrap();
    world.enable_finance_model(model).unwrap();
    world.open_books(&crate::synthetic_pack(pack).unwrap()).unwrap();
    if full {
        world.enable_spending().unwrap();
        world.enable_regulation(true).unwrap();
        world.enable_owners().unwrap();
        world.enable_market().unwrap();
        world.set_market_assistant(true).unwrap();
    }
    world
}

/// One step of play with the staff's sheets.
fn step(world: &mut World, until: Until) {
    if let Some(view) = world.matchday_view().unwrap()
        && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
        && view.at_deadline
        && !view.sheet_submitted
    {
        world.submit_lineup(fixture.id, lineup).unwrap();
    }
    world.advance(until, WorkerCount::all()).unwrap();
}

fn clubs(world: &World) -> Vec<u32> {
    world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32).collect()
}

/// In every country each club opens with three deals under way, and its commercial income
/// is its pack's to the penny: the deals are taken out of it, not added. A career on
/// finance model 4 opens as it always did.
#[test]
fn every_pack_opens_with_its_own_commercial_income() {
    for pack_name in PACKS {
        let pack = crate::synthetic_pack(pack_name).unwrap();
        let (world, before) = (career(pack_name, 3, MODEL, false), career(pack_name, 3, 4, false));
        let today = world.today();
        for club in clubs(&world) {
            let schedule = world.books().unwrap().schedule_at(club, today).unwrap();
            let old = before.books().unwrap().schedule_at(club, today).unwrap();
            let rate = |a: u16| pack.club(club).unwrap().run_rates.iter().filter(|f| f.account == a).map(|f| f.amount.pence()).sum::<i64>();
            assert!(old.sponsors.is_none());
            for (&account, amount) in &old.annual {
                assert_eq!(amount.pence(), rate(account));
                if ![SPONSORSHIP, KIT_DEAL].contains(&account) {
                    assert_eq!(schedule.annual(account), *amount, "{pack_name} club {club} account {account}");
                }
            }
            assert_eq!(schedule.annual(SPONSORSHIP).pence() + schedule.annual(KIT_DEAL).pence(), rate(SPONSORSHIP) + rate(KIT_DEAL), "{pack_name} club {club}");
            let sponsors = schedule.sponsors.as_ref().unwrap();
            assert_eq!(sponsors.deals.iter().map(|d| d.space).collect::<Vec<_>>(), Space::ALL);
            assert_eq!(schedule.by_time(KIT_DEAL), Pence::ZERO);
            assert!(schedule.by_time(SPONSORSHIP).is_positive());
        }
        // Nobody has offers in September, and nobody can take one.
        assert!(world.sponsors(None).unwrap().offers.is_empty());
        let mut world = world;
        assert!(world.order_sponsor(Space::Shirt, 1).is_err());
        assert!(before.sponsors(None).is_err());
    }
}

/// The regulator's stress: a club that stays up a season and then goes down. Until then its
/// sponsors pay what they do if it stays. After, each deal still running pays its clause's
/// share to the penny, and the market prices one that has ended as it does down there.
#[test]
fn a_forecast_of_relegation_next_season_takes_the_sponsors_clauses() {
    let world = career(crate::ENGLAND, 3, MODEL, false);
    let books = world.books().unwrap();
    let market = Market::new(books.turn().unwrap(), crate::FINANCE_MODEL);
    let index = CashIndex::new(&world);
    let mut cut = 0;
    for club in clubs(&world).into_iter().filter(|c| index.divisions[&2026].get(c) == Some(&1)) {
        let paid = |scenario, season: i32| -> i128 {
            let forecast = world.forecast(club, scenario).unwrap();
            forecast.flows.iter().filter(|f| f.what == "sponsors" && (day(season, 7, 1)..day(season + 1, 7, 1)).contains(&f.date)).map(|f| f.amount).sum()
        };
        let next = |season| paid(crate::CashScenario::RelegationNext, season);
        for season in [2026, 2027] {
            assert_eq!(next(season), paid(crate::CashScenario::Base, season), "club {club} in {season}");
        }
        let sponsors = books.schedule_at(club, world.today()).unwrap().sponsors.as_ref().unwrap();
        let below = Client { division: 2, following: sponsors.following, results: [0; 2], rank: None, cup: false };
        let expected: i64 = sponsors.deals.iter().map(|deal| {
            if deal.until >= 2028 {
                cut += 1;
                deal.annual.pence() * i64::from(deal.fall) / 100
            } else {
                deals::guess(&market, &below, deal.space, 2028).annual.pence()
            }
        }).sum();
        assert_eq!(next(2028), i128::from(expected), "club {club}");
        assert!(next(2028) < paid(crate::CashScenario::Base, 2028));
    }
    assert!(cut >= 10, "{cut} deals run into 2028/29");
}

/// What the soak checks of a career's sponsors at the end of a run of seasons.
struct Seen {
    /// Each club's deals for the next season as they stood in June.
    foretold: BTreeMap<(u16, u32), Sponsors>,
}

/// Play to the season's end, noting on the way what the forecast makes of the deals that
/// start in July, and then have the manager take an offer the assistant would not.
fn play(world: &mut World, seasons: u16, until: Until) -> Seen {
    let mut seen = Seen { foretold: BTreeMap::new() };
    for _ in 0..seasons {
        if world.season_ended() {
            step(world, until);
        }
        while !world.season_ended() {
            step(world, until);
            // The first stop of June, after the offers are in.
            let today = world.today();
            let next = season_of(world.now()) + 1;
            if today >= window(next) && !world.season_ended() && !seen.foretold.contains_key(&(next, managed_id(world))) {
                foretell(world, next, &mut seen);
            }
        }
        let ending = world.today();
        let season = season_of(world.now());
        let view = world.sponsors(None).unwrap();
        assert_eq!((view.season + 1, ending), (season, day(i32::from(season), 7, 1)));
        for space in Space::ALL {
            let offers: Vec<_> = view.offers.iter().filter(|o| o.deal.space == space).collect();
            assert_eq!(offers.is_empty(), view.deals.iter().any(|d| d.space == space && d.until >= season));
            if let Some(other) = offers.iter().find(|o| !o.assistant) {
                // Changing his mind twice leaves one word, the last.
                world.order_sponsor(space, 3).unwrap();
                world.order_sponsor(space, other.offer).unwrap();
                let said = &world.matchday().unwrap().sponsors;
                assert_eq!(said.iter().filter(|c| (c.season, c.space) == (season, space)).count(), 1);
                let now = world.sponsors(None).unwrap();
                assert_eq!(now.offers.iter().filter(|o| o.deal.space == space && o.taken).map(|o| o.offer).collect::<Vec<_>>(), [other.offer]);
            }
            assert!(world.order_sponsor(space, 4).is_err());
        }
        // Whoever stays in his division has in July what the last day of June foresaw.
        let (june, ours) = (seen.foretold.clone(), managed_id(world));
        foretell(world, season, &mut seen);
        for ((next, club), sponsors) in june.into_iter().filter(|((_, club), _)| *club != ours) {
            assert_eq!(seen.foretold[&(next, club)], sponsors, "club {club}: the offers of June stand");
        }
    }
    step(world, until);
    while world.today().month() < 10 {
        step(world, until);
    }
    seen
}

fn managed_id(world: &World) -> u32 {
    world.managed_club().unwrap().0 as u32
}

fn foretell(world: &World, next: u16, seen: &mut Seen) {
    let index = CashIndex::new(world);
    let books = world.books().unwrap();
    for club in clubs(world) {
        let last = books.schedule_at(club, day(i32::from(next), 6, 30)).unwrap();
        let division = last.sponsors.as_ref().unwrap().division;
        let sponsors = world.next_sponsors(last, (division, division), world.today().min(day(i32::from(next), 6, 30)), &index).unwrap();
        seen.foretold.insert((next, club), sponsors.unwrap());
    }
}

/// Every rule of the money, over the whole of a career's books.
fn check(world: &World, seen: &Seen, seasons: std::ops::Range<u16>) -> BTreeMap<&'static str, usize> {
    let books = world.books().unwrap();
    let index = CashIndex::new(world);
    let mut counts: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut add = |what, n: usize| *counts.entry(what).or_default() += n;
    let done = world.today().pred_opt().unwrap();
    let mut sums: BTreeMap<u16, i64> = BTreeMap::new();
    let points: BTreeMap<u16, HashMap<u32, i32>> = seasons.clone().map(|season| (season, points(world, season))).collect();
    for club in clubs(world) {
        assert!(books.reconcile(club).is_empty(), "club {club}");
        // 2035 and the two income accounts, day by day.
        let mut moved: BTreeMap<(u16, NaiveDate), i64> = BTreeMap::new();
        // The opening journal carries what the pack says it had earned since July.
        for journal in books.ledger().journals_of(club).filter(|j| j.request.reason != Reason::Opening) {
            for line in journal.request.lines.iter().filter(|l| [DEFERRED, SPONSORSHIP, KIT_DEAL].contains(&l.account)) {
                *moved.entry((line.account, journal.request.effective)).or_default() += line.amount.pence();
            }
        }
        let over = |account: u16, from: NaiveDate, to: NaiveDate| -> i64 { moved.range((account, from)..=(account, to)).map(|(_, v)| v).sum() };
        let mut keys = BTreeSet::new();
        for schedule in books.schedules().iter().filter(|s| s.club == club && s.from <= done) {
            let sponsors = schedule.sponsors.as_ref().unwrap();
            let season = schedule.season();
            *sums.entry(season).or_default() += i64::from(sponsors.following);
            // Each quarter's three invoices, once, for what the deals pay, paid on the day.
            for (from, to) in deals::quarters(season, schedule.from).filter(|q| q.0 <= done) {
                for deal in &sponsors.deals {
                    let key = deals::invoice_key(club, deal.space, from);
                    let invoice = books.obligation_by_key(&key).unwrap_or_else(|| panic!("{key}"));
                    assert_eq!(invoice.amount, deals::earned(deal.value_in(sponsors.division), season, from, to), "{key}");
                    assert_eq!((invoice.party, invoice.due), (deals::party(deal.sponsor), from + Days::new(14)), "{key}");
                    if invoice.due <= done {
                        assert_eq!(invoice.settlements.iter().map(|m| (m.date, m.amount)).collect::<Vec<_>>(), [(invoice.due, invoice.amount)], "{key}");
                        add("invoices paid", 1);
                    }
                    keys.insert(key);
                }
                if to <= done {
                    // Everything invoiced in a quarter is earned by its end.
                    assert_eq!(over(DEFERRED, day(2026, 1, 1), to), 0, "club {club} on {to}");
                }
            }
            if schedule.until > done {
                continue;
            }
            // Its bonuses, by the table as anyone would count it.
            let mut bonuses: BTreeMap<u16, i64> = BTreeMap::new();
            for deal in sponsors.deals.iter().filter(|d| !d.bonuses.is_empty()) {
                let key = format!("sponsor/{club}/{}/{season}/bonus", deal.space.key());
                let place = index.groups[&season].get(&club).map(|&section| {
                    let points = |team: u32| points[&season][&team];
                    let rivals = index.groups[&season].iter().filter(|(_, s)| **s == section).map(|(&c, _)| c);
                    let ours = points(club);
                    let (above, level) = rivals.filter(|&c| c != club).fold((0, 0), |(above, level), c| {
                        (above + usize::from(points(c) > ours), level + usize::from(points(c) == ours))
                    });
                    (above + 1, above + 1 + level)
                });
                let paid = books.obligation_by_key(&key).map_or(0, |o| o.amount.pence());
                let cup = world.cup_winner(season) == Some(TeamId(u64::from(club)));
                let worth = |place| deal.bonus(sponsors.division, place, cup).pence();
                // Between clubs level on points goal difference decides, so either end holds.
                let (best, worst) = (worth(place.map(|p| p.0)), worth(place.map(|p| p.1)));
                assert!(paid == best || paid == worst, "{key}: {paid} for {place:?}");
                *bonuses.entry(deal.space.account()).or_default() += paid;
                add("deals with a bonus", 1);
                add("bonuses paid", usize::from(paid > 0));
                keys.insert(key);
            }
            // A season's sponsorship income: its deals to the penny, the rest by time (a
            // month's rounded down) and the bonuses.
            for account in [SPONSORSHIP, KIT_DEAL] {
                let deals: i64 = sponsors.deals.iter().filter(|d| d.space.account() == account)
                    .map(|d| deals::earned(d.value_in(sponsors.division), season, schedule.from, schedule.until).pence()).sum();
                let rest = i128::from(schedule.annual(account).pence()) - i128::from(sponsors.on(account).pence());
                let mut by_time = 0;
                let mut period = Period::of(schedule.from);
                while period.first_day() <= schedule.until {
                    let days = (period.last_day() - period.first_day().max(schedule.from)).num_days() + 1;
                    by_time += (rest * i128::from(days) / 365) as i64;
                    period = period.next();
                }
                let booked = -over(account, schedule.from, schedule.until);
                assert_eq!(booked, deals + by_time + bonuses.get(&account).copied().unwrap_or(0), "club {club} account {account} in {season}");
            }
            // What stood in June is what was signed in July, for a club that stayed.
            let next = books.schedule_at(club, schedule.until.succ_opt().unwrap()).unwrap().sponsors.as_ref().unwrap();
            if next.division == sponsors.division {
                assert_eq!(seen.foretold[&(season + 1, club)], *next, "club {club} in {season}");
                add("foretold", 1);
            }
            for (was, is) in sponsors.deals.iter().zip(&next.deals) {
                if was.until > season {
                    assert_eq!(was, is, "club {club}: a deal still running is the same deal");
                } else {
                    assert_eq!(is.from, season + 1);
                    add("signed", 1);
                }
            }
        }
        let raised: BTreeSet<_> = books.obligations_of(club).filter(|o| o.key.starts_with("sponsor/")).map(|o| o.key.clone()).collect();
        assert!(raised.is_subset(&keys), "club {club}: {:?}", raised.difference(&keys));
    }
    // Followings are dealt again each summer, and only rounding is lost: half a millionth a club.
    let first = sums[&seasons.start];
    for (season, sum) in &sums {
        let most = clubs(world).len() as i64 * i64::from(season - seasons.start);
        assert!((sum - first).abs() <= most, "{season}: {sum} after {first}");
    }
    counts
}

/// Every club's points in `season`, counted from the results less any orders.
fn points(world: &World, season: u16) -> HashMap<u32, i32> {
    let mut won: HashMap<u32, i32> = HashMap::new();
    for event in &world.calendar {
        let EventKind::Fixture(f) = event.kind else { continue };
        if crate::league::section_of(event.id).is_none() || season_of(event.at) != season {
            continue;
        }
        let Some(result) = world.results.get(&event.id) else { continue };
        let (home, away) = (result.score.home, result.score.away);
        *won.entry(f.home.0 as u32).or_default() += if home > away { 3 } else { i32::from(home == away) };
        *won.entry(f.away.0 as u32).or_default() += if away > home { 3 } else { i32::from(home == away) };
    }
    for row in world.tables_by(season, noon(day(i32::from(season) + 1, 6, 30))).unwrap().into_values().flatten() {
        let counted = won.get_mut(&(row.team.0 as u32)).unwrap();
        assert!(row.points <= *counted, "orders only take points");
        *counted = row.points;
    }
    won
}

fn soak(pack: &str, seasons: u16, full: bool) {
    let (mut stepped, mut skipped) = (career(pack, 5, MODEL, full), career(pack, 5, MODEL, full));
    let (seen, other) = rayon::join(|| play(&mut stepped, seasons, Until::NextStop), || play(&mut skipped, seasons, Until::FullTime));
    let counts = check(&stepped, &seen, 2026..2026 + seasons);
    println!("{pack}: {counts:?}");
    assert_eq!(seen.foretold, other.foretold);
    assert_eq!(stepped.matchday().unwrap().sponsors, skipped.matchday().unwrap().sponsors);
    assert!(!stepped.matchday().unwrap().sponsors.is_empty(), "the manager took nobody's offer");
    // The two may have stopped on different days of October: the same up to the earlier.
    let end = stepped.today().min(skipped.today());
    let journals = |world: &World| -> Vec<_> {
        world.books().unwrap().ledger().journals().iter().filter(|j| j.request.effective < end).map(|j| j.request.clone()).collect()
    };
    assert_eq!(journals(&stepped), journals(&skipped));
    let log = stepped.books().unwrap().log().to_vec();
    let again = crate::finance::books::Books::replay_owned(log).unwrap();
    assert_eq!(again.ledger().journals(), stepped.books().unwrap().ledger().journals());
    assert_eq!(again.schedules(), stepped.books().unwrap().schedules());
    for what in ["invoices paid", "deals with a bonus", "bonuses paid", "foretold", "signed"] {
        assert!(counts.get(what).is_some_and(|&n| n > 0), "no {what}");
    }
}

/// Three seasons and an autumn, with the boards, the leagues' rules and the market on:
/// every invoice raised and paid once for what its deal says, nothing left deferred at a
/// quarter's end, each season's sponsorship income to the penny, the bonuses the table
/// earned, June's word kept in July, and the same books stepped or skipped.
#[test]
#[ignore = "three full seasons twice: run in release"]
fn three_sponsored_seasons_post_once_and_skip_exactly() {
    soak(crate::ENGLAND, 3, true);
}

/// The same in a country of three divisions and groups, whose club accounts are its own.
#[test]
#[ignore = "two full seasons twice: run in release"]
fn two_sponsored_seasons_in_spain_post_once_and_skip_exactly() {
    soak(crate::SPAIN, 2, true);
}

#[test]
#[ignore = "two full seasons twice: run in release"]
fn two_sponsored_seasons_in_italy_post_once_and_skip_exactly() {
    soak(crate::ITALY, 2, true);
}

/// What sponsors pay over a long career, against the real figures in the plan: `PACK`, `SEED`,
/// `SEASONS` (12), and `FINANCE=4` for the run-rates there were before.
#[test]
#[ignore]
fn diag_sponsors() {
    let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
    let seasons = env("SEASONS", 12) as u16;
    let mut world = career_with(&pack, env("SEED", 1), env("FINANCE", u64::from(MODEL)) as u8, true, true);
    for _ in 0..seasons {
        if world.season_ended() {
            step(&mut world, Until::FullTime);
        }
        while !world.season_ended() {
            step(&mut world, Until::FullTime);
        }
    }
    let books = world.books().unwrap();
    let index = CashIndex::new(&world);
    let millions = |p: i64| p as f64 / 1e8;
    let commercial = |s: &Schedule| crate::finance::turn::COMMERCIAL.iter().map(|&a| s.annual(a).pence()).sum::<i64>();
    let mut opening: BTreeMap<u32, f64> = BTreeMap::new();
    println!("{pack}: season, division | commercial £m: total, median, most | change on its opening following: mean, sd | kits: most, mean | fronts: total, most | sleeves: most");
    // How often a bid from the sponsor there was taken, and the terms signed, by division.
    let mut signed: BTreeMap<(Space, u8), (f64, f64, f64)> = BTreeMap::new();
    let (mut bonuses, mut squares) = (BTreeMap::<u8, (usize, usize)>::new(), BTreeMap::<u8, (f64, f64)>::new());
    let mut tells: BTreeMap<(u8, u16), (f64, f64)> = BTreeMap::new();
    for season in 2026..2026 + seasons {
        let on = day(i32::from(season) + 1, 6, 30);
        let mut by: BTreeMap<u8, Vec<&Schedule>> = BTreeMap::new();
        for club in clubs(&world) {
            let schedule = books.schedule_at(club, on).unwrap();
            let pool = index.divisions[&season].values().max().unwrap() + 1;
            by.entry(index.divisions[&season].get(&club).copied().unwrap_or(pool)).or_default().push(schedule);
        }
        for (division, all) in by {
            let mut sizes: Vec<f64> = all.iter().map(|s| millions(commercial(s))).collect();
            sizes.sort_by(f64::total_cmp);
            let mut line = format!("{season} {division} | {:7.1} {:6.2} {:6.1}", sizes.iter().sum::<f64>(), sizes[sizes.len() / 2], sizes[sizes.len() - 1]);
            if let Some(turn) = books.turn().filter(|_| all[0].sponsors.is_some()) {
                let market = Market::new(turn, crate::FINANCE_MODEL);
                let moved: Vec<f64> = all.iter().map(|s| {
                    let now = f64::from(market.following(Pence::new(commercial(s)), division)) / 1e6;
                    now - *opening.entry(s.club).or_insert(now)
                }).collect();
                let mean = moved.iter().sum::<f64>() / moved.len() as f64;
                let sd = (moved.iter().map(|m| (m - mean).powi(2)).sum::<f64>() / moved.len() as f64).sqrt();
                let of = |space: Space| -> Vec<f64> {
                    all.iter().map(|s| s.sponsors.as_ref().unwrap()).map(|s| millions(s.deal(space).unwrap().value_in(s.division).pence())).collect()
                };
                let most = |v: &[f64]| v.iter().copied().fold(0.0, f64::max);
                let (kits, fronts, sleeves) = (of(Space::Kit), of(Space::Shirt), of(Space::Sleeve));
                line += &format!(" | {mean:+.3} {sd:.3} | {:5.1} {:5.2} | {:6.1} {:5.1} | {:4.1}",
                    most(&kits), kits.iter().sum::<f64>() / kits.len() as f64, fronts.iter().sum::<f64>(), most(&fronts), most(&sleeves));
            }
            println!("{line}");
            for schedule in &all {
                let Some(sponsors) = &schedule.sponsors else { continue };
                for deal in &sponsors.deals {
                    if deal.from == season && season > 2026 {
                        let last = books.schedule_at(schedule.club, schedule.from.pred_opt().unwrap()).unwrap().sponsors.as_ref().unwrap();
                        let entry = signed.entry((deal.space, division)).or_default();
                        *entry = (entry.0 + 1.0, entry.1 + f64::from(deal.seasons()), entry.2 + f64::from(u8::from(last.deal(deal.space).unwrap().sponsor == deal.sponsor)));
                    }
                    if division == deal.division && deal.bonuses.iter().any(|b| matches!(b.goal, Goal::Place(_))) {
                        let place = Goal::Place(0);
                        let least = deal.bonuses.iter().filter(|b| std::mem::discriminant(&b.goal) == std::mem::discriminant(&place)).map(|b| b.amount.pence()).min().unwrap();
                        let paid = books.obligation_by_key(&format!("sponsor/{}/{}/{season}/bonus", schedule.club, deal.space.key())).map_or(0, |o| o.amount.pence());
                        let entry = bonuses.entry(division).or_default();
                        *entry = (entry.0 + 1, entry.1 + usize::from(paid >= least));
                    }
                }
                // A season's place about its usual one is the next schedule's first result.
                if let Some(next) = books.schedule_at(schedule.club, on.succ_opt().unwrap()).and_then(|s| s.sponsors.as_ref())
                    && index.groups[&season].contains_key(&schedule.club) {
                    let entry = squares.entry(division).or_default();
                    *entry = (entry.0 + 1.0, entry.1 + (f64::from(next.results[0]) / 1e6).powi(2));
                    // Its rank and its place about the middle, as shares of its table.
                    let group = index.groups[&season][&schedule.club];
                    let table: Vec<(i32, u32)> = all.iter().filter(|s| index.groups[&season].get(&s.club) == Some(&group))
                        .map(|s| (-s.sponsors.as_ref().unwrap().following, s.club)).collect();
                    let me = (-schedule.sponsors.as_ref().unwrap().following, schedule.club);
                    let (rank, size) = (1 + table.iter().filter(|&&other| other < me).count(), table.len());
                    let usual = f64::from(crate::finance::sponsors::gap(rank, 0, size)) / 1e6;
                    let middle = (size as f64 + 1.0) / 2.0 / size as f64;
                    let (x, y) = (rank as f64 / size as f64 - middle, usual - f64::from(next.results[0]) / 1e6 - middle);
                    let entry = tells.entry((division, (season - 2026) / 4)).or_default();
                    *entry = (entry.0 + x * x, entry.1 + x * y);
                }
            }
        }
    }
    for ((space, division), (n, terms, stayed)) in signed {
        let (term, stay) = (terms / n, stayed / n);
        println!("{} in division {division}: {n} signed for {term:.2} seasons, {:.0}% with the sponsor there: it stays {:.1} years", space.name(), 100.0 * stay, term / (1.0 - stay));
    }
    println!("place bonuses paid, by division: {:?}", bonuses.iter().map(|(d, (n, p))| (*d, format!("{p} of {n}, {:.0}%", 100.0 * *p as f64 / *n as f64))).collect::<Vec<_>>());
    println!("what a rank tells of a place, by division and four seasons: {:?}", tells.iter().map(|(k, (xx, xy))| (*k, (100.0 * xy / xx).round() / 100.0)).collect::<Vec<_>>());
    println!("sd of a place about its usual one, of the table: {:?}", squares.iter().map(|(d, (n, s))| (*d, (s / n).sqrt())).collect::<Vec<_>>());
    let cash: Vec<f64> = clubs(&world).iter().map(|&c| books.ledger().balance(c, 1000) as f64 / 1e8).collect();
    println!("cash at the end: total £{:.0}m, {} clubs below nothing", cash.iter().sum::<f64>(), cash.iter().filter(|c| **c < 0.0).count());
}
