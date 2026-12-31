//! `sim-cli finance rules|filings|orders`: the leagues' squad-cost tests in a career
//! (finance plan step F8). Everything printed here is simulated.

use std::error::Error;

use sim_core::finance::administration::Owed;
use sim_core::finance::regulator::{Decision, Filing};
use sim_core::finance::rules::Finding;
use sim_core::{CostView, Lateness};
use sim_store::Career;

use crate::finance::{club_of, pounds};
use sim_store::pages::{finding, found, rate_of, stage};

const NOTE: &str = "Simulated figures: not any real club's accounts, and no finding about one.";

fn code(career: &Career, club: u32) -> String {
    let clubs = career.world.matchday().map(|s| &s.clubs);
    clubs.and_then(|c| c.get(&sim_core::TeamId(u64::from(club)))).map_or("?".into(), |c| c.code.clone())
}

fn share(bps: i128) -> String {
    format!("{}.{}%", bps / 100, bps % 100 / 10)
}

/// Where the clubs stand today against their league's rule, or `uefa`'s: a table, or one
/// club's working.
pub fn print_standings(career: &Career, club: Option<&str>, uefa: bool) -> Result<(), Box<dyn Error>> {
    println!("{NOTE}");
    let view = |club: u32| if uefa { career.world.uefa_cost_view(club) } else { career.world.cost_view(club) };
    if let Some(club) = club {
        let club = club_of(career, Some(club))?;
        let Some(view) = view(club)? else {
            let where_not = if uefa { "UEFA league phase this season" } else { "division these rules cover" };
            println!("{} plays in no {where_not}.", code(career, club));
            return Ok(());
        };
        print_working(career, club, "squad cost", &view);
        return Ok(());
    }
    println!("{:<5} {:<15} {:>10} {:>10} {:>8}  estimate today", "club", "league", "cost", "revenue", "ratio");
    let books = career.world.books().ok_or("this career has no books")?;
    let mut clubs: Vec<u32> = books.ledger().clubs().map(|(c, _)| c).collect();
    clubs.sort_unstable();
    let mut rows = Vec::new();
    for club in clubs {
        let Some(view) = view(club)? else { continue };
        rows.push((view.authority, club, view));
    }
    rows.sort_by_key(|(authority, club, _)| (*authority, *club));
    for (authority, club, view) in rows {
        let w = &view.working;
        let amount = |names: [&str; 4]| names.iter().find_map(|n| w.line(n)).map_or("-".into(), |p| pounds(p.pence()));
        println!("{:<5} {:<15} {:>10} {:>10} {:>8}  {}", code(career, club), authority.label(),
            amount(["squad cost", "included cost", "labour cost", "spending"]),
            amount(["football revenue", "turnover", "revenue", "income base"]),
            w.ratio.map_or("-".into(), |r| share(r.basis_points())), finding(w.outcome.finding()));
    }
    Ok(())
}

fn print_working(career: &Career, club: u32, what: &str, view: &CostView) {
    let w = &view.working;
    println!("{}, {} {what}, {}/{:02}, as things stand on {} (an estimate, which decides nothing)",
        code(career, club), view.authority.label(), w.season, (w.season + 1) % 100, w.assessed);
    println!("Rule: {}", w.source);
    for line in &w.lines {
        println!("  {:<42} {:>16}  {}{}", line.name, line.amount.to_string(), line.clause, if line.counted { "" } else { " (not counted)" });
    }
    for t in &w.thresholds {
        println!("  {} at {}: {}", t.name, share(i128::from(t.bps)), t.limit);
    }
    if let Some(ratio) = &w.ratio {
        println!("  ratio {}", share(ratio.basis_points()));
    }
    println!("Finding: {} ({})", finding(w.outcome.finding()), w.reason);
    for gap in view.gaps.iter().map(String::as_str).chain(w.unverified()).chain(w.not_covered.iter().copied()) {
        println!("  - {gap}");
    }
}

/// The Premier League's three tests of its clubs' money today: a table, or one club's
/// workings.
pub fn print_resilience(career: &Career, club: Option<&str>) -> Result<(), Box<dyn Error>> {
    println!("{NOTE}");
    if let Some(club) = club {
        let club = club_of(career, Some(club))?;
        let tests = career.world.resilience_view(club)?;
        if tests.is_empty() {
            println!("{} does not play in the Premier League.", code(career, club));
        }
        for (check, view) in &tests {
            print_working(career, club, check.label(), view);
        }
        return Ok(());
    }
    println!("{:<5} {:>16} {:>12} {:>14}  headroom today: working capital, liquidity, and what it owes of what it has", "club", "working capital", "liquidity", "equity");
    let books = career.world.books().ok_or("this career has no books")?;
    let mut clubs: Vec<u32> = books.ledger().clubs().map(|(c, _)| c).collect();
    clubs.sort_unstable();
    for club in clubs {
        let tests = career.world.resilience_view(club)?;
        let [(_, capital), (_, liquidity), (_, equity)] = tests.as_slice() else { continue };
        let room = |view: &CostView| view.working.line("headroom").map_or("-".into(), |h| pounds(h.pence()));
        let failed: Vec<&str> = tests.iter().filter(|(_, v)| v.working.outcome.finding() != Finding::Within).map(|(check, _)| check.label()).collect();
        println!("{:<5} {:>16} {:>12} {:>14}  {}", code(career, club), room(capital), room(liquidity),
            equity.working.ratio.map_or("-".into(), |r| share(r.basis_points())),
            if failed.is_empty() { "passes".into() } else { format!("fails {}", failed.join(", ")) });
    }
    Ok(())
}

