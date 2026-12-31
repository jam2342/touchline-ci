//! Sums, replies and receipts in words, for the command line and the app alike.

use std::cmp::Ordering;

use serde::Serialize;
use sim_core::finance::regulator::{Case, Day, Decision, Found, Remedy, Stage};
use sim_core::finance::rules::Finding;
use sim_core::ideas::{Belief, Stage as IdeaStage};
use sim_core::v2::ideas::Idea;
use sim_core::managers::{Answer, Cause, Work};
use sim_core::market::Reply;
use sim_core::challenge::{Kind as Challenge, Outcome, Why};
use sim_core::fans::Target;
use sim_core::{ChallengeView, Fact, ManagerRow, Streak, Verdict};

use super::Note;
use crate::MarketReceipt;

/// 1st, 2nd, 3rd, 11th.
pub(super) fn ordinal(value: usize) -> String {
    let end = match (value % 10, value % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{value}{end}")
}

/// A challenge's name and what it asks.
pub fn challenge_about(kind: Challenge) -> (&'static str, &'static str) {
    match kind {
        Challenge::Adrift => ("Twelve points down", "Your club starts the season on minus twelve. Stay up."),
        Challenge::Homegrown => ("Raise your own", "You can sign nobody for three seasons. End the third in the division you start in, or higher."),
        Challenge::Climb => ("From the bottom", "Start below the top division and reach it within five seasons."),
        Challenge::Cup => ("Giant-killers", "Reach the last four of a cup within five seasons with a club outside the top division."),
        Challenge::Thrift => ("Not a penny", "Finish first in your division within five seasons and never pay a fee, not even for a loan."),
        Challenge::Jobless => ("Out of work", "You start without a club. Within five seasons, be in charge of one in the top division."),
    }
}

/// A challenge as a page shows it: its name, what it asks and where it stands.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChallengePage {
    #[serde(flatten)]
    pub view: ChallengeView,
    pub title: &'static str,
    pub about: &'static str,
    pub line: String,
}

pub fn challenge(view: ChallengeView) -> ChallengePage {
    let (title, about) = challenge_about(view.kind);
    let club = &view.club;
    let line = match (&view.outcome, &view.why) {
        (Outcome::Open, _) | (_, None) => {
            let place = match (view.place, view.division_name) {
                _ if view.team.is_none() => " You have no club.".to_string(),
                (Some((place, of)), Some(division)) => format!(" {club} are {} of {of} in {}.", ordinal(place), the(division)),
                _ => String::new(),
            };
            let left = if view.seasons == 1 {
                "This season decides it.".to_string()
            } else if view.season == view.seasons {
                "The last season for it.".to_string()
            } else { format!("Season {} of {}.", view.season, view.seasons) };
            format!("{left}{place}")
        }
        (Outcome::Won, Some(why)) => format!("Done. {}", match why {
            Why::Stayed if view.kind == Challenge::Adrift => format!("{club} stayed up."),
            Why::Reached => format!("{club} are in the top division."),
            Why::Job { club } => format!("You had {club} in the top division."),
            Why::Cup { name } => format!("{club} played in the last four of the {name}."),
            Why::Title => format!("{club} finished first and you never paid a fee."),
            _ => format!("Three seasons without a signing, and {club} are no lower than you found them."),
        }),
        (Outcome::Lost, Some(why)) => format!("It's over. {}", match why {
            Why::Fee { player, pounds } => format!("You paid {} for {player}.", money(*pounds as u64)),
            Why::Left => format!("You no longer manage {club}."),
            Why::Down => format!("{club} went down."),
            _ => format!("The {} seasons are up.", view.seasons),
        }),
    };
    ChallengePage { view, title, about, line }
}

/// What handing in a notice, or taking it back, comes to.
pub fn resigned(going: bool) -> String {
    if going { "Your notice is in. You go when the board next meets, and you can take it back until then." } else { "You stay." }.into()
}

/// £, short: £12.50m or £350k.
pub fn money(pounds: u64) -> String {
    if pounds >= 1_000_000 { format!("£{:.2}m", pounds as f64 / 1e6) } else { format!("£{:.0}k", pounds as f64 / 1e3) }
}

