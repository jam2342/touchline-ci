//! Contracts in a career (spec 06 §5.11, `crate::contract`). Model 1 draws every
//! player's opening contract when the career is created: his club's wage bill from its
//! opening strength, his share of it from the public estimate, and the seasons left from
//! his age. They are kept as facts (`MatchdayState::contracts`), so later models can
//! renew and end them without redrawing the past.

use crate::fmath::Exact as _;
use std::collections::{BTreeMap, BTreeSet};

use chrono::Datelike;
use serde::Serialize;

use super::approve::{Ask, Desk};
use super::wages::Standings;
use super::{World, WorldError};
use crate::finance::approval::{Answer, Because, Deal, Source};
use crate::finance::money::Pence;
use crate::{
    PersonId, Position, RuleId, RulePayload, RuleRow, SimInstant, TeamId,
    contract::{self, Contract, SUB_CONTRACT},
};

/// The clubs' players counted in a club's strength for its bill.
pub(super) const STRENGTH_DEPTH: usize = 14;
const DAY: i64 = 86_400;
const WEEK: i64 = 7 * DAY;
const MONTH: f64 = 30.4375 * DAY as f64;
/// Reviews are on Mondays at 06:00 UTC, as the boards' (2000-01-03 was a Monday).
const FIRST_REVIEW: i64 = 2 * DAY + 6 * 3_600;

/// The first review after `t`.
pub(super) fn next_review(t: SimInstant) -> SimInstant {
    let k = (t.seconds() - FIRST_REVIEW).div_euclid(WEEK) + 1;
    SimInstant::from_seconds(FIRST_REVIEW + k * WEEK)
}

pub(super) fn is_review(t: SimInstant) -> bool {
    (t.seconds() - FIRST_REVIEW).rem_euclid(WEEK) == 0
}

/// Whether `t` is the turn of a season: 1 July at midnight in London.
fn is_turn(t: SimInstant) -> bool {
    contract::expiry(SimInstant::from_seconds(t.seconds() - 1), 1) == t
}

/// One player's contract, as the club's records show it.
#[derive(Clone, Debug, Serialize)]
pub struct ContractRow {
    pub person: PersonId,
    pub name: String,
    pub position: Position,
    pub age: f64,
    pub estimate: u8,
    pub weekly: u32,
    pub expires: SimInstant,
    /// His share of the club's bill.
    pub share: f64,
    /// The last day FIFA protects it from being broken, where the day he signed is known.
    pub protected: Option<String>,
    /// Whether he has said he will stop at the season's end.
    pub stopping: bool,
}

/// A club's contracts: its wage bill and every player's terms, best paid first.
#[derive(Clone, Debug, Serialize)]
pub struct ContractsView {
    pub team: TeamId,
    pub code: String,
    pub name: String,
    /// The bill, in £ a season.
    pub bill: f64,
    pub rows: Vec<ContractRow>,
}

/// A player without a club: his last club and wage, and since when he has been free.
#[derive(Clone, Debug, Serialize)]
pub struct FreeAgentRow {
    pub person: PersonId,
    pub name: String,
    pub position: Position,
    pub age: f64,
    pub estimate: u8,
    pub last_club: Option<String>,
    pub last_weekly: u32,
    /// What he asks now, £ a week.
    pub ask: u32,
    pub since: SimInstant,
    /// Past the age he would retire at, or unsigned for `contract::GONE_WEEKS`: he has
    /// left the league, and no club will sign him.
    pub gone: bool,
}

