//! What the desktop's pages show and do beyond the matchday screen: money, the market,
//! contracts, scouting, awards and players. One question (`Ask`) gives one page's data and
//! one `Act` is one of the session's commands, so the app and `sim-cli page` read the same
//! figures. Nothing here decides anything: every number comes from the world's own views.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sim_core::contract::{self, OfferKind};
use sim_core::finance::command::Command;
use sim_core::news::Band;
use sim_core::v2::ideas::Idea;
use sim_core::{NewsAsk, NewsRow, PersonId, Position, SimInstant, Standing, TeamId, World, WorldError};

use crate::FacilityCommand;
use crate::{
    Career, ContractAssistantCommand, FinanceCommand, HireCommand, SponsorCommand, YouthCommand, MarketAction, MarketCommand, MarketReceipt, OfferCommand,
    PressCommand, ScoutAction, ScoutCommand, Session, StoreError, TalkCommand, TicketCommand, WorkloadCommand,
};

mod money;
pub mod press;
#[cfg(test)]
mod tests;
pub mod words;

pub use words::{facilities, finding, found, money, pounds, rate_of, ruling, stage, thousands, tickets, told, youth, idea_name, idea_stage};

/// The most players a search sends at once.
const MOST: usize = 200;

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "page", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Ask {
    /// The career itself: the date, the manager's matchday and what the career plays with.
    Career,
    /// The managed club's money: forecast, budget, season so far and cost rule.
    Money,
    /// Its business at the market, and whether a window is open.
    Market,
    /// Other clubs' players, or those they would lend, best for this side first.
    Targets {
        #[serde(default)]
        loan: bool,
        #[serde(default)]
        position: Option<Position>,
        /// Only players who usually go for this much or less, in £.
        #[serde(default)]
        under: Option<u64>,
        /// Part of a name or a club's code.
        #[serde(default)]
        find: String,
    },
    /// Other clubs' players whose contracts end this June and whom the club may sign from
    /// 1 July, and everyone in the world who has signed so.
    Ending,
    /// The managed club's contracts, offers and the free agents.
    Contracts,
    /// Its squad list, with who is homegrown.
    Registration,
    Scouts,
    /// The club's staff, and who is looking for each post.
    Staff,
    /// Every club's owner, who is selling, and the clubs that have changed hands.
    Owners,
    /// An academy's boys, the reviews to come and what its head would do: the managed
    /// club's, or another's as far as anyone outside it knows.
    Youth {
        #[serde(default)]
        club: Option<String>,
    },
    /// Every deal of the last windows, or one club's.
    Deals {
        #[serde(default)]
        club: Option<String>,
    },
    Table { division: u8 },
    Awards {
        #[serde(default)]
        season: Option<u16>,
        division: u8,
    },
    /// A club's sponsors, the managed club's by default, and the offers its manager has.
    Sponsors {
        #[serde(default)]
        club: Option<String>,
    },
    /// The crowds of a division's season, or of one club's: match by match, by its code.
    Crowds {
        #[serde(default)]
        season: Option<u16>,
        #[serde(default = "top")]
        division: u8,
        #[serde(default)]
        club: Option<String>,
    },
    /// How the supporters of a division's clubs feel, or of one club, by its code: their
    /// moods, what moves them, the surveys and the protests.
    Fans {
        #[serde(default = "top")]
        division: u8,
        #[serde(default)]
        club: Option<String>,
    },
    /// The news of the last days, the newest day and the biggest story first: all of it, or
    /// one club's, by its code, and nothing smaller than `least`.
    News {
        #[serde(default = "week")]
        days: u16,
        #[serde(default)]
        club: Option<String>,
        #[serde(default = "item")]
        least: Band,
    },
    /// What the career set out to do and how it stands; `null` if it set out to do nothing.
    Challenge,
    /// What the press asks the manager after his match, and what he could say.
    Press,
    /// A season's domestic cups, round by round: this one's by default.
    Cups {
        #[serde(default)]
        season: Option<u16>,
    },
    /// UEFA's competitions in a season, this one's by default; `null` in a career without them.
    Europe {
        #[serde(default)]
        season: Option<u16>,
    },
    /// A club's ticket prices, its holders and what a change would do, by its code: the
    /// managed club's by default.
    Tickets {
        #[serde(default)]
        club: Option<String>,
    },
    /// A club's training ground and academy, what it has built and how it stands, by its
    /// code: the managed club's by default.
    Facilities {
        #[serde(default)]
        club: Option<String>,
    },
    /// Who manages every club and who is out of work, or one manager's career (board
    /// model 4).
    Managers {
        #[serde(default)]
        person: Option<u32>,
    },
    /// The papers' ratings and prices of the month.
    Ratings { division: u8 },
    /// The tactical ideas going round a division, and where the club stands with them.
    Ideas { division: u8 },
    /// The seasons gone by and the records of a division, or of all of them.
    Almanac {
        #[serde(default)]
        division: Option<u8>,
    },
    /// A club's past, by its code: the managed club's by default.
    ClubHistory {
        #[serde(default)]
        club: Option<String>,
    },
    /// A player's career since this one opened.
    PlayerHistory { person: PersonId },
    /// Everything the manager can know of one player.
    Player { person: PersonId },
    /// Who these people are to look at: real or made up, and where they are from.
    Faces { people: Vec<PersonId> },
    /// The best known player a club could field today, by its code.
    Watch { club: String },
    /// The managed club's board, morale and training week.
    Dressing,
}

