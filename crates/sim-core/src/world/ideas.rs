//! The idea families in a career (spec 03 §5.11-§5.15, `planning/m6-ideas-plan.md`), under
//! the ideas rule: what each club has seen of an idea, whether it uses it, and how well it
//! has rehearsed the answers to those who do.
//!
//! Nothing is stored but what each match showed (`MatchPlans::ideas`). Every Monday at 06:00
//! each club takes in the matches since the last one, and everything here follows from
//! those, the seed and the managers' changes, so a loaded career, which replays the Mondays
//! from the start, knows what it knew in play. Nothing reads the week's coming fixtures: a
//! cup draw could change them after the Monday.

use std::collections::BTreeMap;

use serde::Serialize;

use super::{World, WorldError, board::board_monday, kickoff};
use crate::ideas::{self, Belief, Case, Seen, Stage, Standing, Tally};
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::v2::career::{self, Hire, Readied};
use crate::v2::ideas::Idea;
use crate::v2::matchup::Usual;
use crate::{EventKind, RuleId, SimInstant, TeamId};

const WEEK: i64 = 7 * 86_400;
/// A manager's first weeks, when a club has enough else to change.
const UPHEAVAL_WEEKS: i64 = 8;
/// What a fully rehearsed answer takes off an idea's worth, in expected goals a match when
/// it is always used (`v2::ideas`' diagnostics), and the least a week's work must be for
/// (*prior*): a throw's answer is a set-piece drill, a press's takes the whole side. So a
/// club starts on either once a seventh or a fifth of its rivals' chances see the idea used.
const SAVED: [f64; 2] = [0.007, 0.030];
const WORTH_WORK: [f64; 2] = [0.001, 0.006];
/// Moments that make a match's worth of watching, by idea.
const A_MATCH: [f64; 2] = [1.0, 40.0];
/// A side answers an idea its rival uses at least this often.
const EXPECTS: f64 = 0.15;

/// Every club's ideas as of its last Monday.
#[derive(Clone, Debug, Default)]
pub(crate) struct Spread {
    /// The last Monday taken in, and the next event of the calendar to look at.
    week: Option<i64>,
    clubs: BTreeMap<TeamId, Club>,
    changes: Vec<IdeaChange>,
}

#[derive(Clone, Copy, Debug)]
struct Club {
    division: u8,
    hire: Hire,
    /// What he draws his philosophy by (`World::manager_key`).
    manager: u64,
    /// The Monday the manager came.
    since: i64,
    ideas: [(Seen, Standing); 2],
    /// How far each idea's answer is rehearsed.
    answers: [f64; 2],
    /// How it has set up under this manager.
    usual: Usual,
}

/// A club changing its mind about an idea.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct IdeaChange {
    pub at: SimInstant,
    pub team: TeamId,
    pub idea: Idea,
    pub from: Stage,
    pub to: Stage,
    /// Its manager brought the idea with him.
    pub brought: bool,
    /// What the club and its peers made of it, in expected goals a moment.
    pub worth: f64,
}

/// One club's row on the ideas page.
#[derive(Clone, Debug, Serialize)]
pub struct IdeaRow {
    pub team: TeamId,
    pub code: String,
    pub name: String,
    pub division: u8,
    pub ideas: Vec<IdeaStanding>,
}

#[derive(Clone, Debug, Serialize)]
pub struct IdeaStanding {
    pub idea: Idea,
    pub stage: Stage,
    /// How often it uses the idea when it could, in percent, and since when it has stood so.
    pub share: u8,
    pub since: SimInstant,
    /// What it has seen in its own matches, older ones counting less.
    pub seen: Seen,
    /// What it believes a moment is worth, over doing without.
    pub belief: Belief,
    /// How far it has rehearsed the answer to the idea, from 0 to 1.
    pub answer: f64,
}

/// The ideas of the managed club's world.
#[derive(Clone, Debug, Serialize)]
pub struct IdeasView {
    pub model: u8,
    pub managed: Option<TeamId>,
    pub rows: Vec<IdeaRow>,
    pub changes: Vec<IdeaChange>,
    /// What an idea must bring a moment to be worth its hours, in `Idea::ALL`'s order.
    pub least: [f64; 2],
}