impl World {
    /// The contracts rule: when it took effect and its model.
    pub fn contracts_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Contracts { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Give every player his opening contract in a new career, before its first match.
    pub fn enable_contracts(&mut self) -> Result<(), WorldError> {
        self.enable_contracts_model(contract::MODEL)
    }

    pub(crate) fn enable_contracts_model(&mut self, model: u8) -> Result<(), WorldError> {
        if self.contracts_rule().is_some() {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() {
            return Err(WorldError::InvalidSeed(
                "contracts can only be switched on for a new career".into(),
            ));
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Contracts { model },
        });
        self.rules = crate::rules::RuleSet::new(rows)
            .map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        self.seed_contracts()
    }

    /// Draw the opening contracts (model 1). Clubs are ranked by the mean estimate of
    /// their `STRENGTH_DEPTH` best players; a club's bill follows its rank, and each
    /// player's share of it his estimate, age and own draw.
    pub(crate) fn seed_contracts(&mut self) -> Result<(), WorldError> {
        let now = self.now;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let league = crate::league::league_of(&state.clubs).ok();
        // Each club's division this season: its league fixtures', or below them all for
        // the English world's pool.
        let mut divisions: BTreeMap<TeamId, u8> = BTreeMap::new();
        for event in &self.calendar {
            if let super::EventKind::Fixture(f) = event.kind {
                let Some(tier) = crate::league::division_of(event.id) else { continue };
                divisions.insert(f.home, tier);
                divisions.insert(f.away, tier);
            }
        }
        let mut squads: BTreeMap<TeamId, Vec<&crate::Player>> = BTreeMap::new();
        for player in state.players.values().filter(|p| p.team != TeamId::NONE) {
            squads.entry(player.team).or_default().push(player);
        }
        let strength = |squad: &[&crate::Player]| {
            let mut estimates: Vec<u8> = squad.iter().map(|p| p.estimate).collect();
            estimates.sort_unstable_by(|a, b| b.cmp(a));
            let top = &estimates[..estimates.len().min(STRENGTH_DEPTH)];
            top.iter().map(|&e| f64::from(e)).sum::<f64>() / top.len().max(1) as f64
        };
        // Clubs are ranked within their division (a single league is one).
        let mut orders: BTreeMap<u8, Vec<(f64, TeamId)>> = BTreeMap::new();
        // The pool sits one below the bottom division (3 in a two-tier world).
        let pool_tier = divisions.values().max().copied().unwrap_or(2).max(2) + 1;
        for (&team, squad) in &squads {
            let tier = divisions.get(&team).copied().unwrap_or(pool_tier);
            orders.entry(tier).or_default().push((strength(squad), team));
        }
        let mut contracts = Vec::new();
        for (tier, mut order) in orders {
            let range = contract::bills(league, tier);
            order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let last = order.len().saturating_sub(1).max(1) as f64;
            for (rank, &(_, team)) in order.iter().enumerate() {
                let z = crate::hidden::normal(self.rng.stream(SUB_CONTRACT, team.0, 0, contract::BILL), 0);
                let bill = contract::bill(range, rank as f64 / last, z);
                let squad = &squads[&team];
                let ages: Vec<f64> = squad.iter().map(|p| self.start_age(p)).collect();
                let scores: Vec<f64> = squad.iter().zip(&ages)
                    .map(|(p, &age)| {
                        let z = crate::hidden::normal(self.rng.stream(SUB_CONTRACT, p.id.0, 0, contract::WAGE), 0);
                        contract::score(p.estimate, age, z)
                    })
                    .collect();
                for ((player, share), &age) in squad.iter().zip(contract::shares(&scores)).zip(&ages) {
                    let unit = self.rng.stream(SUB_CONTRACT, player.id.0, 0, contract::LENGTH).unit(0);
                    contracts.push(Contract {
                        person: player.id,
                        team,
                        signed: now,
                        expires: contract::expiry(now, contract::opening_seasons(age, unit)),
                        weekly: contract::weekly(bill * share),
                    });
                }
            }
        }
        contracts.sort_by_key(|c| c.person);
        self.matchday.as_mut().expect("checked").contracts = contracts;
        Ok(())
    }

    /// Process every contract event after `cursor` up to `at`, in time order: each
    /// Monday's renewal reviews and each 30 June's expiries (model 2). Development runs
    /// up to each event first, and the history is rebuilt after any change of squads, so
    /// the outcome never depends on how far one advance reaches.
    pub(crate) fn contracts_until(
        &mut self,
        at: SimInstant,
        cursor: &mut SimInstant,
        history: &mut crate::condition::History,
    ) -> Result<(), WorldError> {
        let model = self.contracts_rule().map_or(0, |(_, model)| model);
        if model < 2 || at <= *cursor {
            *cursor = (*cursor).max(at);
            return Ok(());
        }
        for event in self.contract_events(*cursor, at) {
            self.develop_until(event, history)?;
            if self.board_model() >= 4 && (self.market_rule().is_some() || self.has_packages()) {
                // The clubs buy for the shapes their managers play, so whoever has been
                // appointed by now is known, however far this advance goes; and their boards
                // know what a manager is costing them.
                self.review_boards_until(SimInstant::from_seconds(event.seconds() - 1), history)?;
            }
            if self.spending_rule().is_some() {
                // The boards read their books as they stand that morning.
                self.finance_with(event, history)?;
            }
            if self.contract_event(event, history)? {
                let earlier = std::mem::replace(history, crate::condition::History::new(None));
                *history = self.rebuild_history(Some(earlier));
            }
        }
        *cursor = at;
        Ok(())
    }

    /// The contract events in `(after, until]`: Mondays at 06:00 and the expiries.
    pub(super) fn contract_events(&self, after: SimInstant, until: SimInstant) -> Vec<SimInstant> {
        let mut events: Vec<SimInstant> = self.matchday.as_ref()
            .map(|state| state.contracts.iter().map(|c| c.expires).collect())
            .unwrap_or_default();
        let mut monday = next_review(after);
        while monday <= until {
            events.push(monday);
            monday = SimInstant::from_seconds(monday.seconds() + WEEK);
        }
        let mut turn = contract::expiry(after, 1);
        while turn <= until {
            events.push(turn);
            turn = contract::expiry(turn, 1);
        }
        events.extend(self.rounds(after, until));
        events.retain(|&t| t > after && t <= until);
        events.sort();
        events.dedup();
        events
    }

    /// One contract event: players whose contracts end now leave their clubs, and on a
    /// Monday the clubs review the contracts running down. True if a squad changed.
    /// `history` holds every match before `at` (who is injured, from model 4).
    fn contract_event(&mut self, at: SimInstant, history: &crate::condition::History) -> Result<bool, WorldError> {
        // Everyone out on loan is home before contracts end and new ones start.
        let home = is_turn(at) && self.end_loans(at)?;
        // Then those who signed elsewhere in the spring go to their new clubs.
        let joined = is_turn(at) && self.start_agreed(at)?;
        self.say_farewell(at, history);
        let known = self.matchday.as_ref().map_or(0, |state| state.contracts.len());
        // Under the spending rule each club's board approves every wage below.
        // The clubs trade on Mondays and in the rounds of deadline day.
        let trading = is_review(at) || self.has_agents() && super::clauses::is_round(at);
        let mut desk = if trading || is_turn(at) { Desk::open(self, at) } else { None };
        // The manager's offers are answered first; the assistant leaves those players be.
        let (handled, manager_signed) =
            if is_review(at) { self.answer_offers(at, &mut desk)? } else { Default::default() };
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let (managed, assistant) = (state.managed_at(at), state.negotiations.assistant_at(at));
        let mut by_person: BTreeMap<PersonId, Vec<&Contract>> = BTreeMap::new();
        for c in &state.contracts {
            by_person.entry(c.person).or_default().push(c);
        }
        let current = |person: PersonId, team: TeamId| -> Option<Contract> {
            by_person.get(&person)?.iter()
                .filter(|c| c.team == team && c.signed <= at)
                .max_by_key(|c| c.signed)
                .map(|c| **c)
        };
        // From model 6 the players who stop go at the turn too, whatever their contracts say.
        let stops = self.players_stop();
        let farewells = self.farewells(at);
        // Expiries: the contract with his club has run out.
        let leaving: Vec<PersonId> = state.players.values()
            .filter(|p| p.team != TeamId::NONE)
            .filter(|p| farewells.contains(&p.id) && is_turn(at) || current(p.id, p.team).is_none_or(|c| c.expires <= at))
            .map(|p| p.id)
            .collect();
        let standings = self.standings(at);
        let mut renewals = Vec::new();
        if is_review(at) {
            let mut squads: BTreeMap<TeamId, Vec<&crate::Player>> = BTreeMap::new();
            for player in state.players.values().filter(|p| p.team != TeamId::NONE && !leaving.contains(&p.id)) {
                squads.entry(player.team).or_default().push(player);
            }
            for (&team, squad) in &mut squads {
                if (Some(team) == managed && !assistant)
                    || self.registration_block(team, at, contract::OfferKind::Renew).is_some()
                {
                    continue;
                }
                squad.sort_by(|a, b| self.estimate_at(b, at).cmp(&self.estimate_at(a, at)).then(a.id.cmp(&b.id)));
                let mut keepers = 0;
                for (rank, player) in squad.iter().enumerate() {
                    let keeper_rank = (player.position == Position::Goalkeeper).then(|| {
                        keepers += 1;
                        keepers - 1
                    });
                    let Some(now) = current(player.id, team) else { continue };
                    if handled.contains(&player.id) || self.loan_at(player.id, at).is_some() || self.agreement(player.id, at).is_some() {
                        continue;
                    }
                    let role = contract::Role::of(rank);
                    let months = |t: SimInstant| (now.expires.seconds() - t.seconds()) as f64 / MONTH;
                    let (left, before) = (months(at), months(SimInstant::from_seconds(at.seconds() - WEEK)));
                    // Talks open when the window does, or at the first review after a deal
                    // signed inside it (the career's opening deals included); attempts
                    // count from then.
                    // A division clause changes the wage, not the deal.
                    let agreed = by_person[&player.id].iter()
                        .filter(|c| c.team == team && c.expires == now.expires)
                        .map(|c| c.signed).min().unwrap_or(now.signed);
                    let open = role.trigger_months().min(months(next_review(agreed)));
                    let step = |left: f64| ((open - left) / contract::RETRY_MONTHS).floor();
                    let attempt = step(left);
                    let previous = if before > open { -1.0 } else { step(before) };
                    if left <= 0.0 || left > open || attempt <= previous {
                        continue;
                    }
                    if previous >= f64::from(contract::ATTEMPTS - 1) {
                        continue;
                    }
                    let attempt = attempt.min(f64::from(contract::ATTEMPTS - 1));
                    let age = self.age_at(player, at);
                    let kept = if stops { contract::keeps_on(role, age, keeper_rank) } else { contract::keeps(role, age, keeper_rank) };
                    if !kept || farewells.contains(&player.id) {
                        continue;
                    }
                    let raise = contract::raise(age, role, left <= 12.0, attempt as u32);
                    let mood = self.rng.stream(contract::SUB_NEG, player.id.0, now.expires.seconds() as u64, contract::MOOD).unit(0);
                    if !contract::accepts(role, age, raise, mood) {
                        continue;
                    }
                    {
                        let unit = self.rng.stream(SUB_CONTRACT, player.id.0, now.expires.seconds() as u64, contract::RENEWAL_LENGTH).unit(0);
                        // From 2027 the club that has brought him up may sign him as long as
                        // it would a man (`fifa`).
                        let long = age < 18.0 && {
                            let today = renewals.iter().filter(|c: &&Contract| {
                                c.team == team && c.expires > contract::expiry(at, crate::market::fifa::MINOR)
                                    && self.age_at(&state.players[&c.person], at) < 18.0
                            }).count();
                            self.longest(player, team, at, today) > contract::longest(age)
                        };
                        let expires = contract::expiry(at, self.seasons(if long { 18.0 } else { age }, unit))
                            .max(contract::expiry(now.expires, 1));
                        let mut weekly = contract::weekly(52.0 * match &standings {
                            Some(standings) => contract::renewal_wage(
                                f64::from(now.weekly), standings.wage(team, self.wage_score(player, at)), left <= 12.0, attempt as u32),
                            None => f64::from(now.weekly) * raise,
                        });
                        if let Some(desk) = &mut desk {
                            // The board may cut the raise; he then weighs what is left of it.
                            let mut ask = Ask { team, person: player.id, was: now.weekly, weekly, until: expires };
                            let source = match desk.test(self, &ask)? {
                                Ok(source) => source,
                                Err(because) => {
                                    let to = desk.most(self, &ask)?;
                                    desk.rule(&ask, Deal::Renewal, because, Answer::Cut { to: Pence::new(i64::from(to) * 100) });
                                    // From model 5 against the offer he would have taken.
                                    let left = match &standings {
                                        Some(_) => raise * f64::from(to) / f64::from(weekly),
                                        None => f64::from(to) / f64::from(now.weekly),
                                    };
                                    if !contract::accepts(role, age, left, mood) {
                                        continue;
                                    }
                                    ask.weekly = to;
                                    weekly = to;
                                    desk.test(self, &ask)?.unwrap_or(Source::Nothing)
                                }
                            };
                            desk.take(self, &ask, source)?;
                        }
                        renewals.push(Contract { person: player.id, team, signed: at, expires, weekly });
                    }
                }
            }
        }
        let state = self.matchday.as_mut().expect("checked");
        state.contracts.extend(renewals);
        for &person in &leaving {
            state.move_player(person, TeamId::NONE, at)?;
        }
        if is_turn(at) {
            self.raise_minors(at);
        }
        let graduates = if !is_turn(at) {
            0
        } else if self.youth_rule().is_some() {
            let signed = self.sign_scholars(at, &mut desk)?;
            signed.joined + signed.released
        } else {
            self.youth_intake(at)?
        };
        let model = self.contracts_rule().map_or(0, |(_, model)| model);
        let signed = if is_review(at) {
            self.sign_free_agents(at, false, history, &mut desk)?
        } else if model >= 3 && is_turn(at) {
            // A squad the expiries left short of a side is filled at once.
            self.sign_free_agents(at, true, history, &mut desk)?
        } else {
            0
        };
        // Not before the clubs have talked to their own players this Monday.
        if trading {
            self.sign_ahead(at, history, &mut desk)?;
        }
        let traded = if trading { self.trade(at, history, &mut desk)? } else { 0 };
        let recalled = if is_review(at) { self.recall_loans(at, history)? } else { 0 };
        // From market model 9 a club its lenders leave short of a side finds cover that day:
        // the signings above were made before the day's sales and recalls.
        let signed = signed + if recalled > 0 && self.market_rule().is_some_and(|(_, model)| model >= 9) {
            self.sign_free_agents(at, true, history, &mut desk)?
        } else {
            0
        };
        let lent = if trading { self.place_loans(at, history, &mut desk)? } else { 0 };
        self.settle_registrations(at, known, &leaving)?;
        self.file_rulings(desk)?;
        Ok(home || joined || recalled + lent > 0 || manager_signed || !leaving.is_empty() || graduates > 0 || signed > 0 || traded > 0)
    }

    /// Each club's opening shape by position group and its opening weekly bill.
    pub(super) fn opening_shapes(&self) -> (BTreeMap<TeamId, [usize; 4]>, BTreeMap<TeamId, f64>) {
        let (mut shape, mut bill) = (BTreeMap::new(), BTreeMap::new());
        let (Some((start, _)), Some(state)) = (self.contracts_rule(), self.matchday.as_ref()) else {
            return (shape, bill);
        };
        for c in state.contracts.iter().filter(|c| c.signed == start) {
            if let Some(p) = state.players.get(&c.person) {
                shape.entry(c.team).or_insert([0; 4])[p.position as usize] += 1;
                *bill.entry(c.team).or_insert(0.0) += f64::from(c.weekly);
            }
        }
        (shape, bill)
    }

    /// The academy's graduates at the turn of a season: `YOUTH_INTAKE` a club, each in
    /// the position group furthest below the club's opening shape (or drawn by it when
    /// none is short), below the club's level but with their best years ahead, on
    /// three-season deals.
    pub(super) fn youth_intake(&mut self, at: SimInstant) -> Result<usize, WorldError> {
        let (shape, _) = self.opening_shapes();
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let season = super::season_of(at);
        let mut names = self.namer();
        let standings = self.standings(at);
        let academies = self.academies();
        let mut joiners = Vec::new();
        for (&team, target) in &shape {
            let mut counts = [0usize; 4];
            for p in state.players.values().filter(|p| p.team == team) {
                counts[p.position as usize] += 1;
            }
            for k in 0..contract::YOUTH_INTAKE {
                let person = contract::joiner_id(false, season, team, k as u8);
                let short: Option<usize> = (0..4)
                    .filter(|&g| counts[g] < target[g])
                    .max_by_key(|&g| (target[g] - counts[g], std::cmp::Reverse(g)));
                let group = short.unwrap_or_else(|| {
                    let unit = self.rng.stream(SUB_CONTRACT, person.0, 0, contract::JOIN_AGE).unit(1);
                    let total: usize = target.iter().sum();
                    let mut ticket = (unit * total as f64) as usize;
                    (0..4).find(|&g| if ticket < target[g] { true } else { ticket -= target[g]; false }).unwrap_or(3)
                });
                counts[group] += 1;
                joiners.push(self.new_joiner(state, &mut names, person, team, group, at, &standings, self.graduates(&academies, team, at)));
            }
        }
        let count = joiners.len();
        let state = self.matchday.as_mut().expect("checked");
        for (player, contract) in joiners {
            state.players.insert(player.id, player);
            state.contracts.push(contract);
        }
        Ok(count)
    }

    /// A player created to join `team` at `at`: his level (`contract::YOUTH_LEVEL`
    /// or `OUTSIDE_LEVEL`, in latent z) about the club's (its best fourteen's mean estimate; from model 5 at the
    /// career's start), his age by his id,
    /// a wage from the club's own scale (`Standings` from model 5) and a contract by the renewal length rule (three
    /// seasons for a graduate).
    #[allow(clippy::too_many_arguments)]
    fn new_joiner(
        &self,
        state: &crate::MatchdayState,
        names: &mut crate::names::NameGenerator<'_>,
        person: PersonId,
        team: TeamId,
        group: usize,
        at: SimInstant,
        standings: &Option<std::sync::Arc<Standings>>,
        taught: f64,
    ) -> (crate::Player, Contract) {
        let mut estimates: Vec<u8> = state.players.values()
            .filter(|p| p.team == team)
            .map(|p| self.estimate_at(p, at))
            .collect();
        estimates.sort_unstable_by(|a, b| b.cmp(a));
        let top = &estimates[..estimates.len().min(STRENGTH_DEPTH)];
        let club = (top.iter().map(|&e| f64::from(e)).sum::<f64>() / top.len().max(1) as f64 - 10.5) / 3.0;
        let outside = contract::joined_from_outside(person).unwrap_or(false);
        // From model 5 about where the club stands, not the squad of the day.
        let (club, level) = match standings {
            Some(s) => ((s.level(team) - 10.5) / 3.0, match (outside, self.development_model() >= 3) {
                (true, _) => contract::OUTSIDE_LEVEL_5,
                (_, true) => (contract::YOUTH_LEVEL_D3.0 + crate::development::refit("TL_S") / 3.0, contract::YOUTH_LEVEL_D3.1),
                _ => contract::YOUTH_LEVEL_5,
            }),
            None => (club, if outside { contract::OUTSIDE_LEVEL } else { contract::YOUTH_LEVEL }),
        };
        let draws = self.rng.stream(SUB_CONTRACT, person.0, 0, contract::JOIN_LEVEL);
        let z = club + level.0 + taught + level.1 * crate::hidden::normal(draws, 0);
        let ability = crate::engine::display(10.5 + 3.0 * z);
        let estimate = crate::engine::display(
            f64::from(ability) + crate::matchday::OWN_ESTIMATE_NOISE * crate::hidden::normal(draws, 1),
        );
        let position = match group {
            0 => Position::Goalkeeper,
            1 => Position::Defender,
            2 => Position::Midfielder,
            _ => Position::Forward,
        };
        let age = contract::join_age(self.rng.stream(SUB_CONTRACT, person.0, 0, contract::JOIN_AGE).unit(0), outside);
        // His wage against the club's median player's, by the share model.
        let mut wages: Vec<u32> = state.players.values()
            .filter(|p| p.team == team)
            .filter_map(|p| self.contract_at(p.id, at).filter(|c| c.team == team).map(|c| c.weekly))
            .collect();
        wages.sort_unstable();
        let median_wage = wages.get(wages.len() / 2).map_or(1_000.0, |&w| f64::from(w));
        let median_estimate = estimates.get(estimates.len() / 2).copied().unwrap_or(10);
        let z_wage = crate::hidden::normal(self.rng.stream(SUB_CONTRACT, person.0, 0, contract::JOIN_WAGE), 0);
        let ratio = (contract::score(estimate, age, z_wage) - contract::score(median_estimate, 26.0, 0.0)).exact_exp();
        let seasons = if outside {
            self.seasons(age, self.rng.stream(SUB_CONTRACT, person.0, 0, contract::LENGTH).unit(0))
        } else {
            3
        };
        let player = crate::Player {
            id: person,
            team,
            name: names.name_at(person.0, self.came_from(person)),
            position,
            estimate,
            estimated_at: at,
            ability,
            seeded: None,
            origin: None,
            joined: Some(crate::Joined { at, ability, estimate }),
        };
        let contract = Contract {
            person,
            team,
            signed: at,
            expires: contract::expiry(at, seasons),
            weekly: contract::weekly(52.0 * match standings {
                Some(standings) => standings.wage(team, contract::score(estimate, age, z_wage)),
                None => median_wage * ratio,
            }),
        };
        (player, contract)
    }

    /// The clubs' free-agent signings at a review (spec 06 §5.16 and §6.7, M4 form).
    /// Each club wants back the shape it started with, by position, and signs the best
    /// free agent who fills a gap, or one who would walk into its side, if his asking wage
    /// fits under its payroll ceiling. The richest clubs choose first, two signings at most
    /// a review. A club below two keepers or fourteen outfielders signs whatever it can
    /// afford of the best left, ceiling or not. From model 4 those are available players:
    /// one injured past `contract::AVAILABLE_DAYS` (by `history`, the staff's clearance)
    /// does not count, and is not signed while free; the club then signs only for the
    /// group it is short in. Under the spending rule each signing also needs its board's
    /// yes (`super::approve`); a club short of a side then takes the cheapest player who
    /// will come if the board would pay none of them. Returns the number signed.
    fn sign_free_agents(
        &mut self,
        at: SimInstant,
        emergency_only: bool,
        history: &crate::condition::History,
        desk: &mut Option<Desk>,
    ) -> Result<usize, WorldError> {
        let uncapped = self.contracts_rule().is_some_and(|(_, model)| model >= 3);
        let available = self.contracts_rule().is_some_and(|(_, model)| model >= 4);
        let Some((start, _)) = self.contracts_rule() else { return Ok(0) };
        // Out beyond the horizon (model 4): injured now, and not cleared within it.
        let horizon = SimInstant::from_seconds(at.seconds() + contract::AVAILABLE_DAYS * DAY);
        let out = |person: PersonId| {
            available && history.spells(person, at, &self.rng).iter().any(|s| s.covers(at) && s.until > horizon)
        };
        // What each club started with: its shape by position and its weekly bill.
        let (shape, opening_bill) = self.opening_shapes();
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let group = |p: &crate::Player| p.position as usize;
        let growth = (1.0 + contract::CEILING_GROWTH)
            .powi(i32::from(super::season_of(at)) - i32::from(super::season_of(start)));
        let window = contract::window_open(at);
        let boys = self.youth_rule().is_some();
        let mut names = self.namer();
        let mut created: Vec<(crate::Player, Contract)> = Vec::new();
        let latest: BTreeMap<PersonId, Contract> = state.contracts.iter()
            .fold(BTreeMap::new(), |mut latest, c| {
                if latest.get(&c.person).is_none_or(|l: &Contract| l.signed <= c.signed) {
                    latest.insert(c.person, *c);
                }
                latest
            });
        let freed: BTreeMap<PersonId, SimInstant> = state.moves.iter()
            .filter(|m| m.to == TeamId::NONE)
            .map(|m| (m.person, m.at))
            .collect();
        let stopped: BTreeSet<PersonId> = state.farewells.iter().map(|f| f.person).collect();
        let mut pool: Vec<(PersonId, usize, u8, f64, f64)> = state.players.values()
            .filter(|p| p.team == TeamId::NONE)
            .filter_map(|p| {
                let age = self.age_at(p, at);
                let weeks = freed.get(&p.id).map_or(0.0, |since| (at.seconds() - since.seconds()) as f64 / WEEK as f64);
                if stopped.contains(&p.id) || weeks >= contract::GONE_WEEKS || age >= self.retirement_age(p.id) || self.abroad(p.id) || out(p.id) {
                    return None;
                }
                let last = latest.get(&p.id).map_or(0.0, |c| f64::from(c.weekly));
                let ask = last * (1.0 - (contract::ASK_DECAY * weeks).min(contract::ASK_FLOOR));
                Some((p.id, group(p), self.estimate_at(p, at), age, ask))
            })
            .collect();
        pool.sort_by(|a, b| b.2.cmp(&a.2).then(a.3.total_cmp(&b.3)).then(a.0.cmp(&b.0)));
        // Under market model 5, what each needs to be registered, and what the clubs have.
        let (papers, mut rooms) = if self.registers() && !pool.is_empty() {
            let papers = pool.iter().map(|free| (free.0, self.free_papers(&state.players[&free.0], at, history))).collect();
            (papers, self.rooms(at, history))
        } else {
            (BTreeMap::new(), BTreeMap::new())
        };
        let standings = self.standings(at);
        // How good each looks, and how long he has waited, are the same to every club.
        let looks: BTreeMap<PersonId, (f64, f64)> = pool.iter().filter(|_| standings.is_some()).map(|free| {
            let weeks = freed.get(&free.0).map_or(0.0, |since| (at.seconds() - since.seconds()) as f64 / WEEK as f64);
            (free.0, (self.wage_score(&state.players[&free.0], at), 1.0 - (contract::ASK_DECAY * weeks).min(contract::ASK_FLOOR)))
        }).collect();
        let mut clubs: Vec<TeamId> = shape.keys().copied().collect();
        clubs.sort_by(|a, b| opening_bill[b].total_cmp(&opening_bill[a]).then(a.cmp(b)));
        let mut away: BTreeMap<TeamId, Vec<usize>> = BTreeMap::new();
        for loan in self.running(at) {
            away.entry(TeamId(u64::from(loan.parent))).or_default().push(group(&state.players[&PersonId(loan.person)]));
        }
        // And the men it has signed for July have their places waiting.
        for a in self.books().filter(|_| self.agrees()).into_iter().flat_map(|books| books.agreements()).filter(|a| a.waits(at.to_london().date())) {
            away.entry(TeamId(u64::from(a.to))).or_default().push(group(&state.players[&PersonId(a.person)]));
        }
        let season = super::season_of(at);
        let mut signings: Vec<(PersonId, Contract)> = Vec::new();
        for team in clubs {
            // From cases model 2 a ban leaves a club short of a side the free agents it needs
            // to play its matches, as the EFL's embargoes do (`planning/rules/cases.md`).
            let banned = self.registration_block(team, at, contract::OfferKind::Sign).is_some();
            if banned && self.cases_model() < 2 {
                continue;
            }
            // From model 5 he asks each club for his fair wage there.
            if let Some(standings) = &standings {
                for free in &mut pool {
                    let (score, patience) = looks[&free.0];
                    free.4 = standings.wage(team, score) * patience;
                }
            }
            let squad: Vec<&crate::Player> = state.players.values()
                .filter(|p| p.team == team)
                .collect();
            let mut counts = [0usize; 4];
            // The heads available (model 4): counts less those out beyond the horizon.
            let mut fit = [0usize; 4];
            let mut estimates: [Vec<u8>; 4] = Default::default();
            for p in &squad {
                counts[group(p)] += 1;
                fit[group(p)] += usize::from(available && !out(p.id));
                estimates[group(p)].push(self.estimate_at(p, at));
            }
            // Its own men out on loan come back, so nobody is signed for their places.
            for &g in away.get(&team).into_iter().flatten() {
                counts[g] += 1;
            }
            for e in &mut estimates {
                e.sort_unstable_by(|a, b| b.cmp(a));
            }
            let mut bill: f64 = squad.iter()
                .filter_map(|p| latest.get(&p.id).filter(|c| c.team == team))
                .map(|c| f64::from(c.weekly))
                .sum();
            let growth = standings.as_ref().map_or(growth, |s| s.growth(team));
            let ceiling = contract::PAYROLL_CEILING * opening_bill[&team] * growth;
            let mut outside = 0u8;
            // Without the assistant the manager signs his own players; the assistant only
            // fills a squad short of a side.
            let manual = emergency_only || banned
                || (Some(team) == state.managed_at(at) && !state.negotiations.assistant_at(at));
            let target = self.filled(shape[&team]);
            let mut signed_here = 0;
            loop {
                let outfield: usize = counts[1..].iter().sum();
                let emergency = if available {
                    fit[0] < 2 || fit[1..].iter().sum::<usize>() < 14
                } else {
                    counts[0] < 2 || outfield < 14
                };
                // From model 4 a club short of available players signs only for the group
                // it is short in: keepers, or the outfield group furthest below its shape.
                let short_only = available && emergency;
                if manual && !emergency {
                    break;
                }
                // From model 3 a squad short of a side signs as many as it takes.
                if signed_here >= contract::SIGNINGS_PER_REVIEW && !(uncapped && emergency) {
                    break;
                }
                // The gap to fill first: keepers, then the largest shortfall.
                let gaps: Vec<usize> = if short_only {
                    if fit[0] < 2 {
                        vec![0]
                    } else {
                        let behind = |g: usize| target[g] as i64 - fit[g] as i64;
                        (1..4).max_by_key(|&g| (behind(g), std::cmp::Reverse(g))).into_iter().collect()
                    }
                } else {
                    let mut gaps: Vec<usize> = (0..4).filter(|&g| counts[g] < target[g]).collect();
                    gaps.sort_by_key(|&g| (g != 0, std::cmp::Reverse(target[g] - counts[g]), g));
                    gaps
                };
                let starts = |g: usize, estimate: u8| {
                    let place = contract::STARTERS[g];
                    estimates[g].get(place - 1).is_none_or(|&bar| estimate > bar)
                };
                // What the board refused: the smallest wage, and the first, kept as a ruling.
                let mut refused: Option<(u32, Ask, Because)> = None;
                let mut paid = Source::Nothing;
                let mut failure = None;
                let willing = |&(person, g, estimate, _, ask): &(PersonId, usize, u8, f64, f64)| {
                    let wanted = if manual || short_only {
                        gaps.first() == Some(&g)
                    } else {
                        gaps.contains(&g) || (starts(g, estimate) && counts.iter().sum::<usize>() < target.iter().sum::<usize>() + 2)
                    };
                    let affordable = bill + ask <= ceiling || (emergency && gaps.first() == Some(&g));
                    // A boy no academy kept has to look as good as a man signed from outside.
                    if !emergency && boys && !latest.contains_key(&person) && self.academy_boy(person)
                        && standings.as_ref().is_some_and(|s| f64::from(estimate) < s.level(team) - super::youth::WANTED)
                    {
                        return false;
                    }
                    if !wanted || !affordable {
                        return false;
                    }
                    // A club short of a side signs him whether its list has a place or not.
                    if let (Some(papers), Some(room)) = (papers.get(&person), rooms.get(&team))
                        && !(papers.permit.allows(room.places) && (emergency || room.lists(papers)))
                    {
                        return false;
                    }
                    let mood = self.rng.stream(contract::SUB_NEG, person.0, (u64::from(season) << 16) | team.0, contract::SIGNING_MOOD).unit(0);
                    mood < if starts(g, estimate) { contract::JOIN_STARTER } else { contract::JOIN_SQUAD }
                };
                let pick = pool.iter().position(|free| {
                    if !willing(free) {
                        return false;
                    }
                    let Some(desk) = desk.as_mut() else { return true };
                    let ask = self.signing(free, team, at);
                    // A wage no lower than one refused here already is refused too.
                    if failure.is_some() || refused.is_some_and(|(least, _, _)| ask.weekly >= least) {
                        return false;
                    }
                    match desk.test(self, &ask) {
                        Ok(Ok(source)) => {
                            paid = source;
                            true
                        }
                        Ok(Err(because)) => {
                            let (_, first, why) = refused.unwrap_or((0, ask, because));
                            refused = Some((ask.weekly, first, why));
                            false
                        }
                        Err(error) => {
                            failure = Some(error);
                            false
                        }
                    }
                });
                if let Some(error) = failure {
                    return Err(error);
                }
                // Short of a side and none approved: the cheapest who will come.
                let forced = pick.is_none() && refused.is_some() && emergency;
                let pick = if forced {
                    (0..pool.len()).filter(|&i| willing(&pool[i])).min_by(|&a, &b| pool[a].4.total_cmp(&pool[b].4).then(a.cmp(&b)))
                } else {
                    pick
                };
                if let (Some(desk), Some((_, first, because))) = (desk.as_mut(), refused) {
                    match pick {
                        Some(index) if forced => {
                            desk.rule(&self.signing(&pool[index], team, at), Deal::Signing, because, Answer::Emergency)
                        }
                        Some(_) => {}
                        None => desk.rule(&first, Deal::Signing, because, Answer::Refused),
                    }
                }
                let Some(index) = pick else {
                    // Nobody here fills the gap: in a window (or short of a side) the club
                    // signs from outside the league, if it can pay him.
                    let Some(&g) = gaps.first() else { break };
                    if !window && !emergency {
                        break;
                    }
                    let person = (outside..=u8::MAX)
                        .map(|k| contract::joiner_id(true, season, team, k))
                        .find(|id| !state.players.contains_key(id))
                        .expect("fewer than 256 signings a season");
                    outside = (person.0 & 0xff) as u8 + 1;
                    let (player, contract) = self.new_joiner(state, &mut names, person, team, g, at, &standings, 0.0);
                    if bill + f64::from(contract.weekly) > ceiling && !emergency {
                        break;
                    }
                    if let Some(desk) = desk.as_mut() {
                        let ask = Ask { team, person, was: 0, weekly: contract.weekly, until: contract.expires };
                        let source = match desk.test(self, &ask)? {
                            Ok(source) => source,
                            Err(because) => {
                                desk.rule(&ask, Deal::Recruit, because, if emergency { Answer::Emergency } else { Answer::Refused });
                                if !emergency {
                                    break;
                                }
                                Source::Nothing
                            }
                        };
                        desk.take(self, &ask, source)?;
                    }
                    bill += f64::from(contract.weekly);
                    counts[g] += 1;
                    fit[g] += 1;
                    estimates[g].push(player.estimate);
                    estimates[g].sort_unstable_by(|a, b| b.cmp(a));
                    signed_here += 1;
                    created.push((player, contract));
                    continue;
                };
                let free = pool.remove(index);
                let ask = self.signing(&free, team, at);
                let ((person, g, estimate, ..), weekly) = (free, ask.weekly);
                if let Some(desk) = desk.as_mut() {
                    desk.take(self, &ask, if forced { Source::Nothing } else { paid })?;
                }
                if let (Some(papers), Some(room)) = (papers.get(&person), rooms.get_mut(&team)) {
                    room.take(papers);
                }
                signings.push((person, Contract { person, team, signed: at, expires: ask.until, weekly }));
                bill += f64::from(weekly);
                counts[g] += 1;
                fit[g] += 1;
                estimates[g].push(estimate);
                estimates[g].sort_unstable_by(|a, b| b.cmp(a));
                signed_here += 1;
            }
        }
        let state = self.matchday.as_mut().expect("checked");
        let count = signings.len() + created.len();
        for (person, contract) in signings {
            state.move_player(person, contract.team, at)?;
            state.contracts.push(contract);
        }
        for (player, contract) in created {
            state.players.insert(player.id, player);
            state.contracts.push(contract);
        }
        Ok(count)
    }

    /// The deal a free agent in the pool signs with `team` at `at`: at his ask, by the
    /// renewal length rule.
    fn signing(&self, &(person, _, _, age, ask): &(PersonId, usize, u8, f64, f64), team: TeamId, at: SimInstant) -> Ask {
        let unit = self.rng.stream(SUB_CONTRACT, person.0, at.seconds() as u64, contract::RENEWAL_LENGTH).unit(0);
        Ask {
            team,
            person,
            was: 0,
            weekly: contract::weekly(52.0 * ask.max(100.0)),
            until: contract::expiry(at, self.seasons(age, unit)),
        }
    }

    /// A free agent's asking wage at `at`: his last wage (from model 5 his fair wage at the
    /// managed club), less `ASK_DECAY` a week since he became free, to `ASK_FLOOR` off. The
    /// weeks he has been free come second.
    pub(super) fn ask(&self, state: &crate::MatchdayState, person: PersonId, at: SimInstant) -> (f64, f64) {
        let last = state.contracts.iter().filter(|c| c.person == person).max_by_key(|c| c.signed)
            .map_or(0.0, |c| f64::from(c.weekly));
        let last = match (self.standings(at), state.players.get(&person)) {
            (Some(standings), Some(player)) => {
                standings.wage(state.managed_at(at).unwrap_or(state.managed), self.wage_score(player, at))
            }
            _ => last,
        };
        let weeks = state.moves.iter().rev()
            .find(|m| m.person == person && m.to == TeamId::NONE)
            .map_or(0.0, |m| (at.seconds() - m.at.seconds()) as f64 / WEEK as f64);
        (last * (1.0 - (contract::ASK_DECAY * weeks).min(contract::ASK_FLOOR)), weeks)
    }

    /// How a player on `current` sees `weekly`, as the raise `contract::accepts` weighs: up
    /// to model 4 against his wage now; from model 5 against what the assistant would open
    /// with, so his fair wage gets the answer the usual raise did.
    pub(super) fn raise_seen(&self, player: &crate::Player, current: &Contract, role: contract::Role, at: SimInstant, weekly: u32) -> f64 {
        let now = f64::from(current.weekly);
        let Some(standings) = self.standings(at) else { return f64::from(weekly) / now };
        let last_year = (current.expires.seconds() - at.seconds()) as f64 / MONTH <= 12.0;
        let fair = standings.wage(current.team, self.wage_score(player, at));
        contract::raise(self.age_at(player, at), role, last_year, 0) * f64::from(weekly)
            / contract::renewal_wage(now, fair, last_year, 0)
    }

    /// A club's payroll ceiling at `at`, a week's wages: its opening bill with room to
    /// grow, more each season.
    pub(super) fn ceiling(&self, team: TeamId, at: SimInstant) -> f64 {
        let Some((start, _)) = self.contracts_rule() else { return 0.0 };
        let (_, opening) = self.opening_shapes();
        let growth = (1.0 + contract::CEILING_GROWTH)
            .powi(i32::from(super::season_of(at)) - i32::from(super::season_of(start)));
        // Constant money from model 5: only a change of division moves it.
        let growth = self.standings(at).map_or(growth, |standings| standings.growth(team));
        contract::PAYROLL_CEILING * opening.get(&team).copied().unwrap_or(0.0) * growth
    }

    /// The contract `person` is on at `at`: the latest one signed by then that hasn't
    /// expired.
    pub fn contract_at(&self, person: PersonId, at: SimInstant) -> Option<&Contract> {
        let state = self.matchday.as_ref()?;
        state.contracts.iter()
            .filter(|c| c.person == person && c.signed <= at && at < c.expires)
            .max_by_key(|c| c.signed)
            .filter(|c| !self.releases_end_deals() || !state.moves.iter().rev().take_while(|m| m.at > c.signed)
                .any(|m| m.person == person && m.to == TeamId::NONE && m.at <= at))
    }

    /// A player's age at `at`: his age at the career's start plus the time since.
    pub(crate) fn age_at(&self, player: &crate::Player, at: SimInstant) -> f64 {
        let start = self.contracts_rule().map(|(at, _)| at)
            .or(self.development().map(|(at, _)| at))
            .unwrap_or(self.now);
        self.start_age(player) + (at.seconds() - start.seconds()) as f64 / (365.25 * 86_400.0)
    }

    /// Every player without a club now, best estimated first.
    pub fn free_agents(&self) -> Result<Vec<FreeAgentRow>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let mut rows: Vec<FreeAgentRow> = state.players.values()
            .filter(|p| p.team == TeamId::NONE && !self.abroad(p.id))
            .map(|p| {
                let last = state.contracts.iter().filter(|c| c.person == p.id).max_by_key(|c| c.signed);
                let since = state.moves.iter().rev().find(|m| m.person == p.id).map_or(self.now, |m| m.at);
                let age = self.age_at(p, self.now);
                FreeAgentRow {
                    person: p.id,
                    name: p.name.clone(),
                    position: p.position,
                    age,
                    estimate: self.estimate_at(p, self.now),
                    last_club: last.and_then(|c| state.clubs.get(&c.team)).map(|club| club.code.clone()),
                    last_weekly: last.map_or(0, |c| c.weekly),
                    ask: self.ask(state, p.id, self.now).0.round() as u32,
                    since,
                    gone: self.retired(p.id, self.now) || age >= self.retirement_age(p.id)
                        || (self.now.seconds() - since.seconds()) as f64 / WEEK as f64 >= contract::GONE_WEEKS,
                }
            })
            .collect();
        rows.sort_by(|a, b| b.estimate.cmp(&a.estimate).then(a.person.cmp(&b.person)));
        Ok(rows)
    }

