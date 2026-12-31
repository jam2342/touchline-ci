//! M4b, spec 07 §6.7. A simulated case is a dated sequence of public decisions.
//! Replaying a decision replaces the previous order for that case, so a variation from
//! ten to six restores four points while the table they came off is still open.
//!
//! A case may run over any number of seasons. A club's table closes to it at its last
//! league kick-off: an order made later comes off its next season, in whatever division
//! it then plays, and nothing goes back on a finished table (`planning/rules/cases.md`).
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{DomainEvent, DomainEventKind, EventId, EventKind, World, WorldError, kickoff, rule_event, season_of};
use crate::appeal::{self, Appeal, Order};
use crate::rng::WorldRng;
use crate::{RuleId, RulePayload, RuleRow, RuleSet, SimInstant, Standing, TeamId};

/// The rules new case careers run under. In model 1, whose careers have no `Cases` rule,
/// every appeal is settled before the club's last match of the opening season, a banned
/// club signs nobody at all, and a ban does not stop it calling a player back from loan.
pub const MODEL: u8 = 2;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Decision {
    Upheld,
    Dismissed,
    Deduct(u8),
    /// Points named for the season after the one they are ordered in.
    DeductNext(u8),
    RegistrationBan { days: u16, renewals: bool },
    Appeal,
    Stay,
    Affirm,
    Vary(u8),
    Vacate,
    Remit,
    StayRefused,
    /// The club drops its appeal and the order stands.
    Withdraw,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseInput {
    id: u32,
    club: String,
    events: Vec<DatedDecision>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DatedDecision {
    at: String,
    decision: Decision,
}

#[derive(Clone, Copy, Debug)]
pub struct CaseEvent {
    pub id: u32,
    pub team: TeamId,
    pub at: SimInstant,
    pub decision: Decision,
    /// Net points removed by this case, after this decision.
    pub deduction: u8,
    /// The first season whose table they may come off: 0 for the one being played.
    pub from: u16,
    /// End (exclusive) and whether renewals are covered, after this decision.
    pub registration_ban: Option<(SimInstant, bool)>,
}

/// What a case takes off a club in one season's table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CasePoints {
    pub case: u32,
    pub team: TeamId,
    pub season: u16,
    pub points: u8,
}

/// The manager's filing, and the first and last days a decision can come on.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppealReceipt {
    pub case: u32,
    pub at: SimInstant,
    pub stay: bool,
    pub withdrawn: bool,
    pub first: SimInstant,
    pub last: SimInstant,
}

#[derive(Clone, Copy, Default)]
enum Stage {
    #[default]
    Finding,
    Reserved,
    Ordered(Order, SimInstant),
    Appealed(Order, bool),
    Closed(Option<Order>),
}

impl Stage {
    fn decide(self, decision: Decision, at: SimInstant) -> Option<Self> {
        use Decision::*;
        use Stage::*;
        match (self, decision) {
            (Finding, Upheld) => Some(Reserved),
            (Finding, Dismissed) => Some(Closed(None)),
            (Reserved, Deduct(points @ 1..)) => Some(Ordered(Order::Points { points, from: 0 }, at)),
            (Reserved, DeductNext(points @ 1..)) => {
                Some(Ordered(Order::Points { points, from: season_of(at) + 1 }, at))
            }
            (Reserved, RegistrationBan { days: days @ 1.., renewals }) => {
                let end = at.seconds().checked_add(i64::from(days) * 86_400)?;
                let until = SimInstant::from_seconds(end);
                Some(Ordered(Order::Ban { until, renewals }, at))
            }
            (Ordered(order, served), Appeal) if at.seconds().abs_diff(served.seconds()) <= appeal::WINDOW as u64 => {
                Some(Appealed(order, false))
            }
            (Appealed(order, false), Stay) => Some(Appealed(order, true)),
            (Appealed(order, false), StayRefused) => Some(Appealed(order, false)),
            (Appealed(order, _), Affirm | Withdraw) => Some(Closed(Some(order))),
            (Appealed(Order::Points { from, .. }, _), Vary(points @ 1..)) => {
                Some(Closed(Some(Order::Points { points, from })))
            }
            (Appealed(_, _), Vacate) => Some(Closed(None)),
            (Appealed(_, _), Remit) => Some(Finding),
            _ => None,
        }
    }

