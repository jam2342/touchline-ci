//! Sums, replies and receipts in words, for the command line and the app alike.

use sim_core::finance::regulator::{Case, Day, Decision, Found, Remedy, Stage};
use sim_core::finance::rules::Finding;
use sim_core::ideas::{Belief, Stage as IdeaStage};
use sim_core::v2::ideas::Idea;
use sim_core::managers::{Answer, Cause, Work};
use sim_core::market::Reply;
use sim_core::{ManagerRow, Verdict};

use super::Note;
use crate::MarketReceipt;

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
    format!("{view}: about {:+.1} goals from a hundred uses, give or take {:.1}.", 100.0 * belief.worth, 100.0 * belief.error)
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
        Some(Cause::Dropped) => "out of a job when the club dropped out of the leagues",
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
        Verdict::NotConsidered => "you were not considered".into(),
        Verdict::Ineligible => "outside your range, or they have sacked you before".into(),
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
