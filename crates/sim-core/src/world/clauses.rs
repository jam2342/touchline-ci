//! The parts of a deal round its price (market model 4, `planning/m5-market-plan.md`, step
//! T5): agents and their fees, release clauses, sell-ons, medicals, deals another club
//! steals, the rounds of deadline day, and why nobody is bidding for a player.

use std::collections::BTreeMap;

use crate::fmath::Exact as _;
use serde::Serialize;

use super::contracts::next_review;
use super::market::{Lot, Offered, window};
use super::abroad::ABROAD;
use super::{SimInstant, World, WorldError};
use crate::condition::History;
use crate::contract::{self, Contract};
use crate::finance::money::Pence;
use crate::market::agents::{self, Agent, Medical};
use crate::market::{self, Reply, SUB_MARKET};
use crate::{PersonId, Position, TeamId};

/// The rounds of a window's last day, in London. Every club's books read the contracts
/// signed by noon.
const ROUNDS: [u32; 3] = [8, 10, 12];

/// The next round of a deadline day after `t`.
fn next_round(t: SimInstant) -> SimInstant {
    use chrono::Datelike;
    let year = t.to_london().date().year();
    [(year, 1), (year, 8), (year + 1, 1)]
        .into_iter()
        .flat_map(|(year, month)| {
            let last = chrono::NaiveDate::from_ymd_opt(year, month, 31).expect("a date");
            ROUNDS.map(|hour| crate::calendar::instant(last.and_hms_opt(hour, 0, 0).expect("a time")))
        })
        .find(|&round| round > t)
        .expect("January comes round")
}

/// Whether `t` is one of them.
pub(super) fn is_round(t: SimInstant) -> bool {
    next_round(SimInstant::from_seconds(t.seconds() - 1)) == t
}

/// How the other clubs see one of the managed club's players, at the next market day.
#[derive(Clone, Debug, Default, Serialize)]
pub struct InterestRow {
    pub name: String,
    pub at: Option<SimInstant>,
    /// Why he cannot be sold then, if he cannot.
    pub barred: Option<String>,
    /// The least that takes him: his listed price, his club's own, or his release clause.
    pub asks: u64,
    pub usual: u64,
    pub release: Option<u64>,
    /// Clubs with no room, that may not register players, or with the keepers they need.
    pub full: usize,
    /// Clubs he would not improve enough to be worth a wage.
    pub no_need: usize,
    /// Clubs whose pay scale does not stretch to what he would want.
    pub wages: usize,
    /// Clubs that could not register him: no place on their list, or no work permit.
    pub papers: usize,
    /// Clubs that would pay something, but less than `asks`; and the most any of them would.
    pub short: usize,
    pub best: u64,
    /// The clubs that would meet it.
    pub keen: Vec<String>,
}

/// Why a club would not bid for a player.
pub(super) enum Pass {
    Keepers,
    Wages,
    /// Its squad list is full, or he would not get a work permit there.
    Papers,
    /// The most he is worth to it, in £.
    Value(f64),
}

