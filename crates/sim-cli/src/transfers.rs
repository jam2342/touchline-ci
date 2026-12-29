//! `sim-cli transfers`: the deals between clubs in a career with a transfer market, and
//! `sim-cli market`: the manager's part in it.

use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};

use clap::Subcommand;
use sim_core::market::Reply;
use sim_core::{ApproachRow, BidRow, LoanRow, PersonId, SimInstant, TransferRow, World};
use sim_store::{MarketAction, MarketReceipt};
pub(crate) use sim_store::pages::money;
use sim_store::pages::told;

use crate::finance::pounds;
use crate::{day, position_code, thousands};

#[derive(Subcommand)]
pub enum MarketCommand {
    /// Your bids, the clubs asking about your players, and your transfer list.
    Show { career: PathBuf },
    /// Other clubs' players, those who would add most to your side first: what men like
    /// them usually go for, their wage and what your own pay scale would give them.
    Targets {
        career: PathBuf,
        /// Only this position: GK, DEF, MID or FWD.
        #[arg(long)]
        position: Option<String>,
        /// Only players who usually go for this much or less, in £m.
        #[arg(long, value_name = "MILLIONS")]
        under: Option<f64>,
        #[arg(long)]
        club: Option<String>,
        #[arg(long, default_value = "25")]
        top: usize,
    },
    /// Bid for another club's player. His club, then he, then your board must agree.
    Bid {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        /// The fee in £.
        #[arg(long)]
        fee: u64,
        /// £ a week.
        #[arg(long)]
        wage: u32,
        #[arg(long)]
        seasons: u16,
        /// A share of the profit on his next sale for his club, in % (20 at most). It
        /// takes something off a young player's fee.
        #[arg(long, default_value = "0", value_name = "PERCENT")]
        sell_on: u32,
    },
    /// Other clubs' players whose contracts end this June and whom you may sign from 1 July,
    /// those who would add most to your side first, and everyone who has signed already.
    Ending {
        career: PathBuf,
        /// Only this position: GK, DEF, MID or FWD.
        #[arg(long)]
        position: Option<String>,
        #[arg(long, default_value = "25")]
        top: usize,
    },
    /// Offer one of them a contract that starts on 1 July. No fee is due, and his club has
    /// no say.
    Ahead {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        /// £ a week.
        #[arg(long)]
        wage: u32,
        #[arg(long)]
        seasons: u16,
    },
    /// Why nobody is bidding for one of your players, or who would.
    Interest {
        career: PathBuf,
        #[arg(long)]
        player: u64,
    },
    /// Every loan between the English clubs, or one club's in and out.
    Loans {
        career: PathBuf,
        #[arg(long)]
        club: Option<String>,
        /// Only the loans still running.
        #[arg(long)]
        running: bool,
    },
    /// Players other clubs would lend you at the next review, and what they would ask.
    Borrowable {
        career: PathBuf,
        /// Only this position: GK, DEF, MID or FWD.
        #[arg(long)]
        position: Option<String>,
        #[arg(long, default_value = "25")]
        top: usize,
    },
    /// Ask to borrow a player to the end of the season.
    Borrow {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        /// The part of his wage you would pay, £ a week.
        #[arg(long)]
        wage: u32,
        /// A loan fee in £.
        #[arg(long, default_value = "0")]
        fee: u64,
    },
    /// Put one of your players up for loan: he goes where there is most in it for both clubs.
    Lend {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        /// Take him off the list instead.
        #[arg(long)]
        stop: bool,
    },
    /// Your squad list, or another club's: who has a place, who is homegrown and who needs a
    /// work permit.
    Registration {
        career: PathBuf,
        #[arg(long)]
        club: Option<String>,
    },
    /// Leave one of your players out of the next squad list if anyone must be.
    LeaveOut {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        /// Put him back instead.
        #[arg(long)]
        undo: bool,
    },
    /// Call a player back from loan. Only January allows it.
    Recall {
        career: PathBuf,
        #[arg(long)]
        player: u64,
    },
    /// Put one of your players on the transfer list: a club that meets the fee gets him.
    List {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        /// The least you would take, in £.
        #[arg(long)]
        fee: u64,
    },
    /// Take a player off the transfer list.
    Unlist {
        career: PathBuf,
        #[arg(long)]
        player: u64,
    },
    /// Sell a player to the club asking about him.
    Accept {
        career: PathBuf,
        #[arg(long)]
        player: u64,
    },
    /// Turn down the club asking about a player. It will not come back this window.
    Reject {
        career: PathBuf,
        #[arg(long)]
        player: u64,
    },
    /// Hand your club's transfers to the assistant (on), who buys and sells as the other
    /// clubs do, or take them over (off, the default).
    Assistant {
        career: PathBuf,
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
}

/// Part of a fee, in pence, which may be small.
fn part(pence: i64) -> String {
    let pounds = (pence / 100) as u64;
    if pounds < 1_000 { format!("£{pounds}") } else { money(pounds) }
}

/// A level: the number, or the range it is in four times out of five.
fn level(estimate: u8, view: Option<sim_core::scouting::View>) -> String {
    view.map_or_else(|| estimate.to_string(), crate::scouting::range)
}

fn act(career: &Path, action: MarketAction) -> Result<MarketReceipt, Box<dyn Error>> {
    let revision = sim_store::load(career)?.revision;
    Ok(sim_store::market(career, sim_store::MarketCommand::new(action, revision)?)?.1)
}

pub(crate) fn run(command: MarketCommand) -> Result<(), Box<dyn Error>> {
    match command {
        MarketCommand::Show { career } => show(&sim_store::load(&career)?.world)?,
        MarketCommand::Targets { career, position, under, club, top } => {
            let career = sim_store::load(&career)?;
            println!(
                "{:>13}  {:<26} {:<4} {:>3} {:>4} {:>4} {:>5} {:>5} {:>8} {:>9} {:>9}  {}",
                "id", "player", "club", "pos", "best", "age", "est", "adds", "usual", "£ a week", "your scale", "contract"
            );
            let matches = |code: &str, wanted: &Option<String>| wanted.as_ref().is_none_or(|w| w.eq_ignore_ascii_case(code));
            let rows = career.world.targets()?;
            for r in rows.iter()
                .filter(|r| matches(position_code(r.position), &position) && matches(&r.club, &club))
                .filter(|r| under.is_none_or(|m| r.usual as f64 <= m * 1e6))
                .take(top)
            {
                println!(
                    "{:>13}  {:<26} {:<4} {:>3} {:>4} {:>4.1} {:>5} {:>+5.1} {:>8} {:>9} {:>9}  {}{}",
                    r.person.0, r.name, r.club, position_code(r.position), r.place, r.age, level(r.estimate, r.view), r.adds,
                    money(r.usual), thousands(r.weekly), thousands(r.fair), r.until,
                    r.release.map_or_else(String::new, |fee| format!(", release {}", money(fee)))
                        + &r.papers.as_ref().map_or_else(String::new, papers),
                );
            }
        }
        MarketCommand::Interest { career, player } => interest(&sim_store::load(&career)?.world, PersonId(player))?,
        MarketCommand::Bid { career, player, fee, wage, seasons, sell_on } => {
            let action = MarketAction::Bid { person: PersonId(player), fee, weekly: wage, seasons, sell_on: sell_on.saturating_mul(100) };
            let MarketReceipt::Bid(r) = act(&career, action)? else { return Err("the save answered another command".into()) };
            println!(
                "Bid {} to {} for {}: £{} a week for {} season{} (he is on £{}). Men like him usually go for {} to {}.",
                money(r.fee), r.club, r.name, thousands(r.weekly), r.seasons, if r.seasons == 1 { "" } else { "s" },
                thousands(r.weekly_now), money(r.usual.0), money(r.usual.1),
            );
            if let Some(agent) = &r.agent {
                println!(
                    "{agent} speaks for him: a fee of {} from you if he signs{}.", money(r.agent_fee),
                    r.release.map_or_else(String::new, |fee| format!(", and a release clause of {}", money(fee))),
                );
            }
            println!("They answer at the review on {}.", moment(r.answer));
        }
        MarketCommand::Ending { career, position, top } => ending(&sim_store::load(&career)?.world, position.as_deref(), top)?,
        MarketCommand::Ahead { career, player, wage, seasons } => {
            let action = MarketAction::Ahead { person: PersonId(player), weekly: wage, seasons };
            let MarketReceipt::Bid(r) = act(&career, action)? else { return Err("the save answered another command".into()) };
            println!(
                "Offered {} of {} £{} a week for {} season{} from 1 July (he is on £{}).{} He answers on {}.",
                r.name, r.club, thousands(r.weekly), r.seasons, if r.seasons == 1 { "" } else { "s" }, thousands(r.weekly_now),
                r.agent.as_ref().map_or_else(String::new, |agent| format!(" {agent} speaks for him, for a fee of {}.", money(r.agent_fee))),
                moment(r.answer),
            );
        }
        MarketCommand::Loans { career, club, running } => loans(&sim_store::load(&career)?.world, club.as_deref(), running)?,
        MarketCommand::Borrowable { career, position, top } => {
            let career = sim_store::load(&career)?;
            println!(
                "{:>6}  {:<26} {:<4} {:>3} {:>4} {:>4} {:>5} {:>5} {:>6} {:>9} {:>9} {:>7}",
                "id", "player", "club", "pos", "best", "age", "est", "adds", "", "you pay", "his wage", "fee"
            );
            let rows = career.world.loan_targets()?;
            for r in rows.iter().filter(|r| position.as_ref().is_none_or(|p| p.eq_ignore_ascii_case(position_code(r.position)))).take(top) {
                println!(
                    "{:>6}  {:<26} {:<4} {:>3} {:>4} {:>4.1} {:>5} {:>+5.1} {:>6} {:>9} {:>9} {:>7}",
                    r.person.0, r.name, r.club, position_code(r.position), r.place, r.age, level(r.estimate, r.view), r.adds,
                    if r.starts { "starts" } else { "cover" }, thousands(r.weekly), thousands(r.wage),
                    if r.fee > 0 { money(r.fee) } else { "-".into() },
                );
            }
        }
        MarketCommand::Borrow { career, player, wage, fee } => {
            let action = MarketAction::Borrow { person: PersonId(player), weekly: wage, fee };
            let MarketReceipt::Bid(r) = act(&career, action)? else { return Err("the save answered another command".into()) };
            println!(
                "Asked {} to lend {}: you would pay £{} of his £{} a week{}. They answer at the review on {}.",
                r.club, r.name, thousands(r.weekly), thousands(r.weekly_now),
                if r.fee > 0 { format!(" and a fee of {}", money(r.fee)) } else { String::new() }, day(r.answer),
            );
        }
        MarketCommand::Lend { career, player, stop } => {
            act(&career, MarketAction::ForLoan { person: PersonId(player), on: !stop })?;
            println!("{}", if stop { "No longer up for loan." } else { "Up for loan at every review of an open window." });
        }
        MarketCommand::Registration { career, club } => registration(&sim_store::load(&career)?.world.registration(club.as_deref())?),
        MarketCommand::LeaveOut { career, player, undo } => {
            act(&career, MarketAction::LeaveOut { person: PersonId(player), out: !undo })?;
            let due = sim_store::load(&career)?.world.registration(None)?.due;
            println!("{} The next list goes in on {}.", if undo { "Back in the reckoning." } else { "Left out if anyone must be." }, day(due));
        }
        MarketCommand::Recall { career, player } => {
            act(&career, MarketAction::Recall { person: PersonId(player) })?;
            println!("He comes back at the next review.");
        }
        MarketCommand::List { career, player, fee } => {
            act(&career, MarketAction::List { person: PersonId(player), fee: Some(fee) })?;
            println!("Listed at {}. The first club to meet it gets him.", money(fee));
        }
        MarketCommand::Unlist { career, player } => {
            act(&career, MarketAction::List { person: PersonId(player), fee: None })?;
            println!("Off the transfer list.");
        }
        MarketCommand::Accept { career, player } => answer(&career, player, true)?,
        MarketCommand::Reject { career, player } => answer(&career, player, false)?,
        MarketCommand::Assistant { career, state } => {
            act(&career, MarketAction::Assistant(state == "on"))?;
            println!("{}", if state == "on" {
                "The assistant buys and sells for your club from the next review."
            } else {
                "You buy and sell for your club from the next review."
            });
        }
    }
    Ok(())
}

/// What it takes to register a player: his country, and what stands in the way.
fn papers(p: &sim_core::PapersRow) -> String {
    use sim_core::market::permits::Permit;
    let permit = if p.permit == Permit::Free { String::new() } else { format!(", permit: {}", p.permit) };
    let place = if p.allowed { "" } else if matches!(p.permit, Permit::Place(_)) { " and you have none" } else if p.permit == Permit::Free { ", over your season's limit from outside the European Union" } else { "" };
    format!(", {}{}{permit}{place}{}", p.nation, if p.homegrown { " homegrown" } else { "" }, if p.listed { "" } else { ", no room on your list" })
}

fn registration(view: &sim_core::RegistrationView) {
    let left = view.limits;
    let when = match view.filed {
        Some(at) => format!("Sent in on {}, next due {}.", day(at), day(view.due)),
        None => format!("Due on {}. Until then anyone may play.", day(view.due)),
    };
    let mut counts = Vec::new();
    if left.players < usize::MAX {
        counts.push(format!("{} of {} places on the squad list", view.players, left.players));
    }
    if left.others < usize::MAX {
        counts.push(format!("{} of {} for players who are not homegrown", view.others, left.others));
    }
    if left.natives > 0 {
        counts.push(format!("{} players from {} (it must keep {})", view.natives, view.nation, view.keeps.0));
    }
    if left.trained > 0 {
        counts.push(format!("{} homegrown (it must keep {})", view.trained, view.keeps.1));
    }
    if left.outsiders < usize::MAX {
        counts.push(format!("{} of {} from outside the European Union and its agreements", view.outsiders, left.outsiders));
    }
    if left.foreigners < usize::MAX {
        let young = if left.young > 0 { format!(" ({} of them young, and the last place needs {} who are)", view.young, left.young) } else { String::new() };
        counts.push(format!("{} of {} from other countries{young}", view.foreigners, left.foreigners));
    }
    if let Some((came, most)) = view.arrivals {
        counts.push(format!("{came} of {most} from outside the European Union brought from abroad this season"));
    }
    println!("{}: {}. {when}", view.club, counts.join(", "));
    if view.permits {
        println!(
            "Players short of a work permit: {} of {} places taken{}.", view.taken, view.places,
            view.english.map_or_else(String::new, |share| format!(" (English players had {:.0}% of last season's league minutes)", 100.0 * share)),
        );
    }
    if let Some(list) = &view.europe {
        let [club, country, abroad] = list.trained;
        println!(
            "UEFA's list for the {}: {} of the {} places this squad can fill ({club} trained here, {country} elsewhere in the country, {abroad} abroad). {}",
            list.competition, list.players, list.places,
            match (list.filed, list.due) {
                (None, Some(due)) => format!("It goes in by {}.", day(due)),
                (Some(_), Some(due)) => format!("It holds until {}, when three new men may come in.", day(due)),
                _ => "It holds until the season's end.".into(),
            },
        );
    }
    println!("{:>13}  {:<26} {:>3} {:>4} {:>3} {:<4} {:<10} ", "id", "player", "pos", "age", "est", "for", "homegrown");
    for r in &view.rows {
        let mut notes = vec![if r.free { "needs no place" } else if r.listed { "listed" } else { "not listed" }];
        notes.extend(r.left_out.then_some("you leave him out"));
        notes.extend(r.place.then_some("holds a permit place"));
        notes.extend(r.loaned.then_some("on loan"));
        notes.extend(r.europe.map(|place| match place {
            sim_core::EuropePlace::Listed => "listed in Europe",
            sim_core::EuropePlace::Young => "in Europe on list B",
            sim_core::EuropePlace::Out => "out of Europe",
        }));
        println!(
            "{:>13}  {:<26} {:>3} {:>4.1} {:>3} {:<4} {:<10} {}",
            r.person.0, r.name, position_code(r.position), r.age, r.estimate, r.nation, if r.club_trained { "here" } else if r.homegrown { "yes" } else { "" }, notes.join(", "),
        );
    }
}

fn answer(career: &Path, player: u64, accept: bool) -> Result<(), Box<dyn Error>> {
    let MarketReceipt::Answered(r) = act(career, MarketAction::Answer { person: PersonId(player), accept })? else {
        return Err("the save answered another command".into());
    };
    if accept {
        println!("Agreed: {} to {} for {}, at the next review if {} can still pay.", r.name, r.club, money(r.fee), r.club);
    } else {
        println!("You turned down {}'s {} for {}.", r.club, money(r.fee), r.name);
    }
    Ok(())
}

fn ending(world: &World, position: Option<&str>, top: usize) -> Result<(), Box<dyn Error>> {
    let rows = world.ending_contracts()?;
    if rows.is_empty() {
        println!("Nobody at another club may sign for you ahead of his contract's end now.");
    } else {
        println!(
            "{:>13}  {:<26} {:<4} {:>3} {:>4} {:>4} {:>5} {:>5} {:>6} {:>9} {:>10}",
            "id", "player", "club", "pos", "best", "age", "est", "adds", "", "£ a week", "your scale"
        );
    }
    for r in rows.iter().filter(|r| position.is_none_or(|p| p.eq_ignore_ascii_case(position_code(r.position)))).take(top) {
        println!(
            "{:>13}  {:<26} {:<4} {:>3} {:>4} {:>4.1} {:>5} {:>+5.1} {:>6} {:>9} {:>10}",
            r.person.0, r.name, r.club, position_code(r.position), r.place, r.age, level(r.estimate, r.view), r.adds,
            if r.starts { "starts" } else { "cover" }, thousands(r.weekly), thousands(r.fair),
        );
    }
    let signed: Vec<_> = world.agreements()?.into_iter().filter(|a| a.waits).collect();
    if !signed.is_empty() {
        println!("Signed already:");
        signed.iter().for_each(|a| println!("  {}", agreed_line(a)));
    }
    Ok(())
}

fn agreed_line(a: &sim_core::AgreedRow) -> String {
    let terms = if a.abroad { String::new() } else { format!(", £{} a week to {}", thousands(a.weekly), a.until) };
    format!("{} ({}) of {} signed on {} for {} from {}{terms}", a.name, a.person.0, a.from, a.date, if a.abroad { format!("a club abroad ({})", a.to) } else { a.to.clone() }, a.starts)
}

fn bid_line(b: &BidRow) -> String {
    if b.ahead {
        let answer = match &b.reply {
            None => format!("he answers {}", moment(b.answer)),
            Some(Reply::Done) => format!("{} signed", day(b.answer)),
            Some(Reply::NotForSale) => format!("{} not free to sign", day(b.answer)),
            Some(reply) => format!("{} {}", day(b.answer), told(reply, false)),
        };
        return format!("{} ({}) of {} from 1 July, £{} a week: {answer}", b.name, b.person.0, b.club, thousands(b.weekly));
    }
    if b.loan {
        let answer = match &b.reply {
            None => format!("they answer {}", day(b.answer)),
            Some(Reply::Done) => format!("{} on loan", day(b.answer)),
            Some(Reply::NotForSale) => format!("{} not to be had on loan", day(b.answer)),
            Some(reply) => format!("{} {}", day(b.answer), told(reply, false)),
        };
        let fee = if b.fee > 0 { format!("{} and ", money(b.fee)) } else { String::new() };
        return format!("{} ({}) of {} on loan, {fee}£{} a week: {answer}", b.name, b.person.0, b.club, thousands(b.weekly));
    }
    format!(
        "{} ({}) of {}, {}{} and £{} a week: {}",
        b.name, b.person.0, b.club, money(b.fee),
        if b.sell_on > 0 { format!(" with {}% of the next profit", b.sell_on / 100) } else { String::new() }, thousands(b.weekly),
        match (&b.reply, &b.thief) {
            (Some(_), Some(thief)) => format!("{} {thief} matched your fee and he chose them", day(b.answer)),
            (Some(reply), _) => format!("{} {}", day(b.answer), told(reply, false)),
            (None, _) => format!("they answer {}", moment(b.answer)),
        },
    )
}

/// A day, with the hour if it is a round of deadline day.
fn moment(at: SimInstant) -> String {
    let time = at.to_string();
    let clock = time.get(11..16).unwrap_or_default();
    if matches!(clock, "08:00" | "10:00" | "12:00") { format!("{} at {clock}", day(at)) } else { day(at) }
}

fn interest(world: &World, person: PersonId) -> Result<(), Box<dyn Error>> {
    let r = world.interest(person)?;
    println!("{}: men like him usually go for {}.", r.name, money(r.usual));
    if let Some(why) = r.barred {
        println!("Nobody can buy him on {}: {why}.", r.at.map(day).unwrap_or_default());
        return Ok(());
    }
    println!(
        "It takes {} to get him on {}{}.", money(r.asks), r.at.map(day).unwrap_or_default(),
        r.release.map_or_else(String::new, |fee| format!("; his contract frees him for {}", money(fee))),
    );
    for (clubs, why) in [
        (r.keen.len(), format!("would pay it: {}", r.keen.join(", "))),
        (r.short, format!("would pay something, up to {}", money(r.best))),
        (r.wages, "cannot pay what he would want".into()),
        (r.papers, "could not register him: a full list, or no work permit".into()),
        (r.no_need, "do not need him enough".into()),
        (r.full, "have no room for him".into()),
    ] {
        if clubs > 0 {
            println!("  {clubs:>2} {why}");
        }
    }
    println!("Not all of them are looking in any one week, and most of the others have not seen him unless he is listed.");
    Ok(())
}

fn approach_line(a: &ApproachRow) -> String {
    let state = match (&a.reply, a.answered) {
        (Some(reply), _) => told(reply, true),
        (None, Some(true)) => "agreed, completes at the next review".into(),
        (None, Some(false)) => "turned down".into(),
        (None, None) if a.open => format!("answer before {}", day(a.until)),
        (None, None) => "lapsed".into(),
    };
    let off = match (a.training, a.share) {
        (0, 0) => String::new(),
        (training, share) => format!(", of which you would keep {}", money(a.fee - training - share)),
    };
    format!("{} offer {} for {} ({}){off}, {}: {state}", a.club, money(a.fee), a.name, a.person.0, day(a.made))
}

fn show(world: &World) -> Result<(), Box<dyn Error>> {
    let view = world.dealings()?;
    println!("Transfers: {}.", if view.assistant { "the assistant (market assistant SAVE off to take over)" } else { "you" });
    if view.approaches.is_empty() && view.bids.is_empty() && view.listings.is_empty() && view.for_loan.is_empty() {
        println!("Nothing yet. `market targets` lists other clubs' players.");
    }
    let code = our_code(world);
    let ours: Vec<LoanRow> = world.loans()?.into_iter().filter(|l| l.running && [&l.parent, &l.borrower].contains(&&code)).collect();
    for (title, lines) in [
        ("Clubs asking about your players:", view.approaches.iter().take(15).map(approach_line).collect::<Vec<_>>()),
        ("Your bids:", view.bids.iter().take(15).map(bid_line).collect()),
        ("Your transfer list:", view.listings.iter()
            .map(|l| format!("{} ({}) at {}; men like him usually go for {}", l.name, l.person.0, money(l.fee), money(l.usual)))
            .collect()),
        ("Up for loan:", view.for_loan.iter().map(|(person, name)| format!("{name} ({})", person.0)).collect()),
        ("On loan:", ours.iter().map(loan_line).collect()),
    ] {
        if !lines.is_empty() {
            println!("{title}");
            lines.iter().for_each(|line| println!("  {line}"));
        }
    }
    Ok(())
}

/// The managed club's code.
fn our_code(world: &World) -> String {
    world.managed_club().and_then(|team| world.matchday()?.clubs.get(&team)).map(|club| club.code.clone()).unwrap_or_default()
}

fn loan_line(l: &LoanRow) -> String {
    format!(
        "{} {:>4} -> {:<4} {:<26} {:<3} {:>4.1} {:>3}  £{} of £{} a week{}; {} {}, {} matches, {} minutes",
        l.from, l.parent, l.borrower, format!("{} ({})", l.name, l.person.0), position_code(l.position), l.age, l.estimate,
        thousands(l.weekly), thousands(l.wage), if l.fee > 0 { format!(" and {}", money(l.fee)) } else { String::new() },
        if l.running { "until" } else { "back" }, l.back, l.played.0, l.played.1,
    )
}

fn loans(world: &World, club: Option<&str>, running: bool) -> Result<(), Box<dyn Error>> {
    if world.market_rule().is_none_or(|(_, model)| model < 3) {
        return Err("no loans in this career (create it with --finance --budgets enforce --transfers)".into());
    }
    let rows: Vec<LoanRow> = world.loans()?.into_iter()
        .filter(|l| !running || l.running)
        .filter(|l| club.is_none_or(|club| [&l.parent, &l.borrower].iter().any(|code| code.eq_ignore_ascii_case(club))))
        .collect();
    println!("{} loans", rows.len());
    rows.iter().for_each(|l| println!("  {}", loan_line(l)));
    Ok(())
}

/// What the manager hears of the market after an advance from `since`.
pub(crate) fn news(world: &World, since: SimInstant) -> Result<(), Box<dyn Error>> {
    if world.market_rule().is_none() || world.managed_club().is_none() {
        return Ok(());
    }
    let view = world.dealings()?;
    for bid in view.bids.iter().filter(|b| b.reply.is_some() && b.answer > since) {
        println!("Your bid: {}.", bid_line(bid));
    }
    for a in view.approaches.iter().filter(|a| a.made > since || a.reply.is_some() && a.completes.is_some_and(|at| at > since)) {
        println!("{}.", approach_line(a));
    }
    let since = since.date().to_string();
    let code = our_code(world);
    for a in world.agreements()?.iter().filter(|a| a.date > since && a.from == code) {
        println!("{}.", agreed_line(a));
    }
    for l in world.loans()?.iter().filter(|l| l.parent == code) {
        if l.from > since {
            println!("{} went on loan to {}, who pay £{} of his £{} a week.", l.name, l.borrower, thousands(l.weekly), thousands(l.wage));
        }
        if !l.running && l.back > since {
            println!("{} is back from his loan at {}: {} matches, {} minutes.", l.name, l.borrower, l.played.0, l.played.1);
        }
    }
    if view.approaches.iter().any(|a| a.open) {
        println!("Use sim-cli market accept or reject to answer.");
    }
    Ok(())
}

pub(crate) fn print(save: &Path, club: Option<&str>, totals: bool) -> Result<(), Box<dyn Error>> {
    let career = sim_store::load(save)?;
    if career.world.market_rule().is_none() {
        return Err("no transfer market in this career (create it with --finance --budgets enforce --transfers)".into());
    }
    if let Some(code) = club
        && !career.world.matchday().is_some_and(|s| s.clubs.values().any(|c| c.code.eq_ignore_ascii_case(code)))
    {
        return Err(format!("no club with code {code}").into());
    }
    let ours = |code: &str| club.is_none_or(|club| club.eq_ignore_ascii_case(code));
    let mut windows: BTreeMap<(i32, bool), Vec<TransferRow>> = BTreeMap::new();
    let rows = career.world.transfers()?;
    // What a club has of others' sales, for players it trained.
    let mut trained: BTreeMap<(i32, bool), i64> = BTreeMap::new();
    for row in rows.iter().filter(|_| club.is_some()) {
        *trained.entry(row.window).or_default() += row.trained.iter().filter(|(code, _)| ours(code)).map(|&(_, share)| share).sum::<i64>();
    }
    for row in rows.into_iter().filter(|row| ours(&row.from) || ours(&row.to) || club.is_some() && row.trained.iter().any(|(code, _)| ours(code))) {
        windows.entry(row.window).or_default().push(row);
    }
    if windows.is_empty() {
        println!("No transfers yet.");
    }
    for ((year, summer), rows) in windows {
        let sum = |keep: &dyn Fn(&TransferRow) -> bool| rows.iter().filter(|r| keep(r)).map(|r| i128::from(r.fee)).sum::<i128>();
        let name = if summer { "Summer" } else { "January" };
        match club {
            Some(_) => {
                let off: i64 = rows.iter().filter(|r| ours(&r.from)).map(|r| r.training + r.share).sum();
                let earned = trained.get(&(year, summer)).copied().unwrap_or(0);
                println!(
                    "{name} {year}: spent {}, received {}{}{}",
                    pounds(sum(&|r| ours(&r.to)) as i64), pounds(sum(&|r| ours(&r.from)) as i64),
                    if off > 0 { format!(", less {} to the clubs that trained the players and to them", part(off)) } else { String::new() },
                    if earned > 0 { format!("; {} for players trained here and sold abroad", part(earned)) } else { String::new() },
                );
            }
            None => {
                let (training, share) = rows.iter().fold((0, 0), |(a, b), r| (a + r.training, b + r.share));
                println!(
                    "{name} {year}: {} deals, {} in fees; {} paid abroad, {} received from abroad{}",
                    rows.len(), pounds(sum(&|_| true) as i64), pounds(sum(&|r| r.abroad && r.weekly > 0) as i64),
                    pounds(sum(&|r| r.abroad && r.weekly == 0) as i64),
                    if training + share > 0 {
                        format!("; {} of it to clubs that trained the players, {} to the players", part(training), part(share))
                    } else {
                        String::new()
                    },
                );
            }
        }
        if totals {
            continue;
        }
        for r in rows {
            let mut off = String::new();
            if r.training > 0 {
                let here: Vec<String> = r.trained.iter().map(|(code, share)| format!("{code} {}", part(*share))).collect();
                let here = if here.is_empty() { String::new() } else { format!(" ({})", here.join(", ")) };
                off += &format!("; {} to clubs that trained him{here}", part(r.training));
            }
            if r.share > 0 {
                off += &format!("; {} to him", part(r.share));
            }
            println!(
                "  {}  {:>4} -> {:<4} {:<26} {:<10} {:>4.1}  {:>2}  {:>9}{}  {}{off}",
                r.date,
                r.from,
                r.to,
                format!("{} ({})", r.name, r.person.0),
                format!("{:?}", r.position),
                r.age,
                r.estimate,
                if r.fee > 0 { pounds(r.fee) } else { "free".into() },
                if r.instalments > 1 { format!(" over {}", r.instalments) } else { String::new() },
                if r.weekly > 0 { format!("£{}/wk to {}", thousands(r.weekly), r.until) } else { "left the country".into() },
            );
        }
    }
    Ok(())
}