/// Every club's plan for the football regulator as it reads today, or one club's working.
pub fn print_licences(career: &Career, club: Option<&str>) -> Result<(), Box<dyn Error>> {
    println!("{NOTE}");
    println!("{}", if career.world.licensed() {
        "The regulator reads each club's plan on 31 May, from 2028."
    } else {
        "This career has no football regulator: these are figures and nothing more."
    });
    if let Some(club) = club {
        let club = club_of(career, Some(club))?;
        match career.world.licence_view(club)? {
            Some(view) => print_working(career, club, "financial plan", &view),
            None => println!("{} brings no plan: it is not in England's divisions here, or an administrator runs it.", code(career, club)),
        }
        return Ok(());
    }
    println!("{:<5} {:>14} {:>14} {:>14}  least money with income a tenth lower, after relegation, and without the owner", "club", "income", "relegation", "owner");
    let books = career.world.books().ok_or("this career has no books")?;
    let mut clubs: Vec<u32> = books.ledger().clubs().map(|(c, _)| c).collect();
    clubs.sort_unstable();
    for club in clubs {
        let Some(view) = career.world.licence_view(club)? else { continue };
        let least = |stress: &str| view.working.line(&format!("{stress}: least")).map_or("-".into(), |l| pounds(l.pence()));
        println!("{:<5} {:>14} {:>14} {:>14}  {}", code(career, club), least("income a tenth lower"), least("relegation next season"),
            least("the owner stops paying"),
            if view.working.outcome.finding() == Finding::Within { "holds".into() } else { format!("falls short: {}", view.working.reason) });
    }
    Ok(())
}

/// The tests filed so far.
pub fn print_filings(career: &Career, club: Option<&str>) -> Result<(), Box<dyn Error>> {
    let books = career.world.books().ok_or("this career has no books")?;
    let Some((_, _, enforced)) = career.world.regulation_rule() else {
        return Err("no cost tests are filed in this career (create it with --finance --cost-rules observe|enforce)".into());
    };
    println!("{NOTE}");
    println!("{}", if enforced { "Filed tests can lead to orders (`finance orders`)." } else { "This career only observes: no filing decides anything." });
    let club = club.map(|c| club_of(career, Some(c))).transpose()?;
    for f in books.filings().iter().filter(|f| club.is_none_or(|club| club == f.club)) {
        println!("{} {:<5} {}/{:02} {:<15} {:>8}  {}{}", f.assessed, code(career, f.club), f.season, (f.season + 1) % 100,
            f.check.label(), f.ratio.map_or("-".into(), |r| share(i128::from(r))), found(&f.found), levy(f));
        if club.is_some() {
            for e in &f.entries {
                println!("      {:<42} {:>16}  {}{}", e.name, e.amount.to_string(), e.clause, if e.counted { "" } else { " (not counted)" });
            }
            for gap in &f.gaps {
                println!("      - {gap}");
            }
        }
    }
    Ok(())
}

fn levy(filing: &Filing) -> String {
    let levy = filing.amount("levy").filter(|l| l.is_positive());
    levy.map_or(String::new(), |l| format!("; levy {l}"))
}

/// Every order and where it stands today.
pub fn print_orders(career: &Career) -> Result<(), Box<dyn Error>> {
    let books = career.world.books().ok_or("this career has no books")?;
    println!("{NOTE}");
    if books.cases().is_empty() {
        println!("No squad-cost orders.");
    }
    for case in books.cases() {
        let o = &case.order;
        println!("{} {:<5} {} order {} ({}): {}", o.notified, code(career, o.club), o.authority.label(), o.key, o.remedy,
            stage(case, career.world.today()));
        if let Some(day) = case.challenged {
            println!("      challenged {day}");
        }
        for (day, decision) in &case.decisions {
            println!("      {day}: {}", match decision {
                Decision::Upheld => "upheld".into(),
                Decision::Varied { remedy } => format!("varied to {remedy}"),
                Decision::Overturned => "overturned".to_string(),
                Decision::Deferred => "deferred to the next season: the club went down without them".into(),
            });
        }
    }
    Ok(())
}