    /// Whether players decide when to stop (contracts model 6).
    pub(super) fn players_stop(&self) -> bool {
        self.contracts_rule().is_some_and(|(_, model)| model >= 6)
    }

    /// Those who have said by `at` that they stop at the season's end, until they go on
    /// 1 July.
    pub(super) fn farewells(&self, at: SimInstant) -> BTreeSet<PersonId> {
        let last = SimInstant::from_seconds(at.seconds() - 1);
        let turn = contract::expiry(last, 1);
        self.matchday.iter().flat_map(|state| &state.farewells)
            .filter(|f| f.at <= at && contract::expiry(f.at, 1) == turn)
            .map(|f| f.person).collect()
    }

    /// Whether `person` had retired by `at`: he said he would, and his last spring as a
    /// player was over.
    pub(super) fn retired(&self, person: PersonId, at: SimInstant) -> bool {
        self.matchday.as_ref().is_some_and(|state| {
            state.farewells.iter().any(|f| f.person == person && contract::expiry(f.at, 1) <= at)
        })
    }

    /// On a Monday of the spring (`contract::FAREWELL_WEEKS`) each veteran with a club has
    /// his own day to say whether he plays on (spec 04 §5.20): his age, how much of the
    /// season he has started, a long injury and his ambition decide the chance. No window
    /// is open before he goes, so nobody buys a man who has said it.
    fn say_farewell(&mut self, at: SimInstant, history: &crate::condition::History) {
        let stopping: Vec<PersonId> = self.veterans(at, history).into_iter()
            .filter(|(person, chance, unit)| unit < chance && self.agreement(*person, at).is_none()).map(|(person, ..)| person).collect();
        if stopping.is_empty() {
            return;
        }
        let standing = self.standing_of_players(at);
        let farewells: Vec<contract::Farewell> = stopping.into_iter()
            .map(|person| contract::Farewell { person, at, coach: self.after_playing(person, standing) }).collect();
        if let Some(state) = self.matchday.as_mut() {
            state.farewells.extend(farewells);
        }
    }

