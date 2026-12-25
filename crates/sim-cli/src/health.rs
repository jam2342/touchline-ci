//! `sim-cli health`: whether a long career still looks like football.

use std::error::Error;
use std::path::PathBuf;

use sim_core::HealthYear;

#[derive(clap::Args)]
pub struct HealthArgs {
    career: PathBuf,
    /// Every figure as JSON.
    #[arg(long)]
    json: bool,
}

fn year(y: &HealthYear) {
    let pc = |share: f64| 100.0 * share;
    println!("{}/{:02}", y.season, (y.season + 1) % 100);
    for f in &y.football {
        println!(
            "  Division {}: {:.2} goals, {:.0}% drawn, home edge {:.2}, {:.3} xG a shot, points spread {:.1}",
            f.division, f.goals, pc(f.draws), f.home_edge, f.xg_per_shot, f.points_sd,
        );
    }
    println!(
        "  Squads: {:.1} players a club (fewest {}, keepers {}), {:.0}% aged 18 to 21 and {:.0}% 30 or more, who play {:.0}% of the top division's minutes",
        y.heads, y.least, y.keepers, pc(y.young), pc(y.old), pc(y.old_minutes),
    );
    println!(
        "  Levels: mean {:.2}, spread {:.2}; best one in twenty {:.1}, of keepers {:.1}, at 24 to 28 {:.1}",
        y.level, y.level_sd, y.best, y.best_keepers, y.best_prime,
    );
    println!("  {} came through academies and {} stopped, at {:.1} on average", y.graduates, y.stopped, y.stopped_age);
    if let Some(m) = &y.money {
        println!(
            "  Money: pay {:.0}% of income at the median club, the top four have {:.0}% of the top division's; {:.0}% of clubs missed two payrolls running",
            pc(m.pay_share), pc(m.top_four), pc(m.distressed),
        );
    }
    if let Some(m) = &y.market {
        println!(
            "  Market: top division {} for a fee ({:.0}% of the fees in January, median £{:.2}m), {} free signings, {} loans",
            m.deals, pc(m.winter), m.median_fee / 1e6, m.free, m.loans,
        );
    }
    let shapes: Vec<String> = y.formations.iter().take(3).map(|(f, share)| format!("{f} {:.0}%", pc(*share))).collect();
    let sacked: Vec<String> = y.sackings.iter().map(|(d, n)| format!("{n} in division {d}")).collect();
    println!("  Shapes: {} ({:.1} in effect). Sacked: {}", shapes.join(", "), y.variety, if sacked.is_empty() { "nobody".into() } else { sacked.join(", ") });
}

pub fn run(args: HealthArgs) -> Result<(), Box<dyn Error>> {
    let health = sim_store::load(&args.career)?.world.health()?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&health)?);
        return Ok(());
    }
    health.years.iter().for_each(year);
    println!("\n{:<58} {:>8} {:>16}", "Check", "value", "band");
    for c in &health.checks {
        let verdict = match c.passes() {
            Some(true) => "ok",
            Some(false) => "MISS",
            None => "not yet",
        };
        let value = c.value.map_or_else(|| "-".into(), |v| format!("{v:.3}"));
        println!("{:<58} {value:>8} {:>7.2} to {:<5.2} {verdict:<8} {}", c.what, c.low, c.high, c.from);
    }
    Ok(())
}
