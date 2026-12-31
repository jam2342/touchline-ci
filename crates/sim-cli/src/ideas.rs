//! `sim-cli ideas`: who uses the idea families, what the clubs make of them and who has
//! rehearsed the answers, in a career with the ideas rule (spec 03 §5.11-§5.15).

use std::error::Error;
use std::path::PathBuf;

use sim_core::v2::ideas::Idea;
use sim_store::pages::{idea_name as name, idea_stage as stage};

use crate::day;

#[derive(clap::Args)]
pub struct IdeasArgs {
    career: PathBuf,
    #[arg(long, default_value = "1")]
    division: u8,
    /// Every time a club took an idea up, cut it back or dropped it.
    #[arg(long)]
    history: bool,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: IdeasArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    let view = world.ideas_view().ok_or("this career has no ideas rule (new --ideas)")?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&view)?);
        return Ok(());
    }
    let rows: Vec<_> = view.rows.iter().filter(|r| r.division == args.division).collect();
    if args.history {
        for change in &view.changes {
            let Some(row) = rows.iter().find(|r| r.team == change.team) else { continue };
            println!(
                "{}  {:<26} {:<14} {} to {}{}  ({:+.4} xG a time)",
                day(change.at), row.name, name(change.idea), stage(change.from), stage(change.to),
                if change.brought { ", with a new manager" } else { "" }, change.worth,
            );
        }
        return Ok(());
    }
    for idea in Idea::ALL {
        let i = idea as usize;
        println!("{} (worth a club's hours from {:+.4} xG a time)", name(idea), view.least[i]);
        println!(
            "  {:<26} {:<10} {:>6} {:>8} {:>7} {:>16} {:>9}",
            "CLUB", "NOW", "SHARE", "USED", "MET", "WORTH A TIME", "ANSWER",
        );
        let mut order = rows.clone();
        order.sort_by_key(|row| std::cmp::Reverse(row.ideas[i].share));
        for row in order {
            let s = &row.ideas[i];
            let met = if s.seen.used > 0.0 { 100.0 * s.seen.met / s.seen.used } else { 0.0 };
            println!(
                "  {:<26} {:<10} {:>5}% {:>8.0} {:>6.0}% {:>+9.4} ±{:.4} {:>8.0}%",
                row.name, stage(s.stage), s.share, s.seen.used, met, s.belief.worth, s.belief.error,
                100.0 * s.answer,
            );
        }
    }
    Ok(())
}