    /// The mean and the spread of ability among the players with a club at `at`.
    fn standing_of_players(&self, at: SimInstant) -> (f64, f64) {
        let state = self.matchday.as_ref().expect("a career");
        let all: Vec<f64> = state.players.values().filter(|p| state.team_at(p.id, at) != TeamId::NONE)
            .map(|p| f64::from(p.ability)).collect();
        let n = all.len().max(1) as f64;
        let mean = all.iter().sum::<f64>() / n;
        (mean, (all.iter().map(|a| (a - mean).powi(2)).sum::<f64>() / n).sqrt().max(1.0))
    }

    /// The coach `person` becomes when he stops, if he does (spec 09 §5.16).
    fn after_playing(&self, person: PersonId, (mean, sd): (f64, f64)) -> Option<crate::staff::Coach> {
        let player = self.matchday.as_ref()?.players.get(&person)?;
        let attributes = crate::v2::skills::generate(&self.rng, player, crate::v2::RULES);
        crate::staff::after(&self.rng, &crate::staff::Retiring {
            person,
            keeper: player.position == crate::Position::Goalkeeper,
            leadership: crate::hidden::leadership_z(self.personality(player).leadership),
            decisions: attributes.mental[1],
            standing: (f64::from(player.ability) - mean) / sd,
        })
    }

