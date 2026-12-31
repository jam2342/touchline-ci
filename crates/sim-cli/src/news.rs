//! `sim-cli news`: what happened, the newest day and the biggest story first (spec 10 §5.1).

use std::error::Error;
use std::path::PathBuf;

use sim_core::NewsAsk;
use sim_core::news::Band;
use sim_store::pages::stories;

#[derive(clap::Args)]
pub struct NewsArgs {
    career: PathBuf,
    /// How many days to read.
    #[arg(long, default_value = "7")]
    days: u16,
    /// How many days ago the last of them was.
    #[arg(long, default_value = "0")]
    back: u16,
    /// Only one club's news, by its code.
    #[arg(long, value_name = "CODE")]
    club: Option<String>,
    /// The smallest news to show.
    #[arg(long, value_enum, default_value = "item")]
    least: Least,
    /// The stories as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Least {
    Item,
    Story,
    Headline,
}

pub fn run(args: NewsArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    let least = match args.least {
        Least::Item => Band::Item,
        Least::Story => Band::Story,
        Least::Headline => Band::Headline,
    };
    let stories = stories(&world, NewsAsk { days: args.days, back: args.back, club: args.club.as_deref(), least })?;
    if args.json {
        println!("{}", serde_json::to_string(&stories)?);
        return Ok(());
    }
    if stories.is_empty() {
        println!("Nothing worth a line in the paper.");
    }
    let mut last = String::new();
    for story in stories {
        let day = crate::day(story.row.at);
        if day != last {
            println!("{day}");
            last = day;
        }
        println!("  {:>3.0}  {}{}{}", story.row.importance, story.headline, if story.line.is_empty() { "" } else { ". " }, story.line);
    }
    Ok(())
}
