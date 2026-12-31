//! `sim-cli managers`: who manages every club, who is out of work and what each of them
//! has done, in a career whose managers are people (board model 4).

use std::error::Error;
use std::path::Path;

use sim_core::{ManagerChange, ManagerRow, World};
use sim_store::pages::words;

use crate::day;

pub fn run(career: &Path, person: Option<u32>, free: bool) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(career)?.world;
    if let Some(person) = person {
        show(&world.manager(person)?);
        return Ok(());
    }
    let view = world.managers()?;
    if !free {
        println!("{:<5} {:<24} {:>5}  {:<26} {:>3} {:>4}  since", "div", "club", "", "manager", "age", "rep");
        for row in &view.clubs {
            let division = row.division.map_or_else(|| "-".into(), |d| d.to_string());
            let Some(m) = &row.manager else {
                println!("{division:<5} {:<24} {:>5}  you", row.name, "");
                continue;
            };
            println!(
                "{division:<5} {:<24} {:>5}  {:<26} {:>3} {:>4.0}  {}{}",
                row.name, m.person, m.name, m.age, m.reputation, since(m),
                match (row.caretaker_until, &row.package) {
                    (Some(until), _) => format!(" (caretaker until {})", day(until)),
                    (None, Some(p)) => format!("  {} a year to {}, {} to sack", words::short(p.yearly), day(p.until), words::short(p.payoff)),
                    (None, None) => String::new(),
                }
            );
        }
        println!();
    }
    println!("Out of work");
    for m in &view.free {
        let last = m.career.iter().rev().find(|s| !s.caretaker).map_or_else(String::new, |s| format!(", last at {}", s.code));
        println!("  {:>5}  {:<26} {:>3} {:>4.0}  since {}{last}", m.person, m.name, m.age, m.reputation, since(m));
    }
    Ok(())
}

fn since(m: &ManagerRow) -> String {
    m.since.map_or_else(|| "before the career".into(), day)
}

fn show(m: &ManagerRow) {
    println!("{} ({}, {}): {}. Reputation {:.1}.", m.name, m.nation, m.age, words::work(m), m.reputation);
    if m.before > 0 {
        println!("  {} league matches as a manager before this career", m.before);
    }
    for s in &m.career {
        println!(
            "  {:<4} {} – {:<10}  {:>3} league games  {:.2} points a game (expected {:.2}){}",
            s.code, s.from.map_or_else(|| "before".into(), day), s.to.map_or_else(|| "now".into(), day),
            s.games, s.points_per_game, s.expected_per_game,
            match s.ended {
                _ if s.caretaker => "  caretaker".to_string(),
                Some(cause) => format!("  {}{}", words::left(Some(cause)),
                    words::parting(Some(cause), s.parting).map_or_else(String::new, |money| format!(", {money}"))),
                None => String::new(),
            }
        );
    }
}

/// A change of manager in names, where they have them.
pub fn change(world: &World, change: &ManagerChange) -> Option<String> {
    let name = |who: Option<u32>| who.map(|id| world.manager_called(id).unwrap_or_else(|| "you".into()));
    let who = name(change.who)?;
    let next = match name(change.next) {
        Some(next) => format!("{next} from {}", day(change.appointed)),
        None => format!("new manager from {}", day(change.appointed)),
    };
    Some(format!("{who} {} after {} league games (board {:.0}); {next}", words::left(change.cause), change.games, change.confidence))
}