    /// The veterans whose day it is to say, each with the chance that he stops and the
    /// draw it is held against.
    fn veterans(&self, at: SimInstant, history: &crate::condition::History) -> Vec<(PersonId, f64, f64)> {
        if !self.players_stop() || !is_review(at) {
            return Vec::new();
        }
        let day = at.to_london().date();
        let first = chrono::NaiveDate::from_ymd_opt(day.year(), 3, 1).expect("a date");
        let week = (day - first).num_days().div_euclid(7);
        let Some(week) = usize::try_from(week).ok().filter(|&week| week < contract::FAREWELL_WEEKS) else { return Vec::new() };
        let Some(state) = self.matchday.as_ref() else { return Vec::new() };
        let year = day.year() as u64;
        let theirs: Vec<(&crate::Player, TeamId, f64, f64)> = state.players.values()
            .filter_map(|p| {
                let age = self.age_at(p, at);
                let draws = self.rng.stream(SUB_CONTRACT, p.id.0, year, contract::FAREWELL);
                if age < contract::VETERAN || draws.below(0, contract::FAREWELL_WEEKS) != week {
                    return None;
                }
                let team = state.team_at(p.id, at);
                (team != TeamId::NONE).then(|| (p, team, age, draws.unit(1)))
            }).collect();
        if theirs.is_empty() {
            return Vec::new();
        }
        // The league season so far: each club's matches and each man's starts.
        let season = super::season_of(at);
        let mut matches: BTreeMap<TeamId, u32> = BTreeMap::new();
        let mut starts: BTreeMap<PersonId, u32> = BTreeMap::new();
        for event in self.calendar.iter().filter(|e| e.at < at && super::season_of(e.at) == season) {
            let super::EventKind::Fixture(f) = event.kind else { continue };
            if crate::league::division_of(event.id).is_none() {
                continue;
            }
            let Some(played) = state.played.get(&event.id) else { continue };
            for team in [f.home, f.away] {
                *matches.entry(team).or_default() += 1;
            }
            for person in played.starting([f.home, f.away]).into_iter().flatten() {
                *starts.entry(person).or_default() += 1;
            }
        }
        let year_ago = at.seconds() - 365 * DAY;
        theirs.into_iter().map(|(player, team, age, unit)| {
            let hurt = history.spells(player.id, at, &self.rng).iter().any(|spell| {
                let until = spell.until.min(at).seconds();
                until > year_ago && until - spell.from.seconds() >= contract::HURT_DAYS * DAY
            });
            let veteran = contract::Veteran {
                age,
                position: crate::positions::profile(&self.rng, player).primary,
                started: f64::from(starts.get(&player.id).copied().unwrap_or(0))
                    / f64::from(matches.get(&team).copied().unwrap_or(0).max(1)),
                hurt,
                ambition: self.personality(player).ambition,
            };
            (player.id, contract::retires(&veteran), unit)
        }).collect()
    }

    /// The age a player retires at once he is without a club.
    pub(crate) fn retirement_age(&self, person: PersonId) -> f64 {
        contract::retirement_age(self.rng.stream(SUB_CONTRACT, person.0, 0, contract::RETIREMENT).unit(0))
    }

    /// A club's contracts now (the managed club's by default).
    pub fn contracts(&self, club: Option<&str>) -> Result<ContractsView, WorldError> {
        self.contracts_at(club, self.now)
    }