fn monday(week: i64) -> SimInstant {
    SimInstant::from_seconds(board_monday(SimInstant::from_seconds(0)).seconds() + week * WEEK)
}

/// The last Monday review at or before `at`.
fn week_of(at: SimInstant) -> i64 {
    (at.seconds() - monday(0).seconds()).div_euclid(WEEK)
}

impl Club {
    fn new(world: &World, team: TeamId, week: i64) -> Self {
        let phi = career::philosophy_of(world.rng(), team.0);
        let mut ideas = [(Seen::default(), Standing::default()); 2];
        for idea in Idea::ALL {
            if career::believes(idea, phi) {
                ideas[idea as usize].1.brought(week, true);
            }
        }
        // A side answers what it met last season: half-rehearsed.
        Self { division: 0, hire: 0, manager: team.0, since: week - UPHEAVAL_WEEKS, ideas, answers: [0.5; 2], usual: Usual::default() }
    }
}

impl Spread {
    /// What `team` believes an idea is worth: its own matches, then its division's, then the
    /// rest of the country's.
    fn belief(&self, team: TeamId, idea: Idea, usual: &BTreeMap<u8, f64>) -> [Belief; 3] {
        let me = &self.clubs[&team];
        let evidence = |other: &TeamId, club: &Club| {
            let weight = if *other == team {
                1.0
            } else {
                ideas::PEERS[usize::from(club.division != me.division)]
            };
            let usual = usual.get(&club.division).copied().unwrap_or(0.0);
            let (gain, moments) = club.ideas[idea as usize].0.compared(usual, idea);
            (weight, gain, moments)
        };
        let of = |who: &dyn Fn(TeamId) -> bool| {
            ideas::belief(
                idea,
                self.clubs.iter().filter(|(t, _)| who(**t)).map(|(t, club)| evidence(t, club)),
            )
        };
        [of(&|_| true), of(&|t| t == team), of(&|t| t != team)]
    }

    /// Each division's net expected goals from a moment without the idea.
    fn usual(&self, idea: Idea) -> BTreeMap<u8, f64> {
        let mut all: BTreeMap<u8, Seen> = BTreeMap::new();
        for club in self.clubs.values() {
            all.entry(club.division).or_default().join(&club.ideas[idea as usize].0);
        }
        all.into_iter()
            .map(|(division, seen)| {
                (division, if seen.not > 0.0 { seen.usual / seen.not } else { 0.0 })
            })
            .collect()
    }
}

