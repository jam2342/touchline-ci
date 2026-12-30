//! `sim-cli youth`: the academy's boys, what its head would do with them and the manager's
//! word, in a career with the youth rule.

use std::error::Error;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use sim_core::PersonId;
use sim_core::youth::Step;

use crate::scouting::range;
use crate::{day, position_code};

#[derive(Subcommand)]
pub enum YouthCommand {
    /// The boys of your academy, or as much as anyone knows of another club's.
    Show {
        career: PathBuf,
        /// A club, by code.
        #[arg(long)]
        club: Option<String>,
        /// The academy as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Offer a boy a scholarship (under-16, in December) or a professional contract (in
    /// May). The board has the last word on a contract.
    Offer(Boy),
    /// Keep an under-17 for the second year of his scholarship.
    Extend(Boy),
    /// Let a boy go at his next review.
    Release(Boy),
}

#[derive(clap::Args)]
pub struct Boy {
    career: PathBuf,
    /// His id (`youth show`).
    #[arg(long)]
    player: u64,
}

fn word(step: Step) -> &'static str {
    match step {
        Step::Offer => "offer",
        Step::Extend => "extend",
        Step::Release => "release",
    }
}

pub(crate) fn run(command: YouthCommand) -> Result<(), Box<dyn Error>> {
    match command {
        YouthCommand::Show { career, club, json } => show(&career, club.as_deref(), json),
        YouthCommand::Offer(boy) => say(boy, Step::Offer),
        YouthCommand::Extend(boy) => say(boy, Step::Extend),
        YouthCommand::Release(boy) => say(boy, Step::Release),
    }
}

fn say(boy: Boy, step: Step) -> Result<(), Box<dyn Error>> {
    let career = sim_store::load(&boy.career)?;
    let view = career.world.youth(None)?;
    let command = sim_store::YouthCommand::new(PersonId(boy.player), step, career.revision)?;
    sim_store::youth(&boy.career, command)?;
    let row = view.boys.iter().find(|b| b.person.0 == boy.player).ok_or("no such boy")?;
    println!("{}: {}", row.name, sim_store::pages::youth(step));
    if let Some(review) = row.review {
        println!("The review is on {}. You can change your mind until then.", day(review));
    }
    Ok(())
}

fn show(career: &Path, club: Option<&str>, json: bool) -> Result<(), Box<dyn Error>> {
    let view = sim_store::load(career)?.world.youth(club)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&view)?);
        return Ok(());
    }
    print!("{}'s academy: category {}, {} hours' coaching a week at 15 and {} for scholars, {} scholarships a year", view.club, view.category, view.hours.0, view.hours.1, view.places);
    println!("{}.", view.head.map(|name| format!(", under {name}")).unwrap_or_default());
    println!("Scholarships are decided on {}, professional contracts on {}.", day(view.winter), day(view.summer));
    println!("Levels are out of 20 and never certain: {}.", if view.ours {
        "each range is right four times in five by your coaches' reckoning"
    } else {
        "these are what anyone watching youth football would say"
    });
    println!("PEAK and CHANCE (good enough for this first team) are for a boy who plays every week. Few do.");
    let mut under = 0;
    for b in &view.boys {
        if b.under != under {
            under = b.under;
            println!("\nUNDER {under}\n{:<14} {:<26} {:<4} {:<4} {:<10} {:>6} {:>6} {:>7}  ADVICE", "ID", "NAME", "POS", "NAT", "BORN", "LEVEL", "PEAK", "CHANCE");
        }
        println!(
            "{:<14} {:<26} {:<4} {:<4} {:<10} {:>6} {:>6} {:>6.0}%  {}{}{}",
            b.person.0, b.name, position_code(b.position), b.nation, b.born, range(b.level),
            format!("{:.0}-{:.0}", b.peak.low, b.peak.high), 100.0 * b.chance,
            b.order.map(|step| format!("[you: {}] ", word(step))).unwrap_or_default(),
            b.advice.map(|step| format!("{}: ", word(step))).unwrap_or_default(), b.why,
        );
    }
    if let Some(next) = view.coming {
        let signed = |v: sim_core::scouting::View| {
            let reach = sim_core::scouting::EIGHTY * v.sd;
            format!("{:+.1} to {:+.1}", v.mean - reach, v.mean + reach)
        };
        println!("\nNEXT YEAR: {} boys join on {}. Your recruiters put the year at {} points against a usual one here.", next.boys, day(next.joins), signed(next.year));
        println!("The one they talk about most is a {} born on {}: {} points against the usual boy.", position_code(next.position), next.born, signed(next.best));
    }
    Ok(())
}
