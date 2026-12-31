//! The manager at the market (`planning/m5-market-plan.md`, step T2): his bids for other
//! clubs' players, the players he lists, and his answers to clubs that ask about his own.
//! Each is a dated fact (`market::Dealings`), acted on at the next Monday review with the
//! same prices, demands and board the other clubs meet. The replies are kept as they were
//! given, since they turn on what every club wanted that morning.

use crate::fmath::Exact as _;
use chrono::Datelike;
use serde::{Deserialize, Serialize};

use super::approve::{Desk, Purchase};
use super::contracts::next_review;
use super::loans::borrowing;
use super::market::SETTLED;
use super::{SimInstant, World, WorldError};
use crate::contract;
use crate::finance::approval::Source;
use crate::finance::money::Pence;
use crate::market::{self, Answered, Bid, Listing, Reply};
use crate::{PersonId, Position, TeamId};

/// The most players the manager's squad may hold when he buys.
const MOST: usize = 35;
/// The least he can bid, in £.
const LEAST_BID: u64 = 1_000;

/// What the manager is told when he bids.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BidReceipt {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    /// £.
    pub fee: u64,
    pub weekly: u32,
    pub seasons: u16,
    /// When his club and the player answer.
    pub answer: SimInstant,
    /// What players like him usually go for, from and to, in £.
    pub usual: (u64, u64),
    pub weekly_now: u32,
    /// His agent, the agent's fee in £, and the release clause he would have here
    /// (market model 4).
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub agent_fee: u64,
    #[serde(default)]
    pub release: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BidRow {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    /// Whether that is a club abroad, named by its country.
    pub abroad: bool,
    pub fee: u64,
    pub weekly: u32,
    pub seasons: u16,
    /// A request to borrow him: the fee is a loan fee, the wage the part his borrower pays.
    pub loan: bool,
    /// An offer of a contract from 1 July, when his own is up.
    pub ahead: bool,
    /// The share of the next profit offered to his club, in basis points.
    pub sell_on: u32,
    /// The club that took him from under the manager's nose, if one did.
    pub thief: Option<String>,
    pub answer: SimInstant,
    /// `None` until the answer is due.
    pub reply: Option<Reply>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApproachRow {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    /// Whether that is a club abroad, named by its country.
    #[serde(default)]
    pub abroad: bool,
    pub fee: u64,
    /// What would come off it before the club has it: for the clubs that trained him, and
    /// his own part, in £.
    #[serde(default)]
    pub training: u64,
    #[serde(default)]
    pub share: u64,
    pub made: SimInstant,
    /// The last review at which a yes still counts.
    pub until: SimInstant,
    pub answered: Option<bool>,
    /// The review an agreed sale completes at.
    pub completes: Option<SimInstant>,
    pub reply: Option<Reply>,
    /// Still waiting for an answer.
    pub open: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ListingRow {
    pub person: PersonId,
    pub name: String,
    pub fee: u64,
    pub usual: u64,
}

/// The managed club's business at the market, latest first.
#[derive(Clone, Debug, Serialize)]
pub struct DealingsView {
    pub bids: Vec<BidRow>,
    pub approaches: Vec<ApproachRow>,
    pub listings: Vec<ListingRow>,
    /// His players up for loan.
    pub for_loan: Vec<(PersonId, String)>,
    pub assistant: bool,
}

/// Another club's player, as the managed club's staff see him.
#[derive(Clone, Debug, Serialize)]
pub struct TargetRow {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    /// Whether that is a club abroad, named by its country.
    pub abroad: bool,
    pub position: Position,
    /// His natural place.
    pub place: String,
    pub age: f64,
    pub estimate: u8,
    /// The club's own view of him, under the scouting rule (`estimate` is its middle).
    pub view: Option<crate::scouting::View>,
    /// Points a season he would add to the side.
    pub adds: f64,
    pub usual: u64,
    pub weekly: u32,
    /// What the club's own scale would pay him.
    pub fair: u32,
    pub until: String,
    /// The fee that frees him, in £, if his contract has one.
    pub release: Option<u64>,
    /// Under squad lists and work permits.
    pub papers: Option<super::registration::PapersRow>,
}

fn invalid<T>(message: impl Into<String>) -> Result<T, WorldError> {
    Err(WorldError::InvalidOffer(message.into()))
}

impl World {
    pub(super) fn trading(&self) -> Result<TeamId, WorldError> {
        if self.market_rule().is_none() {
            return invalid("this career has no transfer market (new --finance --budgets enforce --transfers)");
        }
        self.managed_now()
    }

    /// The next review, if a window is open then.
    fn next_market(&self) -> Result<SimInstant, WorldError> {
        let answer = self.next_market_day(self.now);
        if contract::window_open(answer) { Ok(answer) } else { invalid("the transfer window is shut on the next review day") }
    }

    /// Whether the assistant buys and sells for the managed club as the other clubs do.
    pub fn market_assistant(&self) -> bool {
        self.matchday.as_ref().is_some_and(|state| state.market.assistant.last().is_some_and(|&(_, on)| on))
    }

    pub fn set_market_assistant(&mut self, on: bool) -> Result<(), WorldError> {
        self.trading()?;
        if self.market_assistant() != on {
            let now = self.now;
            self.matchday.as_mut().ok_or(WorldError::NoMatchday)?.market.assistant.push((now, on));
        }
        Ok(())
    }

    /// The deal a bid would make at the review that answers it.
    pub(super) fn bid_purchase(&self, team: TeamId, bid: &Bid) -> Purchase {
        let at = self.next_market_day(bid.at);
        if bid.ahead {
            return self.ahead_bid(team, bid);
        }
        if bid.loan {
            return borrowing(at, team, bid.person, bid.weekly, bid.fee);
        }
        self.purchase(at, team, bid.person, bid.weekly, contract::expiry(at, bid.seasons), pounds(bid.fee))
    }

    /// The deals the manager's bids still open would make.
    pub(super) fn open_bids(&self, team: TeamId) -> Vec<Purchase> {
        self.matchday.iter()
            .flat_map(|state| &state.market.bids)
            .filter(|bid| self.next_market_day(bid.at) > self.now)
            .map(|bid| self.bid_purchase(team, bid))
            .collect()
    }

    /// Count the manager's open bids at the desk, as if every one were accepted.
    pub(super) fn count_bids(&self, desk: &mut Desk, team: TeamId) -> Result<(), WorldError> {
        for purchase in self.open_bids(team) {
            let source = desk.afford(self, &purchase)?.unwrap_or(Source::Budget);
            desk.bought(self, &purchase, source)?;
        }
        Ok(())
    }

    /// Bid for another club's player: a fee in £, with the wage and length he is offered.
    /// The board must back it on top of everything else on offer. His club and he answer
    /// at the next review.
    pub fn bid(&mut self, person: PersonId, fee: u64, weekly: u32, seasons: u16) -> Result<BidReceipt, WorldError> {
        self.bid_with(person, fee, weekly, seasons, 0)
    }

    /// `bid`, leaving his club `sell_on` basis points of the profit on his next sale.
    pub fn bid_with(&mut self, person: PersonId, fee: u64, weekly: u32, seasons: u16, sell_on: u32) -> Result<BidReceipt, WorldError> {
        let team = self.trading()?;
        let answer = self.next_market()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if self.loan_at(person, answer).is_some() {
            return invalid(format!("{} is out on loan", self.called(person)));
        }
        let abroad = if state.players.contains_key(&person) { None } else { self.foreigner(person) };
        let Some(player) = state.players.get(&person).or(abroad.as_ref().and_then(|lot| lot.player.as_deref())) else {
            return invalid(format!("no player with id {}", person.0));
        };
        if self.abroad(person) {
            return invalid(format!("{} has moved abroad", player.name));
        }
        if player.team == team {
            return invalid(format!("{} is already at your club", player.name));
        }
        if player.team == TeamId::NONE {
            return invalid(format!("{} is a free agent: use sign", player.name));
        }
        if let Some(case) = self.registration_block(team, self.now, contract::OfferKind::Sign) {
            return invalid(format!("simulated case {case} blocks this registration"));
        }
        // One whose contract abroad is up costs nothing.
        let free = abroad.as_ref().is_some_and(|lot| lot.free.is_some());
        if let Some(agreed) = self.agreement(person, self.now) {
            return invalid(format!("{} has signed for another club from {}", player.name, agreed.starts));
        }
        if free && fee > 0 {
            return invalid(format!("{} is out of contract: no fee is due", player.name));
        }
        if fee < LEAST_BID && !free {
            return invalid(format!("bid at least £{LEAST_BID}"));
        }
        if weekly < 100 {
            return invalid("offer at least £100 a week");
        }
        if sell_on > 0 && (!self.has_agents() || abroad.is_some()) {
            return invalid("his club takes no share of a later sale");
        }
        if sell_on > market::agents::SELL_ON_MOST {
            return invalid(format!("offer at most {}% of the next profit", market::agents::SELL_ON_MOST / 100));
        }
        let age = self.age_at(player, answer);
        let longest = contract::longest(age);
        if seasons == 0 || seasons > longest {
            return invalid(format!("offer 1 to {longest} seasons"));
        }
        if state.market.bids.iter().any(|b| b.person == person && self.next_market_day(b.at) > self.now) {
            return invalid(format!("{}'s club has not answered your last bid", player.name));
        }
        if self.just_moved(person, answer) {
            return invalid(format!("{} has only just moved", player.name));
        }
        if self.registers() {
            let history = self.history();
            let papers = abroad.as_ref().map_or_else(|| self.papers(player, player.team, answer, &history), |lot| lot.papers);
            match self.no_permit(answer, team, &papers, &history) {
                Some(market::Reply::Permit { points }) => {
                    return invalid(format!("{} would not get a work permit: {points} points of the 15 he needs", self.called(person)));
                }
                Some(market::Reply::Arrivals { most }) => {
                    return invalid(format!("your club may bring {most} players from outside the European Union this season, and {} would be one more", self.called(person)));
                }
                _ => {}
            }
        }
        let heads = state.players.values().filter(|p| p.team == team).count() + self.open_bids(team).len();
        if heads >= MOST {
            return invalid(format!("your squad is full at {MOST} with your open bids"));
        }
        let Some(current) = abroad.as_ref().map(|lot| lot.contract).or_else(|| self.contract_at(person, answer).copied()) else {
            return invalid(format!("{}'s contract is up before they would answer", player.name));
        };
        let bid = Bid { at: self.now, person, fee, weekly, seasons, loan: false, ahead: false, sell_on };
        let mut desk = self.busy_desk(team)?;
        let purchase = self.bid_purchase(team, &bid);
        if let Err(because) = desk.afford(self, &purchase)? {
            // The most it would pay on the same wage, to £25,000.
            let (mut lo, mut hi) = (0, fee / 25_000);
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                let tried = self.bid_purchase(team, &Bid { fee: mid * 25_000, ..bid });
                if desk.afford(self, &tried)?.is_ok() { lo = mid } else { hi = mid - 1 }
            }
            let most = if lo > 0 { format!("; at that wage it would go to £{:.2}m", lo as f64 / 40.0) } else { String::new() };
            return invalid(format!("the board refuses: {because}{most}"));
        }
        let usual = abroad.as_ref().map_or_else(|| self.usual_fee(player, answer), |lot| lot.usual);
        // Spec 05 §5.16's middle three fifths.
        let spread = (0.84 * market::FEE_SD).exact_exp();
        let receipt = BidReceipt {
            person,
            name: self.called(person),
            club: self.code(player.team, person),
            fee,
            weekly,
            seasons,
            answer,
            usual: ((usual / spread).round() as u64, (usual * spread).round() as u64),
            weekly_now: current.weekly,
            agent: self.has_agents().then(|| self.agent_name(&self.agent(person))),
            agent_fee: purchase.agent.pence() as u64 / 100,
            release: self.release_for(person, answer, contract::expiry(answer, seasons)).map(|r| r as u64),
        };
        self.matchday.as_mut().expect("checked").market.bids.push(bid);
        Ok(receipt)
    }

    /// Whether `person` changed clubs too lately to move at `at`. The way back from a loan
    /// does not count.
    fn just_moved(&self, person: PersonId, at: SimInstant) -> bool {
        let (Some(state), Some(books)) = (self.matchday.as_ref(), self.books()) else { return false };
        state.moves.iter().rev().take_while(|m| at.seconds() - m.at.seconds() < SETTLED)
            .any(|m| m.person == person && !books.came_back_on(person.0, m.at.to_london().date()))
    }

    /// The managed club's board with every offer and bid still open counted as agreed.
    pub(super) fn busy_desk(&self, team: TeamId) -> Result<Desk, WorldError> {
        let mut desk = Desk::open(self, self.now).expect("a market has boards");
        for ask in self.open_asks(team) {
            let source = desk.test(self, &ask)?.unwrap_or(Source::Budget);
            desk.take(self, &ask, source)?;
        }
        self.count_bids(&mut desk, team)?;
        Ok(desk)
    }

    fn lending(&self) -> Result<TeamId, WorldError> {
        let team = self.trading()?;
        if self.lends() { Ok(team) } else { invalid("this career has no loans (its transfer market is older)") }
    }

    /// Ask to borrow a player to the end of the season: a loan fee in £ (or none) and the
    /// part of his wage a week the managed club would pay. His club, he and the board
    /// answer at the next review.
    pub fn borrow_player(&mut self, person: PersonId, weekly: u32, fee: u64) -> Result<BidReceipt, WorldError> {
        let team = self.lending()?;
        let answer = self.next_market()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(player) = state.players.get(&person).filter(|p| p.team != TeamId::NONE) else {
            return invalid(format!("no player with id {} at another club here", person.0));
        };
        if player.team == team {
            return invalid(format!("{} is already at your club", player.name));
        }
        if self.loan_at(person, answer).is_some() {
            return invalid(format!("{} is out on loan", player.name));
        }
        if let Some(case) = self.registration_block(team, self.now, contract::OfferKind::Sign) {
            return invalid(format!("simulated case {case} blocks this registration"));
        }
        if let Some(limit) = self.loan_limit(answer, person, player.team, team) {
            return invalid(format!("no room for another loan: {limit}"));
        }
        if self.just_moved(person, answer) {
            return invalid(format!("{} has only just moved", player.name));
        }
        if state.market.bids.iter().any(|b| b.person == person && self.next_market_day(b.at) > self.now) {
            return invalid(format!("{}'s club has not answered you yet", player.name));
        }
        let heads = state.players.values().filter(|p| p.team == team).count() + self.open_bids(team).len();
        if heads >= MOST {
            return invalid(format!("your squad is full at {MOST} with your open bids"));
        }
        let Some(current) = self.contract_at(person, answer).copied() else {
            return invalid(format!("{}'s contract is up before they would answer", player.name));
        };
        if weekly < 100.min(current.weekly) || weekly > current.weekly {
            return invalid(format!("offer to pay between £100 and all £{} of his wage a week", current.weekly));
        }
        let bid = Bid { at: self.now, person, fee, weekly, seasons: 1, loan: true, ahead: false, sell_on: 0 };
        let mut desk = self.busy_desk(team)?;
        if let Err(because) = desk.afford(self, &self.bid_purchase(team, &bid))? {
            return invalid(format!("the board refuses: {because}"));
        }
        let receipt = BidReceipt {
            person,
            name: player.name.clone(),
            club: self.code(player.team, person),
            fee,
            weekly,
            seasons: 1,
            answer,
            usual: (0, 0),
            weekly_now: current.weekly,
            agent: None,
            agent_fee: 0,
            release: None,
        };
        self.matchday.as_mut().expect("checked").market.bids.push(bid);
        Ok(receipt)
    }

    /// Put one of the managed club's players up for loan, or take him off that list. The
    /// club with most in it takes him at the next review it can.
    pub fn list_for_loan(&mut self, person: PersonId, on: bool) -> Result<(), WorldError> {
        let team = self.lending()?;
        let now = self.now;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if state.players.get(&person).is_none_or(|p| p.team != team) || self.loan_at(person, now).is_some() {
            return invalid(format!("no player with id {} of your own at your club", person.0));
        }
        if state.market.for_loan(person, now, true) != on {
            self.matchday.as_mut().expect("checked").market.for_loan.push((now, person, on));
        }
        Ok(())
    }

    /// Call a player back from loan at the next review, which must be in January.
    pub fn recall(&mut self, person: PersonId) -> Result<SimInstant, WorldError> {
        let team = self.lending()?;
        let review = next_review(self.now);
        if self.loan_at(person, self.now).is_none_or(|loan| loan.parent != team.0 as u32) {
            return invalid(format!("player {} is not out on loan from your club", person.0));
        }
        if review.to_london().date().month() != 1 || !contract::window_open(review) {
            return invalid("a loan can only be ended early in the January window");
        }
        if let Some(case) = self.recall_block(team, self.now) {
            return invalid(format!("case {case}'s registration ban lets a loan run out but not be ended early"));
        }
        let now = self.now;
        let recalls = &mut self.matchday.as_mut().expect("checked").market.recalls;
        if !recalls.contains(&(now, person)) {
            recalls.push((now, person));
        }
        Ok(review)
    }

    /// Put one of the managed club's players on the transfer list at `fee` £ or more, or
    /// take him off it (`None`). A club that meets the fee at a review gets him.
    pub fn list_player(&mut self, person: PersonId, fee: Option<u64>) -> Result<(), WorldError> {
        let team = self.trading()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if state.players.get(&person).is_none_or(|p| p.team != team) || self.loan_at(person, self.now).is_some() {
            return invalid(format!("no player with id {} of your own at your club", person.0));
        }
        if fee.is_some_and(|fee| fee < LEAST_BID) {
            return invalid(format!("ask at least £{LEAST_BID}"));
        }
        if state.market.listed(person, self.now, true) == fee {
            return Ok(());
        }
        let at = self.now;
        self.matchday.as_mut().expect("checked").market.listings.push(Listing { at, person, fee });
        Ok(())
    }

    /// Answer the club asking about `person`: a yes sells him at the next review, if the
    /// club can still pay.
    pub fn answer_approach(&mut self, person: PersonId, accept: bool) -> Result<ApproachRow, WorldError> {
        self.trading()?;
        let Some(row) = self.dealings()?.approaches.into_iter().find(|row| row.person == person && row.open) else {
            return invalid(format!("no club is waiting to hear about player {}", person.0));
        };
        if accept {
            self.next_market()?;
        }
        let at = self.now;
        self.matchday.as_mut().expect("checked").market.answers.push(Answered { at, person, accept });
        Ok(ApproachRow { answered: Some(accept), completes: accept.then(|| self.next_market_day(at)), ..row })
    }

    /// The Monday review an advance stops at while a window is open, so the manager hears
    /// every answer and approach in time to act on it. None if the assistant trades.
    pub(super) fn market_stop(&self) -> Option<SimInstant> {
        let review = self.next_market_day(self.now);
        (self.market_rule().is_some() && self.managed_club().is_some() && !self.market_assistant() && contract::window_open(review))
            .then(|| {
                // Business waits for the matches under way (`settled_to`), and so does the stop.
                self.calendar.iter()
                    .filter(|event| matches!(event.kind, crate::EventKind::Fixture(_)))
                    .filter(|event| super::kickoff(event.at) < review && review < event.at)
                    .map(|event| event.at).max().unwrap_or(review)
            })
    }

    /// A club's code, or the country of the club abroad in a deal for `person`.
    fn code(&self, team: TeamId, person: PersonId) -> String {
        self.matchday.as_ref().and_then(|state| state.clubs.get(&team)).map_or_else(|| self.country_abroad(person).to_string(), |c| c.code.clone())
    }

    /// A player's name, in the world or still abroad.
    fn called(&self, person: PersonId) -> String {
        self.matchday.as_ref().and_then(|state| state.players.get(&person)).map_or_else(|| self.foreign_name(person), |p| p.name.clone())
    }

    /// What a player like him usually goes for at `at`, in £.
    pub(super) fn usual_fee(&self, player: &crate::Player, at: SimInstant) -> f64 {
        let level = self.lens(at).map(|lens| self.public_view(&lens, &self.history(), player).mean);
        self.usual_fee_at(player, level.unwrap_or_else(|| f64::from(self.estimate_at(player, at))), at)
    }

    /// The same for one the public takes to be at `level`.
    pub(super) fn usual_fee_at(&self, player: &crate::Player, level: f64, at: SimInstant) -> f64 {
        let months = self.contract_at(player.id, at).map_or(0.0, |c| super::market::months(at, c.expires));
        self.price() * market::fee(level, self.age_at(player, at), player.position == Position::Goalkeeper, months)
    }

    /// The manager's bids, the approaches for his players and his transfer list.
    pub fn dealings(&self) -> Result<DealingsView, WorldError> {
        let team = self.trading()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let market = &state.market;
        let mut bids: Vec<BidRow> = market.bids.iter()
            .filter(|bid| state.managed_at(bid.at) == Some(team))
            .map(|bid| {
                let answer = self.next_market_day(bid.at);
                BidRow {
                    person: bid.person,
                    name: self.called(bid.person),
                    club: self.code(state.team_at(bid.person, bid.at), bid.person),
                    abroad: !state.clubs.contains_key(&state.team_at(bid.person, bid.at)),
                    fee: bid.fee,
                    weekly: bid.weekly,
                    seasons: bid.seasons,
                    loan: bid.loan,
                    ahead: bid.ahead,
                    sell_on: bid.sell_on,
                    thief: match market.reply(bid.person, answer) {
                        Some(Reply::Hijacked { by }) => Some(self.code(by, bid.person)),
                        _ => None,
                    },
                    answer,
                    reply: market.reply(bid.person, answer),
                }
            })
            .collect();
        bids.reverse();
        let mut approaches: Vec<ApproachRow> = market.approaches.iter()
            .filter(|a| state.managed_at(a.at) == Some(team))
            .map(|a| {
                let answered = market.answered(a);
                let reply = answered.and_then(|answer| market.reply(a.person, self.next_market_day(answer.at)));
                // The last day his yes can still be acted on.
                let mut until = a.at;
                let mut next = self.next_market_day(until);
                while next <= a.last() && contract::window_open(next) {
                    until = next;
                    next = self.next_market_day(until);
                }
                let (training, share) = self.off_the_fee(a);
                ApproachRow {
                    person: a.person,
                    name: self.called(a.person),
                    club: self.code(a.buyer, a.person),
                    abroad: !state.clubs.contains_key(&a.buyer),
                    fee: a.fee,
                    training,
                    share,
                    made: a.at,
                    until,
                    answered: answered.map(|answer| answer.accept),
                    completes: answered.filter(|answer| answer.accept).map(|answer| self.next_market_day(answer.at)),
                    reply,
                    open: answered.is_none() && self.now < until,
                }
            })
            .collect();
        approaches.reverse();
        let listings = state.players.values()
            .filter(|p| p.team == team)
            .filter_map(|p| Some(ListingRow {
                person: p.id,
                name: p.name.clone(),
                fee: market.listed(p.id, self.now, true)?,
                usual: self.usual_fee(p, self.now).round() as u64,
            }))
            .collect();
        let for_loan = state.players.values()
            .filter(|p| p.team == team && market.for_loan(p.id, self.now, true) && self.loan_at(p.id, self.now).is_none())
            .map(|p| (p.id, p.name.clone())).collect();
        Ok(DealingsView { bids, approaches, listings, for_loan, assistant: self.market_assistant() })
    }

    /// What would come off an approach's fee, or did, by the day it was made.
    fn off_the_fee(&self, a: &market::Approach) -> (u64, u64) {
        let Some(state) = self.matchday.as_ref() else { return (0, 0) };
        let moves: Vec<_> = state.moves.iter().filter(|m| m.person == a.person && m.at < a.at).copied().collect();
        let held = state.contracts.iter().filter(|c| c.person == a.person && c.signed < a.at).max_by_key(|c| c.signed);
        let Some((player, contract)) = state.players.get(&a.person).zip(held) else { return (0, 0) };
        let cuts = self.cuts(a.at, player, contract, &moves, a.buyer);
        let part = |share: u32| a.fee * u64::from(share) / u64::from(market::fifa::WHOLE);
        (cuts.training.iter().map(|t| part(t.share)).sum(), part(cuts.player))
    }

    /// Players at the other clubs, those who would add most to the managed side first.
    pub fn targets(&self) -> Result<Vec<TargetRow>, WorldError> {
        let team = self.trading()?;
        let at = self.now;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let standings = self.standings(at).expect("a market has pay scales");
        let men: Vec<_> = state.players.values().filter(|p| p.team == team).map(|p| self.man(p, at)).collect();
        let side = self.side(team, &men, at);
        let history = self.history();
        let room = self.rooms(at, &history)[&team];
        // Under the scouting rule he sees them through his scouts.
        let eyes = self.eyes(team, at);
        let look = |p: &crate::Player, estimate: u8| match eyes.as_ref().map(|eyes| self.through(eyes, p)) {
            Some((public, own)) => (Some(own), own.mean.clamp(1.0, 20.0), public.mean),
            None => (None, f64::from(estimate), f64::from(estimate)),
        };
        let mut rows: Vec<TargetRow> = state.players.values()
            .filter(|p| p.team != TeamId::NONE && p.team != team && self.loan_at(p.id, at).is_none())
            .filter_map(|p| {
                let contract = self.contract_at(p.id, at)?;
                let (view, level, public) = look(p, self.estimate_at(p, at));
                let (man, estimate) = (self.man(p, at), level.round() as u8);
                Some(TargetRow {
                    person: p.id,
                    name: p.name.clone(),
                    club: self.code(p.team, p.id),
                    abroad: false,
                    position: p.position,
                    place: crate::positions::profile(&self.rng, p).primary.code().to_string(),
                    age: self.age_at(p, at),
                    estimate,
                    view,
                    adds: market::POINTS * side.with(&man, level).0,
                    usual: self.usual_fee_at(p, public, at).round() as u64,
                    weekly: contract.weekly,
                    fair: contract::weekly(52.0 * standings.wage(team, self.wage_score_of(p, estimate, at))),
                    until: contract::last_day(contract.expires).to_london().date().to_string(),
                    release: self.release_clause(contract).map(|r| r as u64),
                    papers: self.papers_row(p, &self.papers(p, p.team, at, &history), &room),
                })
            })
            .collect();
        let next = self.next_market_day(at);
        let offered = if contract::window_open(next) { self.foreign_lots(next, &history) } else { Vec::new() };
        let names = self.namer();
        rows.extend(offered.into_iter().map(|(person, lot)| {
            let p = lot.player.as_deref().expect("a player abroad");
            let (view, level, _) = look(p, p.estimate);
            let (man, estimate) = (self.man(p, at), level.round() as u8);
            TargetRow {
                person,
                name: names.free_name(person.0, self.came_from(person)),
                club: self.country_abroad(person).to_string(),
                abroad: true,
                position: p.position,
                place: crate::positions::profile(&self.rng, p).primary.code().to_string(),
                age: lot.age,
                estimate,
                view,
                adds: market::POINTS * side.with(&man, level).0,
                usual: lot.usual.round() as u64,
                weekly: lot.contract.weekly,
                fair: contract::weekly(52.0 * standings.wage(team, self.wage_score_of(p, estimate, at))),
                until: contract::last_day(lot.contract.expires).to_london().date().to_string(),
                release: None,
                papers: self.papers_row(p, &lot.papers, &room),
            }
        }));
        rows.sort_by(|a, b| b.adds.total_cmp(&a.adds).then(a.usual.cmp(&b.usual)).then(a.person.cmp(&b.person)));
        Ok(rows)
    }
}

/// £ as pence.
pub(super) fn pounds(fee: u64) -> Pence {
    Pence::new(fee.min(10_000_000_000) as i64 * 100)
}

#[cfg(test)]
mod tests {
    use super::super::market::tests::{career, check_deals, london, play_until};
    use super::*;
    use crate::Until;

    const US: TeamId = TeamId(102);

    fn squad(world: &World) -> Vec<PersonId> {
        world.matchday().unwrap().players.values().filter(|p| p.team == US).map(|p| p.id).collect()
    }

    /// One review on, whatever the fixtures want.
    fn week(world: &mut World) {
        let review = next_review(world.now());
        play_until(world, review, Until::Instant(review));
        assert_eq!(world.now(), review);
    }

    fn to_january(world: &mut World) {
        let day = london(2027, 1, 2);
        play_until(world, day, Until::Instant(day));
    }

    fn replies(world: &World, people: &[PersonId]) -> Vec<Reply> {
        let bids = world.dealings().unwrap().bids;
        people.iter().map(|&p| bids.iter().find(|b| b.person == p).unwrap().reply.unwrap()).collect()
    }

    /// A club names its price and keeps to it, the player names his wage, and once both are
    /// met he signs, on both clubs' books. Money the board does not have never leaves.
    #[test]
    fn a_bid_is_priced_then_waged_then_signed() {
        let mut world = career(1);
        to_january(&mut world);
        let targets = world.targets().unwrap();
        assert!(targets.windows(2).all(|w| w[0].adds >= w[1].adds) && targets[0].adds > 0.0);
        let dearest = targets.iter().max_by_key(|t| t.usual).unwrap();
        let refused = world.bid(dearest.person, 900_000_000, dearest.fair, 3).unwrap_err().to_string();
        assert!(refused.contains("the board refuses"), "{refused}");
        assert!(world.bid(squad(&world)[0], 1_000_000, 10_000, 2).is_err());
        let chosen: Vec<&TargetRow> = targets.iter().filter(|t| t.usual < 2_000_000 && t.age < 30.0 && t.papers.as_ref().is_some_and(|p| p.allowed)).take(8).collect();
        let people: Vec<PersonId> = chosen.iter().map(|t| t.person).collect();
        for t in &chosen {
            world.bid(t.person, 25_000, 100, 2).unwrap();
            assert!(world.bid(t.person, 50_000, 100, 2).is_err(), "one bid at a time");
        }
        let holds = world.offer_holds(US.0 as u32).len();
        assert_eq!(holds, people.len());
        week(&mut world);
        assert!(world.offer_holds(US.0 as u32).is_empty());
        let first = replies(&world, &people);
        let priced: Vec<(PersonId, u64)> = people.iter().zip(&first)
            .filter_map(|(&p, r)| match r { Reply::Price { wants, .. } => Some((p, *wants)), _ => None })
            .collect();
        assert!(priced.len() >= 3, "{first:?}");
        // The board backs as many of them at once as it can pay for.
        let priced: Vec<(PersonId, u64)> = priced.into_iter()
            .filter(|&(person, wants)| match world.bid(person, wants * 3 / 2, 100, 2) {
                Ok(_) => true,
                // Or a club abroad has got there first.
                Err(e) => { assert!(["the board refuses", "has moved abroad"].iter().any(|why| e.to_string().contains(why)), "{e}"); false }
            })
            .collect();
        week(&mut world);
        let mut waged = Vec::new();
        for &(person, wants) in &priced {
            match replies(&world, &[person])[0] {
                Reply::Wage { wants: weekly } => waged.push((person, wants * 3 / 2, weekly)),
                // Another club may have got there first, or gone higher.
                reply => assert!(matches!(reply, Reply::Unwilling | Reply::NotForSale | Reply::Price { rival: true, .. }), "{reply:?}"),
            }
        }
        assert!(!waged.is_empty());
        for &(person, fee, weekly) in &waged {
            let _ = world.bid(person, fee, weekly, 2);
        }
        week(&mut world);
        let mut signed = 0;
        for &(person, fee, weekly) in &waged {
            if replies(&world, &[person])[0] != Reply::Done {
                continue;
            }
            signed += 1;
            assert_eq!(world.matchday().unwrap().players[&person].team, US);
            let contract = world.contract_at(person, world.now()).unwrap();
            assert_eq!((contract.team, contract.weekly), (US, weekly));
            let row = world.transfers().unwrap().into_iter().find(|t| t.person == person).unwrap();
            assert_eq!(row.fee, fee as i64 * 100);
        }
        assert!(signed > 0, "nobody signed: {:?}", replies(&world, &waged.iter().map(|w| w.0).collect::<Vec<_>>()));
        check_deals(&world);
        // Nothing is answered once the window has shut.
        play_until(&mut world, london(2027, 2, 2), Until::Instant(london(2027, 2, 2)));
        assert!(world.bid(targets[0].person, 1_000_000, 10_000, 2).unwrap_err().to_string().contains("window"));
        world.check().unwrap();
    }

    /// The other clubs ask before they take anyone: he goes only on a yes, a club turned
    /// away stays away that window, and one listed cheaply goes to the first who will pay.
    #[test]
    fn clubs_ask_and_only_a_yes_or_a_listing_sells() {
        let mut world = career(1);
        to_january(&mut world);
        let (mut asked, mut agreed, mut turned) = (0, Vec::new(), Vec::new());
        // Six players go on the list in January, and the clubs may ask about the rest until
        // the summer window shuts.
        let listed: Vec<PersonId> = squad(&world).into_iter().take(6).collect();
        for &person in &listed {
            world.list_player(person, Some(1_000)).unwrap();
        }
        assert_eq!(world.dealings().unwrap().listings.len(), listed.len());
        let end = london(2027, 9, 7);
        while world.now() < end {
            if !contract::window_open(next_review(world.now())) {
                let next = SimInstant::from_seconds(world.now().seconds() + 1);
                play_until(&mut world, next, Until::FullTime);
                continue;
            }
            // The sheet for the next match goes in early, and any sale leaves it stale.
            let view = world.matchday_view().unwrap().unwrap();
            if let (Some(fixture), Some(lineup), false) = (view.next_fixture, view.lineup, view.sheet_submitted) {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            week(&mut world);
            world.check().unwrap();
            let open: Vec<ApproachRow> = world.dealings().unwrap().approaches.into_iter().filter(|a| a.open).collect();
            for a in open {
                asked += 1;
                assert_eq!(world.matchday().unwrap().players[&a.person].team, US);
                assert!(!turned.contains(&(a.person, a.club.clone())));
                if asked % 2 == 1 && world.answer_approach(a.person, true).is_ok() {
                    agreed.push(a.person);
                } else {
                    world.answer_approach(a.person, false).unwrap();
                    turned.push((a.person, a.club));
                    assert!(world.answer_approach(a.person, true).is_err(), "answered already");
                }
            }
        }
        assert!(asked > 0 && !agreed.is_empty(), "no club asked about anyone");
        let us = world.code(US, PersonId(0));
        // A man whose contract runs out goes where he likes, for nothing.
        let sold: Vec<PersonId> = world.transfers().unwrap().iter().filter(|t| t.from == us && t.fee > 0).map(|t| t.person).collect();
        assert!(sold.iter().all(|p| agreed.contains(p) || listed.contains(p)), "sold without a word");
        assert!(sold.iter().any(|p| listed.contains(p)), "nobody took a player at £1,000");
        assert!(sold.iter().any(|p| agreed.contains(p)), "no agreed sale went through");
        for row in world.dealings().unwrap().approaches.iter().filter(|a| a.reply == Some(Reply::Done)) {
            assert!(sold.contains(&row.person));
        }
        check_deals(&world);
    }

    /// An advance stops at each review while the manager trades, and the assistant's club
    /// trades without him.
    #[test]
    fn the_assistant_trades_and_the_manager_is_stopped_for() {
        let mut world = career(1);
        to_january(&mut world);
        let mut assisted = career(1);
        to_january(&mut assisted);
        let mut stops = 0;
        while world.now() < london(2027, 1, 31) {
            let review = next_review(world.now());
            let next = SimInstant::from_seconds(world.now().seconds() + 1);
            play_until(&mut world, next, Until::NextStop);
            assert!(world.now() <= review || !contract::window_open(review));
            stops += usize::from(world.now() == review);
        }
        assert!(stops >= 4);
        assisted.set_market_assistant(true).unwrap();
        assert!(assisted.market_assistant() && assisted.market_stop().is_none());
        let ours = |world: &World| world.transfers().unwrap().iter().filter(|t| [&t.from, &t.to].contains(&&world.code(US, PersonId(0)))).count();
        let end = london(2027, 8, 10);
        while assisted.now() < end {
            let next = SimInstant::from_seconds(assisted.now().seconds() + 1);
            play_until(&mut assisted, next, Until::FullTime);
        }
        assert!(ours(&assisted) > 0 && ours(&world) == 0);
        assert!(assisted.dealings().unwrap().approaches.is_empty());
        check_deals(&assisted);
    }
}