impl World {
    /// The ideas rule: when it took effect, and its model.
    pub fn ideas_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Ideas { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Let ideas spread from the start of a new career. Its matches play rules revision 19,
    /// which builds on the discipline and morale rules.
    pub fn enable_ideas(&mut self) -> Result<(), WorldError> {
        if self.ideas_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::InvalidSeed(why.into()));
        if self.discipline().is_none() || self.morale_rule().is_none() {
            return refuse("ideas need the discipline and morale rules");
        }
        if !self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played.is_empty() {
            return refuse("ideas can only be switched on for a new career");
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Ideas { model: ideas::MODEL },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// Take in every Monday up to `at`, so the matches from `at` on are played with what the
    /// clubs know by then. Every match before `at` must have been played, and the boards
    /// reviewed.
    pub(super) fn review_ideas_until(&mut self, at: SimInstant) {
        let Some((opened, _)) = self.ideas_rule() else { return };
        let mut spread = self.ideas.take().map_or_else(Spread::default, |boxed| *boxed);
        let start = spread.week.unwrap_or_else(|| week_of(opened));
        for week in start + 1..=week_of(at) {
            self.ideas_monday(&mut spread, week);
            spread.week = Some(week);
        }
        self.ideas = Some(Box::new(spread));
    }

    /// One Monday: last week's matches, then new managers, reviews and the week's work.
    fn ideas_monday(&self, spread: &mut Spread, week: i64) {
        let Some(state) = self.matchday.as_ref() else { return };
        for club in spread.clubs.values_mut() {
            for (seen, _) in &mut club.ideas {
                seen.fade();
            }
            club.usual.fade();
        }
        let (from, to) = (monday(week - 1), monday(week));
        let first = self.calendar.partition_point(|event| event.at < from);
        for event in &self.calendar[first..] {
            // An event stands at its end, a few hours after its kick-off.
            if event.at.seconds() >= to.seconds() + 86_400 {
                break;
            }
            let EventKind::Fixture(fixture) = event.kind else { continue };
            if !(from..to).contains(&kickoff(event.at)) {
                continue;
            }
            let Some(plans) = state.played.get(&event.id).and_then(|p| p.v2.as_ref()) else { continue };
            let Some(tallies) = plans.ideas else { continue };
            for (side, team) in [fixture.home, fixture.away].into_iter().enumerate().filter(|(_, team)| !team.is_guest()) {
                let tallies = tallies[side];
                let club = spread.clubs.entry(team).or_insert_with(|| Club::new(self, team, week));
                club.usual.add(&plans.plans[side], 1.0);
                if let Some(division) = crate::league::division_of(event.id) {
                    club.division = division;
                }
                for ((seen, standing), tally) in club.ideas.iter_mut().zip(tallies) {
                    let tally: Tally = tally;
                    seen.add(tally);
                    standing.fresh += f64::from(tally.used);
                }
            }
        }
        let usual = Idea::ALL.map(|idea| spread.usual(idea));
        let teams: Vec<TeamId> = spread.clubs.keys().copied().collect();
        // Every club weighs the same Monday's evidence, whatever the others make of it.
        let beliefs: Vec<[[Belief; 3]; 2]> = teams
            .iter()
            .map(|&team| Idea::ALL.map(|idea| spread.belief(team, idea, &usual[idea as usize])))
            .collect();
        for (&team, beliefs) in teams.iter().zip(&beliefs) {
            let hire = self.hire_at(team, to);
            let manager = self.manager_key(team, to);
            let phi = career::philosophy_of(self.rng(), manager);
            let club = spread.clubs.get_mut(&team).expect("listed above");
            club.manager = manager;
            let came = hire != club.hire;
            if came {
                (club.hire, club.since) = (hire, week);
                club.usual = Usual::default();
            }
            for idea in Idea::ALL {
                let (seen, standing) = &mut club.ideas[idea as usize];
                let [all, own, peers] = beliefs[idea as usize];
                let before = standing.stage;
                let sponsored = career::believes(idea, phi);
                if came && sponsored {
                    standing.brought(week, false);
                }
                if ideas::reviews(self.rng(), team, week) {
                    let case = Case {
                        own: ideas::weighed(own, idea),
                        peers: ideas::weighed(peers, idea),
                        fit: seen.suits(),
                        // A philosophy a fifth of its range short of the idea's own is
                        // against it, one that far past it all for it.
                        philosophy: (career::leans(idea, phi) / 0.2).clamp(-1.0, 1.0),
                        sponsor: f64::from(u8::from(sponsored)),
                        upheaval: if week - club.since < UPHEAVAL_WEEKS { 0.5 } else { 0.0 },
                    };
                    let draw = ideas::draw(self.rng(), team, idea, week);
                    standing.review(idea, all, &case, sponsored, week, draw);
                }
                if standing.stage != before {
                    spread.changes.push(IdeaChange {
                        at: to,
                        team,
                        idea,
                        from: before,
                        to: standing.stage,
                        brought: came && sponsored && before != Stage::Regular,
                        worth: all.worth,
                    });
                }
            }
        }
        self.rehearse(spread, &teams);
    }

    /// The week's work: each club rehearses the answers worth a session against the clubs of
    /// its division. One is set-piece work and the other open play, so a week has room for
    /// both.
    fn rehearse(&self, spread: &mut Spread, teams: &[TeamId]) {
        let mut all: BTreeMap<u8, [Seen; 2]> = BTreeMap::new();
        for club in spread.clubs.values() {
            let division = all.entry(club.division).or_default();
            for idea in Idea::ALL {
                division[idea as usize].join(&club.ideas[idea as usize].0);
            }
        }
        for team in teams {
            let club = spread.clubs.get_mut(team).expect("listed above");
            for idea in Idea::ALL {
                let i = idea as usize;
                let (all, own) = (&all[&club.division][i], &club.ideas[i].0);
                let (used, not) = (all.used - own.used, all.not - own.not);
                let saved = if used + not > 0.0 { SAVED[i] * used / (used + not) } else { 0.0 };
                club.answers[i] = ideas::rehearse(club.answers[i], saved >= WORTH_WORK[i]);
            }
        }
    }

    /// How the two sides of a match go into it, from what their clubs knew on the Monday.
    pub(super) fn readied(&self, teams: [TeamId; 2]) -> Option<[Readied; 2]> {
        self.ideas_rule()?;
        let empty = Spread::default();
        let spread = self.ideas.as_deref().unwrap_or(&empty);
        let clubs = teams.map(|team| {
            let week = spread.week.unwrap_or(0);
            spread.clubs.get(&team).copied().unwrap_or_else(|| Club::new(self, team, week))
        });
        Some(std::array::from_fn(|side| {
            let (club, rival) = (&clubs[side], &clubs[1 - side]);
            let [throws, presses] = club.ideas.map(|(_, standing)| standing.share);
            let answer = |idea: Idea| {
                let i = idea as usize;
                let seen = &rival.ideas[i].0;
                let expected = ideas::read(seen.used / A_MATCH[i], seen.not / A_MATCH[i]);
                let watched = (seen.used + seen.not) / A_MATCH[i];
                let level = ideas::answers(club.answers[i], watched);
                (expected >= EXPECTS, (100.0 * level).round() as u8)
            };
            let (guards, guard) = answer(Idea::LongThrow);
            let (outlets, outlet) = answer(Idea::CounterPress);
            Readied {
                throws,
                presses,
                guards,
                guard,
                outlets,
                outlet,
                rival: rival.usual,
                flexibility: career::flexibility(career::philosophy_of(self.rng(), club.manager)),
            }
        }))
    }

    /// Where every club stands with the ideas, by division and then the division's use of
    /// them. `None` without the rule.
    pub fn ideas_view(&self) -> Option<IdeasView> {
        let (_, model) = self.ideas_rule()?;
        let state = self.matchday.as_ref()?;
        let empty = Spread::default();
        let spread = self.ideas.as_deref().unwrap_or(&empty);
        let usual = Idea::ALL.map(|idea| spread.usual(idea));
        let mut rows: Vec<IdeaRow> = spread
            .clubs
            .iter()
            .filter_map(|(&team, club)| {
                let named = state.clubs.get(&team)?;
                let ideas = Idea::ALL
                    .into_iter()
                    .map(|idea| {
                        let (seen, standing) = club.ideas[idea as usize];
                        IdeaStanding {
                            idea,
                            stage: standing.stage,
                            share: standing.share,
                            since: monday(standing.since),
                            seen,
                            belief: spread.belief(team, idea, &usual[idea as usize])[0],
                            answer: club.answers[idea as usize],
                        }
                    })
                    .collect();
                Some(IdeaRow {
                    team,
                    code: named.code.clone(),
                    name: named.name.clone(),
                    division: club.division,
                    ideas,
                })
            })
            .collect();
        rows.sort_by(|a, b| a.division.cmp(&b.division).then(a.name.cmp(&b.name)));
        Some(IdeasView {
            model,
            managed: self.managed_club(),
            rows,
            changes: spread.changes.clone(),
            least: Idea::ALL.map(|idea| ideas::family(idea).least),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::career::MatchEngine;
    use crate::world::market::tests::{london, play_until};
    use crate::{Systems, Until, WorkerCount};

    const US: TeamId = TeamId(102);

    fn career(pack: &str, seed: u64) -> World {
        let mut world = World::new_league(pack, seed, US, MatchEngine::V2).unwrap();
        let systems = Systems { ideas: true, sackings: pack != crate::ENGLAND, ..Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world
    }

    /// Everything the view shows, as text: any difference between two careers is in it.
    fn seen(world: &World) -> String {
        serde_json::to_string(&world.ideas_view().unwrap()).unwrap()
    }

    /// What must hold of every club's ideas at any moment, from the matches alone.
    fn check_ideas(world: &World) {
        let view = world.ideas_view().unwrap();
        let mut stood: BTreeMap<(TeamId, Idea), Stage> = BTreeMap::new();
        for change in &view.changes {
            assert_ne!(change.from, change.to);
            let week = week_of(change.at);
            assert_eq!(monday(week), change.at);
            assert!(change.brought || ideas::reviews(world.rng(), change.team, week), "{change:?}");
            // One change begins where the last one ended.
            if let Some(before) = stood.insert((change.team, change.idea), change.to) {
                assert_eq!(before, change.from, "{change:?}");
            }
        }
        for row in &view.rows {
            for idea in &row.ideas {
                if let Some(&last) = stood.get(&(row.team, idea.idea)) {
                    assert_eq!(last, idea.stage);
                }
                let idle = matches!(idea.stage, Stage::Aware | Stage::Dormant);
                assert_eq!(idle, idea.share == 0, "{row:?}");
                assert!(idea.share <= 90 && (0.0..=1.0).contains(&idea.answer));
                assert!(idea.seen.met <= idea.seen.used + 1e-9);
            }
        }
        // A club whose standing said it did not use an idea did not use it in a match, and
        // one that always stood by it did.
        let state = world.matchday().unwrap();
        let mut at = BTreeMap::new();
        for event in &world.calendar {
            let EventKind::Fixture(fixture) = event.kind else { continue };
            let Some(tallies) = state.played.get(&event.id).and_then(|p| p.v2.as_ref()?.ideas) else { continue };
            for (team, tallies) in [fixture.home, fixture.away].into_iter().zip(tallies) {
                if Some(team) == world.managed_club() {
                    continue;
                }
                for idea in Idea::ALL {
                    let stage = view.changes.iter()
                        .rfind(|c| c.team == team && c.idea == idea && c.at <= kickoff(event.at))
                        .map(|c| c.to)
                        .unwrap_or_else(|| {
                            let phi = career::philosophy_of(world.rng(), team.0);
                            if career::believes(idea, phi) { Stage::Regular } else { Stage::Aware }
                        });
                    let tally = tallies[idea as usize];
                    let count: &mut (u32, u32) = at.entry((idea, matches!(stage, Stage::Aware | Stage::Dormant))).or_default();
                    count.0 += u32::from(tally.used);
                    count.1 += u32::from(tally.used + tally.not);
                    if matches!(stage, Stage::Aware | Stage::Dormant) {
                        assert_eq!(tally.used, 0, "{team:?} {idea:?} at {}", event.at);
                    }
                }
            }
        }
        for idea in Idea::ALL {
            let Some(&(used, all)) = at.get(&(idea, false)) else { continue };
            // Users use it at a share between a trial's and the most, within four errors.
            let share = f64::from(used) / f64::from(all);
            let error = 4.0 * (0.25 / f64::from(all)).sqrt();
            assert!(share > 0.10 - error && share < 0.90 + error, "{idea:?}: {share}");
        }
    }

    /// The first weeks of a league career, played in one go and by stops, are the same world
    /// with the same ideas, and the matches alone give the ideas back.
    #[test]
    fn a_month_of_ideas_skips_steps_and_replays_exactly() {
        let end = london(2026, 9, 20);
        let mut skipped = career(crate::PREMIER_LEAGUE, 3);
        play_until(&mut skipped, end, Until::Instant(end));
        let mut stepped = career(crate::PREMIER_LEAGUE, 3);
        play_until(&mut stepped, end, Until::NextStop);
        // The stops do not fall on the same moment: bring the first up to the second's.
        let end = stepped.now();
        play_until(&mut skipped, end, Until::Instant(end));
        assert_eq!(stepped.now(), skipped.now());
        assert_eq!(stepped.state_hash(), skipped.state_hash());
        assert_eq!(seen(&stepped), seen(&skipped));
        stepped.ideas = None;
        stepped.review_ideas_until(stepped.now);
        assert_eq!(seen(&stepped), seen(&skipped), "replayed from the matches");
        check_ideas(&stepped);
    }

    /// The rule is for new careers with what it stands on, and never by itself.
    #[test]
    fn ideas_are_opt_in_and_stand_on_the_match_rules() {
        let plain = |systems: Systems| {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, 3, US, MatchEngine::V2).unwrap();
            systems.enable(&mut world).unwrap();
            world
        };
        let mut world = plain(Systems::new_career(MatchEngine::V2));
        assert!(world.ideas_view().is_none() && world.readied([US, TeamId(103)]).is_none());
        world.enable_ideas().unwrap();
        assert_eq!(world.ideas_rule().unwrap().1, ideas::MODEL);
        let mut world = plain(Systems { discipline: false, morale: false, ..Systems::new_career(MatchEngine::V2) });
        assert!(world.enable_ideas().is_err());
    }

    /// Play the managed side on the staff's sheets to the next stop.
    fn step(world: &mut World) {
        if let Some(view) = world.matchday_view().unwrap()
            && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
            && view.at_deadline
            && !view.sheet_submitted
        {
            world.submit_lineup(fixture.id, lineup).unwrap();
        }
        world.advance(Until::NextStop, WorkerCount::all()).unwrap();
    }

    /// The M6 exit (spec 03 §5.11-§5.14): over four seasons a club whose manager holds no
    /// brief for an idea sees it pay for a rival, tries it, makes it regular, and drops it
    /// once more of the division has the answer, when the idea brings under half of what
    /// it seemed to when he began. One of the first three worlds must show it.
    #[test]
    #[ignore = "four seasons, up to three times: run in release"]
    fn an_idea_is_seen_tried_answered_and_dropped() {
        // One world in four has such a club within four seasons (6 of 24 by
        // `diag_whole_rounds`, before and after board model 4), so none in 24 would be
        // luck once in a thousand: 0.75^24.
        assert!((1..=24).any(|seed| whole_rounds(seed) > 0), "no club went the whole way round");
    }

    /// The clubs that went the whole way round in four seasons of the world of `seed`.
    fn whole_rounds(seed: u64) -> usize {
        let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, US, MatchEngine::V2).unwrap();
        Systems { ideas: true, contracts: true, development: true, ..Systems::new_career(MatchEngine::V2) }
            .enable(&mut world).unwrap();
        let mut turned = 0;
        // The division's mean answer to each idea at each stop.
        let mut answers: Vec<(SimInstant, [f64; 2])> = Vec::new();
        while turned < 4 {
            step(&mut world);
            turned += usize::from(world.season_ended());
            let view = world.ideas_view().unwrap();
            let mean = |i: usize| view.rows.iter().map(|r| r.ideas[i].answer).sum::<f64>() / view.rows.len() as f64;
            answers.push((world.now(), [mean(0), mean(1)]));
        }
        check_ideas(&world);
        let known = |at: SimInstant, idea: Idea| {
            answers[answers.partition_point(|a| a.0 < at).min(answers.len() - 1)].1[idea as usize]
        };
        let changes = world.ideas_view().unwrap().changes;
        changes.iter().filter(|tried| {
            let (team, idea) = (tried.team, tried.idea);
            let after: Vec<&IdeaChange> = changes.iter()
                .filter(|c| c.team == team && c.idea == idea && c.at > tried.at).collect();
            let Some(end) = after.iter().position(|c| c.to == Stage::Dormant) else { return false };
            let phi = career::philosophy_of(world.rng(), world.manager_key(team, tried.at));
            let took = tried.from == Stage::Aware && tried.to == Stage::Trial && !tried.brought
                && !career::believes(idea, phi) && tried.worth >= ideas::family(idea).least
                && after[..end].iter().any(|c| c.to == Stage::Regular)
                && after[end].worth < tried.worth / 2.0
                && known(tried.at, idea) < known(after[end].at, idea) && known(after[end].at, idea) > 0.5;
            if took {
                println!("{team:?} {idea:?}: {} {:+.4} to {} {:+.4}", tried.at, tried.worth, after[end].at, after[end].worth);
            }
            took
        }).count()
    }

    /// In how many worlds a club goes the whole way round (`SEED`, a list).
    #[test]
    #[ignore = "diagnostic: run in release"]
    fn diag_whole_rounds() {
        for seed in std::env::var("SEED").unwrap_or("1".into()).split(',').map(|s| s.parse().unwrap()) {
            println!("seed {seed}: {} clubs", whole_rounds(seed));
        }
    }

    /// How the ideas go round a country over `SEASONS` seasons (`PACK`, `SEED`): who uses
    /// each, how often, what it brought, how often it was answered, and every change of mind.
    #[test]
    #[ignore = "diagnostic: run in release"]
    fn diag_ideas_career() {
        let var = |name: &str, or: &str| std::env::var(name).unwrap_or(or.into());
        let pack: &'static str = Box::leak(var("PACK", crate::PREMIER_LEAGUE).into_boxed_str());
        let seasons: usize = var("SEASONS", "4").parse().unwrap();
        for seed in var("SEED", "1").split(',').map(|s| s.parse().unwrap()) {
            let mut world = World::new_league(pack, seed, crate::league_clubs(pack).unwrap()[0].id, MatchEngine::V2).unwrap();
            let long = seasons > 1;
            Systems { ideas: true, contracts: long, development: long, sackings: true, ..Systems::new_career(MatchEngine::V2) }
                .enable(&mut world).unwrap();
            println!("{pack}, seed {seed}");
            let mut month = 0;
            let mut turned = 0;
            while turned < seasons {
                let ended = world.season_ended();
                turned += usize::from(ended);
                if turned == seasons {
                    break;
                }
                step(&mut world);
                let now = world.now().to_london().date();
                use chrono::Datelike;
                let of = now.year() * 12 + now.month0() as i32;
                if of == month || !matches!(now.month(), 9 | 11 | 1 | 3 | 5) {
                    continue;
                }
                month = of;
                let view = world.ideas_view().unwrap();
                for idea in Idea::ALL {
                    let rows: Vec<&IdeaStanding> = view.rows.iter().map(|r| &r.ideas[idea as usize]).collect();
                    let count = |stage| rows.iter().filter(|r| r.stage == stage).count();
                    let sum = |f: &dyn Fn(&IdeaStanding) -> f64| rows.iter().map(|r| f(r)).sum::<f64>();
                    let (used, not) = (sum(&|r| r.seen.used), sum(&|r| r.seen.not));
                    println!(
                        "{now} {idea:?}: trial {}, regular {}, occasional {}, dormant {}; {:.0} used \
                         ({:.0}% of moments, {:.0}% met) for {:+.4} against {:+.4}; belief {:+.4}; \
                         answers {:.2}",
                        count(Stage::Trial), count(Stage::Regular), count(Stage::Occasional),
                        count(Stage::Dormant), used, 100.0 * used / (used + not),
                        100.0 * sum(&|r| r.seen.met) / used.max(1.0), sum(&|r| r.seen.gain) / used.max(1.0),
                        sum(&|r| r.seen.usual) / not.max(1.0), sum(&|r| r.belief.worth) / rows.len() as f64,
                        sum(&|r| r.answer) / rows.len() as f64,
                    );
                }
            }
            let view = world.ideas_view().unwrap();
            for change in &view.changes {
                let name = view.rows.iter().find(|r| r.team == change.team).map_or("?", |r| &r.code);
                println!(
                    "  {} {name} {:?} {:?} -> {:?}{} ({:+.4})", change.at.to_london().date(), change.idea,
                    change.from, change.to, if change.brought { ", with a new manager" } else { "" }, change.worth,
                );
            }
            // How often a manager leaves his usual plan (its most common setting under him).
            let state = world.matchday().unwrap();
            let mut played: BTreeMap<(TeamId, Hire), BTreeMap<String, u32>> = BTreeMap::new();
            for event in &world.calendar {
                let EventKind::Fixture(fixture) = event.kind else { continue };
                let Some(plans) = state.played.get(&event.id).and_then(|p| p.v2.as_ref()) else { continue };
                for (side, team) in [fixture.home, fixture.away].into_iter().enumerate() {
                    let plan = &plans.plans[side];
                    let key = format!("{} {} {} {:?}", plan.line, plan.press, plan.directness, plan.instructions);
                    let hire = world.hire_at(team, kickoff(event.at));
                    *played.entry((team, hire)).or_default().entry(key).or_default() += 1;
                }
            }
            let all: u32 = played.values().flat_map(|plans| plans.values()).sum();
            let usual: u32 = played.values().filter_map(|plans| plans.values().max()).sum();
            println!("Plans off the manager's usual one: {:.0}% of {all}", 100.0 * f64::from(all - usual) / f64::from(all));
            check_ideas(&world);
        }
    }
}
