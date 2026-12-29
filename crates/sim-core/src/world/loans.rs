//! Loans between the English clubs (market model 3, `planning/m5-market-plan.md`, step T4).
//! After each window Monday's transfers, clubs lend players who are not in their side to
//! clubs where they would play, to the end of the season. A loan is one command on both
//! clubs' books (`finance::lend`) and a dated move there; the way back is the same. While
//! he is away his contract row is the borrower's part of his wage, and his own club pays
//! the rest.

use std::collections::{BTreeMap, BTreeSet};

use chrono::Datelike;
use serde::Serialize;

use super::abroad::ABROAD;
use super::approve::{Ask, Desk, Purchase};
use super::contracts::next_review;
use super::market::{Club, Lot, NOTICED, months, window};
use super::{EventKind, SimInstant, World, WorldError, kickoff};
use crate::contract::{self, Contract};
use crate::finance::command::Command;
use crate::finance::deal::Instalment;
use crate::finance::ledger::Period;
use crate::finance::lend::{Lent, Loan};
use crate::finance::money::Pence;
use crate::market::permits::Permit;
use crate::market::{self, Bid, Choice, Lending, Replied, Reply, SUB_MARKET, Standing, Terms};
use crate::{PersonId, Position, TeamId};

/// The chance a club looks for a loan on a Monday of the window, and on its last (*prior*).
const LOOKS: (f64, f64) = (0.5, 0.8);
/// The same in January from market model 9.
const LOOKS_9: (f64, f64) = (0.2, 0.4);
/// What a player loses in standing by dropping to a smaller club for a season, against
/// moving there for good (*prior*).
const TEMPORARY: f64 = 0.5;
/// A player on loan who has had less than this share of the football by January, over at
/// least so many matches, is called back.
const IDLE: f64 = 0.25;
const IDLE_MATCHES: usize = 8;

/// A loan, past or running.
#[derive(Clone, Debug, Serialize)]
pub struct LoanRow {
    pub person: PersonId,
    pub name: String,
    pub position: Position,
    pub age: f64,
    pub estimate: u8,
    pub parent: String,
    pub borrower: String,
    pub from: String,
    /// The day he is due back, or came back.
    pub back: String,
    pub running: bool,
    /// What the borrower pays of his wage, £ a week.
    pub weekly: u32,
    pub wage: u32,
    /// In £.
    pub fee: u64,
    /// Matches he has played for the borrower, and minutes.
    pub played: (usize, u32),
}

/// A player his club would lend the managed club, and on what terms.
#[derive(Clone, Debug, Serialize)]
pub struct LoanTargetRow {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    pub position: Position,
    pub place: String,
    pub age: f64,
    pub estimate: u8,
    /// The club's own view of him, under the scouting rule.
    pub view: Option<crate::scouting::View>,
    pub starts: bool,
    pub adds: f64,
    pub weekly: u32,
    pub wage: u32,
    pub fee: u64,
}

/// A loan two clubs would agree on.
struct Match {
    person: PersonId,
    host: TeamId,
    joint: f64,
    weekly: u32,
    fee: u64,
}

