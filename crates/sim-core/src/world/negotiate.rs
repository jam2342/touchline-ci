//! The manager's own contracts (contracts model 2): offers to his players and to free
//! agents, each answered at the first review after it, and whether the assistant handles
//! the club's renewals and signings. The offers and the switch are dated facts in the
//! managed club's settings (`contract::Negotiations`); every answer is replayed from them
//! with the same draws the AI clubs face, so a player's mood can't be re-rolled.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::approve::{Ask, Desk};
use super::contracts::next_review;
use super::{World, WorldError};
use crate::finance::approval::{Answer, Deal, Ruling};
use crate::{
    PersonId, SimInstant, TeamId,
    contract::{self, Contract, Offer, OfferKind},
};

/// What the manager is told when he makes an offer.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OfferReceipt {
    pub person: PersonId,
    pub name: String,
    pub kind: OfferKind,
    pub weekly: u32,
    pub seasons: u16,
    /// When the player answers: the next review.
    pub answer: SimInstant,
    /// His current wage (a renewal) or his asking wage (a free agent), £ a week.
    pub reference: u32,
    /// The weekly bill with every offer still open accepted, and the board's ceiling.
    pub committed: f64,
    pub ceiling: f64,
}

/// An offer and what came of it.
#[derive(Clone, Debug, Serialize)]
pub struct OfferRow {
    pub person: PersonId,
    pub name: String,
    pub kind: OfferKind,
    pub weekly: u32,
    pub seasons: u16,
    pub made: SimInstant,
    pub answer: SimInstant,
    pub status: OfferStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OfferStatus {
    Pending,
    Accepted,
    Declined,
    /// The board refused it on the day (the spending rule).
    Refused,
    Blocked(u32),
}

impl World {
    fn negotiating(&self) -> Result<(), WorldError> {
        match self.contracts_rule() {
            Some((_, model)) if model >= 2 => Ok(()),
            _ => Err(WorldError::InvalidOffer(
                "contracts can be negotiated from contracts model 2: start a new career with --contracts".into(),
            )),
        }
    }

    /// Whether the assistant handles the managed club's renewals and signings now.
    pub fn contract_assistant(&self) -> bool {
        self.matchday.as_ref().is_none_or(|state| {
            state.negotiations.assistant.last().is_none_or(|&(_, on)| on)
        })
    }

    /// Hand the managed club's contracts to the assistant, or take them over. From the
    /// next review on, without the assistant only the manager's offers renew or sign
    /// anyone, though the assistant still fills a squad short of a side.
    pub fn set_contract_assistant(&mut self, on: bool) -> Result<(), WorldError> {
        self.negotiating()?;
        if self.contract_assistant() == on {
            return Ok(());
        }
        let now = self.now;
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        state.negotiations.assistant.push((now, on));
        Ok(())
    }

    /// The managed club's weekly bill if every open offer were accepted.
    fn committed(&self, extra: Option<(PersonId, u32)>) -> Result<f64, WorldError> {
        let team = self.managed_now()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let mut weekly: std::collections::BTreeMap<PersonId, f64> = state.players.values()
            .filter(|p| p.team == team)
            .filter_map(|p| Some((p.id, f64::from(self.contract_at(p.id, self.now).filter(|c| c.team == team)?.weekly))))
            .collect();
        let pending = state.negotiations.offers.iter()
            .filter(|offer| next_review(offer.at) > self.now)
            .map(|offer| (offer.person, offer.weekly))
            .chain(extra);
        for (person, offered) in pending {
            weekly.insert(person, f64::from(offered));
        }
        Ok(weekly.values().sum())
    }