    fn operative(self) -> Option<Order> {
        match self {
            Self::Ordered(order, _) | Self::Appealed(order, false) => Some(order),
            Self::Closed(order) => order,
            _ => None,
        }
    }

    /// The points in force, and the first season they may come off.
    fn points(self) -> (u8, u16) {
        match self.operative() {
            Some(Order::Points { points, from }) => (points, from),
            _ => (0, 0),
        }
    }
}

fn invalid(id: u32, reason: &str) -> WorldError {
    WorldError::InvalidCase(format!("case {id}: {reason}"))
}

type Dated = (SimInstant, Decision);

/// Where a case stands after its decisions so far, each with its date.
fn stage_after(id: u32, decisions: &[Dated]) -> Result<Stage, WorldError> {
    decisions.iter().try_fold(Stage::Finding, |stage, &(at, decision)| {
        stage.decide(decision, at).ok_or_else(|| invalid(id, &format!("invalid {decision:?} at {at}")))
    })
}

/// Every case's club and dated decisions: the scripted ones, then what followed from each
/// appeal the manager filed.
fn histories(
    rules: &RuleSet, filed: &[Appeal], rng: &WorldRng,
) -> Result<BTreeMap<u32, (TeamId, Vec<Dated>)>, WorldError> {
    let mut cases: BTreeMap<u32, (TeamId, Vec<Dated>)> = BTreeMap::new();
    for row in rules.rows() {
        let RulePayload::CaseDecision { id, team, decision } = row.payload else { continue };
        let at = row.effective_from;
        if id == 0 || row.competition.is_some() || row.effective_to.is_some() || row.public_at != at {
            return Err(invalid(id, "invalid dated decision"));
        }
        let (club, decisions) = cases.entry(id).or_insert((team, Vec::new()));
        if *club != team || decisions.last().is_some_and(|last| last.0 >= at) {
            return Err(invalid(id, "club changed or events are out of order"));
        }
        decisions.push((at, decision));
    }
    for appeal in filed {
        let (_, decisions) = cases.get_mut(&appeal.case).ok_or_else(|| invalid(appeal.case, "no such case to appeal"))?;
        let Stage::Ordered(order, _) = stage_after(appeal.case, decisions)? else {
            return Err(invalid(appeal.case, "an appeal needs an order"));
        };
        if decisions.last().is_some_and(|last| last.0 >= appeal.at) {
            return Err(invalid(appeal.case, "an appeal must follow its order"));
        }
        decisions.extend(appeal.course(rng, order));
    }
    Ok(cases)
}

fn replay(
    rules: &RuleSet, filed: &[Appeal], rng: &WorldRng, until: Option<SimInstant>,
) -> Result<Vec<CaseEvent>, WorldError> {
    let mut events = Vec::new();
    for (id, (team, decisions)) in histories(rules, filed, rng)? {
        let mut stage = Stage::Finding;
        for (at, decision) in decisions {
            if until.is_some_and(|now| at > now) {
                break;
            }
            stage = stage.decide(decision, at)
                .ok_or_else(|| invalid(id, &format!("invalid {decision:?} at {at}")))?;
            let registration_ban = match stage.operative() {
                Some(Order::Ban { until, renewals }) if at < until => Some((until, renewals)),
                _ => None,
            };
            let (deduction, from) = stage.points();
            events.push(CaseEvent { id, team, at, decision, deduction, from, registration_ban });
        }
        if until.is_none() && !matches!(stage, Stage::Closed(_) | Stage::Ordered(..)) {
            return Err(invalid(id, "missing finding, order or appeal outcome"));
        }
    }
    events.sort_by_key(|event| (event.at, event.id));
    Ok(events)
}

fn receipt(filing: &Appeal) -> AppealReceipt {
    let (first, last) = filing.expected();
    AppealReceipt { case: filing.case, at: filing.at, stay: filing.stay, withdrawn: filing.withdrawn.is_some(), first, last }
}

