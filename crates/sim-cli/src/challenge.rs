//! `sim-cli challenge`: what a career set out to do and how it stands (spec 10 §5.12).

use std::error::Error;
use std::path::PathBuf;

use sim_store::pages::words;

#[derive(clap::Args)]
pub struct ChallengeArgs {
    career: PathBuf,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: ChallengeArgs) -> Result<(), Box<dyn Error>> {
    let page = sim_store::load(&args.career)?.world.challenge()?.map(words::challenge);
    if args.json {
        println!("{}", serde_json::to_string_pretty(&page)?);
        return Ok(());
    }
    let Some(page) = page else {
        println!("This career set out to do nothing in particular; `sim-cli new --challenge` gives one something to do.");
        return Ok(());
    };
    println!("{}: {}", page.title, page.about);
    println!("{}", page.line);
    match &page.view.at {
        Some(day) => println!("Settled on {day}."),
        None => println!("You have until {}.", page.view.until),
    }
    Ok(())
}