/// Something the manager does from one of the pages.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "do", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Act {
    Bid { person: PersonId, fee: u64, weekly: u32, seasons: u16, sell_on: u32 },
    Borrow { person: PersonId, fee: u64, weekly: u32 },
    /// Offer a man whose contract is ending one that starts on 1 July.
    Ahead { person: PersonId, weekly: u32, seasons: u16 },
    List { person: PersonId, fee: Option<u64> },
    ForLoan { person: PersonId, on: bool },
    Recall { person: PersonId },
    LeaveOut { person: PersonId, out: bool },
    Answer { person: PersonId, accept: bool },
    MarketAssistant { on: bool },
    Offer { person: PersonId, kind: OfferKind, weekly: u32, seasons: u16 },
    ContractAssistant { on: bool },
    Scout { scout: u8, task: sim_core::scouting::Task },
    Shortlist { person: PersonId, on: bool },
    /// Take on the `number`th man looking for a post.
    Hire { post: sim_core::staff::Post, number: u8, seasons: u16 },
    /// Set next season's ticket prices, as changes from this season's in thousandths.
    Tickets {
        #[serde(default)]
        season: Option<i16>,
        #[serde(default)]
        walk_up: Option<i16>,
    },
    /// Share the board's money for the training ground and the academy, or build one now.
    Facilities { action: crate::FacilityAction },
    /// Say what is to be done with an academy boy at his next review.
    Youth { person: PersonId, step: sim_core::youth::Step },
    /// Take the `offer`th offer for a space on the shirt.
    Sponsor { space: sim_core::finance::sponsors::Space, offer: u8 },
    Talk {
        person: PersonId,
        intent: sim_core::talk::Intent,
        tone: sim_core::talk::Tone,
        promise: Option<sim_core::talk::Promise>,
    },
    /// Answer a question of the press conference.
    Press { topic: sim_core::press::Topic, person: Option<PersonId>, tone: sim_core::press::Tone },
    Workload { workload: sim_core::training::Workload },
    /// Challenge a league's squad-cost order.
    Challenge { order: String },
    /// Hand in your notice, or take it back.
    Resign { going: bool },
}

/// What came of it, in a sentence, and the day an answer is due.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Note {
    pub text: String,
    pub due: Option<SimInstant>,
}