/// Pence in millions of pounds: £12.5m.
pub fn pounds(pence: i64) -> String {
    format!("£{:.1}m", pence as f64 / 100_000_000.0)
}

/// Pounds with thousands separators: 125000 as "125,000".
pub fn thousands(value: u32) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn idea_name(idea: Idea) -> &'static str {
    match idea {
        Idea::LongThrow => "Long throws",
        Idea::CounterPress => "Counter-press",
    }
}

/// Where a club stands with an idea.
pub fn idea_stage(stage: IdeaStage) -> &'static str {
    match stage {
        IdeaStage::Aware => "Not used",
        IdeaStage::Trial => "On trial",
        IdeaStage::Regular => "In use",
        IdeaStage::Occasional => "Cut back",
        IdeaStage::Dormant => "Dropped",
    }
}

/// An idea and its answer.
pub(super) fn about(idea: Idea) -> (&'static str, &'static str) {
    match idea {
        Idea::LongThrow => (
            "Throw-ins near the box go long into it, for the first header and the second ball.",
            "The best headers stand where the throw lands and two midfielders wait at the edge of the box.",
        ),
        Idea::CounterPress => (
            "The two nearest men go straight at the ball when it is lost in midfield or beyond.",
            "Two men are free to be found the moment the ball is won, so it leaves first time.",
        ),
    }
}

/// What the staff make of an idea, from their own matches and the others'.
pub(super) fn verdict(idea: Idea, belief: Belief) -> String {
    let least = sim_core::ideas::family(idea).least;
    let view = if belief.worth >= least && belief.worth >= belief.error {
        "The staff think it is worth its hours in training"
    } else if belief.worth + belief.error < least {
        "The staff do not think it is worth its hours in training"
    } else {
        "The staff cannot tell yet whether it is worth its hours in training"
    };
    // A hundred uses is a figure anyone can picture; one is a hundredth of a goal.
    let worth = format!("{:+.1}", 100.0 * belief.worth).replace('-', "−");
    format!("{view}: about {worth} goals from a hundred uses, give or take {:.1}.", 100.0 * belief.error)
}

pub(super) fn seasons(n: u16) -> String {
    format!("{n} season{}", if n == 1 { "" } else { "s" })
}

/// Why a manager left his club.
pub fn left(cause: Option<Cause>) -> &'static str {
    match cause {
        None | Some(Cause::Sacked) => "sacked",
        Some(Cause::Poached) => "left for another club",
        Some(Cause::Retired) => "retired",
        Some(Cause::Resigned) => "resigned",
        Some(Cause::Dropped) => "out of a job when the club dropped out of the leagues",
    }
}

/// What a manager's going cost or brought his club, where managers have contracts.
pub fn parting(cause: Option<Cause>, parting: Option<i64>) -> Option<String> {
    let paid = parting.filter(|&paid| paid > 0)?;
    match cause? {
        Cause::Sacked => Some(format!("{} to go", short(paid))),
        Cause::Poached => Some(format!("{} for him", short(paid))),
        _ => None,
    }
}

/// What a manager does now.
pub fn work(row: &ManagerRow) -> String {
    let club = row.club.as_deref().unwrap_or("?");
    match row.work {
        Work::Manages(_) => format!("manager of {club}"),
        Work::Coaches(_) if row.career.last().is_some_and(|s| s.caretaker && s.to.is_none()) => format!("caretaker at {club}"),
        Work::Coaches(_) => format!("first-team coach at {club}"),
        Work::Free => "out of work".into(),
        Work::Retired => "retired".into(),
        Work::Elsewhere => "in other work".into(),
    }
}

/// What a club that settled its shortlist made of you.
pub fn heard(verdict: Verdict, place: Option<usize>) -> String {
    match verdict {
        Verdict::Offered => "the job is yours if you want it".into(),
        Verdict::Missed => format!("went to a candidate ranked above you (#{})", place.unwrap_or(0)),
        Verdict::Refused => "they asked for you, and your club said no".into(),
        Verdict::NotConsidered => "you were not considered".into(),
        Verdict::Ineligible => "outside your range, or you left them on bad terms".into(),
        Verdict::Unavailable => "you were not available".into(),
    }
}