    /// A club's contracts at `at`: its players then, on the contracts they had then.
    pub fn contracts_at(&self, club: Option<&str>, at: SimInstant) -> Result<ContractsView, WorldError> {
        self.contracts_rule()
            .ok_or_else(|| WorldError::InvalidSeed("this career has no contracts (new --contracts)".into()))?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let team = match club {
            None => state.managed_at(at).unwrap_or(state.managed),
            Some(code) => state.clubs.values()
                .find(|c| c.code.eq_ignore_ascii_case(code))
                .map(|c| c.id)
                .ok_or_else(|| WorldError::InvalidSeed(format!("no club with code {code}")))?,
        };
        let eyes = self.onlooker();
        let stopping = self.farewells(at);
        let mut rows: Vec<ContractRow> = state.players.values()
            .filter(|p| state.team_at(p.id, at) == team)
            .filter_map(|p| {
                let contract = self.contract_at(p.id, at).filter(|c| c.team == team)?;
                Some(ContractRow {
                    person: p.id,
                    name: p.name.clone(),
                    position: p.position,
                    age: self.age_at(p, at),
                    estimate: self.shown(eyes.as_ref(), p, self.estimate_at(p, at)),
                    weekly: contract.weekly,
                    expires: contract.expires,
                    share: 0.0,
                    protected: self.protected_until(p, contract)
                        .filter(|_| self.loan_at(p.id, at).is_none()).map(|day| day.to_string()),
                    stopping: stopping.contains(&p.id),
                })
            })
            .collect();
        let weekly: f64 = rows.iter().map(|r| f64::from(r.weekly)).sum();
        for row in &mut rows {
            row.share = f64::from(row.weekly) / weekly.max(1.0);
        }
        rows.sort_by(|a, b| b.weekly.cmp(&a.weekly).then(a.person.cmp(&b.person)));
        let club = &state.clubs[&team];
        Ok(ContractsView {
            team,
            code: club.code.clone(),
            name: club.name.clone(),
            bill: 52.0 * weekly,
            rows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Systems, v2::career::MatchEngine};

    /// Every player starts with a contract that ends on a 30 June one to five seasons
    /// away, the strongest club has the biggest bill, and the draw is the seed's.
    #[test]
    fn opening_contracts_cover_every_player_and_follow_the_seed() {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let make = || {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, 3, managed, MatchEngine::V2).unwrap();
            Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
            world
        };
        let world = make();
        assert_eq!(world.state_hash(), make().state_hash());
        let state = world.matchday().unwrap();
        assert_eq!(state.contracts.len(), state.players.len());
        let first = contract::expiry(world.now(), 1);
        let last = contract::expiry(world.now(), 5);
        for player in state.players.values() {
            let c = world.contract_at(player.id, world.now()).unwrap();
            assert_eq!(c.team, player.team);
            assert!(c.expires >= first && c.expires <= last);
            assert!(c.weekly >= 100);
        }
        let bills: Vec<(f64, String)> = state.clubs.values()
            .map(|club| {
                let view = world.contracts(Some(&club.code)).unwrap();
                (view.bill, club.code.clone())
            })
            .collect();
        let top = bills.iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        let low = bills.iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        assert!(top.0 > 3.0 * low.0, "{bills:?}");
        // A career without the rule has no contracts and keeps its hash.
        let mut plain = World::new_league(crate::PREMIER_LEAGUE, 3, managed, MatchEngine::V2).unwrap();
        Systems::new_career(MatchEngine::V2).enable(&mut plain).unwrap();
        assert!(plain.matchday().unwrap().contracts.is_empty());
        assert!(plain.contracts(None).is_err());
    }

    /// A club left with one keeper under a ban signs the one more a side needs, and nobody
    /// else (cases model 2); in model 1 it signs nobody until the ban is over.
    #[test]
    fn a_ban_leaves_a_club_only_what_its_side_lacks() {
        for (model, signed) in [(1, [0, 1]), (2, [1, 0])] {
            banned_club_signs(model, signed);
        }
    }

    fn banned_club_signs(model: u8, signed: [usize; 2]) {
        let managed = TeamId(102);
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 3, managed, MatchEngine::V2).unwrap();
        Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        let state = world.matchday().unwrap();
        let team = *state.clubs.keys().find(|&&team| team != managed).unwrap();
        let keepers: Vec<_> = state.players.values()
            .filter(|p| p.team == team && p.position == Position::Goalkeeper).map(|p| p.id).collect();
        let cases = serde_json::json!([{
            "id": 1, "club": state.clubs[&team].code,
            "events": [
                {"at": "2026-09-09T12:00:00Z", "decision": "upheld"},
                {"at": "2026-09-10T12:00:00Z", "decision": {"registration_ban": {"days": 7, "renewals": false}}},
                {"at": "2026-09-11T12:00:00Z", "decision": "appeal"},
                {"at": "2026-09-12T12:00:00Z", "decision": "stay"},
                {"at": "2026-09-14T12:00:00Z", "decision": "affirm"}
            ]
        }]);
        world.seed_cases(serde_json::from_value(cases).unwrap()).unwrap();
        if model == 1 {
            let rows = world.rules.rows().iter().filter(|row| !matches!(row.payload, RulePayload::Cases { .. }));
            world.rules = crate::RuleSet::new(rows.copied().collect()).unwrap();
        }
        assert_eq!(world.cases_model(), model);
        for &id in &keepers[1..] {
            world.move_player(id, managed).unwrap();
        }
        let day = |d| format!("2026-09-{d}T12:00:00Z").parse::<SimInstant>().unwrap();
        assert_eq!(world.registration_block(team, day(11), contract::OfferKind::Renew), None);
        assert_eq!(world.registration_block(team, day(11), contract::OfferKind::Sign), Some(1));
        assert_eq!(world.registration_block(team, day(12), contract::OfferKind::Sign), None);
        for (d, signed) in [14, 17].into_iter().zip(signed) {
            assert_eq!(world.sign_free_agents(day(d), false, &world.history(), &mut None).unwrap(), signed, "{model}: {d}");
        }
        let joined: Vec<_> = world.matchday().unwrap().players.values().filter(|p| p.team == team && p.joined.is_some()).collect();
        assert!(joined.len() == 1 && joined[0].position == Position::Goalkeeper);
    }