    /// Make an offer: a new contract for one of the managed club's players, or a
    /// contract for a free agent. He answers at the next review.
    pub fn offer(
        &mut self,
        person: PersonId,
        kind: OfferKind,
        weekly: u32,
        seasons: u16,
    ) -> Result<OfferReceipt, WorldError> {
        self.negotiating()?;
        let managed = self.managed_now()?;
        let invalid = |message: String| Err(WorldError::InvalidOffer(message));
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(player) = state.players.get(&person) else {
            return invalid(format!("no player with id {}", person.0));
        };
        if let Some(case) = self.registration_block(managed, self.now, kind) {
            return invalid(format!("simulated case {case} blocks this registration"));
        }
        let answer = next_review(self.now);
        let age = self.age_at(player, answer);
        if weekly < 100 {
            return invalid("offer at least £100 a week".into());
        }
        let longest = self.longest(player, managed, answer, self.long_offers(managed, answer));
        if seasons == 0 || seasons > longest {
            return invalid(format!("offer 1 to {longest} seasons"));
        }
        if state.negotiations.offers.iter().any(|o| o.person == person && next_review(o.at) > self.now) {
            return invalid(format!("{} is still considering your last offer", player.name));
        }
        let reference = match kind {
            OfferKind::Renew => {
                if player.team != managed {
                    return invalid(format!("{} is not at your club", player.name));
                }
                if self.loan_at(person, self.now).is_some() {
                    return invalid(format!("{} is only on loan at your club", player.name));
                }
                if self.farewells(self.now).contains(&person) {
                    return invalid(format!("{} has told you he will retire at the season's end", player.name));
                }
                if let Some(agreed) = self.agreement(person, self.now) {
                    return invalid(format!("{} has signed for another club from {}", player.name, agreed.starts));
                }
                let Some(current) = self.contract_at(person, self.now).filter(|c| c.team == managed) else {
                    return invalid(format!("{} has no contract with you to renew", player.name));
                };
                if contract::expiry(answer, seasons) <= current.expires {
                    return invalid(format!(
                        "{} is already under contract until {}: offer more seasons",
                        player.name,
                        contract::last_day(current.expires).to_london().date(),
                    ));
                }
                current.weekly
            }
            OfferKind::Sign => {
                if self.abroad(person) {
                    return invalid(format!("{} has moved abroad", player.name));
                }
                if player.team != TeamId::NONE {
                    return invalid(format!("{} is not a free agent", player.name));
                }
                let (ask, weeks) = self.ask(state, person, answer);
                if self.retired(person, answer) || age >= self.retirement_age(person) || weeks >= contract::GONE_WEEKS {
                    return invalid(format!("{} has left the league", player.name));
                }
                if let Some(points) = self.barred_from_work(player, managed, answer) {
                    return invalid(format!("{} would not get a work permit: {points} points of the 15 he needs", player.name));
                }
                ask.round() as u32
            }
        };
        let committed = self.committed(Some((person, weekly)))?;
        let ceiling = self.ceiling(managed, answer);
        if committed > ceiling {
            return invalid(format!(
                "the board caps the wage bill at £{:.0}k a week; with your open offers this would make it £{:.0}k",
                ceiling / 1000.0,
                committed / 1000.0,
            ));
        }
        self.approve_offer(managed, Offer { at: self.now, person, kind, weekly, seasons })?;
        let name = player.name.clone();
        let now = self.now;
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        state.negotiations.offers.push(Offer { at: now, person, kind, weekly, seasons });
        Ok(OfferReceipt { person, name, kind, weekly, seasons, answer, reference, committed, ceiling })
    }

    /// The deal an offer would make at its answer, for the board.
    fn offer_ask(&self, team: TeamId, offer: &Offer, at: SimInstant) -> Ask {
        let was = match offer.kind {
            OfferKind::Renew => self.contract_at(offer.person, at).filter(|c| c.team == team).map_or(0, |c| c.weekly),
            OfferKind::Sign => 0,
        };
        Ask { team, person: offer.person, was, weekly: offer.weekly, until: contract::expiry(next_review(offer.at), offer.seasons) }
    }

    /// Under the spending rule the board must approve a new offer on top of every offer
    /// still open, as if they were all accepted.
    fn approve_offer(&self, team: TeamId, offer: Offer) -> Result<(), WorldError> {
        let Some(mut desk) = Desk::open(self, self.now) else { return Ok(()) };
        for ask in self.open_asks(team) {
            let source = desk.test(self, &ask)?.unwrap_or(crate::finance::approval::Source::Budget);
            desk.take(self, &ask, source)?;
        }
        self.count_bids(&mut desk, team)?;
        let ask = self.offer_ask(team, &offer, self.now);
        if let Err(because) = desk.test(self, &ask)? {
            let most = desk.most(self, &ask)?;
            let alternative = match offer.kind {
                OfferKind::Renew => format!("; it would pay him up to £{most} a week"),
                OfferKind::Sign if most >= 100 => format!("; it would pay up to £{most} a week for this length"),
                OfferKind::Sign => String::new(),
            };
            return Err(WorldError::InvalidOffer(format!(
                "the board refuses £{} a week: {because}{alternative}", offer.weekly
            )));
        }
        Ok(())
    }

