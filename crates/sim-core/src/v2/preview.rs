//! Instruction preview v1 (spec 03 §5.4): what a plan leaves behind the ball and which
//! channels it opens, worked out from the shapes alone. It runs no match and reads no
//! player, so it shows only what the tactics board shows, and it uses the engine's own
//! positioning and exposure rules (`tactics::in_possession`, `covers`, `caught_ahead`),
//! so the board and the match cannot disagree about who is caught upfield.

use serde::Serialize;

use super::{
    CornerRoutine, Instructions, Plan, SlotRole, Triggers,
    geom::Pt,
    tactics::{self, Phase, Role},
};

/// Turnover spots in the opponent's half: band centres 3 and 4 by the five lanes.
const SPOT_BANDS: [f64; 2] = [3.0, 4.0];
const LANES: usize = 5;
const SPOTS: f32 = (SPOT_BANDS.len() * LANES) as f32;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Preview {
    pub formation: &'static str,
    /// Outfielders behind the ball when possession is lost in the opponent's half, on
    /// average over the turnover spots.
    pub rest_defence: f32,
    /// For each lane from the left, the share of those turnovers that leave its own-half
    /// channel open (the engine opens a covering defender's lanes from our goal to
    /// halfway at once).
    pub exposed: [f32; LANES],
    /// Who is caught upfield, with the share of turnovers.
    pub caught: Vec<(&'static str, f32)>,
    /// Height of the back line with the ball on halfway, metres from our goal.
    pub back_line_m: f32,
    /// Space between the back line and the keeper at that moment, metres.
    pub behind_line_m: f32,
    /// How far from our goal the ball must be before the team presses, metres.
    pub press_from_m: f32,
    /// One benefit and one bill for each instruction the plan sets.
    pub trades: Vec<Trade>,
    /// The formation's slots in team-sheet order, for drawing the board.
    pub slots: Vec<SlotShape>,
}

/// A slot's role and its four reference positions as `[band, lane]` (spec 03 §5.1):
/// bands 0-5 from our goal, lanes 0-4 from the left.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SlotShape {
    pub label: &'static str,
    /// Spec 03 role code, e.g. `WA-T`.
    pub role: &'static str,
    /// The role's duty: `hold`, `mix` or `push`.
    pub duty: &'static str,
    /// Squad unit: GK, DEF, MID or FWD.
    pub unit: &'static str,
    /// The position the slot asks for (spec 04 §5.5), e.g. `LB`.
    pub position: crate::positions::Pos,
    pub build: [f32; 2],
    pub attack: [f32; 2],
    pub defence: [f32; 2],
    pub transition: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trade {
    pub instruction: &'static str,
    pub benefit: String,
    pub bill: String,
}

impl Preview {
    /// Share of turnovers that open the left channel (lanes 0-1 of the own half), the
    /// zone the overlap experiment measures.
    pub fn left_channel(&self) -> f32 {
        self.exposed[0].max(self.exposed[1])
    }

    /// Mean share of own-half channels open after a turnover.
    pub fn open(&self) -> f32 {
        self.exposed.iter().sum::<f32>() / LANES as f32
    }
}

/// The board's view of the plan, before the trades.
fn shape(plan: &Plan) -> Preview {
    let slots = plan.slots();
    let mut exposed = [0_u32; LANES];
    let mut caught = vec![0_u32; slots.len()];
    let mut behind = 0_u32;
    for band in SPOT_BANDS {
        for lane in 0..LANES {
            let ball = Pt::grid(band, lane as f64);
            let mut open = [false; LANES];
            for (index, slot) in slots.iter().enumerate() {
                if slot.role == Role::Keeper {
                    continue;
                }
                let at = tactics::in_possession(index, slot, plan, Phase::Possession, ball);
                if at.x < ball.x {
                    behind += 1;
                }
                let lanes = tactics::covers(slot);
                if !lanes.is_empty() && tactics::caught_ahead(at, ball) {
                    caught[index] += 1;
                    for &l in lanes {
                        open[usize::from(l)] = true;
                    }
                }
            }
            for (lane, &o) in exposed.iter_mut().zip(&open) {
                *lane += u32::from(o);
            }
        }
    }
    let halfway = Pt::grid(2.5, 2.0);
    let line: Vec<f64> = slots
        .iter()
        .filter(|slot| slot.role == Role::CentreBack)
        .map(|slot| tactics::target(slot, plan, Phase::Defence, halfway).x)
        .collect();
    let back_line = line.iter().sum::<f64>() / line.len().max(1) as f64;
    let keeper = slots
        .iter()
        .find(|slot| slot.role == Role::Keeper)
        .map_or(0.0, |slot| tactics::target(slot, plan, Phase::Defence, halfway).x);
    let [defenders, midfielders, forwards] = plan.formation.units();
    let units = std::iter::once("GK")
        .chain(std::iter::repeat_n("DEF", defenders))
        .chain(std::iter::repeat_n("MID", midfielders))
        .chain(std::iter::repeat_n("FWD", forwards));
    Preview {
        formation: plan.formation.label(),
        rest_defence: behind as f32 / SPOTS,
        exposed: exposed.map(|n| n as f32 / SPOTS),
        caught: slots
            .iter()
            .zip(&caught)
            .filter(|(_, n)| **n > 0)
            .map(|(slot, &n)| (slot.label, n as f32 / SPOTS))
            .collect(),
        back_line_m: back_line as f32,
        behind_line_m: (back_line - keeper) as f32,
        // The engine presses once the ball's band reaches 3.8 − 2·press (own frame).
        press_from_m: ((3.8 - 2.0 * plan.press + 0.5) * 17.5) as f32,
        trades: Vec::new(),
        slots: slots
            .iter()
            .zip(units)
            .zip(plan.formation.positions())
            .enumerate()
            .map(|(index, ((slot, unit), position))| {
                let at = |(band, lane): (f64, f64)| [band as f32, lane as f32];
                let choice = plan.roles.of(plan.formation, index);
                SlotShape {
                    label: slot.label,
                    role: choice.role.code(),
                    duty: choice.duty.key(),
                    unit,
                    position,
                    build: at(slot.build),
                    attack: at(slot.attack),
                    defence: at(slot.defence),
                    transition: at(slot.transition),
                }
            })
            .collect(),
    }
}

/// Distance between the two widest outfielders in possession with the ball in the middle
/// of their half, metres.
fn spread(plan: &Plan) -> f64 {
    let ball = Pt::grid(3.0, 2.0);
    let ys: Vec<f64> = plan
        .slots()
        .iter()
        .enumerate()
        .filter(|(_, slot)| slot.role != Role::Keeper)
        .map(|(index, slot)| tactics::in_possession(index, slot, plan, Phase::Possession, ball).y)
        .collect();
    let max = ys.iter().copied().fold(f64::MIN, f64::max);
    let min = ys.iter().copied().fold(f64::MAX, f64::min);
    max - min
}

/// Team instructions T2-T6 (spec 03 §5.3): each notch's engine change and its bill.
fn instruction_trades(plan: &Plan, trades: &mut Vec<Trade>) {
    let orders = plan.instructions;
    let neutral = Instructions::default();
    if orders.tempo != 0 {
        let high = orders.tempo > 0;
        trades.push(Trade {
            instruction: if high { "Higher tempo" } else { "Slower tempo" },
            benefit: if high {
                format!(
                    "On-ball actions take {:.0}% less time: the ball moves before their \
                     block sets, and the match has more possessions.",
                    100.0 * (1.0 - orders.action_time())
                )
            } else {
                format!(
                    "Carriers take their time: fewer possessions for them to break from, and \
                     legs last (efforts cost ×{:.2}).",
                    orders.load()
                )
            },
            bill: if high {
                format!(
                    "Under pressure the carrier decides on a shorter look ({:.0}% more \
                     pressure in his choice) and gives the ball away more; efforts cost \
                     ×{:.2}, so legs go sooner.",
                    100.0 * (orders.haste() - 1.0),
                    orders.load()
                )
            } else {
                "Their block has time to set: fewer shots, and fewer possessions for both \
                 sides."
                    .into()
            },
        });
    }
    if orders.width != 0 {
        let wide = orders.width > 0;
        let was = spread(&Plan { instructions: Instructions { width: 0, ..orders }, ..*plan });
        let now = spread(plan);
        trades.push(Trade {
            instruction: if wide { "Play wider" } else { "Play narrower" },
            benefit: if wide {
                format!(
                    "In possession the team spans {now:.0} m (normally {was:.0} m): their \
                     block has to stretch, and the wide men receive with space."
                )
            } else {
                format!(
                    "In possession the team spans {now:.0} m (normally {was:.0} m): short \
                     support in the middle, and more players close to a loss there."
                )
            },
            bill: if wide {
                "Passes between our own players are longer, and the gaps between them are \
                 theirs on the turnover."
                    .into()
            } else {
                "Their block squeezes in too: the middle gets crowded, and there are fewer \
                 crossing angles."
                    .into()
            },
        });
    }
    if orders.shooting != 0 {
        let odds = libm::exp(orders.shot_logit_out());
        let more = orders.shooting > 0;
        trades.push(Trade {
            instruction: if more { "Shoot on sight" } else { "Work the ball into the box" },
            benefit: if more {
                format!(
                    "Shots from outside the box ×{odds:.1} in choice odds: a strike whenever \
                     a shooter has a sight of goal."
                )
            } else {
                format!(
                    "Shots from outside the box ×{odds:.2}: the carrier looks for a pass into \
                     a better chance."
                )
            },
            bill: if more {
                "Long-range efforts are low-xG chances, and fewer moves reach the box.".into()
            } else {
                "Fewer efforts at goal; more moves are broken up before a shot.".into()
            },
        });
    }
    if orders.crossing != 0 {
        let odds = libm::exp(orders.cross_logit());
        let early = orders.crossing > 0;
        let from = 105.0 - orders.cross_from();
        let usual = 105.0 - neutral.cross_from();
        trades.push(Trade {
            instruction: if early { "Cross early" } else { "Work it to the by-line" },
            benefit: if early {
                format!(
                    "Crosses from up to {from:.0} m out (normally {usual:.0} m), ×{odds:.1} \
                     in choice odds: more balls for the forwards to attack."
                )
            } else {
                format!(
                    "Crosses only from within {from:.0} m of the by-line (normally \
                     {usual:.0} m), ×{odds:.2} in choice odds: the ball is worked into the \
                     box instead."
                )
            },
            bill: if early {
                "Deliveries from deeper travel further, so the keeper and the back line meet \
                 more of them, and fewer moves get into the final third."
                    .into()
            } else {
                "Getting to the by-line costs touches: more moves die on the way, some in \
                 our own half."
                    .into()
            },
        });
    }
    if orders.risk != 0 {
        let bold = orders.risk > 0;
        trades.push(Trade {
            instruction: if bold { "More risk" } else { "Less risk" },
            benefit: if bold {
                format!(
                    "A lost ball weighs ×{:.3} in the carrier's choice: more forward passes \
                     that may not arrive but hurt them when they do.",
                    orders.fail_weight()
                )
            } else {
                format!(
                    "A lost ball weighs ×{:.3} in the carrier's choice: the safe option \
                     first, and fewer breaks against us.",
                    orders.fail_weight()
                )
            },
            bill: if bold {
                "More moves break down, often where we are open to the break.".into()
            } else {
                "Fewer forward passes: attacks stall against a set block.".into()
            },
        });
    }
    if orders.counter != 0 {
        let go = orders.counter > 0;
        let odds = libm::exp(orders.counter_logit());
        trades.push(Trade {
            instruction: if go { "Counter on regain" } else { "Keep the ball on regain" },
            benefit: if go {
                format!(
                    "In the first 4 s after winning it, forward passes ×{odds:.2} in choice \
                     odds, and the forwards run in behind more: attacks before their shape \
                     is back."
                )
            } else {
                format!(
                    "In the first 4 s after winning it, forward passes ×{odds:.2}: the ball \
                     is kept rather than forced."
                )
            },
            bill: if go {
                format!(
                    "The forwards stay {:.0} m higher without the ball, so the midfield has \
                     less help, and hurried first passes are lost more often.",
                    orders.forwards_hold()
                )
            } else {
                "Their defence is back in shape before we attack: fewer counters.".into()
            },
        });
    }
    if orders.compact != 0 {
        let tight = orders.compact > 0;
        trades.push(Trade {
            instruction: if tight { "Compact block" } else { "Stretched block" },
            benefit: if tight {
                format!(
                    "Lines {:.0}% closer together and the block shifts {:.0}% further across \
                     to the ball: little room between the lines.",
                    100.0 * (1.0 - orders.line_gaps()),
                    100.0 * (orders.shift_across(super::engine::RULES) - 1.0)
                )
            } else {
                format!(
                    "Lines {:.0}% further apart and less shift to the ball: the far side and \
                     the flanks stay covered.",
                    100.0 * (orders.line_gaps() - 1.0)
                )
            },
            bill: if tight {
                "The far side and the flanks are theirs: switches of play and crosses get \
                 through."
                    .into()
            } else {
                "Space between the lines for their midfield to receive and turn.".into()
            },
        });
    }
    if orders.funnel != 0 {
        let wide = orders.funnel < 0;
        trades.push(Trade {
            instruction: if wide { "Show them wide" } else { "Show them inside" },
            benefit: format!(
                "Their carriers' options {} lose {:.1} in choice logit: play is pushed {}.",
                if wide { "inside" } else { "toward the touchline" },
                Instructions::FUNNEL_LOGIT,
                if wide { "out to the flanks, where chances are poorer" } else {
                    "into our midfield's numbers"
                }
            ),
            bill: if wide {
                format!(
                    "We give them the touchline: their passes and crosses down it succeed \
                     more (+{:.1} in logit), and we win the ball out wide, far from a counter.",
                    Instructions::FUNNEL_GIVE
                )
            } else {
                "We give them the middle, the most dangerous area if they get through.".into()
            },
        });
    }
    let (t, d) = (orders.triggers, Triggers::default());
    if t != d {
        let words = [
            ("a back pass", t.back_pass, d.back_pass, Triggers::BACK_PASS),
            ("a keeper or centre-back on the ball", t.keeper, d.keeper, Triggers::KEEPER),
            ("the ball by the touchline", t.touchline, d.touchline, Triggers::TOUCHLINE),
            ("a man with his back to goal", t.back_to_goal, d.back_to_goal, Triggers::BACK_TO_GOAL),
            ("a carrier slower than our nearest man", t.slow_carrier, d.slow_carrier,
                Triggers::SLOW_CARRIER),
        ];
        let added: Vec<String> = words
            .iter()
            .filter(|w| w.1 && !w.2)
            .map(|w| format!("{} (+{:.1} logit to engage)", w.0, w.3))
            .collect();
        let dropped: Vec<&str> = words.iter().filter(|w| !w.1 && w.2).map(|w| w.0).collect();
        let mut benefit = Vec::new();
        let mut bill = Vec::new();
        if !added.is_empty() {
            benefit.push(format!(
                "The nearest players go to the ball on {}: regains at the moments we pick.",
                added.join(", ")
            ));
            bill.push(
                "More sprints, and each press that is played through leaves the pressers \
                 above the ball."
                    .to_string(),
            );
        }
        if !dropped.is_empty() {
            benefit.push(format!(
                "No press on {}: fresher legs and the shape kept.",
                dropped.join(", ")
            ));
            bill.push(format!("They build freely from {}.", dropped.join(", ")));
        }
        trades.push(Trade {
            instruction: "Press triggers",
            benefit: benefit.join(" "),
            bill: bill.join(" "),
        });
    }
    if orders.tackling != 0 {
        let hard = orders.tackling > 0;
        let duel = orders.duel_logit();
        trades.push(Trade {
            instruction: if hard { "Get stuck in" } else { "Stay on your feet" },
            benefit: if hard {
                format!(
                    "Their take-ons, contested carries and passes to a man we are tight on \
                     lose {:.2} in logit: more duels and second balls won.",
                    -duel
                )
            } else {
                format!(
                    "Fouls ×{:.2} in odds and fewer bookings: fewer free kicks around our box.",
                    orders.foul_mult()
                )
            },
            bill: if hard {
                format!(
                    "Fouls ×{:.2} in odds and more bookings, a defender beaten in a take-on \
                     is left {:.0} m behind (normally 4), and 8% more running load.",
                    orders.foul_mult(),
                    orders.beaten_by()
                )
            } else {
                format!(
                    "A defender who would have fouled pulls out and the carrier gets away, \
                     and their dribblers win more duels (+{:.2} in logit).",
                    duel
                )
            },
        });
    }
    if orders.marking != 0 {
        let zonal = orders.marking < 0;
        let (range, ratio, margin) = orders.mark_hold();
        trades.push(Trade {
            instruction: if zonal { "Zonal marking" } else { "Man-oriented marking" },
            benefit: if zonal {
                format!(
                    "Each defender takes only the man in his zone ({:.0} m around his \
                     position) and hands him on as he leaves it: the shape holds, fewer of \
                     their moves reach our box, and a beaten man has cover from {:.0} m.",
                    orders.guard_zone().unwrap_or(0.0),
                    orders.cover_radius()
                )
            } else {
                "Markers stay tight to their men all over the pitch: fewer passes into feet \
                 come off, they reach our final third less, and their dribblers are met \
                 at once."
                    .into()
            },
            bill: if zonal {
                "In front of our defensive third we stand off: they get up the pitch, we \
                 win the ball high less often, and a runner between the zones is free."
                    .into()
            } else {
                format!(
                    "Defenders follow their men up to {:.0} m and hand them on only to a \
                     team-mate {:.1}× nearer plus {:.1} m, so men are dragged out of shape and \
                     a tight marker is no cover; fouls ×{:.2} in odds.",
                    range,
                    ratio,
                    margin,
                    orders.marking_foul_mult()
                )
            },
        });
    }
    if orders.trap > 0 {
        let sprung = orders.traps(plan.line);
        trades.push(Trade {
            instruction: "Offside trap",
            benefit: if sprung {
                format!(
                    "The back line steps up as a ball is played to a runner: +{:.1} in logit \
                     on the offside call (with the line's own term, at most +{:.1}), so more \
                     of their runners are caught and fewer balls in behind come off.",
                    Instructions::TRAP_LOGIT,
                    Instructions::TRAP_CEIL
                )
            } else {
                "None behind a deep line: the trap needs a line of 0 or higher.".into()
            },
            bill: if sprung {
                format!(
                    "One defender steps late {:.0} times in 100 and plays the runner onside, \
                     and a runner who beats the trap finds the line stepping up for {:.1} s \
                     before it turns: he is through with a head start, and slow \
                     centre-backs pay most.",
                    100.0 * Instructions::TRAP_MISS,
                    Instructions::TRAP_STEP
                )
            } else {
                "None while the line is deep.".into()
            },
        });
    }
}

fn turnovers(share: f32) -> String {
    format!("{} of 10", (share * SPOTS).round() as u32)
}

/// The preview of a plan: its shape on the board and, for each instruction it sets, the
/// benefit and the bill against the same plan without it.
pub fn preview(plan: &Plan) -> Preview {
    let mut out = shape(plan);
    let base = Plan::default();
    if plan.overlap_left {
        let without = Plan { overlap_left: false, ..*plan };
        let lb = &plan.slots()[1];
        let ball = Pt::grid(4.0, 0.0);
        let at = |plan: &Plan| tactics::in_possession(1, lb, plan, Phase::Possession, ball).x;
        let without_shape = shape(&without);
        out.trades.push(Trade {
            instruction: "Overlap left",
            benefit: format!(
                "With the ball on the left in their half the left-back holds the touchline \
                 {:.0} m further upfield and runs outside the winger: an extra man out wide.",
                at(plan) - at(&without)
            ),
            bill: format!(
                "Left channel open after {} turnovers in their half (without it {}).",
                turnovers(out.left_channel()),
                turnovers(without_shape.left_channel())
            ),
        });
    }
    if plan.line != base.line {
        let neutral = shape(&Plan { line: base.line, ..*plan });
        let higher = plan.line > base.line;
        out.trades.push(Trade {
            instruction: if higher { "Higher line" } else { "Deeper line" },
            benefit: if higher {
                format!(
                    "Back line {:.0} m from goal with the ball on halfway, {:.0} m higher: the \
                     block engages sooner and squeezes their midfield.",
                    out.back_line_m,
                    out.back_line_m - neutral.back_line_m
                )
            } else {
                format!(
                    "Back line {:.0} m from goal, {:.0} m deeper: less space in behind for \
                     their runners.",
                    out.back_line_m,
                    neutral.back_line_m - out.back_line_m
                )
            },
            bill: if higher {
                format!(
                    "{:.0} m of space between the line and the keeper (was {:.0} m): balls in \
                     behind and pace become their route.",
                    out.behind_line_m, neutral.behind_line_m
                )
            } else {
                format!(
                    "The block sits deeper: more of the pitch is theirs and regains come \
                     {:.0} m further from their goal.",
                    neutral.back_line_m - out.back_line_m
                )
            },
        });
    }
    if plan.press != base.press {
        let more = plan.press > base.press;
        out.trades.push(Trade {
            instruction: if more { "Press higher" } else { "Press less" },
            benefit: if more {
                format!(
                    "The team presses wherever the ball is more than {:.0} m from our goal \
                     (default {:.0} m), with {} chasing.",
                    out.press_from_m,
                    shape(&base).press_from_m,
                    if plan.press > 0.6 { "two players" } else { "one player" }
                )
            } else {
                format!(
                    "The team keeps its shape until the ball is within {:.0} m of their goal.",
                    105.0 - out.press_from_m
                )
            },
            bill: if more {
                "More sprints: legs go sooner, and a beaten press leaves gaps behind it.".into()
            } else {
                "Their build-up goes unchallenged: fewer regains high up.".into()
            },
        });
    }
    if plan.directness != base.directness {
        let odds = libm::exp(0.35 * f64::from(plan.directness));
        out.trades.push(Trade {
            instruction: if plan.directness > 0 { "More direct" } else { "Shorter passing" },
            benefit: if plan.directness > 0 {
                format!("Passes that skip a band: ×{odds:.2} in choice odds; the ball goes forward sooner.")
            } else {
                format!("Passes that skip a band: ×{odds:.2}; patient build-up keeps the ball.")
            },
            bill: if plan.directness > 0 {
                "Longer passes fail more often, so possession comes back to them sooner.".into()
            } else {
                "Slower attacks give their block time to set.".into()
            },
        });
    }
    instruction_trades(plan, &mut out.trades);
    if plan.counter_press_s > 0.0 {
        out.trades.push(Trade {
            instruction: "Counter-press",
            benefit: format!(
                "For {:.0} s after losing the ball the nearest two chase the carrier and the outlet.",
                plan.counter_press_s
            ),
            bill: "If they play through it, two players are out of the shape.".into(),
        });
    }
    if plan.long_throw {
        out.trades.push(Trade {
            instruction: "Long throws",
            benefit: "Throw-ins in the final third go into the box, with the best headers \
                      attacking it."
                .into(),
            bill: "Centre-backs go up for them, and a near-post guard (or a quick clearance) \
                   starts their counter."
                .into(),
        });
    }
    if plan.near_post_counter {
        out.trades.push(Trade {
            instruction: "Guard the near post",
            benefit: "Two players stand at the near post against their long throws.".into(),
            bill: "The short option is left free: a taker who releases short to a full-back \
                   beats it."
                .into(),
        });
    }
    if plan.short_release {
        out.trades.push(Trade {
            instruction: "Short release",
            benefit: "When their near post is guarded, the taker throws short to the free \
                      full-back, who crosses at once."
                .into(),
            bill: "Only pays against a near-post guard; the delivery comes from deeper.".into(),
        });
    }
    let plays = plan.set_plays;
    let delivery = match plays.corner {
        CornerRoutine::Mixed => None,
        CornerRoutine::NearPost => Some((
            "Attack the six-yard line with a runner and screens.",
            "The delivery needs a tight angle and the screens can concede a foul.",
        )),
        CornerRoutine::FarPost => Some((
            "Curl the ball beyond the far post for a header back across goal.",
            "The first header is farther out and the taker needs the right delivery.",
        )),
        CornerRoutine::Flick => Some((
            "Redirect the first header into the path of the far-post runners.",
            "A shot often depends on winning both aerial contacts.",
        )),
        CornerRoutine::Short => Some((
            "Create a new crossing angle and keep an extra player back.",
            "A marker can follow the short receiver and break up the combination.",
        )),
        CornerRoutine::PullBack => Some((
            "Find a shooter at the edge of the box while the defenders guard the goal.",
            "The shot is from distance and a defender can close the receiver down.",
        )),
        CornerRoutine::Stack => Some((
            "Time three runs from a stack around the penalty spot.",
            "Blocks can concede a foul and the runners have farther to go.",
        )),
        CornerRoutine::Driven => Some((
            "Put a low ball through the box before the keeper can come for it.",
            "The delivery relies heavily on the taker's crossing skill.",
        )),
    };
    if let Some((benefit, bill)) = delivery {
        out.trades.push(Trade { instruction: plays.corner.label(),
            benefit: benefit.into(), bill: bill.into() });
    }
    if plays.throw_far_post && plan.long_throw {
        out.trades.push(Trade {
            instruction: "Far-post throws",
            benefit: "A long enough throw can go past the near-post guard.".into(),
            bill: "It needs more range and gives the keeper more time to come out.".into(),
        });
    }
    role_trades(plan, &mut out);
    out
}

/// A benefit and a bill for each slot the plan plays in other than its default role and
/// duty, from the shapes, recovery, load and choices the role sets (spec 03 §5.2).
fn role_trades(plan: &Plan, out: &mut Preview) {
    const ACTIONS: [&str; 8] = [
        "short passes",
        "forward passes",
        "long balls",
        "crosses",
        "carries",
        "dribbles",
        "shots",
        "lay-offs",
    ];
    let defaults = Plan { roles: Default::default(), ..*plan }.slots();
    let tables = plan.formation.slots();
    let defs = plan.slots();
    let neutral = shape(&Plan { roles: Default::default(), ..*plan });
    let caught = |preview: &Preview, label: &str| {
        preview.caught.iter().find(|(l, _)| *l == label).map_or(0.0, |(_, share)| *share)
    };
    for (index, ((def, base), table)) in defs.iter().zip(defaults).zip(tables).enumerate() {
        let choice = plan.roles.of(plan.formation, index);
        if choice == SlotRole::anchor_of(table) {
            continue;
        }
        let metres = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0) * 17.5;
        let attack = metres(def.attack, base.attack);
        let counter = metres(def.transition, base.transition);
        let (mut benefit, mut bill) = (Vec::new(), Vec::new());
        // Shifts under 5 m move a man within his zone; past that they change who is where.
        if attack >= 5.0 {
            benefit.push(format!("joins attacks {attack:.0} m further upfield"));
            bill.push("fewer bodies behind the ball".to_string());
        } else if attack <= -5.0 {
            benefit.push(format!("stays {:.0} m deeper when we attack", -attack));
            bill.push("one fewer man in the final third".to_string());
        } else if attack.abs() >= 1.0 {
            let way = if attack > 0.0 { "higher" } else { "deeper" };
            benefit.push(format!("sits {:.0} m {way} when we attack", attack.abs()));
        }
        if counter >= 5.0 {
            benefit.push(format!("breaks {counter:.0} m further on the counter"));
        } else if counter <= -5.0 {
            bill.push(format!("breaks {:.0} m less far on the counter", -counter));
        }
        let rec = def.recovery - base.recovery;
        let speeds = format!("({:.2}, default {:.2})", def.recovery, base.recovery);
        if rec >= 0.05 {
            benefit.push(format!("recovers faster {speeds}"));
        } else if rec <= -0.05 {
            bill.push(format!("recovers slower {speeds}"));
        }
        let deeper = def.tune.depth * 17.5;
        if deeper >= 1.0 {
            benefit.push(format!("drops {deeper:.0} m deeper when we lose the ball"));
            bill.push("less pressure on the ball after a turnover".to_string());
        } else if deeper <= -1.0 {
            benefit.push(format!("stays {:.0} m upfield when we lose the ball", -deeper));
            bill.push(format!("leaves {:.0} m more space behind him after a turnover", -deeper));
        }
        if def.tune.track >= 0.05 {
            benefit.push("follows runners further".to_string());
        } else if def.tune.track <= -0.05 {
            bill.push("lets runners go to hold his zone".to_string());
        }
        let (now, before) = (caught(out, def.label), caught(&neutral, def.label));
        if now > before + 0.05 {
            bill.push(format!("caught upfield after {} turnovers (default {})", turnovers(now),
                turnovers(before)));
        } else if now + 0.05 < before {
            benefit.push(format!("caught upfield after {} turnovers (default {})",
                turnovers(now), turnovers(before)));
        }
        if def.tune.overlap {
            benefit.push("overlaps the wide man on his flank".to_string());
        }
        if def.tune.target {
            benefit.push("the outlet for long balls, laying it off with his back to goal".into());
        }
        // A wide role can change the family the engine plays (WA-I and WA-T): compare
        // what the slot plays with what it played.
        let load = def.role.load() * def.tune.load / (base.role.load() * base.tune.load);
        if load >= 1.03 {
            bill.push(format!("tires faster (load ×{load:.2})"));
        } else if load <= 0.97 {
            benefit.push(format!("saves his legs (load ×{load:.2})"));
        }
        let (played, was) = (def.role.logit(), base.role.logit());
        let leans: Vec<(f64, &str)> = (0..8)
            .map(|k| played[k] + def.tune.logit[k] - was[k] - base.tune.logit[k])
            .zip(ACTIONS)
            .filter(|(v, _)| v.abs() >= 0.25)
            .collect();
        let more: Vec<&str> = leans.iter().filter(|(v, _)| *v > 0.0).map(|(_, a)| *a).collect();
        let fewer: Vec<&str> = leans.iter().filter(|(v, _)| *v < 0.0).map(|(_, a)| *a).collect();
        if !more.is_empty() {
            benefit.push(format!("looks for more {}", more.join(", ")));
        }
        if !fewer.is_empty() {
            bill.push(format!("fewer {}", fewer.join(", ")));
        }
        let sentence = |parts: Vec<String>, none: &str| {
            let text = if parts.is_empty() { none.to_string() } else { parts.join("; ") };
            format!("{} ({} {}): {text}.", def.label, choice.role.code(), choice.duty.key())
        };
        out.trades.push(Trade {
            instruction: choice.role.name(),
            benefit: sentence(benefit, "no change on the board"),
            bill: sentence(bill, "no cost on the board"),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::Formation;

    /// The overlap opens more of the left channel and leaves the right as it was; a
    /// higher line raises the back line and the space behind it.
    #[test]
    fn instructions_show_their_bill() {
        for formation in [Formation::F433, Formation::F4231, Formation::F442] {
            let base = Plan { formation, ..Plan::default() };
            let plain = preview(&base);
            assert!(plain.trades.is_empty());
            let overlap = preview(&Plan { overlap_left: true, ..base });
            assert!(overlap.left_channel() > plain.left_channel(), "{formation:?}");
            assert!(overlap.caught.iter().any(|(label, _)| *label == "LB"));
            assert_eq!(overlap.exposed[2..], plain.exposed[2..]);
            assert_eq!(overlap.trades.len(), 1);
            let high = preview(&Plan { line: 0.8, ..base });
            assert!(high.back_line_m > plain.back_line_m + 5.0, "{high:?}");
            assert!(high.behind_line_m > plain.behind_line_m);
        }
    }
}
