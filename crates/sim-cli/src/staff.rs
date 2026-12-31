//! `sim-cli staff`: the managed club's staff, who is looking for work and the manager's
//! hires, in a career with the staff rule.

use std::error::Error;
use std::path::PathBuf;

use clap::Subcommand;
use sim_core::staff::Post;

use crate::scouting::range;
use crate::{day, thousands};

#[derive(Subcommand)]
pub enum StaffCommand {
    /// Who holds each post, what he is worth to the club and what he costs.
    Show { career: PathBuf },
    /// Who is looking for each post this quarter, and what he asks.
    Candidates {
        career: PathBuf,
        #[arg(long, value_enum)]
        post: Option<PostArg>,
    },
    /// Take on one of them from tomorrow. The man he replaces is paid off.
    Hire {
        career: PathBuf,
        #[arg(long, value_enum)]
        post: PostArg,
        /// His number (`staff candidates`).
        #[arg(long)]
        number: u8,
        /// How long he signs for.
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u16).range(1..=3))]
        seasons: u16,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum PostArg {
    Assistant,
    Goalkeeping,
    Fitness,
    Physio,
    Doctor,
    Analyst,
    Academy,
}

impl From<PostArg> for Post {
    fn from(post: PostArg) -> Post {
        match post {
            PostArg::Assistant => Post::Assistant,
            PostArg::Goalkeeping => Post::Goalkeeping,
            PostArg::Fitness => Post::Fitness,
            PostArg::Physio => Post::Physio,
            PostArg::Doctor => Post::Doctor,
            PostArg::Analyst => Post::Analyst,
            PostArg::Academy => Post::Academy,
        }
    }
}

pub(crate) fn run(command: StaffCommand) -> Result<(), Box<dyn Error>> {
    match command {
        StaffCommand::Show { career } => {
            let staff = sim_store::load(&career)?.world.staff()?;
            println!("{}'s staff. Levels are out of 20; a range is what the club makes of a man it has yet to work with.", staff.club);
            println!("{:<18} {:<26} {:>6} {:>6} {:>9} {:>12}  WORTH", "POST", "NAME", "LEVEL", "USUAL", "A WEEK", "UNTIL");
            for r in staff.posts {
                println!(
                    "{:<18} {:<26} {:>6} {:>6.0} {:>9} {:>12}  {}",
                    r.title, r.name, range(r.level), r.usual, format!("£{}", thousands(r.weekly)), day(r.until), r.worth,
                );
            }
        }
        StaffCommand::Candidates { career, post } => {
            let post = post.map(Post::from);
            let rows = sim_store::load(&career)?.world.staff_candidates()?;
            println!("{:<18} {:>2} {:<26} {:>6} {:>9}  WORTH", "POST", "NO", "NAME", "LEVEL", "ASKS");
            for r in rows.into_iter().filter(|r| post.is_none_or(|p| p == r.post)) {
                println!(
                    "{:<18} {:>2} {:<26} {:>6} {:>9}  {}",
                    r.post.title(), r.number, r.name, range(r.level), format!("£{}", thousands(r.weekly)),
                    if r.comes { r.worth } else { "waiting for a bigger club".into() }
                        + &r.played.map_or_else(String::new, |club| format!("; stopped playing at {club}")),
                );
            }
        }
        StaffCommand::Hire { career, post, number, seasons } => {
            let revision = sim_store::load(&career)?.revision;
            let command = sim_store::HireCommand::new(post.into(), number, seasons, revision)?;
            let (_, r) = sim_store::hire(&career, command)?;
            println!(
                "{} is the {} from {}, on £{} a week until {}.",
                r.name, r.post.title().to_lowercase(), day(r.from), thousands(r.weekly), day(r.until),
            );
            println!("{} leaves{}.", r.before, if r.payoff > 0 { format!(" with £{}", thousands(r.payoff)) } else { String::new() });
        }
    }
    Ok(())
}