/// A career as the app holds it between commands.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CareerPage {
    pub now: String,
    pub revision: u64,
    pub season_ended: bool,
    /// The manager's club's matchday; `None` while he is out of work (board model 3).
    pub matchday: Option<sim_core::MatchdayView>,
    /// His career and the job market, for careers with board model 3.
    pub jobs: Option<sim_core::JobsView>,
    /// What the career plays with, for the screens it has something to show on.
    pub systems: Systems,
}

pub fn career(career: &Career) -> Result<CareerPage, StoreError> {
    let world = &career.world;
    if world.matchday().is_none() {
        return Err(WorldError::NoMatchday.into());
    }
    Ok(CareerPage {
        now: world.now().to_string(),
        revision: career.revision,
        season_ended: world.season_ended(),
        matchday: world.matchday_view()?,
        jobs: if world.board_model() >= 3 { Some(world.jobs()?) } else { None },
        systems: systems(world),
    })
}

/// The systems a career plays with, so the app shows only pages that have something in them.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Systems {
    pub money: bool,
    pub market: bool,
    pub contracts: bool,
    pub scouting: bool,
    pub staff: bool,
    pub tickets: bool,
    pub facilities: bool,
    pub youth: bool,
    pub ideas: bool,
    pub cups: bool,
    pub europe: bool,
    pub sponsors: bool,
    pub morale: bool,
    pub challenge: bool,
}

