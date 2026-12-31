//! `sim-cli fans`: how the supporters feel (spec 10 §5.7 and §5.8).

use std::error::Error;
use std::path::PathBuf;

use sim_core::fans::{Driver, Segment, Target};
use sim_core::{ClubFans, FansView, ProtestRow};

#[derive(clap::Args)]
pub struct FansArgs {
    career: PathBuf,
    #[arg(long, default_value = "1")]
    division: u8,
    /// One club's supporters instead, by its code.
    #[arg(long, value_name = "CODE", conflicts_with = "division")]
    club: Option<String>,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

fn segment(of: Segment) -> &'static str {
    match of {
        Segment::Holders => "Season ticket holders",
        Segment::Casual => "Casual supporters",
        Segment::Organised => "Organised groups",
    }
}

fn driver(of: Driver) -> &'static str {
    match of {
        Driver::Results => "results",
        Driver::Rivals => "derbies",
        Driver::Signings => "signings and sales",
        Driver::Prices => "ticket prices",
        Driver::Owner => "the owner",
        Driver::Honours => "how seasons ended",
        Driver::Press => "what the manager says",
    }
}

/// A protest in a few words: what they do and about whom.
fn protest(p: &ProtestRow, level: u8) -> String {
    let does = ["quiet", "banners and chants", "a march", "matches held up", "the ground blocked"][usize::from(level)];
    let about = match p.target {
        Target::Board => "ticket prices",
        Target::Owner => "the owner",
        Target::Manager => "the manager",
    };
    format!("{does}, about {about}")
}

fn division(view: &FansView) {
    println!("{}: how each club's supporters feel, the most contented first.", view.division_name);
    println!("  {:<26} {:<16} {:<16} {:<16} Protest", "", "Season tickets", "Casual", "Organised");
    for c in &view.clubs {
        let going = c.protest.as_ref().map(|p| protest(p, p.level)).unwrap_or_default();
        println!("  {:<26} {:<16} {:<16} {:<16} {going}", c.club, c.moods[0], c.moods[1], c.moods[2]);
    }
}

fn club(view: &ClubFans) {
    println!("{}: how the supporters feel.", view.club);
    for m in &view.moods {
        let trend = ["worse than a month ago", "much as a month ago", "better than a month ago"][(m.trend + 1) as usize];
        let why: Vec<String> = m.drivers.iter().map(|&(d, helps)| format!("{} ({})", driver(d), if helps { "+" } else { "-" })).collect();
        println!("  {:<22} {:<9} {trend}{}", segment(m.segment), m.mood, if why.is_empty() { String::new() } else { format!("; {}", why.join(", ")) });
    }
    if let Some(last) = view.surveys.last() {
        println!("The survey of {} had {}% of holders, {}% of casual and {}% of organised supporters happy, give or take 4.",
            last.date, last.happy[0], last.happy[1], last.happy[2]);
    }
    if view.protests.is_empty() {
        println!("Nobody has protested since the career began.");
    }
    for p in &view.protests {
        let until = p.until.map_or_else(|| "still going".into(), |d| format!("until {d}"));
        println!("  {} {until}: {}", p.from, protest(p, p.peak));
    }
}

pub fn run(args: FansArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    if args.club.is_some() {
        let view = world.club_fans(args.club.as_deref())?;
        if args.json { println!("{}", serde_json::to_string(&view)?) } else { club(&view) }
        return Ok(());
    }
    let view = world.fans(args.division)?;
    if args.json { println!("{}", serde_json::to_string(&view)?) } else { division(&view) }
    Ok(())
}