impl World {
    /// Install the same dated events that the store rebuilds on load.
    pub fn seed_cases(&mut self, cases: Vec<CaseInput>) -> Result<(), WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if cases.is_empty() || !state.played.is_empty() || state.paused.is_some() {
            return Err(WorldError::InvalidCase("expected cases for a new league career".into()));
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut decisions = Vec::new();
        for case in cases {
            if !ids.insert(case.id) || case.events.is_empty() {
                return Err(invalid(case.id, "duplicate or empty case"));
            }
            let team = state.clubs.values().find(|club| club.code.eq_ignore_ascii_case(&case.club))
                .ok_or_else(|| invalid(case.id, "unknown club"))?.id;
            let mut previous = None;
            for event in case.events {
                let at = event.at.parse::<SimInstant>().map_err(|_| invalid(case.id, "invalid timestamp"))?;
                if at < self.now || previous.is_some_and(|last| last >= at) {
                    return Err(invalid(case.id, "events must be in date order from the career start"));
                }
                decisions.push((at, case.id, team, event.decision));
                previous = Some(at);
            }
        }
        self.install_cases(decisions)
    }

    /// The same, from the dated decisions themselves.
    pub(super) fn install_cases(&mut self, mut decisions: Vec<(SimInstant, u32, TeamId, Decision)>) -> Result<(), WorldError> {
        if self.rules.rows().iter().any(|r| matches!(r.payload, RulePayload::CaseDecision { .. })) {
            return Err(WorldError::InvalidCase("cases already installed".into()));
        }
        let mut rows = self.rules.rows().to_vec();
        decisions.sort_by_key(|&(at, id, _, _)| (at, id));
        rows.push(RuleRow {
            id: RuleId(rows.last().map_or(1, |row| row.id.0 + 1)),
            effective_from: self.now, effective_to: None, public_at: self.now, competition: None,
            payload: RulePayload::Cases { model: MODEL },
        });
        for (at, id, team, decision) in decisions {
            rows.push(RuleRow {
                id: RuleId(rows.last().map_or(1, |row| row.id.0 + 1)),
                effective_from: at, effective_to: None, public_at: at, competition: None,
                payload: RulePayload::CaseDecision { id, team, decision },
            });
        }
        let rules = RuleSet::new(rows)?;
        self.validate_cases(&rules)?;
        // Later decisions join the calendar with their own season's fixtures.
        self.calendar.extend(rules.rows()[self.rules.rows().len()..].iter().map(rule_event)
            .filter(|event| event.at <= self.season_end));
        self.calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        self.rules = rules;
        Ok(())
    }

    pub(super) fn validate_cases(&self, rules: &RuleSet) -> Result<(), WorldError> {
        let events = replay(rules, self.appeals(), &self.rng, None)?;
        if events.is_empty() {
            return Ok(());
        }
        let start = self.matchday.as_ref().and_then(|s| s.league_source.as_ref())
            .ok_or(WorldError::NoMatchday)?.start_instant()?;
        if let Some(event) = events.first().filter(|event| event.at < start) {
            return Err(invalid(event.id, "decisions cannot come before the career starts"));
        }
        Ok(())
    }