/// What somebody on a shortlist said when the club came for him.
pub fn answer(answer: Answer) -> &'static str {
    match answer {
        Answer::NotAsked => "not asked",
        Answer::Refused => "his club would not let him go",
        Answer::Declined => "said no",
        Answer::Agreed => "said yes",
    }
}

/// What the manager's word on an academy boy comes to.
pub fn youth(step: sim_core::youth::Step) -> &'static str {
    use sim_core::youth::Step;
    match step {
        Step::Offer => "Offered terms at his next review.",
        Step::Extend => "Kept for another year of his scholarship.",
        Step::Release => "Released at his next review.",
    }
}

/// What the manager's word on the training ground and the academy comes to.
pub fn facilities(action: crate::FacilityAction, receipt: Option<&crate::FacilityReceipt>) -> String {
    use sim_core::finance::works::Site;
    match (action, receipt) {
        (_, Some(crate::FacilityReceipt::Stand(stand))) => format!(
            "The builders start on a stand of {} seats for {}. It opens in July {}.",
            thousands(stand.seats), money(stand.cost.pence().unsigned_abs() / 100), stand.season(),
        ),
        (crate::FacilityAction::Build { site: Site::Ground, pounds }, Some(_)) => format!(
            "The board puts {} of your squad budget by for a new stand.", money(pounds.unsigned_abs()),
        ),
        (crate::FacilityAction::Build { site, pounds }, Some(crate::FacilityReceipt::Works(works))) => format!(
            "The board puts {} of your squad budget into the {}. It opens on {}.",
            money(pounds.unsigned_abs()), site.title(), works.opens().format("%-d %B %Y"),
        ),
        (crate::FacilityAction::Lean { academy }, _) => format!(
            "From now on {:.0}% of what the board gives the two goes to the academy, and the rest to the training ground.",
            f64::from(academy) / 10.0,
        ),
        _ => String::new(),
    }
}

/// Next season's ticket prices, once the manager has set them.
pub fn tickets(policy: &sim_core::finance::tickets::Policy) -> String {
    let price = |p: u16| format!("{:.3}", f64::from(p) / 1e3);
    format!(
        "For {}/{:02}: season tickets at {} and match tickets at {} of what the club charged when the career began. \
         You can change them until 30 June.",
        policy.season, (policy.season + 1) % 100, price(policy.prices.season_ticket), price(policy.prices.walk_up),
    )
}

pub(super) fn bid(receipt: &MarketReceipt) -> Note {
    let MarketReceipt::Bid(r) = receipt else { return Note::default() };
    let mut text = format!(
        "Bid {} to {} for {}, with £{} a week for {}. Men like him usually go for {} to {}.",
        money(r.fee), r.club, r.name, thousands(r.weekly), seasons(r.seasons), money(r.usual.0), money(r.usual.1),
    );
    if let Some(agent) = &r.agent {
        text += &format!(" {agent} speaks for him and takes {} if he signs", money(r.agent_fee));
        text += &r.release.map_or_else(|| ".".into(), |fee| format!("; his contract would free him for {}.", money(fee)));
    }
    Note { text, due: Some(r.answer) }
}

pub(super) fn borrow(receipt: &MarketReceipt) -> Note {
    let MarketReceipt::Bid(r) = receipt else { return Note::default() };
    let fee = if r.fee > 0 { format!(" and a fee of {}", money(r.fee)) } else { String::new() };
    let text = format!(
        "Asked {} to lend {}: you would pay £{} of his £{} a week{fee}.", r.club, r.name, thousands(r.weekly), thousands(r.weekly_now),
    );
    Note { text, due: Some(r.answer) }
}

