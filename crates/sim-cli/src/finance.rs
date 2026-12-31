//! `sim-cli finance`: the finance core's acceptance fixture (finance plan F1), run on its
//! own or through a career's save (F2), a career's books, and opening packs (F3).

use std::error::Error;
use std::path::PathBuf;

use clap::{Subcommand, ValueEnum};
use crate::regulation;
pub(crate) use sim_store::pages::pounds;
use sim_core::finance::command::Command;
use sim_core::finance::books::Books;
use sim_core::finance::fixture::{self, Branch, CLUB, Month};
use sim_core::finance::forecast::{Payment, Reservation, Verdict, WageTerm};
use sim_core::finance::ledger::Reason;
use sim_core::finance::money::Pence;
use sim_core::finance::pack::Pack;
use sim_core::finance::sponsors::{Bonus, Goal, Shape, Space};
use sim_core::finance::statements::{self, Row};

#[derive(Subcommand)]
pub enum FinanceCommand {
    /// Run the fictional acceptance fixture and print each closed month's statements.
    Fixture {
        #[arg(long, value_enum, default_value = "main")]
        branch: BranchArg,
        /// Also list every journal line.
        #[arg(long)]
        journals: bool,
        /// Post the fixture to this career's books (`new --finance`) for its club, one
        /// saved command at a time, and print the months read back from the save.
        #[arg(long, value_name = "SAVE")]
        save: Option<PathBuf>,
    },
    /// Check an opening pack and print its coverage by cohort: the bundled synthetic
    /// English pack, or a pack file.
    Pack {
        #[arg(long, value_name = "FILE")]
        file: Option<PathBuf>,
        /// Also print one club's opening figures.
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
    },
    /// Every club's money since its books opened: income, wages, other costs, result,
    /// cash and debt now, by club.
    Clubs { save: PathBuf },
    /// A club's cash forecast over 36 months (finance plan F6): monthly totals, the lowest
    /// day, the floor its board keeps, what rests on estimates, and its live holds.
    Forecast {
        save: PathBuf,
        /// The club (default: the managed club).
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
        #[arg(long, value_enum, default_value = "base")]
        scenario: ScenarioArg,
        /// Leave out what the owner would put in (the no-rescue stress).
        #[arg(long)]
        without_owner: bool,
    },
    /// The board's budget (spec 07 §5.14): squad-cost headroom on its stance, the wage
    /// and fee budgets it leaves, and the largest fee the club's cash takes. Every club,
    /// or one in detail.
    Budget {
        save: PathBuf,
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
    },
    /// What the boards refused, cut or let through only because a club was short of a side
    /// (careers created with `--budgets enforce`): the totals by club, or one club's rulings.
    Rulings {
        save: PathBuf,
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
    },
    /// Where the clubs stand against their league's squad-cost rule today: a simulated
    /// estimate that decides nothing. Every club, or one club's working.
    Rules {
        save: PathBuf,
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
        /// UEFA's rule for the clubs in its league phases instead (careers with --europe).
        #[arg(long)]
        uefa: bool,
    },
    /// Clubs that have borrowed on their bank facility or left bills unpaid (careers whose
    /// boards approve their spending): what is owed, how late, and payrolls missed.
    Distress { save: PathBuf },
    /// The clubs that are or have been in administration: since when, what was owed to
    /// whom, what the creditors got, the points it cost and who bought the club.
    Administration {
        save: PathBuf,
        #[arg(long)]
        club: Option<String>,
    },
    /// The Premier League's tests of its clubs' money (working capital, liquidity and
    /// equity) as things stand: every club's headroom, or one club's working.
    Resilience {
        save: PathBuf,
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
    },
    /// How each English club's yearly plan for the football regulator reads today, under the
    /// three stresses: every club's least, or one club's working.
    Licence {
        save: PathBuf,
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
    },
    /// The squad-cost tests filed so far (careers created with `--cost-rules`).
    Filings {
        save: PathBuf,
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
    },
    /// The leagues' squad-cost orders and where each stands (`--cost-rules enforce`).
    Orders { save: PathBuf },
    /// Challenge an order on your club inside its dispute window. The order is stayed for
    /// four weeks, then the league runs the test again on its own latest income estimate.
    Challenge {
        save: PathBuf,
        /// The order's key, from `finance orders`.
        #[arg(long)]
        order: String,
    },
    /// A club's kit maker, shirt front and sleeve sponsors, and from 1 June the offers your
    /// club has for the deals that end this month. Every sponsor is invented.
    Sponsors {
        save: PathBuf,
        /// The club (default: the managed club).
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Take a sponsor's offer. Without a word from you the assistant signs the best one on
    /// 1 July.
    Sponsor {
        save: PathBuf,
        #[arg(long, value_enum)]
        space: SpaceArg,
        /// The offer's number, from `finance sponsors`.
        #[arg(long)]
        offer: u8,
    },
    /// Would a deal fit? Quotes its payments and wage against the club's forecast and
    /// live holds without changing anything.
    Quote {
        save: PathBuf,
        #[command(flatten)]
        deal: DealArgs,
    },
    /// Hold money for a deal: accepted only if it fits with every live hold; the same key
    /// again replaces its hold.
    Reserve {
        save: PathBuf,
        #[command(flatten)]
        deal: DealArgs,
    },
    /// Settle a transfer on both clubs' books: the terms are a JSON file (`Deal` in
    /// `sim_core::finance::deal`). It is quoted to the buyer first, and a hold under the
    /// deal's key gives way to it. The books only: it moves no player.
    Deal {
        save: PathBuf,
        #[arg(long, value_name = "FILE")]
        terms: PathBuf,
    },
    /// Release a hold.
    Release {
        save: PathBuf,
        #[arg(long)]
        key: String,
    },
    /// Show a career's books: each closed month's statements, read from the save.
    Books {
        save: PathBuf,
        /// The club (default: the managed club).
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
        /// Also list every journal line.
        #[arg(long)]
        journals: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum SpaceArg {
    Kit,
    Shirt,
    Sleeve,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ScenarioArg {
    /// The club stays in its division.
    Base,
    /// It goes down at the next season turn.
    Relegation,
    /// It goes up at the next season turn.
    Promotion,
}

/// A deal to quote or hold.
#[derive(clap::Args)]
pub struct DealArgs {
    /// The club (default: the managed club).
    #[arg(long, value_name = "CLUB_CODE")]
    club: Option<String>,
    /// The hold's key: the same key again replaces it.
    #[arg(long, default_value = "deal")]
    key: String,
    /// Payments as DATE:POUNDS, comma separated (2026-10-10:4000000).
    #[arg(long, value_delimiter = ',')]
    pay: Vec<String>,
    /// A weekly wage in pounds, from --from to --until.
    #[arg(long)]
    wage: Option<i64>,
    #[arg(long, value_name = "DATE")]
    from: Option<String>,
    #[arg(long, value_name = "DATE")]
    until: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum BranchArg {
    /// Collect the sponsor in full and clear the wage arrears.
    Main,
    /// Credit £10,000 of the invoice back into closed July first.
    Correction,
}

pub fn run(command: FinanceCommand) -> Result<(), Box<dyn Error>> {
    match command {
        FinanceCommand::Fixture { branch, journals, save: Some(save) } => {
            let branch = match branch {
                BranchArg::Main => Branch::Main,
                BranchArg::Correction => Branch::Correction,
            };
            let career = sim_store::load(&save)?;
            let team = career.world.managed_club().ok_or("the manager has no club")?;
            let club = u32::try_from(team.0)?;
            println!("Posting the {} branch of the fixture to {}'s books, one saved command at a time.",
                branch.label(), career.world.matchday().map_or(String::new(), |s| s.clubs[&team].name.clone()));
            for (step, command) in fixture::steps(branch).iter().zip(fixture::commands(branch, club)) {
                let revision = sim_store::load(&save)?.revision;
                let (_, outcome) = sim_store::finance(&save, sim_store::FinanceCommand::new(command, revision)?)?;
                let note = if outcome.changed() { "" } else { "  (nothing changed)" };
                println!("  {}{note}", step.describe());
            }
            sim_store::check_integrity(&save)?;
            print_books(&save, club, journals)?;
        }
        FinanceCommand::Books { save, club, journals } => {
            let career = sim_store::load(&save)?;
            let state = career.world.matchday().ok_or("this career has no clubs")?;
            let team = match club {
                Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(&code)).map(|c| c.id)
                    .ok_or_else(|| format!("no club with code {code} in this career"))?,
                None => career.world.managed_club().ok_or("the manager has no club; use --club")?,
            };
            print_books(&save, u32::try_from(team.0)?, journals)?;
        }
        FinanceCommand::Clubs { save } => print_clubs(&save)?,
        FinanceCommand::Budget { save, club } => {
            let career = sim_store::load(&save)?;
            print_budgets(&career, club.as_deref())?;
        }
        FinanceCommand::Sponsors { save, club, json } => {
            let view = sim_store::load(&save)?.world.sponsors(club.as_deref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                print_sponsors(&view);
            }
        }
        FinanceCommand::Sponsor { save, space, offer } => {
            let space = match space {
                SpaceArg::Kit => Space::Kit,
                SpaceArg::Shirt => Space::Shirt,
                SpaceArg::Sleeve => Space::Sleeve,
            };
            let revision = sim_store::load(&save)?.revision;
            let career = sim_store::sponsor(&save, sim_store::SponsorCommand::new(space, offer, revision)?)?;
            let view = career.world.sponsors(None)?;
            let taken = view.offers.iter().find(|o| o.deal.space == space && o.taken).ok_or("no such offer")?;
            println!("{} for the {}: {} a year. They sign on 1 July, and you can change your mind until then.",
                taken.deal.sponsor, space.name(), pounds(taken.deal.annual.pence()));
        }
        FinanceCommand::Rulings { save, club } => {
            let career = sim_store::load(&save)?;
            print_rulings(&career, club.as_deref())?;
        }
        FinanceCommand::Rules { save, club, uefa } => {
            let career = sim_store::load(&save)?;
            regulation::print_standings(&career, club.as_deref(), uefa)?;
        }
        FinanceCommand::Resilience { save, club } => {
            let career = sim_store::load(&save)?;
            regulation::print_resilience(&career, club.as_deref())?;
        }
        FinanceCommand::Licence { save, club } => {
            let career = sim_store::load(&save)?;
            regulation::print_licences(&career, club.as_deref())?;
        }
        FinanceCommand::Filings { save, club } => {
            let career = sim_store::load(&save)?;
            regulation::print_filings(&career, club.as_deref())?;
        }
        FinanceCommand::Distress { save } => regulation::print_distress(&sim_store::load(&save)?)?,
        FinanceCommand::Administration { save, club } => {
            regulation::print_administrations(&sim_store::load(&save)?, club.as_deref())?;
        }
        FinanceCommand::Orders { save } => regulation::print_orders(&sim_store::load(&save)?)?,
        FinanceCommand::Challenge { save, order } => {
            let career = sim_store::load(&save)?;
            let date = career.world.today();
            let command = Command::Challenge { order: order.clone(), date };
            sim_store::finance(&save, sim_store::FinanceCommand::new(command, career.revision)?)?;
            println!("Challenged {order} on {date}. It is stayed until the league decides.");
        }
        FinanceCommand::Forecast { save, club, scenario, without_owner } => {
            let career = sim_store::load(&save)?;
            let club = club_of(&career, club.as_deref())?;
            let scenario = match scenario {
                ScenarioArg::Base => sim_core::CashScenario::Base,
                ScenarioArg::Relegation => sim_core::CashScenario::Relegation,
                ScenarioArg::Promotion => sim_core::CashScenario::Promotion,
            };
            print_forecast(&career, club, scenario, without_owner)?;
        }
        FinanceCommand::Quote { save, deal } => {
            let career = sim_store::load(&save)?;
            let reservation = deal_of(&career, &deal)?;
            match career.world.quote(&reservation)? {
                Verdict::Fits { low, balance } => println!("Fits: with every live hold, cash is lowest at {} on {low} (floor {}).",
                    Pence::new(balance as i64), Pence::new(career.world.cash_floor(reservation.club) as i64)),
                Verdict::Refused(short) => println!("Refused: cash would be {} on {}, {} below the floor of {}.",
                    Pence::new(short.balance as i64), short.date, Pence::new(short.gap as i64),
                    Pence::new(career.world.cash_floor(reservation.club) as i64)),
            }
        }
        FinanceCommand::Reserve { save, deal } => {
            let career = sim_store::load(&save)?;
            let reservation = deal_of(&career, &deal)?;
            let key = reservation.key.clone();
            let command = sim_core::finance::command::Command::Reserve { reservation };
            let (_, outcome) = sim_store::finance(&save, sim_store::FinanceCommand::new(command, career.revision)?)?;
            println!("{} {key}.", if outcome.changed() { "Holding" } else { "Already holding" });
        }
        FinanceCommand::Deal { save, terms } => {
            let deal: sim_core::finance::deal::Deal = serde_json::from_str(&std::fs::read_to_string(&terms)?)?;
            let career = sim_store::load(&save)?;
            let command = sim_core::finance::command::Command::Deal { deal: Box::new(deal.clone()) };
            let (career, outcome) = sim_store::finance(&save, sim_store::FinanceCommand::new(command, career.revision)?)?;
            let books = career.world.books().expect("the deal was settled");
            println!("{} {} for {}: {} instalments.", if outcome.changed() { "Settled" } else { "Already settled" }, deal.key, deal.fee()?,
                deal.instalments.len());
            let state = career.world.matchday().ok_or("this career has no clubs")?;
            for club in [deal.buyer, deal.seller] {
                let code = state.clubs.get(&sim_core::TeamId(u64::from(club))).map_or("?", |c| c.code.as_str());
                let (cost, _) = books.registered(club);
                println!("{code}: cash {}, registered players {}", Pence::new(books.ledger().balance(club, 1000) as i64), Pence::new(cost as i64));
            }
        }
        FinanceCommand::Release { save, key } => {
            let career = sim_store::load(&save)?;
            let command = sim_core::finance::command::Command::Release { key: key.clone() };
            sim_store::finance(&save, sim_store::FinanceCommand::new(command, career.revision)?)?;
            println!("Released {key}.");
        }
        FinanceCommand::Pack { file, club } => {
            let pack = match file {
                Some(path) => Pack::parse(&std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?)?,
                None => sim_core::england_synthetic_pack(),
            };
            print_pack(&pack, club.as_deref())?;
        }
        FinanceCommand::Fixture { branch, journals, save: None } => {
            let branch = match branch {
                BranchArg::Main => Branch::Main,
                BranchArg::Correction => Branch::Correction,
            };
            let run = fixture::run(branch)?;
            println!("Finance acceptance fixture, {} branch · fictional club {CLUB}", branch.label());
            println!("Constant 2026 pounds. Statements are derived from the journals.");
            println!();
            println!("Events");
            for step in &run.steps {
                println!("  {}", step.describe());
            }
            for month in &run.months {
                println!();
                print_month(month);
            }
            if journals {
                println!();
                print_journals(&run.books, None);
            }
            let unreconciled = run.books.reconcile(CLUB);
            println!();
            if unreconciled.is_empty() {
                println!("Every payable and receivable matches its open obligations.");
            } else {
                for m in &unreconciled {
                    println!("MISMATCH {} {}: ledger {} obligations {}", m.account, m.party, m.ledger, m.obligations);
                }
                return Err("the subledger does not reconcile".into());
            }
        }
    }
    Ok(())
}

/// Every closed month of `club`'s books as a fresh load of the save gives them.
fn print_books(save: &std::path::Path, club: u32, journals: bool) -> Result<(), Box<dyn Error>> {
    let career = sim_store::load(save)?;
    let books = career.world.books().ok_or("this career has no books (create it with new --finance)")?;
    let closes = books.ledger().closes(club);
    println!();
    println!("Books of club {club}, read back from the save: {} journals, {} closed months.",
        books.ledger().journals_of(club).count(), closes.len());
    for close in closes {
        println!();
        print_month(&fixture::month(books, club, close.period)?);
    }
    if let Some(open) = books.ledger().open_period(club) {
        println!();
        println!("Open period: {open}");
        if let Some(opening) = books.ledger().journals_of(club).find(|j| j.request.reason == Reason::Opening) {
            println!("  Opened {}: {}", opening.request.effective, opening.request.memo);
        }
        let bs = statements::balance_sheet(books.ledger(), club, open)?;
        println!("  Balance sheet now");
        print_rows(&bs.assets);
        println!("    {:<49} {:>16}", "Total assets", bs.total_assets);
        print_rows(&bs.liabilities);
        println!("    {:<49} {:>16}", "Total liabilities", bs.total_liabilities);
        print_rows(&bs.equity);
        println!("    {:<4} {:<44} {:>16}", "", "Result for the year to date", bs.retained_profit);
        println!("    {:<49} {:>16}", "Total equity", bs.total_equity);
        let open_items: Vec<_> = books
            .obligations()
            .iter()
            .filter(|o| o.club == club && !o.outstanding().is_zero())
            .collect();
        if !open_items.is_empty() {
            println!("  Open obligations");
            for item in open_items {
                let side = match item.side {
                    sim_core::finance::books::Side::Receivable => "owed to us",
                    sim_core::finance::books::Side::Payable => "we owe",
                };
                println!("    {:<36} {:<12} {:<11} {:>16}  due {}", item.key, item.party.to_string(), side, item.outstanding(), item.due);
            }
        }
    }
    if journals {
        println!();
        print_journals(books, Some(club));
    }
    let unreconciled = books.reconcile(club);
    println!();
    if unreconciled.is_empty() {
        println!("Every payable and receivable matches its open obligations.");
        Ok(())
    } else {
        Err("the subledger does not reconcile".into())
    }
}

fn print_rows(rows: &[Row]) {
    for row in rows {
        println!("    {:<4} {:<44} {:>16}", row.account, row.name(), row.amount);
    }
}

fn print_month(month: &Month) {
    let title = if month.repeat { "closed again: nothing changed" } else { "closed" };
    println!("{} · {title} · digest {:016x}", month.period, month.digest);
    if month.repeat {
        return;
    }
    let pl = &month.profit_and_loss;
    println!("  Profit and loss");
    print_rows(&pl.revenue);
    print_rows(&pl.expenses.iter().map(|r| Row { account: r.account, amount: Pence::new(-r.amount.pence()) }).collect::<Vec<_>>());
    println!("    {:<49} {:>16}", "Profit", pl.profit);
    if !pl.prior_period.is_zero() {
        println!("    {:<49} {:>16}", "  of which dated into a closed month", pl.prior_period);
    }
    let bs = &month.balance_sheet;
    println!("  Balance sheet at {}", month.period.last_day());
    print_rows(&bs.assets);
    println!("    {:<49} {:>16}", "Total assets", bs.total_assets);
    print_rows(&bs.liabilities);
    println!("    {:<49} {:>16}", "Total liabilities", bs.total_liabilities);
    print_rows(&bs.equity);
    println!("    {:<4} {:<44} {:>16}", "", "Profit since the books opened", bs.retained_profit);
    println!("    {:<49} {:>16}", "Total equity", bs.total_equity);
    println!("    {:<49} {:>16}", "Assets less liabilities and equity", bs.difference());
    let cf = &month.cash_flow;
    println!("  Cash flow");
    println!("    {:<49} {:>16}", "Opening cash", cf.opening);
    println!("    {:<49} {:>16}", "Operating", cf.operating);
    println!("    {:<49} {:>16}", "Investing", cf.investing);
    println!("    {:<49} {:>16}", "Financing", cf.financing);
    println!("    {:<49} {:>16}", "Closing cash", cf.closing);
    if !month.open.is_empty() {
        println!("  Open obligations at {}", month.period.last_day());
        for item in &month.open {
            let status = if item.days_overdue > 0 {
                format!("{} days overdue", item.days_overdue)
            } else {
                format!("due {}", item.due)
            };
            println!("    {:<24} {:<10} {:>16}  {status}", item.key, item.party.to_string(), item.outstanding);
        }
    }
}

fn print_journals(books: &Books, club: Option<u32>) {
    println!("Journals");
    for journal in books.ledger().journals().iter().filter(|j| club.is_none_or(|c| j.request.club == c)) {
        let r = &journal.request;
        let adjustment = if journal.adjustment { " (adjustment, recorded in the open month)" } else { "" };
        println!("  #{} {} {} · {} · {}{adjustment}", journal.id.0, r.effective, r.key, r.reason.label(), journal.period);
        for line in &r.lines {
            let party = line.party.map(|p| p.to_string()).unwrap_or_default();
            println!("      {:<4} {:<12} {:>16}", line.account, party, line.amount);
        }
    }
}

fn print_sponsors(view: &sim_core::SponsorsView) {
    let to = |season: u16| format!("June {}", season + 1);
    let bonuses = |all: &[Bonus]| -> String {
        all.iter().map(|b| match b.goal {
            Goal::Place(1) => format!(", {} for winning the division", pounds(b.amount.pence())),
            Goal::Place(n) => format!(", {} for finishing in the top {n}", pounds(b.amount.pence())),
            Goal::Cup => format!(", {} for the cup", pounds(b.amount.pence())),
        }).collect()
    };
    let clauses = |fall: u16, rise: u16| match (fall, rise) {
        (100, rise) => format!("{rise}% if promoted"),
        (fall, 100) => format!("{fall}% if relegated"),
        (fall, rise) => format!("{fall}% if relegated, {rise}% if promoted"),
    };
    println!("{}'s sponsors, {}/{:02} (invented companies)", view.name, view.season, (view.season + 1) % 100);
    for d in &view.deals {
        println!("  {:<12} {:<24} {:>9} a year to {:<10} {}{}", d.space.name(), d.sponsor, pounds(d.annual.pence()), to(d.until),
            clauses(d.fall, d.rise), bonuses(&d.bonuses));
    }
    println!("  {:<12} {:<24} {:>9} a year", "the rest", "training wear, partners", pounds(view.rest.pence()));
    for space in Space::ALL {
        let offers: Vec<_> = view.offers.iter().filter(|o| o.deal.space == space).collect();
        if offers.is_empty() {
            continue;
        }
        println!("Offers for the {} from 1 July (`finance sponsor --space {} --offer N`):", space.name(), space.key());
        for o in offers {
            let shape = match o.shape {
                Shape::Long => "long",
                Shape::Short => "short",
                Shape::Bonus => "bonuses",
            };
            let mut notes = Vec::new();
            for (yes, note) in [(o.staying, "there now"), (o.assistant, "the assistant's choice"), (o.taken, "to be signed")] {
                if yes {
                    notes.push(note);
                }
            }
            println!("  {} {:<8} {:<24} {:>9} a year to {:<10} {}{}{}", o.offer, shape, o.deal.sponsor, pounds(o.deal.annual.pence()),
                to(o.deal.until), clauses(o.deal.fall, o.deal.rise), bonuses(&o.deal.bonuses),
                if notes.is_empty() { String::new() } else { format!(" ({})", notes.join(", ")) });
        }
    }
}

pub(crate) fn club_of(career: &sim_store::Career, code: Option<&str>) -> Result<u32, Box<dyn Error>> {
    let state = career.world.matchday().ok_or("this career has no clubs")?;
    let team = match code {
        Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code)).map(|c| c.id)
            .ok_or_else(|| format!("no club with code {code} in this career"))?,
        None => career.world.managed_club().ok_or("the manager has no club; use --club")?,
    };
    Ok(u32::try_from(team.0)?)
}

fn deal_of(career: &sim_store::Career, deal: &DealArgs) -> Result<Reservation, Box<dyn Error>> {
    // Dates and amounts go through the saved form, which checks them.
    let club = club_of(career, deal.club.as_deref())?;
    let mut payments = Vec::new();
    for item in &deal.pay {
        let (day, amount) = item.split_once(':').ok_or_else(|| format!("{item}: expected DATE:POUNDS"))?;
        let pence = amount.parse::<i64>()?.checked_mul(100).ok_or("an amount overflowed")?;
        let payment: Payment = serde_json::from_value(serde_json::json!({ "date": day, "amount": pence }))
            .map_err(|e| format!("{item}: {e}"))?;
        payments.push(payment);
    }
    let wage = match (deal.wage, &deal.from, &deal.until) {
        (Some(weekly), Some(from), Some(until)) => Some(
            serde_json::from_value::<WageTerm>(serde_json::json!({ "weekly": weekly * 100, "from": from, "until": until }))
                .map_err(|e| format!("the wage: {e}"))?,
        ),
        (None, None, None) => None,
        _ => return Err("a wage needs --wage, --from and --until".into()),
    };
    let memo = format!("{} payment(s){}", payments.len(), if wage.is_some() { " and a wage" } else { "" });
    Ok(Reservation { key: deal.key.clone(), club, memo, payments, wage })
}

fn print_forecast(career: &sim_store::Career, club: u32, scenario: sim_core::CashScenario, without_owner: bool) -> Result<(), Box<dyn Error>> {
    let mut forecast = career.world.forecast(club, scenario)?;
    if without_owner {
        forecast.support = None;
    }
    let books = career.world.books().ok_or("this career has no books")?;
    let code = career.world.matchday().and_then(|s| s.clubs.get(&sim_core::TeamId(u64::from(club)))).map_or("?", |c| c.code.as_str());
    let held: Vec<Reservation> = books.reservations(club).cloned().collect();
    let pay = sim_core::finance::forecast::PayCalendar {
        wages_day: 28, tax_day: 22, tax_percent: books.payroll_tax(club, forecast.start),
    };
    let extra: Vec<_> = held.iter().flat_map(|r| r.flows(&pay, forecast.due())).collect();
    println!("{code}'s cash forecast ({scenario:?}) from {} to {}: {} today", forecast.start, forecast.horizon, Pence::new(forecast.opening as i64));
    println!("{:<8} {:>10} {:>10} {:>10} {:>10}  lowest on", "month", "in", "out", "close", "lowest");
    for m in forecast.months(&extra) {
        println!("{:<8} {:>10} {:>10} {:>10} {:>10}  {}", m.period.to_string(), pounds(m.inflow as i64), pounds(m.outflow as i64),
            pounds(m.close as i64), pounds(m.low.1 as i64), m.low.0);
    }
    let floor = career.world.cash_floor(club);
    let (low, balance) = forecast.low(&extra);
    println!();
    println!("Lowest: {} on {low}; the board's floor is {}.", Pence::new(balance as i64), Pence::new(floor as i64));
    if let Some(short) = forecast.shortfall(&extra, floor) {
        println!("First shortfall: {} on {}, {} below the floor.", Pence::new(short.balance as i64), short.date, Pence::new(short.gap as i64));
    }
    match (&forecast.support, books.owner(club)) {
        (Some(support), _) => {
            let put: i128 = forecast.owner_flows(&extra).iter().map(|f| f.amount).sum();
            let past: i128 = support.history.iter().map(|(_, a)| a).sum();
            println!("Owner: a {} worth {}, ambition {:.2}; up to {} a financial year, {:.0}% willing now; {} put in so far, {} more in the forecast.",
                support.owner.kind.label(), pounds(support.owner.wealth.pence()), f64::from(support.owner.ambition) / 1000.0,
                pounds(support.owner.cap() as i64), 100.0 * support.owner.willingness(past), pounds(past as i64), pounds(put as i64));
        }
        (None, Some(_)) => println!("Without the owner's support."),
        (None, None) => {}
    }
    if career.world.boards_spend_spare() {
        println!("Not counted: on 1 September the board puts what the club can spare into the \
            ground and the owner's loan.");
    }
    let by_basis = forecast.by_basis();
    let total: i128 = by_basis.values().sum();
    let shares: Vec<String> = by_basis.iter().map(|(b, v)| format!("{} {:.0}%", b.label(), 100.0 * *v as f64 / total.max(1) as f64)).collect();
    println!("What the forecast rests on, by value: {}.", shares.join(", "));
    if held.is_empty() {
        println!("No live holds.");
    }
    for r in &held {
        let paid: i64 = r.payments.iter().map(|p| p.amount.pence()).sum();
        println!("Holding {}: {} in payments{}", r.key, Pence::new(paid),
            r.wage.as_ref().map_or(String::new(), |w| format!(" and {} a week from {} to {}", w.weekly, w.from, w.until)));
    }
    Ok(())
}

/// The board's budgets: every club in a table, or one in detail.
fn print_budgets(career: &sim_store::Career, code: Option<&str>) -> Result<(), Box<dyn Error>> {
    let state = career.world.matchday().ok_or("this career has no clubs")?;
    let name = |club: u32| state.clubs.get(&sim_core::TeamId(u64::from(club))).map_or("?".to_string(), |c| c.code.clone());
    if let Some(code) = code {
        let club = club_of(career, Some(code))?;
        let b = career.world.budget(club)?;
        let budget = b.budget;
        println!("{}'s board budget, from {}", name(club), career.world.forecast(club, sim_core::CashScenario::Base)?.start);
        if let Some(owner) = b.owner {
            println!("  owner: a {} worth {}, stance {:.0}% of football revenue", owner.kind.label(), pounds(owner.wealth.pence()), f64::from(owner.stance) / 100.0);
        }
        println!("  football revenue {} a season; at {:.0}% the board allows {} of squad cost", pounds(budget.revenue as i64),
            f64::from(budget.stance) / 100.0, pounds((budget.revenue * i128::from(budget.stance) / 10_000) as i64));
        println!("  wages under contract {} (with employer's tax), amortisation {}", pounds(budget.wages as i64), pounds(budget.amortisation as i64));
        println!("  headroom {} a year: wages {} a year (about £{} a week before tax), fees up to {} over five years",
            pounds(budget.headroom as i64), pounds(budget.wage_budget as i64), b.weekly_wages / 100, pounds(budget.fee_by_squad_cost as i64));
        println!("  cash: the largest fee paid in thirds over two years that fits is {}; the owner could add {} this financial year",
            pounds(b.fee_by_cash as i64), pounds(b.owner_room as i64));
        let binding = if b.fee_by_cash < budget.fee_by_squad_cost { "cash" } else { "squad cost" };
        println!("  transfer guidance {} ({} binds)", pounds(b.transfer as i64), binding);
        return Ok(());
    }
    println!("{:<5} {:<20} {:>7} {:>9} {:>9} {:>9} {:>10} {:>9} {:>9} {:>9}", "club", "owner", "stance", "revenue", "wages", "headroom",
        "wage bdgt", "fee cost", "fee cash", "transfer");
    let books = career.world.books().ok_or("this career has no books")?;
    let mut clubs: Vec<u32> = books.ledger().clubs().map(|(c, _)| c).collect();
    clubs.sort_unstable();
    for club in clubs {
        let b = career.world.budget(club)?;
        let budget = b.budget;
        println!("{:<5} {:<20} {:>6.0}% {:>9} {:>9} {:>9} {:>10} {:>9} {:>9} {:>9}", name(club), b.owner.map_or("-", |o| o.kind.label()),
            f64::from(budget.stance) / 100.0, pounds(budget.revenue as i64), pounds(budget.wages as i64), pounds(budget.headroom as i64),
            pounds(budget.wage_budget as i64), pounds(budget.fee_by_squad_cost as i64), pounds(b.fee_by_cash as i64), pounds(b.transfer as i64));
    }
    Ok(())
}

/// The boards' rulings (finance plan step F7): each club's totals, or one club's in order.
fn print_rulings(career: &sim_store::Career, code: Option<&str>) -> Result<(), Box<dyn Error>> {
    use sim_core::finance::approval::{Answer, Because};
    let state = career.world.matchday().ok_or("this career has no clubs")?;
    let books = career.world.books().ok_or("this career has no books")?;
    if career.world.spending_rule().is_none() {
        return Err("the boards only observe in this career (create it with --finance --budgets enforce)".into());
    }
    if let Some(code) = code {
        let club = club_of(career, Some(code))?;
        for r in books.rulings().iter().filter(|r| r.club == club) {
            let id = sim_core::PersonId(r.player);
            let name = state.players.get(&id).map(|p| p.name.clone()).or_else(|| career.world.academy_name(id))
                .unwrap_or_else(|| "a player from outside the league".into());
            println!("{} {name}: {}", r.date, sim_store::pages::ruling(r));
        }
        return Ok(());
    }
    println!("{:<5} {:>8} {:>6} {:>10} {:>12} {:>10} {:>8} {:>8}", "club", "refused", "cut", "emergency", "over budget", "short cash", "league", "arrears");
    let mut clubs: Vec<u32> = books.ledger().clubs().map(|(c, _)| c).collect();
    clubs.sort_unstable();
    let mut all = [0usize; 7];
    for club in clubs {
        let mut n = [0usize; 7];
        for r in books.rulings().iter().filter(|r| r.club == club) {
            n[match r.answer {
                Answer::Refused => 0,
                Answer::Cut { .. } => 1,
                Answer::Emergency => 2,
            }] += 1;
            n[match r.because {
                Because::Budget { .. } | Because::Squad { .. } => 3,
                Because::Cash { .. } => 4,
                Because::League { .. } | Because::Banned { .. } | Because::Frozen { .. } | Because::NoFees { .. } => 5,
                Because::Arrears { .. } | Because::Embargo { .. } | Because::Administration => 6,
            }] += 1;
        }
        if n.iter().any(|&k| k > 0) {
            let name = state.clubs.get(&sim_core::TeamId(u64::from(club))).map_or("?", |c| c.code.as_str());
            println!("{name:<5} {:>8} {:>6} {:>10} {:>12} {:>10} {:>8} {:>8}", n[0], n[1], n[2], n[3], n[4], n[5], n[6]);
        }
        for (total, k) in all.iter_mut().zip(n) {
            *total += k;
        }
    }
    println!("{:<5} {:>8} {:>6} {:>10} {:>12} {:>10} {:>8} {:>8}", "all", all[0], all[1], all[2], all[3], all[4], all[5], all[6]);
    println!("A club's refused signings count once a month.");
    Ok(())
}


fn median(mut values: Vec<i64>) -> i64 {
    values.sort_unstable();
    match values.len() {
        0 => 0,
        n if n % 2 == 1 => values[n / 2],
        n => (values[n / 2 - 1] + values[n / 2]) / 2,
    }
}

/// An opening pack's checks, coverage and cohort medians, and one club's figures.
fn print_pack(pack: &Pack, club: Option<&str>) -> Result<(), Box<dyn Error>> {
    println!("Opening pack {} · {:?} · opens {} · year from {} · {} clubs",
        pack.id, pack.basis, pack.as_of, pack.year_start, pack.clubs.len());
    println!("{}", pack.note);
    pack.check()?;
    println!("Checks: every club balanced, complete, classified and reconciled to its control totals.");
    println!();
    println!("Coverage (fields and share of absolute value by class)");
    for row in pack.coverage() {
        println!("  {row}");
    }
    println!();
    println!("Cohort medians at the opening");
    println!("  {:<22} {:>12} {:>12} {:>12} {:>12} {:>12}", "cohort", "revenue ytd", "wages ytd", "cash", "net debt", "equity");
    let mut cohorts: Vec<&str> = pack.clubs.iter().map(|c| c.archetype.as_str()).collect();
    cohorts.sort_unstable();
    cohorts.dedup();
    for cohort in cohorts {
        let members: Vec<_> = pack.clubs.iter().filter(|c| c.archetype == cohort).collect();
        let sum = |fields: &[sim_core::finance::pack::Field], pick: &dyn Fn(u16) -> bool| -> i64 {
            fields.iter().filter(|f| pick(f.account)).map(|f| f.amount.pence()).sum()
        };
        let revenue = median(members.iter().map(|c| sum(&c.year_to_date, &|a| a < 5000)).collect());
        let wages = median(members.iter().map(|c| sum(&c.year_to_date, &|a| a == 5100)).collect());
        let cash = median(members.iter().map(|c| sum(&c.balances, &|a| a == 1000)).collect());
        let debt = median(members.iter().map(|c| sum(&c.balances, &|a| a == 2100 || a == 2110) - sum(&c.balances, &|a| a == 1000)).collect());
        let equity = median(members.iter().map(|c| c.totals.equity.pence()).collect());
        println!("  {:<22} {:>12} {:>12} {:>12} {:>12} {:>12}", format!("{cohort} ({})", members.len()),
            pounds(revenue), pounds(wages), pounds(cash), pounds(debt), pounds(equity));
    }
    println!();
    println!("The season turn");
    for d in &pack.turn.divisions {
        println!("  division {}: league money {} by games, merit {} a place, solidarity {}", d.division, d.central, d.merit, d.solidarity);
        if let Some(local) = &d.local {
            if let Some(swing) = local.swing {
                println!("    a win pays {swing} more than the average game and a defeat as much less");
            }
            if !local.prizes.is_empty() {
                let prizes: Vec<String> = local.prizes.iter().map(|p| p.to_string()).collect();
                println!("    the final table's first {} earn {}", prizes.len(), prizes.join(", "));
            }
        }
    }
    let p = &pack.turn.parachute;
    if let Some(bands) = &p.bands {
        let levels: Vec<String> = bands.levels.iter().map(|b| format!("{} for {} of the last {} seasons up", b.amount, b.seasons, b.of)).collect();
        println!("  relegation money, once: {}; {} a summer ({} at most), {}% kept", levels.join(", "), bands.pot, bands.cap, bands.kept);
    }
    let years: Vec<String> = (1..=p.shares.len() as u8).map(|k| pack.turn.parachute(k).to_string()).collect();
    println!("  parachute: {} ({} years after fewer than {} top-division seasons)", years.join(", "), p.short, p.long_run);
    for m in &pack.turn.moves {
        println!("  division {} to {}: matchday {}%, commercial {}%", m.from, m.to, m.matchday, m.commercial);
    }
    println!("  {} clubs with top-division history", pack.clubs.iter().filter(|c| c.top_flight.is_some()).count());
    if let Some(code) = club {
        let opening = pack.clubs.iter().find(|c| c.code.eq_ignore_ascii_case(code))
            .ok_or_else(|| format!("the pack has no club {code}"))?;
        println!();
        println!("{} (club {}, {})", opening.code, opening.club, opening.archetype);
        for (title, fields) in [("Balances", &opening.balances), ("Control totals", &opening.controls), ("Year to date", &opening.year_to_date)] {
            println!("  {title}");
            for field in fields {
                let name = sim_core::finance::chart::lookup(field.account).map_or("?", |a| a.name);
                println!("    {:<4} {:<40} {:>16}  {:<9} {}", field.account, name, field.amount, field.class.label(), field.basis);
            }
        }
        println!("  Inherited obligations");
        for item in &opening.inherited {
            println!("    {:<36} {:<12} {:>16}  due {}", item.key, item.party.to_string(), item.amount, item.due);
        }
        println!("  Totals: assets {}, liabilities {}, equity {}", opening.totals.assets, opening.totals.liabilities, opening.totals.equity);
        for note in &opening.missing {
            println!("  Missing: {note}");
        }
    }
    Ok(())
}

/// One line a club: what has moved since the books opened (the opening's year to date
/// left out), and cash and borrowing now.
fn print_clubs(save: &std::path::Path) -> Result<(), Box<dyn Error>> {
    let career = sim_store::load(save)?;
    let books = career.world.books().ok_or("this career has no books (create it with new --finance)")?;
    let state = career.world.matchday().ok_or("this career has no clubs")?;
    println!("Money since the books opened, to {} (£m)", career.world.now());
    println!("{:<5} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>6} {:>8}",
        "club", "income", "wages", "other", "result", "cash", "debt", "owners", "w/inc", "put in");
    let mut totals = [0i64; 5];
    for (club, _) in books.ledger().clubs() {
        let code = state.clubs.get(&sim_core::TeamId(u64::from(club))).map_or("?", |c| c.code.as_str());
        let (mut income, mut wages, mut other) = (0i64, 0i64, 0i64);
        let mut balance = std::collections::BTreeMap::<u16, i64>::new();
        for journal in books.ledger().journals_of(club) {
            let opening = journal.request.reason == Reason::Opening;
            for line in &journal.request.lines {
                *balance.entry(line.account).or_default() += line.amount.pence();
                if opening {
                    continue;
                }
                match line.account {
                    4000..=4999 => income -= line.amount.pence(),
                    5100 | 5110 => wages += line.amount.pence(),
                    5000..=5999 => other += line.amount.pence(),
                    _ => {}
                }
            }
        }
        let get = |a: u16| balance.get(&a).copied().unwrap_or(0);
        let m = |p: i64| p as f64 / 100_000_000.0;
        let ratio = if income > 0 { wages as f64 / income as f64 } else { 0.0 };
        // What the owner has put in since the books opened (the loans column is the
        // balance, opening loans included).
        let put_in = books.funding(club).iter().map(|(_, a)| *a as i64).sum::<i64>();
        println!("{:<5} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>6.2} {:>8.1}",
            code, m(income), m(wages), m(other), m(income - wages - other), m(get(1000)), m(-get(2100) - get(2105)), m(-get(2110)), ratio, m(put_in));
        for (total, value) in totals.iter_mut().zip([income, wages, other, get(1000), put_in]) {
            *total += value;
        }
    }
    let m = |p: i64| p as f64 / 100_000_000.0;
    println!("{:<5} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8} {:>8} {:>6} {:>8.1}", "all", m(totals[0]), m(totals[1]), m(totals[2]),
        m(totals[0] - totals[1] - totals[2]), m(totals[3]), "", "", "", m(totals[4]));
    Ok(())
}