/// Clubs living on their facility or behind with their bills, and how many payrolls were
/// late.
pub fn print_distress(career: &Career) -> Result<(), Box<dyn Error>> {
    let books = career.world.books().ok_or("this career has no books")?;
    if career.world.spending_rule().is_none_or(|(_, model)| model < 2) {
        return Err("clubs pay from below zero in this career (create it with --finance --budgets enforce)".into());
    }
    let today = career.world.today();
    let counts = career.world.late_rules();
    println!("{:<5} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>13} {:>10}{}", "club", "cash", "drawn", "limit", "unpaid", "wages", "oldest", "late payrolls", "in a row",
        if counts { "  days late since 1 July, and what follows" } else { "" });
    let (mut clubs, mut behind, mut twice) = (0, 0, 0);
    for (club, _) in books.ledger().clubs() {
        clubs += 1;
        let (drawn, limit) = career.world.facility(club);
        let arrears = books.arrears(club, today);
        let late = books.late_payrolls(club, today);
        // Payrolls fall due monthly, so late ones less than 32 days apart are in a row.
        let (mut run, mut longest) = (0, 0);
        for (k, (due, _)) in late.iter().enumerate() {
            run = if k > 0 && (*due - late[k - 1].0).num_days() < 32 { run + 1 } else { 1 };
            longest = longest.max(run);
        }
        behind += usize::from(arrears.owed > 0);
        twice += usize::from(longest >= 2);
        let record = career.world.lateness(club).unwrap_or_default();
        if !drawn.is_positive() && arrears.owed == 0 && late.is_empty() && record == Lateness::default() {
            continue;
        }
        let mut notes = if counts { format!("  {:>3}", record.days) } else { String::new() };
        if books.in_administration(club).is_some() {
            notes += "  in administration";
        } else if record.embargo {
            notes += "  registers nobody";
        }
        if let Some(until) = record.no_fees {
            notes += &format!("  no fees until {until}");
        }
        let oldest = if arrears.owed > 0 { format!("{} days", arrears.oldest) } else { "-".into() };
        println!("{:<5} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>13} {:>10}{notes}", code(career, club),
            pounds(books.ledger().balance(club, 1000) as i64), pounds(drawn.pence()), pounds(limit.pence()),
            pounds(arrears.owed as i64), pounds(arrears.wages as i64), oldest, late.len(), longest);
    }
    println!("{behind} of {clubs} clubs are behind with a bill today; {twice} have missed two payrolls in a row at some point.");
    Ok(())
}

/// Every club that is or has been in administration, or one club's times in it.
pub fn print_administrations(career: &Career, club: Option<&str>) -> Result<(), Box<dyn Error>> {
    let books = career.world.books().ok_or("this career has no books")?;
    if !career.world.late_rules() {
        return Err("no club goes into administration in this career (it needs England with --finance --budgets enforce --cost-rules enforce)".into());
    }
    println!("{NOTE}");
    let club = club.map(|c| club_of(career, Some(c))).transpose()?;
    let rows: Vec<_> = books.administrations().iter().filter(|p| club.is_none_or(|club| club == p.club)).collect();
    if rows.is_empty() {
        println!("{}", if club.is_some() { "It has not been in administration." } else { "No club has been in administration." });
    }
    let split = |o: &Owed| format!("{} to football creditors, {} to the bank, {} to everybody else",
        pounds(o.football.pence()), pounds(o.bank.pence()), pounds(o.rest.pence()));
    let today = career.world.today();
    for p in rows {
        println!("{} since {}{}", code(career, p.club), p.entered, p.sale.map_or(String::new(), |s| format!(", sold {}", s.date)));
        println!("      owed {}", split(&p.owed));
        if p.lent.is_positive() {
            println!("      its buyer lent it {} for wages and tax", pounds(p.lent.pence()));
        }
        if let Some(s) = &p.sale {
            println!("      bought by a {}, worth {}, for {}", s.owner.kind.label(), pounds(s.owner.wealth.pence()), pounds(s.capital.pence()));
            println!("      paid {}{}", split(&s.paid), s.in_the_pound().map_or(String::new(), |rate| format!(" ({} in the pound)", rate_of(rate))));
            if s.since.is_positive() {
                println!("      and {} of bills from its time in administration", pounds(s.since.pence()));
            }
        }
        for case in books.cases().iter().filter(|c| c.order.club == p.club && c.order.key.starts_with(&format!("{}/", p.key()))) {
            println!("      {} for {}/{:02}: {}", case.order.remedy, case.order.season, (case.order.season + 1) % 100, stage(case, today));
        }
    }
    Ok(())
}