impl World {
    /// Whether deals here have agents, clauses and medicals.
    pub(super) fn has_agents(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 4)
    }

    /// The next moment clubs do business after `t`: a Monday review or, from model 4, a
    /// round of deadline day.
    pub fn next_market_day(&self, t: SimInstant) -> SimInstant {
        let monday = next_review(t);
        if self.has_agents() { monday.min(next_round(t)) } else { monday }
    }

    /// The rounds of deadline days in `(after, until]`.
    pub(super) fn rounds(&self, after: SimInstant, until: SimInstant) -> Vec<SimInstant> {
        if !self.has_agents() {
            return Vec::new();
        }
        std::iter::successors(Some(next_round(after)), |&t| Some(next_round(t))).take_while(|&t| t <= until).collect()
    }

    pub(super) fn agent(&self, person: PersonId) -> Agent {
        agents::agent(&self.rng, person)
    }

    pub(super) fn agent_name(&self, agent: &Agent) -> String {
        crate::names::NameGenerator::new(&self.rng, self.home()).name(AGENT_NAMES + agent.number)
    }

    /// What signing him on `weekly` from `at` to `until` costs in agents' fees, in £: under
    /// model 4 a share of the whole contract, before it a share of the fee.
    pub(super) fn agent_fee(&self, at: SimInstant, person: PersonId, weekly: u32, until: SimInstant, fee: Pence) -> Pence {
        if !self.has_agents() {
            return Pence::new((fee.pence() as f64 * market::AGENT) as i64 / 100 * 100);
        }
        let pay = f64::from(weekly) * (until.seconds() - at.seconds()) as f64 / (7.0 * 86_400.0);
        let cap = self.home().and_then(|home| market::country::of(home.nation)?.agent_cap()).unwrap_or(f64::INFINITY);
        Pence::new((self.agent(person).rate().min(cap) * pay) as i64 * 100)
    }

    /// The fee that lets a player leave whatever his club says, in £, if his contract has
    /// one: drawn when the deal was agreed, about what he usually went for then.
    pub(super) fn release_clause(&self, contract: &Contract) -> Option<f64> {
        let state = self.matchday.as_ref().filter(|_| self.has_agents())?;
        // A loan or its end writes his terms down again: the clause is the deal's.
        let signed = state.contracts.iter()
            .filter(|c| (c.person, c.team, c.expires) == (contract.person, contract.team, contract.expires))
            .map(|c| c.signed).min().unwrap_or(contract.signed);
        self.release_for(contract.person, signed, contract.expires)
    }

    /// When each deal was signed, by its player, club and end, as `release_clause` reads it.
    pub(super) fn first_signed(&self) -> BTreeMap<(PersonId, TeamId, SimInstant), SimInstant> {
        let mut first = BTreeMap::new();
        for c in self.matchday.iter().flat_map(|state| &state.contracts) {
            let signed = first.entry((c.person, c.team, c.expires)).or_insert(c.signed);
            *signed = c.signed.min(*signed);
        }
        first
    }

    /// The clause a deal signed at `signed` until `expires` would have.
    pub(super) fn release_for(&self, person: PersonId, signed: SimInstant, expires: SimInstant) -> Option<f64> {
        let state = self.matchday.as_ref()?;
        let draw = self.rng.stream(SUB_MARKET, person.0, signed.seconds() as u64, agents::RELEASE);
        let allowed = self.home().and_then(|home| market::country::of(home.nation)).is_none_or(|country| country.allows_release());
        if !self.has_agents() || !allowed || draw.unit(0) >= self.agent(person).wants_release() {
            return None;
        }
        let player = state.players.get(&person)?;
        let months = super::market::months(signed, expires);
        let usual = self.price() * market::fee(f64::from(self.estimate_at(player, signed)), self.age_at(player, signed),
            player.position == Position::Goalkeeper, months);
        let normal = crate::hidden::normal(draw, 1);
        Some(market::quoted(usual * agents::release(normal)).pence() as f64 / 100.0)
    }

    /// What a seller asks to keep of the next profit, in basis points.
    pub(super) fn sell_on(&self, at: SimInstant, person: PersonId, lot: &Lot, buyer: TeamId) -> u32 {
        if !self.has_agents() || [lot.seller, buyer].contains(&ABROAD) || lot.age >= agents::SELL_ON_AGE {
            return 0;
        }
        let standings = self.standings(at).expect("contracts model 5");
        let draw = self.rng.stream(SUB_MARKET, person.0, window(at), agents::SELL_ON);
        if standings.level(buyer) <= lot.home || draw.unit(0) >= agents::SELL_ON_CHANCE { 0 } else { agents::sell_on(draw.unit(1)) }
    }

    /// What `buyer`'s doctors make of a player before he signs.
    pub(super) fn examine(&self, at: SimInstant, person: PersonId, age: f64, buyer: TeamId, history: &History) -> Medical {
        if !self.has_agents() || buyer == ABROAD {
            return Medical::Clear;
        }
        let risk = history.medical_risk(person, at, &self.rng)
            .unwrap_or_else(|| crate::hidden::susceptibility(self.seed, person) * (0.02 * (age - 26.0).max(0.0)).exact_exp());
        let pair = (window(at) << 32) | buyer.0;
        agents::medical(risk, crate::hidden::normal(self.rng.stream(SUB_MARKET, person.0, pair, agents::MEDICAL), 0))
    }

    /// The bid that steals an agreed deal: word got out, another club would match the fee,
    /// and it suits him better by more than his agent's word is worth.
    pub(super) fn thief<'a>(&self, at: SimInstant, person: PersonId, keen: f64, price: f64, others: impl Iterator<Item = &'a Offered>)
        -> Option<&'a Offered> {
        if !self.has_agents() {
            return None;
        }
        let agent = self.agent(person);
        let rival = others.filter(|o| o.person == person && o.ceiling >= price)
            .max_by(|a, b| a.keen.total_cmp(&b.keen).then(b.buyer.cmp(&a.buyer)))?;
        let out = self.rng.stream(SUB_MARKET, person.0, at.seconds() as u64, agents::LEAK).unit(0) < agent.leaks();
        (out && rival.keen - keen >= agent.word()).then_some(rival)
    }

    /// What the manager was told of `person`'s medical at his own club this window: he may
    /// sign him all the same.
    pub(super) fn warned(&self, person: PersonId, at: SimInstant) -> Option<u64> {
        let state = self.matchday.as_ref()?;
        state.market.replies.iter().rev()
            .filter(|r| r.person == person && window(r.at) == window(at) && state.managed_at(r.at) == state.managed_at(at))
            .find_map(|r| if let Reply::Medical { wants, .. } = r.reply { Some(wants) } else { None })
    }

    /// Why nobody is bidding for one of the managed club's players, or who would.
    pub fn interest(&self, person: PersonId) -> Result<InterestRow, WorldError> {
        let refuse = |why: &str| Err(WorldError::InvalidOffer(why.into()));
        if self.market_rule().is_none() {
            return refuse("this career has no transfer market (new --finance --budgets enforce --transfers)");
        }
        let team = self.managed_now()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(player) = state.players.get(&person).filter(|p| p.team == team && self.loan_at(person, self.now).is_none()) else {
            return refuse("he is not one of your own players");
        };
        let mut at = self.next_market_day(self.now);
        while !contract::window_open(at) {
            at = self.next_market_day(at);
        }
        let mut row = InterestRow {
            name: player.name.clone(),
            at: Some(at),
            usual: self.usual_fee(player, at).round() as u64,
            ..InterestRow::default()
        };
        let (clubs, lots) = self.market_day(at, &self.history())?;
        let Some(lot) = lots.get(&person) else {
            row.barred = Some("he is injured, has just moved or signed, or you would be short of players, or of the homegrown ones your league asks for".into());
            return Ok(row);
        };
        let release = self.contract_at(person, at).and_then(|c| self.release_clause(c));
        let price = if lot.listed { lot.floor } else { self.asking_price(at, person, lot) };
        let price = release.map_or(price, |r| price.min(r));
        (row.asks, row.release) = (price.round() as u64, release.map(|r| r as u64));
        for (&buyer, club) in clubs.iter().filter(|(buyer, _)| **buyer != team) {
            if club.full() {
                row.full += 1;
                continue;
            }
            match self.weigh(at, person, lot, player, buyer, club) {
                Err(Pass::Keepers) => row.full += 1,
                Err(Pass::Wages) => row.wages += 1,
                Err(Pass::Papers) => row.papers += 1,
                // Not worth the trouble, even to one that could meet the price.
                Err(Pass::Value(worth)) if worth < market::LEAST_FEE || worth >= price => row.no_need += 1,
                Err(Pass::Value(worth)) => (row.short, row.best) = (row.short + 1, row.best.max(worth as u64)),
                Ok(bid) if bid.ceiling < price => (row.short, row.best) = (row.short + 1, row.best.max(bid.ceiling as u64)),
                Ok(_) => row.keen.push(state.clubs[&buyer].code.clone()),
            }
        }
        Ok(row)
    }
}

