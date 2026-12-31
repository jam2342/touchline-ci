use std::{error::Error, path::PathBuf, process::ExitCode};

use sim_store::pages::words;
use sim_store::pages::thousands;
use clap::{Parser, Subcommand, ValueEnum, builder::PossibleValuesParser};
use sim_core::{
    Club, Lineup, MatchReport, MatchdayView, ParseInstantError, PersonId, PlayerAttributes,
    ShotView, Substitution, SubstitutionView, TeamId, Until, WorkerCount,
    attributes::{
        CATALOGUE, Domain, FOOT_SOURCE, HEIGHT_SOURCE, Source, WEAK_FOOT_SOURCE, WEIGHT_SOURCE,
        display,
    },
    real_squads::SquadSource,
    v2::{SetPiece, Takers},
};
use sim_store::{AdvanceCommand, LineupCommand, PlanCommand, SubstituteCommand, TakersCommand};

mod almanac;
mod awards;
mod crowds;
mod fans;
mod news;
mod press;
mod cup;
mod desk;
mod europe;
mod ratings;
mod finance;
mod managers;
mod regulation;
mod scouting;
mod owners;
mod staff;
mod challenge;
mod facilities;
mod tickets;
mod youth;
mod health;
mod ideas;
mod transfers;
mod v2;

#[derive(Parser)]
#[command(about = "Play and verify a Touchline career from the terminal")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// What the boards do with the clubs' books.
#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Budgets {
    Observe,
    Enforce,
}