pub(super) fn ahead(receipt: &MarketReceipt) -> Note {
    let MarketReceipt::Bid(r) = receipt else { return Note::default() };
    let mut text = format!(
        "Offered {} of {} £{} a week for {} from 1 July. He is on £{} now.",
        r.name, r.club, thousands(r.weekly), seasons(r.seasons), thousands(r.weekly_now),
    );
    if let Some(agent) = &r.agent {
        text += &format!(" {agent} speaks for him and takes {} if he signs.", money(r.agent_fee));
    }
    Note { text, due: Some(r.answer) }
}

/// What a reply to a bid (or, if `sale`, to an agreed sale) comes to.
pub fn told(reply: &Reply, sale: bool) -> String {
    match reply {
        Reply::Done if sale => "sold".into(),
        Reply::Done => "signed".into(),
        Reply::Price { wants, rival } => {
            format!("his club wants {}{}", money(*wants), if *rival { ", with another club in for him" } else { "" })
        }
        Reply::Wage { wants } => format!("the clubs agree, but he wants £{} a week", thousands(*wants)),
        Reply::Lend { weekly, fee: 0 } => format!("his club would lend him if you paid £{} a week", thousands(*weekly)),
        Reply::Lend { weekly, fee } => format!("his club would lend him if you paid £{} a week and a fee of {}", thousands(*weekly), money(*fee)),
        Reply::Unwilling => "the clubs agree, but he does not want to come".into(),
        Reply::Board { because } if sale => format!("their board would not pay: {because}"),
        Reply::Board { because } => format!("your board would not pay: {because}"),
        Reply::NotForSale if sale => "fell through: he could not be sold that day".into(),
        Reply::NotForSale => "not for sale now".into(),
        Reply::Blocked { case } => format!("the registration was blocked by simulated case {case}"),
        Reply::Arrivals { most } => format!("you may bring no more than {most} players from outside the European Union this season"),
        Reply::Permit { points } => format!("he would not get a work permit: {points} points of the 15 he needs"),
        Reply::Medical { fail: true, .. } if sale => "fell through: he failed their medical".into(),
        Reply::Medical { fail, wants } => format!(
            "{}: bid {} or more to sign him all the same",
            if *fail { "your doctors failed him at his medical" } else { "agreed, but your doctors have a concern and his club would take less" }, money(*wants),
        ),
        Reply::Hijacked { .. } => "another club matched your fee and he chose it".into(),
        Reply::Closed => "fell through: the window had shut, or a club had dropped out".into(),
    }
}

/// What a cost rule's test found.
pub fn finding(finding: Finding) -> String {
    match finding {
        Finding::Within => "within".into(),
        Finding::Over { by } => format!("over the limit by {}", pounds(by.pence())),
        Finding::Points { over, points } => format!("over by {}: {points} points by the rule", pounds(over.pence())),
        Finding::Referred { over, .. } => format!("referred, {} past the limit", pounds(over.pence())),
        Finding::Adjudicate { reason } => format!("cannot be tested: {reason}"),
    }
}

/// The same, as it was filed.
pub fn found(found: &Found) -> String {
    match found {
        Found::Within => "within".into(),
        Found::Over { by } => format!("over the limit by {}", pounds(by.pence())),
        Found::Points { over, points } => format!("over by {}: {points} points by the rule", pounds(over.pence())),
        Found::Referred { over } => format!("referred, {} past the limit", pounds(over.pence())),
        Found::Adjudicate { why } => format!("cannot be tested: {why}"),
        Found::Late { days } => format!("{days} days late since 1 July"),
        Found::Insolvent { owed } => format!("in administration, owing {}", pounds(owed.pence())),
        Found::Compromised { rate } => format!("sold, with {} in the pound for the unsecured", rate_of(*rate)),
    }
}

/// Hundredths of a penny in the pound: 2500 as "25p".
pub fn rate_of(rate: i64) -> String {
    if rate % 100 == 0 { format!("{}p", rate / 100) } else { format!("{:.1}p", rate as f64 / 100.0) }
}