    /// Which cases model the career runs (see `MODEL`).
    pub(super) fn cases_model(&self) -> u8 {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Cases { model } => Some(model),
            _ => None,
        }).unwrap_or(1)
    }

    /// `team`'s last league kick-off of every season published so far: its table is closed
    /// to orders from then on. A club with no league match has until the season's end.
    fn last_kickoffs(&self, team: TeamId) -> BTreeMap<u16, SimInstant> {
        let mut last = BTreeMap::new();
        let mut kick = None;
        for event in &self.calendar {
            match event.kind {
                EventKind::Fixture(f) if [f.home, f.away].contains(&team)
                    && crate::league::division_of(event.id).is_some() => kick = Some(kickoff(event.at)),
                EventKind::SeasonEnd => {
                    last.insert(season_of(event.at) - 1, kick.take().unwrap_or(event.at));
                }
                _ => {}
            }
        }
        last
    }

    fn appeals(&self) -> &[Appeal] {
        self.matchday.as_ref().map_or(&[], |state| &state.appeals)
    }

    fn cases_at(&self, at: SimInstant) -> Vec<CaseEvent> {
        replay(&self.rules, self.appeals(), &self.rng, Some(at)).expect("case history validated on load")
    }

    /// The orders on the manager's club that he may still appeal, with the last moment he
    /// can file.
    pub fn appealable(&self) -> Vec<(u32, SimInstant)> {
        let ids: std::collections::BTreeSet<u32> = self.cases().iter().map(|event| event.id).collect();
        ids.into_iter().filter_map(|id| Some((id, self.appeal_window(id).ok()?.1))).collect()
    }

    /// The filing he would make now on a case, and the last moment for one.
    fn appeal_window(&self, case: u32) -> Result<(Appeal, SimInstant), WorldError> {
        let club = self.managed_now()?;
        let histories = histories(&self.rules, self.appeals(), &self.rng).expect("case history validated on load");
        let known = histories.get(&case).filter(|(_, decisions)| decisions[0].0 <= self.now);
        let (team, decisions) = known.ok_or_else(|| invalid(case, "there is no such case"))?;
        if *team != club {
            return Err(invalid(case, "only the club's own manager can appeal"));
        }
        let public: Vec<Dated> = decisions.iter().copied().filter(|&(at, _)| at <= self.now).collect();
        let Stage::Ordered(order, served) = stage_after(case, &public)? else {
            return Err(invalid(case, "there is no order open to appeal"));
        };
        if public.len() < decisions.len() {
            return Err(invalid(case, "the club's lawyers already have it in hand"));
        }
        let kicks = self.last_kickoffs(club);
        let kick = *kicks.last_key_value().ok_or_else(|| invalid(case, "the season is over"))?.1;
        let mut close = SimInstant::from_seconds(served.seconds() + appeal::WINDOW);
        let mut filing = Appeal { case, at: self.now, stay: false, by: None, before: None, withdrawn: None };
        if self.now <= served {
            return Err(invalid(case, "the order has only just been served"));
        }
        if self.now > close {
            return Err(invalid(case, "the fourteen days to appeal have passed"));
        }
        if self.cases_model() == 1 {
            filing.by = Some(kick);
            if !filing.in_time() {
                return Err(invalid(case, "it cannot be heard before the club's last league match"));
            }
            close = close.min(SimInstant::from_seconds(kick.seconds() - 86_400 - appeal::NOTICE));
        } else if matches!(order, Order::Points { from, .. } if from <= season_of(self.now)) {
            filing = filing.hurried(kick);
        }
        Ok((filing, close))
    }

    /// The manager appeals an order on his club, and may ask for it to be stayed.
    pub fn appeal(&mut self, case: u32, stay: bool) -> Result<AppealReceipt, WorldError> {
        let filing = Appeal { stay, ..self.appeal_window(case)?.0 };
        self.matchday.as_mut().expect("a manager has matchday state").appeals.push(filing);
        Ok(receipt(&filing))
    }

    /// He drops an appeal that is still to be decided, and the order stands.
    pub fn withdraw_appeal(&mut self, case: u32) -> Result<AppealReceipt, WorldError> {
        let club = self.managed_now()?;
        let public: Vec<Dated> = self.cases().iter().filter(|event| event.id == case && event.team == club)
            .map(|event| (event.at, event.decision)).collect();
        let open = matches!(stage_after(case, &public)?, Stage::Appealed(..));
        let now = self.now;
        let state = self.matchday.as_mut().expect("a manager has matchday state");
        let filing = state.appeals.iter_mut().rfind(|a| a.case == case && a.withdrawn.is_none()).filter(|_| open)
            .ok_or_else(|| invalid(case, "you have no appeal waiting"))?;
        if public.last().is_some_and(|last| last.0 >= now) {
            return Err(invalid(case, "wait a moment: it was filed or ruled on just now"));
        }
        filing.withdrawn = Some(now);
        Ok(receipt(filing))
    }

    /// The rulings on his appeals after `from` and up to `to`.
    pub(super) fn appeal_events(&self, from: SimInstant, to: SimInstant) -> Vec<DomainEvent> {
        if self.appeals().is_empty() {
            return Vec::new();
        }
        let filed = |event: &CaseEvent| self.appeals().iter().any(|a| a.case == event.id && a.at < event.at);
        self.cases_at(to).iter().filter(|event| event.at > from && filed(event)).map(|event| DomainEvent {
            id: EventId(super::CASE_EVENT_BASE + ((event.at.seconds() as u64) << 8) + u64::from(event.id % 256)),
            at: event.at,
            kind: DomainEventKind::AppealRuling { club: event.team, case: event.id },
        }).collect()
    }

    pub fn cases(&self) -> Vec<CaseEvent> {
        self.cases_at(self.now)
    }

    /// All senior external signings use this check. The order explicitly says
    /// whether it also covers renewals. An appeal stay does not reset the clock.
    pub(super) fn registration_block(
        &self, team: TeamId, at: SimInstant, kind: crate::contract::OfferKind,
    ) -> Option<u32> {
        let mut seen = std::collections::BTreeSet::new();
        let events = self.cases_at(at);
        for event in events.into_iter().rev() {
            if event.team == team && seen.insert(event.id)
                && let Some((until, renewals)) = event.registration_ban
                && at < until && (renewals || kind == crate::contract::OfferKind::Sign)
            {
                return Some(event.id);
            }
        }
        None
    }

    /// The ban that stops a club calling a player back from loan, from cases model 2.
    /// FIFA lets a banned club have back only the loans that run out (RSTP art. 25(3)(a)).
    pub(super) fn recall_block(&self, team: TeamId, at: SimInstant) -> Option<u32> {
        self.registration_block(team, at, crate::contract::OfferKind::Sign).filter(|_| self.cases_model() >= 2)
    }

    /// The points each case takes off each season's table up to `season`, as known at `at`.
    ///
    /// A season takes what is in force at the club's last league kick-off, less what the
    /// seasons before it took. So a case never takes the same points twice, never gives
    /// back what a finished table lost, and over the years takes the largest order that
    /// stood at any close (`planning/proofs/CasePoints.lean`).
    fn points_off(&self, season: u16, at: SimInstant) -> Vec<CasePoints> {
        let mut cases: BTreeMap<u32, Vec<CaseEvent>> = BTreeMap::new();
        for event in self.cases_at(at) {
            cases.entry(event.id).or_default().push(event);
        }
        let mut out = Vec::new();
        for (case, events) in cases {
            if events.iter().all(|event| event.deduction == 0) {
                continue;
            }
            let team = events[0].team;
            let kicks = self.last_kickoffs(team);
            let mut taken = 0;
            for year in season_of(events[0].at)..=season {
                let in_force = events.iter().rev().find(|e| kicks.get(&year).is_none_or(|&kick| e.at < kick));
                let points = in_force.filter(|e| e.from <= year).map_or(0, |e| e.deduction);
                if points > taken {
                    out.push(CasePoints { case, team, season: year, points: points - taken });
                    taken = points;
                }
            }
        }
        out
    }

    /// The same as it stands today, with what already waits for next season's table.
    pub fn case_points(&self) -> Vec<CasePoints> {
        self.points_off(season_of(self.season_end), self.now)
    }

    /// Take every order in force at `at` off a table of `season`, and rank it. Points that
    /// wait for the final table (EFL 12.5) come off once it is finished, from the clubs
    /// that have stayed up without them.
    pub(super) fn adjust_table(&self, table: &mut [Standing], season: u16, at: SimInstant) {
        self.adjust_by_orders(table, season, at);
        let safe = self.safe_clubs(table, season, at.to_london().date());
        if safe.is_empty() {
            return;
        }
        for (team, points) in safe {
            let row = table.iter_mut().find(|row| row.team == team).expect("ranked in it");
            row.adjustment -= points as i32;
            row.points -= points as i32;
        }
        crate::standings::rank(table);
    }

    pub(super) fn adjust_by_orders(&self, table: &mut [Standing], season: u16, at: SimInstant) {
        let mut orders = self.points_off(season, at);
        orders.retain(|order| order.season == season);
        // The leagues' own cost orders (F8) come off the same table.
        let books = self.books().filter(|books| !books.cases().is_empty());
        let behind = |row: &Standing| crate::league::starts_behind(season, row.team);
        if orders.is_empty() && books.is_none() && !table.iter().any(|row| behind(row) > 0) {
            return;
        }
        let day = at.to_london().date();
        for row in table.iter_mut() {
            let earned = row.points - row.adjustment;
            let cost = books.map_or(0, |books| books.points_off(row.team.0 as u32, season, day));
            row.adjustment = -behind(row) - orders.iter().filter(|order| order.team == row.team)
                .map(|order| i32::from(order.points)).sum::<i32>()
                - i32::try_from(cost).unwrap_or(i32::MAX / 2);
            row.points = earned + row.adjustment;
        }
        crate::standings::rank(table);
    }
}