    /// The long deals his open offers to under-18s would make (`fifa::LONG_DEALS`).
    fn long_offers(&self, team: TeamId, answer: SimInstant) -> usize {
        self.matchday.iter()
            .flat_map(|state| state.negotiations.offers.iter().map(move |offer| (state, offer)))
            .filter(|(state, offer)| {
                next_review(offer.at) > self.now && offer.seasons > crate::market::fifa::MINOR
                    && state.managed_at(offer.at) == Some(team)
                    && state.players.get(&offer.person).is_some_and(|p| self.age_at(p, answer) < 18.0)
            })
            .count()
    }

    /// The deals the manager's offers still open would make.
    pub(super) fn open_asks(&self, team: TeamId) -> Vec<Ask> {
        self.matchday
            .iter()
            .flat_map(|state| &state.negotiations.offers)
            .filter(|offer| next_review(offer.at) > self.now)
            .map(|offer| self.offer_ask(team, offer, self.now))
            .collect()
    }

    /// Under the spending rule, what the manager's open offers and bids hold at `club`.
    pub(super) fn offer_holds(&self, club: u32) -> Vec<crate::finance::forecast::Reservation> {
        let Some(team) = self.managed_club().filter(|team| team.0 == u64::from(club) && self.spending_rule().is_some()) else {
            return Vec::new();
        };
        let day = self.now.to_london().date();
        let offers = self.open_asks(team).into_iter().filter(|ask| ask.extra() > 0).map(|ask| ask.hold(day));
        offers.chain(self.open_bids(team).iter().map(|bid| bid.hold(day))).collect()
    }

    /// Whether the board refused `offer` when the player was due to answer.
    fn offer_refused(&self, club: Option<TeamId>, offer: &Offer) -> bool {
        let day = next_review(offer.at).to_london().date();
        let same = |r: &Ruling| {
            r.deal == Deal::Offer && r.date == day && r.player == offer.person.0 && club.is_some_and(|c| c.0 == u64::from(r.club))
        };
        self.books().is_some_and(|books| books.rulings().iter().any(same))
    }

    /// The manager's offers and their answers, latest first.
    pub fn offers(&self) -> Result<Vec<OfferRow>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let mut rows: Vec<OfferRow> = state.negotiations.offers.iter().map(|offer| {
            let answer = next_review(offer.at);
            let status = if answer > self.now {
                OfferStatus::Pending
            } else if let Some(case) = state.managed_at(offer.at)
                .and_then(|team| self.registration_block(team, answer, offer.kind))
            {
                OfferStatus::Blocked(case)
            } else if state.contracts.iter().any(|c| c.person == offer.person && Some(c.team) == state.managed_at(offer.at) && c.signed == answer) {
                OfferStatus::Accepted
            } else if self.offer_refused(state.managed_at(offer.at), offer) {
                OfferStatus::Refused
            } else {
                OfferStatus::Declined
            };
            OfferRow {
                person: offer.person,
                name: state.players.get(&offer.person).map_or_else(String::new, |p| p.name.clone()),
                kind: offer.kind,
                weekly: offer.weekly,
                seasons: offer.seasons,
                made: offer.at,
                answer,
                status,
            }
        }).collect();
        rows.reverse();
        Ok(rows)
    }

