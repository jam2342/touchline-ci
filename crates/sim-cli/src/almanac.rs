//! `sim-cli almanac`: the seasons gone by, a club's past, a player's career and the records.

use std::error::Error;
use std::path::PathBuf;

use sim_core::{Leader, PersonId, Record, Whereabouts};

use crate::{day, position_code};

#[derive(clap::Args)]
pub struct AlmanacArgs {
    career: PathBuf,
    /// A club's seasons, honours, managers, leaders and records instead.
    #[arg(long, value_name = "CODE")]
    club: Option<String>,
    /// A player's career instead.
    #[arg(long, value_name = "ID", conflicts_with = "club")]
    player: Option<u64>,
    /// The records of every division, or of one with `--division`.
    #[arg(long, conflicts_with_all = ["club", "player"])]
    records: bool,
    #[arg(long, requires = "records")]
    division: Option<u8>,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

fn many<'a>(n: u32, one: &'a str, more: &'a str) -> &'a str {
    if n == 1 { one } else { more }
}

fn years(season: u16) -> String {
    format!("{season}/{:02}", (season + 1) % 100)
}

fn record(r: &Record) {
    let value = if r.what.starts_with("Record ") { sim_store::pages::pounds(r.value) } else { r.value.to_string() };
    println!("  {:<42} {value:>7}  {} ({}{})", r.what, r.holder, r.note, r.at.map_or_else(
        || if r.note.contains(" to ") { String::new() } else { format!(", {}", years(r.season)) },
        |at| format!(", {}", day(at)),
    ));
}

fn leaders(title: &str, list: &[Leader]) {
    println!("{title}");
    for (k, l) in list.iter().enumerate() {
        println!("  {:>2} {:<26} {:>4} {:<7} {:>4} {}", k + 1, l.name, l.matches, many(l.matches, "match", "matches"), l.goals, many(l.goals, "goal", "goals"));
    }
}

pub fn run(args: AlmanacArgs) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&args.career)?.world;
    if let Some(code) = &args.club {
        let team = world.matchday().and_then(|s| s.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))).map(|c| c.id)
            .ok_or_else(|| format!("no club {code}"))?;
        let past = world.club_history(team)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&past)?);
            return Ok(());
        }
        println!("{}", past.club);
        for (season, title) in &past.honours {
            println!("  {}  {title}", years(*season));
        }
        println!("Seasons");
        for s in &past.seasons {
            let cup = [(s.cup_won, s.cup), (s.league_cup_won, s.league_cup)].into_iter().filter_map(|(won, round)| {
                let round = round?;
                Some(if won { format!("won the {}", round.trim_end_matches(" final")) } else { format!("last played in: {round}") })
            }).chain(match s.europe_won {
                Some(name) => Some(format!("won the {name}")),
                None => s.europe.map(|round| format!("last played in: {round}")),
            }).collect::<Vec<_>>().join(", ");
            if s.division.is_none() {
                println!("  {}  below the divisions played here  {}  {cup}", years(s.season), s.outcome.join(", "));
                continue;
            }
            println!("  {}  {} {}/{} in the {}{}  P{} W{} D{} L{} {}-{} {} pts  {}  {}{}", years(s.season),
                if s.over { "finished" } else { "now" }, s.place, s.of, s.division_name,
                s.group.map_or_else(String::new, |g| format!(", {g}")),
                s.played, s.won, s.drawn, s.lost, s.goals_for, s.goals_against, s.points, s.outcome.join(", "), cup,
                s.scorer.as_ref().map_or_else(String::new, |l| format!("  top scorer {} ({})", l.name, l.goals)));
        }
        println!("Managers");
        for m in &past.managers {
            println!("  {}{} to {}{}: {} league matches, {:.2} points a match",
                m.name.as_ref().map_or_else(String::new, |name| format!("{name}, ")),
                m.from.map_or_else(|| "before the career".into(), day), m.until.map_or_else(|| "now".into(), day),
                if m.yours { " (you)" } else { "" }, m.matches, f64::from(m.points) / f64::from(m.matches.max(1)));
        }
        leaders("Most matches", &past.appearances);
        leaders("Most goals", &past.goals);
        println!("Records");
        past.records.iter().for_each(record);
        return Ok(());
    }
    if let Some(player) = args.player {
        let his = world.player_history(PersonId(player))?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&his)?);
            return Ok(());
        }
        let now = match his.now {
            Whereabouts::AtAClub => his.club.clone().unwrap_or_default(),
            Whereabouts::WithoutAClub => "without a club".into(),
            Whereabouts::Abroad => "playing abroad".into(),
            Whereabouts::Retired => "retired".into(),
            Whereabouts::Gone => "gone from these leagues".into(),
        };
        println!("{} · {} · {:.0} years old · {now}", his.name, position_code(his.position), his.age.floor());
        for s in &his.seasons {
            println!("  {}  {:<26} {:>3} league matches {:>3} goals, {:>2} others {:>2} goals, {:>5} minutes{}",
                years(s.season), s.club, s.league_matches, s.league_goals, s.other_matches, s.other_goals, s.minutes,
                if s.europe_matches > 0 { format!(", {} in Europe, {} goals", s.europe_matches, s.europe_goals) } else { String::new() });
        }
        for (at, from, to) in &his.moves {
            let named = |club: &Option<String>| club.clone().unwrap_or_else(|| "no club here".into());
            println!("  {}  {} to {}", day(*at), named(from), named(to));
        }
        for m in &his.milestones {
            println!("  {}  {} ({})", day(m.at), m.what, m.club);
        }
        return Ok(());
    }
    if args.records {
        let records = world.records(args.division)?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&records)?);
        } else {
            records.iter().for_each(record);
        }
        return Ok(());
    }
    let seasons = world.almanac()?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&seasons)?);
        return Ok(());
    }
    for year in &seasons {
        println!("{}{}", years(year.season), if year.over { "" } else { ", still being played" });
        for d in &year.divisions {
            println!("  {}", d.name);
            for c in &d.champions {
                println!("    Champions {}, {} points from {} matches, {} clear", c.club, c.points, c.played, c.clear);
            }
            for (what, clubs) in [("Promoted", &d.promoted), ("Relegated", &d.relegated)] {
                if !clubs.is_empty() {
                    println!("    {what} {}", clubs.join(", "));
                }
            }
            if let Some(first) = d.scorers.first() {
                let names: Vec<String> = d.scorers.iter().map(|l| format!("{} ({})", l.name, l.club)).collect();
                println!("    Top scorer {}, {} {}", names.join(" and "), first.goals, many(first.goals, "goal", "goals"));
            }
        }
        for l in &year.retired {
            println!("  Retired: {} ({}), {} {} and {} {} here", l.name, l.club, l.matches, many(l.matches, "match", "matches"), l.goals, many(l.goals, "goal", "goals"));
        }
        for (name, (winner, loser, score)) in year.cup_name.iter().zip(&year.cup).chain([&"EFL Cup"].into_iter().zip(&year.league_cup)) {
            println!("  {name} {winner} beat {loser}, {}-{}", score.home.max(score.away), score.home.min(score.away));
        }
        for f in &year.europe {
            println!("  {} {} beat {}, {}-{}{}", f.competition, f.winner, f.finalist, f.score.home, f.score.away,
                if f.penalties { " and on penalties" } else { "" });
        }
    }
    Ok(())
}