#[derive(Subcommand)]
enum Command {
    /// Start a new local career.
    New {
        #[arg(long)]
        out: PathBuf,
        /// Simulated cases, over any number of seasons (JSON). No cases by default.
        #[arg(long, value_name = "FILE")]
        case_file: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value = "stub", value_parser = career_packs())]
        pack: String,
        #[arg(long, value_name = "CLUB_CODE")]
        club: Option<String>,
        /// The league's match engine: v2, the possession-chain engine, or the M1 v1 model.
        #[arg(long, value_enum, default_value = "v2")]
        engine: Engine,
        /// Real squads for the selected league (from data/build_squad_pack.py; private).
        #[arg(long, requires = "ea", value_name = "FILE")]
        squads: Option<PathBuf>,
        /// The canonical EA rows the squads are seeded from (from data/import_ea.py).
        #[arg(long, requires = "squads", value_name = "FILE")]
        ea: Option<PathBuf>,
        /// Players develop and age week by week (spec 04 §5.4; M4, opt-in for now).
        #[arg(long)]
        development: bool,
        /// Play without cards and suspensions (they are on by default for v2 careers).
        #[arg(long)]
        no_discipline: bool,
        /// Keep M1's condition from appearances instead of the staff's microcycle and the
        /// daily load model (on by default for v2 careers).
        #[arg(long)]
        no_training: bool,
        /// Keep morale on display only: confidence does not touch execution (on by
        /// default for v2 careers with discipline).
        #[arg(long)]
        no_morale: bool,
        /// Keep the board on display only: owners never sack AI clubs' managers (on by
        /// default for v2 careers).
        #[arg(long)]
        no_sackings: bool,
        /// Players have contracts: wages and expiry dates (spec 06 §5.11; M4, opt-in).
        #[arg(long)]
        contracts: bool,
        /// Played divisions in the English world: 2 (the Premier League and the
        /// Championship) or 3 (League One too, with League Two as the pool; M4c P1, in
        /// development).
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(2..=3))]
        divisions: u8,
        /// Give the clubs books (finance plan steps F2-F5; English v2 careers only), opened
        /// from the bundled synthetic pack (`synthetic`, the default) or another opening pack
        /// (a path), with contracts switched on; the payroll, matchday, league money,
        /// commercial income and overheads post as the season runs and each season turns
        /// into the next. `empty` leaves them
        /// empty for the acceptance fixture.
        #[arg(long, num_args = 0..=1, default_missing_value = "synthetic", value_name = "OPENING")]
        finance: Option<String>,
        /// What the boards do with the books: `observe` records what is spent and refuses
        /// nothing; `enforce` has each board approve every renewal and signing against its
        /// wage budget and cash (finance plan step F7, in development).
        #[arg(long, value_enum, default_value = "observe", requires = "finance")]
        budgets: Budgets,
        /// The leagues' squad-cost rules (finance plan step F8, in development): `observe`
        /// files each club's simulated test on its date; `enforce` adds the Premier League's
        /// points and levy orders and the Championship's refusals, and needs
        /// `--budgets enforce`. Left out, nothing is tested.
        #[arg(long, value_enum, requires = "finance")]
        cost_rules: Option<Budgets>,
        /// Clubs buy and sell contracted players in each window (M5, in development). Every
        /// deal goes through the buyer's board, so it needs `--budgets enforce`.
        #[arg(long, requires = "finance")]
        transfers: bool,
        /// Know other clubs' players only by what the public and the scouts have seen of
        /// them (M5, in development). Every view is a range, and `sim-cli scout` sends the
        /// scouts. It needs `--transfers`.
        #[arg(long, requires = "transfers")]
        scouting: bool,
        /// Give every club named staff who come and go, and whom the manager can replace
        /// (spec 09, in development); `sim-cli staff` shows yours.
        #[arg(long, requires = "finance")]
        staff: bool,
        /// Every club sets its ticket prices each summer, a gate's money follows the crowd
        /// that came, and dearer tickets cost crowds (spec 07 §5.9, in development);
        /// `sim-cli tickets` shows and sets yours.
        #[arg(long, requires = "finance")]
        tickets: bool,
        /// Let clubs change hands: an owner may put his up for sale, and a buyer who can pay
        /// and is approved takes it over (spec 07 §5.21-§5.22, in development); needs
        /// `--budgets enforce`. `sim-cli owners` shows who is selling.
        #[arg(long, requires = "finance")]
        owners: bool,
        /// What a club puts into its training ground and academy changes how its players and
        /// boys grow, and academies rise and fall between categories (spec 09 §5.1, §5.7, in
        /// development); needs `--transfers` and `--development`. `sim-cli facilities` shows
        /// yours and sets what is built.
        #[arg(long, requires_all = ["transfers", "development"])]
        facilities: bool,
        /// Give every club an academy of named boys who come in at 15, are reviewed in
        /// December and May, and turn professional or go (spec 09, in development); needs
        /// --contracts (or --finance) and --development. `sim-cli youth` shows yours.
        #[arg(long)]
        youth: bool,
        /// Tactical ideas spread: clubs take up what works for others, rehearse the answer
        /// to it and drop what stops paying (spec 03 §5.11, in development); `sim-cli ideas`
        /// shows who does what.
        #[arg(long, conflicts_with_all = ["no_discipline", "no_morale"])]
        ideas: bool,
        /// Play the country's domestic cup, and in England the EFL Cup beside the FA Cup
        /// (M8, in development); needs a country's world on the v2 engine. `sim-cli cup`
        /// shows the draws.
        #[arg(long)]
        cups: bool,
        /// Play UEFA's competitions beside the country's (M8, in development): its clubs meet
        /// clubs from abroad with made-up squads, and everything else is a quick result.
        /// `sim-cli europe` shows the tables and the draws.
        #[arg(long, requires = "cups")]
        europe: bool,
        /// Set out to do something: `adrift` (stay up from minus twelve points), `homegrown`
        /// (three seasons without a signing), `climb` (up to the top division in five
        /// seasons), `cup` (play in the last four of one from below it), `thrift` (finish first
        /// and never pay a fee) or `jobless` (start without a club, and have one in the top
        /// division in five seasons; `--club` is not needed). Nothing else about the career changes; `sim-cli challenge` judges it.
        #[arg(long, value_name = "KIND")]
        challenge: Option<sim_core::challenge::Kind>,
    },
    /// Show public decisions and their effects in simulated cases.
    Cases { career: PathBuf },
    /// Appeal a tribunal's order on your club within fourteen days (`cases` lists them).
    /// The order stands meanwhile unless a stay is granted.
    Appeal {
        career: PathBuf,
        /// The case's number.
        #[arg(long)]
        case: u32,
        /// Also ask for the order to wait until the appeal is decided.
        #[arg(long, conflicts_with = "withdraw")]
        stay: bool,
        /// Drop an appeal that is still waiting, and let the order stand.
        #[arg(long)]
        withdraw: bool,
    },
    /// List clubs, venues and codes for a league.
    Clubs {
        #[arg(long, default_value = "premier-league", value_parser = world_pack_names())]
        pack: String,
    },
    /// Show the current date, next fixture and team-sheet status.
    Status { career: PathBuf },
    /// Advance a saved career and commit any fixture results.
    Advance {
        career: PathBuf,
        #[arg(long, default_value = "next-stop", value_parser = parse_until, value_name = "season|next-stop|full-time|TIMESTAMP")]
        until: Until,
        #[arg(long, default_value_t = WorkerCount::all())]
        workers: WorkerCount,
        #[arg(long)]
        command_id: Option<u64>,
    },
    /// Play to the end of the season with the assistant's team sheets, as repeated
    /// `lineup --auto` and `advance --until full-time` would, in one run.
    Play {
        career: PathBuf,
        #[arg(long, default_value_t = WorkerCount::all())]
        workers: WorkerCount,
    },
    /// Print the deterministic state hash of a saved career.
    Hash { career: PathBuf },
    /// Check the SQLite file and career state.
    Integrity { career: PathBuf },
    /// Show the club’s available players and their IDs.
    Squad { career: PathBuf },
    /// Show spec 04's attributes on the 1-20 scale. These are hidden truth for testing;
    /// what the manager may see comes with scouting.
    Attributes {
        career: PathBuf,
        /// Another club's code (the managed club by default).
        #[arg(long)]
        club: Option<String>,
        /// One player's full sheet.
        #[arg(long)]
        player: Option<u64>,
    },
    /// Submit the matchday XI and bench using player IDs from the squad.
    Lineup {
        career: PathBuf,
        #[arg(long, conflicts_with_all = ["xi", "bench"])]
        auto: bool,
        #[arg(long, value_delimiter = ',', required_unless_present = "auto")]
        xi: Vec<u64>,
        #[arg(long, value_delimiter = ',', required_unless_present = "auto")]
        bench: Vec<u64>,
        #[arg(long)]
        command_id: Option<u64>,
    },
    /// Show the current league table.
    Table {
        career: PathBuf,
        /// A division other than the managed club's (1 = the top; the English world has 2, the
        /// others 3). One played in groups shows every group's table.
        #[arg(long)]
        division: Option<u8>,
    },
    /// Show the managed club’s full schedule and results.
    Fixtures { career: PathBuf },
    /// Show the paused or full-time match report: stats, timeline and player grades.
    Match { career: PathBuf },
    /// Replay a v2 match for the 2D viewer (spec 11): the paused match up to its stop, or
    /// a played fixture. Prints a summary; --json writes the viewer feed.
    Watch {
        career: PathBuf,
        /// A fixture ID from `fixtures`; defaults to the paused or latest managed match.
        #[arg(long)]
        fixture: Option<u64>,
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// The opposition brief for the next match (spec 03 §5.8): likely shape and XI, and
    /// one weakness with the chances that show it, from their matches already played.
    Brief { career: PathBuf },
    /// Make a substitution while the managed match is paused (45′, 60′, 70′ or 80′).
    Sub {
        career: PathBuf,
        #[arg(long)]
        off: u64,
        #[arg(long)]
        on: u64,
    },
    /// Show or set the ranked set-piece takers, e.g. `--penalty 12,40 --corner-left 7`.
    /// The first listed player on the pitch takes it; an empty list (`--penalty ''`) leaves
    /// it to the best player on the pitch. While a v2 match is paused the change applies
    /// from this stop.
    Takers {
        career: PathBuf,
        #[arg(long, value_name = "IDS")]
        corner_left: Option<String>,
        #[arg(long, value_name = "IDS")]
        corner_right: Option<String>,
        /// Free kicks in shooting range.
        #[arg(long, value_name = "IDS")]
        free_kick_shot: Option<String>,
        /// Free kicks crossed into the box.
        #[arg(long, value_name = "IDS")]
        free_kick_cross: Option<String>,
        /// Up to five, in order.
        #[arg(long, value_name = "IDS")]
        penalty: Option<String>,
        #[arg(long, value_name = "IDS")]
        long_throw: Option<String>,
        /// Start from the staff's ranking (the fit players best at each).
        #[arg(long, conflicts_with = "clear")]
        suggested: bool,
        /// Start from an empty book.
        #[arg(long)]
        clear: bool,
    },
    /// Show or set the v2 plan: formation, instructions and roles, e.g. `433,line=0.5,
    /// press=0.8,overlap-left,tempo=high,width=-1,risk=cautious,role=RB:FB-O:push`. The
    /// team instructions take notches: tempo, shooting and crossing −1..1 (slow/high,
    /// work/on-sight, by-line/early), width and risk −2..2, counter −1..1 (keep/counter),
    /// compact −1..1 (stretched/compact), funnel −1..1 (wide/inside), tackling −1..1
    /// (feet/hard), open-marking −1..1 (zonal/man) and trap 0..1 (off/on, with a line of 0
    /// or higher). Press triggers are a set joined by
    /// `+` (back-pass, keeper, touchline, back-to-goal, slow-carrier, or none); the default
    /// is back-pass+keeper+touchline.
    /// Roles are spec 03's codes
    /// (CB-C, CB-P, CB-W, FB-H, FB-O, FB-W, CM-B, CM-C, WA-I, WA-T, ST-F, ST-T) with a duty
    /// (hold, mix, push); the formations are 433, 4231, 442, 343, 352 and 532. While a v2
    /// match is paused the change applies from this stop.
    Plan {
        career: PathBuf,
        spec: Option<String>,
    },
    /// Verify and save a backup. Without --out, keep the three latest backups beside the career.
    Backup {
        career: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Audit a real pack's XI, reserve depth and positional rankings (private truth).
    Rankings {
        #[arg(long, default_value = "premier-league", value_parser = ranked_pack_names())]
        pack: String,
        #[arg(long)]
        squads: PathBuf,
        #[arg(long)]
        ea: PathBuf,
        /// Average the position-specific engine skills over independent world seeds.
        #[arg(long, default_value_t = 32)]
        draws: u32,
        /// Include all players as machine-readable data on stdout.
        #[arg(long)]
        json: bool,
    },
    /// Play whole league seasons headless and compare league statistics with the
    /// real calibration targets (spec 02). Exits non-zero if a pooled target is missed.
    Calibrate {
        #[arg(long, default_value = "premier-league", value_parser = world_pack_names())]
        pack: String,
        /// The division to measure (1 = the top; the English world's 2 is the Championship).
        #[arg(long, default_value_t = 1)]
        division: u8,
        #[arg(long, default_value_t = 20)]
        seasons: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = WorkerCount::all())]
        workers: WorkerCount,
        #[arg(long, value_enum, default_value = "v2")]
        engine: Engine,
        /// Play on real squads (a squad pack from data/build_squad_pack.py; private).
        #[arg(long, requires = "ea", value_name = "FILE")]
        squads: Option<PathBuf>,
        /// The canonical EA rows the squads are seeded from.
        #[arg(long, requires = "squads", value_name = "FILE")]
        ea: Option<PathBuf>,
        /// Let players develop week by week through each season (spec 04 §5.4).
        #[arg(long)]
        development: bool,
        /// Play without cards and suspensions, as careers created before they were the default.
        #[arg(long)]
        no_discipline: bool,
        /// Condition from M1's appearance model, as careers created before the load model.
        #[arg(long)]
        no_training: bool,
        /// Morale on display only, as careers created before confidence touched execution.
        #[arg(long)]
        no_morale: bool,
        /// The board on display only, as careers created before owners sacked managers.
        #[arg(long)]
        no_sackings: bool,
        /// Give players contracts (opt-in, as for `new`).
        #[arg(long)]
        contracts: bool,
        /// Play the country's domestic cup beside the leagues (opt-in, as for `new`).
        #[arg(long)]
        cups: bool,
        /// Let tactical ideas spread (opt-in, as for `new`).
        #[arg(long, conflicts_with_all = ["no_discipline", "no_morale"])]
        ideas: bool,
        /// A national world only: play each seed's world through this many rollovers,
        /// with promotion and relegation, and report each season's results by division
        /// (`--seasons` is then the number of seeds).
        #[arg(long, default_value_t = 0)]
        rollovers: u32,
        /// Played divisions in the English world (3 adds League One; M4c P1, in
        /// development).
        #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u8).range(2..=3))]
        divisions: u8,
    },
    /// The sports-science report: the staff's training week, each player's loads, and the
    /// workload (`--workload light|normal|heavy`, from tomorrow).
    Training {
        career: PathBuf,
        /// A club code; the managed club by default.
        #[arg(long)]
        club: Option<String>,
        #[arg(long, value_enum)]
        workload: Option<WorkloadArg>,
    },
    /// Morale (spec 04 §5.13-§5.14): each player's role, minutes against what it
    /// expects, playing-time satisfaction, confidence, trust and happiness (truth, for
    /// testing).
    Morale {
        career: PathBuf,
        /// A club code; the managed club by default.
        #[arg(long)]
        club: Option<String>,
    },
    /// The awards of a division: the month's, the week's team and the season's (spec 05
    /// §5.19), or what one player has won.
    Awards(awards::AwardsArgs),
    /// How many came: a division's gates, how full its grounds were, the best and the worst,
    /// or one club's crowds match by match (spec 07 §5.8).
    Crowds(crowds::CrowdsArgs),
    /// How the supporters feel: a division's clubs, or one club's three kinds of supporter,
    /// what moves them, the surveys and the protests (spec 10 §5.7 and §5.8).
    Fans(fans::FansArgs),
    /// What the career set out to do and how it stands (careers created with `--challenge`).
    Challenge(challenge::ChallengeArgs),
    /// What has happened, the biggest story first: results, trophies, managers, transfers,
    /// owners, protests, awards and injuries (spec 10 §5.1).
    News(news::NewsArgs),
    /// What the press asks you after a match, and what you say (spec 10 §5.5 and §5.6).
    Press(press::PressArgs),
    /// The domestic cups of a season, round by round: the draws, the results and who won
    /// (spec 08 §5.3; careers created with `--cups`, and the FA Cup in every English one).
    Cup(cup::CupArgs),
    /// UEFA's competitions of a season: the tables, the ties and how the country's clubs did
    /// (spec 08; careers created with `--europe`).
    Europe(europe::EuropeArgs),
    /// What the papers make of a division's players this month: ratings out of 20, prices and
    /// who moved, or every edition of one player (spec 05 §5.13 and §5.16).
    Ratings(ratings::RatingsArgs),
    /// Show the seasons gone by, a club's past, a player's career or the records.
    Almanac(almanac::AlmanacArgs),
    /// World Health: each finished season's figures and the plan's alarms (PLAN §8). The
    /// checks on drift need seven seasons.
    Health(health::HealthArgs),
    /// What anybody can know of a player: his public level, how well known he is, his
    /// season against others who play where he does, and what he has won.
    Profile {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        #[arg(long)]
        json: bool,
    },
    /// Contracts (spec 06 §5.11): a club's wage bill and each player's wage, share of
    /// the bill and expiry date, best paid first.
    Contracts {
        career: PathBuf,
        /// A club code; the managed club by default.
        #[arg(long)]
        club: Option<String>,
        /// One line a club: its bill, top earner's and median player's shares.
        #[arg(long)]
        all: bool,
        /// The players without a club (free agents), with their asking wages.
        #[arg(long)]
        free: bool,
        /// Hand your club's renewals and signings to the assistant (on, the default) or
        /// take them over (off): then only your offers renew or sign anyone.
        #[arg(long, value_parser = ["on", "off"])]
        assistant: Option<String>,
    },
    /// Transfers between clubs so far (careers created with `--transfers`), latest last,
    /// with each window's totals. Fees are simulated.
    Transfers {
        career: PathBuf,
        /// Only deals to or from this club.
        #[arg(long)]
        club: Option<String>,
        /// Only each window's totals.
        #[arg(long)]
        totals: bool,
    },
    /// Your scouts, what they have seen and whom they put forward (careers created with
    /// `--scouting`).
    Scout {
        #[command(subcommand)]
        command: scouting::ScoutCommand,
    },
    /// Your club's owner, the clubs for sale and those that have changed hands (careers
    /// created with `--owners`).
    Owners {
        career: PathBuf,
        /// Only this club, by its code.
        #[arg(long)]
        club: Option<String>,
        /// Every club's owner.
        #[arg(long)]
        all: bool,
    },
    /// Your staff, who is looking for work and your hires (careers created with `--staff`).
    Staff {
        #[command(subcommand)]
        command: staff::StaffCommand,
    },
    /// A club's ticket prices, its season-ticket holders and what a change would do; `--set`
    /// decides yours for next season (careers created with `--tickets`).
    Tickets(tickets::TicketsArgs),
    /// A club's training ground and academy: what it has built, how it stands and its
    /// academy's category, and what you want built (careers created with `--facilities`).
    Facilities(facilities::FacilitiesArgs),
    /// Your academy's boys and what is to be done with them (careers created with
    /// `--youth`).
    Youth {
        #[command(subcommand)]
        command: youth::YouthCommand,
    },
    /// Who throws long and who presses at once, what the clubs make of it and who has
    /// rehearsed the answer (careers created with `--ideas`).
    Ideas(ideas::IdeasArgs),
    /// Your business at the transfer market (careers created with `--transfers`): bids,
    /// your transfer list and the clubs asking about your players. Everything is answered
    /// at the next Monday review, and an advance stops at each while a window is open.
    Market {
        #[command(subcommand)]
        command: transfers::MarketCommand,
    },
    /// Offer one of your players a new contract (contracts model 2). He answers at the
    /// next Monday review; `sim-cli contracts` shows the answer.
    Renew {
        career: PathBuf,
        /// The player's id (`sim-cli contracts` lists them).
        #[arg(long)]
        player: u64,
        /// £ a week.
        #[arg(long)]
        wage: u32,
        /// Seasons from this one: 1 ends this coming 30 June.
        #[arg(long)]
        seasons: u16,
    },
    /// Offer a free agent a contract (`sim-cli contracts --free` lists them and their
    /// asks). He answers at the next Monday review.
    Sign {
        career: PathBuf,
        #[arg(long)]
        player: u64,
        /// £ a week: at least his ask; more makes him likelier to join.
        #[arg(long)]
        wage: u32,
        #[arg(long)]
        seasons: u16,
    },
    /// The board (spec 07 §5.23-§5.25): each club's target, projected points, the board's
    /// confidence and the chance of a sacking at this week's review (display only).
    Board {
        career: PathBuf,
        /// Show one club's weekly reviews this season.
        #[arg(long)]
        club: Option<String>,
    },
    /// Talk to one of your players (morale model 3; spec 04 §5.15-§5.16). His situation
    /// sets the topic; you choose the intent and tone, and for `--intent promise` the
    /// promise. It lands at his next weekly review.
    Talk {
        career: PathBuf,
        /// The player's id (`sim-cli morale` lists them).
        #[arg(long)]
        player: u64,
        #[arg(long, value_enum)]
        intent: IntentArg,
        #[arg(long, value_enum, default_value = "direct")]
        tone: ToneArg,
        /// With `--intent promise`: STARTS/MATCHES, e.g. 3/5 promises three starts in his
        /// next five league matches he is fit for.
        #[arg(long)]
        promise: Option<String>,
    },
    /// Your career and the job market (board model 3): your reputation, the clubs you
    /// have managed, and the vacancies open now with what each club made of you.
    Jobs {
        career: PathBuf,
    },
    /// Who manages every club and who is out of work; with --person, one manager's career
    /// (board model 4).
    Managers {
        career: PathBuf,
        /// A manager's number (the list shows them).
        #[arg(long, conflicts_with = "free")]
        person: Option<u32>,
        /// Only the ones out of work.
        #[arg(long)]
        free: bool,
    },
    /// Apply for a vacancy before its shortlist is settled, in work or out of it.
    Apply {
        career: PathBuf,
        /// The club's code (`sim-cli jobs` lists the vacancies).
        #[arg(long)]
        club: String,
    },
    /// Accept a club's offer: you take charge at its appointment, and leave the club you have in the morning.
    Accept {
        career: PathBuf,
        #[arg(long)]
        club: String,
    },
    /// Hand in your notice: you go when the board next meets, and look for another job.
    Resign {
        career: PathBuf,
        /// Take it back.
        #[arg(long)]
        stay: bool,
    },
    /// One of the desktop's pages as the JSON it is given: '{"page":"money"}'.
    Page { career: PathBuf, ask: String },
    /// Do what one of its buttons does: '{"do":"shortlist","person":10203,"on":true}'.
    Act { career: PathBuf, act: String },
    /// Answer the desktop's commands over a pipe, for looking at the interface in a browser.
    Desk { career: PathBuf },
    /// Restore the newest verified rotating backup into a new file.
    Restore {
        career: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Finance diagnostics (finance plan F1): the fictional acceptance fixture.
    Finance {
        #[command(subcommand)]
        command: finance::FinanceCommand,
    },
    /// The v2 possession-chain engine (M2 tactical slice): matches, chains, experiments.
    V2 {
        #[command(subcommand)]
        command: v2::V2Command,
    },
    /// Map a canonical EA ratings file (design §B) and report it: the reference cohort,
    /// rows it can't read, where attributes come from, and one player's seed. The file
    /// stays local and git-ignored (data/private/).
    Ea {
        /// Canonical rows, one JSON object a line (data/import_ea.py writes them).
        rows: PathBuf,
        /// The snapshot manifest with the source file's SHA-256 (default: ROWS with
        /// .manifest.json in place of its extension).
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Show one player's seed: his EA id.
        #[arg(long)]
        player: Option<u64>,
        /// The world seed for the player's draw.
        #[arg(long, default_value = "1")]
        seed: u64,
        /// Seed the player at this consensus level (EA's overall scale), as a real squad
        /// pack does, instead of at EA's own.
        #[arg(long, requires = "player")]
        level: Option<f64>,
    },
    /// Upgrade an older career into a separate file.
    Migrate {
        career: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
}

/// A cup tie or a European night as a board took it.
fn board_tie(world: &sim_core::World, tie: &sim_core::board::Tie) -> String {
    use sim_core::board::TieKind;
    let round = world.round_of(tie.event).unwrap_or("Cup tie");
    let club = world.matchday().and_then(|state| state.side(tie.opponent)).map_or("", |club| club.name.as_str());
    let came = match (tie.kind, tie.came == 1.0) {
        (TieKind::Night, one) => format!("{:.0} point{} ({:.1} expected)", tie.came, if one { "" } else { "s" }, tie.expected),
        (kind, went) => {
            let what = match (kind == TieKind::Final, went) {
                (true, true) => "won it",
                (true, false) => "lost it",
                (false, true) => "went through",
                (false, false) => "went out",
            };
            format!("{what} ({:.0}% chance)", 100.0 * tie.expected)
        }
    };
    format!("{round}, {club}: {came}")
}

fn ordinal(n: u8) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn topic_label(topic: sim_core::talk::Topic) -> &'static str {
    match topic {
        sim_core::talk::Topic::PlayingTime => "minutes",
        sim_core::talk::Topic::Transfer => "transfer",
        sim_core::talk::Topic::Confidence => "confidence",
        sim_core::talk::Topic::General => "general",
    }
}

fn quality_label(quality: f64) -> &'static str {
    match quality {
        q if q >= 0.5 => "went well",
        q if q >= 0.1 => "helped",
        q if q > -0.1 => "no change",
        q if q > -0.5 => "fell flat",
        _ => "backfired",
    }
}