impl World {
    /// Whether clubs lend one another players in this career.
    pub(super) fn lends(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 3)
    }

    /// The loan `person` is out on at `at`.
    pub(super) fn loan_at(&self, person: PersonId, at: SimInstant) -> Option<&Loan> {
        self.books()?.lent_on(person.0, at.to_london().date())
    }

    /// The loans running at `at`.
    pub(super) fn running(&self, at: SimInstant) -> Vec<Loan> {
        let day = at.to_london().date();
        self.books().into_iter().flat_map(|books| books.lent())
            .filter(|lent| lent.ended.is_none() && lent.loan.from <= day)
            .map(|lent| lent.loan.clone())
            .collect()
    }

    /// The players of `team` who may not face their own club in its match at `at`.
    pub(super) fn barred(&self, state: &crate::MatchdayState, team: TeamId, teams: &[TeamId], at: SimInstant) -> Vec<PersonId> {
        if !self.lends() {
            return Vec::new();
        }
        let day = at.to_london().date();
        let books = self.books().expect("a market has books");
        let borrowed: Vec<(PersonId, TeamId)> = books.lent()
            .filter(|lent| lent.loan.borrower == team.0 as u32 && lent.loan.from <= day && day < lent.ended.unwrap_or(lent.loan.back))
            .map(|lent| (PersonId(lent.loan.person), TeamId(u64::from(lent.loan.parent))))
            .filter(|(person, _)| state.players.get(person).is_some_and(|p| p.team == team))
            .collect();
        if borrowed.is_empty() {
            return Vec::new();
        }
        let against = match teams {
            [home, away] => Some(if *home == team { *away } else { *home }),
            _ => self.calendar.iter().find_map(|event| match event.kind {
                EventKind::Fixture(f) if (f.home == team || f.away == team) && kickoff(event.at) == at => {
                    Some(if f.home == team { f.away } else { f.home })
                }
                _ => None,
            }),
        };
        borrowed.into_iter().filter(|(_, parent)| Some(*parent) == against).map(|(person, _)| person).collect()
    }

    /// Send home everyone whose loan is up: at the turn of the season, before contracts end
    /// and the academies' graduates come in.
    pub(super) fn end_loans(&mut self, at: SimInstant) -> Result<bool, WorldError> {
        if !self.lends() {
            return Ok(false);
        }
        let day = at.to_london().date();
        let over: Vec<Loan> = self.running(at).into_iter().filter(|loan| loan.back <= day).collect();
        for loan in &over {
            self.send_back(at, loan)?;
        }
        Ok(!over.is_empty())
    }

    /// He goes home, on the contract he left.
    fn send_back(&mut self, at: SimInstant, loan: &Loan) -> Result<(), WorldError> {
        self.post(Command::HandBack { person: loan.person, date: at.to_london().date() })?;
        let (person, parent) = (PersonId(loan.person), TeamId(u64::from(loan.parent)));
        let state = self.matchday.as_mut().expect("a career with contracts");
        state.move_player(person, parent, at)?;
        let own = *state.contracts.iter().filter(|c| c.person == person && c.team == parent).max_by_key(|c| c.signed)
            .expect("he was lent under contract");
        state.contracts.push(Contract { signed: at, ..own });
        Ok(())
    }

    /// January's recalls: a club calls back a player who hardly plays, on the month's first
    /// review; the manager calls back whom he likes. Returns how many came home.
    pub(super) fn recall_loans(&mut self, at: SimInstant, history: &crate::condition::History) -> Result<usize, WorldError> {
        let day = at.to_london().date();
        if !self.lends() || day.month() != 1 || !contract::window_open(at) {
            return Ok(0);
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let manager = state.managed_at(at).filter(|_| !state.market.assistant_at(at));
        let called: BTreeSet<PersonId> = state.market.recalls.iter()
            .filter(|(made, _)| next_review(*made) == at && state.managed_at(*made) == manager)
            .map(|&(_, person)| person)
            .collect();
        let back: Vec<Loan> = self.running(at).into_iter()
            .filter(|loan| {
                if self.recall_block(TeamId(u64::from(loan.parent)), at).is_some() {
                    return false;
                }
                if Some(TeamId(u64::from(loan.parent))) == manager {
                    return called.contains(&PersonId(loan.person));
                }
                day.day() <= 7 && self.idle(loan, history)
            })
            .collect();
        for loan in &back {
            self.send_back(at, loan)?;
        }
        Ok(back.len())
    }

    /// Whether a player on loan has hardly played. A club off the screen says nothing.
    fn idle(&self, loan: &Loan, history: &crate::condition::History) -> bool {
        let from = crate::calendar::instant(loan.from.and_hms_opt(0, 0, 0).expect("midnight"));
        let matches = history.league_matches_since(TeamId(u64::from(loan.borrower)), from);
        let minutes: f64 = history.appearances(PersonId(loan.person)).iter()
            .filter(|(kickoff, _)| *kickoff >= from).map(|&(_, minutes)| f64::from(minutes)).sum();
        matches >= IDLE_MATCHES && minutes < IDLE * 90.0 * matches as f64
    }

    /// One Monday's loans: the manager's requests first, then at most one player in and one
    /// out a club, the loans with most in them first. Players the manager offers round come
    /// on top of that. Returns how many went.
    pub(super) fn place_loans(&mut self, at: SimInstant, history: &crate::condition::History, desk: &mut Option<Desk>)
        -> Result<usize, WorldError> {
        if !self.lends() || !contract::window_open(at) {
            return Ok(0);
        }
        let Some(desk) = desk.as_mut() else { return Ok(0) };
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let managed = state.managed_at(at);
        let asked: Vec<Bid> = state.market.bids.iter()
            .filter(|bid| bid.loan && self.next_market_day(bid.at) == at && managed.is_some() && state.managed_at(bid.at) == managed)
            .copied().collect();
        let manager = managed.filter(|_| !state.market.assistant_at(at));
        let listed: BTreeSet<PersonId> = state.players.values()
            .filter(|p| Some(p.team) == manager && state.market.for_loan(p.id, at, false))
            .map(|p| p.id).collect();
        let (clubs, lots) = self.market_day(at, history)?;
        let looks = if self.quiet_january() && at.to_london().date().month0() == 0 { LOOKS_9 } else { LOOKS };
        let chance = if market::last_review(at) && !super::clauses::is_round(at) { looks.1 } else { looks.0 };
        let chance = if self.counts_seniors() { chance * self.country().borrows } else { chance };
        let window = window(at);
        let lens = self.lens(at);
        let (mut took, mut lent, mut gone) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for bid in asked {
            let team = managed.expect("his bids stand");
            let reply = self.answer_loan(at, team, &bid, lots.get(&bid.person).filter(|_| !gone.contains(&bid.person)), &clubs, desk)?;
            if reply == Reply::Done {
                lent.insert(lots[&bid.person].seller);
                gone.insert(bid.person);
            }
            self.matchday.as_mut().expect("checked").market.replies.push(Replied { at, person: bid.person, reply });
        }
        let near = self.neighbourhood(at);
        let mut matches = Vec::new();
        for (&person, lot) in lots.iter().filter(|(person, _)| !gone.contains(person)) {
            // The manager's players go out only when he says so.
            if Some(lot.seller) == manager && !listed.contains(&person) || !self.lendable(at, person, lot) {
                continue;
            }
            for (&host, club) in &clubs {
                let looks = || self.rng.stream(SUB_MARKET, host.0, at.seconds() as u64, market::LOOKS).unit(0) < chance;
                let pair = (window << 32) | host.0;
                let seen = || listed.contains(&person)
                    || self.rng.stream(SUB_MARKET, person.0, pair, market::LOAN_NOTICE).unit(0)
                        < NOTICED * Self::heard_of(&near, lot.seller, host, true);
                if Some(host) == manager || club.banned.is_some() || club.barred || club.crowded || !looks() || !seen() {
                    continue;
                }
                let level = self.seen(at, lens.as_ref(), lot, &self.matchday.as_ref().expect("checked").players[&person], host);
                if let Ok(Some((terms, _, _))) = self.loan_terms(at, person, lot, host, club, level) {
                    matches.push(Match { person, host, joint: terms.joint, weekly: terms.weekly, fee: terms.fee });
                }
            }
        }
        matches.sort_by(|a, b| b.joint.total_cmp(&a.joint).then(a.person.cmp(&b.person)).then(a.host.cmp(&b.host)));
        for m in matches {
            let lot = &lots[&m.person];
            // One the manager offers round does not wait behind the club's own search.
            let offered = listed.contains(&m.person);
            if gone.contains(&m.person) || !offered && (took.contains(&m.host) || lent.contains(&lot.seller)) || self.loan_limit(at, m.person, lot.seller, m.host).is_some() {
                continue;
            }
            let purchase = borrowing(at, m.host, m.person, m.weekly, m.fee);
            // The board says no quietly: there will be another loan next week.
            let Ok(source) = desk.afford(self, &purchase)? else { continue };
            desk.bought(self, &purchase, source)?;
            self.lend_out(at, m.person, lot, &purchase)?;
            took.insert(m.host);
            lent.insert(lot.seller);
            gone.insert(m.person);
        }
        Ok(gone.len())
    }

    /// Whether his club would think of lending him: he is not in its side, his contract
    /// outlasts the loan by a year, and he has not been out already this season.
    fn lendable(&self, at: SimInstant, person: PersonId, lot: &Lot) -> bool {
        let season = contract::expiry(at, 1).to_london().date();
        lot.seller != ABROAD
            && lot.here != Standing::Starts
            && lot.contract.expires >= contract::expiry(at, 2)
            && self.books().expect("a market has books").loans_of(person.0).iter().all(|lent| lent.loan.back != season)
    }

    /// What a club borrowing `person` would pay his own, if there is anything in it for all
    /// three: his part of the wage and a fee, where he would stand, and the points he adds
    /// a season. `Ok(None)` if the clubs have nothing to agree, `Err` if he would not go.
    #[allow(clippy::type_complexity)]
    fn loan_terms(&self, at: SimInstant, person: PersonId, lot: &Lot, host: TeamId, club: &Club, level: f64)
        -> Result<Option<(Terms, Standing, f64)>, ()> {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let player = &state.players[&person];
        let man = self.man(player, at);
        if host == lot.seller || !club.room.takes(&lot.papers) || player.position == Position::Goalkeeper && club.keepers >= 3 {
            return Ok(None);
        }
        let (gain, there) = club.side.with(&man, level);
        if there == Standing::Spare {
            return Ok(None);
        }
        let back = contract::expiry(at, 1);
        let year = months(at, back) / 12.0;
        // The football stops at the end of May.
        let season = ((months(at, back) - 1.0) / 10.0).clamp(0.0, 1.0);
        let growth = if self.development().is_some() {
            market::lent_growth(lot.age) * (there.share() - lot.here.share()) * season
        } else {
            0.0
        };
        let keeper = player.position == Position::Goalkeeper;
        let left = months(at, lot.contract.expires) - 12.0 * year;
        let worth = |level: f64| market::DISCOUNT * market::RESALE * self.price() * market::fee(level, lot.age + year, keeper, left);
        let lending = Lending {
            host: club.per_point * market::POINTS * gain * season,
            parent: worth(lot.level + growth) - worth(lot.level) - lot.loss * season,
            wage: self.yearly(lot.seller, lot.contract.weekly, at) * year,
            usual: lot.usual,
        };
        let Some(terms) = market::lend(&lending, lot.contract.weekly) else { return Ok(None) };
        let standings = self.standings(at).expect("contracts model 5");
        let pair = (window(at) << 32) | host.0;
        // His wage stays what it is, so the football has to be worth the move.
        let demand = market::demand(&Choice {
            age: lot.age,
            ambition: lot.ambition,
            here: lot.here,
            there,
            level: TEMPORARY * (standings.level(host) - lot.home) / 3.0,
            europe: TEMPORARY * self.european_draw(at, lot.seller, host),
            years: 0.0,
            mood: crate::hidden::normal(self.rng.stream(SUB_MARKET, person.0, pair, market::MOOD), 0),
        });
        if demand > 1.0 { Err(()) } else { Ok(Some((terms, there, market::POINTS * gain))) }
    }

    /// Whether a loan of `person` from `at` is outside his country's limits: his club, or
    /// the country's clubs, trained him and he is in the season he turns 21 in or younger.
    fn uncounted(&self, person: PersonId, at: SimInstant) -> bool {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let Some(player) = state.players.get(&person) else { return false };
        let season = f64::from(super::season_of(at));
        let turned = self.age_at(player, at) - 21.0;
        // The season he turned 21 in is not over.
        let birthday = SimInstant::from_seconds(at.seconds() - (turned * 365.25 * 86_400.0) as i64);
        f64::from(super::season_of(birthday)) >= season && self.homegrown(player, at)
    }

    /// Why `host` may not take `person` on loan from `parent`: its league's limits on
    /// players in at once, from one club and in a season, and its country's on players out.
    pub(super) fn loan_limit(&self, at: SimInstant, person: PersonId, parent: TeamId, host: TeamId) -> Option<String> {
        let country = self.country();
        let division = |team: TeamId| self.divisions_by_season().get(&super::season_of(at)).and_then(|d| d.get(&team)).copied().unwrap_or(4);
        let limits = country.loans(division(host), super::season_of(at));
        if limits.trained_free && self.uncounted(person, at) {
            return None;
        }
        let counts = |l: &&Lent| {
            let from = crate::calendar::instant(l.loan.from.and_hms_opt(12, 0, 0).expect("noon"));
            !limits.trained_free || !self.uncounted(PersonId(l.loan.person), from)
        };
        let books = self.books().expect("a market has books");
        let season = contract::expiry(at, 1).to_london().date();
        let ours: Vec<&Lent> = books.lent().filter(|l| l.loan.borrower == host.0 as u32 && l.loan.back == season).filter(counts).collect();
        let now: Vec<&&Lent> = ours.iter().filter(|l| l.ended.is_none()).collect();
        let same = now.iter().filter(|l| l.loan.parent == parent.0 as u32).count();
        let out = || books.lent().filter(|l| l.loan.parent == parent.0 as u32 && l.ended.is_none()).filter(counts).count();
        if now.len() >= limits.at_once {
            Some(format!("{} players on loan at once is the limit", limits.at_once))
        } else if same >= limits.from_one {
            Some(format!("{} on loan from one club is the limit", limits.from_one))
        } else if ours.len() >= limits.season {
            Some(format!("{} loans in a season is the limit", limits.season))
        } else if limits.out < usize::MAX && out() >= limits.out {
            Some(format!("his club may have {} players out on loan", limits.out))
        } else {
            None
        }
    }

    /// The player's club, then he, then the manager's board answer his request.
    fn answer_loan(&mut self, at: SimInstant, team: TeamId, bid: &Bid, lot: Option<&Lot>, clubs: &BTreeMap<TeamId, Club>, desk: &mut Desk)
        -> Result<Reply, WorldError> {
        let Some(lot) = lot.filter(|lot| self.lendable(at, bid.person, lot)) else { return Ok(Reply::NotForSale) };
        let club = &clubs[&team];
        if let Some(case) = club.banned {
            return Ok(Reply::Blocked { case });
        }
        if let Permit::No(points) | Permit::Place(points) = lot.papers.permit && !lot.papers.permit.allows(club.room.places) {
            return Ok(Reply::Permit { points });
        }
        if self.loan_limit(at, bid.person, lot.seller, team).is_some() {
            return Ok(Reply::NotForSale);
        }
        // The manager asks for the player he takes him for.
        let state = self.matchday.as_ref().expect("a career with contracts");
        let level = self.eyes(team, at).map_or(lot.level, |eyes| self.through(&eyes, &state.players[&bid.person]).1.mean);
        let terms = match self.loan_terms(at, bid.person, lot, team, club, level.clamp(1.0, 20.0)) {
            Err(()) => return Ok(Reply::Unwilling),
            Ok(None) => return Ok(Reply::NotForSale),
            Ok(Some((terms, _, _))) => terms,
        };
        // It weighs the two together, over the length of the loan.
        let year = months(at, contract::expiry(at, 1)) / 12.0;
        let paid = |weekly: u32, fee: u64| self.yearly(team, weekly, at) * year + fee as f64;
        // What it told him before stands for the window.
        let replies = &self.matchday.as_ref().expect("a career with contracts").market.replies;
        let told = replies.iter().any(|r| {
            r.person == bid.person && window(r.at) == window(at)
                && matches!(r.reply, Reply::Lend { weekly, fee } if bid.weekly >= weekly && bid.fee >= fee)
        });
        if !told && paid(bid.weekly, bid.fee) + 1.0 < paid(terms.weekly, terms.fee) {
            return Ok(Reply::Lend { weekly: terms.weekly, fee: terms.fee });
        }
        let purchase = borrowing(at, team, bid.person, bid.weekly.min(lot.contract.weekly), bid.fee);
        match desk.afford(self, &purchase)? {
            Err(because) => Ok(Reply::Board { because }),
            Ok(source) => {
                desk.bought(self, &purchase, source)?;
                self.lend_out(at, bid.person, lot, &purchase)?;
                Ok(Reply::Done)
            }
        }
    }

    /// Put a loan on both clubs' books, then move him. His row there is the borrower's part
    /// of his wage.
    fn lend_out(&mut self, at: SimInstant, person: PersonId, lot: &Lot, purchase: &Purchase) -> Result<(), WorldError> {
        let day = at.to_london().date();
        let ask = &purchase.ask;
        let pounds = |weekly: u32| Pence::new(i64::from(weekly) * 100);
        self.post(Command::Lend {
            loan: Box::new(Loan {
                key: format!("loan/{}/{day}", person.0),
                parent: lot.seller.0 as u32,
                borrower: ask.team.0 as u32,
                person: person.0,
                from: day,
                back: ask.until.to_london().date(),
                weekly: pounds(ask.weekly),
                wage: pounds(lot.contract.weekly),
                fee: purchase.instalments.first().copied(),
            }),
        })?;
        let state = self.matchday.as_mut().expect("a career with contracts");
        state.move_player(person, ask.team, at)?;
        state.contracts.push(Contract { person, team: ask.team, signed: at, expires: ask.until, weekly: ask.weekly });
        Ok(())
    }

    /// Every loan so far, oldest first.
    pub fn loans(&self) -> Result<Vec<LoanRow>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(books) = self.books() else { return Ok(Vec::new()) };
        let code = |club: u32| state.clubs.get(&TeamId(u64::from(club))).map_or_else(String::new, |c| c.code.clone());
        let pounds = |pence: Pence| (pence.pence() / 100) as u32;
        let (history, eyes) = (self.history(), self.onlooker());
        let mut rows: Vec<LoanRow> = books.lent().map(|lent| {
            let loan = &lent.loan;
            let person = PersonId(loan.person);
            let player = &state.players[&person];
            let midnight = |day: chrono::NaiveDate| crate::calendar::instant(day.and_hms_opt(0, 0, 0).expect("midnight"));
            let (from, until) = (midnight(loan.from), midnight(lent.ended.unwrap_or(loan.back)));
            let minutes: Vec<u32> = history.appearances(person).iter()
                .filter(|(at, minutes)| *at >= from && *at < until && *minutes > 0).map(|&(_, minutes)| u32::from(minutes)).collect();
            LoanRow {
                person,
                name: player.name.clone(),
                position: player.position,
                age: self.age_at(player, from),
                estimate: self.shown(eyes.as_ref(), player, self.estimate_at(player, from)),
                parent: code(loan.parent),
                borrower: code(loan.borrower),
                from: loan.from.to_string(),
                back: lent.ended.unwrap_or(loan.back).to_string(),
                running: lent.ended.is_none(),
                weekly: pounds(loan.weekly),
                wage: pounds(loan.wage),
                fee: loan.fee.map_or(0, |fee| fee.amount.pence() as u64 / 100),
                played: (minutes.len(), minutes.iter().sum()),
            }
        }).collect();
        rows.sort_by(|a, b| a.from.cmp(&b.from).then(a.person.cmp(&b.person)));
        Ok(rows)
    }

    /// Players other clubs would lend the managed club at the next review and who would
    /// come, those who add most first.
    pub fn loan_targets(&self) -> Result<Vec<LoanTargetRow>, WorldError> {
        let team = self.managed_now()?;
        let at = self.next_market_day(self.now);
        if !self.lends() || !contract::window_open(at) {
            return Ok(Vec::new());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let (clubs, lots) = self.market_day(at, &self.history())?;
        let Some(club) = clubs.get(&team) else { return Ok(Vec::new()) };
        let eyes = self.eyes(team, at);
        let mut rows: Vec<LoanTargetRow> = lots.iter()
            .filter(|(person, lot)| lot.seller != team && self.lendable(at, **person, lot) && self.loan_limit(at, **person, lot.seller, team).is_none())
            .filter_map(|(&person, lot)| {
                let player = &state.players[&person];
                let view = eyes.as_ref().map(|eyes| self.through(eyes, player).1);
                let level = view.map_or(lot.level, |v| v.mean.clamp(1.0, 20.0));
                let (terms, there, adds) = self.loan_terms(at, person, lot, team, club, level).ok()??;
                Some(LoanTargetRow {
                    person,
                    name: player.name.clone(),
                    club: state.clubs[&lot.seller].code.clone(),
                    position: player.position,
                    place: crate::positions::profile(&self.rng, player).primary.code().to_string(),
                    age: lot.age,
                    estimate: level.round() as u8,
                    view,
                    starts: there == Standing::Starts,
                    adds,
                    weekly: terms.weekly,
                    wage: lot.contract.weekly,
                    fee: terms.fee,
                })
            })
            .collect();
        rows.sort_by(|a, b| b.adds.total_cmp(&a.adds).then(a.person.cmp(&b.person)));
        Ok(rows)
    }
}