    /// Answer the manager's offers due at the review at `at`, before the clubs act. A
    /// player weighs a renewal as he would the assistant's (`contract::accepts`, with the
    /// same mood for this contract), and a free agent joins at his ask or above, likelier
    /// the more he is paid (`contract::join_chance`, with his mood towards this club this
    /// season). Under the spending rule the board looks at each offer the player would take
    /// once more, in the order they were made. Returns everyone answered, and whether a
    /// squad changed.
    pub(super) fn answer_offers(&mut self, at: SimInstant, desk: &mut Option<Desk>) -> Result<(BTreeSet<PersonId>, bool), WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let due: Vec<Offer> = state.negotiations.offers.iter()
            .filter(|offer| next_review(offer.at) == at)
            .copied()
            .collect();
        if due.is_empty() {
            return Ok((BTreeSet::new(), false));
        }
        // Offers were made for the club he had then; they stand if he has left it.
        let team = state.managed_at(due[0].at).unwrap_or(state.managed);
        let mut squad: Vec<&crate::Player> = state.players.values().filter(|p| p.team == team).collect();
        squad.sort_by(|a, b| self.estimate_at(b, at).cmp(&self.estimate_at(a, at)).then(a.id.cmp(&b.id)));
        let group = |p: &crate::Player| p.position as usize;
        let starts = |p: &crate::Player| {
            let estimate = self.estimate_at(p, at);
            let better = squad.iter().filter(|q| group(q) == group(p) && self.estimate_at(q, at) >= estimate).count();
            better < contract::STARTERS[group(p)]
        };
        let season = super::season_of(at);
        let farewells = self.farewells(at);
        let mut signed = Vec::new();
        let mut handled = BTreeSet::new();
        let mut approve = |offer: &Offer| -> Result<bool, WorldError> {
            let Some(desk) = desk.as_mut() else { return Ok(true) };
            let ask = self.offer_ask(team, offer, at);
            match desk.test(self, &ask)? {
                Ok(source) => desk.take(self, &ask, source).map(|()| true),
                Err(because) => {
                    desk.rule(&ask, Deal::Offer, because, Answer::Refused);
                    Ok(false)
                }
            }
        };
        for offer in due {
            handled.insert(offer.person);
            if self.registration_block(team, at, offer.kind).is_some() {
                continue;
            }
            let Some(player) = state.players.get(&offer.person) else { continue };
            let age = self.age_at(player, at);
            match offer.kind {
                OfferKind::Renew => {
                    let Some(current) = self.contract_at(player.id, at).filter(|c| c.team == team && player.team == team && self.loan_at(player.id, at).is_none()) else {
                        continue;
                    };
                    let rank = squad.iter().position(|p| p.id == player.id).unwrap_or(squad.len());
                    let role = contract::Role::of(rank);
                    let raise = self.raise_seen(player, current, role, at, offer.weekly);
                    let mood = self.rng.stream(contract::SUB_NEG, player.id.0, current.expires.seconds() as u64, contract::MOOD).unit(0);
                    let expires = contract::expiry(at, offer.seasons);
                    if expires > current.expires && !farewells.contains(&player.id) && contract::accepts(role, age, raise, mood) && approve(&offer)? {
                        signed.push((None, Contract { person: player.id, team, signed: at, expires, weekly: offer.weekly }));
                    }
                }
                OfferKind::Sign => {
                    let (ask, weeks) = self.ask(state, player.id, at);
                    if player.team != TeamId::NONE || self.retired(player.id, at) || age >= self.retirement_age(player.id) || weeks >= contract::GONE_WEEKS {
                        continue;
                    }
                    if self.barred_from_work(player, team, at).is_some() {
                        continue;
                    }
                    let base = if starts(player) { contract::JOIN_STARTER } else { contract::JOIN_SQUAD };
                    let mood = self.rng.stream(contract::SUB_NEG, player.id.0, (u64::from(season) << 16) | team.0, contract::SIGNING_MOOD).unit(0);
                    if mood < contract::join_chance(base, f64::from(offer.weekly), ask) && approve(&offer)? {
                        let expires = contract::expiry(at, offer.seasons);
                        signed.push((Some(player.id), Contract { person: player.id, team, signed: at, expires, weekly: offer.weekly }));
                    }
                }
            }
        }
        let state = self.matchday.as_mut().expect("checked");
        let mut moved = false;
        for (joining, contract) in signed {
            if let Some(person) = joining {
                state.move_player(person, team, at)?;
                moved = true;
            }
            state.contracts.push(contract);
        }
        Ok((handled, moved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Systems, v2::career::MatchEngine};

    /// Play on, picking the staff's sheets, until the clock passes `until`.
    fn play_until(world: &mut World, until: SimInstant) {
        while world.now() <= until {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(crate::Until::NextStop, crate::WorkerCount::ONE).unwrap();
        }
    }

    fn career(seed: u64) -> World {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2).unwrap();
        Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        world
    }