/// Where a league's order stands on `today`.
pub fn stage(case: &Case, today: Day) -> String {
    match case.stage(today) {
        Stage::Notified => format!("open to challenge until {}", case.order.dispute_by),
        Stage::Stayed => "challenged and stayed".into(),
        Stage::InForce(Remedy::Money { amount }) => format!("in force: {amount} owed"),
        Stage::InForce(remedy @ Remedy::Points { .. }) if case.order.if_safe => {
            let deferred = case.decisions.iter().any(|(_, d)| *d == Decision::Deferred);
            format!("in force: {remedy} off {}", if deferred { "the next season's table" } else { "the final table, if the club stays up without them" })
        }
        Stage::InForce(remedy @ Remedy::Points { .. }) => format!("in force: {remedy} off the table"),
        Stage::InForce(remedy) => format!("in force: {remedy}"),
        Stage::Overturned => "overturned".into(),
    }
}

/// One of the board's rulings on a wage.
pub fn ruling(r: &sim_core::finance::approval::Ruling) -> String {
    use sim_core::finance::approval::Answer;
    let weekly = |p: sim_core::finance::money::Pence| format!("£{}", thousands((p.pence() / 100) as u32));
    let was = if r.was.is_positive() { format!(" (now {})", weekly(r.was)) } else { String::new() };
    let answer = match r.answer {
        Answer::Refused => "refused".to_string(),
        Answer::Cut { to } => format!("cut to {}", weekly(to)),
        Answer::Emergency => "paid, short of a side".to_string(),
    };
    format!("{} at {} a week{was}, {answer}: {}", r.deal.label(), weekly(r.asked), r.because)
}

