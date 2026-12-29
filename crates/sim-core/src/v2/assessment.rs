//! First possession-value grades (spec 05 §5.9-5.10). The same signed state change
//! belongs to both teams' ledgers. Unattributed credit stays with the team.

use crate::fmath::Exact as _;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    Event, EventKind, MatchInput, MatchOutput, Outcome, ValueTable, engine, tactics::Role, value,
};
use crate::{PersonId, engine::MATCH_SECONDS};

const N: usize = 6;
const RESIDUAL_WEIGHT: f64 = 0.45;
const LOSS_CAP: f64 = 0.025;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Category {
    Attacking,
    Chances,
    Progression,
    Carrying,
    Defending,
    Goalkeeping,
}

impl Category {
    pub const ALL: [Self; N] = [
        Self::Attacking, Self::Chances, Self::Progression, Self::Carrying, Self::Defending,
        Self::Goalkeeping,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Attacking => "Attacking",
            Self::Chances => "Chance creation",
            Self::Progression => "Progression",
            Self::Carrying => "Carrying",
            Self::Defending => "Defending",
            Self::Goalkeeping => "Goalkeeping",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GradeAction {
    pub chain: u32,
    pub minute: u32,
    pub category: Category,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Assessment {
    /// Tenths of a point; absent for an appearance under 15 minutes.
    pub grade_tenths: Option<u8>,
    /// Each category's difference from role expectations, in tenths of a point.
    pub category_tenths: [i16; N],
    pub actions: Vec<GradeAction>,
}

impl Assessment {
    pub fn grade(&self) -> Option<f64> {
        self.grade_tenths.map(|grade| f64::from(grade) / 10.0)
    }
}

struct Appearance {
    role: Role,
    on: f64,
    off: f64,
    credit: [f64; N],
    actions: Vec<(f64, GradeAction)>,
}

impl Appearance {
    fn add(&mut self, category: Category, credit: f64, e: &Event, clock: f64) {
        self.credit[category as usize] += credit;
        if credit.abs() >= 0.005 {
            self.actions.push((credit.abs(), GradeAction {
                chain: e.chain,
                minute: ((clock / 60.0) as u32 + 1).min(90),
                category,
            }));
        }
    }

    fn minutes(&self) -> f64 {
        (self.off - self.on) / 60.0
    }

    fn assessment(mut self) -> Assessment {
        let minutes = self.minutes();
        let (expected, sd) = role_baseline(self.role);
        let scale = (minutes / 90.0).max(0.0);
        let factor = 0.85 * (minutes / (minutes + 30.0)).sqrt()
            / (sd * scale.exact_powf(0.4).max(0.5));
        let mut points =
            std::array::from_fn(|k| 10.0 * factor * (self.credit[k] - expected[k] * scale));
        let total = points.iter().sum::<f64>();
        let capped = total.clamp(-65.0, 35.0);
        if capped != total {
            points.iter_mut().for_each(|point| *point *= capped / total);
        }
        let mut category_tenths = points.map(|point| point.floor() as i16);
        let mut order = [0, 1, 2, 3, 4, 5];
        order.sort_by(|&a, &b| points[b].fract().rem_euclid(1.0)
            .total_cmp(&points[a].fract().rem_euclid(1.0)));
        let delta = capped.round() as i16;
        let remaining = (delta - category_tenths.iter().sum::<i16>()).max(0) as usize;
        for &k in order.iter().take(remaining) {
            category_tenths[k] += 1;
        }
        self.actions.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut actions = Vec::<GradeAction>::new();
        for (_, action) in self.actions {
            if actions.len() == 3 {
                break;
            }
            if actions.iter().all(|prior| prior.chain != action.chain) {
                actions.push(action);
            }
        }
        Assessment {
            grade_tenths: (minutes + 1e-6 >= 15.0).then_some((65 + delta) as u8),
            category_tenths,
            actions,
        }
    }
}

/// Per-90 category means and total-credit SD from `diag_grade_baselines`.
fn role_baseline(role: Role) -> ([f64; N], f64) {
    match role {
        Role::Keeper => ([0.0, 0.0, 0.141, 0.0, 0.008, -0.015], 0.393),
        Role::CentreBack => ([0.031, 0.015, 0.203, 0.009, 0.099, 0.0], 0.205),
        Role::FullBack => ([0.019, 0.039, 0.102, 0.013, 0.039, 0.0], 0.182),
        Role::Holder => ([0.004, 0.019, 0.236, 0.009, 0.154, 0.0], 0.166),
        Role::Midfielder => ([-0.004, 0.059, 0.061, 0.021, 0.134, 0.0], 0.280),
        Role::Creator => ([-0.010, 0.057, 0.072, 0.017, 0.183, 0.0], 0.281),
        Role::InsideForward => ([0.001, 0.082, -0.285, 0.060, 0.094, 0.0], 0.348),
        Role::Winger => ([0.006, 0.077, -0.126, 0.015, 0.108, 0.0], 0.214),
        Role::Striker => ([0.103, 0.049, -0.485, 0.148, 0.175, 0.0], 0.524),
    }
}

fn before(e: &Event, values: &ValueTable) -> Option<f64> {
    let index = match e.kind {
        EventKind::KickOff => value::KICK_OFF,
        EventKind::GoalKick => value::GOAL_KICK,
        EventKind::Corner => value::CORNER,
        EventKind::FreeKick => value::FREE_KICK + usize::from(e.from.0),
        EventKind::ThrowIn if e.outcome == Outcome::None && e.flags & engine::F_LONG_THROW == 0 => {
            value::THROW_IN + usize::from(e.from.0)
        }
        EventKind::Penalty => value::PENALTY,
        EventKind::Pass | EventKind::Carry | EventKind::Dribble | EventKind::Cross
        | EventKind::Shot | EventKind::Clearance => {
            if e.v_pre != 0.0 {
                return Some(f64::from(e.v_pre));
            }
            value::open_index(e.from, e.flags & engine::F_TRANSITION != 0, 1, 5)
        }
        _ => return None,
    };
    Some(values.get(index))
}

/// Reads the next recorded value in the fixed perspective of the previous event.
fn continuation(from: &Event, to: &Event, value: f64) -> f64 {
    if from.team == to.team { value } else { -value }
}

pub(crate) fn grade_match(
    input: &MatchInput,
    out: &MatchOutput,
    until: u32,
    values: &ValueTable,
) -> BTreeMap<PersonId, Assessment> {
    appearances(input, out, until, values).into_iter()
        .map(|(id, appearance)| (id, appearance.assessment())).collect()
}

fn appearances(
    input: &MatchInput,
    out: &MatchOutput,
    until: u32,
    values: &ValueTable,
) -> BTreeMap<PersonId, Appearance> {
    use EventKind::*;

    let end = f64::from(until);
    let mut players = BTreeMap::<PersonId, Appearance>::new();
    let roles = |slot: usize| {
        input.teams[slot / 11].plan.slots_under(out.rules)[slot % 11].role
    };
    let start = |slot, on| Appearance {
        role: roles(slot), on, off: end, credit: [0.0; N], actions: Vec::new(),
    };
    let mut slots: [PersonId; 22] = std::array::from_fn(|k| {
        let id = input.teams[k / 11].players[k % 11].id;
        players.insert(id, start(k, 0.0));
        id
    });
    let mut on_pitch = [true; 22];
    let events = &out.events;
    let event_end = if until < MATCH_SECONDS {
        events.partition_point(|e| out.clock(e.t) < end)
    } else {
        events.len()
    };
    let mut previous_run: Option<&Event> = None;
    let mut previous_mark: Option<&Event> = None;
    let mut next = 0;
    for (i, e) in events[..event_end].iter().enumerate() {
        let clock = out.clock(e.t).min(end);
        let slot = usize::from(e.actor);
        let id = slots[slot];
        match e.kind {
            Sub => {
                let bench = usize::from(e.target.expect("substitute"));
                let player = input.teams[slot / 11].bench[bench].id;
                players.get_mut(&id).expect("player on").off = clock;
                slots[slot] = player;
                players.insert(player, start(slot, clock));
            }
            Red => {
                on_pitch[slot] = false;
                players.get_mut(&id).expect("dismissed player").off = clock;
            }
            Run if e.flags & engine::F_RUN_OVERLAP != 0 => previous_run = Some(e),
            MarkLost => previous_mark = Some(e),
            _ => {}
        }
        let Some(pre) = before(e, values) else { continue };
        if next <= i {
            next = i + 1;
            while next < event_end
                && before(&events[next], values).is_none()
                && !matches!(events[next].kind, HalfTime | FullTime)
            {
                next += 1;
            }
        }
        let after = events[..event_end].get(next).and_then(|e| before(e, values).map(|v| (e, v)));
        let post = after.map_or_else(
            || if next == event_end && until < MATCH_SECONDS && e.v_post != 0.0 {
                f64::from(e.v_post)
            } else { 0.0 },
            |(to, v)| continuation(e, to, v),
        );
        let mut credit = |person, category, amount| {
            players.get_mut(&person).expect("appearance").add(category, amount, e, clock);
        };
        let keeper = if e.team == 0 { 11 } else { 0 };
        if e.kind == Shot {
            let xg = f64::from(e.xg);
            let goal = f64::from(u8::from(e.outcome == Outcome::Goal));
            credit(id, Category::Attacking, xg - pre + RESIDUAL_WEIGHT * (goal - xg));
            if on_pitch[keeper] && e.flags & engine::F_PENALTY == 0
                && matches!(e.outcome, Outcome::Goal | Outcome::Saved)
            {
                // M2 has no placement model. Condition on getting the shot on target,
                // then credit the save or concession and the observed rebound or hold.
                let on_target = xg + (1.0 - xg) * 0.35;
                let expected = (xg / on_target).min(1.0);
                let continuation = if goal == 0.0 { 0.7 * (0.025 - post) } else { 0.0 };
                credit(slots[keeper], Category::Goalkeeping, RESIDUAL_WEIGHT * (expected - goal)
                    * (1.0 - 0.025) + continuation);
            }
            continue;
        }
        let delta = post - pre;
        let opponent_has_ball = after.is_some_and(|(to, _)| to.team != e.team);
        let category = match e.kind {
            Pass | Cross if after.is_some_and(|(to, _)| to.team == e.team
                && (to.kind == Shot || to.from.band() == 5)) => Category::Chances,
            Pass | Cross => Category::Progression,
            Carry | Dribble => Category::Carrying,
            Clearance => Category::Defending,
            _ => continue,
        };
        let run = previous_run.filter(|run| run.team == e.team && run.chain == e.chain
            && e.t - run.t <= 6.0 && e.flags & engine::F_OVERLAP_LIVE != 0);
        let run_gain = if run.is_some() && delta > 0.0 { delta * 0.25 } else { 0.0 };
        if let Some(run) = run.filter(|_| run_gain > 0.0) {
            credit(slots[usize::from(run.actor)], Category::Chances, run_gain);
            previous_run = None;
            if let Some(mark) = previous_mark.filter(|mark| mark.chain == e.chain
                && mark.target == Some(run.actor) && (mark.t - run.t).abs() <= 6.0)
            {
                credit(slots[usize::from(mark.actor)], Category::Defending, -run_gain);
                previous_mark = None;
            }
        }
        let own = delta - run_gain;
        let loss = if opponent_has_ball { own.max(-LOSS_CAP) } else { own };
        credit(id, category, loss);
        if let Some((to, _)) = after.filter(|(to, _)| to.team != e.team && to.chain != e.chain)
            && matches!(e.outcome, Outcome::Intercepted | Outcome::Lost | Outcome::Blocked)
            && !matches!(to.kind, KickOff | GoalKick | FreeKick | ThrowIn | Corner | Penalty)
        {
            credit(slots[usize::from(to.actor)], Category::Defending, -delta);
        }
    }
    players
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grade_categories_add_to_displayed_grade_even_when_capped() {
        for credit in [[0.03, -0.05, 0.02, -0.03, 0.16, 0.0], [4.0; N], [-4.0; N]] {
            let grade = Appearance {
                role: Role::CentreBack, on: 0.0, off: 5400.0, credit, actions: Vec::new(),
            }.assessment();
            assert_eq!(65 + grade.category_tenths.iter().sum::<i16>(),
                i16::from(grade.grade_tenths.unwrap()));
        }
    }

    #[test]
    #[ignore = "simulation fit for the M2 role expectations"]
    fn diag_grade_baselines() {
        use crate::v2::{Formation, Plan, Squads, simulate};
        use rayon::prelude::*;
        let squads = Squads::premier_league(11).unwrap();
        let values = ValueTable::cached();
        let codes = squads.codes();
        let forms = [Formation::F433, Formation::F4231, Formation::F442];
        let rows = (0..570).into_par_iter().map(|i| {
            let home = i % 20;
            let away = (home + 1 + (i / 20) % 19) % 20;
            let team = |club: usize, shape| squads.team(squads.club(&codes[club]).unwrap(),
                Plan { formation: shape, ..Plan::default() });
            let input = squads.input(team(home, forms[i % 3]), team(away, forms[(i / 3) % 3]),
                i as u64 + 1, 11);
            let out = simulate(&input, values);
            appearances(&input, &out, MATCH_SECONDS, values)
        }).collect::<Vec<_>>();
        let mut by_role = [(0.0, [0.0; N], 0.0); 9];
        for appearance in rows.iter().flat_map(|match_rows| match_rows.values()) {
            let (count, categories, squares) = &mut by_role[appearance.role as usize];
            *count += 1.0;
            let credit = appearance.credit;
            for (total, value) in categories.iter_mut().zip(credit) {
                *total += value;
            }
            *squares += credit.iter().sum::<f64>().powi(2);
        }
        for role in [Role::Keeper, Role::FullBack, Role::CentreBack, Role::Holder,
            Role::Midfielder, Role::Creator, Role::InsideForward, Role::Winger, Role::Striker]
        {
            let (count, categories, squares) = by_role[role as usize];
            let means = categories.map(|c| c / count);
            let sd = (squares / count - means.iter().sum::<f64>().powi(2)).sqrt();
            println!("{role:?} ({count:.0}): {means:.3?}, {sd:.3}");
        }
    }
}
