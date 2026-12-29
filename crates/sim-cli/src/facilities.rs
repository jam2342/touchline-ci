//! `sim-cli facilities`: a club's training ground and academy (spec 09 §5.1 and §5.7), and what
//! the manager wants built.

use std::error::Error;
use std::path::PathBuf;

use sim_core::FacilitiesView;
use sim_core::finance::works::Site;
use sim_store::pages::money;
use sim_store::{FacilityAction, FacilityCommand};

#[derive(clap::Args)]
pub struct FacilitiesArgs {
    career: PathBuf,
    /// Another club, by its code.
    #[arg(long, value_name = "CODE", conflicts_with_all = ["lean", "build"])]
    club: Option<String>,
    /// The academy's part of what the board gives the two each September, in percent.
    #[arg(long, value_name = "PERCENT", value_parser = clap::value_parser!(u16).range(0..=100), conflicts_with = "build")]
    lean: Option<u16>,
    /// Put some of your squad budget into one of them now; it opens in ten months.
    #[arg(long, value_enum, requires = "amount")]
    build: Option<Building>,
    /// How much, in pounds.
    #[arg(long, value_name = "POUNDS", requires = "build")]
    amount: Option<i64>,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum Building {
    Training,
    Academy,
}

/// A place in words the table and the prose share.
fn place(n: usize) -> String {
    let end = match (n % 10, n % 100) {
        (1, x) if x != 11 => "st",
        (2, x) if x != 12 => "nd",
        (3, x) if x != 13 => "rd",
        _ => "th",
    };
    format!("{n}{end}")
}

fn show(v: &FacilitiesView) {
    println!("{} ({})", v.name, v.club);
    for s in &v.sites {
        // Before anybody has built, everybody is first.
        let place = if s.growth == 0.0 && s.place == 1 { "level with the rest".into() } else { format!("{} of {}", place(s.place), s.of) };
        println!(
            "  {:16} {:.2} of what is usual for the club's size; {place}. Growth {:+.1}% against the usual club, {:+.1}% a year from now.",
            s.title, s.stock, 100.0 * s.growth, 100.0 * s.coming,
        );
    }
    if let Some(category) = v.category {
        println!("  The academy is Category {category}.");
    }
    for c in &v.changes {
        println!("    {}/{:02}: Category {} to {}", c.season, (c.season + 1) % 100, c.from, c.to);
    }
    println!(
        "{:.0}% of what the board gives the two each September goes to the academy{}.",
        f64::from(v.leaning) / 10.0, if v.said { ", as you asked" } else { "" },
    );
    if v.ours && v.most == 0 {
        println!("The board has no money for projects of yours now.");
    } else if v.ours {
        println!("The board would let you put up to {} of your squad budget into them now.", money(v.most.unsigned_abs()));
    }
    if v.built.is_empty() {
        println!("Nothing has been built since the career began.");
        return;
    }
    println!("{:12} {:>12} {:>12}  {:12}", "paid", "training", "academy", "opens");
    for w in &v.built {
        println!(
            "{:12} {:>12} {:>12}  {:12}{}",
            w.date.to_string(), money(w.training.unsigned_abs()), money(w.academy.unsigned_abs()), w.opens.to_string(),
            if w.asked { "  you asked for it" } else { "" },
        );
    }
}

pub(crate) fn run(args: FacilitiesArgs) -> Result<(), Box<dyn Error>> {
    let action = match (args.lean, args.build, args.amount) {
        (Some(percent), ..) => Some(FacilityAction::Lean { academy: percent * 10 }),
        (None, Some(site), Some(pounds)) => Some(FacilityAction::Build {
            site: match site {
                Building::Training => Site::Training,
                Building::Academy => Site::Academy,
            },
            pounds,
        }),
        _ => None,
    };
    let career = sim_store::load(&args.career)?;
    if let Some(action) = action {
        let (_, works) = sim_store::facilities(&args.career, FacilityCommand::new(action, career.revision)?)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&works)?);
        } else {
            println!("{}", sim_store::pages::facilities(action, works.as_ref()));
        }
        return Ok(());
    }
    let view = career.world.facilities(args.club.as_deref())?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&view)?);
    } else {
        show(&view);
    }
    Ok(())
}