#[cfg(test)]
mod seasons;

#[cfg(test)]
mod tests {
    use super::*;
    use Decision::*;

    #[test]
    fn appeal_does_not_stay_an_order_and_remedies_replace_it() {
        let at = SimInstant::from_seconds(10);
        let ordered = Stage::Finding.decide(Upheld, at).unwrap().decide(Deduct(10), at).unwrap();
        let day = |d: i64| SimInstant::from_seconds(10 + d * 86400);
        assert!(ordered.decide(Appeal, day(15)).is_none());
        assert!(ordered.decide(Stay, day(1)).is_none());
        let appeal = ordered.decide(Appeal, day(14)).unwrap();
        assert_eq!(appeal.points().0, 10);
        assert_eq!(appeal.decide(Vary(6), day(30)).unwrap().points().0, 6);
        let stayed = appeal.decide(Stay, day(16)).unwrap();
        assert_eq!(stayed.points().0, 0);
        assert_eq!(stayed.decide(Affirm, day(30)).unwrap().points().0, 10);
        assert_eq!(stayed.decide(Vacate, day(30)).unwrap().points().0, 0);
        let rehearing = stayed.decide(Remit, day(30)).unwrap();
        assert!(rehearing.decide(Deduct(5), day(32)).is_none());
        assert_eq!(rehearing.decide(Dismissed, day(32)).unwrap().points().0, 0);
    }