/// What a story says: its headline, and a line under it.
///
/// Every name and figure comes out of the fact, and nothing else about it is claimed.
pub fn story(fact: &Fact) -> (String, String) {
    match fact {
        Fact::Result { competition, home, away, score, penalties, upset, late, derby } => {
            let (high, low) = (score.home.max(score.away), score.home.min(score.away));
            let headline = match (penalties, score.home.cmp(&score.away)) {
                (Some(winner), _) => {
                    let loser = if winner == home { away } else { home };
                    format!("{winner} beat {loser} on penalties after {high}–{low}")
                }
                (None, Ordering::Greater) => format!("{home} beat {away} {high}–{low}"),
                (None, Ordering::Less) => format!("{away} win {high}–{low} at {home}"),
                (None, Ordering::Equal) => format!("{home} and {away} draw {high}–{low}"),
            };
            let mut notes = vec![competition.clone()];
            if *derby { notes.push("a derby".into()) }
            if *upset { notes.push("few saw it coming".into()) }
            if *late { notes.push("settled in the last five minutes".into()) }
            (headline, sentence(&notes.join(", ")))
        }
        Fact::Goals { player, club, goals, against } => {
            (format!("{player} scores {} against {against}", number(u32::from(*goals))), format!("For {club}."))
        }
        Fact::Trophy { club, trophy, beaten } => {
            let how = beaten.as_ref().map_or_else(String::new, |(loser, score, shootout)| {
                let (high, low) = (score.home.max(score.away), score.home.min(score.away));
                if *shootout { format!("They beat {loser} on penalties after {high}–{low}.") } else { format!("They beat {loser} {high}–{low}.") }
            });
            (format!("{club} win {}", the(trophy)), how)
        }
        Fact::Promoted { club, to } => (format!("{club} go up to {}", the(to)), String::new()),
        Fact::Relegated { club, from } => (format!("{club} go down from {}", the(from)), String::new()),
        Fact::Left { manager, club, cause, games, points, parting } => {
            let headline = match cause {
                Cause::Sacked => format!("{club} sack {manager}"),
                Cause::Poached => format!("{manager} leaves {club} for another club"),
                Cause::Retired => format!("{manager} of {club} retires"),
                Cause::Resigned => format!("{manager} resigns from {club}"),
                Cause::Dropped => format!("{manager} leaves {club}"),
            };
            let record = if *games > 0 { format!("{games} league matches, {points:.2} points from each.") } else { "Gone before a league match.".into() };
            let money = match (cause, parting) {
                (Cause::Sacked, Some(paid)) if *paid > 0 => format!(" The pay-off is {}.", short(*paid)),
                (Cause::Poached, Some(paid)) if *paid > 0 => format!(" {club} are paid {} for him.", short(*paid)),
                _ => String::new(),
            };
            (headline, record + &money)
        }
        Fact::Appointed { manager, club } => (format!("{club} appoint {manager}"), String::new()),
        Fact::Transfer { player, age, from, to, fee } => {
            let to = if to.starts_with("a club") { to.replacen('a', "A", 1) } else { to.clone() };
            (format!("{to} sign {player} from {from} for {}", short(*fee)), format!("He is {age}."))
        }
        Fact::Points { club, points, by } => {
            let points = if *points == 1 { "a point".into() } else { format!("{points} points") };
            (format!("{club} lose {points}"), format!("By order of {}.", by.label()))
        }
        Fact::Sold { club, to, price } => {
            let price = price.map_or_else(|| "Bought from the administrator.".into(), |p| format!("The price was {}.", short(p)));
            (format!("{club} sold to a {to}"), price)
        }
        Fact::Administration { club } => (format!("{club} go into administration"), String::new()),
        Fact::Protest { club, level, target } => {
            let about = match target {
                Target::Board => "ticket prices",
                Target::Owner => "the owner",
                Target::Manager => "the manager",
            };
            let did = match level {
                0..=2 => "march over",
                3 => "hold up a match over",
                _ => "block the ground over",
            };
            (format!("{club} supporters {did} {about}"), String::new())
        }
        Fact::Award { player, club, award, division } => (format!("{player} is {award}"), format!("{club}, {division}.")),
        Fact::Injury { player, club, label, weeks } => {
            (format!("{club} lose {player} for about {weeks} weeks"), format!("{}.", sentence(label).trim_end_matches('.')))
        }
        Fact::SentOff { player, club, against, straight } => {
            let how = if *straight { "A straight red" } else { "Two yellows" };
            (format!("{player} sent off against {against}"), format!("{how} for the {club} player."))
        }
        Fact::Run { club, streak, games, division } => {
            let headline = match streak {
                Streak::Won => format!("{club} win {} in a row", number(*games)),
                Streak::Unbeaten => format!("{club} unbeaten in {}", number(*games)),
                Streak::Lost => format!("{club} lose {} in a row", number(*games)),
                Streak::Winless => format!("{club} without a win in {}", number(*games)),
            };
            (headline, format!("This season in {}.", the(division)))
        }
        Fact::Top { club, division, points, games } => (format!("{club} go top of {}", the(division)), format!("{points} points from {games} matches.")),
        Fact::Renewed { player, club, until } => (format!("{player} signs a new contract with {club}"), format!("It runs until June {until}.")),
        Fact::Milestone { player, club, count, goals } => {
            let what = if *goals { "goals" } else { "matches" };
            (format!("{player} reaches {count} {what}"), format!("Now at {club}, and counted since this career began."))
        }
    }
}

/// A fee as a headline has it: £21.5m, £14m or £850k.
pub fn short(pounds: i64) -> String {
    let pounds = pounds.max(0) as f64;
    if pounds < 999_500.0 { return format!("£{:.0}k", pounds / 1e3) }
    let millions = format!("{:.1}", pounds / 1e6);
    format!("£{}m", millions.strip_suffix(".0").unwrap_or(&millions))
}

/// A small number as a headline has it: in words up to twelve.
pub(super) fn number(n: u32) -> String {
    let words = ["none", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve"];
    words.get(n as usize).map_or_else(|| n.to_string(), |word| (*word).to_string())
}

/// A competition as a sentence has it: "the Premier League", but "Ligue 1".
pub(super) fn the(competition: &str) -> String {
    let bare = ["LaLiga", "League", "Ligue", "Serie", "Segunda", "Primera"];
    if bare.iter().any(|b| competition.starts_with(b)) { competition.to_owned() } else { format!("the {competition}") }
}

fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| format!("{}{}.", first.to_uppercase(), letters.as_str()))
}