pub fn systems(world: &World) -> Systems {
    Systems {
        money: world.books().is_some_and(|books| books.ledger().clubs().next().is_some()),
        market: world.market_rule().is_some(),
        contracts: world.contracts_rule().is_some_and(|(_, model)| model >= 2),
        scouting: world.scouting_rule().is_some(),
        staff: world.staff_rule().is_some(),
        tickets: world.tickets_rule().is_some(),
        facilities: world.facilities_rule().is_some(),
        youth: world.youth_rule().is_some(),
        ideas: world.ideas_rule().is_some(),
        cups: world.cups_rule().is_some(),
        europe: world.europe_rule().is_some(),
        sponsors: world.sponsored() && world.books().is_some_and(|books| books.schedules().iter().any(|s| s.sponsors.is_some())),
        morale: world.morale(None).is_ok(),
        challenge: world.challenge_rule().is_some(),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Market {
    dealings: sim_core::DealingsView,
    /// What came of each bid and approach, in the order they are listed; empty while open.
    bids: Vec<String>,
    approaches: Vec<String>,
    /// Loans in and out of the club that still run.
    loans: Vec<sim_core::LoanRow>,
    /// The next day clubs deal, and whether a window is open then.
    next: SimInstant,
    open: bool,
    /// What the board would back: a fee in £, and new wages a week.
    fee: i64,
    weekly: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Ending {
    players: Vec<sim_core::EndingRow>,
    signed: Vec<sim_core::AgreedRow>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Contracts {
    club: sim_core::ContractsView,
    offers: Vec<sim_core::OfferRow>,
    free: Vec<sim_core::FreeAgentRow>,
    assistant: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Scouts {
    scouts: Vec<sim_core::ScoutRow>,
    recommended: Vec<sim_core::Prospect>,
    shortlist: Vec<sim_core::Prospect>,
}

#[derive(Serialize)]
struct Staff {
    #[serde(flatten)]
    club: sim_core::StaffView,
    candidates: Vec<sim_core::CandidateRow>,
}

/// One idea in one division, as anyone who watched the matches could tell it. What other
/// clubs think of it is theirs to know.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IdeaPage {
    idea: Idea,
    name: &'static str,
    /// What it is, and what answers it.
    about: &'static str,
    answer: &'static str,
    /// Expected goals from a chance to use it, over the next twenty seconds, for the sides
    /// that did and those that did not.
    used: Option<f64>,
    unused: Option<f64>,
    clubs: Vec<IdeaUse>,
    /// The managed club, if it plays in the division.
    ours: Option<OwnIdea>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IdeaUse {
    team: TeamId,
    code: String,
    name: String,
    /// How often it used the idea when it could, and how often it met the answer when it
    /// did, of 1. Older matches count less.
    share: f64,
    met: f64,
    /// What a use brought, over the next twenty seconds.
    worth: Option<f64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OwnIdea {
    /// Where the club stands with it, and what the staff make of it, in words.
    stage: &'static str,
    verdict: String,
    /// How far the answer to it is rehearsed, of 1.
    answer: f64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Table {
    divisions: Vec<&'static str>,
    /// The managed club's division, 1 at the top.
    own: Option<u8>,
    groups: Vec<Group>,
}

#[derive(Serialize)]
struct Group {
    name: Option<&'static str>,
    rows: Vec<Standing>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Player {
    /// `None` for a player abroad, whose matches nobody here plays.
    profile: Option<sim_core::ProfileView>,
    /// Whether he is the managed club's.
    ours: bool,
    /// What the scouts have, for another club's player in a career with scouting.
    report: Option<sim_core::ScoutReport>,
    /// His contract, if clubs' wages are known here.
    contract: Option<sim_core::ContractRow>,
    /// How the other clubs see one of the manager's own.
    interest: Option<sim_core::InterestRow>,
    /// The market's view of another club's player.
    target: Option<sim_core::TargetRow>,
    listed: Option<u64>,
    for_loan: bool,
    shortlisted: bool,
    morale: Option<sim_core::MoraleView>,
    /// What the papers have said of him each month, oldest first.
    editions: Vec<sim_core::Edition>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Dressing {
    board: Option<sim_core::BoardView>,
    notice: Option<sim_core::NoticeView>,
    morale: Vec<sim_core::MoraleView>,
    training: Option<sim_core::TrainingReport>,
}

fn top() -> u8 {
    1
}

fn week() -> u16 {
    7
}

fn item() -> Band {
    Band::Item
}

/// A story with its words.
#[derive(Debug, Serialize)]
pub struct Story {
    #[serde(flatten)]
    pub row: NewsRow,
    pub headline: String,
    pub line: String,
}

/// The news asked for, written up.
pub fn stories(world: &World, ask: NewsAsk) -> Result<Vec<Story>, WorldError> {
    Ok(world.news(ask)?.into_iter().map(|row| {
        let (headline, line) = words::story(&row.fact);
        Story { row, headline, line }
    }).collect())
}

/// One page's data, as JSON.
pub fn answer(career: &Career, ask: &Ask) -> Result<Value, StoreError> {
    let world = &career.world;
    Ok(match ask {
        Ask::Career => serde_json::to_value(self::career(career)?)?,
        Ask::Money => serde_json::to_value(money::page(world)?)?,
        Ask::Market => serde_json::to_value(market(world)?)?,
        Ask::Targets { loan, position, under, find } => {
            let find = fold(find);
            let wanted = |name: &str, club: &str, at: Position, usual: u64| {
                position.is_none_or(|p| p == at) && under.is_none_or(|most| usual <= most)
                    && (find.is_empty() || fold(name).contains(&find) || fold(club) == find)
            };
            if *loan {
                let mut rows = world.loan_targets()?;
                rows.retain(|r| wanted(&r.name, &r.club, r.position, r.fee));
                rows.truncate(MOST);
                serde_json::to_value(rows)?
            } else {
                let mut rows = world.targets()?;
                rows.retain(|r| wanted(&r.name, &r.club, r.position, r.usual));
                rows.truncate(MOST);
                serde_json::to_value(rows)?
            }
        }
        Ask::Ending => serde_json::to_value(Ending {
            players: world.ending_contracts()?.into_iter().take(MOST).collect(),
            signed: world.agreements()?.into_iter().filter(|a| a.waits).collect(),
        })?,
        Ask::Contracts => serde_json::to_value(Contracts {
            club: world.contracts(None)?,
            offers: world.offers()?,
            free: world.free_agents()?.into_iter().filter(|r| !r.gone).take(MOST).collect(),
            assistant: world.contract_assistant(),
        })?,
        Ask::Registration => serde_json::to_value(world.registration(None)?)?,
        Ask::Scouts => serde_json::to_value(Scouts {
            scouts: world.scouts()?,
            recommended: world.recommended()?,
            shortlist: world.shortlisted()?,
        })?,
        Ask::Youth { club } => serde_json::to_value(world.youth(club.as_deref())?)?,
        Ask::Sponsors { club } => serde_json::to_value(world.sponsors(club.as_deref())?)?,
        Ask::Staff => serde_json::to_value(Staff { club: world.staff()?, candidates: world.staff_candidates()? })?,
        Ask::Owners => serde_json::to_value(world.owners()?)?,
        Ask::Deals { club } => {
            let mut rows = world.transfers()?;
            rows.retain(|r| club.as_ref().is_none_or(|c| *c == r.from || *c == r.to));
            rows.reverse();
            rows.truncate(MOST);
            serde_json::to_value(rows)?
        }
        Ask::Table { division } => serde_json::to_value(table(world, *division)?)?,
        Ask::Crowds { season, division, club: None } => serde_json::to_value(world.crowds(*season, *division)?)?,
        Ask::Crowds { season, club, .. } => serde_json::to_value(world.club_crowds(club.as_deref(), *season)?)?,
        Ask::Fans { division, club: None } => serde_json::to_value(world.fans(*division)?)?,
        Ask::Fans { club, .. } => serde_json::to_value(world.club_fans(club.as_deref())?)?,
        Ask::News { days, club, least } => {
            serde_json::to_value(stories(world, NewsAsk { days: *days, back: 0, club: club.as_deref(), least: *least })?)?
        }
        Ask::Challenge => serde_json::to_value(world.challenge()?.map(words::challenge))?,
        Ask::Press => serde_json::to_value(press::conference(world)?)?,
        Ask::Cups { season } => serde_json::to_value(world.cup_views(*season)?)?,
        Ask::Europe { season } => serde_json::to_value(world.europe_view(*season)?)?,
        Ask::Tickets { club } => serde_json::to_value(world.tickets(club.as_deref())?)?,
        Ask::Facilities { club } => serde_json::to_value(world.facilities(club.as_deref())?)?,
        Ask::Ratings { division } => serde_json::to_value(world.editions(*division)?)?,
        Ask::Ideas { division } => serde_json::to_value(ideas(world, *division))?,
        Ask::Awards { season, division } => serde_json::to_value(world.awards(*season, *division)?)?,
        Ask::Almanac { division } => serde_json::json!({ "seasons": world.almanac()?, "records": world.records(*division)? }),
        Ask::ClubHistory { club } => {
            let team = match club {
                Some(code) => world.matchday().and_then(|s| s.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))).map(|c| c.id),
                None => world.managed_club(),
            };
            let team = team.ok_or_else(|| WorldError::Finance("no such club".into()))?;
            serde_json::to_value(world.club_history(team)?)?
        }
        Ask::PlayerHistory { person } => serde_json::to_value(world.player_history(*person)?)?,
        Ask::Managers { person: Some(person) } => serde_json::to_value(world.manager(*person)?)?,
        Ask::Managers { person: None } => serde_json::to_value(world.managers()?)?,
        Ask::Player { person } => serde_json::to_value(player(world, *person)?)?,
        Ask::Faces { people } => serde_json::to_value(world.faces(people))?,
        Ask::Watch { club } => serde_json::to_value(watch(world, club))?,
        Ask::Dressing => {
            let ours = world.managed_club();
            serde_json::to_value(Dressing {
                board: if world.board_model() > 0 { world.board()?.into_iter().find(|b| Some(b.team) == ours) } else { None },
                notice: world.notice_view(),
                morale: world.morale(None).unwrap_or_default(),
                training: world.training_report(None).ok(),
            })?
        }
    })
}

fn watch(world: &World, code: &str) -> Option<sim_core::Watched> {
    let club = world.matchday()?.clubs.values().find(|club| club.code == code)?;
    world.man_to_watch(club.id)
}

/// Lower case without accents, near enough to find a name typed on an English keyboard.
fn fold(text: &str) -> String {
    text.trim().to_lowercase().chars().filter_map(|c| {
        Some(match c {
            'à'..='å' | 'ă' | 'ą' | 'ā' => 'a',
            'ç' | 'ć' | 'č' => 'c',
            'è'..='ë' | 'ę' | 'ě' | 'ė' | 'ē' => 'e',
            'ì'..='ï' | 'ı' | 'ī' => 'i',
            'ñ' | 'ń' | 'ň' => 'n',
            'ò'..='ö' | 'ø' | 'ő' => 'o',
            'ù'..='ü' | 'ů' | 'ű' | 'ū' => 'u',
            'ş' | 'ś' | 'š' | 'ș' => 's',
            'ğ' => 'g',
            'ł' => 'l',
            'đ' => 'd',
            'ý' => 'y',
            'ž' | 'ź' | 'ż' => 'z',
            // What lower-casing a dotted capital İ leaves behind.
            '\u{307}' => return None,
            other => other,
        })
    }).collect()
}

fn code_of(world: &World, team: TeamId) -> String {
    world.matchday().and_then(|s| s.clubs.get(&team)).map(|c| c.code.clone()).unwrap_or_default()
}

fn market(world: &World) -> Result<Market, StoreError> {
    let team = world.managed_club().ok_or(WorldError::NoMatchday)?;
    let code = code_of(world, team);
    let next = world.next_market_day(world.now());
    let budget = world.budget(team.0 as u32)?;
    let dealings = world.dealings()?;
    let said = |reply: &Option<sim_core::market::Reply>, sale| reply.as_ref().map(|r| told(r, sale).to_string()).unwrap_or_default();
    Ok(Market {
        bids: dealings.bids.iter().map(|b| said(&b.reply, false)).collect(),
        approaches: dealings.approaches.iter().map(|a| said(&a.reply, true)).collect(),
        dealings,
        loans: world.loans()?.into_iter().filter(|l| l.running && (l.parent == code || l.borrower == code)).collect(),
        next,
        open: contract::window_open(next),
        fee: (budget.transfer / 100) as i64,
        weekly: (budget.weekly_wages / 100) as i64,
    })
}

/// What the matches of a division have shown of each idea.
fn ideas(world: &World, division: u8) -> Vec<IdeaPage> {
    let Some(view) = world.ideas_view() else { return Vec::new() };
    let rows: Vec<_> = view.rows.iter().filter(|row| row.division == division).collect();
    Idea::ALL
        .into_iter()
        .map(|idea| {
            let i = idea as usize;
            let per = |sum: f64, n: f64| (n > 0.0).then(|| sum / n);
            let mut all = sim_core::ideas::Seen::default();
            for row in &rows {
                all.join(&row.ideas[i].seen);
            }
            let mut clubs: Vec<IdeaUse> = rows
                .iter()
                .map(|row| {
                    let seen = &row.ideas[i].seen;
                    IdeaUse {
                        team: row.team,
                        code: row.code.clone(),
                        name: row.name.clone(),
                        share: seen.share(),
                        met: per(seen.met, seen.used).unwrap_or(0.0),
                        worth: per(seen.gain, seen.used),
                    }
                })
                .collect();
            clubs.sort_by(|a, b| b.share.total_cmp(&a.share).then_with(|| a.name.cmp(&b.name)));
            let ours = rows.iter().find(|row| Some(row.team) == view.managed).map(|row| {
                let own = &row.ideas[i];
                OwnIdea {
                    stage: idea_stage(own.stage),
                    verdict: words::verdict(idea, own.belief),
                    answer: own.answer,
                }
            });
            let (about, answer) = words::about(idea);
            IdeaPage {
                idea, name: idea_name(idea), about, answer,
                used: per(all.gain, all.used), unused: per(all.usual, all.not), clubs, ours,
            }
        })
        .collect()
}

fn table(world: &World, division: u8) -> Result<Table, WorldError> {
    let own = |division: u8, group| {
        world.group_table(division, group).map(|rows| rows.iter().any(|row| Some(row.team) == world.managed_club()))
    };
    let mut tiers = (1..=world.tiers()).flat_map(|tier| (0..world.groups(tier)).map(move |group| (tier, group)));
    Ok(Table {
        own: tiers.find(|&(tier, group)| own(tier, group).unwrap_or(false)).map(|(tier, _)| tier),
        divisions: (1..=world.tiers()).map(|tier| world.division_name(tier)).collect(),
        groups: (0..world.groups(division))
            .map(|group| Ok(Group { name: world.group_name(division, group), rows: world.group_table(division, group)? }))
            .collect::<Result<_, WorldError>>()?,
    })
}

fn player(world: &World, person: PersonId) -> Result<Player, StoreError> {
    let state = world.matchday().ok_or(WorldError::NoMatchday)?;
    let team = state.players.get(&person).map(|p| p.team);
    let ours = team.is_some() && team == world.managed_club();
    let has = systems(world);
    let dealings = if has.market { Some(world.dealings()?) } else { None };
    let target = if !ours && has.market { world.targets()?.into_iter().find(|r| r.person == person) } else { None };
    let profile = match world.profile(person) {
        Ok(profile) => Some(profile),
        Err(_) if target.is_some() => None,
        Err(error) => return Err(error.into()),
    };
    Ok(Player {
        profile,
        ours,
        report: if ours || !has.scouting { None } else { world.scout_report(person).ok() },
        contract: match team.map(|t| code_of(world, t)).filter(|code| has.contracts && !code.is_empty()) {
            Some(code) => world.contracts(Some(&code))?.rows.into_iter().find(|r| r.person == person),
            None => None,
        },
        interest: if ours && has.market { world.interest(person).ok() } else { None },
        target,
        listed: dealings.as_ref().and_then(|d| d.listings.iter().find(|l| l.person == person)).map(|l| l.fee),
        for_loan: dealings.is_some_and(|d| d.for_loan.iter().any(|(who, _)| *who == person)),
        shortlisted: has.scouting && world.shortlisted()?.iter().any(|p| p.person == person),
        morale: if ours { world.morale(None).ok().and_then(|m| m.into_iter().find(|m| m.person == person)) } else { None },
        editions: world.editions_of(person)?,
    })
}

impl Session {
    /// Do one thing from a page. A retry with the same `id` changes nothing more.
    pub fn act(&mut self, id: u64, seen_revision: u64, act: Act) -> Result<Note, StoreError> {
        let said = |text: &str| Note { text: text.into(), due: None };
        let market = |session: &mut Session, action| session.market(MarketCommand { id, action, seen_revision });
        Ok(match act {
            Act::Bid { person, fee, weekly, seasons, sell_on } => {
                words::bid(&market(self, MarketAction::Bid { person, fee, weekly, seasons, sell_on })?)
            }
            Act::Borrow { person, fee, weekly } => words::borrow(&market(self, MarketAction::Borrow { person, fee, weekly })?),
            Act::Ahead { person, weekly, seasons } => words::ahead(&market(self, MarketAction::Ahead { person, weekly, seasons })?),
            Act::List { person, fee } => {
                market(self, MarketAction::List { person, fee })?;
                fee.map_or_else(|| said("Off the transfer list."), |fee| {
                    said(&format!("Listed at {}. The first club to meet it gets him.", money(fee)))
                })
            }
            Act::ForLoan { person, on } => {
                market(self, MarketAction::ForLoan { person, on })?;
                said(if on { "Up for loan at every review of an open window." } else { "No longer up for loan." })
            }
            Act::Recall { person } => {
                market(self, MarketAction::Recall { person })?;
                said("He comes back at the next review.")
            }
            Act::LeaveOut { person, out } => {
                market(self, MarketAction::LeaveOut { person, out })?;
                said(if out { "Left out of the next list if anyone must be." } else { "Back in the reckoning for the next list." })
            }
            Act::Answer { person, accept } => match market(self, MarketAction::Answer { person, accept })? {
                MarketReceipt::Answered(row) if accept => {
                    said(&format!("Agreed: {} to {} for {}, if they can still pay on the day.", row.name, row.club, money(row.fee)))
                }
                MarketReceipt::Answered(row) => said(&format!("You turned down {}'s {} for {}.", row.club, money(row.fee), row.name)),
                _ => said("Answered."),
            },
            Act::MarketAssistant { on } => {
                market(self, MarketAction::Assistant(on))?;
                said(if on { "The assistant buys and sells from the next review." } else { "You buy and sell from the next review." })
            }
            Act::Offer { person, kind, weekly, seasons } => {
                let r = self.offer(OfferCommand { id, person, kind, weekly, seasons, seen_revision })?;
                Note {
                    text: format!("Offered {} £{} a week for {}.", r.name, thousands(r.weekly), words::seasons(r.seasons)),
                    due: Some(r.answer),
                }
            }
            Act::ContractAssistant { on } => {
                self.set_contract_assistant(ContractAssistantCommand { id, on, seen_revision })?;
                said(if on { "The assistant handles renewals and signings from the next review." } else { "You handle renewals and signings from the next review." })
            }
            Act::Scout { scout, task } => {
                self.scout(ScoutCommand { id, action: ScoutAction::Order { scout, task }, seen_revision })?;
                said("He files his report on Mondays.")
            }
            Act::Shortlist { person, on } => {
                self.scout(ScoutCommand { id, action: ScoutAction::Shortlist { person, on }, seen_revision })?;
                said(if on { "On your shortlist." } else { "Off your shortlist." })
            }
            Act::Youth { person, step } => {
                self.youth(YouthCommand { id, person, step, seen_revision })?;
                said(words::youth(step))
            }
            Act::Tickets { season, walk_up } => {
                let policy = self.tickets(TicketCommand { id, season_ticket: season, walk_up, seen_revision })?;
                said(&words::tickets(&policy))
            }
            Act::Facilities { action } => {
                let receipt = self.facilities(FacilityCommand { id, action, seen_revision })?;
                Note { text: words::facilities(action, receipt.as_ref()), due: None }
            }
            Act::Sponsor { space, offer } => {
                self.sponsor(SponsorCommand { id, space, offer, seen_revision })?;
                said("They sign on 1 July. You can change your mind until then.")
            }
            Act::Hire { post, number, seasons } => {
                let r = self.hire(HireCommand { id, post, number, seasons, seen_revision })?;
                let paid = if r.payoff > 0 { format!(", with {} to see out his contract", money(r.payoff.into())) } else { String::new() };
                Note { text: format!("{} starts tomorrow. {} leaves{paid}.", r.name, r.before), due: None }
            }
            Act::Talk { person, intent, tone, promise } => {
                let r = self.talk(TalkCommand { id, person, intent, tone, promise, seen_revision })?;
                Note { text: format!("{}: \u{201c}{}\u{201d}", r.name, r.reply), due: Some(r.review) }
            }
            Act::Press { topic, person, tone } => {
                self.press(PressCommand { id, topic, person, tone, seen_revision })?;
                said("It will be in the papers. Everyone has read it by Monday.")
            }
            Act::Workload { workload } => {
                self.set_workload(WorkloadCommand { id, workload, seen_revision })?;
                said("The staff plan the week on it from tomorrow.")
            }
            Act::Challenge { order } => {
                let date = self.career()?.world.today();
                self.finance(FinanceCommand { id, command: Command::Challenge { order, date }, seen_revision })?;
                said("Challenged. The order is stayed until the league decides.")
            }
            Act::Resign { going } => {
                let due = self.resign(id, going, seen_revision)?.leaves.filter(|_| going);
                Note { text: words::resigned(going), due }
            }
        })
    }
}