/// Agents' names come from their own corner of the name space.
const AGENT_NAMES: u64 = 0xA6E7_0000;

#[cfg(test)]
mod tests {
    use super::super::market::tests::{career, check_deals, london, play_until};
    use super::*;
    use crate::Until;

    const US: TeamId = TeamId(102);

    fn next(world: &mut World) {
        let at = world.next_market_day(world.now());
        play_until(world, at, Until::Instant(at));
        assert_eq!(world.now(), at);
    }

    fn reply(world: &World, person: PersonId) -> Reply {
        world.dealings().unwrap().bids.iter().find(|b| b.person == person).unwrap().reply.unwrap()
    }

    /// Business goes as far as the first match still under way, in Italy's whole calendar and
    /// half-hour by half-hour: every match over by then kicked off before that point, none
    /// under way did, and it never goes back. On deadline day the last round, at noon, finds
    /// matches that kicked off at 11:30 in London, so it waits.
    #[test]
    fn business_waits_for_the_matches_under_way() {
        let world = super::super::market::tests::career_in(crate::ITALY, 1, TeamId(301));
        let games: Vec<(SimInstant, SimInstant)> = world.calendar.iter()
            .filter(|e| matches!(e.kind, crate::EventKind::Fixture(_)))
            .map(|e| (super::super::kickoff(e.at), e.at)).collect();
        let (first, last) = (world.now(), games.iter().map(|g| g.1).max().unwrap());
        let (mut t, mut before, mut waits) = (first, first, 0);
        while t < last {
            let settled = world.settled_to(t);
            assert!(before <= settled && settled <= t);
            let under_way = games.iter().filter(|g| g.0 < t && t < g.1).map(|g| g.0).min();
            assert_eq!(settled, under_way.unwrap_or(t));
            assert!(games.iter().all(|g| g.1 > t || g.0 < settled || g.0 == t));
            waits += usize::from(is_round(t) && settled < t);
            (before, t) = (settled, SimInstant::from_seconds(t.seconds() + 1_800));
        }
        assert!(waits > 0, "no match under way in a round");
    }

