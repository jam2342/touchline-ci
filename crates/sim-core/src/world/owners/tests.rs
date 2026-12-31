use super::*;
use crate::finance::owner::OwnerKind;
use crate::world::market::tests::career_in;
use crate::{Until, WorkerCount};

fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

fn selling(pack: &str, seed: u64) -> World {
    let team = crate::synthetic_pack(pack).unwrap().clubs[0].club;
    let mut world = career_in(pack, seed, TeamId(u64::from(team)));
    world.enable_owners().unwrap();
    world
}

/// Run only the sales of clubs, from the day the career opens to `until`.
fn trade(world: &mut World, until: NaiveDate) {
    let mut day = world.now().to_london().date();
    let index = CashIndex::new(world);
    while day < until {
        world.trade_clubs(day, &index).unwrap();
        day = day.succ_opt().unwrap();
    }
}

#[test]
fn owners_need_boards_that_approve_wages() {
    let mut bare = World::new_league(crate::ENGLAND, 3, TeamId(102), crate::v2::career::MatchEngine::V2).unwrap();
    assert!(bare.enable_owners().unwrap_err().to_string().contains("--budgets enforce"));
    assert!(bare.owners().is_err());
    let world = selling(crate::ENGLAND, 3);
    let clubs: Vec<u64> = world.owners().unwrap().clubs.iter().map(|c| u64::from(c.club)).collect();
    assert_eq!(clubs, world.matchday().unwrap().clubs.keys().map(|t| t.0).collect::<Vec<_>>());
}

/// Three years of every English club with nothing else going on. The clubs put up for sale
/// are a sum of draws of known chance, so their number lies within four standard deviations
/// of the chances' sum, and what they sell for and to whom follows the rules.
#[test]
fn clubs_are_sold_as_often_as_their_owners_hazards_say() {
    let mut world = selling(crate::ENGLAND, 5);
    let index = CashIndex::new(&world);
    let (mut mean, mut variance, mut listed) = (0.0, 0.0, 0);
    let mut day = world.now().to_london().date();
    while day < d(2029, 7, 1) {
        world.trade_clubs(day, &index).unwrap();
        if day.day() == 1 {
            let books = world.books().unwrap();
            for (club, owner) in books.owners() {
                let new = books.listing(club).is_some_and(|l| l.since == day);
                // Whoever was for sale already had no draw today.
                if books.listing(club).is_some() && !new {
                    continue;
                }
                let years = world.years_owned(club, owner, day);
                let put_in: i128 = books.funding(club).iter().map(|(_, a)| a).sum();
                let fatigue = owner.tolerance().map_or(0.0, |t| put_in as f64 / t);
                let late = books.due_by(day - Months::new(1)).any(|o| o.club == club && watched(o).is_some());
                let p = rules::monthly(rules::hazard(owner.kind, years, fatigue, late));
                (mean, variance, listed) = (mean + p, variance + p * (1.0 - p), listed + u32::from(new));
            }
        }
        day = day.succ_opt().unwrap();
    }
    assert!((f64::from(listed) - mean).abs() < 4.0 * variance.sqrt(), "{listed} for {mean:.1} ± {:.1}", variance.sqrt());
    let books = world.books().unwrap();
    let sold = books.owner_changes();
    assert!(sold.len() > 5, "{}", sold.len());
    for change in sold {
        let price = i128::from(change.price.unwrap().pence());
        assert!(rules::can_pay(&change.to, price, 0) && change.to.kind != OwnerKind::FanTrust, "{change:?}");
    }
    assert_eq!(world.seats, world.seats_in_books());
    assert_eq!(rules::seats(books.log()), world.seats);
    // The new owner has his say over the manager eight days after the sale, not before.
    let change = sold[0];
    let team = TeamId(u64::from(change.club));
    let on = |day: NaiveDate| SimInstant::from_london(day.and_hms_opt(6, 0, 0).unwrap()).single().unwrap();
    let ambition = |day| world.owner_at(team, on(day)).ambition;
    assert_eq!(ambition(change.date + Days::new(7)), world.owner(team).ambition);
    assert_eq!(ambition(change.date + Days::new(8)), f64::from(change.to.ambition) / 1000.0);
}

#[test]
fn germanys_members_keep_their_clubs() {
    let mut world = selling(crate::GERMANY, 5);
    trade(&mut world, d(2031, 7, 1));
    let view = world.owners().unwrap();
    assert!(view.sold.is_empty() && view.clubs.iter().all(|c| c.sale.is_none()));
}

/// Two seasons under the sackings rule, stop by stop and in one go: the same clubs are sold
/// on the same days, and their new boards sack the same managers.
#[test]
#[ignore = "plays four seasons"]
fn two_seasons_of_sales_skip_and_rebuild_exactly() {
    let end = SimInstant::from_london(d(2028, 8, 1).and_hms_opt(12, 0, 0).unwrap()).single().unwrap();
    let run = |until: Until, workers: WorkerCount| {
        let engine = crate::v2::career::MatchEngine::V2;
        let mut world = World::new_league(crate::ENGLAND, 5, TeamId(102), engine).unwrap();
        let systems = crate::Systems { contracts: true, development: true, ..crate::Systems::new_career(engine) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&crate::synthetic_pack(crate::ENGLAND).unwrap()).unwrap();
        world.enable_spending().unwrap();
        world.enable_market().unwrap();
        world.enable_staff().unwrap();
        world.enable_owners().unwrap();
        while world.now() < end {
            if let Some(view) = world.matchday_view().ok().flatten()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            if world.advance(until, workers).is_err() {
                break;
            }
        }
        world
    };
    let (mut whole, steps) = (run(Until::FullTime, WorkerCount::all()), run(Until::NextStop, WorkerCount::ONE));
    assert_eq!(whole.now(), steps.now());
    assert!(!whole.owners().unwrap().sold.is_empty());
    assert_eq!(whole.owners().unwrap(), steps.owners().unwrap());
    assert_eq!(whole.state_hash(), steps.state_hash());
    assert_eq!(whole.seats, whole.seats_in_books());
    // The boards replayed from nothing sack the same men.
    let played = whole.managers.as_ref().unwrap().changes.clone();
    whole.managers = None;
    let history = whole.history();
    whole.review_boards_until(whole.now(), &history).unwrap();
    assert_eq!(whole.managers.as_ref().unwrap().changes, played);
}
