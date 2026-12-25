//! `sim-cli crowds`: how many came (spec 07 §5.8).

use std::error::Error;
use std::path::PathBuf;

use sim_core::{ClubCrowds, ClubCrowdsView, Crowd, CrowdsView, Gate};
use sim_store::pages::thousands;

use crate::day;

#[derive(clap::Args)]
pub struct CrowdsArgs {
    career: PathBuf,
    /// The season, by the year it starts; the last with a match played by default.
    #[arg(long)]
    season: Option<u16>,
    #[arg(long, default_value = "1")]
    division: u8,
    /// One club's crowds instead, match by match, by its code.
    #[arg(long, value_name = "CODE", conflicts_with = "division")]
    club: Option<String>,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

/// What an estimated figure carries wherever it is printed.
fn mark(estimated: bool) -> &'static str {
    if estimated { "*" } else { "" }
}

const NOTE: &str = "* worked out: no source read gives this ground's capacity or the club's usual gate";

/// A match's crowd in a line.
pub fn line(crowd: &Crowd) -> String {
    let note = if crowd.estimated { " (the ground's capacity or the club's usual gate is an estimate)" } else { "" };
    format!("Attendance {} at {}, {:.0}% full{note}", thousands(crowd.crowd), crowd.ground, 100.0 * crowd.fill)
}

fn gate(gate: Option<&Gate>) -> String {
    gate.map_or_else(|| "-".into(), |g| format!("{:>7} {}", thousands(g.crowd), g.away_club))
}

fn row(club: &ClubCrowds) {
    println!("  {:<24} {:<34} {:>8} {:>7.0} {:>4.0}% {:>3}/{:<3} {:<30} {:<30}",
        club.club, club.ground, format!("{}{}", thousands(club.capacity), mark(club.capacity_estimated)),
        club.average, 100.0 * club.fill, club.full, club.matches, gate(club.best.as_ref()), gate(club.worst.as_ref()));
}

fn head() {
    println!("  {:<24} {:<34} {:>8} {:>7} {:>5} {:<7} {:<30} {:<30}",
        "", "", "seats", "average", "full", "sold out", "best", "worst");
}

fn division(view: &CrowdsView) {
    println!("{}, {}/{:02}: {} came to {} matches, {:.0} on average, {:.0}% of the seats.", view.division_name,
        view.season, (view.season + 1) % 100, view.total, view.matches, view.average, 100.0 * view.fill);
    head();
    view.clubs.iter().for_each(row);
    if view.clubs.iter().any(|c| c.capacity_estimated) {
        println!("{NOTE}");
    }
    let guessed: Vec<&str> = view.clubs.iter().filter(|c| c.usual_estimated).map(|c| c.club.as_str()).collect();
    if !guessed.is_empty() {
        println!("No source read gives these clubs' usual gates, so theirs are worked out from the ground: {}.", guessed.join(", "));
    }
}

fn club(view: &ClubCrowdsView) {
    let club = &view.club;
    println!("{}, {} ({}), season {}/{:02}", club.club, club.ground, club.town, view.season, (view.season + 1) % 100);
    println!("Seats {}{}. Came into the career with a usual gate of {} in division {}{}.",
        thousands(club.capacity), if club.capacity_estimated { " (an estimate)" } else { "" }, thousands(club.usual),
        club.usual_division, if club.usual_estimated { ", an estimate: no source read gives one" } else { "" });
    if club.matches > 0 {
        println!("League: {:.0} on average over {} matches, {:.0}% full, {} sold out.",
            club.average, club.matches, 100.0 * club.fill, club.full);
    }
    for c in &view.matches {
        println!("  {}  {:<52} {:>7} {:>4.0}%  {}", day(c.kickoff), format!("{} v {}", c.home_club, c.away_club),
            thousands(c.crowd), 100.0 * c.fill,
            [c.round.unwrap_or_default(), if c.neutral { c.ground.as_str() } else { "" }].join(" ").trim());
    }
}

pub fn run(args: CrowdsArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    if args.club.is_some() {
        let view = world.club_crowds(args.club.as_deref(), args.season)?;
        if args.json { println!("{}", serde_json::to_string(&view)?) } else { club(&view) }
        return Ok(());
    }
    let view = world.crowds(args.season, args.division)?;
    if args.json { println!("{}", serde_json::to_string(&view)?) } else { division(&view) }
    Ok(())
}
