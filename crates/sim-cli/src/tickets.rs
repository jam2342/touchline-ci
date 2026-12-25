//! `sim-cli tickets`: a club's ticket prices (spec 07 §5.9), and the manager's for next season.

use std::error::Error;
use std::path::PathBuf;

use sim_core::finance::tickets::{Prices, Setter};
use sim_core::{TicketOutlook, TicketsView};
use sim_store::pages::thousands;

#[derive(clap::Args)]
pub struct TicketsArgs {
    career: PathBuf,
    /// Another club, by its code.
    #[arg(long, value_name = "CODE", conflicts_with = "set")]
    club: Option<String>,
    /// Change a price for next season by a percentage of this season's: `season=+3` or
    /// `match=-2`. Between 1 April and 30 June.
    #[arg(long, value_name = "TICKET=PERCENT", value_parser = change)]
    set: Vec<Change>,
    /// The view as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Ticket {
    Season,
    Match,
}

/// A ticket and its change in thousandths.
type Change = (Ticket, i16);

fn change(text: &str) -> Result<Change, String> {
    let (ticket, percent) = text.split_once('=').ok_or("write season=+3 or match=-2")?;
    let ticket = match ticket.trim() {
        "season" => Ticket::Season,
        "match" => Ticket::Match,
        other => return Err(format!("{other}: the tickets are `season` and `match`")),
    };
    let percent: f64 = percent.trim().trim_end_matches('%').parse().map_err(|_| format!("{percent} is not a percentage"))?;
    let tenths = percent * 10.0;
    if (tenths - tenths.round()).abs() > 1e-6 || tenths.abs() > 1_000.0 {
        return Err("give a percentage to one decimal place".into());
    }
    Ok((ticket, tenths.round() as i16))
}

fn index(prices: Prices) -> String {
    format!("season ticket {:.3}, match ticket {:.3}", f64::from(prices.season_ticket) / 1e3, f64::from(prices.walk_up) / 1e3)
}

fn pounds(amount: i64) -> String {
    format!("{}£{}", if amount < 0 { "-" } else { "" }, thousands(u32::try_from(amount.unsigned_abs()).unwrap_or(u32::MAX)))
}

fn percent(change: i16) -> String {
    if change == 0 { "same".into() } else { format!("{:+}%", f64::from(change) / 10.0) }
}

fn row(o: &TicketOutlook) {
    println!("  {:>7} {:>7} {:>8.0} {:>4.0}% {:>8} {:>8} {:>13} {:>13} {:>13} {:>13}", percent(o.season_change),
        percent(o.walk_up_change), o.crowd, 100.0 * o.fill, thousands(o.holders), thousands(o.waiting),
        pounds(o.season_tickets), pounds(o.gate), pounds(o.hospitality),
        if o.more > 0 { format!("+{}", pounds(o.more)) } else { pounds(o.more) });
}

fn show(v: &TicketsView) {
    println!("{}, {}/{:02}: {} (1.000 is what the club charged when the career began).", v.name, v.season,
        (v.season + 1) % 100, index(v.prices));
    println!("{:.0} come to a usual league match, in a ground for {}{}. {} hold season tickets and {} wait for one.",
        v.crowd, thousands(v.seats), if v.estimated { " (an estimate)" } else { "" }, thousands(v.holders), thousands(v.waiting));
    println!("The year should bring {} from season tickets, {} at the gate and {} from hospitality.",
        pounds(v.season_tickets), pounds(v.gate), pounds(v.hospitality));
    match &v.next {
        Some(p) => println!("Next season's are set by the {}: {}.", if p.by == Setter::Manager { "manager" } else { "board" }, index(p.prices)),
        None => println!("Left to it, the board would move next season's by about {:+.1}%.", f64::from(v.board) / 10.0),
    }
    println!("They are set from {} to {}: down at most 10%, up at most {}%.", v.opens, v.closes, v.most / 10);
    println!("What the board expects next season, in this division and with a usual one on the pitch:");
    println!("  {:>7} {:>7} {:>8} {:>5} {:>8} {:>8} {:>13} {:>13} {:>13} {:>13}", "SEASON", "MATCH", "CROWD", "FULL",
        "HOLDERS", "WAITING", "SEASON £", "GATE £", "BOXES £", "MORE");
    v.outlook.iter().for_each(row);
}

pub(crate) fn run(args: TicketsArgs) -> Result<(), Box<dyn Error>> {
    if args.set.is_empty() {
        let view = sim_store::load(&args.career)?.world.tickets(args.club.as_deref())?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&view)?);
        } else {
            show(&view);
        }
        return Ok(());
    }
    let of = |ticket: Ticket| {
        let mut all = args.set.iter().filter(|c| c.0 == ticket).map(|c| c.1);
        let first = all.next();
        if all.next().is_some() { Err("give each ticket once") } else { Ok(first) }
    };
    let (season, walk_up) = (of(Ticket::Season)?, of(Ticket::Match)?);
    let revision = sim_store::load(&args.career)?.revision;
    let (_, policy) = sim_store::tickets(&args.career, sim_store::TicketCommand::new(season, walk_up, revision)?)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&policy)?);
    } else {
        println!("{}", sim_store::pages::tickets(&policy));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_read_in_thousandths() {
        assert_eq!(change("season=+3"), Ok((Ticket::Season, 30)));
        assert_eq!(change("match=-2.5%"), Ok((Ticket::Match, -25)));
        for bad in ["season", "gate=2", "match=two", "match=0.25", "match=1000"] {
            assert!(change(bad).is_err(), "{bad}");
        }
    }
}
