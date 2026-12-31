use chrono::NaiveDate;

use super::*;
use crate::finance::command::Command;
use crate::v2::career::MatchEngine;
use crate::{FixtureResult, Score, Systems, Until, WorkerCount, calibration::play_out, league};

const WORLDS: [&str; 6] = [crate::ENGLAND, crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::ITALY, crate::TURKEY];

/// A new career with books, and the rule when `rule` says so.
fn opened(pack: &str, seed: u64, managed: Option<TeamId>, rule: bool) -> World {
    let managed = managed.unwrap_or_else(|| crate::league_clubs(pack).unwrap()[0].id);
    let mut world = World::new_league(pack, seed, managed, MatchEngine::V2).unwrap();
    Systems { contracts: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
    world.enable_finance().unwrap();
    world.open_books(&super::super::finance::synthetic_pack(pack).unwrap()).unwrap();
    if rule {
        world.enable_tickets().unwrap();
    }
    world
}

/// Give every league match a score without playing it, as the crowds' tests do.
fn settle(world: &mut World) {
    let ids: Vec<EventId> = world.calendar.iter().filter(|e| league::division_of(e.id).is_some()).map(|e| e.id).collect();
    for id in ids {
        let roll = world.rng.stream(0x07ff, id.0, 0, 9).draw(0) % 100;
        let [home, away] = if roll < 45 { [2, 0] } else if roll < 71 { [1, 1] } else { [0, 1] };
        world.results.insert(id, FixtureResult { score: Score { home, away }, laws: RuleId(1) });
    }
}

fn on(year: i32, month: u32, day: u32) -> SimInstant {
    SimInstant::from_london(NaiveDate::from_ymd_opt(year, month, day).unwrap().and_hms_opt(12, 0, 0).unwrap()).single().unwrap()
}

/// The variance of what one match brings at the gate over the season's mean. With `D` over
/// the holders `H` the walk-ups are `x − H` for `x = min(D, seats)`, and none otherwise, so
/// their square has the mean `[x²] − [h²] − 2H([x] − [h])`, `h` being `min(D, H)`. The square
/// of a lognormal is one about twice the middle, so each is the crowd model's closed form.
fn gate_variance(house: &House, holders: f64, middle: f64) -> f64 {
    let square = |seats: f64| crowds::mean_crowd(2.0 * middle, 2.0 * house.noise, seats * seats);
    let mean = |seats: f64| crowds::mean_crowd(middle, house.noise, seats);
    let paid = mean(house.seats) - mean(holders);
    (square(house.seats) - square(holders) - 2.0 * holders * paid - paid * paid) / house.walk_ups(0.0, holders).powi(2)
}

/// At the opening prices a season's gates average the pack's. Each club's miss is in
/// standard errors worked out from the closed form. A season has few matches and a small
/// ground few walk-ups, so one club's mean is skewed: what is held is that the misses'
/// squares average one (four errors, and the tenth that form and days add to the crowds'
/// own test) and that all the clubs' mean is one, to four standard errors and one per cent.
#[test]
fn a_season_at_the_opening_prices_brings_the_packs_gate() {
    let (mut squares, mut misses, mut variances, mut boxes) = (vec![], vec![], vec![], vec![]);
    for pack in WORLDS {
        for seed in 1..=2 {
            let mut world = opened(pack, seed, None, true);
            settle(&mut world);
            let year = season_of(world.now);
            let sales = world.sales(year).unwrap();
            let league: BTreeSet<EventId> = world.results.keys().copied().collect();
            let mut by_club: BTreeMap<TeamId, Vec<[i128; 2]>> = BTreeMap::new();
            for (id, takings) in world.takings(year, &league) {
                let event = world.calendar.iter().find(|e| e.id == id).unwrap();
                let EventKind::Fixture(fixture) = event.kind else { unreachable!() };
                by_club.entry(fixture.home).or_default().push(takings);
            }
            assert!(by_club.len() >= 38, "{pack}: {}", by_club.len());
            for (team, takings) in by_club {
                let sale = &sales[&team].sale;
                assert_eq!((sale.shift, sale.effects()), (0.0, [1.0; 3]));
                let n = takings.len() as f64;
                assert_eq!(takings.len(), sale.house.visits.len());
                let mean = |k: usize| takings.iter().map(|t| t[k] as f64 / 1e6).sum::<f64>() / n;
                let variance = sale.house.visits.iter()
                    .map(|&(middle, _)| gate_variance(&sale.house, sale.sold.holders, middle)).sum::<f64>() / n / n;
                // Visitors differ too: their own means are fixed, so they are not noise.
                misses.push(mean(0) - 1.0);
                variances.push(variance);
                squares.push((mean(0) - 1.0).powi(2) / variance);
                boxes.push(mean(1) - 1.0);
            }
        }
    }
    let n = squares.len() as f64;
    let mean = |xs: &[f64]| xs.iter().sum::<f64>() / n;
    let error = variances.iter().sum::<f64>().sqrt() / n;
    println!("{n} club-seasons: mean square miss {:.3}, mean gate {:+.4} (error {error:.4}), hospitality {:+.4}",
        mean(&squares), mean(&misses), mean(&boxes));
    assert!((mean(&squares) - 1.0).abs() < 4.0 * (2.0 / n).sqrt() + 0.1, "{}", mean(&squares));
    assert!(mean(&misses).abs() < 4.0 * error + 0.01, "{}", mean(&misses));
    // Hospitality moves less than the gate does, so the gate's error covers its.
    assert!(mean(&boxes).abs() < 4.0 * error + 0.01, "{}", mean(&boxes));
}

/// The rule changes no crowd until a price has changed: every match of the opening season
/// draws the same with it and without.
#[test]
fn the_rule_alone_changes_no_crowd() {
    for pack in WORLDS {
        let view = |rule: bool| {
            let mut world = opened(pack, 3, None, rule);
            settle(&mut world);
            (1..=2).map(|d| serde_json::to_string(&world.crowds(None, d).unwrap()).unwrap()).collect::<Vec<_>>()
        };
        assert_eq!(view(true), view(false), "{pack}");
    }
}

/// What the rule takes for a club's income before any price is what the season's turn gives
/// it, to the penny, for every club and every move its country allows, twice over.
#[test]
fn the_base_is_what_the_turn_gives() {
    for pack in WORLDS {
        let world = opened(pack, 1, None, true);
        let (books, year) = (world.books().unwrap(), season_of(world.now));
        let turn = books.turn().unwrap();
        for (club, _) in books.ledger().clubs() {
            let opening = books.schedule_at(club, world.today()).unwrap();
            for m in &turn.moves {
                let back = turn.moves.iter().find(|b| (b.from, b.to) == (m.to, m.from)).unwrap();
                let mut schedule = opening.clone();
                for (from, to) in [(m.from, m.to), (back.from, back.to)] {
                    schedule = turn.next_schedule(&schedule, (from, to), None, None, (schedule.from, schedule.until)).unwrap();
                }
                let seasons = [m.from, m.to, m.from].into_iter().zip(year..)
                    .map(|(d, y)| (y, HashMap::from([(club, d)]))).collect();
                assert_eq!(world.matchday_base(club, year + 2, &seasons).unwrap(),
                    MATCHDAY.map(|a| i128::from(schedule.annual(a).pence())), "{pack} {club}");
            }
        }
    }
}

/// The manager's window and limits. What he sets is in thousandths of this season's price,
/// keeps the other price, can be changed until June is out, and is one command of the books.
#[test]
fn the_manager_sets_his_prices_between_april_and_june() {
    let mut world = opened(crate::ENGLAND, 1, None, true);
    let club = world.managed_club().unwrap().0 as u32;
    let year = season_of(world.now);
    assert!(world.set_ticket_prices(Some(10), None).is_err(), "in August");
    for (month, day, open) in [(3, 31, false), (4, 1, true), (6, 30, true), (7, 1, false)] {
        world.now = on(i32::from(year) + 1, month, day);
        assert_eq!(world.ticket_window().is_some(), open, "{month}-{day}");
    }
    world.now = on(i32::from(year) + 1, 5, 1);
    for (season, walk_up) in [(Some(101), None), (None, Some(-101)), (None, None)] {
        assert!(world.set_ticket_prices(season, walk_up).is_err());
    }
    assert_eq!(world.books().unwrap().policy(club, year + 1), None);
    let set = |world: &mut World, season, walk_up| world.set_ticket_prices(season, walk_up).unwrap().prices;
    assert_eq!(set(&mut world, Some(30), None), Prices { season_ticket: 1_030, walk_up: 1_000 });
    assert_eq!(set(&mut world, None, Some(-20)), Prices { season_ticket: 1_030, walk_up: 980 });
    assert_eq!(set(&mut world, Some(0), None), Prices { season_ticket: 1_000, walk_up: 980 });
    let view = world.tickets(None).unwrap();
    assert!(view.open && view.next.unwrap().by == Setter::Manager && view.prices == Prices::default());
    // This season's prices, and so its crowds, are as they were; nobody outside can set them.
    assert!(world.price_shifts(year).values().all(|&s| s == 0.0));
    let policy = Policy { club, season: year + 1, prices: Prices::default(), by: Setter::Board };
    assert!(world.finance(&Command::Prices { policy }).is_err());
    // Careers without the rule have no prices to set or show.
    let mut plain = opened(crate::ENGLAND, 1, None, false);
    plain.now = world.now;
    assert!(plain.set_ticket_prices(Some(10), None).is_err() && plain.tickets(None).is_err());
}

/// Supporters who own their club let a price rise 2% and no more, and leave alone what
/// nobody asks them to change.
#[test]
fn supporters_who_own_their_club_allow_two_per_cent() {
    let owned = |world: &World, club: TeamId| world.books().unwrap().owner(club.0 as u32).unwrap().kind == OwnerKind::FanTrust;
    let world = opened(crate::GERMANY, 1, None, true);
    let members = crate::league_clubs(crate::GERMANY).unwrap().into_iter().map(|c| c.id).find(|&c| owned(&world, c));
    let mut world = opened(crate::GERMANY, 1, members, true);
    assert!(owned(&world, world.managed_club().unwrap()));
    world.now = on(2027, 5, 1);
    assert!(world.set_ticket_prices(Some(21), None).is_err());
    assert_eq!(world.set_ticket_prices(Some(20), Some(-100)).unwrap().prices, Prices { season_ticket: 1_020, walk_up: 900 });
    assert_eq!(world.tickets(None).unwrap().board, 0);
}

/// The forecast reads prices once they are set: next season's schedule moves by what the
/// board's own table says, and the three years of cash by the same money, less the cost of
/// staging the gates and the staff's share of it.
#[test]
fn a_price_set_is_in_the_forecast() {
    let mut world = opened(crate::ENGLAND, 2, Some(TeamId(102)), true);
    world.now = on(2027, 5, 1);
    let view = world.tickets(None).unwrap();
    // Without the owner, who would make up most of what a lower price loses.
    let ahead = |world: &World| crate::finance::forecast::Forecast {
        support: None, ..world.forecast(102, super::super::CashScenario::Base).unwrap()
    };
    let still = ahead(&world);
    for change in STEPS {
        world.set_ticket_prices(Some(change), Some(change)).unwrap();
        let row = view.outlook.iter().find(|o| (o.season_change, o.walk_up_change) == (change, change)).unwrap();
        let mut schedule = world.books().unwrap().schedule_at(102, world.books().unwrap().ledger().opened(102).unwrap()).unwrap().clone();
        world.foresee_prices(102, 2026, &mut schedule).unwrap();
        for (account, pounds) in [(4210, row.season_tickets), (4200, row.gate), (4220, row.hospitality)] {
            assert!((schedule.annual(account).pence() / 100 - pounds).abs() <= 1, "{change} {account}");
        }
        assert_eq!(row.total, row.season_tickets + row.gate + row.hospitality);
        assert_eq!(row.more, row.total - view.outlook[0].total);
        // By next June the cash is up or down by the money, less at most half of it in
        // costs, whichever way it went.
        let forecast = ahead(&world);
        let june = NaiveDate::from_ymd_opt(2028, 6, 30).unwrap();
        let cash = |f: &crate::finance::forecast::Forecast| f.path(&[]).into_iter().take_while(|(d, _)| *d <= june).last().unwrap().1;
        let more = (cash(&forecast) - cash(&still)) as f64 / 100.0;
        assert!(more / row.more as f64 > 0.5 && more / row.more as f64 <= 1.0, "{change}: {more} of {}", row.more);
    }
}

/// The football regulator reads a club's plan for going down a year from now. The season
/// tickets of the season it stays up are sold at the prices set, and those of the season
/// after are that money cut by the move, as the turn will cut it. The plan and the base
/// forecast agree until then.
#[test]
fn a_price_set_goes_down_with_the_club() {
    use super::super::CashScenario::{Base, RelegationNext};
    let mut world = opened(crate::ENGLAND, 2, Some(TeamId(102)), true);
    world.now = on(2027, 5, 1);
    let cut = world.books().unwrap().turn().unwrap().moves.iter().find(|m| (m.from, m.to) == (1, 2)).unwrap().matchday;
    assert!(cut < 100);
    let sold = |world: &World, scenario| -> Vec<i128> {
        world.forecast(102, scenario).unwrap().flows.iter().filter(|f| f.what.contains("season tickets sold")).map(|f| f.amount).collect()
    };
    let plain = sold(&world, RelegationNext);
    world.set_ticket_prices(Some(80), None).unwrap();
    let (base, down) = (sold(&world, Base), sold(&world, RelegationNext));
    assert!(down[0] == base[0] && down[0] > plain[0], "{plain:?} {base:?} {down:?}");
    assert_eq!((base[1], down[1], plain[1]), (base[0], down[0] * i128::from(cut) / 100, plain[0] * i128::from(cut) / 100));
}

/// A price up loses a club people, and never more than the elasticity says, for every ground
/// in the six countries; a price down brings people, and never past the seats.
#[test]
fn every_ground_answers_a_price_within_its_elasticity() {
    let (mut fell, mut kept) = (0, 0);
    for pack in WORLDS {
        let world = opened(pack, 1, None, true);
        for (team, club) in world.sales(season_of(world.now)).unwrap().iter() {
            let sale = &club.sale;
            let still = ahead(sale, Prices::default(), 0.0);
            assert!((still.shift, still.house.drift) == (0.0, 0.0));
            let crowd = still.house.crowd(0.0);
            for change in STEPS {
                let then = ahead(sale, Prices::default().changed(change, change), 0.0);
                let least = -sale.house.elasticity * libm::log(1.0 + f64::from(change) / 1e3);
                assert!(then.shift.abs() <= least.abs() + 1e-9 && then.shift * least >= 0.0, "{pack} {team:?}: {}", then.shift);
                let now = then.house.crowd(then.shift);
                assert!((now - crowd) * least >= -1e-6 && now <= then.house.seats);
                if change == 100 {
                    fell += usize::from(now < 0.95 * crowd);
                    kept += usize::from(now > 0.99 * crowd);
                }
                let [gate, season, boxes] = then.effects();
                let price = 1.0 + f64::from(change) / 1e3;
                // As many holders at the new price, or fewer by all the elasticity: the money
                // lies between the price and the price to the power 1 − ε.
                let ends = [price, libm::pow(price, 1.0 - sale.house.elasticity)];
                assert!(season <= ends[0].max(ends[1]) + 1e-9 && season >= ends[0].min(ends[1]) - 1e-9, "{pack} {team:?} {change}: {season}");
                // Hospitality has no price of its own here: it follows demand alone.
                assert!(gate > 0.0 && (boxes - 1.0) * least >= -1e-12, "{pack} {team:?} {change}: {gate} {boxes}");
            }
        }
    }
    println!("up 10%: {fell} clubs lose a twentieth of their crowd or more, {kept} lose under a hundredth");
    assert!(fell > 100 && kept > 5);
}

/// Forty years of every club in the six countries under the greediest owner, its support
/// wandering as measured. A board closes half the gap to the price that would just fill the
/// ground (or, where it is usually short, keep it as full as usual), so its price stays
/// inside the furthest that price has been, to one step. The mean over all of them, and what
/// the crowds come to against never changing a price, are printed for the plan.
#[test]
fn no_boards_prices_run_away() {
    let step = 0.08;
    for pack in WORLDS {
        let world = opened(pack, 1, None, true);
        let year = season_of(world.now);
        let country = Season::unpriced(&world, year).unwrap().country;
        let (mut prices, mut crowds_kept, mut furthest) = (vec![], vec![], 1.0f64);
        for (&team, club) in world.sales(year).unwrap().iter() {
            let mut sale = club.sale.clone();
            let usual = sale.house.excess(0.0);
            let ease = sale.house.elasticity;
            let (mut low, mut high) = (0.0f64, 0.0f64);
            for season in year + 1..=year + 40 {
                let drift = super::super::crowds::drift(&world.rng, country, team, year, season);
                let mut house = club.sale.house.clone();
                house.visits.iter_mut().for_each(|(m, _)| *m += drift);
                house.drift = drift;
                let known = crowds::KEPT * sale.house.drift - drift;
                let change = board(&house, sale.shift + known, OwnerKind::PrivateEquity);
                let target = (usual.max(0.0) + drift + known) / ease;
                (low, high) = (low.min(target), high.max(target));
                sale = sale.next(house, sale.prices.moved(change), 0.0);
                let price = libm::log(f64::from(sale.prices.walk_up) / 1e3);
                assert!(price > low - step && price < high + step, "{pack} {team:?} {season}: {price} for {low} to {high}");
            }
            let price = f64::from(sale.prices.walk_up) / 1e3;
            furthest = furthest.max(price);
            prices.push(price);
            crowds_kept.push(sale.house.crowd(sale.shift) / sale.house.crowd(0.0));
        }
        let mean = |xs: &[f64]| xs.iter().sum::<f64>() / xs.len() as f64;
        println!("{pack}: after 40 years prices {:.3}, the dearest {furthest:.3}, crowds {:.3} of what they would be", mean(&prices), mean(&crowds_kept));
    }
}

/// Two seasons really played in England (ignored: minutes). Each club's league gates come to
/// its schedule's figure, in standard errors worked out from the closed form at the prices it
/// charged; its season tickets are earned to the penny; every club has set its prices once,
/// inside its owner's limits; and the opening season's schedule is a plain career's.
#[test]
#[ignore = "two seasons: run in release"]
fn two_seasons_of_gates_follow_the_crowds() {
    let mut world = opened(crate::ENGLAND, 5, Some(TeamId(102)), true);
    let year = season_of(world.now);
    let (mut squares, mut misses) = (vec![], vec![]);
    for season in [year, year + 1] {
        play_out(&mut world, WorkerCount::all()).unwrap();
        // Out of June: this publishes the next season and leaves its first stop.
        world.advance(Until::NextStop, WorkerCount::all()).unwrap();
        let books = world.books().unwrap();
        let sales = world.sales(season).unwrap();
        let index = CashIndex::new(&world);
        let mut gates: BTreeMap<u32, (i128, i128, usize)> = BTreeMap::new();
        for journal in books.ledger().journals() {
            let request = &journal.request;
            let mut key = request.key.split('/');
            let (Some("matchday"), Some(event), Some(_), rest) = (key.next(), key.next(), key.next(), key.next()) else { continue };
            let id = EventId(event.parse().unwrap());
            let Some(at) = world.calendar.iter().find(|e| e.id == id).map(|e| e.at) else { continue };
            if league::division_of(id).is_none() || season_of(at) != season {
                continue;
            }
            let of = |account: u16| -> i128 {
                request.lines.iter().filter(|l| l.account == account).map(|l| -i128::from(l.amount.pence())).sum()
            };
            let row = gates.entry(request.club).or_default();
            match rest {
                None => *row = (row.0 + of(4200), row.1, row.2 + 1),
                Some("tickets") => row.1 += of(4210),
                _ => {}
            }
        }
        // The opening season's first results were in before the books opened, so their gates
        // are not in them: a club is held to the games it was paid for.
        for (&club, &(gate, tickets, paid)) in &gates {
            let schedule = books.schedules().iter().filter(|s| s.club == club).nth(usize::from(season - year)).unwrap();
            let sale = &sales[&TeamId(u64::from(club))].sale;
            let games = index.games(season, club).0;
            let paid = paid as i128;
            assert!(if season == year { paid <= games && paid + 3 >= games } else { paid == games }, "{club}: {paid} of {games}");
            // To the penny, but for the opening's unearned tickets, which the pack rounds to £1,000.
            let short = i128::from(schedule.annual(4210).pence()) / games * paid - tickets;
            assert!((0..if season == year { 100_000 } else { 1 }).contains(&short), "{club}: {short}");
            let shifted = House { visits: sale.house.visits.iter().map(|&(m, s)| (m + sale.shift, s)).collect(), ..sale.house.clone() };
            let n = shifted.visits.len() as f64;
            assert_eq!(n as i128, games);
            let variance = shifted.visits.iter().map(|&(m, _)| gate_variance(&shifted, sale.sold.holders, m)).sum::<f64>() / n / paid as f64;
            let miss = gate as f64 / (i128::from(schedule.annual(4200).pence()) / games * paid) as f64 - 1.0;
            misses.push(miss);
            squares.push(miss * miss / variance);
        }
        if season > year {
            assert!(books.priced(season));
            let moved = books.ledger().clubs().filter(|&(club, _)| {
                let policy = books.policy(club, season).unwrap();
                let owner = books.owner(club).unwrap().kind;
                let p = policy.prices.walk_up;
                assert!((950..=1_083).contains(&p) && (owner.profit() > 0.0 || p == 1_000), "{policy:?} {owner:?}");
                p != 1_000
            }).count();
            println!("{moved} clubs moved their prices");
            assert!(moved > 10);
        }
    }
    let n = squares.len() as f64;
    let mean = |xs: &[f64]| xs.iter().sum::<f64>() / n;
    println!("{n} club-seasons: mean square miss {:.3}, mean gate {:+.4}", mean(&squares), mean(&misses));
    assert!((mean(&squares) - 1.0).abs() < 4.0 * (2.0 / n).sqrt() + 0.1, "{}", mean(&squares));
}

/// What a manager gets who raises both prices 10% every year (ignored diagnostic): matchday
/// income against never moving them, and the crowds, for the plan.
#[test]
#[ignore = "diagnostic"]
fn diag_a_tenth_every_year() {
    for pack in WORLDS {
        let world = opened(pack, 1, None, true);
        let mut rows: BTreeMap<bool, Vec<[f64; 6]>> = BTreeMap::new();
        for club in world.sales(season_of(world.now)).unwrap().values() {
            let mut sale = club.sale.clone();
            let (house, base) = (sale.house.clone(), [450.0, 400.0, 150.0]);
            let mut row = vec![];
            for year in 1..=10 {
                sale = sale.next(house.clone(), sale.prices.changed(100, 100), 0.0);
                if [1, 5, 10].contains(&year) {
                    row.push(sale.effects().iter().zip(base).map(|(e, b)| e * b).sum::<f64>() / 1e3);
                    row.push(house.crowd(sale.shift) / house.crowd(0.0));
                }
            }
            rows.entry(house.excess(0.0) > 0.0).or_default().push(row.try_into().unwrap());
        }
        for (over, rows) in rows {
            let mean = |k: usize| rows.iter().map(|r| r[k]).sum::<f64>() / rows.len() as f64;
            println!("{pack}, {} clubs {}: money and crowd after 1, 5 and 10 years {:.3} {:.3}, {:.3} {:.3}, {:.3} {:.3}", rows.len(),
                if over { "with more demand than seats" } else { "with seats to spare" }, mean(0), mean(1), mean(2), mean(3), mean(4), mean(5));
        }
    }
}
