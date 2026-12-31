//! `sim-cli scout`: the manager's scouts, their orders and what they make of other clubs'
//! players, in a career with the scouting rule.

use std::error::Error;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use sim_core::scouting::{Peak, Task, View};
use sim_core::{PersonId, Prospect, ScoutReport, World};
use sim_store::ScoutAction;

use crate::transfers::money;
use crate::{day, position_code, thousands};

#[derive(Subcommand)]
pub enum ScoutCommand {
    /// Your scouts and what each is doing.
    Show { career: PathBuf },
    /// Send a scout to watch a player, a club or a division from now on. He sees one match
    /// a day at most and files every Monday.
    Send {
        career: PathBuf,
        /// The scout's number (`scout show`).
        #[arg(long)]
        scout: u8,
        #[command(flatten)]
        whom: Whom,
        /// How many matches to give a player or a club.
        #[arg(long, default_value = "3")]
        matches: u8,
    },
    /// Everything your club knows about another club's player.
    Report {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        /// The report as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Players your scouts have seen lately who might get into your side.
    Recommend { career: PathBuf },
    /// Your shortlist. Add a player with `--add` or take him off with `--drop`.
    Shortlist {
        career: PathBuf,
        #[arg(long, value_name = "PLAYER", conflicts_with = "drop")]
        add: Option<u64>,
        #[arg(long, value_name = "PLAYER")]
        drop: Option<u64>,
    },
}

#[derive(clap::Args)]
#[group(required = true, multiple = false)]
pub struct Whom {
    /// Another club's player, by id.
    #[arg(long)]
    player: Option<u64>,
    /// A club, by code.
    #[arg(long)]
    club: Option<String>,
    /// A division: 1 is the top.
    #[arg(long)]
    division: Option<u8>,
}

/// The range a level is in four times out of five.
pub(crate) fn range(view: View) -> String {
    let (low, high) = view.range();
    let (low, high) = (low.round() as u8, high.round() as u8);
    if low == high { low.to_string() } else { format!("{low}-{high}") }
}

fn band(peak: Peak) -> String {
    format!("{:.0}-{:.0}", peak.low, peak.high)
}

fn act(career: &Path, action: ScoutAction) -> Result<World, Box<dyn Error>> {
    let revision = sim_store::load(career)?.revision;
    Ok(sim_store::scout(career, sim_store::ScoutCommand::new(action, revision)?)?.world)
}

pub(crate) fn run(command: ScoutCommand) -> Result<(), Box<dyn Error>> {
    match command {
        ScoutCommand::Show { career } => show(&sim_store::load(&career)?.world)?,
        ScoutCommand::Send { career, scout, whom, matches } => {
            let task = match (whom.player, whom.club, whom.division) {
                (Some(player), ..) => Task::Player { person: PersonId(player), matches },
                (_, Some(code), _) => {
                    let world = sim_store::load(&career)?.world;
                    let state = world.matchday().ok_or("this career has no squads")?;
                    let club = state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(&code)).ok_or_else(|| format!("unknown club {code}"))?;
                    Task::Club { team: club.id, matches }
                }
                (.., division) => Task::Division { division: division.expect("clap asks for one") },
            };
            show(&act(&career, ScoutAction::Order { scout, task })?)?;
        }
        ScoutCommand::Report { career, player, json } => {
            let report = sim_store::load(&career)?.world.scout_report(PersonId(player))?;
            if json { println!("{}", serde_json::to_string_pretty(&report)?) } else { print(&report) }
        }
        ScoutCommand::Recommend { career } => {
            let rows = sim_store::load(&career)?.world.recommended()?;
            if rows.is_empty() {
                println!("Your scouts have seen nobody in the last ninety days who might get into your side.");
            } else {
                prospects(&rows);
            }
        }
        ScoutCommand::Shortlist { career, add, drop } => {
            let world = match (add, drop) {
                (Some(player), _) => act(&career, ScoutAction::Shortlist { person: PersonId(player), on: true })?,
                (_, Some(player)) => act(&career, ScoutAction::Shortlist { person: PersonId(player), on: false })?,
                _ => sim_store::load(&career)?.world,
            };
            let rows = world.shortlisted()?;
            if rows.is_empty() { println!("Nobody is on your shortlist.") } else { prospects(&rows) }
        }
    }
    Ok(())
}