    /// The window's last day has three rounds after its last Monday, and none once it shuts.
    #[test]
    fn deadline_day_has_its_rounds() {
        let day = |hour: u32| crate::calendar::instant(chrono::NaiveDate::from_ymd_opt(2027, 1, 31).unwrap().and_hms_opt(hour, 0, 0).unwrap());
        assert!(ROUNDS.iter().all(|&hour| is_round(day(hour))) && !is_round(day(9)));
        let mut world = career(1);
        let from = london(2027, 1, 26);
        play_until(&mut world, from, Until::Instant(from));
        for hour in ROUNDS {
            assert_eq!(world.market_stop(), Some(day(hour)));
            next(&mut world);
        }
        assert_eq!(world.market_stop(), None);
        assert!(world.targets().is_ok() && world.bid(PersonId(0), 1_000_000, 1_000, 1).is_err());
        assert!(world.transfers().unwrap().iter().any(|t| t.date == "2027-01-31"), "nobody traded on deadline day");
        check_deals(&world);
        world.check().unwrap();
    }

    /// A failed medical stops a signing until the manager says he will have him anyway; a
    /// share of the next profit takes something off a young player's fee and is written
    /// into the deal; and a release clause beats whatever his club would ask.
    #[test]
    fn a_deal_turns_on_its_medical_its_sell_on_and_its_release_clause() {
        let mut world = career(1);
        let from = london(2027, 1, 2);
        play_until(&mut world, from, Until::Instant(from));
        let at = world.next_market_day(world.now());
        let history = world.history();
        let (_, lots) = world.market_day(at, &history).unwrap();
        let cheap: Vec<_> = lots.iter().filter(|(_, lot)| lot.seller != US && lot.seller != ABROAD && lot.usual < 1.5e6 && lot.age < 30.0).collect();
        let clear = |person: &PersonId, lot: &Lot| world.examine(at, *person, lot.age, US, &history) == Medical::Clear;
        let price = |person: PersonId, lot: &Lot| market::quoted(world.asking_price(at, person, lot)).pence() as u64 / 100;

        // Enough money for anyone's club, his wage and his agent's word.
        let hurt: Vec<(PersonId, u64)> = cheap.iter().filter(|(p, lot)| !clear(p, lot) && lot.release.is_none())
            .map(|&(&p, lot)| (p, 2 * price(p, lot))).take(3).collect();
        let young: Vec<(PersonId, u64)> = cheap.iter()
            .filter(|(p, lot)| lot.age < 22.0 && clear(p, lot) && lot.release.is_none() && price(**p, lot) > 200_000)
            .map(|&(&p, lot)| (p, price(p, lot))).take(3).collect();
        let freed: Vec<(PersonId, u64)> = cheap.iter()
            .filter(|(p, lot)| lot.release.is_some_and(|fee| (fee as u64) < price(**p, lot)) && !young.iter().any(|y| y.0 == **p))
            .map(|&(&p, lot)| (p, lot.release.unwrap() as u64)).take(3).collect();
        assert!(!hurt.is_empty() && !young.is_empty(), "{} hurt, {} young", hurt.len(), young.len());
        drop(lots);

        let wage = 30_000;
        for &(person, fee) in &hurt {
            world.bid(person, fee, wage, 2).unwrap();
        }
        for &(person, fee) in &young {
            let less = (fee as f64 * 0.965) as u64;
            assert!(world.bid_with(person, less, wage, 2, 3_000).is_err(), "a fifth is the most");
            let receipt = world.bid_with(person, less, wage, 2, 2_000).unwrap();
            assert!(receipt.agent.is_some() && receipt.agent_fee > 0);
        }
        for &(person, fee) in &freed {
            world.bid(person, fee, 100, 2).unwrap();
        }
        next(&mut world);
        let warned: Vec<(PersonId, u64)> = hurt.iter()
            .filter_map(|&(p, fee)| match reply(&world, p) {
                Reply::Medical { wants, .. } => { assert!(wants <= fee); Some((p, wants)) }
                other => { assert!(matches!(other, Reply::Hijacked { .. } | Reply::Unwilling | Reply::Wage { .. } | Reply::Price { rival: true, .. }), "{other:?}"); None }
            })
            .collect();
        assert!(!warned.is_empty(), "no medical");
        for &(person, _) in &freed {
            assert!(!matches!(reply(&world, person), Reply::Price { .. }), "the clause is the price");
        }
        let signed = young.iter().filter(|(p, _)| reply(&world, *p) == Reply::Done).inspect(|(person, fee)| {
            let row = world.transfers().unwrap().into_iter().find(|t| t.person == *person).unwrap();
            let clause = world.books().unwrap().held_asset(person.0).unwrap().sell_ons[0];
            assert!(row.fee / 100 < *fee as i64 && (clause.basis_points, clause.original_fee.pence()) == (2_000, row.fee));
        }).count();
        assert!(signed > 0, "{:?}", young.iter().map(|y| reply(&world, y.0)).collect::<Vec<_>>());
        for &(person, wants) in &warned {
            world.bid(person, wants, wage, 2).unwrap();
        }
        next(&mut world);
        assert!(warned.iter().any(|&(person, _)| reply(&world, person) == Reply::Done), "nobody came after all");
        check_deals(&world);
        world.check().unwrap();
    }

    /// Every other club has one reason about each of the manager's players.
    #[test]
    fn every_club_says_why_it_is_not_bidding() {
        let mut world = career(1);
        let from = london(2026, 12, 29);
        play_until(&mut world, from, Until::Instant(from));
        let squad: Vec<PersonId> = world.matchday().unwrap().players.values().filter(|p| p.team == US).map(|p| p.id).collect();
        let clubs = world.matchday().unwrap().clubs.len();
        let rows: Vec<InterestRow> = squad.iter().map(|&p| world.interest(p).unwrap()).collect();
        for row in rows.iter().filter(|row| row.barred.is_none()) {
            assert_eq!(row.full + row.no_need + row.wages + row.papers + row.short + row.keen.len(), clubs - 1, "{row:?}");
            assert!(row.asks > 0 && row.best <= row.asks, "{row:?}");
        }
        assert!(rows.iter().any(|row| !row.keen.is_empty()) && rows.iter().any(|row| row.keen.is_empty()));
        assert!(world.interest(PersonId(0)).is_err());
    }
}
