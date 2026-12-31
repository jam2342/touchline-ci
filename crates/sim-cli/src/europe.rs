//! `sim-cli europe`: UEFA's competitions in a season (M8, planning/m8-europe-plan.md).

use std::error::Error;
use std::path::PathBuf;

use sim_core::{EuropeClub, EuropeCompetition, EuropeMatch, EuropeTie};

use crate::day;
use crate::finance::pounds;

#[derive(clap::Args)]
pub struct EuropeArgs {
    career: PathBuf,
    /// One competition only: `champions`, `europa` or `conference`.
    #[arg(long, value_name = "NAME")]
    competition: Option<String>,
    /// The season, by the year it starts; the one being played by default.
    #[arg(long)]
    season: Option<u16>,
    /// Every match and tie, and not only the country's.
    #[arg(long)]
    all: bool,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

fn name(club: &EuropeClub) -> String {
    if club.ours { format!("*{}", club.club) } else { format!("{} ({})", club.club, club.association) }
}

fn score(m: &EuropeMatch) -> String {
    m.score.map_or("v".into(), |s| format!("{}-{}", s.home, s.away))
}

fn tie(tie: &EuropeTie) {
    let side = |k: usize| tie.clubs[k].as_ref().map_or("to be decided".into(), name);
    let legs: Vec<String> = tie.legs.iter().map(|leg| match leg.score {
        // From the side of the club named first.
        Some(s) if leg.number == 2 => format!("{} {}-{}", day(leg.at), s.away, s.home),
        Some(s) => format!("{} {}-{}", day(leg.at), s.home, s.away),
        None => day(leg.at),
    }).collect();
    let end = match tie.winner {
        Some(k) => format!("{}{}: {}", if tie.extra_time { ", after extra time" } else { "" },
            if tie.penalties { " and penalties" } else { "" }, tie.clubs[k].as_ref().map_or("", |club| &club.club)),
        None => String::new(),
    };
    println!("  {:<62} {}{end}", format!("{} v {}", side(0), side(1)), legs.join(", "));
}

fn show(competition: &EuropeCompetition, all: bool) {
    println!("{}", competition.name);
    let ours = |t: &&EuropeTie| all || t.clubs.iter().flatten().any(|club| club.ours);
    let rounds = |qualifying: bool| {
        for round in competition.rounds.iter().filter(|round| round.qualifying == qualifying) {
            let ties: Vec<&EuropeTie> = round.ties.iter().filter(ours).collect();
            if !ties.is_empty() {
                println!("{}", round.name);
                ties.into_iter().for_each(tie);
            }
        }
    };
    rounds(true);
    if !competition.table.is_empty() {
        println!("League phase{}", if competition.finished { ", finished" } else { "" });
        println!("  {:>2} {:<40} {:>2} {:>2} {:>2} {:>2} {:>7} {:>3}", "", "", "P", "W", "D", "L", "goals", "pts");
        for row in &competition.table {
            println!("  {:>2} {:<40} {:>2} {:>2} {:>2} {:>2} {:>3}-{:<3} {:>3}", row.place, name(&row.club), row.played,
                row.won, row.drawn, row.lost, row.goals_for, row.goals_against, row.points);
        }
        for m in competition.matches.iter().filter(|m| all || m.home.ours || m.away.ours) {
            println!("  {} {:>2}  {} {} {}{}", day(m.at), m.number, name(&m.home), score(m), name(&m.away),
                m.fixture.map_or(String::new(), |id| format!("  [{}]", id.0)));
        }
    }
    rounds(false);
    if let Some(winner) = &competition.winner {
        println!("Winners: {}.", name(winner));
    }
}

pub fn run(args: EuropeArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    let mut view = world.europe_view(args.season)?.ok_or("this career has no European football; `new ... --cups --europe` plays it")?;
    if let Some(wanted) = &args.competition {
        view.competitions.retain(|c| c.name.to_lowercase().starts_with(&wanted.to_lowercase()));
        if view.competitions.is_empty() {
            return Err("the competitions are champions, europa and conference".into());
        }
    }
    if args.json {
        println!("{}", serde_json::to_string(&view)?);
        return Ok(());
    }
    println!("Europe {}/{:02}; * for the clubs of {}", view.season, (view.season + 1) % 100, view.association);
    for competition in &view.competitions {
        println!();
        show(competition, args.all);
    }
    if !view.money.is_empty() && args.competition.is_none() {
        println!("\nUEFA's money, at £0.86 to the euro: what each club has been told it gets, and what a mean club still gets of the rest");
        for money in &view.money {
            println!("  {:<24} {:>10} {:>10}", money.club.club, pounds(money.told * 100), pounds(money.open * 100));
            for payment in money.payments.iter().filter(|_| args.all) {
                println!("      {}  {:>10}  {}", payment.on, pounds(payment.amount * 100), payment.what);
            }
        }
    }
    Ok(())
}