    #[test]
    fn a_ban_between_offer_and_answer_blocks_the_contract() {
        let mut world = career(8);
        let state = world.matchday().unwrap();
        let team = state.managed_at(world.now()).unwrap();
        let player = state.players.values().filter(|p| p.team == team)
            .min_by_key(|p| world.contract_at(p.id, world.now()).unwrap().expires).unwrap().id;
        let deal = *world.contract_at(player, world.now()).unwrap();
        let cases = serde_json::json!([{
            "id": 17, "club": state.clubs[&team].code,
            "events": [
                {"at": "2026-09-09T12:00:00Z", "decision": "upheld"},
                {"at": "2026-09-10T12:00:00Z", "decision": {"registration_ban": {"days": 45, "renewals": true}}}
            ]
        }]);
        world.seed_cases(serde_json::from_value(cases).unwrap()).unwrap();
        let receipt = world.offer(player, OfferKind::Renew, 2 * deal.weekly, 4).unwrap();
        play_until(&mut world, receipt.answer);
        assert_eq!(world.offers().unwrap()[0].status, OfferStatus::Blocked(17));
        assert_eq!(world.contract_at(player, world.now()).unwrap().signed, deal.signed);
        let error = world.offer(player, OfferKind::Renew, 2 * deal.weekly, 4).unwrap_err();
        assert!(error.to_string().contains("case 17"));
    }

    /// An offer is checked when made and answered at the next review: the player weighs
    /// it with the mood the assistant's offer would have met, and a reload of the offers
    /// replays the same answer.
    #[test]
    fn the_managers_offers_are_answered_at_the_next_review() {
        let mut world = career(8);
        let state = world.matchday().unwrap();
        let managed = state.managed;
        let mut ours: Vec<_> = state.players.values().filter(|p| p.team == managed).collect();
        ours.sort_by_key(|p| world.contract_at(p.id, world.now()).unwrap().expires);
        let (soonest, other) = (ours[0].id, ours[1].id);
        let current = *world.contract_at(soonest, world.now()).unwrap();
        // Checks: a wage, a length, one offer at a time, the board's ceiling.
        assert!(world.offer(soonest, OfferKind::Renew, 50, 3).is_err());
        assert!(world.offer(soonest, OfferKind::Renew, current.weekly, 9).is_err());
        assert!(world.offer(soonest, OfferKind::Sign, current.weekly, 3).is_err());
        assert!(world.offer(soonest, OfferKind::Renew, 9_000_000, 3).is_err());
        let receipt = world.offer(soonest, OfferKind::Renew, current.weekly * 2, 4).unwrap();
        assert!(world.offer(soonest, OfferKind::Renew, current.weekly * 2, 4).is_err());
        assert_eq!(receipt.answer, next_review(world.now()));
        world.set_contract_assistant(false).unwrap();
        assert!(!world.contract_assistant());
        let before = world.matchday().unwrap().contracts.len();
        play_until(&mut world, receipt.answer);
        let rows = world.offers().unwrap();
        assert_eq!(rows.len(), 1);
        // Doubling his wage for four seasons: he takes it.
        assert_eq!(rows[0].status, OfferStatus::Accepted);
        let renewed = world.contract_at(soonest, world.now()).unwrap();
        assert_eq!((renewed.weekly, renewed.signed), (current.weekly * 2, receipt.answer));
        // Without the assistant nobody else at the club is renewed.
        let state = world.matchday().unwrap();
        assert!(state.contracts[before..].iter().all(|c| c.team != managed || c.person == soonest));
        assert!(world.contract_at(other, world.now()).is_some());
        world.check().unwrap();
        // A free agent: released by another club, signed at half as much again as his
        // ask, which always persuades him.
        let state = world.matchday().unwrap();
        let free = state.players.values()
            .filter(|p| p.team != managed && p.team != TeamId::NONE)
            .min_by_key(|p| (world.contract_at(p.id, world.now()).unwrap().weekly, p.id))
            .unwrap()
            .id;
        world.move_player(free, TeamId::NONE).unwrap();
        let ask = world.ask(world.matchday().unwrap(), free, next_review(world.now())).0;
        assert!(world.offer(free, OfferKind::Renew, 1_000, 2).is_err());
        let receipt = world.offer(free, OfferKind::Sign, (ask * 1.5).ceil() as u32, 2).unwrap();
        play_until(&mut world, receipt.answer);
        assert_eq!(world.offers().unwrap()[0].status, OfferStatus::Accepted);
        let state = world.matchday().unwrap();
        assert_eq!(state.players[&free].team, managed);
        assert_eq!(state.team_at(free, SimInstant::from_seconds(receipt.answer.seconds() - 1)), TeamId::NONE);
        world.check().unwrap();
        // The offers ride in the managed club's settings, so they serialize with the state.
        let json = serde_json::to_string(&state.negotiations).unwrap();
        assert_eq!(serde_json::from_str::<contract::Negotiations>(&json).unwrap(), state.negotiations);
    }
}