    /// Adana Demirspor's 24 points come off once, in their first season alone.
    #[test]
    fn a_club_starts_its_season_behind() {
        use crate::v2::career::MatchEngine;
        let managed = crate::league_clubs(crate::TURKEY).unwrap()[0].id;
        let world = World::new_league(crate::TURKEY, 1, managed, MatchEngine::V2).unwrap();
        let fresh = || [6301, 6302].map(|team| Standing { team: TeamId(team), points: 5, ..Standing::default() });
        let mut table = fresh();
        for season in [2026, 2026, 2027] {
            if season == 2027 {
                table = fresh();
            }
            world.adjust_table(&mut table, season, world.now());
            let row = table.iter().find(|row| row.team.0 == 6302).unwrap();
            let off = if season == 2026 { 24 } else { 0 };
            assert_eq!((row.points, row.adjustment), (5 - off, -off));
            assert!(table.iter().all(|row| row.team.0 == 6302 || row.points == 5));
        }
    }

    #[test]
    fn a_deduction_changes_playoff_qualification_in_its_own_division() {
        use crate::{ENGLAND, FixtureResult, Score, league, v2::career::MatchEngine};
        let mut world = World::new_league(ENGLAND, 7, TeamId(102), MatchEngine::V2).unwrap();
        // Equal records make the fifth club by ID the top eliminator seed.
        let fifth = TeamId(705);
        let code = world.matchday().unwrap().clubs[&fifth].code.clone();
        world.seed_cases(vec![CaseInput {
            id: 1,
            club: code,
            events: vec![
                DatedDecision { at: world.now().to_string(), decision: Upheld },
                DatedDecision { at: "2026-10-01T12:00:00Z".into(), decision: Deduct(1) },
            ],
        }]).unwrap();
        for event in &world.calendar {
            if matches!(event.kind, EventKind::Fixture(_)) && league::division_of(event.id) == Some(2) {
                world.results.insert(event.id, FixtureResult {
                    score: Score { home: 0, away: 0 },
                    laws: RuleId(1),
                });
            }
        }
        // Publishing can run before advance updates the clock to the final whistle.
        assert!(world.publish_playoffs().unwrap());
        let tie = world.calendar.iter().find(|e| league::playoff_stage(e.id) == Some(0)).unwrap();
        let EventKind::Fixture(f) = tie.kind else { panic!("missing eliminator") };
        assert_eq!((f.home, f.away), (TeamId(706), TeamId(709)));
        world.now = tie.at;
        assert_eq!(world.division_table(2).unwrap().last().unwrap().team, fifth);
        assert!(world.division_table(1).unwrap().iter().all(|r| r.adjustment == 0));
    }

