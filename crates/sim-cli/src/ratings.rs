//! `sim-cli ratings`: what the papers make of the players, month by month (spec 05 §5.13
//! and §5.16).

use std::error::Error;
use std::path::PathBuf;

use sim_core::{Edition, EditionRow, PersonId};

use crate::{day, position_code};

#[derive(clap::Args)]
pub struct RatingsArgs {
    career: PathBuf,
    #[arg(long, default_value = "1")]
    division: u8,
    /// Every edition of one player instead.
    #[arg(long, value_name = "ID")]
    player: Option<u64>,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

fn number(edition: Option<&Edition>) -> String {
    edition.and_then(|e| e.rating).map_or_else(|| "-".into(), |r| r.to_string())
}

fn price(price: Option<sim_core::editions::Price>) -> String {
    price.map_or_else(|| "no price".into(), |p| {
        let short = |x: f64| if x >= 999_500.0 { format!("£{:.1}m", x / 1e6) } else { format!("£{:.0}k", x / 1e3) };
        format!("{} ({} to {})", short(p.middle), short(p.low), short(p.high))
    })
}

fn list(title: &str, rows: &[EditionRow]) {
    println!("{title}");
    for row in rows {
        let now = row.rating.map_or_else(|| "-".into(), |r: u8| r.to_string());
        let was = number(row.was.as_ref());
        let moved = if row.was.is_some() && was != now { format!("from {was}") } else { String::new() };
        println!("  {:<26} {:<4} {:<3} {:>2.0}  {:>2} {:<8} {}", row.name, row.club, position_code(row.position), row.age.floor(), now, moved, price(row.price));
    }
}

pub fn run(args: RatingsArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    if let Some(person) = args.player.map(PersonId) {
        let editions = world.editions_of(person)?;
        if args.json {
            println!("{}", serde_json::to_string(&editions)?);
            return Ok(());
        }
        if editions.is_empty() {
            return Err(format!("no edition has a player {}", person.0).into());
        }
        for edition in &editions {
            println!("{}  {:>2}  {}", day(edition.published), number(Some(edition)), price(edition.price));
        }
        return Ok(());
    }
    let view = world.editions(args.division)?;
    if args.json {
        println!("{}", serde_json::to_string(&view)?);
        return Ok(());
    }
    println!("{}, published {}. Ability out of 20, and what he might cost.", world.division_name(view.division), day(view.published));
    list("Best rated", &view.best);
    list("Dearest", &view.dearest);
    if !view.up.is_empty() {
        list("Up this month", &view.up);
    }
    if !view.down.is_empty() {
        list("Down this month", &view.down);
    }
    Ok(())
}
