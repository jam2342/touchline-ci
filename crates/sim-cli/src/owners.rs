//! `sim-cli owners`: who owns each club, who is selling, and which clubs have changed hands,
//! in a career with the owners rule.

use std::error::Error;
use std::path::PathBuf;

use sim_core::finance::owner::Owner;
use sim_core::{OwnerRow, SaleNews};

/// Millions of pounds, or thousands below one.
fn money(pence: i128) -> String {
    let pounds = pence as f64 / 100.0;
    match pounds {
        p if p < 1_000.0 => format!("£{p:.0}"),
        p if p < 999_500.0 => format!("£{:.0}k", p / 1e3),
        p if p < 999_500_000.0 => format!("£{:.1}m", p / 1e6),
        p => format!("£{:.1}bn", p / 1e9),
    }
}

fn who(owner: &Owner) -> String {
    format!("{} worth {}", owner.kind.label(), money(i128::from(owner.wealth.pence())))
}

fn sale(row: &OwnerRow) -> String {
    let Some(sale) = &row.sale else { return String::new() };
    match &sale.bid {
        Some(bid) => format!("sold to a {} for {}, subject to a decision by {}", who(&bid.owner), money(i128::from(bid.price.pence())), bid.decision),
        None if sale.failed > 0 => format!("for sale since {}, one deal fell through", sale.since),
        None => format!("for sale since {}", sale.since),
    }
}

pub(crate) fn run(career: PathBuf, club: Option<String>, all: bool) -> Result<(), Box<dyn Error>> {
    let world = sim_store::load(&career)?.world;
    let view = world.owners()?;
    let state = world.matchday().ok_or("this career has no clubs")?;
    let one = match &club {
        Some(code) => Some(state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code)).ok_or_else(|| format!("unknown club {code}"))?.id.0 as u32),
        None => None,
    };
    let managed = world.managed_club().map(|t| t.0 as u32);
    println!("Every owner here is made up; none is any club's real one.");
    println!("{:<26} {:<42} {:>5} {:>9}  SALE", "CLUB", "OWNER", "YEARS", "PUT IN");
    let shown = |r: &&OwnerRow| match one {
        Some(id) => r.club == id,
        None => all || r.sale.is_some() || Some(r.club) == managed,
    };
    for row in view.clubs.iter().filter(shown) {
        println!("{:<26} {:<42} {:>5} {:>9}  {}", row.name, who(&row.owner), row.years, money(row.put_in), sale(row));
    }
    let sold: Vec<_> = view.sold.iter().filter(|s| one.is_none_or(|id| s.club == id)).collect();
    if !sold.is_empty() {
        println!("\nChanged hands:");
    }
    for row in sold {
        let from = row.from.map_or("its owner".into(), |k| format!("a {}", k.label()));
        match row.price {
            Some(price) => println!("  {}  {}: {from} sold to a {} for {}", row.date, row.name, who(&row.to), money(i128::from(price))),
            None => println!("  {}  {}: its administrator sold it to a {}", row.date, row.name, who(&row.to)),
        }
    }
    Ok(())
}

/// What the manager reads of his own club's sale.
pub(crate) fn news(club: &str, news: SaleNews) -> String {
    match news {
        SaleNews::Listed => format!("{club}'s owner has put the club up for sale (`owners` shows how it goes)"),
        SaleNews::Agreed => format!("{club}'s owner has agreed to sell; the buyer must be approved first"),
        SaleNews::Failed => format!("the sale of {club} has come to nothing, and the club is still for sale"),
        SaleNews::Withdrawn => format!("{club}'s owner has decided to keep the club"),
        SaleNews::Sold => format!("{club} has a new owner"),
    }
}
