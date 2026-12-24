//! `sim-cli v2 ...`: the M2 possession-chain engine from the terminal (spec 01, spec 02
//! harness). These commands play v2 matches between the generated Premier League squads.

use std::{error::Error, path::PathBuf, time::Instant};

use clap::{Subcommand, ValueEnum};
use sim_core::v2::{
    self, Change, Command, CornerRoutine, Duty, EventKind, Formation, FreeKickChoice,
    MatchInput, MatchOutput, Marking, Outcome, Plan, RoleId, SetPlays, SlotRole, Squads,
    TeamInput, Triggers, ValueTable,
    experiment::{self, Arm, Metric, SetPieceKind, SetPieceTally},
    geom::Cell,
};

#[derive(Subcommand)]
pub enum V2Command {
    /// The matchup matrix (spec 02 §5.20): the managers' schools and shapes play each other
    /// with the same players on both sides. A diagnostic for a tactic with no bill.
    Matrix {
        /// Rounds of every pairing, each with another club's squad and both venues.
        #[arg(long, default_value_t = 200)]
        rounds: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Write the whole matrix as JSON here.
        #[arg(long)]
        json: Option<PathBuf>,
        /// Instead of the matrix, play this plan (repeat for more) against the whole field
        /// and compare each with the first. `school=<name>` starts from one of the matrix's
        /// tactics, as in `--plan "school=gegenpress 4-3-3" --plan "school=gegenpress
        /// 4-3-3,trap=off"`.
        #[arg(long = "plan")]
        plans: Vec<String>,
        /// Instead of the matrix, fit what a setting is worth against another on this many
        /// pairs of drawn plans (`matchup::fit`), and check it on the matrix.
        #[arg(long)]
        fit: Option<usize>,
    },
    /// Preview a plan from the board alone (spec 03 §5.4): rest defence, the channels a
    /// turnover leaves open, and the benefit and bill of each instruction.
    Preview {
        /// A plan as for `match --home-plan`, e.g. `433,overlap-left,line=0.5`.
        #[arg(default_value = "433")]
        plan: String,
        /// Print the preview as JSON (what the desktop's `plan_preview` returns).
        #[arg(long)]
        json: bool,
    },
    /// Play one v2 match and print the score, stats and the key chains.
    Match {
        #[arg(long, default_value = "ARS")]
        home: String,
        #[arg(long, default_value = "CHE")]
        away: String,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 1)]
        fixture: u64,
        /// Comma-separated plan: a formation (4-3-3, 4-2-3-1, 4-4-2, 3-4-3, 3-5-2, 5-3-2),
        /// a style (balanced, high-press, low-block), instructions (overlap-left,
        /// long-throw, near-post, short-release, line=+0.5, press=0.8, direct=1,
        /// counter-press=5, tempo=high, width=-2, shooting=on-sight, crossing=early,
        /// risk=cautious, counter=counter, compact=compact, funnel=wide, tackling=hard,
        /// open-marking=zonal, trap=on, triggers=back-pass+back-to-goal) and roles
        /// (role=LB:FB-O:push, role=ST:ST-T, role=LWB:FB-W:push).
        #[arg(long, default_value = "balanced")]
        home_plan: String,
        #[arg(long, default_value = "balanced")]
        away_plan: String,
        /// Print every chain with a shot, and the options each carrier considered.
        #[arg(long)]
        chains: bool,
        /// Print one chain in full.
        #[arg(long)]
        chain: Option<u32>,
        /// Write the match (events, options, positions) as JSON for the viewer.
        #[arg(long)]
        json: Option<PathBuf>,
        /// A touchline change, applied at the first stoppage after the minute:
        /// `home@60:sub=9:0` (slot 9 off, bench player 0 on) or
        /// `away@70:overlap-left,press=0.8` (a new plan; the formation stays). Repeatable.
        #[arg(long = "change")]
        changes: Vec<String>,
        /// Play a knockout tie: `tie` (one leg, decided on the day), `final` (the same at a
        /// neutral venue), `leg1` (a first leg: 90 minutes) or `leg2:H-A` (a second leg
        /// after a first leg that left this match's home side H and away side A goals).
        #[arg(long)]
        knockout: Option<String>,
    },
    /// Play many v2 matches between all 20 squads and compare aggregates with targets.
    Calibrate {
        #[arg(long, default_value_t = 1000)]
        matches: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
    /// Paired experiment: baseline and intervention at both venues per seed (PLAN §13).
    Experiment {
        #[arg(value_enum)]
        kind: ExperimentKind,
        #[arg(long, default_value = "ARS")]
        subject: String,
        #[arg(long, default_value = "CHE")]
        opponent: String,
        #[arg(long, default_value_t = 500)]
        seeds: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// The opponent's plan (same syntax as `match --home-plan`).
        #[arg(long, default_value = "balanced")]
        opponent_plan: String,
        /// For `plan`: the subject's baseline plan.
        #[arg(long, default_value = "balanced")]
        base: String,
        /// For `plan`: what the test arm adds to the baseline, e.g. `tempo=1` or
        /// `width=-2,crossing=early`.
        #[arg(long)]
        test: Option<String>,
    },
    /// Fit the state-value table by neutral reference rollouts (spec 01 §5.18 Phase B).
    FitValue {
        #[arg(long, default_value_t = 6)]
        iterations: u32,
        #[arg(long, default_value_t = 3000)]
        matches: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Start from the prior instead of the shipped table.
        #[arg(long)]
        from_prior: bool,
        #[arg(long)]
        out: PathBuf,
    },
    /// Time single-core match simulation (spec 01 §11 budget: median < 15 ms).
    Bench {
        #[arg(long, default_value_t = 200)]
        matches: u32,
    },
    /// Set-piece routines and setups head to head across the league's squads (spec 03
    /// §5.5): each corner routine against each marking scheme, the defensive setups, the
    /// free-kick book and long throws. Arms share their random keys seed by seed.
    SetPieces {
        #[arg(value_enum)]
        kind: SetPieceExperiment,
        #[arg(long, default_value_t = 500, value_parser = clap::value_parser!(u32).range(1..))]
        seeds: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum SetPieceExperiment {
    Corners,
    FreeKicks,
    Throws,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum ExperimentKind {
    /// Left-back overlap on vs off for the subject.
    OverlapLeft,
    /// Subject throws long; the opponent adds a near-post guard.
    NearPost,
    /// Against a near-post guard, the subject adds the short release.
    ShortRelease,
    /// Subject throws long vs throws short.
    LongThrow,
    /// Subject plays a high line (+1) vs the default.
    HighLine,
    /// Long throws by the subject's specialist vs the same plan with no specialist.
    WeakThrower,
    /// Both full-backs overlap on Push (FB-O) vs the default FB-O on Mix.
    OverlapFullBacks,
    /// Both full-backs as holding full-backs (FB-H) vs overlapping full-backs.
    HoldFullBacks,
    /// Both centre-backs as ball-playing centre-backs (CB-P) vs cover defenders.
    BallPlayingCentreBacks,
    /// The left central midfielder as a controller (CM-C) vs a box-to-box midfielder.
    Controller,
    /// Both central midfielders push on (CM-B on Push) vs Mix.
    PushMidfield,
    /// Touchline wingers (WA-T) on both flanks vs inside forwards.
    TouchlineWingers,
    /// A target forward (ST-T) vs a finisher.
    TargetForward,
    /// Any test plan (`--test`) against a baseline (`--base`), on the team-instruction
    /// metrics (spec 03 §5.3).
    Plan,
}

impl ExperimentKind {
    /// The role experiments' test plan (spec 03 §5.2), on the default 4-3-3.
    fn roles(self) -> Option<(&'static str, &'static str)> {
        Some(match self {
            Self::OverlapFullBacks => {
                ("role=LB:FB-O:push,role=RB:FB-O:push", "Overlapping full-backs on Push vs Mix")
            }
            Self::HoldFullBacks => {
                ("role=LB:FB-H,role=RB:FB-H", "Holding full-backs (FB-H) vs overlapping")
            }
            Self::BallPlayingCentreBacks => (
                "role=LCB:CB-P,role=RCB:CB-P",
                "Ball-playing centre-backs (CB-P) vs cover defenders",
            ),
            Self::Controller => {
                ("role=LCM:CM-C", "A controller (CM-C) at left centre-mid vs box-to-box")
            }
            Self::PushMidfield => {
                ("role=LCM:CM-B:push,role=RCM:CM-B:push", "Central midfielders on Push vs Mix")
            }
            Self::TouchlineWingers => {
                ("role=LW:WA-T,role=RW:WA-T", "Touchline wingers (WA-T) vs inside forwards")
            }
            Self::TargetForward => ("role=ST:ST-T", "A target forward (ST-T) vs a finisher"),
            _ => return None,
        })
    }
}

pub fn parse_plan(text: &str) -> Result<Plan, String> {
    parse_plan_from(Plan::default(), text)
}

/// `text`'s items on top of `plan`.
fn parse_plan_from(mut plan: Plan, text: &str) -> Result<Plan, String> {
    let mut roles = Vec::new();
    for token in text.split(',').map(str::trim).filter(|t| !t.is_empty()) {
        if let Some(style) = Plan::style(token) {
            let formation = plan.formation;
            plan = style;
            if formation != Formation::default() {
                plan.formation = formation;
            }
            continue;
        }
        if let Some(formation) = Formation::parse(token) {
            plan.formation = formation;
            continue;
        }
        let (key, value) = token.split_once('=').unwrap_or((token, ""));
        let number = || value.parse::<f64>().map_err(|_| format!("bad value in {token}"));
        let count = || value.parse::<u8>().ok().filter(|&n| n <= 2)
            .ok_or_else(|| format!("{key} needs a whole number from 0 to 2"));
        match key {
            "overlap-left" => plan.overlap_left = true,
            "long-throw" => plan.long_throw = true,
            "near-post" => plan.near_post_counter = true,
            "short-release" => plan.short_release = true,
            "corner" => {
                plan.set_plays.corner = CornerRoutine::parse(value)
                    .ok_or_else(|| format!("unknown corner routine {value}"))?;
            }
            "quick-corners" => plan.set_plays.quick_corners = true,
            "marking" => {
                plan.set_plays.marking =
                    Marking::parse(value).ok_or_else(|| format!("unknown marking {value}"))?;
            }
            "left-up" => plan.set_plays.left_up = count()?,
            "post-guards" => plan.set_plays.post_guards = count()?,
            "fk-range" | "fk-wide" => {
                let choice = FreeKickChoice::parse(value)
                    .ok_or_else(|| format!("unknown free-kick choice {value}"))?;
                if key == "fk-range" {
                    plan.set_plays.free_kick_range = choice;
                } else if choice == FreeKickChoice::Shoot {
                    return Err("a wide free kick cannot be shot".to_string());
                } else {
                    plan.set_plays.free_kick_wide = choice;
                }
            }
            "throw-far" => plan.set_plays.throw_far_post = true,
            "line" => plan.line = number()?.clamp(-1.0, 1.0),
            "press" => plan.press = number()?.clamp(0.0, 1.0),
            "direct" => plan.directness = number()?.clamp(-2.0, 2.0) as i8,
            "counter-press" => plan.counter_press_s = number()?.clamp(0.0, 10.0),
            "tempo" | "width" | "shooting" | "crossing" | "risk" | "counter" | "compact"
            | "funnel" | "tackling" | "open-marking" | "trap" => {
                let notch = notch(key, value)?;
                let orders = &mut plan.instructions;
                match key {
                    "tempo" => orders.tempo = notch,
                    "width" => orders.width = notch,
                    "shooting" => orders.shooting = notch,
                    "crossing" => orders.crossing = notch,
                    "risk" => orders.risk = notch,
                    "counter" => orders.counter = notch,
                    "compact" => orders.compact = notch,
                    "funnel" => orders.funnel = notch,
                    "open-marking" => orders.marking = notch,
                    "trap" => orders.trap = notch,
                    _ => orders.tackling = notch,
                }
                *orders = orders.clamped();
            }
            "triggers" => {
                plan.instructions.triggers = Triggers::parse(value)
                    .ok_or_else(|| format!("unknown press triggers {value}"))?;
            }
            // The idea families (rules revision 19): how often the plan's own are used, and
            // how often its answers are in place.
            "throw-share" | "press-share" | "guard-share" | "outlets" => {
                let share = number()?.clamp(0.0, 100.0).round() as u8;
                match key {
                    "throw-share" => plan.ideas.throws = share,
                    "press-share" => plan.ideas.presses = share,
                    "guard-share" => plan.ideas.guard = share,
                    _ => (plan.ideas.outlets, plan.ideas.outlet) = (share > 0, share),
                }
            }
            "role" => roles.push(value),
            _ => return Err(format!("unknown plan item {token}")),
        }
    }
    // Roles name a slot of the plan's formation, so they are read once it is known.
    for spec in roles {
        let (slot, choice) = parse_role(plan.formation, spec)?;
        plan.roles.0[slot] = Some(choice);
    }
    Ok(plan)
}

/// A team instruction's notch (spec 03 §5.3 T2-T6): a number, or the word for it.
fn notch(key: &str, value: &str) -> Result<i8, String> {
    let words: &[(&str, i8)] = match key {
        "tempo" => &[("slow", -1), ("normal", 0), ("high", 1)],
        "width" => &[("very-narrow", -2), ("narrow", -1), ("normal", 0), ("wide", 1),
            ("very-wide", 2)],
        "shooting" => &[("work", -1), ("normal", 0), ("on-sight", 1)],
        "crossing" => &[("by-line", -1), ("normal", 0), ("early", 1)],
        "counter" => &[("keep", -1), ("normal", 0), ("counter", 1)],
        "compact" => &[("stretched", -1), ("normal", 0), ("compact", 1)],
        "funnel" => &[("wide", -1), ("none", 0), ("inside", 1)],
        "tackling" => &[("feet", -1), ("normal", 0), ("hard", 1)],
        "open-marking" => &[("zonal", -1), ("mixed", 0), ("man", 1)],
        "trap" => &[("off", 0), ("on", 1)],
        _ => &[("very-cautious", -2), ("cautious", -1), ("normal", 0), ("adventurous", 1),
            ("very-adventurous", 2)],
    };
    if let Some(&(_, n)) = words.iter().find(|(word, _)| word.eq_ignore_ascii_case(value)) {
        return Ok(n);
    }
    let (lo, hi) = (words[0].1, words[words.len() - 1].1);
    value.parse::<i8>().ok().filter(|n| (lo..=hi).contains(n)).ok_or_else(|| {
        let names: Vec<&str> = words.iter().map(|(word, _)| *word).collect();
        format!("{key} takes {lo}..{hi} or {}", names.join(", "))
    })
}

/// `role=<slot>:<role>[:<duty>]`, e.g. `role=LB:FB-O:push` (spec 03 §5.2's codes).
fn parse_role(formation: Formation, spec: &str) -> Result<(usize, SlotRole), String> {
    let mut parts = spec.split(':');
    let label = parts.next().unwrap_or_default();
    let usage = || format!("role={spec}: expected role=<slot>:<role>[:<duty>]");
    let code = parts.next().ok_or_else(usage)?;
    let slots = formation.slots();
    let slot = slots.iter().position(|def| def.label.eq_ignore_ascii_case(label)).ok_or_else(|| {
        let labels: Vec<&str> = slots.iter().map(|def| def.label).collect();
        format!("no slot {label} in the {} ({})", formation.label(), labels.join(", "))
    })?;
    let role = RoleId::parse(code).ok_or_else(|| format!("unknown role {code}"))?;
    let duty = match parts.next() {
        Some(duty) => Duty::parse(duty).ok_or_else(|| format!("unknown duty {duty}"))?,
        None => role.default_duty(),
    };
    let allowed = RoleId::allowed_in(&slots[slot]);
    if !allowed.contains(&role) {
        let allowed: Vec<&str> = allowed.iter().map(|r| r.code()).collect();
        return Err(format!("{label} plays {}, not {}", allowed.join(" or "), role.code()));
    }
    if !role.duties().contains(&duty) {
        let duties: Vec<&str> = role.duties().iter().map(|d| d.key()).collect();
        return Err(format!("{} plays {}, not {}", role.code(), duties.join(" or "), duty.key()));
    }
    Ok((slot, SlotRole { role, duty }))
}

/// Each slot's role and duty, `*` marking the manager's choices.
pub fn print_roles(plan: &Plan) {
    let slots = plan.formation.slots();
    let parts: Vec<String> = (0..11)
        .map(|slot| {
            let choice = plan.roles.of(plan.formation, slot);
            let own = if plan.roles.0[slot].is_some() { "*" } else { "" };
            format!("{} {} {}{own}", slots[slot].label, choice.role.code(), choice.duty.key())
        })
        .collect();
    println!("Roles: {}", parts.join(" · "));
}

fn team(squads: &Squads, code: &str, plan: Plan) -> Result<TeamInput, String> {
    let id = squads.club(code).ok_or_else(|| format!("unknown club {code}"))?;
    Ok(squads.team(id, plan))
}

/// Parse `--change side@minute:spec`.
fn parse_change(text: &str) -> Result<Command, Box<dyn Error>> {
    let (who, rest) = text.split_once('@').ok_or("expected side@minute:change")?;
    let side = match who {
        "home" => 0,
        "away" => 1,
        _ => return Err(format!("unknown side {who}").into()),
    };
    let (minute, spec) = rest.split_once(':').ok_or("expected side@minute:change")?;
    let minute: f64 = minute.parse()?;
    let change = if let Some(sub) = spec.strip_prefix("sub=") {
        let (off, on) = sub.split_once(':').ok_or("expected sub=<slot>:<bench>")?;
        Change::Sub { off: off.parse()?, on: on.parse()? }
    } else {
        Change::Plan(parse_plan(spec)?)
    };
    Ok(Command { side, after_s: (minute * 60.0).max(0.0), change, immediate: false })
}

/// Who is in each slot as the match goes on: a substitution replaces a slot's player.
struct Rosters(Vec<(u32, [TeamInput; 2])>);

impl Rosters {
    fn new(input: &MatchInput, out: &MatchOutput) -> Self {
        let mut list = vec![(0, input.teams.clone())];
        for e in out.events.iter().filter(|e| e.kind == EventKind::Sub) {
            let mut next = list.last().expect("roster").1.clone();
            let (side, slot) = (usize::from(e.actor) / 11, usize::from(e.actor) % 11);
            if let Some(on) = e.target {
                next[side].players[slot] = input.teams[side].bench[usize::from(on)].clone();
            }
            list.push((e.seq, next));
        }
        Self(list)
    }

    /// The teams in force once event `seq` has happened.
    fn at(&self, seq: u32) -> &[TeamInput; 2] {
        &self.0.iter().rev().find(|(s, _)| *s <= seq).expect("roster").1
    }

    /// The teams just before event `seq`.
    fn before(&self, seq: u32) -> &[TeamInput; 2] {
        &self.0.iter().rev().find(|(s, _)| *s < seq).expect("roster").1
    }
}

fn name(input: &[TeamInput; 2], actor: u8) -> String {
    let side = usize::from(actor) / 11;
    let slot = usize::from(actor) % 11;
    let player = &input[side].players[slot];
    let label = input[side].plan.formation.slots()[slot].label;
    let surname = player.name.split_whitespace().last().unwrap_or(&player.name);
    format!("{surname} ({} {label})", input[side].code)
}

/// The minute as the scoreboard shows it, added time as 45+2′ and 90+3′.
fn parse_knockout(spec: &str) -> Result<v2::Knockout, Box<dyn Error>> {
    let tie = |decide, carry, neutral| v2::Knockout { decide, carry, neutral, level: Default::default() };
    Ok(match spec {
        "tie" => tie(true, [0, 0], false),
        "final" => tie(true, [0, 0], true),
        "leg1" => tie(false, [0, 0], false),
        _ => {
            let score = spec.strip_prefix("leg2:").ok_or("knockout is tie, final, leg1 or leg2:H-A")?;
            let (h, a) = score.split_once('-').ok_or("leg2 needs the first leg as H-A")?;
            tie(true, [h.trim().parse()?, a.trim().parse()?], false)
        }
    })
}

fn minute(out: &MatchOutput, t: f32) -> String {
    let at = f64::from(t);
    let extra = out.knockout.and_then(|k| k.extra_at);
    let (start, end) = match extra {
        Some([_, second]) if at >= second => (second - 6300.0, 120),
        Some([first, _]) if at >= first => (first - 5400.0, 105),
        _ if at < out.second_half_at => (0.0, 45),
        _ => (out.second_half_at - 2700.0, 90),
    };
    let m = ((f64::from(t) - start) / 60.0).floor() as u32 + 1;
    if m > end { format!("{end}+{}′", m - end) } else { format!("{m:>2}′") }
}

fn describe(rosters: &Rosters, e: &v2::Event) -> String {
    let input = rosters.at(e.seq);
    let who = name(input, e.actor);
    let to = e.target.map(|t| name(input, t)).unwrap_or_default();
    let cell = |c: Cell| c.label();
    let mut text = match e.kind {
        EventKind::Sub => {
            let off = name(rosters.before(e.seq), e.actor);
            format!("{who} replaces {off}")
        }
        EventKind::Instruction => {
            let side = usize::from(e.team);
            format!("{} change their plan", input[side].code)
        }
        EventKind::Posture => {
            let side = usize::from(e.team);
            let posture = match e.target {
                Some(0) => "protect the lead",
                Some(2) => "chase the game",
                _ => "settle back to their plan",
            };
            format!("{} {posture}", input[side].code)
        }
        EventKind::Pass => format!("{who} → {to} {}→{} {:?}", cell(e.from), cell(e.to), e.outcome),
        EventKind::Shot => {
            format!("{who} shoots from {} ({:.2} xG) {:?}", cell(e.from), e.xg, e.outcome)
        }
        EventKind::Run => format!("{who} starts an overlap run to {}", cell(e.to)),
        EventKind::MarkLost => format!("{who} loses {to} in {}", cell(e.from)),
        EventKind::ThrowIn if e.flags & v2_flags::LONG != 0 => {
            format!("{who} long throw {:?}", e.outcome)
        }
        EventKind::Contact => format!("{who} wins first contact in {}", cell(e.from)),
        EventKind::LooseBall => format!("{who} wins the loose ball in {}", cell(e.from)),
        _ => format!("{who} {:?} {} {:?}", e.kind, cell(e.from), e.outcome),
    };
    if e.p_ref < 1.0 && matches!(e.kind, EventKind::Pass | EventKind::Carry | EventKind::Dribble)
    {
        text.push_str(&format!(" · p_ref {:.2}", e.p_ref));
    }
    if e.flags & v2_flags::OVERLAP != 0 {
        text.push_str(" · to the overlap");
    }
    if e.flags & v2_flags::THROUGH != 0 {
        text.push_str(" · in behind");
    }
    text
}

mod v2_flags {
    pub const OVERLAP: u16 = 1;
    pub const THROUGH: u16 = 2;
    pub const LONG: u16 = 8;
}

fn print_chain(rosters: &Rosters, out: &MatchOutput, id: u32, options: bool) {
    let input = rosters.at(0);
    let Some(chain) = out.chain(id) else {
        println!("No chain {id}.");
        return;
    };
    println!("Chain {id} · {} · from {}", input[usize::from(chain.team)].code, minute(out, chain.start));
    for e in &chain.events {
        println!("  {} {}", minute(out, e.t), describe(rosters, e));
        if options
            && let Some((_, list)) = out.options.iter().find(|(seq, _)| *seq == e.seq)
        {
            for o in list {
                let target = o.target.map(|t| name(rosters.at(e.seq), t)).unwrap_or_default();
                println!(
                    "      {} {:?} {target} {} p_ref {:.2} U {:+.4} P {:.2}",
                    if o.chosen { "▸" } else { " " },
                    o.kind,
                    o.to.label(),
                    o.p_ref,
                    o.utility,
                    o.prob
                );
            }
        }
    }
}

fn print_stats(input: &[TeamInput; 2], out: &MatchOutput) {
    let [h, a] = &out.stats;
    let rows: Vec<(&str, String, String)> = vec![
        ("Shots", h.shots.to_string(), a.shots.to_string()),
        ("On target", h.on_target.to_string(), a.on_target.to_string()),
        ("xG", format!("{:.2}", h.xg), format!("{:.2}", a.xg)),
        (
            "Possession",
            format!("{:.0}%", 100.0 * h.possession_s / (h.possession_s + a.possession_s)),
            format!("{:.0}%", 100.0 * a.possession_s / (h.possession_s + a.possession_s)),
        ),
        ("Passes", h.passes.to_string(), a.passes.to_string()),
        (
            "Completion",
            format!("{:.0}%", 100.0 * f64::from(h.completed) / f64::from(h.passes.max(1))),
            format!("{:.0}%", 100.0 * f64::from(a.completed) / f64::from(a.passes.max(1))),
        ),
        ("Box entries", h.box_entries.to_string(), a.box_entries.to_string()),
        ("Crosses", h.crosses.to_string(), a.crosses.to_string()),
        ("Corners", h.corners.to_string(), a.corners.to_string()),
        ("Fouls", h.fouls.to_string(), a.fouls.to_string()),
        ("Yellows", h.yellows.to_string(), a.yellows.to_string()),
        ("Offsides", h.offsides.to_string(), a.offsides.to_string()),
        ("Long throws", h.long_throws.to_string(), a.long_throws.to_string()),
    ];
    println!("{:<12} {:>6} {:>6}", "", input[0].code, input[1].code);
    for (label, x, y) in rows {
        println!("{label:<12} {x:>6} {y:>6}");
    }
}

pub fn run(command: V2Command) -> Result<(), Box<dyn Error>> {
    let values = ValueTable::shipped();
    match command {
        V2Command::Match {
            home,
            away,
            seed,
            fixture,
            home_plan,
            away_plan,
            chains,
            chain,
            json,
            changes,
            knockout,
        } => {
            let squads = Squads::premier_league(seed)?;
            let h = team(&squads, &home, parse_plan(&home_plan)?)?;
            let a = team(&squads, &away, parse_plan(&away_plan)?)?;
            let mut input = squads.input(h, a, fixture, seed);
            input.record_options = chains || chain.is_some() || json.is_some();
            input.record_positions = json.is_some();
            input.commands = changes.iter().map(|c| parse_change(c)).collect::<Result<_, _>>()?;
            input.knockout = knockout.as_deref().map(parse_knockout).transpose()?;
            let out = v2::simulate(&input, &values);
            let rosters = Rosters::new(&input, &out);
            println!(
                "{} {}–{} {}  (v2 engine, value table {})",
                input.teams[0].code, out.score[0], out.score[1], input.teams[1].code, out.value_table
            );
            println!("{} · {}", input.teams[0].plan.summary(), input.teams[1].plan.summary());
            println!("Added time {}′ and {}′", out.added_min[0], out.added_min[1]);
            if let Some(k) = out.knockout {
                let codes = [&input.teams[0].code, &input.teams[1].code];
                println!("After 90 minutes {}–{}", k.score_90[0], k.score_90[1]);
                if k.extra_at.is_some() {
                    println!(
                        "Extra time {}–{} (added {}′ and {}′)",
                        out.score[0], out.score[1], k.extra_added[0], k.extra_added[1]
                    );
                }
                if let Some(p) = k.shootout {
                    println!("Penalties {}–{}", p[0], p[1]);
                }
                match k.winner {
                    Some(w) => println!("{} go through", codes[usize::from(w)]),
                    None => println!("First leg: the tie goes on"),
                }
            }
            println!();
            print_stats(&input.teams, &out);
            println!();
            println!("Goals");
            for e in out.events.iter().filter(|e| e.kind == EventKind::Goal) {
                let scorer = name(rosters.at(e.seq), e.actor);
                println!("  {} {scorer} (chain {})", minute(&out, e.t), e.chain);
            }
            let kicks: Vec<_> = out.events.iter().filter(|e| e.kind == EventKind::Shootout).collect();
            if !kicks.is_empty() {
                println!("Shootout");
                for e in kicks {
                    let taker = name(rosters.at(e.seq), e.actor);
                    let result = match e.outcome {
                        Outcome::Goal => "scored",
                        Outcome::Saved => "saved",
                        _ => "missed",
                    };
                    println!("  {} {taker} {result}", input.teams[usize::from(e.team)].code);
                }
            }
            let changes: Vec<_> = out
                .events
                .iter()
                .filter(|e| {
                    matches!(e.kind, EventKind::Sub | EventKind::Instruction | EventKind::Posture)
                })
                .collect();
            if !changes.is_empty() {
                println!("Changes");
                for e in changes {
                    println!("  {} {}", minute(&out, e.t), describe(&rosters, e));
                }
            }
            if chains {
                let ids: Vec<u32> = out
                    .events
                    .iter()
                    .filter(|e| e.kind == EventKind::Shot)
                    .map(|e| e.chain)
                    .collect();
                for id in ids {
                    println!();
                    print_chain(&rosters, &out, id, true);
                }
            }
            if let Some(id) = chain {
                println!();
                print_chain(&rosters, &out, id, true);
            }
            if let Some(path) = json {
                let xi = |t: &TeamInput| -> Vec<serde_json::Value> {
                    let slots = t.plan.formation.slots();
                    let named = t.players.iter().zip(slots.iter());
                    named.map(|(p, s)| serde_json::json!({"name": p.name, "slot": s.label})).collect()
                };
                // Sub events name a slot (`actor`) and a bench index (`target`).
                let bench = |t: &TeamInput| -> Vec<serde_json::Value> {
                    t.bench.iter().map(|p| serde_json::json!({"name": p.name})).collect()
                };
                let doc = serde_json::json!({
                    "home": input.teams[0].code,
                    "away": input.teams[1].code,
                    "players": input.teams.iter().map(xi).collect::<Vec<_>>(),
                    "bench": input.teams.iter().map(bench).collect::<Vec<_>>(),
                    "commands": input.commands,
                    "output": out,
                });
                std::fs::write(&path, serde_json::to_vec(&doc)?)?;
                println!("\nWrote {}", path.display());
            }
            println!("\nHash {}", out.hash);
        }
        V2Command::Calibrate { matches, seed } => {
            let squads = Squads::premier_league(seed)?;
            let teams: Vec<TeamInput> = squads
                .codes()
                .iter()
                .map(|code| team(&squads, code, Plan::default()))
                .collect::<Result<_, _>>()?;
            let start = Instant::now();
            let (agg, _) = experiment::run_many(&teams, matches, seed, &values);
            println!(
                "{} v2 matches in {:.1} s (value table {})",
                agg.matches,
                start.elapsed().as_secs_f64(),
                values.id
            );
            for (label, value, target) in agg.rows() {
                println!("{label:<32} {value:>8.3}   target {target}");
            }
        }
        V2Command::Experiment {
            kind,
            subject,
            opponent,
            seeds,
            seed,
            opponent_plan,
            base,
            test,
        } => {
            let squads = Squads::premier_league(seed)?;
            let opp_plan = parse_plan(&opponent_plan)?;
            let me = team(&squads, &subject, Plan::default())?;
            let them = team(&squads, &opponent, opp_plan)?;
            let base_plan = Plan::default();
            let plan_title;
            let (base, test, metrics, title) = match kind {
                ExperimentKind::Plan => {
                    let test = test.ok_or("the plan experiment needs --test <plan items>")?;
                    plan_title = format!("{test} vs {base}");
                    (
                        Arm { subject: parse_plan(&base)?, opponent: opp_plan },
                        Arm { subject: parse_plan(&format!("{base},{test}"))?, opponent: opp_plan },
                        experiment::INSTRUCTION_METRICS,
                        plan_title.as_str(),
                    )
                }
                ExperimentKind::OverlapFullBacks
                | ExperimentKind::HoldFullBacks
                | ExperimentKind::BallPlayingCentreBacks
                | ExperimentKind::Controller
                | ExperimentKind::PushMidfield
                | ExperimentKind::TouchlineWingers
                | ExperimentKind::TargetForward => {
                    let (spec, title) = kind.roles().expect("a role experiment");
                    (
                        Arm { subject: base_plan, opponent: opp_plan },
                        Arm { subject: parse_plan(spec)?, opponent: opp_plan },
                        experiment::ROLE_METRICS,
                        title,
                    )
                }
                ExperimentKind::OverlapLeft => (
                    Arm { subject: base_plan, opponent: opp_plan },
                    Arm { subject: Plan { overlap_left: true, ..base_plan }, opponent: opp_plan },
                    experiment::OVERLAP_METRICS,
                    "Overlap left (left-back overlaps) vs baseline",
                ),
                ExperimentKind::NearPost => {
                    let lt = Plan { long_throw: true, ..base_plan };
                    (
                        Arm { subject: lt, opponent: opp_plan },
                        Arm { subject: lt, opponent: Plan { near_post_counter: true, ..opp_plan } },
                        experiment::LONG_THROW_METRICS,
                        "Long throws: opponent adds a near-post guard",
                    )
                }
                ExperimentKind::ShortRelease => {
                    let lt = Plan { long_throw: true, ..base_plan };
                    let guard = Plan { near_post_counter: true, ..opp_plan };
                    (
                        Arm { subject: lt, opponent: guard },
                        Arm { subject: Plan { short_release: true, ..lt }, opponent: guard },
                        experiment::LONG_THROW_METRICS,
                        "Against a near-post guard: short release vs straight long throws",
                    )
                }
                ExperimentKind::LongThrow => (
                    Arm { subject: base_plan, opponent: opp_plan },
                    Arm { subject: Plan { long_throw: true, ..base_plan }, opponent: opp_plan },
                    experiment::LONG_THROW_METRICS,
                    "Long throws vs short throws",
                ),
                ExperimentKind::WeakThrower => {
                    let lt = Plan { long_throw: true, ..base_plan };
                    (
                        Arm { subject: lt, opponent: opp_plan },
                        Arm { subject: lt, opponent: opp_plan },
                        experiment::LONG_THROW_METRICS,
                        "Long throws: the subject's specialist vs no specialist (weak imitator)",
                    )
                }
                ExperimentKind::HighLine => (
                    Arm { subject: base_plan, opponent: opp_plan },
                    Arm { subject: Plan { line: 1.0, ..base_plan }, opponent: opp_plan },
                    &[
                        Metric::XgFor,
                        Metric::XgAgainst,
                        Metric::GoalsFor,
                        Metric::GoalsAgainst,
                        Metric::CounterShotsAgainst,
                    ][..],
                    "High line (+1 band) vs default",
                ),
            };
            let start = Instant::now();
            // The weak imitator: the same XI with nobody who throws further than average.
            let mut weak = me.clone();
            if matches!(kind, ExperimentKind::WeakThrower) {
                for p in &mut weak.players {
                    p.skills.long_throw = p.skills.long_throw.min(-0.2);
                }
            }
            let report = experiment::paired_squads(
                [&me, &weak],
                &them,
                base,
                test,
                seeds,
                seed,
                &values,
                metrics,
            );
            println!(
                "{title}\n{} v {} ({}) · {} seeds × 2 arms × 2 venues = {} matches in {:.1} s",
                me.code,
                them.code,
                opp_plan.summary(),
                report.seeds,
                report.matches,
                start.elapsed().as_secs_f64()
            );
            println!(
                "Relevant possessions per match (left side, opponent half): {:.1} → {:.1}\n",
                report.relevant_base, report.relevant_test
            );
            println!(
                "{:<32} {:>9} {:>9} {:>10}  {:<22}",
                "metric", "baseline", "change", "effect", "95% interval"
            );
            for e in &report.effects {
                let unit = e.unit.label();
                println!(
                    "{:<32} {:>9.3} {:>9.3} {:>+10.4}  [{:+.4}, {:+.4}] {unit}",
                    e.metric.label(),
                    e.base,
                    e.test,
                    e.diff,
                    e.low,
                    e.high
                );
            }
        }
        V2Command::FitValue { iterations, matches, seed, from_prior, out } => {
            let start = if from_prior { ValueTable::prior() } else { values.clone() };
            println!("Fitting V from {} ({} matches per iteration)", start.id, matches);
            let table = experiment::fit_value(&start, iterations, matches, seed, |k, delta, agg| {
                let n = f64::from(agg.matches);
                println!(
                    "  iteration {k}: max |ΔV| {delta:.4} · {:.2} goals, {:.1} shots, {:.0} passes",
                    agg.goals / n,
                    agg.shots / n,
                    agg.passes / n
                );
            });
            std::fs::write(&out, serde_json::to_vec(&table)?)?;
            println!("Wrote {} ({})", out.display(), table.id);
        }
        V2Command::Preview { plan, json: false } => print_preview(&parse_plan(&plan)?),
        V2Command::Preview { plan, json: true } => {
            println!("{}", serde_json::to_string(&v2::preview::preview(&parse_plan(&plan)?))?);
        }
        V2Command::SetPieces { kind, seeds, seed } => {
            let squads = Squads::premier_league(seed)?;
            let teams: Vec<TeamInput> = squads
                .codes()
                .iter()
                .map(|code| team(&squads, code, Plan::default()))
                .collect::<Result<_, _>>()?;
            let start = Instant::now();
            set_piece_experiment(kind, &teams, seeds, seed, &values);
            println!("({:.0} s)", start.elapsed().as_secs_f64());
        }
        V2Command::Matrix { rounds, seed, plans, .. } if !plans.is_empty() => {
            let field = v2::matrix::entrants();
            let read = |spec: &String| -> Result<Plan, String> {
                let Some(rest) = spec.strip_prefix("school=") else { return parse_plan(spec) };
                let (name, items) = rest.split_once(',').unwrap_or((rest, ""));
                let school = field.iter().find(|e| e.name == name)
                    .ok_or_else(|| format!("no tactic {name} in the matrix"))?;
                parse_plan_from(school.plan, items)
            };
            let read = plans.iter().map(read).collect::<Result<Vec<_>, _>>()?;
            let rows = v2::matrix::against(&read, &field, rounds, seed)?;
            println!("Expected-goal difference a match against the field, and what it gains on the first");
            for (spec, [own, gain]) in plans.iter().zip(rows) {
                println!(
                    "{:>+7.3} ±{:.3}  {:>+7.3} ±{:.3}  {spec}",
                    own.0, 1.96 * own.1, gain.0, 1.96 * gain.1,
                );
            }
        }
        V2Command::Matrix { rounds, seed, fit: Some(pairs), .. } => print_fit(pairs, rounds, seed)?,
        V2Command::Matrix { rounds, seed, json, .. } => {
            let start = Instant::now();
            let matrix = v2::matrix::play(&v2::matrix::entrants(), rounds, seed)?;
            print_matrix(&matrix);
            println!("{} matches in {:.0} s", matrix.matches, start.elapsed().as_secs_f64());
            if let Some(path) = json {
                std::fs::write(&path, serde_json::to_vec(&matrix)?)?;
            }
        }
        V2Command::Bench { matches } => {
            let squads = Squads::premier_league(1)?;
            let codes = squads.codes();
            let mut times = Vec::new();
            for m in 0..matches {
                let h = team(&squads, &codes[m as usize % 20], Plan::default())?;
                let a = team(&squads, &codes[(m as usize + 7) % 20], Plan::default())?;
                let input = squads.input(h, a, u64::from(m) + 1, 1);
                let start = Instant::now();
                let out = v2::simulate(&input, &values);
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                std::hint::black_box(out.score);
            }
            times.sort_by(f64::total_cmp);
            println!(
                "{matches} matches: median {:.2} ms, p95 {:.2} ms",
                times[times.len() / 2],
                times[times.len() * 95 / 100]
            );
        }
    }
    let _ = Outcome::None;
    Ok(())
}

/// The matchup surrogate's terms that stand out of their noise, and how well it tells the
/// matrix's own matchups, which it has not seen.
fn print_fit(pairs: usize, rounds: u32, seed: u64) -> Result<(), Box<dyn Error>> {
    use v2::matchup::{self, NAMES, SETTINGS};
    let fit = matchup::fit(pairs, seed)?;
    println!("Expected goals a match, {} pairs of plans\n\nTo anybody, from the middle to the end:", fit.pairs);
    for (i, name) in NAMES.iter().enumerate() {
        let ((own, e), (square, f)) = (fit.own[i], fit.square[i]);
        println!("  {name:<20} {own:+.3} ±{:.3}   squared {square:+.3} ±{:.3}", 1.96 * e, 1.96 * f);
    }
    println!("\nOurs at its top against theirs at its top (and the other way round, less):");
    let mut terms: Vec<_> = (0..SETTINGS)
        .flat_map(|i| (i + 1..SETTINGS).map(move |j| (i, j)))
        .map(|(i, j)| (i, j, fit.against[i][j]))
        .collect();
    terms.sort_by(|a, b| b.2.0.abs().total_cmp(&a.2.0.abs()));
    for (i, j, (k, e)) in terms {
        println!("  {:<20} v {:<20} {k:+.3} ±{:.3}", NAMES[i], NAMES[j], 1.96 * e);
    }
    println!("\nEach shape against each (±{:.3}):", 1.96 * fit.shapes[0][1].1);
    for (shape, row) in matchup::SHAPES.iter().zip(&fit.shapes) {
        let row: Vec<String> = row.iter().map(|(gain, _)| format!("{gain:+.3}")).collect();
        println!("  {:<8} {}", shape.label(), row.join("  "));
    }
    let field = v2::matrix::entrants();
    let matrix = v2::matrix::play(&field, rounds, seed + 1)?;
    let rest = matrix.split().rest;
    let (mut xy, mut xx, mut yy, mut noise) = (0.0, 0.0, 0.0, 0.0);
    for a in 0..field.len() {
        for b in a + 1..field.len() {
            let (x, y) = (fit.matchup(&field[a].plan, &field[b].plan), rest[a][b]);
            (xy, xx, yy) = (xy + x * y, xx + x * x, yy + y * y);
            noise += matrix.error[a][b].powi(2);
        }
    }
    println!(
        "\nThe schools' matchups: slope {:.2}, correlation {:.2}, {:.0}% of what is not noise",
        xy / xx, xy / (xx * yy).sqrt(), 100.0 * xy * xy / xx / (yy - noise),
    );
    Ok(())
}

/// Each tactic's worth against the rest, then its best and worst matchups beyond that.
fn print_matrix(matrix: &v2::matrix::Matrix) {
    let split = matrix.split();
    let n = matrix.names.len();
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| split.worth[b].total_cmp(&split.worth[a]));
    println!("Expected-goal difference a match, the same players on both sides\n");
    println!("{:<20} {:>7} {:>6}  best and worst matchup beyond its worth", "tactic", "worth", "beats");
    for &a in &order {
        let mut others: Vec<usize> = (0..n).filter(|&b| b != a).collect();
        others.sort_by(|&x, &y| split.rest[a][y].total_cmp(&split.rest[a][x]));
        let show = |b: usize| {
            format!("{} {:+.2} (±{:.2})", matrix.names[b], split.rest[a][b], 1.96 * matrix.error[a][b])
        };
        println!(
            "{:<20} {:>+7.3} {:>5.0}%  {}; {}{}", matrix.names[a], split.worth[a], 100.0 * split.beats[a],
            show(others[0]), show(others[n - 2]), if split.suspects.contains(&a) { "  SUSPECT" } else { "" },
        );
    }
    println!(
        "\nMatchups: χ² {:.0} on {:.0} degrees of freedom; they move a match by {:.3} (one spread) \
         behind the noise.",
        split.chi, split.freedom, split.matchup,
    );
}

fn with_plays(f: impl FnOnce(&mut SetPlays)) -> Plan {
    let mut plan = Plan::default();
    f(&mut plan.set_plays);
    plan
}

/// Run one set-piece experiment and print its tables: per set piece what each arm makes
/// and gives away, and per match its paired difference from the arm it is set against.
fn set_piece_experiment(
    kind: SetPieceExperiment,
    teams: &[TeamInput],
    seeds: u32,
    seed: u64,
    values: &ValueTable,
) {
    let base = Plan::default();
    match kind {
        SetPieceExperiment::Corners => {
            let defences = [Marking::Zonal, Marking::Man, Marking::Hybrid];
            let mut arms = Vec::new();
            let mut labels = Vec::new();
            let mut against = Vec::new();
            for marking in defences {
                for routine in CornerRoutine::ALL {
                    let mine = with_plays(|p| p.corner = routine);
                    let theirs = with_plays(|p| p.marking = marking);
                    against.push(arms.len() - arms.len() % CornerRoutine::ALL.len());
                    arms.push((mine, theirs));
                    labels.push(format!("{} v {}", routine.key(), marking.key()));
                }
            }
            let setups: [(&str, Plan); 6] = [
                ("mixed v 0 left up", with_plays(|p| p.left_up = 0)),
                ("mixed v 2 left up", with_plays(|p| p.left_up = 2)),
                ("mixed v 1 on a post", with_plays(|p| p.post_guards = 1)),
                ("mixed v 2 on the posts", with_plays(|p| p.post_guards = 2)),
                ("near-post v man, 2 up", with_plays(|p| {
                    p.marking = Marking::Man;
                    p.left_up = 2;
                })),
                ("quick corners v zonal", base),
            ];
            for (n, (label, theirs)) in setups.into_iter().enumerate() {
                let mine = match n {
                    4 => with_plays(|p| p.corner = CornerRoutine::NearPost),
                    5 => with_plays(|p| p.quick_corners = true),
                    _ => base,
                };
                against.push(if n == 4 { CornerRoutine::ALL.len() + 1 } else { 0 });
                arms.push((mine, theirs));
                labels.push(label.to_string());
            }
            let runs =
                experiment::set_piece_arms(teams, &arms, SetPieceKind::Corner, seeds, seed, values);
            println!("Corners: {seeds} pairings x 2 venues per arm. Δ against each block's base.");
            print_set_pieces(&labels, &runs, &against);
        }
        SetPieceExperiment::FreeKicks => {
            let ranged: Vec<(String, Plan)> = FreeKickChoice::ALL
                .into_iter()
                .map(|c| (format!("in range: {}", c.key()), with_plays(|p| p.free_kick_range = c)))
                .collect();
            let wide: Vec<(String, Plan)> = [FreeKickChoice::Auto, FreeKickChoice::Short]
                .into_iter()
                .map(|c| (format!("wide: {}", c.key()), with_plays(|p| p.free_kick_wide = c)))
                .collect();
            let zones = [(SetPieceKind::FreeKickRange, ranged), (SetPieceKind::FreeKickWide, wide)];
            for (kind, list) in zones {
                let arms: Vec<(Plan, Plan)> = list.iter().map(|(_, p)| (*p, base)).collect();
                let labels: Vec<String> = list.into_iter().map(|(l, _)| l).collect();
                let runs = experiment::set_piece_arms(teams, &arms, kind, seeds, seed, values);
                print_set_pieces(&labels, &runs, &vec![0; labels.len()]);
            }
        }
        SetPieceExperiment::Throws => {
            let near = Plan { long_throw: true, ..base };
            let far = Plan { long_throw: true, ..with_plays(|p| p.throw_far_post = true) };
            let release = Plan { short_release: true, ..near };
            let guard = Plan { near_post_counter: true, ..base };
            let arms = [(near, base), (far, base), (near, guard), (far, guard), (release, guard)];
            let labels = ["near post v none", "far post v none", "near post v guard",
                "far post v guard", "short release v guard"].map(str::to_string);
            let kind = SetPieceKind::LongThrow;
            let runs = experiment::set_piece_arms(teams, &arms, kind, seeds, seed, values);
            print_set_pieces(&labels, &runs, &[0, 0, 0, 2, 2]);
        }
    }
}

fn print_set_pieces(labels: &[String], runs: &[Vec<SetPieceTally>], against: &[usize]) {
    println!(
        "{:<26} {:>6} {:>6} {:>6} {:>6} {:>6} {:>6} {:>7} {:>7} {:>7}  {:>21} {:>21} {:>21}",
        "arm", "/match", "claim", "won", "lost", "fouls", "shots", "xG", "goals", "ctr xG",
        "Δ xG/match", "Δ ctr xG/match", "Δ goal diff/match"
    );
    for (k, (label, run)) in labels.iter().zip(runs).enumerate() {
        let mut total = SetPieceTally::default();
        for t in run {
            total.add(t);
        }
        let per = |x: f64| x / total.taken.max(1.0);
        let base = &runs[against[k]];
        let diff = |f: &dyn Fn(&SetPieceTally) -> f64| {
            let d: Vec<f64> =
                run.iter().zip(base).map(|(a, b)| (f(a) - f(b)) / a.matches.max(1.0)).collect();
            let n = d.len() as f64;
            let m = d.iter().sum::<f64>() / n;
            let var = d.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
            let h = 1.96 * (var / n).sqrt();
            if against[k] == k {
                "—".to_string()
            } else {
                format!("{m:+.3} [{:+.3},{:+.3}]", m - h, m + h)
            }
        };
        println!(
            concat!("{:<26} {:>6.2} {:>6.3} {:>6.3} {:>6.3} {:>6.3} {:>6.3} ",
                "{:>7.4} {:>7.4} {:>7.4}  {:>21} {:>21} {:>21}"),
            label,
            total.taken / total.matches.max(1.0),
            per(total.claims),
            per(total.won),
            per(total.lost),
            per(total.fouls),
            per(total.shots),
            per(total.xg),
            per(total.goals),
            per(total.counter_xg),
            diff(&|t| t.xg),
            diff(&|t| t.counter_xg),
            diff(&|t| t.goals_for - t.goals_against),
        );
    }
}

/// The minute a feed shows, as the scoreboard does.
fn feed_minute(feed: &v2::feed::MatchFeed, t: f32) -> String {
    let first = t < feed.second_half_at;
    let (start, end) = if first { (0.0, 45) } else { (feed.second_half_at - 2700.0, 90) };
    let m = ((t - start) / 60.0).floor() as u32 + 1;
    if m > end { format!("{end}+{}′", m - end) } else { format!("{m:>2}′") }
}

/// A summary of a career match's viewer feed (spec 11): what it covers, its key moments
/// with the record's names, and how fast the dots move between frames.
pub fn print_feed(feed: &v2::feed::MatchFeed) {
    let [home, away] = &feed.teams;
    let covers = if feed.finished {
        let added = feed.added_min.map(|m| m.unwrap_or(0));
        format!("full time (added {}′ and {}′)", added[0], added[1])
    } else if feed.until == 2700 {
        "to halftime".into()
    } else {
        format!("to {}′, paused", feed.until / 60)
    };
    println!(
        "{} {}–{} {} · {covers} · {} frames, {} events",
        home.name, feed.score[0], feed.score[1], away.name,
        feed.frames.len(), feed.events.len()
    );
    for team in &feed.teams {
        let names: Vec<String> = team
            .starting
            .iter()
            .map(|p| format!("{} {}", p.slot, p.name.split_whitespace().last().unwrap_or("")))
            .collect();
        println!("  {} {}: {}", team.code, team.formation, names.join(", "));
    }
    let name = |id: Option<sim_core::PersonId>| {
        id.and_then(|id| {
            feed.teams.iter().flat_map(|t| t.starting.iter().chain(&t.bench)).find(|p| p.person == id)
        })
        .map_or_else(String::new, |p| p.name.clone())
    };
    for e in &feed.events {
        let code = &feed.teams[usize::from(e.team)].code;
        let text = match e.kind {
            EventKind::Goal => format!("Goal {code}: {}", name(e.person)),
            EventKind::Sub => format!("Sub {code}: {} for {}", name(e.other), name(e.person)),
            EventKind::Yellow => format!("Yellow {code}: {}", name(e.person)),
            EventKind::Red => format!("Red {code}: {}", name(e.person)),
            EventKind::Instruction => format!("{code} change their plan"),
            EventKind::Posture => format!("{code} change posture"),
            _ => continue,
        };
        println!("  {} {text}", feed_minute(feed, e.t));
    }
    let mut speeds = Vec::new();
    for pair in feed.frames.windows(2) {
        let dt = pair[1].t - pair[0].t;
        if dt <= 0.0 || (pair[0].t < feed.second_half_at) != (pair[1].t < feed.second_half_at) {
            continue;
        }
        for k in 0..22 {
            let (a, b) = (&pair[0].players[2 * k..2 * k + 2], &pair[1].players[2 * k..2 * k + 2]);
            if a[0] >= 0 && b[0] >= 0 {
                let d = f32::from(a[0] - b[0]).hypot(f32::from(a[1] - b[1])) / 10.0;
                speeds.push(d / dt);
            }
        }
    }
    speeds.sort_by(f32::total_cmp);
    if !speeds.is_empty() {
        let q = |p: f32| speeds[((speeds.len() - 1) as f32 * p) as usize];
        println!(
            "Dot speed between frames: median {:.1} m/s, p99 {:.1} m/s, max {:.1} m/s",
            q(0.5), q(0.99), q(1.0)
        );
    }
}

/// The board's preview of a plan (spec 03 §5.4).
pub fn print_preview(plan: &Plan) {
    print_roles(plan);
    let preview = v2::preview::preview(plan);
    let share = |x: f32| format!("{:>2}/10", (x * 10.0).round() as u32);
    println!(
        "{} · rest defence {:.1} behind the ball · back line {:.0} m, {:.0} m of space behind it · \
         presses beyond {:.0} m",
        preview.formation,
        preview.rest_defence,
        preview.back_line_m,
        preview.behind_line_m,
        preview.press_from_m
    );
    let lanes: Vec<String> = preview.exposed.iter().map(|&x| share(x)).collect();
    println!("Own-half channels open after a turnover in their half (left to right): {}", lanes.join("  "));
    if !preview.caught.is_empty() {
        let caught: Vec<String> =
            preview.caught.iter().map(|(label, x)| format!("{label} {}", share(*x))).collect();
        println!("Caught upfield: {}", caught.join(", "));
    }
    for trade in &preview.trades {
        println!("{}", trade.instruction);
        println!("  + {}", trade.benefit);
        println!("  − {}", trade.bill);
    }
}

/// The opposition brief (spec 03 §5.8 v1).
pub fn print_brief(brief: &v2::brief::Brief) {
    println!(
        "{} · {:?} confidence · {} of their matches seen",
        brief.name,
        brief.confidence,
        brief.seen.len()
    );
    let shapes: Vec<String> =
        brief.shapes.iter().map(|(label, p)| format!("{label} {:.0}%", p * 100.0)).collect();
    if let Some(appointed) = brief.new_manager {
        println!(
            "New manager since {}: the earlier matches seen show his predecessor's side.",
            crate::day(appointed)
        );
    }
    println!("Likely shape: {}", shapes.join(", "));
    if !brief.approach.is_empty() {
        let approach: Vec<String> =
            brief.approach.iter().map(|(name, p)| format!("{name} {:.0}%", p * 100.0)).collect();
        println!("Approach: {}", approach.join(", "));
    }
    let xi: Vec<String> = brief
        .likely_xi
        .iter()
        .map(|s| {
            let surname = s.name.split_whitespace().last().unwrap_or(&s.name);
            let slot = s.slot.map_or(String::new(), |pos| format!("{} ", pos.code()));
            format!("{slot}{surname} {:.0}%", s.p_start * 100.0)
        })
        .collect();
    println!("Likely XI: {}", xi.join(", "));
    if !brief.out.is_empty() {
        println!("Known to be out: {} players", brief.out.len());
    }
    for r in &brief.readings {
        println!(
            "  {:<32} seen {:.2} xG/match, believed {:.2} (league {:.2}), {:.0}% above",
            r.route.label(),
            r.seen,
            r.estimate,
            r.league,
            r.probability * 100.0
        );
    }
    match &brief.weakness {
        Some(w) => {
            println!("Weakness: {}", w.text);
            for e in &w.evidence {
                println!("  Evidence: fixture {} chain {} at {}′ ({:.2} xG)", e.fixture.0, e.chain, e.minute, e.xg);
            }
            for s in w.suggestions {
                println!("  Try: {s}");
            }
        }
        None => println!("Weakness: nothing reliable yet."),
    }
    for change in &brief.changes {
        println!("  Against how they usually play: {} ({:+.2} xG a match)", change.label, change.gain);
    }
}