fn world_pack_names() -> PossibleValuesParser {
    PossibleValuesParser::new(sim_core::world_packs())
}

/// Rankings read a squad pack, so the three-tier English world is named for its own.
fn ranked_pack_names() -> PossibleValuesParser {
    PossibleValuesParser::new(sim_core::world_packs().chain([sim_core::ENGLAND_THREE]))
}

fn career_packs() -> PossibleValuesParser {
    PossibleValuesParser::new(["stub", "english-test"].into_iter().chain(sim_core::world_packs()))
}

#[derive(Clone, Copy, ValueEnum)]
enum IntentArg {
    Reassure,
    Praise,
    Challenge,
    Warn,
    Explain,
    Listen,
    Promise,
    Refuse,
}

impl From<IntentArg> for sim_core::talk::Intent {
    fn from(intent: IntentArg) -> Self {
        match intent {
            IntentArg::Reassure => Self::Reassure,
            IntentArg::Praise => Self::Praise,
            IntentArg::Challenge => Self::Challenge,
            IntentArg::Warn => Self::Warn,
            IntentArg::Explain => Self::Explain,
            IntentArg::Listen => Self::Listen,
            IntentArg::Promise => Self::Promise,
            IntentArg::Refuse => Self::Refuse,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum ToneArg {
    Gentle,
    Direct,
    Firm,
}

impl From<ToneArg> for sim_core::talk::Tone {
    fn from(tone: ToneArg) -> Self {
        match tone {
            ToneArg::Gentle => Self::Gentle,
            ToneArg::Direct => Self::Direct,
            ToneArg::Firm => Self::Firm,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum WorkloadArg {
    Light,
    Normal,
    Heavy,
}

impl From<WorkloadArg> for sim_core::training::Workload {
    fn from(workload: WorkloadArg) -> Self {
        match workload {
            WorkloadArg::Light => Self::Light,
            WorkloadArg::Normal => Self::Normal,
            WorkloadArg::Heavy => Self::Heavy,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Engine {
    V1,
    V2,
}

impl From<Engine> for sim_core::v2::career::MatchEngine {
    fn from(engine: Engine) -> Self {
        match engine {
            Engine::V1 => Self::V1,
            Engine::V2 => Self::V2,
        }
    }
}

fn parse_until(value: &str) -> Result<Until, ParseInstantError> {
    match value {
        "season" => Ok(Until::SeasonEnd),
        "next-stop" => Ok(Until::NextStop),
        "full-time" => Ok(Until::FullTime),
        _ => value.parse().map(Until::Instant),
    }
}

fn club_name(clubs: &[Club], team: TeamId) -> &str {
    &clubs
        .iter()
        .find(|club| club.id == team)
        .expect("fixture team is in the pack")
        .name
}

/// The managed squad's attributes by domain: each domain's mean on the 1-20 scale.
fn print_attribute_table(squad: &[PlayerAttributes]) {
    println!(
        "{:>5}  {:<22} {:<4} {:>4} {:>4} {:>3}  {:>4} {:>4} {:>4} {:>4}",
        "ID", "Player", "Pos", "Ht", "Foot", "WF", "Tech", "Ment", "Phys", "GK"
    );
    for p in squad {
        let a = &p.attributes;
        let mean = |domain: Domain| {
            let values: Vec<f64> = CATALOGUE
                .iter()
                .enumerate()
                .filter(|(_, def)| def.domain == domain)
                .filter_map(|(i, _)| a.get(i))
                .map(|z| f64::from(display(z)))
                .collect();
            if values.is_empty() {
                "—".to_string()
            } else {
                format!("{:.1}", values.iter().sum::<f64>() / values.len() as f64)
            }
        };
        println!(
            "{:>5}  {:<22} {:<4} {:>4} {:>4} {:>3}  {:>4} {:>4} {:>4} {:>4}",
            p.id.0,
            p.name,
            p.primary.code(),
            a.height_cm(),
            &a.foot.label()[..1],
            a.weak_foot,
            mean(Domain::Technical),
            mean(Domain::Mental),
            mean(Domain::Physical),
            mean(Domain::Goalkeeping),
        );
    }
}

/// One player's attributes, domain by domain, with each truth z and the simulated ones
/// (nothing reads them yet; drawn from positional priors) marked.
fn print_attribute_sheet(p: &PlayerAttributes) {
    let a = &p.attributes;
    let note = |index: usize| match a.source(index) {
        Source::Simulated => " (simulated)",
        _ => "",
    };
    println!("{} ({}, ID {})", p.name, p.primary.code(), p.id.0);
    println!(
        "Height {} cm{} · weight {:.0} kg{} · {} foot{} · weak foot {}/5{}",
        a.height_cm(),
        note(HEIGHT_SOURCE),
        a.weight_kg,
        note(WEIGHT_SOURCE),
        a.foot.label(),
        note(FOOT_SOURCE),
        a.weak_foot,
        note(WEAK_FOOT_SOURCE),
    );
    for domain in [Domain::Technical, Domain::Mental, Domain::Physical, Domain::Goalkeeping] {
        println!("\n{}", domain.label());
        for (i, def) in CATALOGUE.iter().enumerate().filter(|(_, d)| d.domain == domain) {
            match a.get(i) {
                Some(z) => println!(
                    "  {:<4} {:<18} {:>2}  {:>+6.2}{}",
                    def.id,
                    def.label,
                    display(z),
                    z,
                    match a.source(i) {
                        Source::Generated => String::new(),
                        source => format!("  {}", source.label()),
                    }
                ),
                None => println!("  {:<4} {:<18}  —", def.id, def.label),
            }
        }
    }
}

fn matchday(career: &sim_store::Career) -> Result<MatchdayView, sim_core::WorldError> {
    career.world.matchday_view()?.ok_or(if career.world.matchday().is_some() {
        sim_core::WorldError::Unemployed
    } else {
        sim_core::WorldError::NoMatchday
    })
}

/// The clubs that would have him now while he has one of his own.
fn offers(world: &sim_core::World) -> Vec<String> {
    let Some(jobs) = world.managed_club().and_then(|_| world.jobs().ok()).filter(|jobs| jobs.agreed.is_none()) else { return Vec::new() };
    jobs.vacancies.iter().filter(|v| v.verdict == Some(sim_core::Verdict::Offered))
        .map(|v| format!("{} want you as their manager. Say yes with sim-cli accept --club {} before {}.", v.name, v.code, day(v.vacancy.appointed)))
        .collect()
}

/// One line on a manager out of work: since when, his reputation and any club he has
/// agreed to join.
fn out_of_work(world: &sim_core::World) {
    let Ok(jobs) = world.jobs() else { return };
    let clubs = &world.matchday().expect("a career").clubs;
    let name = |team: TeamId| clubs.get(&team).map_or("?", |club| club.name.as_str());
    match jobs.agreed {
        Some((club, at)) => println!("You have agreed to join {}: you take charge on {}.", name(club), day(at)),
        None => {
            let open = jobs.vacancies.iter().filter(|v| v.verdict.is_none()).count();
            let offers = jobs.vacancies.iter().filter(|v| v.verdict == Some(sim_core::Verdict::Offered)).count();
            println!(
                "Out of work{}. Reputation {:.0}. {open} vacancies open, {offers} offers: see sim-cli jobs.",
                jobs.out_of_work_since.map_or_else(String::new, |at| format!(" since {}", day(at))),
                jobs.reputation,
            );
        }
    }
}

fn player_name(view: &MatchdayView, id: PersonId) -> &str {
    &view
        .players
        .iter()
        .find(|player| player.id == id)
        .expect("substitutions belong to the managed club")
        .name
}

fn pause_label(minute: u32) -> String {
    if minute == 45 {
        "Halftime".into()
    } else {
        format!("Paused at {minute}′")
    }
}

fn print_stats(view: &MatchdayView, report: &MatchReport) {
    let [home, away] = &report.stats;
    let on_target = |stats: &sim_core::TeamStats| {
        stats
            .on_target
            .map_or("—".into(), |count| count.to_string())
    };
    println!(
        "{:<14} {:>6} {:>6}",
        "",
        view.clubs.iter().find(|c| c.id == home.team).map_or("", |c| &c.code),
        view.clubs.iter().find(|c| c.id == away.team).map_or("", |c| &c.code)
    );
    println!("{:<14} {:>6} {:>6}", "Shots", home.shots, away.shots);
    println!("{:<14} {:>6} {:>6}", "On target", on_target(home), on_target(away));
    println!("{:<14} {:>6.2} {:>6.2}", "xG", home.xg, away.xg);
}

fn print_timeline(
    view: &MatchdayView,
    shots: &[ShotView],
    changes: &[SubstitutionView],
    injuries: &[sim_core::MatchInjuryView],
    cards: &[sim_core::MatchCardView],
) {
    let mut lines: Vec<(u32, u8, String)> = shots
        .iter()
        .map(|shot| {
            let action = match (shot.goal, shot.on_target) {
                (true, _) => "scores",
                (false, Some(true)) => "forces a save",
                (false, Some(false)) => "misses",
                (false, None) => "has a shot",
            };
            let xg = shot.xg.map_or(String::new(), |xg| format!(" ({xg:.2} xG)"));
            (
                shot.minute,
                0,
                format!(
                    "{:>2}′ {} {action}{xg} · {}",
                    shot.minute,
                    shot.player,
                    club_name(&view.clubs, shot.team)
                ),
            )
        })
        .collect();
    lines.extend(changes.iter().map(|change| {
        (
            change.minute,
            1,
            format!(
                "{:>2}′ Substitution · {}: {} off, {} on",
                change.minute,
                club_name(&view.clubs, change.team),
                change.off_name,
                change.on_name
            ),
        )
    }));
    lines.extend(injuries.iter().map(|injury| {
        let status = if injury.removed {
            "cannot continue"
        } else {
            "plays on"
        };
        (
            injury.minute,
            1,
            format!(
                "{:>2}′ Injury · {}: {} ({}, about {} days, {}-{}), {status}",
                injury.minute,
                club_name(&view.clubs, injury.team),
                injury.name,
                injury.label,
                injury.days,
                injury.range[0],
                injury.range[1]
            ),
        )
    }));
    lines.extend(cards.iter().map(|card| {
        (
            card.minute,
            1,
            format!(
                "{:>2}′ {} · {}: {}",
                card.minute,
                card.label[..1].to_uppercase() + &card.label[1..],
                club_name(&view.clubs, card.team),
                card.name
            ),
        )
    }));
    lines.sort_by_key(|(minute, order, _)| (*minute, *order));
    for (_, _, line) in lines {
        println!("{line}");
    }
}

fn print_grades(view: &MatchdayView, report: &MatchReport, press: &[sim_core::PressRow]) {
    println!(
        "{:<22} {:<10} {:>4} {:>4} {:>6} {:>6} {:>6}{}",
        "Player", "Position", "Min", "Gls", "Shots", "Grade", "Cond",
        if press.is_empty() { "" } else { "  Papers" }
    );
    for line in report.players.iter().filter(|line| line.line.team == view.club) {
        println!(
            "{:<22} {:<10} {:>4} {:>4} {:>6} {:>6} {:>6}{}",
            line.name,
            line.slot.map_or_else(|| format!("{:?}", line.position), |pos| pos.code().into()),
            line.line.minutes,
            line.line.goals,
            line.line.shots,
            line.line
                .grade
                .map_or("—".into(), |grade| format!("{grade:.1}")),
            line.condition
                .map_or(String::new(), |condition| format!("{condition}%")),
            press.iter().find(|p| p.person == line.line.person).map_or(String::new(), |p| {
                let [a, b] = sim_core::awards::PRINTED.map(|k| p.marks[k]);
                format!("  {a} {b}{}", if p.player_of_the_match { "  player of the match" } else { "" })
            }),
        );
        if let Some(assessment) = &line.line.assessment {
            use sim_core::v2::assessment::Category;
            if assessment.grade_tenths.is_some() {
                let categories = Category::ALL.into_iter().zip(assessment.category_tenths)
                    .map(|(category, points)| {
                        format!("{} {:+.1}", category.label(), f64::from(points) / 10.0)
                    }).collect::<Vec<_>>();
                println!("  {}", categories.join(" · "));
            }
            for action in &assessment.actions {
                println!("  {}′ {} (possession {})", action.minute, action.category.label(),
                    action.chain);
            }
        }
    }
    if !press.is_empty() {
        let [a, b] = sim_core::awards::PRINTED.map(|k| sim_core::awards::OUTLETS[k].name);
        println!("Papers: opinion, {a} then {b}.");
        let theirs = press.iter().find(|p| p.player_of_the_match && p.team != view.club);
        if let Some(name) = theirs.and_then(|p| report.players.iter().find(|l| l.line.person == p.person)).map(|l| &l.name) {
            println!("Player of the match: {name}, for them.");
        }
    }
}

/// Make a contract offer and print the receipt.
fn make_offer(
    career: &std::path::Path,
    player: u64,
    kind: sim_core::contract::OfferKind,
    wage: u32,
    seasons: u16,
) -> Result<(), Box<dyn Error>> {
    let loaded = sim_store::load(&career)?;
    let command = sim_store::OfferCommand::new(PersonId(player), kind, wage, seasons, loaded.revision)?;
    let (_, receipt) = sim_store::offer(&career, command)?;
    let against = match receipt.kind {
        sim_core::contract::OfferKind::Renew => "his current wage",
        sim_core::contract::OfferKind::Sign => "his ask",
    };
    println!(
        "Offered {}: £{} a week for {} season{} (against {} of £{}).",
        receipt.name, thousands(receipt.weekly), receipt.seasons,
        if receipt.seasons == 1 { "" } else { "s" }, against, thousands(receipt.reference),
    );
    println!(
        "Wage bill with open offers: £{} a week of the board's £{}.",
        thousands(receipt.committed.round() as u32), thousands(receipt.ceiling.round() as u32),
    );
    println!("He answers at the review on {}.", day(receipt.answer));
    Ok(())
}

fn run(command: Command) -> Result<(), Box<dyn Error>> {
    match command {
        Command::New {
            out,
            case_file,
            seed,
            pack,
            club,
            engine,
            squads,
            ea,
            development,
            no_discipline,
            no_training,
            no_morale,
            no_sackings,
            contracts,
            divisions,
            finance,
            budgets,
            cost_rules,
            transfers,
            scouting,
            staff,
            tickets,
            owners,
            facilities,
            youth,
            ideas,
            cups,
            europe,
            challenge,
        } => {
            let pack = if divisions == 3 {
                if pack != sim_core::ENGLAND {
                    return Err("--divisions 3 needs --pack england".into());
                }
                sim_core::ENGLAND_THREE.to_string()
            } else {
                pack
            };
            let v2 = sim_core::v2::career::MatchEngine::from(engine) == sim_core::v2::career::MatchEngine::V2;
            let (discipline, training) = (!no_discipline && v2, !no_training && v2);
            let morale = !no_morale && discipline;
            let sackings = !no_sackings && v2;
            let cases = if let Some(file) = case_file {
                let rows: Vec<sim_core::CaseInput> = serde_json::from_slice(&std::fs::read(file)?)?;
                if rows.is_empty() || matches!(pack.as_str(), "stub" | "english-test") {
                    return Err("--case-file needs a league pack and at least one simulated case".into());
                }
                rows
            } else {
                Vec::new()
            };
            let career = match pack.as_str() {
                "stub" | "english-test" if development || contracts || youth || finance.is_some() => {
                    return Err("--development, --contracts, --youth and --finance require a league pack".into());
                }
                "stub" | "english-test" if squads.is_some() || club.is_some() => {
                    return Err("--squads and --club require a league pack".into());
                }
                "stub" => sim_store::create(&out, seed)?,
                "english-test" => sim_store::create_matchday(&out, seed)?,
                pack => {
                    let mut clubs = sim_core::league_clubs(pack)?.into_iter();
                    let club = match club {
                        // Any will do: somebody else is in charge of it.
                        None if challenge == Some(sim_core::challenge::Kind::Jobless) => clubs.next().ok_or("no clubs")?,
                        None => return Err(format!("use --club with --pack {pack}").into()),
                        Some(code) => clubs.find(|club| club.code.eq_ignore_ascii_case(&code))
                            .ok_or_else(|| format!("unknown club {code}; use clubs --pack {pack}"))?,
                    };
                    let squads = match (squads, ea) {
                        (Some(squads), Some(ea)) => {
                            Some(SquadSource::load(&squads, &ea)?.seed_for(pack, seed)?)
                        }
                        _ => None,
                    };
                    let (real, summary) = squads.unzip();
                    let provisional = sim_core::provisional_kickoffs(pack)?;
                    let opening = match finance.as_deref() {
                        None => None,
                        Some("empty") => Some(sim_store::Opening::Empty),
                        Some("synthetic") => Some(sim_store::Opening::Pack(Box::new(
                            sim_core::synthetic_pack(pack).ok_or_else(|| format!("no synthetic opening pack covers {pack} yet; give --finance a file"))?,
                        ))),
                        Some(path) => {
                            let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
                            Some(sim_store::Opening::Pack(Box::new(sim_core::finance::pack::Pack::parse(&text)?)))
                        }
                    };
                    let controls = sim_store::Controls {
                        budgets: budgets == Budgets::Enforce,
                        cost_rules: cost_rules.map(|rules| match rules {
                            Budgets::Observe => sim_store::CostRules::Observe,
                            Budgets::Enforce => sim_store::CostRules::Enforce,
                        }),
                        transfers,
                        scouting,
                        staff,
                        tickets,
                        owners,
                        facilities,
                    };
                    let opening = match opening {
                        opening if controls == sim_store::Controls::default() => opening,
                        Some(sim_store::Opening::Pack(pack)) => Some(sim_store::Opening::Controlled(pack, controls)),
                        _ => return Err("--budgets enforce, --cost-rules, --transfers, --staff, --tickets, --owners and --facilities need books opened from a pack".into()),
                    };
                    let opened = match &opening {
                        Some(sim_store::Opening::Pack(pack) | sim_store::Opening::Controlled(pack, _)) => Some(pack.id.clone()),
                        _ => None,
                    };
                    // Books opened from a pack post a payroll, which reads the contracts.
                    let contracts = contracts || opened.is_some();
                    let career = sim_store::create_league_with_finance(
                        &out, pack, seed, club.id, engine.into(), real,
                        sim_core::Systems { development, discipline, training, morale, sackings, contracts, youth, ideas, cups, europe, challenge },
                        cases, opening,
                    )?;
                    match (&finance, opened) {
                        (_, Some(id)) => {
                            let clubs = career.world.books().map_or(0, |books| books.ledger().clubs().count());
                            println!("The clubs have books (finance model {}): {clubs} opened from {id}. The payroll, \
                                matchday, league money, commercial income and overheads post as the season runs, and each season turns into the next; contracts are on.", sim_core::FINANCE_MODEL);
                        }
                        (Some(_), None) => println!("The clubs have empty books (finance model {}); nothing posts to them yet.",
                            sim_core::FINANCE_MODEL),
                        _ => {}
                    }
                    if budgets == Budgets::Enforce {
                        println!("The boards approve every wage against their budgets and cash (spending model {}).",
                            sim_core::SPENDING_MODEL);
                    }
                    if let Some(rules) = cost_rules {
                        println!("The leagues' squad-cost rules run on simulated figures and {} (regulation model {}).",
                            if rules == Budgets::Enforce { "make orders" } else { "decide nothing" },
                            career.world.regulation_rule().map_or(0, |(_, model, _)| model));
                    }
                    if transfers {
                        println!("Clubs buy and sell players in each window (market model {}); `sim-cli transfers` lists the deals.",
                            sim_core::market::MODEL);
                    }
                    if scouting {
                        println!("Other clubs' players are known by what has been seen of them (scouting model {}); `sim-cli scout show` lists your scouts.",
                            sim_core::scouting::MODEL);
                    }
                    if staff {
                        println!("Every club has named staff (model {}); `sim-cli staff show` lists yours.", sim_core::staff::MODEL);
                    }
                    if tickets {
                        println!("Every club sets its ticket prices each summer (model {}); `sim-cli tickets` shows yours.", sim_core::finance::tickets::MODEL);
                    }
                    if owners {
                        println!("Clubs change hands (owners model {}); `sim-cli owners` shows who is selling.", sim_core::finance::takeover::MODEL);
                    }
                    if facilities {
                        println!("What clubs build changes how their players grow (facilities model {}); `sim-cli facilities` shows yours.", sim_core::finance::works::MODEL);
                    }
                    if youth {
                        println!("Every club has an academy (youth model {}); `sim-cli youth show` lists your boys.", sim_core::youth::MODEL);
                    }
                    if ideas {
                        println!("Tactical ideas spread between clubs (model {}); `sim-cli ideas` shows who uses what.", sim_core::ideas::MODEL);
                    }
                    if cups {
                        println!("The country's domestic cup is played (cups model {}); `sim-cli cup` shows the draws.", sim_core::CUPS_MODEL);
                    }
                    if europe {
                        println!("The country's clubs play in UEFA's competitions (Europe model {}); `sim-cli europe` shows them.", sim_core::EUROPE_MODEL);
                    }
                    if let Some(kind) = challenge {
                        let (title, about) = sim_store::pages::words::challenge_about(kind);
                        println!("{title}: {about} `sim-cli challenge` shows how it stands.");
                    }
                    if training {
                        println!("The staff plan each week's training; condition follows the loads (model {}).",
                            sim_core::training::MODEL);
                    }
                    if development {
                        println!("Players develop week by week (model {}).",
                            sim_core::DEVELOPMENT_MODEL);
                    }
                    if discipline {
                        println!("Cards are kept and suspensions served (model {}).",
                            sim_core::discipline::MODEL);
                    }
                    if provisional > 0 {
                        println!("{pack}: {provisional} kickoffs are provisional (UK time).");
                    }
                    if let Some(summary) = summary {
                        println!("{summary}");
                    }
                    career
                }
            };
            println!(
                "Created {} at {} (seed {seed}).",
                out.display(),
                career.world.now()
            );
        }
        Command::Clubs { pack } => {
            for club in sim_core::league_clubs(&pack)? {
                match sim_core::club_identity(&club.code) {
                    Some(id) => println!(
                        "{:<4} {:<26} {}, {}",
                        club.code, club.name, id.stadium, id.city
                    ),
                    None => println!("{:<4} {}", club.code, club.name),
                }
            }
        }
        Command::Cases { career } => {
            use sim_core::Decision::*;
            let loaded = sim_store::load(&career)?;
            let events = loaded.world.cases();
            if events.is_empty() {
                println!("No public case decisions.");
            }
            let mut restrictions = std::collections::BTreeMap::new();
            for event in events {
                let code = &loaded.world.matchday().ok_or("no clubs")?.clubs[&event.team].code;
                let decision = match event.decision {
                    Upheld => "Finding upheld".to_string(),
                    Dismissed => "Case dismissed".to_string(),
                    Deduct(n) => format!("Order served, {n} points deducted"),
                    DeductNext(n) => format!("Order served, {n} points off next season"),
                    RegistrationBan { days, renewals } => {
                        let scope = if renewals { "signings and renewals" } else { "new signings" };
                        format!("Registration ban for {days} days covering {scope}")
                    }
                    Appeal => "Appeal filed".to_string(),
                    Stay => "Order stayed".to_string(),
                    Affirm => "Order affirmed".to_string(),
                    Vary(n) => format!("Order varied to {n} points"),
                    Vacate => "Order set aside".to_string(),
                    Remit => "Referred for a new hearing".to_string(),
                    StayRefused => "Stay refused, and the order stands".to_string(),
                    Withdraw => "Appeal withdrawn".to_string(),
                };
                let effect = if event.deduction > 0 {
                    format!(" (net deduction {})", event.deduction)
                } else {
                    String::new()
                };
                println!("{}  Simulated case {}  {code}  {decision}{effect}", event.at, event.id);
                restrictions.insert(event.id, (code, event.registration_ban));
            }
            for off in loaded.world.case_points() {
                let code = &loaded.world.matchday().ok_or("no clubs")?.clubs[&off.team].code;
                println!("{code}  Case {} takes {} points off the {}/{:02} table",
                    off.case, off.points, off.season, (off.season + 1) % 100);
            }
            for (id, (code, ban)) in restrictions {
                if let Some((until, renewals)) = ban {
                    let scope = if renewals { "signings and renewals" } else { "new signings" };
                    if loaded.world.now() < until {
                        println!("{code}  Case {id} blocks {scope} until {until}");
                    } else {
                        println!("{code}  Case {id} restriction expired {until}");
                    }
                }
            }
            for (id, until) in loaded.world.appealable() {
                println!("You can appeal case {id} until {until}: sim-cli appeal SAVE --case {id} [--stay]");
            }
        }
        Command::Appeal { career, case, stay, withdraw } => {
            let loaded = sim_store::load(&career)?;
            let command = sim_store::AppealCommand::new(case, stay, withdraw, loaded.revision)?;
            let (_, receipt) = sim_store::appeal(&career, command)?;
            if receipt.withdrawn {
                println!("Your appeal in case {case} is withdrawn. The order stands.");
            } else {
                println!(
                    "Appeal filed in case {case}. The order stands{}. Expect a decision between {} and {}.",
                    if stay { " until the tribunal rules on your request for a stay" } else { " meanwhile" },
                    day(receipt.first), day(receipt.last),
                );
            }
        }
        Command::Status { career } => {
            let career = sim_store::load(&career)?;
            if career.world.matchday().is_some() && career.world.managed_club().is_none() {
                println!("{}", career.world.now());
                out_of_work(&career.world);
                return Ok(());
            }
            let view = matchday(&career)?;
            println!(
                "{} · {}",
                club_name(&view.clubs, view.club),
                career.world.now()
            );
            if let Some(paused) = view.paused {
                println!(
                    "{}. {} of {} substitutions and {} of {} windows used. Use sim-cli match, squad, or sub before advancing.",
                    pause_label(paused.minute),
                    paused.used,
                    paused.limit,
                    paused.windows_used,
                    paused.windows
                );
            } else if let Some(fixture) = view.next_fixture {
                println!(
                    "Next match: {} v {} · {}",
                    club_name(&view.clubs, fixture.home),
                    club_name(&view.clubs, fixture.away),
                    fixture.kickoff
                );
                println!(
                    "Team sheet: {} · due {}",
                    if view.sheet_submitted {
                        "submitted"
                    } else if view.sheet_stale {
                        "names an injured player; pick again"
                    } else {
                        "awaiting selection"
                    },
                    fixture.sheet_deadline
                );
            } else if career.world.season_ended() {
                println!(
                    "Season complete. {} career fixtures completed.",
                    career.world.completed_fixtures()
                );
                if career.world.matchday().is_some_and(|s| s.league_source.is_some()) {
                    println!("Advance to publish the next season’s fixtures.");
                }
            } else {
                println!("All club fixtures played. Advance to close the season.");
            }
        }
        Command::Advance {
            career,
            until,
            workers,
            command_id,
        } => {
            let command = match command_id {
                Some(id) => AdvanceCommand {
                    id,
                    until,
                    seen_revision: None,
                },
                None => AdvanceCommand::new(until)?,
            };
            let (career, report) = sim_store::advance(&career, command, workers)?;
            println!(
                "Advanced from {} to {}. Applied {} events and {} fixture results.",
                report.from,
                report.now,
                report.events.len(),
                report.fixtures_played(),
            );
            if let Some(view) = career.world.matchday_view()? {
                if let Some(paused) = &view.paused
                    && report.paused.is_some()
                {
                    let score = paused.fixture.score.expect("a paused match has a score");
                    println!(
                        "{} · {} {}–{} {}. Checkpoint saved. Use sim-cli match to review, sim-cli sub to make changes, or advance to resume.",
                        pause_label(paused.minute),
                        club_name(&view.clubs, paused.fixture.home),
                        score.home,
                        score.away,
                        club_name(&view.clubs, paused.fixture.away)
                    );
                }
                if let Some(result) = view.last_match
                    && let Some(score) = result.fixture.score
                    && report
                        .events
                        .iter()
                        .any(|event| event.id == result.fixture.id)
                {
                    println!(
                        "{} {}–{} {}.",
                        club_name(&view.clubs, result.fixture.home),
                        score.home,
                        score.away,
                        club_name(&view.clubs, result.fixture.away)
                    );
                }
                if let Some(fixture) = view.next_fixture
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    if view.sheet_stale {
                        println!("Your team sheet names a player who has since been injured or left.");
                    }
                    println!(
                        "Team sheet due at {}. Use sim-cli squad and sim-cli lineup.",
                        fixture.sheet_deadline
                    );
                }
            }
            for event in &report.events {
                if let sim_core::DomainEventKind::ManagerSacked { club } = event.kind {
                    let clubs = &career.world.matchday().expect("a career").clubs;
                    let name = &clubs[&club].name;
                    match career.world.why_out() {
                        Some(sim_core::managers::Cause::Resigned) => println!("{}: you have left {name}.", day(event.at)),
                        _ => println!("{}: the board of {name} has sacked you.", day(event.at)),
                    }
                }
                if let sim_core::DomainEventKind::BoardWarning { club, band } = event.kind {
                    let clubs = &career.world.matchday().expect("a career").clubs;
                    println!(
                        "{}: the board of {} is {} about your results ({}).",
                        day(event.at), clubs[&club].name,
                        if band == sim_core::board::Band::Crisis { "losing patience" } else { "worried" },
                        band.label(),
                    );
                }
                if let sim_core::DomainEventKind::CostOrder { club, decided } = event.kind {
                    let clubs = &career.world.matchday().expect("a career").clubs;
                    println!("{}: {} (simulated; `finance orders` shows it).", day(event.at), if decided {
                        format!("the league has decided {}'s challenge", clubs[&club].name)
                    } else {
                        format!("the league has notified {} of a squad-cost order. You have a week to challenge it", clubs[&club].name)
                    });
                }
                if let sim_core::DomainEventKind::ClubSale { club, news } = event.kind {
                    let clubs = &career.world.matchday().expect("a career").clubs;
                    println!("{}: {}.", day(event.at), owners::news(&clubs[&club].name, news));
                }
                if let sim_core::DomainEventKind::AppealRuling { club, case } = event.kind {
                    let clubs = &career.world.matchday().expect("a career").clubs;
                    println!("{}: a ruling in {}'s simulated case {case} (`cases` shows it).", day(event.at), clubs[&club].name);
                }
                if let sim_core::DomainEventKind::SeasonScheduled { edition, report } = event.kind {
                    println!("Published the {edition}/{} fixtures. Schedule hard violations: {}.",
                        (edition + 1) % 100, report.hard_violations);
                }
            }
            transfers::news(&career.world, report.from)?;
            if report.season_ended {
                println!(
                    "Season ended. {} fixtures completed.",
                    report.completed_fixtures,
                );
            }
            for offer in offers(&career.world) {
                println!("{offer}");
            }
            if career.world.matchday().is_some() && career.world.managed_club().is_none() {
                out_of_work(&career.world);
            } else if career.world.board_model() >= 3
                && let Some(state) = career.world.matchday()
                && state.managed_at(report.from) != career.world.managed_club()
                && let Some(club) = career.world.managed_club()
            {
                println!("You take charge of {} today.", state.clubs[&club].name);
            }
        }
        Command::Fixtures { career } => {
            let view = matchday(&sim_store::load(&career)?)?;
            for fixture in view.fixtures {
                let opponent = if fixture.home == view.club {
                    fixture.away
                } else {
                    fixture.home
                };
                let venue = if fixture.home == view.club { "H" } else { "A" };
                let result = match fixture.score {
                    Some(score) => {
                        let (scored, conceded) = if fixture.home == view.club {
                            (score.home, score.away)
                        } else {
                            (score.away, score.home)
                        };
                        format!(
                            "{scored}–{conceded}{}",
                            if fixture.historical {
                                " (historical)"
                            } else {
                                ""
                            }
                        )
                    }
                    None => "Scheduled".into(),
                };
                let settled = match fixture.shootout {
                    // The shootout from the managed club's side, as the score is.
                    Some([home, away]) => {
                        let (ours, theirs) = if fixture.home == view.club { (home, away) } else { (away, home) };
                        format!(" ({ours}–{theirs} on penalties)")
                    }
                    None if fixture.extra_time => " (after extra time)".to_string(),
                    None => String::new(),
                };
                let competition = fixture.competition.map(|c| format!("  {c}")).unwrap_or_default();
                println!(
                    "{}  {venue}  {:<24} {result}{settled}{competition}",
                    fixture.kickoff,
                    club_name(&view.clubs, opponent)
                );
            }
        }
        Command::Match { career } => {
            let loaded = sim_store::load(&career)?;
            let view = matchday(&loaded)?;
            let (fixture, shots, changes, report, period) = if let Some(paused) = &view.paused {
                (
                    &paused.fixture,
                    &paused.shots,
                    &paused.substitutions,
                    &paused.report,
                    pause_label(paused.minute),
                )
            } else if let Some(result) = &view.last_match {
                (
                    &result.fixture,
                    &result.shots,
                    &result.substitutions,
                    &result.report,
                    "Full time".to_string(),
                )
            } else {
                println!("No simulated match yet. Use sim-cli fixtures to see historical scores.");
                return Ok(());
            };
            let score = fixture.score.expect("simulated fixtures have scores");
            let home = club_name(&view.clubs, fixture.home);
            let away = club_name(&view.clubs, fixture.away);
            println!(
                "{home} {}–{} {away} · {} · {period}",
                score.home, score.away, fixture.kickoff
            );
            if let Some(crowd) = loaded.world.crowd_of(fixture.id) {
                println!("{}", crowds::line(&crowd));
            }
            print_stats(&view, report);
            print_timeline(&view, shots, changes, &report.injuries, &report.cards);
            let press = if view.paused.is_some() { Vec::new() } else { loaded.world.press(fixture.id) };
            print_grades(&view, report, &press);
        }
        Command::Brief { career } => {
            let loaded = sim_store::load(&career)?;
            match loaded.world.brief()? {
                Some(brief) => v2::print_brief(&brief),
                None => println!("No match left this season."),
            }
        }
        Command::Watch { career, fixture, json } => {
            let loaded = sim_store::load(&career)?;
            let id = match fixture {
                Some(id) => sim_core::EventId(id),
                None => {
                    let view = matchday(&loaded)?;
                    match (&view.paused, &view.last_match) {
                        (Some(paused), _) => paused.fixture.id,
                        (None, Some(result)) => result.fixture.id,
                        (None, None) => {
                            println!("No simulated match yet.");
                            return Ok(());
                        }
                    }
                }
            };
            let Some(feed) = loaded.world.match_feed(id)? else {
                println!("That match was not played on v2, so it has no positions to watch.");
                return Ok(());
            };
            v2::print_feed(&feed);
            if let Some(path) = json {
                let text = serde_json::to_string(&feed)?;
                std::fs::write(&path, &text)?;
                println!("Feed: {} ({} KB)", path.display(), text.len() / 1024);
            }
        }
        Command::Takers {
            career,
            corner_left,
            corner_right,
            free_kick_shot,
            free_kick_cross,
            penalty,
            long_throw,
            suggested,
            clear,
        } => {
            let mut loaded = sim_store::load(&career)?;
            let lists = [
                (SetPiece::CornerLeft, corner_left),
                (SetPiece::CornerRight, corner_right),
                (SetPiece::FreeKickShot, free_kick_shot),
                (SetPiece::FreeKickCross, free_kick_cross),
                (SetPiece::Penalty, penalty),
                (SetPiece::LongThrow, long_throw),
            ];
            if suggested || clear || lists.iter().any(|(_, ids)| ids.is_some()) {
                let state = loaded.world.matchday().ok_or(sim_core::WorldError::NoMatchday)?;
                let mut takers = if clear {
                    Takers::default()
                } else if suggested {
                    loaded.world.suggested_takers()?
                } else {
                    state.takers
                };
                for (kind, ids) in lists {
                    let Some(ids) = ids else { continue };
                    let ids = ids
                        .split(',')
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(|id| id.parse().map(PersonId))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|_| format!("--{}: comma-separated player ids", kind.key()))?;
                    takers = takers.with(kind, &ids).ok_or_else(|| {
                        format!("--{}: at most {} players, each once", kind.key(), kind.depth())
                    })?;
                }
                let command = TakersCommand::new(takers, loaded.revision)?;
                loaded = sim_store::set_takers(&career, command)?;
            }
            print_book(&loaded.world.set_piece_book()?);
        }
        Command::Page { career, ask } => {
            let answer = sim_store::pages::answer(&sim_store::load(&career)?, &serde_json::from_str(&ask)?)?;
            println!("{}", serde_json::to_string(&answer)?);
        }
        Command::Desk { career } => desk::run(&career)?,
        Command::Act { career, act } => {
            let mut session = sim_store::Session::open(&career)?;
            let revision = session.career()?.revision;
            let id = AdvanceCommand::new(Until::NextStop)?.id;
            let note = session.act(id, revision, serde_json::from_str(&act)?)?;
            println!("{}{}", note.text, note.due.map_or_else(String::new, |at| format!(" Answer due {}.", day(at))));
        }
        Command::Training { career, club, workload } => {
            let mut loaded = sim_store::load(&career)?;
            if let Some(workload) = workload {
                let command = sim_store::WorkloadCommand::new(workload.into(), loaded.revision)?;
                loaded = sim_store::set_workload(&career, command)?;
            }
            print_training(&loaded.world.training_report(club.as_deref())?);
        }
        Command::Renew { career, player, wage, seasons } => {
            make_offer(&career, player, sim_core::contract::OfferKind::Renew, wage, seasons)?;
        }
        Command::Sign { career, player, wage, seasons } => {
            make_offer(&career, player, sim_core::contract::OfferKind::Sign, wage, seasons)?;
        }
        Command::Market { command } => transfers::run(command)?,
        Command::Awards(args) => awards::run(args)?,
        Command::Crowds(args) => crowds::run(args)?,
        Command::Fans(args) => fans::run(args)?,
        Command::Challenge(args) => challenge::run(args)?,
        Command::News(args) => news::run(args)?,
        Command::Press(args) => press::run(args)?,
        Command::Cup(args) => cup::run(args)?,
        Command::Europe(args) => europe::run(args)?,
        Command::Ratings(args) => ratings::run(args)?,
        Command::Almanac(args) => almanac::run(args)?,
        Command::Health(args) => health::run(args)?,
        Command::Profile { career, player, json } => awards::profile(&career, player, json)?,
        Command::Scout { command } => scouting::run(command)?,
        Command::Owners { career, club, all } => owners::run(career, club, all)?,
        Command::Staff { command } => staff::run(command)?,
        Command::Tickets(args) => tickets::run(args)?,
        Command::Facilities(args) => facilities::run(args)?,
        Command::Youth { command } => youth::run(command)?,
        Command::Ideas(args) => ideas::run(args)?,
        Command::Transfers { career, club, totals } => transfers::print(&career, club.as_deref(), totals)?,
        Command::Contracts { career, club, all, free, assistant } => {
            if let Some(on) = assistant {
                let loaded = sim_store::load(&career)?;
                let command = sim_store::ContractAssistantCommand::new(on == "on", loaded.revision)?;
                sim_store::set_contract_assistant(&career, command)?;
                println!(
                    "{}",
                    if on == "on" {
                        "The assistant handles your club's renewals and signings from the next review."
                    } else {
                        "You handle your club's renewals and signings from the next review; the assistant only fills a squad short of a side."
                    }
                );
                return Ok(());
            }
            let loaded = sim_store::load(&career)?;
            let world = &loaded.world;
            if free {
                let rows = world.free_agents()?;
                println!("{} free agents", rows.len());
                println!("{:>6}  {:<26} {:>3} {:>5} {:>3} {:<5} {:>10} {:>10}  {}", "id", "player", "pos", "age", "est", "last", "£ a week", "ask", "free since");
                for row in &rows {
                    println!(
                        "{:>6}  {:<26} {:>3} {:>5.1} {:>3} {:<5} {:>10} {:>10}  {}{}",
                        row.person.0, row.name, position_code(row.position), row.age, row.estimate,
                        row.last_club.as_deref().unwrap_or("-"), thousands(row.last_weekly), thousands(row.ask),
                        day(row.since), if row.gone { "  gone" } else { "" }
                    );
                }
                return Ok(());
            }
            if all {
                let state = world.matchday().ok_or("this career has no squads")?;
                println!("{:<24} {:>9} {:>7} {:>7} {:>6}", "club", "bill £m", "top", "median", "squad");
                let mut views: Vec<_> = state.clubs.values()
                    .map(|club| world.contracts(Some(&club.code)))
                    .collect::<Result<_, _>>()?;
                views.sort_by(|a, b| b.bill.total_cmp(&a.bill));
                for view in &views {
                    let mut shares: Vec<f64> = view.rows.iter().map(|r| r.share).collect();
                    shares.sort_by(f64::total_cmp);
                    let median = shares.get(shares.len() / 2).copied().unwrap_or(0.0);
                    println!("{:<24} {:>9.1} {:>6.1}% {:>6.1}% {:>6}", view.name, view.bill / 1e6,
                        100.0 * shares.last().copied().unwrap_or(0.0), 100.0 * median, view.rows.len());
                }
                return Ok(());
            }
            let view = world.contracts(club.as_deref())?;
            println!("{}: wage bill £{:.1}m a season (simulated)", view.name, view.bill / 1e6);
            println!("{:>6}  {:<26} {:>3} {:>5} {:>3} {:>10} {:>6}  {}", "id", "player", "pos", "age", "est", "£ a week", "share", "expires");
            for row in &view.rows {
                println!(
                    "{:>6}  {:<26} {:>3} {:>5.1} {:>3} {:>10} {:>5.1}%  {}{}{}",
                    row.person.0, row.name, position_code(row.position), row.age, row.estimate,
                    thousands(row.weekly), 100.0 * row.share, day(sim_core::contract::last_day(row.expires)),
                    row.protected.as_ref().map_or_else(String::new, |until| format!("  protected to {until}")),
                    if row.stopping { "  retires at the season's end" } else { "" },
                );
            }
            let managed = world.matchday().is_some_and(|state| state.managed == view.team);
            if managed && world.contracts_rule().is_some_and(|(_, model)| model >= 2) {
                println!(
                    "Renewals and signings: {}.",
                    if world.contract_assistant() { "the assistant (contracts --assistant off to take over)" } else { "you" }
                );
                let offers = world.offers()?;
                if !offers.is_empty() {
                    println!("Your offers:");
                    for offer in offers.iter().take(12) {
                        let kind = match offer.kind {
                            sim_core::contract::OfferKind::Renew => "renew",
                            sim_core::contract::OfferKind::Sign => "sign",
                        };
                        let status = match offer.status {
                            sim_core::OfferStatus::Pending => format!("answers {}", day(offer.answer)),
                            sim_core::OfferStatus::Accepted => format!("accepted {}", day(offer.answer)),
                            sim_core::OfferStatus::Blocked(case) => format!("blocked by simulated case {case}"),
                            sim_core::OfferStatus::Refused => format!("refused by the board {}", day(offer.answer)),
                            sim_core::OfferStatus::Declined => format!("declined {}", day(offer.answer)),
                        };
                        println!(
                            "  {:<5} {:<26} £{:>9} a week, {} season{}  {}",
                            kind, offer.name, thousands(offer.weekly), offer.seasons,
                            if offer.seasons == 1 { "" } else { "s" }, status,
                        );
                    }
                }
            }
        }
        Command::Board { career, club } => {
            let loaded = sim_store::load(&career)?;
            let views = loaded.world.board()?;
            let managed = if loaded.world.board_model() >= 4 {
                loaded.world.managed_club()
            } else {
                loaded.world.matchday().map(|state| state.managed)
            };
            println!(
                "{:>3}  {:<24} {:>4} {:>6} {:>7} {:>7} {:>6} {:<15} {:>6} {:>6} {:>6}",
                "pos", "club", "rank", "target", "points", "proj", "board", "mood", "z_res", "z_obj",
                "sack"
            );
            for view in &views {
                println!(
                    "{:>3}  {:<24} {:>4} {:>6} {:>7} {:>7.1} {:>6.1} {:<15} {:>+6.2} {:>+6.2} {:>5.1}%{}",
                    view.position,
                    view.name,
                    view.rank,
                    ordinal(view.target),
                    view.points,
                    view.projected,
                    view.confidence,
                    view.band.label(),
                    view.results,
                    view.objective,
                    100.0 * view.sack,
                    if Some(view.team) == managed {
                        "  (you)".to_string()
                    } else if let Some(name) = view.manager.as_ref().map(|m| &m.name) {
                        match view.caretaker_until {
                            Some(until) => format!("  {name}, caretaker until {}", day(until)),
                            None if view.hire > 0 => format!("  {name}, new, {} games", view.games),
                            None => format!("  {name}"),
                        }
                    } else if let Some(until) = view.caretaker_until {
                        format!("  caretaker until {}", day(until))
                    } else if view.hire > 0 {
                        format!("  new manager, {} games", view.games)
                    } else {
                        String::new()
                    }
                );
            }
            if let Some(code) = club {
                let view = views.iter().find(|v| v.code.eq_ignore_ascii_case(&code))
                    .ok_or_else(|| format!("no club with code {code}"))?;
                println!(
                    "{}: target {} ({:.0} points); owner patience {:.2}, meddling {:.2}, ambition {:.2}",
                    view.name, ordinal(view.target), view.target_points, view.owner.patience,
                    view.owner.meddling, view.owner.ambition
                );
                if let Some(europe) = &view.europe {
                    println!("  Ranked {} of the 36 in the {}, it hopes to {}.", ordinal(europe.rank as u8), europe.competition, europe.aim.label());
                }
                for tie in &view.ties {
                    println!("  {}  {}", day(tie.at), board_tie(&loaded.world, tie));
                }
                for week in &view.weeks {
                    println!(
                        "  {}  board {:>5.1}  results {:>+5.2}  objective {:>+5.2}  cups {:>+5.2}  projected {:>5.1}  sack {:>4.1}%{}",
                        day(week.at), week.confidence, week.results, week.objective, week.cups, week.projected,
                        100.0 * week.sack, if week.sacked { "  SACKED" } else { "" }
                    );
                }
                for change in &view.changes {
                    if let Some(line) = managers::change(&loaded.world, change) {
                        println!("  {}  {line}", day(change.sacked));
                        continue;
                    }
                    println!(
                        "  Sacked {} after {} league games (board {:.0}); caretaker until {}, then manager {}.",
                        day(change.sacked), change.games, change.confidence, day(change.appointed), change.hire
                    );
                }
            }
            let changes: Vec<(&str, &sim_core::ManagerChange)> = views.iter()
                .flat_map(|view| view.changes.iter().map(move |change| (view.code.as_str(), change)))
                .collect();
            if loaded.world.board_rule().is_some() {
                let mut changes = changes;
                changes.sort_by_key(|(_, change)| change.sacked);
                if !changes.is_empty() {
                    println!("Managerial changes:");
                }
                for (code, change) in changes {
                    if let Some(line) = managers::change(&loaded.world, change) {
                        println!("  {}  {code:<4} {line}", day(change.sacked));
                        continue;
                    }
                    println!(
                        "  {}  {:<4} sacked after {} league games (board {:.0}); new manager from {}",
                        day(change.sacked), code, change.games, change.confidence, day(change.appointed)
                    );
                }
                let model = loaded.world.board_model();
                if model >= 3 {
                    println!("Owners sack managers (board model {model}), yours included: out of work, see sim-cli jobs.");
                } else {
                    println!("Owners sack AI clubs' managers (board model {model}); your own board can't sack you.");
                }
            } else {
                println!("This career's board is on display only: nobody is sacked.");
            }
        }
        Command::Managers { career, person, free } => managers::run(&career, person, free)?,
        Command::Jobs { career } => {
            let loaded = sim_store::load(&career)?;
            let jobs = loaded.world.jobs()?;
            let clubs = &loaded.world.matchday().expect("a career").clubs;
            let code = |team: TeamId| clubs.get(&team).map_or("?", |club| club.code.as_str());
            match (jobs.club, jobs.agreed) {
                (Some(club), None) => println!("Manager of {}. Reputation {:.1}.", clubs[&club].name, jobs.reputation),
                (Some(club), Some((next, at))) => println!(
                    "Manager of {} until {}, and of {} from {}. Reputation {:.1}.",
                    clubs[&club].name, jobs.leaves.map_or_else(|| "?".into(), day), clubs[&next].name, day(at), jobs.reputation
                ),
                (None, Some((club, at))) => println!(
                    "Agreed to join {}: you take charge on {}. Reputation {:.1}.",
                    clubs[&club].name, day(at), jobs.reputation
                ),
                (None, None) => println!(
                    "Out of work{}. Reputation {:.1}.",
                    jobs.out_of_work_since.map_or_else(String::new, |at| format!(" since {}", day(at))),
                    jobs.reputation
                ),
            }
            if let Some(notice) = jobs.notice.filter(|notice| notice.given) {
                println!("You have handed in your notice, and go {}.", notice.leaves.map_or_else(|| "when the board next meets".into(), |at| format!("on {}", day(at))));
            }
            if let Some(p) = &jobs.package {
                println!(
                    "Paid {} a year to {}. Sacking you today would cost the club {}, and another club would pay {} to have you.",
                    words::short(p.yearly), day(p.until), words::short(p.payoff), words::short(p.compensation)
                );
            }
            if let Some(earned) = jobs.earned {
                println!("Earned in your career: {}.", words::short(earned));
            }
            println!("\nCareer");
            for spell in &jobs.career {
                println!(
                    "  {:<4} {} – {:<10}  {:>3} league games  {:.2} points a game (expected {:.2})",
                    spell.code,
                    day(spell.from),
                    spell.to.map_or_else(|| "now".into(), day),
                    spell.games,
                    spell.points_per_game,
                    spell.expected_per_game,
                );
            }
            println!("\nVacancies");
            if jobs.vacancies.is_empty() {
                println!("  None open. Boards sack managers at their Monday reviews.");
            }
            for v in &jobs.vacancies {
                let status = match (v.verdict, v.accepted) {
                    (_, true) => "accepted".to_string(),
                    (None, _) if !v.eligible => "outside your range".to_string(),
                    (None, _) if v.applied => format!("applied; shortlist settled {}", day(v.vacancy.decided)),
                    (None, _) => format!("open; shortlist settled {}", day(v.vacancy.decided)),
                    (Some(sim_core::Verdict::Offered), _) => format!("OFFER: accept by {}", day(v.vacancy.appointed)),
                    (Some(verdict), _) => words::heard(verdict, v.place),
                };
                println!(
                    "  {:<4} {:<24} div {}  wants reputation {:>4.0}  opened {}  {}",
                    code(v.vacancy.club), v.name, v.division, v.target, day(v.vacancy.opened), status
                );
                if let Some(terms) = &v.terms {
                    println!("         {} a year to {}", words::short(terms.yearly), day(terms.until));
                }
                if let Some(cause) = v.cause {
                    println!("         {} {}", v.before.as_deref().unwrap_or("You"), words::left(Some(cause)));
                }
                for rival in &v.rivals {
                    let post = match &rival.club {
                        Some(club) if rival.manages => format!("manager of {club}"),
                        Some(club) => format!("coach at {club}"),
                        None => "out of work".into(),
                    };
                    println!("         on the list: {} ({post}), {}", rival.name, words::answer(rival.answer));
                }
            }
        }
        command @ (Command::Apply { .. } | Command::Accept { .. }) => {
            let (career, club, accept) = match command {
                Command::Apply { career, club } => (career, club, false),
                Command::Accept { career, club } => (career, club, true),
                _ => unreachable!(),
            };
            let loaded = sim_store::load(&career)?;
            let command = sim_store::JobCommand::new(club, accept, loaded.revision)?;
            let (loaded, vacancy) = sim_store::job(&career, command)?;
            let name = &loaded.world.matchday().expect("a career").clubs[&vacancy.club].name;
            if accept {
                println!("You have agreed to join {name}. You take charge on {}.", day(vacancy.appointed));
                if let Some(at) = loaded.world.goes_on() {
                    println!("You leave the club you have on {}. Their next match is not yours.", day(at));
                }
            } else {
                println!("Applied to {name}. The board settles its shortlist on {}.", day(vacancy.decided));
            }
        }
        Command::Resign { career, stay } => {
            let mut session = sim_store::Session::open(&career)?;
            let revision = session.career()?.revision;
            let id = AdvanceCommand::new(Until::NextStop)?.id;
            let leaves = session.resign(id, !stay, revision)?.leaves;
            println!("{}", words::resigned(!stay));
            if let Some(at) = leaves.filter(|_| !stay) {
                println!("It meets on {}.", day(at));
            }
        }
        Command::Talk { career, player, intent, tone, promise } => {
            let loaded = sim_store::load(&career)?;
            let promise = promise
                .map(|text| {
                    let (starts, matches) = text.split_once('/').ok_or("--promise: STARTS/MATCHES")?;
                    let starts = starts.trim().parse().map_err(|_| "--promise: STARTS/MATCHES")?;
                    let matches = matches.trim().parse().map_err(|_| "--promise: STARTS/MATCHES")?;
                    Ok::<_, &str>(sim_core::talk::Promise::Starts { starts, matches })
                })
                .transpose()?;
            let command = sim_store::TalkCommand::new(
                PersonId(player),
                intent.into(),
                tone.into(),
                promise,
                loaded.revision,
            )?;
            let (_, receipt) = sim_store::talk(&career, command)?;
            println!("{} ({}): \"{}\"", receipt.name, topic_label(receipt.topic), receipt.reply);
            if let Some(feasibility) = receipt.feasibility {
                println!("Staff: his place in the depth chart supports {:.0}% of that.", 100.0 * feasibility);
                if feasibility < 0.6 {
                    println!("Staff: we would not promise that. A broken promise costs more than none.");
                }
            }
            if receipt.over_budget {
                println!(
                    "That is more than {} talks landing this week: it counts for less.",
                    sim_core::morale::TALK_BUDGET
                );
            }
            println!("It lands at his review on {}.", day(receipt.review));
        }
        Command::Morale { career, club } => {
            let loaded = sim_store::load(&career)?;
            let mut views = loaded.world.morale(club.as_deref())?;
            views.sort_by(|a, b| a.role.cmp(&b.role).then(b.state.happiness.total_cmp(&a.state.happiness)));
            println!(
                "{:>6}  {:<24} {:<4} {:<11} {:>7} {:>6} {:>7} {:>6} {:>6} {:>5} {:>6}",
                "id", "name", "pos", "role", "minutes", "wants", "s_pt", "conf", "exec", "trust",
                "happy"
            );
            for view in &views {
                let s = &view.state;
                println!(
                    "{:>6}  {:<24} {:<4} {:<11} {:>7} {:>5.0}% {:>+7.2} {:>+6.2} {:>6} {:>5.2} \
                     {:>+6.2}",
                    view.person.0,
                    view.name,
                    serde_json::to_value(view.position)?.as_str().unwrap_or("?"),
                    view.role.label(),
                    s.share.map_or("out".to_string(), |share| format!("{:.0}%", 100.0 * share)),
                    100.0 * s.expected,
                    s.playing_time,
                    s.confidence,
                    view.execution.map_or("-".to_string(), |z| format!("{z:+.3}")),
                    s.trust,
                    s.happiness
                );
            }
            let n = views.len().max(1) as f64;
            let mut requests: Vec<_> = views.iter()
                .flat_map(|v| v.requests.iter().map(move |r| (r, v)))
                .collect();
            requests.sort_by_key(|(r, _)| r.made);
            if !requests.is_empty() {
                println!("Requests:");
                for (r, v) in requests {
                    let status = match r.closed {
                        None => "open".to_string(),
                        Some((at, how)) => format!("{} {}", serde_json::to_value(how)?.as_str().unwrap_or("?"), day(at)),
                    };
                    println!(
                        "  {}  {:<24} {:<12} {:<8}{}",
                        day(r.made), v.name, r.issue.label(), status,
                        if r.preceded { "" } else { "  (out of the blue)" }
                    );
                }
            }
            let mut heard: Vec<_> = views.iter()
                .flat_map(|v| v.heard.iter().map(move |h| (h, v)))
                .collect();
            heard.sort_by_key(|(h, _)| h.landed);
            if !heard.is_empty() {
                println!("Conversations (as they landed):");
                for (h, v) in heard.iter().rev().take(12).rev() {
                    println!(
                        "  {}  {:<24} {:<10} {:<9} {:<6} {:<11} pt {:+.2} trust {:+.2} conf {:+.2}{}",
                        day(h.landed), v.name, topic_label(h.topic), h.intent.label(),
                        serde_json::to_value(h.tone)?.as_str().unwrap_or("?"),
                        quality_label(h.effect.quality),
                        h.effect.playing_time, h.effect.trust, h.effect.confidence,
                        if h.assistant { "  (assistant)" } else { "" }
                    );
                }
                if heard.len() > 12 {
                    println!("  … and {} earlier", heard.len() - 12);
                }
            }
            let promises: Vec<_> = views.iter()
                .flat_map(|v| v.promises.iter().map(move |p| (p, v)))
                .collect();
            if !promises.is_empty() {
                println!("Promises:");
                for (p, v) in promises {
                    let sim_core::talk::Promise::Starts { starts, matches } = p.promise;
                    let standing = match p.standing {
                        sim_core::morale::Standing::Open => "open".to_string(),
                        sim_core::morale::Standing::Kept(at) => format!("kept {}", day(at)),
                        sim_core::morale::Standing::Broken(at) => format!("broken {}", day(at)),
                    };
                    println!(
                        "  {}  {:<24} {starts} starts in {matches}: {} of {} so far, {standing}",
                        day(p.made), v.name, p.started, p.seen
                    );
                }
            }
            if views.iter().all(|v| v.execution.is_none()) {
                println!(
                    "Morale is on display only in this career: confidence does not touch execution."
                );
            }
            println!(
                "Squad: happiness {:+.2}, confidence {:+.2}; results against expectation {:+.2} points a match over six weeks",
                views.iter().map(|v| v.state.happiness).sum::<f64>() / n,
                views.iter().map(|v| v.state.confidence).sum::<f64>() / n,
                views.first().map_or(0.0, |v| v.state.results)
            );
        }
        Command::Plan { career, spec } => {
            let mut loaded = sim_store::load(&career)?;
            if let Some(spec) = spec {
                let plan = v2::parse_plan(&spec)?;
                loaded = sim_store::set_plan(&career, PlanCommand::new(plan, loaded.revision)?)?;
            }
            let view = matchday(&loaded)?;
            let engine = match view.engine {
                sim_core::v2::career::MatchEngine::V1 => "v1 (the plan applies to v2 seasons)",
                sim_core::v2::career::MatchEngine::V2 => "v2",
            };
            println!("Engine: {engine}");
            match view.plan {
                Some(plan) => {
                    println!("Plan: {}", serde_json::to_string(&plan)?);
                    v2::print_preview(&plan);
                }
                None => {
                    // The staff's plan (their house plan) until the manager saves one.
                    let house = view.house_plan;
                    println!("Plan: the staff's until you save one: {}", house.summary());
                    v2::print_preview(&house);
                }
            }
        }
        Command::Sub { career, off, on } => {
            let loaded = sim_store::load(&career)?;
            let view = matchday(&loaded)?;
            let paused = view.paused.as_ref().ok_or(sim_core::WorldError::NotPaused)?;
            let change = Substitution {
                off: PersonId(off),
                on: PersonId(on),
                second: paused.minute * 60,
            };
            sim_store::substitute(
                &career,
                SubstituteCommand::new(paused.fixture.id, change, loaded.revision)?,
            )?;
            println!(
                "{}′: {} off, {} on.",
                paused.minute,
                player_name(&view, change.off),
                player_name(&view, change.on)
            );
        }
        Command::Hash { career } => {
            println!("{:032x}", sim_store::load(&career)?.world.state_hash());
        }
        Command::Integrity { career } => {
            sim_store::check_integrity(&career)?;
            println!("Career integrity check passed.");
        }
        Command::Squad { career } => {
            let view = matchday(&sim_store::load(&career)?)?;
            println!(
                "{:>5}  {:<22} {:<14} {:>5} {:>5} {:>6}  {:>4} {:>4} {:>4} {:>5}  {:<15} Selection",
                "ID",
                "Player",
                "Positions",
                "Est",
                "Cond",
                "Sharp",
                "Apps",
                "Min",
                "Gls",
                "Avg",
                "Form"
            );
            let changes = view
                .paused
                .as_ref()
                .map_or(&[][..], |paused| paused.substitutions.as_slice());
            for player in &view.players {
                let selection = if let Some(injury) = &player.injury {
                    format!(
                        "Injured: {}, back about {} ({} to {})",
                        injury.label,
                        &injury.back[..10],
                        &injury.earliest[..10],
                        &injury.latest[..10]
                    )
                } else if let Some(matches) = player.suspension {
                    format!("Suspended: {matches} match{}", if matches == 1 { "" } else { "es" })
                } else if let Some(change) = changes.iter().find(|c| c.off == player.id) {
                    format!("Off at {}′", change.minute)
                } else if let Some(change) = changes.iter().find(|c| c.on == player.id) {
                    format!("On at {}′", change.minute)
                } else if view
                    .lineup
                    .as_ref()
                    .is_some_and(|lineup| lineup.starters.contains(&player.id))
                {
                    match view.slots.iter().find(|(id, _)| *id == player.id) {
                        Some((_, pos)) if player.familiarity.at(*pos) < 0.85 => format!(
                            "Starting XI · {} (a {}, {:.0}% familiar)",
                            pos.code(),
                            player.primary.code(),
                            100.0 * player.familiarity.at(*pos)
                        ),
                        Some((_, pos)) => format!("Starting XI · {}", pos.code()),
                        None => "Starting XI".into(),
                    }
                } else if view
                    .lineup
                    .as_ref()
                    .is_some_and(|lineup| lineup.bench.contains(&player.id))
                {
                    "Bench".into()
                } else {
                    "—".into()
                };
                let season = &player.season;
                let form: Vec<_> = season.form.iter().map(|grade| format!("{grade:.1}")).collect();
                let mut positions = player.primary.code().to_string();
                if !player.alternates.is_empty() {
                    let others: Vec<_> = player.alternates.iter().map(|pos| pos.code()).collect();
                    positions = format!("{positions} ({})", others.join(", "));
                }
                println!(
                    "{:>5}  {:<22} {:<14} {:>2}/20 {:>4}% {:>5}%  {:>4} {:>4} {:>4} {:>5}  \
                     {:<15} {selection}",
                    player.id.0,
                    player.name,
                    positions,
                    player.estimate,
                    player.condition,
                    player.sharpness,
                    season.appearances,
                    season.minutes,
                    season.goals,
                    season
                        .average_grade
                        .map_or("—".into(), |grade| format!("{grade:.2}")),
                    form.join(" "),
                );
            }
        }
        Command::Attributes {
            career,
            club,
            player,
        } => {
            let loaded = sim_store::load(&career)?;
            let squad = loaded
                .world
                .squad_attributes(club.as_deref())
                .ok_or("no league career, or no club with that code")?;
            println!("Truth, for testing: the manager will see scouted estimates (spec 05).");
            match player {
                Some(id) => {
                    let found = squad
                        .iter()
                        .find(|p| p.id.0 == id)
                        .ok_or("no player with that ID at the club")?;
                    print_attribute_sheet(found);
                }
                None => print_attribute_table(&squad),
            }
        }
        Command::Play { career, workers } => {
            let mut session = sim_store::Session::open(&career)?;
            session.play_through()?;
            let mut played = 0;
            while !session.career()?.world.season_ended() {
                let loaded = session.career()?;
                let sheet = loaded.world.matchday_view()?
                    .filter(|view| view.at_deadline && !view.sheet_submitted)
                    .and_then(|view| Some((view.next_fixture?.id, view.lineup?)));
                if let Some((fixture, lineup)) = sheet {
                    let command = LineupCommand::new(fixture, lineup, loaded.revision)?;
                    session.submit_lineup(command)?;
                }
                let report = session.advance(AdvanceCommand::new(Until::FullTime)?, workers)?;
                played += report.fixtures_played();
                if report.events.iter().any(|event| {
                    matches!(event.kind, sim_core::DomainEventKind::ManagerSacked { .. })
                }) {
                    println!("You are out of a job. See sim-cli jobs.");
                    break;
                }
            }
            println!("Played {played} fixtures, to {}.", session.career()?.world.now());
        }
        Command::Lineup {
            career,
            auto,
            xi,
            bench,
            command_id,
        } => {
            let loaded = sim_store::load(&career)?;
            let view = matchday(&loaded)?;
            let fixture = view
                .next_fixture
                .ok_or(sim_core::WorldError::WrongFixture)?
                .id;
            let lineup = if auto {
                view.lineup.ok_or(sim_core::WorldError::WrongFixture)?
            } else {
                Lineup {
                    starters: xi.into_iter().map(PersonId).collect(),
                    bench: bench.into_iter().map(PersonId).collect(),
                }
            };
            let command = if let Some(id) = command_id {
                LineupCommand {
                    id,
                    fixture,
                    lineup,
                    seen_revision: None,
                }
            } else {
                LineupCommand::new(fixture, lineup, loaded.revision)?
            };
            let saved = sim_store::submit_lineup(&career, command)?;
            println!(
                "Team sheet submitted for fixture {} at revision {}.",
                fixture.0, saved.revision
            );
        }
        Command::Table { career, division } => {
            let career = sim_store::load(&career)?;
            let mut view = matchday(&career)?;
            let mut tables = vec![(None, std::mem::take(&mut view.standings))];
            if let Some(tier) = division {
                tables = (0..career.world.groups(tier))
                    .map(|group| Ok((career.world.group_name(tier, group), career.world.group_table(tier, group)?)))
                    .collect::<Result<_, sim_core::WorldError>>()?;
                if tables.is_empty() {
                    return Err(format!("this career has no division {tier}").into());
                }
                view.recent_results.clear();
            }
            for (name, rows) in &tables {
                if let Some(name) = name {
                    println!("{name}");
                }
                println!(
                    "{:<3} {:<23} {:>2} {:>2} {:>2} {:>2} {:>3} {:>3}",
                    "Pos", "Club", "P", "W", "D", "L", "GD", "Pts"
                );
                for (index, row) in rows.iter().enumerate() {
                    let club = view
                        .clubs
                        .iter()
                        .find(|club| club.id == row.team)
                        .expect("standing team is in the pack");
                    let difference = i64::from(row.goals_for) - i64::from(row.goals_against);
                    println!(
                        "{:<3} {:<23} {:>2} {:>2} {:>2} {:>2} {:>3} {:>3}",
                        index + 1,
                        club.name,
                        row.played,
                        row.won,
                        row.drawn,
                        row.lost,
                        difference,
                        row.points
                    );
                }
            }
            for row in tables.iter().flat_map(|(_, rows)| rows).filter(|row| row.adjustment != 0) {
                println!("{} earned {} points, simulated adjustment {:+}, net {}",
                    club_name(&view.clubs, row.team), row.points - row.adjustment, row.adjustment, row.points);
            }
            if !view.recent_results.is_empty() {
                println!("\nLatest results");
                for fixture in &view.recent_results {
                    let Some(score) = fixture.score else { continue };
                    println!(
                        "{:<16} {:>23} {}–{} {}",
                        &fixture.kickoff[..16.min(fixture.kickoff.len())],
                        club_name(&view.clubs, fixture.home),
                        score.home,
                        score.away,
                        club_name(&view.clubs, fixture.away)
                    );
                }
            }
        }
        Command::Backup { career, out } => {
            let destination = if let Some(out) = out {
                sim_store::backup(&career, &out)?;
                out
            } else {
                sim_store::rotate_backups(&career)?
            };
            println!("Verified backup saved to {}.", destination.display());
        }
        Command::Rankings { pack, squads, ea, draws, json } => {
            let source = SquadSource::load(&squads, &ea)?;
            let report = sim_core::calibration::rankings(&pack, &source, draws)?;
            if json {
                println!("{}", serde_json::to_string(&report)?);
            } else {
                println!("4-3-3 by consensus level (z)\nClub       XI    Bench     Drop");
                for c in report.clubs {
                    println!(
                        "{:<4} {:>8.2} {:>8.2} {:>8.2}", c.code, c.xi, c.bench, c.xi - c.bench,
                    );
                }
                println!("\nMean skills by primary position ({draws} seeds, top five)");
                for pos in sim_core::positions::ALL {
                    let players = report.players.iter().filter(|p| p.position == pos);
                    let list: Vec<_> = players.take(5)
                        .map(|p| format!("{} ({}, {:+.2})", p.name, p.code, p.skills))
                        .collect();
                    if !list.is_empty() {
                        println!("{:<4} {}", pos.code(), list.join(", "));
                    }
                }
            }
        }
        Command::Calibrate {
            pack,
            division,
            seasons,
            seed,
            workers,
            engine,
            squads,
            ea,
            development,
            no_discipline,
            no_training,
            no_morale,
            no_sackings,
            contracts,
            ideas,
            cups,
            rollovers,
            divisions,
        } => {
            use sim_core::calibration::{calibrate_division, division_targets};
            let pack = if divisions == 3 {
                if pack != sim_core::ENGLAND {
                    return Err("--divisions 3 needs --pack england".into());
                }
                sim_core::ENGLAND_THREE.to_string()
            } else {
                pack
            };
            let v2 = sim_core::v2::career::MatchEngine::from(engine) == sim_core::v2::career::MatchEngine::V2;
            let (discipline, training) = (!no_discipline && v2, !no_training && v2);
            let morale = !no_morale && discipline;
            let sackings = !no_sackings && v2;
            let source = match (squads, ea) {
                (Some(squads), Some(ea)) => Some(SquadSource::load(&squads, &ea)?),
                _ => None,
            };
            let squads = |s| match &source {
                Some(source) => source.seed_for(&pack, s).map(|(squads, _)| squads),
                None => Ok(Default::default()),
            };
            let systems = sim_core::Systems { development, discipline, training, morale, sackings, contracts, youth: false, ideas, cups, europe: false, challenge: None };
            if rollovers > 0 {
                if !sim_core::is_world(&pack) || !v2 {
                    return Err("--rollovers plays a national world (--pack england, germany, ...) on v2".into());
                }
                let reports = sim_core::calibration::calibrate_rollovers(
                    &pack, seed, seasons, rollovers, workers, &squads, systems,
                )?;
                let mut failed = 0;
                for season in &reports {
                    for (index, report) in season.divisions.iter().enumerate() {
                        let division = index as u8 + 1;
                        println!(
                            "\n{}/{:02} division {division}: {} seeds, {} matches",
                            season.season,
                            (season.season + 1) % 100,
                            report.seasons,
                            report.matches
                        );
                        for target in division_targets(&pack, division)? {
                            let value = report.value(target.metric);
                            let pass = target.passes(value);
                            failed += usize::from(!pass);
                            println!(
                                "{:<24} {:>8.3} {:>8.3} {:>9.3}  {}",
                                target.metric.label(),
                                value,
                                target.real,
                                target.tolerance,
                                if pass { "ok" } else { "MISS" }
                            );
                        }
                        for (view, (clubs, beta, r2)) in ["staff estimate", "ability"].into_iter().zip(report.lineup_fit()) {
                            println!("opening XI ({view}, {clubs} club-seasons): {beta:.2} points per rating point over 38 games, R² {r2:.3}");
                        }
                        let (places, size) = &season.movers[index];
                        if !places.is_empty() {
                            let (count, opening) = report.opening_slope_for_same_clubs(&reports[0].divisions[index]);
                            println!("opening slope for the same {count} club-seed pairs: {opening:.3}");
                            for (label, (n, draws, nil)) in ["original clubs only", "at least one newcomer"]
                                .into_iter().zip(report.results_by_membership())
                            {
                                if n > 0 {
                                    println!(
                                        "{label}: {n} matches, draws {:.3}, 0-0 {:.3}",
                                        f64::from(draws) / f64::from(n),
                                        f64::from(nil) / f64::from(n)
                                    );
                                }
                            }
                            let mean = places.iter().sum::<usize>() as f64 / places.len() as f64;
                            // The automatic places only: Germany and France can send one more
                            // down through a barrage.
                            let places_down = sim_core::relegation_places(&pack, division);
                            let down = places.iter().filter(|&&p| p + places_down > *size).count();
                            println!(
                                "clubs from another division: {} finished {mean:.1} of {size} on average, {down} in the bottom {places_down}",
                                places.len()
                            );
                        }
                    }
                }
                if failed > 0 {
                    return Err(format!("{failed} season targets missed").into());
                }
                return Ok(());
            }
            let report = calibrate_division(
                &pack, division, seed, seasons, workers, engine.into(), &squads, systems,
            )?;
            println!(
                "{} seasons, {} simulated matches, {:.1} shots per match",
                report.seasons,
                report.matches,
                report.shots_per_match()
            );
            println!("{:<24} {:>8} {:>8} {:>9}  ", "metric", "sim", "real", "tolerance");
            let mut failed = 0;
            for target in division_targets(&pack, division)? {
                let value = report.value(target.metric);
                let pass = target.passes(value);
                failed += usize::from(!pass);
                println!(
                    "{:<24} {:>8.3} {:>8.3} {:>9.3}  {}",
                    target.metric.label(),
                    value,
                    target.real,
                    target.tolerance,
                    if pass { "ok" } else { "MISS" }
                );
            }
            println!();
            for observation in report.observations() {
                println!(
                    "{:<26} {:>8.3}   reference {}",
                    observation.label, observation.value, observation.reference
                );
            }
            if !report.pairings.is_empty() {
                println!("\nkick-off styles (home v away)   matches   goals   0-0 share");
                for ((home, away), [matches, nil, goals]) in &report.pairings {
                    let n = f64::from((*matches).max(1));
                    println!(
                        "{:<30} {matches:>8} {:>7.2} {:>11.3}",
                        format!("{home} v {away}"),
                        f64::from(*goals) / n,
                        f64::from(*nil) / n
                    );
                }
            }
            if !report.shapes.is_empty() {
                println!("\nkick-off shapes                 team-matches     for  against");
                for (shape, [matches, scored, conceded]) in &report.shapes {
                    let n = f64::from((*matches).max(1));
                    println!(
                        "{shape:<30} {matches:>13} {:>7.2} {:>8.2}",
                        f64::from(*scored) / n,
                        f64::from(*conceded) / n
                    );
                }
            }
            if failed > 0 {
                return Err(format!("{failed} calibration target(s) missed").into());
            }
        }
        Command::Restore { career, out } => {
            let (point, saved) = sim_store::recovery_point(&career)?
                .ok_or("no recovery points for this career")?;
            sim_store::backup(&point, &out)?;
            println!(
                "Restored {} at {} (revision {}) to {}.",
                point.display(),
                saved.world.now(),
                saved.revision,
                out.display()
            );
        }
        Command::Finance { command } => finance::run(command)?,
        Command::V2 { command } => v2::run(command)?,
        Command::Migrate { career, out } => {
            sim_store::migrate(&career, &out)?;
            println!("Migrated career saved to {}.", out.display());
        }
        Command::Ea { rows, manifest, player, seed, level } => {
            ea_report(&rows, manifest, player, seed, level)?
        }
    }
    Ok(())
}

fn ea_report(
    rows: &std::path::Path,
    manifest: Option<PathBuf>,
    player: Option<u64>,
    seed: u64,
    level: Option<f64>,
) -> Result<(), Box<dyn Error>> {
    use sim_core::ea::{ENGINE_SCALE, Reference, read_rows};
    let manifest = manifest.unwrap_or_else(|| rows.with_extension("manifest.json"));
    let snapshot: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&manifest)
            .map_err(|e| format!("cannot read the manifest {}: {e}", manifest.display()))?,
    )?;
    let sha = snapshot["sha256"].as_str().ok_or("the manifest has no sha256")?.to_string();
    let raw = read_rows(&std::fs::read_to_string(rows)?)?;
    let mut parsed = Vec::new();
    let mut rejected = Vec::new();
    for row in &raw {
        match row.parse() {
            Ok(p) => parsed.push(p),
            Err(e) => rejected.push(e),
        }
    }
    let reference = Reference::build(&sha, &parsed);
    println!("EA snapshot {} ({} rows)", &sha[..12.min(sha.len())], raw.len());
    println!(
        "Reference cohort: {} outfielders, {} keepers; {} rows quarantined",
        reference.outfielders,
        reference.keepers,
        rejected.len()
    );
    for error in rejected.iter().take(5) {
        println!("  quarantined: {error}");
    }
    let mut counts: std::collections::BTreeMap<&str, usize> = Default::default();
    for row in &parsed {
        for (_, _, source) in reference.seed_distribution(row).iter().take(31) {
            *counts.entry(source.label()).or_default() += 1;
        }
    }
    println!("EA shape spread (SD of the departure from the position's level line):");
    for (i, def) in CATALOGUE.iter().enumerate() {
        print!("  {} {:.2}", def.id, reference.shape_spread(&parsed, i));
        if i % 8 == 7 {
            println!();
        }
    }
    println!();
    let total: usize = counts.values().sum();
    println!("Outfield attribute sources over all rows:");
    for (label, n) in &counts {
        println!("  {label:<14} {:>5.1}%", 100.0 * *n as f64 / total.max(1) as f64);
    }
    if let Some(id) = player {
        let row = parsed
            .iter()
            .find(|r| r.ea_id == id)
            .ok_or("no readable row with that EA id")?;
        let name = &raw.iter().find(|r| r.ea_id == id).expect("parsed from a row").name;
        let (seeded, dist) = match level {
            Some(level) => {
                let z = reference.overall_z(level);
                println!(
                    "\nAt consensus level {level:.1} (z {z:+.2}; engine level {:+.2}; EA overall {})",
                    ENGINE_SCALE.engine(z),
                    row.overall.map_or("—".to_string(), |o| o.to_string())
                );
                (
                    reference.seed_at_level(seed, PersonId(id), row, z, ENGINE_SCALE),
                    reference.seed_distribution_at(row, z, ENGINE_SCALE),
                )
            }
            None => (reference.seed(seed, PersonId(id), row), reference.seed_distribution(row)),
        };
        println!("\n{name} ({}, EA {id}), world seed {seed}", seeded.primary.code());
        println!(
            "  {:<4} {:<18} {:>6} {:>5} {:>6} {:>3}  Source",
            "Id", "", "Mean", "SD", "Drawn", ""
        );
        for (i, def) in CATALOGUE.iter().enumerate() {
            let Some(z) = seeded.attributes.get(i) else { continue };
            let (mean, sd, source) = dist[i];
            println!(
                "  {:<4} {:<18} {:>+6.2} {:>5.2} {:>+6.2} {:>3}  {}",
                def.id,
                def.label,
                mean,
                sd,
                z,
                display(z),
                source.label()
            );
        }
    }
    Ok(())
}

fn print_book(book: &sim_core::v2::book::BookView) {
    let show = |c: &sim_core::v2::book::Candidate| {
        let foot = if c.left_footed { "L" } else { "R" };
        let range = c.range_m.map(|m| format!(" {m} m")).unwrap_or_default();
        let injured = if c.injured { " injured" } else { "" };
        let position = match c.position {
            sim_core::Position::Goalkeeper => "GK",
            sim_core::Position::Defender => "DEF",
            sim_core::Position::Midfielder => "MID",
            sim_core::Position::Forward => "FWD",
        };
        format!("{} [{}] {position} {}{foot}{range}{injured}", c.name, c.id.0, c.rating)
    };
    println!("Set pieces: the first ranked player on the pitch takes each one. With none of");
    println!("them on, the best player on the pitch at it does. Ratings are 1-20, foot L/R.");
    for list in &book.lists {
        println!();
        println!("{} (--{}, up to {})", list.label, list.key, list.depth);
        if list.ranked.is_empty() {
            println!("  ranked: none, so the best on the pitch takes it");
        } else {
            let ranked: Vec<String> = list
                .ranked
                .iter()
                .enumerate()
                .map(|(i, c)| format!("{}. {}", i + 1, show(c)))
                .collect();
            println!("  ranked: {}", ranked.join("   "));
        }
        let staff: Vec<String> = list.staff.iter().take(5).map(show).collect();
        println!("  staff:  {}", staff.join(" · "));
    }
}

fn main() -> ExitCode {
    if let Err(error) = run(Cli::parse().command) {
        eprintln!("error: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn print_training(report: &sim_core::TrainingReport) {
    println!("{} training · workload {}", report.club, report.workload.label());
    println!("{:<12} {:<24} {:<24} {:>5}", "day", "played last match", "others", "LP");
    for day in &report.week {
        println!(
            "{:<12} {:<24} {:<24} {:>5.0}",
            day.date.to_string().get(..10).unwrap_or(""),
            day.regulars.label(),
            day.others.label(),
            day.load
        );
    }
    println!("Tactical install capacity this week: {:.0} minutes.", report.install_minutes);
    println!();
    println!(
        "{:>6} {:<26} {:<4} {:>4} {:>5} {:>6} {:>7} {:>5} {:>6}  last 7 days",
        "id", "player", "pos", "cond", "sharp", "acute", "chronic", "A:C", "spike"
    );
    for player in &report.players {
        let position = match player.position {
            sim_core::Position::Goalkeeper => "GK",
            sim_core::Position::Defender => "DEF",
            sim_core::Position::Midfielder => "MID",
            sim_core::Position::Forward => "FWD",
        };
        let flag = if player.injured {
            "  injured"
        } else if player.spike >= 2.0 {
            "  high risk"
        } else if player.spike >= 1.4 {
            "  watch"
        } else {
            ""
        };
        let recent: Vec<&str> = player.recent.iter().map(|s| s.label()).collect();
        println!(
            "{:>6} {:<26} {:<4} {:>4} {:>5} {:>6.0} {:>7.0} {:>5.2} {:>6.2}  {}{}",
            player.id.0,
            player.name,
            position,
            player.condition,
            player.sharpness,
            player.acute,
            player.chronic,
            player.ratio,
            player.spike,
            recent.join(", "),
            flag
        );
    }
    println!("Condition is the staff's report; loads are measured. Spike is spec 04's non-contact risk multiplier.");
}

/// The calendar day of an instant (its RFC 3339 date).
fn day(at: sim_core::SimInstant) -> String {
    at.to_string().chars().take(10).collect()
}

fn position_code(position: sim_core::Position) -> &'static str {
    match position {
        sim_core::Position::Goalkeeper => "GK",
        sim_core::Position::Defender => "DEF",
        sim_core::Position::Midfielder => "MID",
        sim_core::Position::Forward => "FWD",
    }
}

