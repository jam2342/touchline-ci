//! `sim-cli cup`: a season's domestic cups, round by round (spec 08 §5.3).

use std::error::Error;
use std::path::PathBuf;

use sim_core::{CupClub, CupTieView, CupView};

use crate::day;

#[derive(clap::Args)]
pub struct CupArgs {
    career: PathBuf,
    /// One cup only: `fa-cup`, `efl-cup`, `dfb-pokal`, `coupe-de-france`, `copa-del-rey`,
    /// `coppa-italia` or `turkiye-kupasi`.
    #[arg(long, value_name = "NAME")]
    cup: Option<String>,
    /// The season, by the year it starts; the one being played by default.
    #[arg(long)]
    season: Option<u16>,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

/// A club with its division, as "Bochum (2)".
fn name(club: &CupClub) -> String {
    format!("{} ({})", club.club, club.division)
}

fn tie(tie: &CupTieView) {
    let sides = format!("{} v {}", name(&tie.home), name(&tie.away));
    let legs: Vec<String> = tie.legs.iter().enumerate().map(|(leg, (_, at, score))| match score {
        // The second leg's score from the same side as the first.
        Some(s) if leg == 1 => format!("{} {}-{}", day(*at), s.away, s.home),
        Some(s) => format!("{} {}-{}", day(*at), s.home, s.away),
        None => day(*at),
    }).collect();
    let mut end = String::new();
    if tie.legs.len() == 2 && tie.legs.iter().all(|(_, _, score)| score.is_some()) {
        let goals = |home: bool| -> u32 {
            tie.legs.iter().zip([home, !home]).map(|((_, _, score), home)| {
                score.map_or(0, |s| u32::from(if home { s.home } else { s.away }))
            }).sum()
        };
        end += &format!(", {}-{} over the two", goals(true), goals(false));
    }
    if tie.extra_time {
        end += ", after extra time";
    }
    if let Some([won, lost]) = tie.shootout {
        end += &format!(", {won}-{lost} on penalties");
    }
    if let Some(winner) = tie.winner {
        end += &format!(": {}", if winner == tie.home.team { &tie.home.club } else { &tie.away.club });
    }
    println!("  {sides:<58} {}{end}", legs.join(", "));
}

fn show(view: &CupView) {
    println!("{} {}/{:02}", view.name, view.season, (view.season + 1) % 100);
    for round in &view.rounds {
        println!("{}, {}{}", round.name, round.from.format("%-d %B %Y"), if round.drawn { "" } else { ": not drawn yet" });
        round.ties.iter().for_each(tie);
        if !round.through.is_empty() {
            println!("  Through without a tie: {}.", round.through.iter().map(name).collect::<Vec<_>>().join(", "));
        }
    }
}

pub fn run(args: CupArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    let mut views = world.cup_views(args.season)?;
    if let Some(key) = &args.cup {
        views.retain(|view| view.key == key);
    }
    if views.is_empty() {
        return Err("this career has no such cup; `new ... --cups` plays the country's".into());
    }
    if args.json {
        println!("{}", serde_json::to_string(&views)?);
        return Ok(());
    }
    for (k, view) in views.iter().enumerate() {
        if k > 0 {
            println!();
        }
        show(view);
        if let Some(honour) = &view.honour {
            let named = |team| world.matchday().and_then(|s| s.clubs.get(&team)).map_or("", |club| club.name.as_str());
            println!("Winners: {}. They beat {} in the final.", named(honour.winner), named(honour.finalist));
        }
    }
    Ok(())
}