    /// A club left with one keeper and nobody free to sign goes outside the league, window
    /// or not: a
    /// generated keeper joins on a contract, by an id that marks him, and squads check.
    #[test]
    fn a_club_short_of_keepers_signs_one_from_outside() {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 3, managed, MatchEngine::V2).unwrap();
        Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        let state = world.matchday().unwrap();
        let mut teams = state.clubs.keys().copied();
        let (short, other) = (teams.next().unwrap(), teams.next().unwrap());
        let keepers: Vec<PersonId> = state.players.values()
            .filter(|p| p.team == short && p.position == Position::Goalkeeper)
            .map(|p| p.id)
            .collect();
        for &keeper in &keepers[1..] {
            world.move_player(keeper, other).unwrap();
        }
        let at = world.now();
        // Out of the window too: a club below two keepers signs whenever it must.
        assert_eq!(world.sign_free_agents(at, false, &world.history(), &mut None).unwrap(), 1);
        let state = world.matchday().unwrap();
        let signed: Vec<_> = state.players.values().filter(|p| p.joined.is_some()).collect();
        assert_eq!(signed.len(), 1);
        let keeper = signed[0];
        assert_eq!((keeper.team, keeper.position), (short, Position::Goalkeeper));
        assert_eq!(contract::joined_from_outside(keeper.id), Some(true));
        assert_eq!(state.team_at(keeper.id, SimInstant::from_seconds(at.seconds() - 1)), TeamId::NONE);
        let deal = world.contract_at(keeper.id, at).unwrap();
        assert!(deal.team == short && deal.expires > at && deal.weekly > 0);
        let age = world.age_at(keeper, at);
        assert!((20.0..31.0).contains(&age), "{age}");
        world.check().unwrap();
    }

    /// A club with two keepers, one of them injured for months, is short of a keeper from
    /// model 4 and signs one; model 3 counts two heads and signs nobody. A keeper due
    /// back inside `AVAILABLE_DAYS` still counts under model 4.
    #[test]
    fn a_club_whose_second_keeper_is_out_for_months_signs_one_from_model_4() {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let signed = |model: u8, days: u16| {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, 3, managed, MatchEngine::V2).unwrap();
            Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
            world.enable_contracts_model(model).unwrap();
            let state = world.matchday().unwrap();
            let mut teams = state.clubs.keys().copied().filter(|&t| t != managed);
            let (short, other) = (teams.next().unwrap(), teams.next().unwrap());
            let keepers: Vec<PersonId> = state.players.values()
                .filter(|p| p.team == short && p.position == Position::Goalkeeper)
                .map(|p| p.id)
                .collect();
            assert!(keepers.len() >= 2);
            for &keeper in &keepers[2..] {
                world.move_player(keeper, other).unwrap();
            }
            // The second keeper was hurt in a match three days ago, out for `days`.
            let kickoff = SimInstant::from_seconds(world.now().seconds() - 3 * DAY);
            let mut history = world.take_history();
            history.record(kickoff, &crate::PlayedFixture {
                appearances: Vec::new(),
                shots: Vec::new(),
                substitutions: Vec::new(),
                injuries: vec![crate::Injury {
                    person: keepers[1],
                    second: 600,
                    kind: crate::InjuryKind::Knee,
                    days,
                    removed: true,
                }],
                v2: None,
            }, world.rng());
            let at = world.now();
            assert!(!contract::window_open(at));
            let count = world.sign_free_agents(at, false, &history, &mut None).unwrap();
            let state = world.matchday().unwrap();
            let joined: Vec<_> = state.players.values().filter(|p| p.joined.is_some()).collect();
            assert_eq!(joined.len(), count);
            for player in &joined {
                assert_eq!((player.team, player.position), (short, Position::Goalkeeper));
            }
            world.check().unwrap();
            count
        };
        assert_eq!(signed(3, 120), 0, "model 3 counts heads");
        assert_eq!(signed(4, 120), 1, "model 4 counts the keepers available");
        assert_eq!(signed(4, 10), 0, "a keeper back within the horizon still counts");
    }

    /// Model 2 through a whole season: clubs renew some contracts and the rest end at
    /// the season's turn, leaving free agents; every match still checks, and watching
    /// every stop ends in the same place as skipping to full time.
    #[test]
    fn renewals_and_expiry_play_the_same_however_the_season_is_advanced() {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        // Without sackings: under board model 3 this seed's board sacks the manager in
        // March, and the checks below read the managed club's last match.
        let make = || {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, 5, managed, MatchEngine::V2).unwrap();
            Systems { contracts: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
            world
        };
        let mut skipped = make();
        let start = skipped.now();
        let opening = skipped.matchday().unwrap().players.clone();
        crate::calibration::play_out(&mut skipped, crate::WorkerCount::ONE).unwrap();
        let mut watched = make();
        while !watched.season_ended() {
            if let Some(view) = watched.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                watched.submit_lineup(fixture.id, lineup).unwrap();
            }
            watched.advance(crate::Until::NextStop, "4".parse().unwrap()).unwrap();
        }
        assert_eq!(watched.state_hash(), skipped.state_hash());
        skipped.check().unwrap();
        let state = skipped.matchday().unwrap();
        let renewed = state.contracts.iter().filter(|c| c.signed > start).count();
        let free: Vec<_> = state.players.values().filter(|p| p.team == TeamId::NONE).collect();
        assert!(renewed > 100 && !free.is_empty(), "{renewed} renewals, {} free", free.len());
        for player in &free {
            assert!(skipped.contract_at(player.id, skipped.now()).is_none());
        }
        // Every player still at a club is under contract into next season.
        for player in state.players.values().filter(|p| p.team != TeamId::NONE) {
            assert_eq!(skipped.contract_at(player.id, skipped.now()).map(|c| c.team), Some(player.team));
        }
        // The last match's report names each player's club at its kick-off, even for
        // players whose contracts have since run out.
        let view = skipped.matchday_view().unwrap().unwrap();
        let last = view.last_match.expect("the season's last match");
        let teams = [last.fixture.home, last.fixture.away];
        assert!(last.substitutions.iter().all(|change| teams.contains(&change.team)));
        assert!(last.report.cards.iter().all(|card| teams.contains(&card.team)));
        assert!(last.report.injuries.iter().all(|injury| teams.contains(&injury.team)));
        // A graduate's morale starts when he joins: no request from before he existed.
        let history = skipped.history();
        for &team in state.clubs.keys() {
            let (start, inputs) = skipped.morale_inputs_at(state, team, skipped.now(), &history);
            for input in inputs.iter().filter(|input| input.player.joined.is_some()) {
                let joined = input.player.joined.unwrap().at;
                let replay = input.replay(skipped.rng(), start, skipped.now());
                assert!(replay.requests.iter().all(|request| request.made >= joined), "{:?}", input.player.id);
            }
        }
        // A reload: the store keeps each opening player as he started, and each joiner as
        // he joined; development replays from them to where play left them.
        let joiners = state.players.values().filter(|p| p.joined.is_some()).count();
        let mut stored = state.clone();
        for (id, player) in &mut stored.players {
            *player = match player.joined {
                None => crate::Player { team: player.team, origin: player.origin, ..opening[id].clone() },
                Some(joined) => crate::Player {
                    ability: joined.ability,
                    estimate: joined.estimate,
                    estimated_at: joined.at,
                    seeded: None,
                    ..player.clone()
                },
            };
        }
        let reloaded = World::restore(
            skipped.seed(),
            skipped.now(),
            skipped.calendar().iter().filter(|e| e.id.0 < super::super::RULE_EVENT_BASE).copied().collect(),
            skipped.rules().rows().to_vec(),
            skipped.results().clone(),
            Some(stored),
        ).unwrap();
        // (Compared as JSON: a world built in memory lacks the rule events a restore adds.)
        assert!(joiners > 0, "the season turn brings in the academies' graduates");
        assert_eq!(
            serde_json::to_string(reloaded.matchday().unwrap()).unwrap(),
            serde_json::to_string(state).unwrap(),
        );
        assert_eq!(
            serde_json::to_string(&reloaded.squad_attributes(None).unwrap()).unwrap(),
            serde_json::to_string(&skipped.squad_attributes(None).unwrap()).unwrap(),
        );
    }

    /// The veterans' spring over two seasons: each says once at most, on a Monday of March
    /// or April; the number who stop is what the draws' chances allow; and on 1 July every
    /// one of them leaves, unpaid from then on, and no club signs him again.
    #[test]
    #[ignore = "two seasons, in release"]
    fn veterans_say_so_in_spring_and_go_in_july() {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let (mut said, mut mean, mut variance) = (0.0, 0.0, 0.0);
        for seed in 1..=3 {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2).unwrap();
            Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
            for season in 0..2 {
                if season > 0 {
                    world.advance(crate::Until::FullTime, crate::WorkerCount::all()).unwrap();
                }
                let before = world.matchday().unwrap().farewells.len();
                crate::calibration::play_out(&mut world, crate::WorkerCount::all()).unwrap();
                let state = world.matchday().unwrap();
                let year = world.now().to_london().date().year();
                let now = &state.farewells[before..];
                let people: BTreeSet<PersonId> = now.iter().map(|f| f.person).collect();
                assert_eq!(people.len(), now.len());
                for f in now {
                    let day = f.at.to_london().date();
                    assert!(is_review(f.at) && day.year() == year && (3..=4).contains(&day.month()), "{day}");
                    let player = &state.players[&f.person];
                    assert!(world.age_at(player, f.at) >= contract::VETERAN);
                    // He was somebody's that day, and is nobody's from 1 July.
                    assert!(state.team_at(f.person, f.at) != TeamId::NONE);
                    assert_eq!((player.team, world.contract_at(f.person, world.now())), (TeamId::NONE, None));
                    assert!(!state.contracts.iter().any(|c| c.person == f.person && c.signed >= f.at));
                }
                // Every veteran's chance as he had it, from the saved season.
                let history = world.history();
                let first = SimInstant::from_seconds(crate::calendar::instant(
                    chrono::NaiveDate::from_ymd_opt(year, 3, 1).unwrap().and_hms_opt(0, 0, 0).unwrap()).seconds() - 1);
                let mut monday = next_review(first);
                for _ in 0..contract::FAREWELL_WEEKS {
                    for (_, chance, _) in world.veterans(monday, &history) {
                        mean += chance;
                        variance += chance * (1.0 - chance);
                    }
                    monday = next_review(monday);
                }
                said += now.len() as f64;
                for earlier in &state.farewells[..before] {
                    assert_eq!(state.players[&earlier.person].team, TeamId::NONE);
                    assert!(world.free_agents().unwrap().iter().filter(|r| r.person == earlier.person).all(|r| r.gone));
                }
            }
        }
        assert!(mean > 5.0 && (said - mean).abs() < 4.0 * f64::sqrt(variance), "{said} of {mean:.1} expected");
    }

    /// The veterans over a career (`PACK`, `SEASONS`, `SEED`, `MODEL`): how old squads are,
    /// who plays, and how old players are when they stop playing here.
    #[test]
    #[ignore = "diagnostic"]
    fn diag_veterans() {
        let number = |name: &str, usual: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(usual);
        let pack = std::env::var("PACK").unwrap_or_else(|_| "england".into());
        let managed = crate::league_clubs(&pack).unwrap()[0].id;
        let mut world = World::new_league(&pack, number("SEED", 1), managed, MatchEngine::V2).unwrap();
        Systems { development: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        world.enable_contracts_model(number("MODEL", contract::MODEL.into()) as u8).unwrap();
        let share = |list: &[(f64, f64)], from: f64| {
            100.0 * list.iter().filter(|(age, _)| *age >= from).map(|(_, w)| w).sum::<f64>() / list.iter().map(|(_, w)| w).sum::<f64>().max(1.0)
        };
        let mut last: Vec<(f64, f64)> = Vec::new();
        // Minutes in the top division by age on 1 August, as the real shares are counted.
        let seasons = number("SEASONS", 10);
        let mut top: Vec<(f64, f64)> = Vec::new();
        for season in 0..seasons {
            if season > 0 {
                world.advance(crate::Until::FullTime, crate::WorkerCount::all()).unwrap();
            }
            let start = world.now();
            crate::calibration::play_out(&mut world, crate::WorkerCount::all()).unwrap();
            let state = world.matchday().unwrap();
            let mut minutes: BTreeMap<PersonId, f64> = BTreeMap::new();
            let august = crate::calendar::instant(chrono::NaiveDate::from_ymd_opt(start.to_london().year(), 8, 1).unwrap().and_hms_opt(0, 0, 0).unwrap());
            let mut now_top = Vec::new();
            for event in world.calendar().iter().filter(|e| e.at > start) {
                for a in state.played.get(&event.id).iter().flat_map(|p| &p.appearances) {
                    *minutes.entry(a.person).or_default() += f64::from(a.minutes);
                    if crate::league::division_of(event.id) == Some(1) {
                        now_top.push((world.age_at(&state.players[&a.person], august), f64::from(a.minutes)));
                    }
                }
            }
            // How good the clubs of the first two divisions are, and their best fourteens.
            let mut squads: BTreeMap<TeamId, Vec<f64>> = BTreeMap::new();
            for p in state.players.values() {
                squads.entry(state.team_at(p.id, start)).or_default().push(f64::from(world.estimate_at(p, start)));
            }
            squads.remove(&TeamId::NONE);
            let heads = squads.values().map(Vec::len).sum::<usize>() as f64;
            let all = squads.values().flatten().sum::<f64>() / heads;
            let clubs = squads.len() as f64;
            let best = squads.values_mut().map(|s| {
                s.sort_unstable_by(|a, b| b.total_cmp(a));
                s.iter().take(14).sum::<f64>() / 14.0
            }).sum::<f64>() / clubs;
            println!("{:.1} men a club at {all:.2}, best fourteens {best:.2}", heads / clubs);
            let ages = |list: &[(f64, f64)]| [21.0, 24.0, 27.0, 30.0, 33.0, 35.0, 37.0].map(|a| format!("{a}+ {:.1}", share(list, a))).join(" ");
            println!("top division minutes, %: {}", ages(&now_top));
            if 2 * season >= seasons {
                top.append(&mut now_top);
                println!("second half so far: {}", ages(&top));
            }
            let played: Vec<(f64, f64)> = minutes.iter().map(|(p, &m)| (world.age_at(&state.players[p], start), m)).collect();
            let squads: Vec<(f64, f64)> = state.players.values()
                .filter(|p| state.team_at(p.id, start) != TeamId::NONE).map(|p| (world.age_at(p, start), 1.0)).collect();
            let gone: Vec<(f64, f64)> = state.farewells.iter().filter(|f| f.at > start)
                .map(|f| (world.age_at(&state.players[&f.person], f.at), 1.0)).collect();
            println!(
                "season {season}: squads 30+ {:.1}% 33+ {:.1}% 35+ {:.1}% 37+ {:.1}%; minutes 30+ {:.1}% 33+ {:.1}% 35+ {:.1}% 37+ {:.1}%; {} stopped",
                share(&squads, 30.0), share(&squads, 33.0), share(&squads, 35.0), share(&squads, 37.0),
                share(&played, 30.0), share(&played, 33.0), share(&played, 35.0), share(&played, 37.0), gone.len(),
            );
            last.extend(gone);
        }
        // Everyone past 30 who has left for good: his last day with a club.
        let state = world.matchday().unwrap();
        let mut ends: Vec<f64> = state.players.values().filter(|p| p.team == TeamId::NONE)
            .filter_map(|p| Some(world.age_at(p, state.moves.iter().rev().find(|m| m.person == p.id)?.at)))
            .filter(|&age| age >= 30.0).collect();
        ends.sort_by(f64::total_cmp);
        let at = |q: f64| ends[((ends.len() - 1) as f64 * q) as usize];
        println!("{} left for good past 30: at {:.1}, {:.1}, {:.1}, {:.1}, {:.1} (10, 25, 50, 75, 90%), {} of them by their own choice at {:.1} on average",
            ends.len(), at(0.1), at(0.25), at(0.5), at(0.75), at(0.9), last.len(),
            last.iter().map(|l| l.0).sum::<f64>() / last.len().max(1) as f64);
    }

    /// Measure model 2 over one season a seed (`N` seeds, default 4; `SQUADS` unset):
    /// the share of expiring first-team contracts renewed (spec 06's 55-70%), new
    /// contracts' length (3.0-3.8 years) and median uplift (+5-25%), and departures.
    #[test]
    #[ignore = "diagnostic: cargo test -p sim-core --release diag_contract_renewals -- --ignored --nocapture"]
    fn diag_contract_renewals() {
        let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(4);
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let (mut expiring, mut renewed) = ([0u32; 3], [0u32; 3]);
        let (mut lengths, mut uplifts, mut leaving) = (Vec::new(), Vec::new(), 0usize);
        for seed in 1..=n {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2).unwrap();
            Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
            let start = world.now();
            let state = world.matchday().unwrap();
            let mut roles = BTreeMap::new();
            for team in state.clubs.keys() {
                let mut squad: Vec<_> = state.players.values().filter(|p| p.team == *team).collect();
                squad.sort_by(|a, b| b.estimate.cmp(&a.estimate).then(a.id.cmp(&b.id)));
                for (rank, p) in squad.iter().enumerate() {
                    roles.insert(p.id, contract::Role::of(rank));
                }
            }
            crate::calibration::play_out(&mut world, crate::WorkerCount::ONE).unwrap();
            let end = world.now();
            let state = world.matchday().unwrap();
            for c in state.contracts.iter().filter(|c| c.signed == start && c.expires <= end) {
                let role = roles[&c.person] as usize;
                expiring[role] += 1;
                if state.contracts.iter().any(|r| r.person == c.person && r.signed > start && r.team == c.team) {
                    renewed[role] += 1;
                }
            }
            // Renewals only: graduates' and signings' first deals have no predecessor here.
            for r in state.contracts.iter().filter(|c| c.signed > start) {
                let Some(old) = state.contracts.iter()
                    .filter(|c| c.person == r.person && c.team == r.team && c.signed < r.signed)
                    .max_by_key(|c| c.signed)
                else {
                    continue;
                };
                lengths.push((r.expires.seconds() - r.signed.seconds()) as f64 / (365.25 * 86_400.0));
                uplifts.push(f64::from(r.weekly) / f64::from(old.weekly) - 1.0);
            }
            leaving += state.players.values().filter(|p| p.team == TeamId::NONE).count();
            world.check().unwrap();
        }
        uplifts.sort_by(f64::total_cmp);
        let first_team = f64::from(renewed[0] + renewed[1]) / f64::from((expiring[0] + expiring[1]).max(1));
        println!("expiring first/rotation/reserve {expiring:?}, renewed {renewed:?}");
        println!("first-team renewed {first_team:.3} (spec 06: 0.55-0.70)");
        println!("renewals {}, mean length {:.2} years (3.0-3.8), median uplift {:+.3} (+0.05-0.25)",
            lengths.len(), lengths.iter().sum::<f64>() / lengths.len().max(1) as f64,
            uplifts.get(uplifts.len() / 2).copied().unwrap_or(0.0));
        println!("free agents at the season's end: {:.1} a season", leaving as f64 / n as f64);
    }

    fn position_code(p: Position) -> &'static str {
        match p { Position::Goalkeeper => "GK", Position::Defender => "DEF", Position::Midfielder => "MID", Position::Forward => "FWD" }
    }

    /// Contracts over whole careers (`N` seeds, default 2; `SEASONS`, default 3): each
    /// season's renewals, departures and signings, the free agents left unsigned, and
    /// the squads at every kick-off (spec 06 §6.7: two keepers and fourteen outfielders,
    /// and no unfieldable fixture).
    #[test]
    #[ignore = "diagnostic: cargo test -p sim-core --release diag_contracts_career -- --ignored --nocapture"]
    fn diag_contracts_career() {
        let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
        let seasons: u32 = std::env::var("SEASONS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        for seed in 1..=n {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2).unwrap();
            Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
            for season in 0..seasons {
                if season > 0 {
                    world.advance(crate::Until::FullTime, crate::WorkerCount::ONE).unwrap();
                }
                let (start, contracts, moves) = {
                    let state = world.matchday().unwrap();
                    (world.now(), state.contracts.len(), state.moves.len())
                };
                crate::calibration::play_out(&mut world, crate::WorkerCount::ONE).unwrap();
                world.check().unwrap();
                let state = world.matchday().unwrap();
                let new_moves = &state.moves[moves..];
                let signed = new_moves.iter().filter(|m| m.to != TeamId::NONE).count();
                let left = new_moves.iter().filter(|m| m.to == TeamId::NONE).count();
                let renewed = state.contracts[contracts..].iter()
                    .filter(|r| state.contracts.iter().any(|c| c.person == r.person && c.team == r.team && c.signed < r.signed))
                    .count();
                let joined_now = |outside: bool| state.players.values()
                    .filter(|p| p.joined.is_some_and(|j| j.at > start) && contract::joined_from_outside(p.id) == Some(outside))
                    .count();
                let (graduates, outsiders) = (joined_now(false), joined_now(true));
                let (mut smallest, mut largest, mut fewest_keepers, mut short) = (usize::MAX, 0, usize::MAX, 0);
                for event in world.calendar().iter().filter(|e| e.at > start && e.at <= world.now()) {
                    if let crate::EventKind::Fixture(fixture) = event.kind {
                        let at = crate::world::kickoff(event.at);
                        for team in [fixture.home, fixture.away] {
                            let squad: Vec<_> = state.players.values().filter(|p| state.team_at(p.id, at) == team).collect();
                            let keepers = squad.iter().filter(|p| p.position == Position::Goalkeeper).count();
                            smallest = smallest.min(squad.len());
                            largest = largest.max(squad.len());
                            fewest_keepers = fewest_keepers.min(keepers);
                            short += usize::from(keepers < 2 || squad.len() - keepers < 14);
                        }
                    }
                }
                let free = world.free_agents().unwrap();
                let unsigned = free.iter().filter(|f| !f.gone).count();
                if std::env::var("BILLS").is_ok() {
                    let (start_rule, _) = world.contracts_rule().unwrap();
                    for team in state.clubs.keys() {
                        let opening: f64 = state.contracts.iter().filter(|c| c.signed == start_rule && c.team == *team).map(|c| f64::from(c.weekly)).sum();
                        let view = world.contracts(Some(&state.clubs[team].code)).unwrap();
                        let size = view.rows.len();
                        println!("  {} squad {size} bill {:.2} of opening", state.clubs[team].code, view.bill / 52.0 / opening);
                    }
                    let asks: Vec<String> = free.iter().filter(|f| !f.gone).take(12).map(|f| format!("{}:{}:{}", f.estimate, f.last_weekly / 1000, position_code(f.position))).collect();
                    println!("  free (est:£k:pos) {}", asks.join(" "));
                }
                println!(
                    "seed {seed} season {season}: renewed {renewed}, left {left}, signed {signed}, graduates {graduates}, from outside {outsiders}; free agents {unsigned} (+{} gone); squads {smallest}-{largest}, fewest keepers {fewest_keepers}, short sides {short}",
                    free.len() - unsigned
                );
            }
        }
    }
}