    #[test]
    fn independent_orders_stack_once_and_expire_with_the_edition() {
        let mut world = World::new_premier_league(7, TeamId(102), crate::v2::career::MatchEngine::V2).unwrap();
        let start = world.now();
        let case = |id, n| CaseInput {
            id,
            club: "ARS".into(),
            events: vec![
                DatedDecision { at: start.to_string(), decision: Upheld },
                DatedDecision {
                    at: SimInstant::from_seconds(start.seconds() + 1).to_string(),
                    decision: Deduct(n),
                },
            ],
        };
        assert!(world.seed_cases(vec![case(1, 0)]).is_err());
        assert!(world.cases().is_empty());
        world.seed_cases(vec![case(1, 10), case(2, 2)]).unwrap();
        let mut table = world.division_table(1).unwrap();
        let arsenal = |rows: &[Standing]| rows.iter().find(|row| row.team == TeamId(102)).unwrap().points;
        assert_eq!(arsenal(&table), 9);
        let later = SimInstant::from_seconds(start.seconds() + 2);
        for _ in 0..2 {
            world.adjust_table(&mut table, 2026, later);
            assert_eq!(arsenal(&table), -3);
        }
        let mut next = world.division_table(1).unwrap();
        world.adjust_table(&mut next, 2027, later);
        assert_eq!(arsenal(&next), 9);
    }

    const DAY: i64 = 86_400;

    fn on(text: &str) -> SimInstant {
        text.parse().unwrap()
    }

    /// Whatever is drawn, what follows a filing is a course the tribunal could take: in
    /// time order, settled a day before the club's last match, and never worse for the
    /// club than the order it appealed. The remedies come at their stated rates.
    #[test]
    fn every_appeal_ends_in_time_and_never_costs_more() {
        let rng = WorldRng::new(11);
        let start = on("2026-10-01T10:00:00Z").seconds();
        let by = on("2027-05-23T15:00:00Z");
        let n = 20_000;
        for (order, chances) in [
            (Order::Points { points: 10, from: 0 }, [0.60, 0.25, 0.10, 0.05]),
            (Order::Points { points: 1, from: 0 }, [0.80, 0.0, 0.10 / 0.75, 0.05 / 0.75]),
        ] {
            let Order::Points { points, .. } = order else { unreachable!() };
            let mut seen = [0_u32; 4];
            for k in 0..n {
                let at = SimInstant::from_seconds(start + 60 * i64::from(k));
                let appeal = appeal::Appeal { case: 1, at, stay: k % 2 == 0, by: Some(by), before: None, withdrawn: None };
                let mut stage = Stage::Ordered(order, at);
                let mut last = SimInstant::from_seconds(at.seconds() - 1);
                for (when, decision) in appeal.course(&rng, order) {
                    assert!(when > last && when.seconds() <= by.seconds() - DAY + 3_600);
                    stage = stage.decide(decision, when).expect("a lawful step");
                    assert!(stage.points().0 <= points);
                    last = when;
                    match decision {
                        Affirm => seen[0] += 1,
                        Vary(_) => seen[1] += 1,
                        Remit => seen[2] += 1,
                        Vacate => seen[3] += 1,
                        _ => {}
                    }
                }
                assert!(matches!(stage, Stage::Closed(_) | Stage::Ordered(..)));
            }
            assert_eq!(seen.iter().sum::<u32>(), n);
            for (count, p) in seen.into_iter().zip(chances) {
                let sd = (f64::from(n) * p * (1.0 - p)).sqrt();
                assert!((f64::from(count) - f64::from(n) * p).abs() <= 4.0 * sd, "{count} of {n} at {p}");
            }
        }
    }