fn show(world: &World) -> Result<(), Box<dyn Error>> {
    println!("{:>2}  {:<26} {:>8} {:<5} {}", "no", "scout", "judgement", "knows", "doing");
    let state = world.matchday().ok_or("this career has no squads")?;
    for row in world.scouts()? {
        let doing = match row.task {
            None => format!("a match a week in division {}", row.cover),
            Some(Task::Division { division }) => format!("a match a week in division {division}, on your orders"),
            Some(Task::Player { person, matches }) => {
                let name = state.players.get(&person).map_or("a player", |p| p.name.as_str());
                format!("watching {name} ({}): {} of {matches} matches", person.0, row.watched)
            }
            Some(Task::Club { team, matches }) => {
                let name = state.clubs.get(&team).map_or("a club", |c| c.name.as_str());
                format!("watching {name}: {} of {matches} matches", row.watched)
            }
        };
        println!("{:>2}  {:<26} {:>8.0} {:<5} {doing}", row.scout.number, row.name, row.scout.judgement, position_code(row.scout.kind));
    }
    println!("They file on Mondays. A scout who has finished goes back to his division.");
    Ok(())
}

fn prospects(rows: &[Prospect]) {
    println!(
        "{:>13}  {:<26} {:<4} {:>4} {:>4} {:>5} {:>5} {:>6} {:>6} {:>8} {:>9} {:<10}  {}",
        "id", "player", "club", "best", "age", "level", "peak", "starts", "in time", "usual", "£ a week", "contract", "seen by"
    );
    for p in rows {
        println!(
            "{:>13}  {:<26} {:<4} {:>4} {:>4.1} {:>5} {:>5} {:>5.0}% {:>6.0}% {:>8} {:>9} {:<10}  {}",
            p.person.0, p.name, p.club, p.place, p.age, range(p.level), band(p.peak), 100.0 * p.starts, 100.0 * p.becomes,
            money(p.usual), thousands(p.weekly), p.until,
            p.scout.as_ref().map_or_else(|| "nobody yet".into(), |s| {
                format!("{}, {} match{}, last {}", s.name, s.matches, if s.matches == 1 { "" } else { "es" }, day(s.last))
            }),
        );
    }
    println!("Levels hold four times out of five and peaks half the time. \"Starts\" is the chance he is good enough for your side now, and \"in time\" that he will be.");
}

fn print(r: &ScoutReport) {
    println!("{} ({}), {} at {}, {:.1} years old", r.name, r.person.0, r.place, r.club, r.age);
    println!(
        "Level {} (middle {:.1}). The public would say {}. At his best from here on he should reach {}.",
        range(r.level), r.level.mean, range(r.public), band(r.peak),
    );
    for (name, view) in &r.skills {
        println!("  {name:<24} {:>5}", range(*view));
    }
    if r.scouts.is_empty() {
        println!("None of your scouts has seen him.");
    }
    for s in &r.scouts {
        println!("{} (scout {}) says {} after {} match{}, the last on {}.",
            s.name, s.number, range(s.level), s.matches, if s.matches == 1 { "" } else { "es" }, day(s.last));
    }
    for d in &r.differ {
        println!(
            "{} and {} differ on {}: {} against {}{}.", d.who[0], d.who[1], d.about.to_lowercase(), range(d.say[0]), range(d.say[1]),
            if d.apart.abs() > 2.0 { ", more than chance allows" } else { "" },
        );
    }
    if let Some(next) = &r.next {
        println!(
            "Most useful next: {} (scout {}) for three matches, which would cut the margin from {:.1} to {:.1} either way.",
            next.name, next.number, sim_core::scouting::EIGHTY * r.level.sd, sim_core::scouting::EIGHTY * next.sd,
        );
    }
}