/// A loan as the borrower's board sees it: a wage to the season's end and a fee due on the
/// 1st of the next month.
pub(super) fn borrowing(at: SimInstant, team: TeamId, person: PersonId, weekly: u32, fee: u64) -> Purchase {
    let first = Period::of(at.to_london().date()).next().first_day();
    Purchase {
        ask: Ask { team, person, was: 0, weekly, until: contract::expiry(at, 1) },
        instalments: (fee > 0).then(|| Instalment { date: first, amount: super::dealings::pounds(fee) }).into_iter().collect(),
        agent: Pence::ZERO,
        agent_due: None,
        starts: None,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::finance::CashIndex;
    use super::super::market::tests::{career, career_at, check_deals, london, play_until};
    use super::*;
    use crate::Until;

    /// Everything a career's loans promise: made in a window for a player not his club's to
    /// spare for less than a year, inside the borrower's limits, one in and one out a day
    /// except at the managed club, home by July, never on the pitch against his own club,
    /// and paid for once between the two.
    pub(in crate::world) fn check_loans(world: &World) -> usize {
        let (state, books) = (world.matchday().unwrap(), world.books().unwrap());
        let midnight = |day: chrono::NaiveDate| crate::calendar::instant(day.and_hms_opt(12, 0, 0).unwrap());
        let mut days = BTreeSet::new();
        let us = state.managed;
        for lent in books.lent() {
            let loan = &lent.loan;
            let (person, parent, host) = (PersonId(loan.person), TeamId(u64::from(loan.parent)), TeamId(u64::from(loan.borrower)));
            let (from, day) = (midnight(loan.from), loan.from);
            assert!(contract::window_open(from) && loan.back.month() == 7 && loan.back.day() == 1);
            // Deadline day has rounds of its own.
            assert!(day.day() == 31 || [parent, host].contains(&us) || days.insert((day, parent, true)) && days.insert((day, host, false)));
            assert_eq!((state.team_at(person, from), world.contract_at(person, from).unwrap().team), (host, host));
            let same: Vec<_> = books.lent().filter(|l| l.loan.borrower == loan.borrower && l.loan.from <= day && day < l.ended.unwrap_or(l.loan.back)).collect();
            let limits = world.country().loans(2, crate::world::season_of(from));
            let counted = same.iter().filter(|l| !limits.trained_free || !world.uncounted(PersonId(l.loan.person), midnight(l.loan.from)));
            assert!(counted.count() <= limits.at_once);
            match lent.ended {
                None => assert_eq!(state.players[&person].team, host),
                Some(ended) => {
                    assert!(ended <= loan.back);
                    let home = midnight(ended);
                    // One who has said he is stopping comes home to stop.
                    if ended == loan.back && world.retired(person, home) {
                        assert_eq!(state.team_at(person, home), TeamId::NONE);
                        continue;
                    }
                    assert_eq!(state.team_at(person, home), parent);
                    let (before, after) = (world.contract_at(person, midnight(day.pred_opt().unwrap())), world.contract_at(person, home).unwrap());
                    // The deal he left, unless he was signed that week.
                    assert!(before.is_none_or(|b| b.expires == after.expires) && after.team == parent);
                    assert!(after.weekly * 100 == loan.wage.pence() as u32 || ended == loan.back, "a clause may move his wage at the turn");
                }
            }
            for event in &world.calendar {
                let EventKind::Fixture(f) = event.kind else { continue };
                let on = event.at.to_london().date();
                if (f.home, f.away) != (host, parent) && (f.home, f.away) != (parent, host) || on < day || on >= lent.ended.unwrap_or(loan.back) {
                    continue;
                }
                let faced = state.played.get(&event.id).is_some_and(|p| p.appearances.iter().any(|a| a.person == person));
                assert!(!faced, "{} played against his own club", state.players[&person].name);
            }
        }
        // What the clubs pay between them is every player's whole wage.
        let noon = midnight(world.today());
        let paid: u64 = CashIndex::new(world).current_contracts(world, noon).values().flatten().map(|w| u64::from(w.weekly)).sum();
        let due: u64 = state.players.values().filter_map(|p| {
            let row = world.contract_at(p.id, noon)?;
            Some(world.loan_at(p.id, noon).map_or(u64::from(row.weekly), |loan| loan.wage.pence() as u64 / 100))
        }).sum();
        assert_eq!(paid, due);
        books.lent().count()
    }

    /// A January of loans is the same stepped and skipped, and July sends everyone home.
    #[test]
    fn a_january_lends_and_july_brings_everyone_home() {
        let mut world = career(1);
        play_until(&mut world, london(2027, 2, 3), Until::NextStop);
        let lent = check_loans(&world);
        assert!(lent > 10, "only {lent} loans");
        check_deals(&world);
        world.check().unwrap();
        let end = contract::expiry(world.now(), 1);
        play_until(&mut world, end, Until::NextStop);
        let mut skipped = career(1);
        play_until(&mut skipped, end, Until::SeasonEnd);
        assert_eq!(world.now(), end);
        assert_eq!(world.books().unwrap().lent().filter(|l| l.ended.is_none()).count(), 0);
        assert_eq!(check_loans(&world), lent);
        let loans = |world: &World| world.books().unwrap().lent().map(|l| (l.loan.clone(), l.ended)).collect::<Vec<_>>();
        assert_eq!(loans(&world), loans(&skipped));
        let played = world.loans().unwrap().iter().filter(|l| l.played.0 >= 3).count();
        assert!(played * 4 > lent, "only {played} of {lent} played");
        world.check().unwrap();
    }

    /// The manager borrows at his club's price, lends whom he lists, and calls him back.
    #[test]
    fn the_manager_borrows_lends_and_recalls() {
        // A promoted club: nobody's reserves would get into the strongest squad's side.
        const US: TeamId = TeamId(112);
        let mut world = career_at(1, US);
        let day = london(2027, 1, 2);
        play_until(&mut world, day, Until::Instant(day));
        let week = |world: &mut World| {
            let review = next_review(world.now());
            play_until(world, review, Until::Instant(review));
        };
        // Enough that somebody comes: a club may say no, and a player may go elsewhere.
        const ASKED: usize = 10;
        let targets = world.loan_targets().unwrap();
        assert!(targets.len() > 3, "{targets:?}");
        assert!(targets.windows(2).all(|w| w[0].adds >= w[1].adds));
        for t in targets.iter().take(ASKED) {
            assert!(world.borrow_player(t.person, t.wage + 1, 0).is_err());
            world.borrow_player(t.person, 100, 0).unwrap();
            assert!(world.borrow_player(t.person, t.weekly, t.fee).is_err(), "one request at a time");
        }
        // Someone of ours who might go: a listed player who is not in the side.
        let ours: Vec<PersonId> = world.matchday().unwrap().players.values().filter(|p| p.team == US).map(|p| p.id).collect();
        for &person in &ours {
            world.list_for_loan(person, true).unwrap();
        }
        assert_eq!(world.dealings().unwrap().for_loan.len(), ours.len());
        week(&mut world);
        let mut wanted = Vec::new();
        for t in targets.iter().take(ASKED) {
            match world.dealings().unwrap().bids.iter().find(|b| b.person == t.person).unwrap().reply.unwrap() {
                Reply::Lend { weekly, fee } => wanted.push((t.person, weekly, fee)),
                reply => assert!(matches!(reply, Reply::NotForSale | Reply::Unwilling), "{reply:?}"),
            }
        }
        assert!(!wanted.is_empty());
        for &(person, weekly, fee) in &wanted {
            let _ = world.borrow_player(person, weekly, fee);
        }
        week(&mut world);
        let here = wanted.iter().filter(|w| world.loan_at(w.0, world.now()).is_some_and(|l| l.borrower == US.0 as u32)).count();
        assert!(here > 0, "nobody came");
        let borrowed = wanted.iter().map(|w| w.0).find(|&p| world.loan_at(p, world.now()).is_some_and(|l| l.borrower == US.0 as u32)).unwrap();
        assert!(world.offer(borrowed, contract::OfferKind::Renew, 50_000, 3).unwrap_err().to_string().contains("on loan"));
        assert!(world.list_player(borrowed, Some(1_000_000)).is_err() && world.bid(borrowed, 1_000_000, 10_000, 2).is_err());
        let away = ours.iter().copied().find(|&p| world.loan_at(p, world.now()).is_some()).expect("nobody took a listed player");
        // A ban lets a loan run out but not end early.
        let plain = std::mem::replace(&mut world.rules, crate::RuleSet::new(Vec::new()).unwrap());
        let mut rows = plain.rows().to_vec();
        let mut add = |payload, at| rows.push(crate::RuleRow {
            id: crate::RuleId(rows.last().unwrap().id.0 + 1), competition: None, effective_from: at, effective_to: None, public_at: at, payload,
        });
        let before = |hours: i64| SimInstant::from_seconds(world.now().seconds() - 3_600 * hours);
        let ban = crate::Decision::RegistrationBan { days: 3, renewals: false };
        for (decision, hours) in [(crate::Decision::Upheld, 2), (ban, 1)] {
            add(crate::RulePayload::CaseDecision { id: 1, team: US, decision }, before(hours));
        }
        let banned = |model: Option<u8>| {
            let mut rows = rows.clone();
            if let Some(model) = model {
                rows.push(crate::RuleRow { id: crate::RuleId(rows.last().unwrap().id.0 + 1), payload: crate::RulePayload::Cases { model }, ..rows[0] });
            }
            crate::RuleSet::new(rows).unwrap()
        };
        world.rules = banned(Some(2));
        assert!(world.recall(away).unwrap_err().to_string().contains("case 1"));
        assert!(world.recall_block(US, SimInstant::from_seconds(world.now().seconds() + 3 * 86_400)).is_none(), "it lasts three days");
        world.rules = banned(None);
        assert!(world.recall_block(US, world.now()).is_none(), "nor did model 1's bans stop him");
        world.rules = plain;
        world.recall(away).unwrap();
        week(&mut world);
        assert_eq!(world.matchday().unwrap().players[&away].team, US);
        assert!(world.recall(away).is_err());
        check_loans(&world);
        check_deals(&world);
        play_until(&mut world, london(2027, 2, 9), Until::Instant(london(2027, 2, 9)));
        assert!(world.borrow_player(targets[0].person, 1_000, 0).unwrap_err().to_string().contains("window"));
        world.check().unwrap();
    }
}