    /// A ban that is reheard ends on the day it was always to end, whatever happens.
    #[test]
    fn a_reheard_ban_never_outlasts_the_first() {
        let rng = WorldRng::new(5);
        let by = on("2027-05-23T15:00:00Z");
        let until = on("2027-05-01T09:00:00Z");
        let order = Order::Ban { until, renewals: true };
        let mut again = 0;
        for k in 0..5_000 {
            let at = SimInstant::from_seconds(on("2026-10-01T10:00:00Z").seconds() + 60 * k);
            let appeal = appeal::Appeal { case: 2, at, stay: true, by: Some(by), before: None, withdrawn: None };
            let mut stage = Stage::Ordered(order, at);
            for (when, decision) in appeal.course(&rng, order) {
                assert!(!matches!(decision, Vary(_)), "a ban is not varied in points");
                stage = stage.decide(decision, when).expect("a lawful step");
                if let RegistrationBan { days, .. } = decision {
                    again += 1;
                    let end = when.seconds() + i64::from(days) * DAY;
                    assert!(end <= until.seconds() && end > until.seconds() - DAY);
                }
            }
        }
        assert!(again > 100, "{again}");
    }

    /// The manager's own window: his club's order only, from after it is served to the
    /// fourteenth day, once; a withdrawal puts the order back and closes the case.
    #[test]
    fn the_manager_appeals_once_inside_the_window() {
        use crate::v2::career::MatchEngine;
        let mut world = World::new_premier_league(7, TeamId(102), MatchEngine::V2).unwrap();
        let start = world.now().seconds();
        let at = |days: i64| SimInstant::from_seconds(start + days * DAY);
        let case = |id, club: &str| CaseInput {
            id,
            club: club.into(),
            events: vec![
                DatedDecision { at: at(1).to_string(), decision: Upheld },
                DatedDecision { at: at(2).to_string(), decision: Deduct(10) },
            ],
        };
        world.seed_cases(vec![case(1, "ARS"), case(2, "CHE")]).unwrap();
        world.now = at(1);
        assert!(world.appealable().is_empty() && world.appeal(1, false).is_err(), "no order yet");
        world.now = at(2);
        assert!(world.appeal(1, false).is_err(), "served this moment");
        world.now = at(16);
        assert_eq!(world.appealable(), vec![(1, at(16))]);
        assert!(world.appeal(2, false).is_err(), "another club's order");
        assert!(world.appeal(3, false).is_err(), "no such case");
        world.now = SimInstant::from_seconds(at(16).seconds() + 1);
        assert!(world.appeal(1, false).is_err(), "the fifteenth day");
        world.now = at(3);
        let hash = world.state_hash();
        let receipt = world.appeal(1, false).unwrap();
        assert!(receipt.first.seconds() > at(23).seconds() && receipt.first < receipt.last);
        assert_ne!(world.state_hash(), hash);
        assert!(world.appeal(1, false).is_err() && world.appealable().is_empty(), "filed already");
        assert!(world.withdraw_appeal(1).is_err(), "filed this moment");
        assert_eq!(world.cases().last().unwrap().decision, Decision::Appeal);
        assert_eq!(world.cases().last().unwrap().deduction, 10, "filing does not stay an order");
        world.now = at(10);
        world.withdraw_appeal(1).unwrap();
        assert!(world.withdraw_appeal(1).is_err() && world.appeal(1, false).is_err());
        world.now = at(200);
        let case: Vec<_> = world.cases().into_iter().filter(|e| e.id == 1).collect();
        assert_eq!((case.last().unwrap().decision, case.last().unwrap().deduction), (Withdraw, 10));
        world.validate_cases(&world.rules).unwrap();
    }
}
