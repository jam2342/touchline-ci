//! `sim-cli awards` and `sim-cli profile`: a division's awards, and what anybody can know
//! of a player.

use std::error::Error;
use std::path::{Path, PathBuf};

use sim_core::awards::Slot;
use sim_core::{AwardsView, Named, NamedManager, PersonId};

use crate::{day, position_code};

#[derive(clap::Args)]
pub struct AwardsArgs {
    career: PathBuf,
    /// The season, by the year it starts; the last the division played in by default.
    #[arg(long)]
    season: Option<u16>,
    #[arg(long, default_value = "1")]
    division: u8,
    /// Every team of the week, not only the last.
    #[arg(long)]
    weeks: bool,
    /// What a player has won instead.
    #[arg(long, value_name = "ID", conflicts_with_all = ["season", "weeks"])]
    player: Option<u64>,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

fn place(slot: Slot) -> &'static str {
    match slot {
        Slot::Goalkeeper => "GK",
        Slot::FullBack => "FB",
        Slot::CentreBack => "CB",
        Slot::Midfield => "MF",
        Slot::Wide => "W",
        Slot::Striker => "ST",
    }
}

fn poll(title: &str, named: &[Named]) {
    println!("  {title}");
    for (k, n) in named.iter().enumerate() {
        let f = &n.figures;
        println!("    {} {:<24} {:<24} {:<2} {:>4.0}%  {} goals in {}, marks {:.2}, grade {:.2}",
            k + 1, n.name, n.club, place(n.slot), 100.0 * n.share, f.goals, f.matches, f.mark, f.grade);
    }
}

fn managers(title: &str, named: &[NamedManager]) {
    println!("  {title}");
    for (k, n) in named.iter().enumerate() {
        // The caretaker's or manager's name, where they have one.
        let who = n.name.as_ref().map_or_else(|| n.club.clone(), |name| format!("{name} ({})", n.club));
        println!("    {} {who:<24} {:>4.0}%  {:.0} points from {} against {:.1} expected{}",
            k + 1, 100.0 * n.share, n.points, n.matches, n.expected, if n.yours { "  (you)" } else { "" });
    }
}

fn side(team: &[Named]) {
    for (slot, _) in sim_core::awards::ELEVEN {
        let there: Vec<String> = team.iter().filter(|n| n.slot == slot).map(|n| format!("{} ({})", n.name, n.club)).collect();
        println!("    {:<2} {}", place(slot), there.join(", "));
    }
}

fn count(title: &str, named: &[Named]) {
    let list: Vec<String> = named.iter().map(|n| format!("{} {} ({})", n.name, n.share, n.club)).collect();
    println!("{title}: {}", if list.is_empty() { "nobody yet".into() } else { list.join(", ") });
}

fn show(view: &AwardsView, weeks: bool) {
    println!("Season {}/{:02}, division {}", view.season, (view.season + 1) % 100, view.division);
    if let Some(over) = &view.over {
        println!("Awards of the season, given {}", day(over.published));
        poll("Players' Player of the Year", &over.player);
        poll("Young Player of the Year", &over.young);
        poll("Writers' Footballer of the Year", &over.writers);
        managers("Manager of the Year", &over.manager);
        println!("  Team of the Year");
        side(&over.team);
    }
    for month in &view.months {
        println!("{}-{:02}, given {}", month.year, month.month, day(month.published));
        poll("Player of the Month", &month.player);
        poll("Young Player of the Month", &month.young);
        managers("Manager of the Month", &month.manager);
    }
    let skip = if weeks { 0 } else { view.weeks.len().saturating_sub(1) };
    for week in &view.weeks[skip..] {
        println!("Team of the Week, {}", day(week.published));
        side(&week.team);
    }
    count("Goals", &view.scorers);
    count("Clean sheets", &view.keepers);
}

pub fn run(args: AwardsArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    if let Some(player) = args.player {
        let honours = world.honours(PersonId(player))?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&honours)?);
        } else if honours.is_empty() {
            println!("Nothing yet.");
        }
        for h in honours.iter().filter(|_| !args.json) {
            println!("{}  {:<32} {} ({}/{:02}, division {})", day(h.published), h.award, h.club, h.season, (h.season + 1) % 100, h.division);
        }
        return Ok(());
    }
    let view = world.awards(args.season, args.division)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&view)?);
    } else {
        show(&view, args.weeks);
    }
    Ok(())
}

pub fn profile(career: &Path, player: u64, json: bool) -> Result<(), Box<dyn Error>> {
    let view = sim_store::load(career)?.world.profile(PersonId(player))?;
    if json {
        println!("{}", serde_json::to_string_pretty(&view)?);
        return Ok(());
    }
    println!("{} · {} · {} · {:.0} years old", view.name, view.club, position_code(view.position), view.age.floor());
    println!("Public level {:.1} of 20", view.level);
    let known = |k: usize| view.recognition.get(k).map_or(0.0, |(_, r)| *r);
    println!("Recognition {:.0} of 100 (from {:.0} on {}), attention {:+.1}",
        known(view.recognition.len() - 1), known(0), day(view.recognition[0].0), view.attention);
    if let Some(s) = &view.season {
        println!("{}/{:02}, division {}: {} minutes, mostly at {}", s.season, (s.season + 1) % 100, s.division, s.minutes, place(s.slot));
        if s.field == 0 {
            println!("  Too few minutes to compare.");
        }
        for p in &s.percentiles {
            println!("  {:<32} {:>6.2}  better than {:.0}% of {} there", p.stat, p.value, p.percentile, s.field);
        }
    }
    for h in &view.honours {
        println!("  {}  {}, {}", day(h.published), h.award, h.club);
    }
    Ok(())
}