#[cfg(test)]
mod seasons {
    use super::*;
    use crate::{Systems, v2::career::MatchEngine};

    /// PLAN's continuous check (M4a exit, contracts part) and its squad-viability alarms:
    /// three seasons with every system on. At each kick-off it counts each club's keepers
    /// and outfielders not injured or suspended (before the staff rush anyone back):
    /// a club below one keeper or thirteen outfielders needed the rush, and a club below
    /// two eligible keepers for more than 14 days is flagged. It also follows the managed
    /// club's first-choice keeper whose contract runs out soonest through the rollover.
    /// `ASSISTANT=off` takes the managed club's contracts away from the assistant and
    /// makes no offers. `N` seeds, `SEASONS` seasons, `MODEL` the contracts model
    /// (default `contract::MODEL`). Each season also counts the clubs' signings: free
    /// agents signed and players joined from outside the league.
    #[test]
    #[ignore]
    fn diag_contracts_three_seasons() {
        let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        let seasons: u32 = std::env::var("SEASONS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        let model: u8 = std::env::var("MODEL").ok().and_then(|v| v.parse().ok()).unwrap_or(contract::MODEL);
        let manual = std::env::var("ASSISTANT").is_ok_and(|v| v == "off");
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        for seed in 1..=n {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2).unwrap();
            Systems { development: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
            world.enable_contracts_model(model).unwrap();
            if manual {
                world.set_contract_assistant(false).unwrap();
            }
            for season in 0..seasons {
                if season > 0 {
                    world.advance(crate::Until::FullTime, crate::WorkerCount::ONE).unwrap();
                }
                let start = world.now();
                let moves = world.matchday().unwrap().moves.len();
                // The managed club's first-choice keeper, and when his deal ends.
                let keeper = {
                    let state = world.matchday().unwrap();
                    let mut keepers: Vec<_> = state.players.values()
                        .filter(|p| p.team == state.managed && p.position == Position::Goalkeeper)
                        .collect();
                    keepers.sort_by(|a, b| world.estimate_at(b, start).cmp(&world.estimate_at(a, start)).then(a.id.cmp(&b.id)));
                    keepers.first().map(|k| (k.id, k.name.clone(), world.contract_at(k.id, start).map(|c| c.expires)))
                };
                let mut failure = None;
                while !world.season_ended() {
                    let view = match world.matchday_view() { Ok(view) => view, Err(e) => { failure = Some(format!("view: {e}")); break } };
                    if let Some(view) = view
                        && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                        && view.at_deadline
                        && !view.sheet_submitted
                        && let Err(e) = world.submit_lineup(fixture.id, lineup)
                    {
                        failure = Some(format!("submit: {e}"));
                        break;
                    }
                    if let Err(e) = world.advance(crate::Until::FullTime, crate::WorkerCount::ONE) {
                        failure = Some(format!("advance: {e}"));
                        break;
                    }
                }
                if let Some(error) = failure {
                    let state = world.matchday().unwrap();
                    let squad: Vec<_> = state.players.values().filter(|p| p.team == state.managed).collect();
                    let keepers = squad.iter().filter(|p| p.position == Position::Goalkeeper).count();
                    panic!("{error} at {}: managed squad {} ({keepers} keepers)", world.now(), squad.len());
                }
                world.check().unwrap();
                let state = world.matchday().unwrap();
                let history = world.history();
                let (mut fixtures, mut rushed_keeper, mut rushed_outfield) = (0, 0, 0);
                let mut short_since: BTreeMap<TeamId, SimInstant> = BTreeMap::new();
                let mut flagged: Vec<(String, i64)> = Vec::new();
                let mut goals = 0u32;
                for event in world.calendar().iter().filter(|e| e.at > start && e.at <= world.now()) {
                    let crate::EventKind::Fixture(fixture) = event.kind else { continue };
                    let Some(played) = state.played.get(&event.id) else { continue };
                    fixtures += 1;
                    goals += played.shots.iter().filter(|s| s.goal).count() as u32;
                    let at = crate::world::kickoff(event.at);
                    for team in [fixture.home, fixture.away] {
                        let banned = history.suspended(team, at);
                        let (mut keepers, mut outfield) = (0, 0);
                        for p in state.players.values().filter(|p| state.team_at(p.id, at) == team) {
                            let hurt = history.spells(p.id, at, world.rng()).iter().any(|s| s.from <= at && s.covers(at));
                            if hurt || banned.contains_key(&p.id) {
                                continue;
                            }
                            if p.position == Position::Goalkeeper { keepers += 1 } else { outfield += 1 }
                        }
                        rushed_keeper += usize::from(keepers < 1);
                        rushed_outfield += usize::from(outfield < 13);
                        if keepers < 2 {
                            short_since.entry(team).or_insert(at);
                        } else if let Some(since) = short_since.remove(&team) {
                            let days = (at.seconds() - since.seconds()) / 86_400;
                            if days > 14 {
                                flagged.push((state.clubs[&team].code.clone(), days));
                            }
                        }
                    }
                }
                let keeper_line = keeper.map_or_else(|| "no keeper".to_string(), |(id, name, expires)| {
                    let now = world.now();
                    let after = state.players.get(&id).map(|p| p.team);
                    let fate = match after {
                        Some(team) if team == state.managed => match world.contract_at(id, now) {
                            Some(c) if Some(c.expires) != expires => "renewed".to_string(),
                            Some(_) => "under contract".to_string(),
                            None => "at the club without a contract".to_string(),
                        },
                        Some(TeamId::NONE) => "left as a free agent".to_string(),
                        Some(team) => format!("signed by {}", state.clubs[&team].code),
                        None => "gone".to_string(),
                    };
                    let keepers = state.players.values()
                        .filter(|p| p.team == state.managed && p.position == Position::Goalkeeper)
                        .count();
                    format!(
                        "first-choice keeper {name} (deal to {}) {fate}; {keepers} keepers after the rollover",
                        expires.map_or_else(|| "-".to_string(), |e| contract::last_day(e).to_london().date().to_string()),
                    )
                });
                let signed = state.moves[moves..].iter().filter(|m| m.to != TeamId::NONE).count();
                let outsiders = state.players.values()
                    .filter(|p| p.joined.is_some_and(|j| j.at > start) && contract::joined_from_outside(p.id) == Some(true))
                    .count();
                println!(
                    "seed {seed} season {season}: {fixtures} fixtures, {:.2} goals a match; rushes keeper {rushed_keeper}, outfield {rushed_outfield}; under two keepers > 14 days {flagged:?}; signed {signed}, from outside {outsiders}; {keeper_line}",
                    f64::from(goals) / f64::from(fixtures.max(1)),
                );
            }
        }
    }
}
