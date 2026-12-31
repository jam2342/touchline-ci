//! v2 integration tests: determinism (T-DET), invariants (T-INV), a calibration smoke
//! test and the two M2 paired experiments (T-OVERLAP, PLAN §13; T-LONGTHROW).
//!
//! The overlap test uses fewer seeds than the CLI (500); its effects are many standard
//! errors from zero. sim-core is optimised in test builds (workspace Cargo.toml).

use std::collections::BTreeMap;

use super::experiment::{self, Arm, Metric, PairedReport};
use super::{
    Change, Command, EventKind, MatchInput, Outcome, Plan, Squads, TeamInput, ValueTable,
    simulate,
};

fn squads() -> Squads {
    Squads::premier_league(1).expect("pack")
}

fn team(squads: &Squads, code: &str, plan: Plan) -> TeamInput {
    squads.team(squads.club(code).expect("club"), plan)
}

fn input(home: TeamInput, away: TeamInput, fixture: u64) -> MatchInput {
    MatchInput {
        fixture,
        seed: 1,
        teams: [home, away],
        record_positions: false,
        record_options: false,
        commands: Vec::new(),
        adapt: [true; 2],
        division: 1,
        real: 0.0,
        knockout: None,
    }
}

fn effect(report: &PairedReport, metric: Metric) -> (f64, f64, f64) {
    let e = report.effects.iter().find(|e| e.metric == metric).expect("metric reported");
    (e.diff, e.low, e.high)
}

#[test]
fn t_det_same_input_same_match() {
    let squads = squads();
    let values = ValueTable::shipped();
    let pair = |code: &str| team(&squads, code, Plan::default());
    let make = || input(pair("ARS"), pair("CHE"), 7);
    let a = simulate(&make(), &values);
    let b = simulate(&make(), &values);
    assert_eq!(a.hash, b.hash);
    assert_eq!(a.events.len(), b.events.len());
    // Watching (positions and options recorded) does not change the match.
    let mut watched = make();
    watched.record_positions = true;
    watched.record_options = true;
    let w = simulate(&watched, &values);
    assert_eq!(a.hash, w.hash);
    assert!(!w.frames.is_empty() && !w.options.is_empty());
    // A different fixture is a different match.
    let other = simulate(
        &input(team(&squads, "ARS", Plan::default()), team(&squads, "CHE", Plan::default()), 8),
        &values,
    );
    assert_ne!(a.hash, other.hash);
}

#[test]
fn t_det_parallel_runs_agree() {
    let squads = squads();
    let values = ValueTable::shipped();
    let teams: Vec<TeamInput> =
        squads.codes().iter().map(|code| team(&squads, code, Plan::default())).collect();
    let (a, _) = experiment::run_many(&teams, 40, 5, &values);
    let (b, _) = experiment::run_many(&teams, 40, 5, &values);
    assert_eq!(a.goals, b.goals);
    assert_eq!(a.shots, b.shots);
    assert_eq!(a.passes, b.passes);
}

#[test]
fn t_inv_match_invariants() {
    let squads = squads();
    let values = ValueTable::shipped();
    let codes = squads.codes();
    for m in 0..40_u64 {
        let home = &codes[m as usize % codes.len()];
        let away = &codes[(m as usize + 1 + m as usize / codes.len()) % codes.len()];
        let out = simulate(
            &input(
                team(&squads, home, Plan::default()),
                team(&squads, away, Plan::default()),
                m + 1,
            ),
            &values,
        );
        let mut goals = [0_u8; 2];
        let mut per_chain: BTreeMap<u32, u32> = BTreeMap::new();
        let mut yellows = [0_u8; 22];
        let mut sent_off = [false; 22];
        let (mut t, mut seq) = (0.0_f32, 0_u32);
        let mut prev = EventKind::KickOff;
        for e in &out.events {
            assert!(
                e.t >= t,
                "match {m}: clock runs backwards at seq {} ({:?} at {} after {prev:?} at {t})",
                e.seq,
                e.kind,
                e.t
            );
            prev = e.kind;
            assert!(e.seq >= seq, "sequence runs backwards at {}", e.seq);
            t = e.t;
            seq = e.seq;
            assert!((0.0..=1.0).contains(&e.xg), "xG {} out of range", e.xg);
            let actor = usize::from(e.actor);
            match e.kind {
                EventKind::Goal => {
                    goals[usize::from(e.team)] += 1;
                    *per_chain.entry(e.chain).or_default() += 1;
                }
                EventKind::Yellow => {
                    yellows[actor] += 1;
                    assert!(yellows[actor] <= 2, "third yellow for {actor}");
                }
                EventKind::Red => sent_off[actor] = true,
                EventKind::Sub => {
                    assert!(!sent_off[actor], "a sent-off player is substituted");
                    yellows[actor] = 0;
                }
                EventKind::FullTime | EventKind::HalfTime | EventKind::MarkLost => {}
                _ => {
                    // Nobody sent off touches the ball again.
                    if matches!(
                        e.kind,
                        EventKind::Pass
                            | EventKind::Carry
                            | EventKind::Dribble
                            | EventKind::Cross
                            | EventKind::Shot
                    ) {
                        assert!(!sent_off[actor], "player {actor} acts after a red card");
                    }
                }
            }
        }
        assert_eq!(goals, out.score, "goal events match the score");
        assert!(per_chain.values().all(|&n| n == 1), "at most one goal per chain");
        for (k, &y) in yellows.iter().enumerate() {
            assert!(y < 2 || sent_off[k], "two yellows without a red for {k}");
        }
        for side in 0..2_u8 {
            let shots = out
                .events
                .iter()
                .filter(|e| e.kind == EventKind::Shot && e.team == side)
                .count();
            assert_eq!(shots as u32, out.stats[usize::from(side)].shots, "shot count, side {side}");
            assert!(
                out.events.iter().all(|e| e.kind != EventKind::Shot || e.outcome != Outcome::None),
                "every shot resolves"
            );
        }
    }
}

#[test]
fn smoke_aggregates_in_plausible_range() {
    let squads = squads();
    let values = ValueTable::shipped();
    let teams: Vec<TeamInput> =
        squads.codes().iter().map(|code| team(&squads, code, Plan::default())).collect();
    // 800 matches: the home edge (~0.18 goals) is about 3 standard errors at 400 and
    // well clear at 800.
    let (agg, _) = experiment::run_many(&teams, 800, 11, &values);
    let n = f64::from(agg.matches);
    let goals = agg.goals / n;
    let shots = agg.shots / n;
    let xg_per_shot = agg.xg / agg.shots;
    // Wide bands: the CLI `v2 calibrate` run is the calibration check; this catches a
    // broken engine (PLAN drift bands are 2.4-3.1 goals and 21-31 shots).
    assert!((2.2..=3.4).contains(&goals), "goals per match {goals:.2}");
    assert!((19.0..=33.0).contains(&shots), "shots per match {shots:.1}");
    assert!((0.08..=0.14).contains(&xg_per_shot), "xG per shot {xg_per_shot:.3}");
    assert!(agg.home_goals * 2.0 > agg.goals, "home side scores more");
}

#[test]
fn t_overlap_benefit_and_exposure() {
    let squads = squads();
    let values = ValueTable::shipped();
    let me = team(&squads, "ARS", Plan::default());
    let them = team(&squads, "CHE", Plan::default());
    let base = Plan::default();
    let report = experiment::paired(
        &me,
        &them,
        Arm { subject: base, opponent: base },
        Arm { subject: Plan { overlap_left: true, ..base }, opponent: base },
        120,
        1,
        &values,
        experiment::OVERLAP_METRICS,
    );
    for metric in [
        Metric::OverlapRuns,
        Metric::OverlapOpportunities,
        Metric::OutsideReceptions,
        Metric::LeftBackFinalThird,
        Metric::ChannelEntriesAgainst,
    ] {
        let (d, low, _) = effect(&report, metric);
        assert!(low > 0.0, "{} effect {d:+.4}, lower bound {low:+.4}", metric.label());
    }
    // Exposure in chances, not only entries: more xG conceded through that channel.
    let (d, _, _) = effect(&report, Metric::ExposedXgAgainst);
    assert!(d > 0.0, "xG against via the exposed channel {d:+.4}");
}

#[test]
fn t_longthrow_counter_and_release() {
    let squads = squads();
    let values = ValueTable::shipped();
    let me = team(&squads, "ARS", Plan::default());
    let them = team(&squads, "CHE", Plan::default());
    let base = Plan::default();
    let long = Plan { long_throw: true, ..base };
    let guard = Plan { near_post_counter: true, ..base };
    // The guard's cost is ~0.007 xG per throw: resolving half of it takes the CLI's
    // ~600 seeds (fixed, so the gate is deterministic).
    let seeds = 600;
    // The near-post counter: fewer clean first contacts, the short receiver left free.
    let npc = experiment::paired(
        &me,
        &them,
        Arm { subject: long, opponent: base },
        Arm { subject: long, opponent: guard },
        seeds,
        1,
        &values,
        experiment::LONG_THROW_METRICS,
    );
    let contacts = npc.effects.iter().find(|e| e.metric == Metric::CleanFirstContacts).unwrap();
    let drop = -contacts.diff / contacts.base;
    assert!(contacts.high < 0.0, "clean contacts {:+.3}", contacts.diff);
    assert!((0.12..=0.45).contains(&drop), "near-post counter cuts contacts by {drop:.2}");
    let (_, free_low, _) = effect(&npc, Metric::ShortReceiverFree);
    assert!(free_low > 0.0, "the short receiver is exposed");
    let (lost, _, lost_high) = effect(&npc, Metric::LongThrowXgPerThrow);
    assert!(lost_high < 0.0, "the counter costs xG per long throw ({lost:+.4})");
    // The short release wins back at least half of it (spec 03 criterion d), per set-up.
    let release = experiment::paired(
        &me,
        &them,
        Arm { subject: long, opponent: guard },
        Arm { subject: Plan { short_release: true, ..long }, opponent: guard },
        seeds,
        1,
        &values,
        experiment::LONG_THROW_METRICS,
    );
    let (back, _, _) = effect(&release, Metric::LongThrowXgPerThrow);
    assert!(back >= 0.5 * -lost, "release recovers {back:+.4} of {:.4}", -lost);
}

#[test]
fn t_longthrow_weak_thrower_cannot_reproduce() {
    let squads = squads();
    let values = ValueTable::shipped();
    let me = team(&squads, "ARS", Plan::default());
    let mut weak = me.clone();
    for p in &mut weak.players {
        p.skills.long_throw = p.skills.long_throw.min(-0.2);
    }
    assert!(super::skills::throw_range(-0.2) < 18.0, "a weak thrower's range is under 18 m");
    let them = team(&squads, "CHE", Plan::default());
    let long = Plan { long_throw: true, ..Plan::default() };
    let report = experiment::paired_squads(
        [&me, &weak],
        &them,
        Arm { subject: long, opponent: Plan::default() },
        Arm { subject: long, opponent: Plan::default() },
        40,
        1,
        &values,
        experiment::LONG_THROW_METRICS,
    );
    let xg = report.effects.iter().find(|e| e.metric == Metric::LongThrowXg).unwrap();
    assert!(xg.base > 0.02, "the specialist creates chances ({:.3}/match)", xg.base);
    assert!(xg.test < 0.25 * xg.base, "the imitator manages {:.3}/match", xg.test);
}

fn sub(side: u8, minute: f64, off: u8, on: u8) -> Command {
    Command { side, after_s: minute * 60.0, change: Change::Sub { off, on }, immediate: false }
}

/// Ranked takers (spec 03 §5.5): the first ranked player on the pitch takes each set
/// piece, even one the automatic pick would skip (a centre-back on corners), and a
/// substitution passes it down the list.
#[test]
fn ranked_takers_take_the_set_pieces() {
    use super::{SetPiece, Takers};
    let squads = squads();
    let values = ValueTable::shipped();
    let home = team(&squads, "ARS", Plan::default());
    let id = |slot: usize| home.players[slot].id;
    let mut takers = Takers::default();
    for (kind, slots) in [
        (SetPiece::CornerLeft, vec![3, 5]),
        (SetPiece::CornerRight, vec![3, 5]),
        (SetPiece::FreeKickShot, vec![4]),
        (SetPiece::Penalty, vec![1, 6]),
    ] {
        let ids: Vec<_> = slots.into_iter().map(id).collect();
        takers = takers.with(kind, &ids).expect("valid list");
    }
    let plan = Plan { takers, ..Plan::default() };
    let (mut corners, mut later, mut penalties, mut direct) = (0, 0, 0, 0);
    for fixture in 0..40 {
        let mut match_input =
            input(team(&squads, "ARS", plan), team(&squads, "CHE", Plan::default()), fixture);
        match_input.commands = vec![sub(0, 60.0, 3, 0)];
        let out = simulate(&match_input, &values);
        // Ranked players still on the pitch: off after the substitution or a red card.
        let mut gone = [false; 11];
        let first_on = |gone: &[bool; 11], slots: &[u8]| {
            slots.iter().copied().find(|&slot| !gone[usize::from(slot)])
        };
        for (i, e) in out.events.iter().enumerate().filter(|(_, e)| e.team == 0) {
            match e.kind {
                EventKind::Sub | EventKind::Red => gone[usize::from(e.actor)] = true,
                EventKind::Corner => {
                    if let Some(expected) = first_on(&gone, &[3, 5]) {
                        assert_eq!(e.actor, expected, "corner at {} s, fixture {fixture}", e.t);
                        corners += 1;
                        later += usize::from(expected == 5);
                    }
                }
                EventKind::Penalty => {
                    if let Some(expected) = first_on(&gone, &[1, 6]) {
                        assert_eq!(e.actor, expected, "penalty at {} s", e.t);
                        penalties += 1;
                    }
                }
                EventKind::FreeKick => {
                    let next = &out.events[i + 1];
                    if next.kind == EventKind::Shot && next.actor == e.actor && !gone[4] {
                        assert_eq!(e.actor, 4, "direct free kick at {} s", e.t);
                        direct += 1;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(corners > 100 && later > 20, "{corners} corners, {later} after the change");
    assert!(penalties > 0 && direct > 0, "{penalties} penalties, {direct} direct free kicks");
}

#[test]
fn a_plan_without_takers_serialises_as_before() {
    let json = serde_json::to_string(&Plan::default()).expect("plan");
    assert!(!json.contains("takers"), "{json}");
    assert!(!json.contains("set_plays"), "{json}");
    assert!(!json.contains("instructions"), "{json}");
    let back: Plan = serde_json::from_str(&json).expect("plan");
    assert_eq!(back, Plan::default());
}

/// Zero notches leave every engine parameter of spec 03 §5.3's T2-T6 where it was, so a
/// plan without instructions plays exactly as before them.
#[test]
fn default_instructions_are_neutral() {
    use super::Instructions;
    let zero = Instructions::default();
    assert_eq!(zero.time_cost(), 1.0);
    assert_eq!(zero.action_time(), 1.0);
    assert_eq!(zero.haste(), 1.0);
    assert_eq!(zero.load(), 1.0);
    assert_eq!(zero.width_scale(), 1.0);
    assert_eq!(zero.block_width(), 1.0);
    assert_eq!(zero.shot_logit_out(), 0.0);
    assert_eq!(zero.cross_logit(), 0.0);
    assert_eq!(zero.cross_from(), 72.0);
    assert_eq!(zero.fail_weight(), 1.0);
    assert_eq!(zero.counter_logit(), 0.0);
    assert_eq!(zero.counter_run_cut(), 0.7);
    assert_eq!(zero.counter_run_share(), 0.7);
    assert_eq!(zero.forwards_hold(), 0.0);
    assert_eq!(zero.line_gaps(), 1.0);
    assert!([18, 19].iter().all(|&r| zero.shift_across(r) == 1.0 && zero.narrowed(r) == 0.0));
    assert_eq!(zero.duel_logit(), 0.0);
    assert_eq!(zero.foul_mult(), 1.0);
    assert_eq!(zero.card_logit(), 0.0);
    assert_eq!(zero.beaten_by(), 4.0);
    assert_eq!(zero.guard_zone(), None);
    assert_eq!(zero.mark_hold(), (28.0, 1.4, 2.0));
    assert_eq!(zero.follow_shift(50.0), 0.0);
    assert_eq!(zero.tight_cap(), 0.85);
    assert_eq!(zero.cover_radius(), 12.0);
    assert_eq!(zero.busy_marking(), None);
    assert_eq!(zero.marking_foul_mult(), 1.0);
    assert_eq!(zero.step_out(), 6.0);
    let bold = Instructions { risk: 2, ..zero };
    assert_eq!(bold.fail_weight(), 0.75);
    assert_eq!(Instructions { risk: -2, ..zero }.fail_weight(), 1.25);
    let plan = |orders: Instructions| Plan { instructions: orders, ..Plan::default() };
    assert!(plan(bold).valid());
    assert!(!plan(Instructions { width: 3, ..zero }).valid());
    assert!(!plan(Instructions { tempo: -2, ..zero }).valid());
    assert!(!plan(Instructions { tackling: 2, ..zero }).valid());
    assert!(!plan(Instructions { marking: -2, ..zero }).valid());
    assert!(!plan(Instructions { trap: 2, ..zero }).valid());
    assert!(!zero.traps(1.0));
    assert!(!Instructions { trap: 1, ..zero }.traps(-0.1));
    // T14: the default trigger set is the engine's own, and the keys round-trip.
    use super::Triggers;
    assert_eq!(Triggers::parse("back-pass+keeper+touchline"), Some(Triggers::default()));
    assert_eq!(Triggers::default().key(), "back-pass+keeper+touchline");
    let none = Triggers::parse("none").expect("none");
    assert_eq!(none.key(), "none");
    assert_eq!(Triggers::parse("back-pass+late"), None);
    // Every notch reaches the match.
    let squads = squads();
    let values = ValueTable::cached();
    let play = |orders: Instructions| {
        let plan = Plan { instructions: orders, ..Plan::default() };
        let inp = input(team(&squads, "ARS", plan), team(&squads, "CHE", Plan::default()), 5);
        simulate(&inp, values).hash
    };
    // Out of possession a countering side's striker holds 6 m higher, and a compact
    // block's lines sit closer together.
    let slots = Plan::default().slots();
    let ball = super::geom::Pt::grid(2.5, 2.0);
    let at = |orders: Instructions, slot: usize| {
        let plan = Plan { instructions: orders, ..Plan::default() };
        super::tactics::target(&slots[slot], &plan, super::tactics::Phase::Defence, ball).x
    };
    let striker = 9;
    let held = at(Instructions { counter: 1, ..zero }, striker) - at(zero, striker);
    assert!((held - 6.0).abs() < 1e-9, "{held}");
    let depth = |orders: Instructions| at(orders, striker) - at(orders, 2);
    assert!(depth(Instructions { compact: 1, ..zero }) < depth(zero));
    assert!(depth(Instructions { compact: -1, ..zero }) > depth(zero));
    let base = play(zero);
    for orders in [
        Instructions { tempo: 1, ..zero },
        Instructions { tempo: -1, ..zero },
        Instructions { width: 2, ..zero },
        Instructions { width: -1, ..zero },
        Instructions { shooting: 1, ..zero },
        Instructions { crossing: -1, ..zero },
        bold,
        Instructions { counter: 1, ..zero },
        Instructions { compact: 1, ..zero },
        Instructions { funnel: -1, ..zero },
        Instructions { tackling: 1, ..zero },
        Instructions { tackling: -1, ..zero },
        Instructions { marking: -1, ..zero },
        Instructions { marking: 1, ..zero },
        Instructions { triggers: none, ..zero },
        Instructions { triggers: Triggers { slow_carrier: true, ..Triggers::default() }, ..zero },
    ] {
        assert_ne!(play(orders), base, "{orders:?} changes nothing");
    }
}

/// Spec 03 §5.3: each team instruction shows its benefit and its structural cost in
/// paired matches (the full tables come from `sim-cli v2 experiment plan`).
#[test]
fn t_instructions_benefit_and_exposure() {
    use super::Instructions;
    let squads = squads();
    let values = ValueTable::shipped();
    let me = team(&squads, "ARS", Plan::default());
    let them = team(&squads, "CHE", Plan::default());
    let base = Plan::default();
    let zero = Instructions::default();
    // (instructions, seeds, [(metric, expected direction)]): the benefit first, then the
    // bill. Tempo, narrow width and getting stuck in sit near what 120 seeds resolve under
    // rules 9 (each is clear at 400), so they get 240.
    let low_block = Plan::style("low-block").expect("low block");
    let cases: [(Instructions, u32, Plan, &[(Metric, f64)]); 9] = [
        // Higher tempo: more possessions; more lost in our own half, and tired legs.
        (Instructions { tempo: 1, ..zero }, 240, base,
            &[
                (Metric::Possessions, 1.0),
                (Metric::OwnHalfLosses, 1.0),
                (Metric::EnergyLeft, -1.0),
            ]),
        // Narrow, against a low block: more entries into the final third; fewer crosses,
        // more losses up there. (Rules 12's third-man runs gave the default nearly as many
        // entries against a balanced side, where narrow costs 0.12 xG net.)
        (Instructions { width: -2, ..zero }, 240, low_block,
            &[
                (Metric::FinalThirdEntries, 1.0),
                (Metric::Crosses, -1.0),
                (Metric::HighLosses, 1.0),
            ]),
        // Shoot on sight: more efforts from range; worse chances.
        (Instructions { shooting: 1, ..zero }, 120, base,
            &[(Metric::OutsideShots, 1.0), (Metric::XgPerShot, -1.0)]),
        // Cross early: more crosses; fewer moves reach the final third.
        (Instructions { crossing: 1, ..zero }, 120, base,
            &[(Metric::Crosses, 1.0), (Metric::FinalThirdEntries, -1.0)]),
        // Show them wide: their play goes to the flanks. Its gain and bill are smaller
        // than 120 seeds resolve (xG against −0.03, our counters −0.02 at 500).
        (Instructions { funnel: -1, ..zero }, 120, base, &[(Metric::CrossesAgainst, 1.0)]),
        // Get stuck in: fewer of their take-ons come off; more fouls and bookings.
        (Instructions { tackling: 1, ..zero }, 240, base,
            &[
                (Metric::TakeOnsAgainst, -1.0),
                (Metric::FoulsCommitted, 1.0),
                (Metric::Bookings, 1.0),
            ]),
        // Stay on your feet: fewer fouls and bookings; their dribblers get away more.
        (Instructions { tackling: -1, ..zero }, 120, base,
            &[
                (Metric::FoulsCommitted, -1.0),
                (Metric::Bookings, -1.0),
                (Metric::TakeOnsAgainst, 1.0),
            ]),
        // Zonal marking: fewer of their moves reach our box; they get up the pitch, and we
        // win the ball back high less often.
        (Instructions { marking: -1, ..zero }, 240, base,
            &[
                (Metric::BoxEntriesAgainst, -1.0),
                (Metric::FinalThirdEntriesAgainst, 1.0),
                (Metric::HighRegains, -1.0),
            ]),
        // Man-oriented marking: they reach the final third less and beat fewer men; more
        // fouls, and (rules 12) more of their balls find a third man in a dragged zone.
        (Instructions { marking: 1, ..zero }, 240, base,
            &[
                (Metric::FinalThirdEntriesAgainst, -1.0),
                (Metric::TakeOnsAgainst, -1.0),
                (Metric::FoulsCommitted, 1.0),
                (Metric::ThroughBallsAgainst, 1.0),
            ]),
    ];
    let mut missed = Vec::new();
    for (orders, seeds, opponent, expected) in cases {
        let report = experiment::paired(
            &me,
            &them,
            Arm { subject: base, opponent },
            Arm { subject: Plan { instructions: orders, ..base }, opponent },
            seeds,
            1,
            &values,
            experiment::INSTRUCTION_METRICS,
        );
        for &(metric, sign) in expected {
            let (d, low, high) = effect(&report, metric);
            let ok = if sign > 0.0 { low > 0.0 } else { high < 0.0 };
            if !ok {
                missed.push(format!(
                    "{orders:?}: {} effect {d:+.4} [{low:+.4}, {high:+.4}]",
                    metric.label()
                ));
            }
        }
    }
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}

/// T20 behind a half-high line: more of their runners caught offside and fewer balls in
/// behind; each ball that beats the trap is worth more, because the line was stepping up
/// (300 seeds: +2.3 offsides, −1.8 balls, +0.0027 xG a ball [+0.0007, +0.0048]).
#[test]
fn t20_trap_catches_runners_and_pays_when_beaten() {
    use super::Instructions;
    let squads = squads();
    let values = ValueTable::shipped();
    let me = team(&squads, "ARS", Plan::default());
    let them = team(&squads, "CHE", Plan::default());
    let base = Plan { line: 0.5, ..Plan::default() };
    let trap = Instructions { trap: 1, ..Instructions::default() };
    let opponent = Plan::default();
    let report = experiment::paired(
        &me,
        &them,
        Arm { subject: base, opponent },
        Arm { subject: Plan { instructions: trap, ..base }, opponent },
        300,
        1,
        &values,
        experiment::INSTRUCTION_METRICS,
    );
    let mut missed = Vec::new();
    for (metric, sign) in [
        (Metric::OffsidesWon, 1.0),
        (Metric::ThroughBallsAgainst, -1.0),
        (Metric::ThroughXgAgainst, 1.0),
    ] {
        let (d, low, high) = effect(&report, metric);
        if !(if sign > 0.0 { low > 0.0 } else { high < 0.0 }) {
            missed.push(format!("{} effect {d:+.4} [{low:+.4}, {high:+.4}]", metric.label()));
        }
    }
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}

/// AI clubs set team instructions only with a lean in their philosophy (spec 03 §5.9).
#[test]
fn house_instructions_come_only_with_a_lean() {
    use super::{Instructions, career::house_instructions};
    let middle = [0.47, 0.6, 0.68, 0.59, 0.42, 0.57, 0.57];
    assert_eq!(house_instructions(middle, 0.0), Instructions::default());
    // The reactive low block: counter, compact and zonal, and cautious.
    let r = house_instructions([0.3, 0.45, 0.7, 0.55, 0.4, 0.55, 0.45], -0.3);
    assert_eq!((r.counter, r.compact, r.marking, r.risk, r.trap), (1, 1, -1, -1, 0));
    // Spec 03's A4: man-oriented, stuck in, a trap behind a high line, quick and bold.
    let m = house_instructions([0.5, 0.85, 0.8, 0.55, 0.8, 0.5, 0.85], 0.4);
    assert_eq!((m.marking, m.tackling, m.trap, m.tempo, m.risk), (1, 1, 1, 1, 1));
    assert_eq!(m, m.clamped());
}

/// Spec 03 has the trap only with a line of 0 or higher: behind a deep line it plays
/// exactly as no trap.
#[test]
fn trap_needs_a_line_of_zero_or_higher() {
    use super::Instructions;
    let squads = squads();
    let values = ValueTable::cached();
    let play = |trap: i8, line: f64| {
        let instructions = Instructions { trap, ..Instructions::default() };
        let home = team(&squads, "ARS", Plan { line, instructions, ..Plan::default() });
        let away = team(&squads, "CHE", Plan::default());
        simulate(&input(home, away, 52), values).hash
    };
    assert_eq!(play(0, -0.4), play(1, -0.4));
    assert_ne!(play(0, 0.0), play(1, 0.0));
}

#[test]
fn v_rollback_changes_apply_at_the_next_stoppage() {
    let squads = squads();
    let values = ValueTable::shipped();
    let make = || {
        input(team(&squads, "ARS", Plan::default()), team(&squads, "CHE", Plan::default()), 3)
    };
    let base = simulate(&make(), &values);
    let mut changed = make();
    let overlap = Plan { overlap_left: true, ..Plan::default() };
    changed.commands = vec![
        sub(0, 60.0, 9, 0),
        Command { side: 0, after_s: 3600.0, change: Change::Plan(overlap), immediate: false },
    ];
    let a = simulate(&changed, &values);
    let b = simulate(&changed, &values);
    assert_eq!(a.hash, b.hash, "the same commands reproduce the match");
    assert_ne!(a.hash, base.hash);
    // Everything before the stoppage is the match without the change.
    let first = a
        .events
        .iter()
        .find(|e| matches!(e.kind, EventKind::Sub | EventKind::Instruction))
        .expect("change applied");
    assert!(first.t >= 3600.0, "applied at {} s, queued for 3600", first.t);
    let before = |events: &[super::Event]| -> Vec<(u32, EventKind, u8, Outcome)> {
        events
            .iter()
            .filter(|e| e.seq < first.seq)
            .map(|e| (e.seq, e.kind, e.actor, e.outcome))
            .collect()
    };
    assert_eq!(before(&base.events), before(&a.events));
    // Both changes land at that same stoppage, and the plan event names the side.
    let at_stop: Vec<_> = a.events.iter().filter(|e| e.seq == first.seq).map(|e| e.kind).collect();
    assert!(at_stop.contains(&EventKind::Sub) && at_stop.contains(&EventKind::Instruction));
}

#[test]
fn substitution_rules_five_subs_three_windows() {
    let squads = squads();
    let values = ValueTable::shipped();
    let mut m =
        input(team(&squads, "ARS", Plan::default()), team(&squads, "CHE", Plan::default()), 5);
    m.commands = vec![
        // Half-time: free window, two subs.
        sub(0, 45.0, 1, 0),
        sub(0, 45.0, 2, 1),
        // Windows 1, 2 and 3.
        sub(0, 55.0, 3, 2),
        sub(0, 65.0, 4, 3),
        sub(0, 75.0, 5, 4),
        // A sixth sub is refused.
        sub(0, 85.0, 6, 5),
        // Away: a bench player used twice is refused, and so is a fourth window.
        sub(1, 55.0, 9, 0),
        sub(1, 65.0, 8, 0),
        sub(1, 65.0, 7, 1),
        sub(1, 75.0, 6, 2),
        sub(1, 85.0, 5, 3),
    ];
    let out = simulate(&m, &values);
    let subs = |side: u8| {
        out.events.iter().filter(move |e| e.kind == EventKind::Sub && e.team == side)
    };
    assert_eq!(subs(0).count(), 5, "five substitutions");
    assert_eq!(subs(1).count(), 3, "no reused bench player, no fourth window");
    let windows: std::collections::BTreeSet<u32> = subs(1).map(|e| e.seq).collect();
    assert_eq!(windows.len(), 3);
    let half_time = out.events.iter().find(|e| e.kind == EventKind::HalfTime).unwrap();
    let at_half: Vec<_> = subs(0).filter(|e| e.seq == half_time.seq).collect();
    assert_eq!(at_half.len(), 2, "both half-time changes at the break");
}

/// Knockout ties (M4a D3a): a tie level after 90 minutes goes to extra time, one still
/// level after 120 to a shootout, and every decided tie has a winner. A first leg plays
/// exactly as a league match.
#[test]
fn knockout_ties_are_decided() {
    use super::Knockout;
    let squads = squads();
    let values = ValueTable::shipped();
    let codes = squads.codes();
    let tie = Knockout { decide: true, carry: [0, 0], neutral: false, ..Default::default() };
    let (mut extra, mut shootouts, mut kicks, mut scored) = (0, 0, 0, 0);
    let mut et_goals = 0u32;
    let n: usize = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(160);
    // A tie decided in 90 minutes is the league match; the first twenty check it, and
    // the rest skip the second simulation (the test runs in debug).
    let mut decided = 0;
    for f in 0..n {
        let home = codes[f % codes.len()].as_str();
        let away = codes[(f * 7 + 3) % codes.len()].as_str();
        let mut m = input(team(&squads, home, Plan::default()), team(&squads, away, Plan::default()), 900 + f as u64);
        let league = simulate(&m, &values);
        if league.score[0] != league.score[1] {
            decided += 1;
            if decided > 20 {
                continue;
            }
        }
        m.knockout = Some(tie);
        let out = simulate(&m, &values);
        let k = out.knockout.expect("settled");
        let winner = usize::from(k.winner.expect("a winner"));
        let [h90, a90] = k.score_90;
        assert_eq!(k.score_90, league.score, "the first 90 minutes are the league match's");
        if h90 != a90 {
            assert_eq!(out.hash, league.hash, "no extra time: the league match");
            assert!(k.extra_at.is_none() && k.shootout.is_none());
            assert_eq!(winner, usize::from(a90 > h90));
            continue;
        }
        // France's playoffs go straight to penalties.
        m.knockout = Some(Knockout { level: super::Level::Penalties, ..tie });
        let straight = simulate(&m, &values);
        let settled = straight.knockout.expect("settled");
        assert_eq!((straight.score, settled.extra_at), (league.score, None));
        assert!(settled.shootout.is_some_and(|[h, a]| settled.winner == Some(u8::from(a > h))));
        extra += 1;
        et_goals += u32::from(out.score[0] + out.score[1] - h90 - a90);
        let [first, second] = k.extra_at.expect("extra time");
        assert!(first >= 5400.0);
        assert!(second >= first + 900.0);
        let last = out.events.iter().filter(|e| e.kind != EventKind::Shootout).last().unwrap();
        let end = out.clock(last.t);
        assert!((7200.0..7200.0 + 16.0 * 60.0).contains(&end), "full time at {end}");
        let starts: Vec<_> =
            out.events.iter().filter(|e| e.kind == EventKind::ExtraTime).map(|e| e.target).collect();
        assert_eq!(starts, vec![Some(3), Some(4)]);
        // Half 3's added time folds onto 105:00.
        for e in out.events.iter().filter(|e| f64::from(e.t) >= first && f64::from(e.t) < second) {
            assert!(out.clock(e.t) < 6300.0);
        }
        let kicks_here: Vec<_> = out.events.iter().filter(|e| e.kind == EventKind::Shootout).collect();
        match k.shootout {
            None => {
                assert!(kicks_here.is_empty());
                assert_ne!(out.score[0], out.score[1]);
                assert_eq!(winner, usize::from(out.score[1] > out.score[0]));
            }
            Some(pens) => {
                shootouts += 1;
                assert_eq!(out.score[0], out.score[1], "the shootout counts in no score");
                assert_ne!(pens[0], pens[1]);
                assert_eq!(winner, usize::from(pens[1] > pens[0]));
                kicks += kicks_here.len();
                let goals = kicks_here.iter().filter(|e| e.outcome == Outcome::Goal).count();
                scored += goals;
                assert_eq!(goals, usize::from(pens[0] + pens[1]));
                let taken = |side: u8| kicks_here.iter().filter(|e| e.team == side).count();
                assert!(taken(0) >= 3 && taken(0) - taken(1) <= 1, "turns alternate");
                assert_eq!(kicks_here[0].team, 0);
                // Shootout kicks are no shots.
                let shots = out.events.iter().filter(|e| e.kind == EventKind::Shot && e.team == 0).count();
                assert_eq!(shots as u32, out.stats[0].shots);
            }
        }
    }
    let share = f64::from(extra) / n as f64;
    assert!((0.15..0.40).contains(&share), "extra time in {share:.2} of ties");
    assert!(shootouts > 0 && shootouts < extra, "{shootouts} shootouts after {extra} extra times");
    let p = scored as f64 / kicks as f64;
    eprintln!(
        "extra time {share:.3}, {:.2} goals in it, shootouts {shootouts}/{extra}, conversion {p:.3} over {kicks}",
        f64::from(et_goals) / f64::from(extra)
    );
    assert!((0.62..0.88).contains(&p), "shootout conversion {p:.2} over {kicks} kicks");
}

/// A second leg goes to extra time on a level aggregate only; a first leg never does.
#[test]
fn second_legs_play_on_the_aggregate() {
    use super::Knockout;
    let squads = squads();
    let values = ValueTable::shipped();
    let make = |f: u64, knockout| {
        let mut m = input(team(&squads, "ARS", Plan::default()), team(&squads, "CHE", Plan::default()), f);
        m.knockout = knockout;
        m
    };
    for f in 0..40 {
        let league = simulate(&make(f, None), &values);
        let leg1 = simulate(&make(f, Some(Knockout { decide: false, carry: [0, 0], neutral: false, ..Default::default() })), &values);
        assert_eq!(leg1.hash, league.hash);
        assert_eq!(leg1.knockout.unwrap().winner, None);
        // Carry the reverse of this score: the aggregate is level whatever happened.
        let [h, a] = league.score;
        let carry = [a, h];
        let leg2 = simulate(&make(f, Some(Knockout { decide: true, carry, neutral: false, ..Default::default() })), &values);
        let k = leg2.knockout.unwrap();
        assert!(k.extra_at.is_some(), "a level aggregate plays extra time");
        let total = |s: usize| u32::from(leg2.score[s]) + u32::from(carry[s]);
        match k.shootout {
            Some(p) => assert_eq!(k.winner, Some(u8::from(p[1] > p[0]))),
            None => assert_eq!(k.winner, Some(u8::from(total(1) > total(0)))),
        }
        // Two goals up from the first leg: no extra time unless the away side wins by two.
        let ahead = simulate(&make(f, Some(Knockout { decide: true, carry: [2, 0], neutral: false, ..Default::default() })), &values);
        if league.score[1] != league.score[0] + 2 {
            assert_eq!(ahead.hash, league.hash);
        }
    }
    // A neutral venue takes the home edge away.
    let neutral = simulate(&make(3, Some(Knockout { decide: false, carry: [0, 0], neutral: true, ..Default::default() })), &values);
    assert_ne!(neutral.hash, simulate(&make(3, None), &values).hash);
}

/// Under the cups rule a second leg is played to the aggregate (spec 03 §5.10). Two goals up,
/// the need in the first half is −2 × 0.55 × 0.5 × 1.2 = −0.66, past the ±0.6 a side changes
/// at without waiting, so before anybody scores the side ahead protects and the other chases. Without the flag the need is nil and neither moves; level on aggregate, the
/// match is the one it would be without a first leg.
#[test]
fn a_lead_from_the_first_leg_is_protected() {
    use super::{EventKind, Knockout, engine::Posture};
    let squads = squads();
    let values = ValueTable::shipped();
    let play = |f: u64, carry: [u8; 2], aggregate: bool| {
        let mut m = input(team(&squads, "ARS", Plan::default()), team(&squads, "CHE", Plan::default()), f);
        m.knockout = Some(Knockout { decide: true, carry, aggregate, ..Default::default() });
        simulate(&m, &values)
    };
    // Each side's change of posture before the first goal and the 21st minute.
    let early = |out: &super::MatchOutput| -> Vec<(u8, Option<u8>)> {
        out.events.iter()
            .take_while(|e| e.t < 1_260.0 && e.kind != EventKind::Goal)
            .filter(|e| e.kind == EventKind::Posture).map(|e| (e.team, e.target)).collect()
    };
    let mut quiet = 0;
    for f in 0..12 {
        let ahead = play(f, [2, 0], true);
        let goal = ahead.events.iter().find(|e| e.kind == EventKind::Goal).map_or(f32::MAX, |e| e.t);
        if goal > 1_260.0 {
            quiet += 1;
            let mut moved = early(&ahead);
            moved.sort_unstable();
            assert_eq!(moved, [(0, Some(Posture::Protect as u8)), (1, Some(Posture::Chase as u8))], "fixture {f}");
        }
        assert!(early(&play(f, [2, 0], false)).is_empty(), "fixture {f}");
        assert_eq!(play(f, [1, 1], true).hash, play(f, [1, 1], false).hash);
    }
    assert!(quiet >= 4, "only {quiet} matches without a goal in twenty minutes");
}

/// Extra time brings a sixth substitution and a fourth window (IFAB Law 3); the break
/// before extra time uses no window.
#[test]
fn extra_time_adds_a_substitution_and_a_window() {
    use super::Knockout;
    let squads = squads();
    let values = ValueTable::shipped();
    let mut found = false;
    for f in 0..80u64 {
        let mut m = input(team(&squads, "ARS", Plan::default()), team(&squads, "CHE", Plan::default()), f);
        m.knockout = Some(Knockout { decide: true, carry: [0, 0], neutral: false, ..Default::default() });
        if simulate(&m, &values).knockout.unwrap().extra_at.is_none() {
            continue;
        }
        m.commands = vec![
            sub(0, 55.0, 1, 0),
            sub(0, 55.0, 2, 1),
            sub(0, 65.0, 3, 2),
            sub(0, 65.0, 4, 3),
            sub(0, 75.0, 5, 4),
            // The sixth, at the break before extra time (no window).
            sub(0, 90.0, 6, 5),
            // A seventh is refused.
            sub(0, 110.0, 7, 6),
        ];
        let out = simulate(&m, &values);
        if out.knockout.unwrap().extra_at.is_none() {
            continue;
        }
        let subs = out.events.iter().filter(|e| e.kind == EventKind::Sub && e.team == 0).count();
        assert!(subs <= 6, "{subs} substitutions");
        // The change timed at the break comes on as extra time starts, not in added time.
        let start = out.events.iter().find(|e| e.kind == EventKind::ExtraTime).unwrap();
        let sixth = out.events.iter().filter(|e| e.kind == EventKind::Sub && e.team == 0).nth(5);
        if let Some(sixth) = sixth {
            assert!(sixth.seq >= start.seq, "the sixth comes on in extra time");
        }
        if subs == 6 {
            found = true;
            break;
        }
    }
    assert!(found, "a sixth substitution in extra time");
}

#[test]
#[ignore = "diagnostic"]
/// Who receives in the final third and who shoots, per team-match, by slot role
/// (`cargo test --release -p sim-core --lib diag_final -- --ignored --nocapture`).
fn diag_final_third_touches() {
    let squads = squads();
    let values = ValueTable::cached();
    let mut rec = BTreeMap::<String, [f64; 4]>::new();
    let mut tags = BTreeMap::<String, f64>::new();
    for f in 0..200 {
        let inp = input(
            team(&squads, "ARS", Plan::default()),
            team(&squads, "CHE", Plan::default()),
            f,
        );
        let out = simulate(&inp, values);
        for e in &out.events {
            let side = usize::from(e.team.min(1));
            let unit = |slot: usize| -> String {
                let role = inp.teams[side].plan.formation.slots()[slot].role;
                format!("{role:?}")
            };
            let x = if side == 0 { e.at.0 } else { 105.0 - e.at.0 };
            let in_box = x >= 88.5 && (e.at.1 - 34.0).abs() < 20.16;
            if in_box
                && matches!(
                    e.kind,
                    EventKind::Pass | EventKind::Carry | EventKind::Dribble | EventKind::Shot | EventKind::Cross
                )
            {
                *tags.entry(format!("{}/box actions", unit(usize::from(e.actor) % 11)))
                    .or_default() += 1.0;
            }
            if e.kind == EventKind::Pass && e.to.band() >= 4 {
                if let Some(t) = e.target {
                    let r = unit(usize::from(t) % 11);
                    *tags.entry(format!("{r}/f3 attempts")).or_default() += 1.0;
                    *tags.entry(format!("{r}/f3 p_ref sum")).or_default() += f64::from(e.p_ref);
                }
            }
            if e.kind == EventKind::Pass && e.flags & super::engine::F_BACK_TO_GOAL != 0 {
                if let Some(t) = e.target {
                    *tags.entry(format!("{}/back-to-goal receptions", unit(usize::from(t) % 11)))
                        .or_default() += 1.0;
                }
            }
            if e.kind == EventKind::Pass && e.outcome == Outcome::Complete && e.to.band() >= 4 {
                if let Some(t) = e.target {
                    rec.entry(unit(usize::from(t) % 11)).or_default()[0] += 1.0;
                }
            }
            if e.kind == EventKind::Shot {
                rec.entry(unit(usize::from(e.actor) % 11)).or_default()[1] += 1.0;
                let x = if side == 0 { e.at.0 } else { 105.0 - e.at.0 };
                if x < 88.5 {
                    rec.entry(unit(usize::from(e.actor) % 11)).or_default()[2] += 1.0;
                }
            }
            if e.kind == EventKind::Shot && e.flags & super::engine::F_HEADER != 0 {
                rec.entry(unit(usize::from(e.actor) % 11)).or_default()[3] += 1.0;
            }
        }
        let mut prev: Option<&super::engine::Event> = None;
        let pass = |p: &super::engine::Event| p.kind == EventKind::Pass;
        for e in &out.events {
            let side = usize::from(e.team.min(1));
            if e.kind == EventKind::Shot {
                let role = inp.teams[side].plan.formation.slots()[usize::from(e.actor) % 11].role;
                let f = e.flags;
                use super::engine::*;
                let tag = if f & F_PENALTY != 0 { "pen" }
                    else if f & F_REBOUND != 0 { "rebound" }
                    else if f & F_HEADER != 0 && f & F_SET_PIECE != 0 { "set-piece header" }
                    else if f & F_HEADER != 0 { "open header" }
                    else if f & F_SET_PIECE != 0 { "set-piece" }
                    else if prev.is_some_and(|p| pass(p) && p.flags & F_THROUGH != 0) {
                        "after through"
                    } else if prev.is_some_and(|p| pass(p) && p.actor != e.actor) {
                        "first time"
                    }
                    else if f & F_TRANSITION != 0 { "transition" }
                    else { "other" };
                *tags.entry(format!("{role:?}/{tag}")).or_default() += 1.0;
            }
            prev = Some(e);
        }
    }
    for (k, v) in &tags {
        println!("{k:<28} {:>6.2}", v / 400.0);
    }
    for (k, v) in rec {
        let [received, shots, outside, headers] = v.map(|x| x / 400.0);
        println!(
            "{k:<14} final-third receptions {received:>7.1}  shots {shots:>6.2}  \
             outside {outside:>6.2}  headers {headers:>6.2}"
        );
    }
}

#[test]
#[ignore = "diagnostic"]
/// Shooter shares under the shipped table, the prior and a table with the box flattened.
fn diag_value_table_and_shooters() {
    let squads = squads();
    let teams: Vec<TeamInput> =
        squads.codes().iter().map(|code| team(&squads, code, Plan::default())).collect();
    let shipped = ValueTable::shipped();
    let mut flat = shipped.clone();
    // Band 5 (the last 17.5 m): every lane takes the mean of the band.
    for t in [false, true] {
        for p in 0..3_u8 {
            for a in [0_u8, 1, 3, 5] {
                let idx: Vec<usize> = (25..30)
                    .map(|c| super::value::open_index(super::geom::Cell(c), t, p, a))
                    .collect();
                let mean = idx.iter().map(|&i| flat.v[i]).sum::<f32>() / 5.0;
                for i in idx {
                    flat.v[i] = mean;
                }
            }
        }
    }
    for (name, table) in [("shipped", shipped.clone()), ("prior", ValueTable::prior()), ("flat box", flat)] {
        let (agg, _) = experiment::run_many(&teams, 1000, 11, &table);
        let rows = agg.rows();
        let pick = |label: &str| rows.iter().find(|r| r.0 == label).map_or(0.0, |r| r.1);
        println!(
            "{name:<9} goals {:.2} shots {:.1} busiest {:.3} mids {:.3} fwds {:.3} outside {:.3}",
            pick("goals per match"),
            pick("shots per match"),
            pick("busiest shooter's share"),
            pick("shots by midfielders"),
            pick("shots by forwards"),
            pick("shots from outside the box"),
        );
    }
    for band in 3..6_u8 {
        let row: Vec<String> = (0..5)
            .map(|lane| {
                let c = super::geom::Cell(band * 5 + lane);
                format!("{:.3}", shipped.get(super::value::open_index(c, false, 0, 1)))
            })
            .collect();
        println!("band {band}: {}", row.join(" "));
    }
}

#[test]
#[ignore = "diagnostic"]
/// Shot context by role: pressure, defenders goal-side, xG and distance.
fn diag_shot_context() {
    let squads = squads();
    let values = ValueTable::cached();
    let mut rows = BTreeMap::<String, [f64; 7]>::new();
    for f in 0..300 {
        let inp = input(
            team(&squads, "ARS", Plan::default()),
            team(&squads, "CHE", Plan::default()),
            f,
        );
        let out = simulate(&inp, values);
        for e in out.events.iter().filter(|e| e.kind == EventKind::Shot) {
            if e.flags & (super::engine::F_HEADER | super::engine::F_SET_PIECE) != 0 {
                continue;
            }
            let side = usize::from(e.team.min(1));
            let role = inp.teams[side].plan.formation.slots()[usize::from(e.actor) % 11].role;
            let x = if side == 0 { e.at.0 } else { 105.0 - e.at.0 };
            let d = libm::hypot(f64::from(105.0 - x), f64::from(e.at.1 - 34.0));
            let r = rows.entry(format!("{role:?}")).or_default();
            r[0] += 1.0;
            r[1 + usize::from(e.pressure.min(2))] += 1.0;
            r[4] += f64::from(e.ahead);
            r[5] += f64::from(e.xg);
            r[6] += d;
        }
    }
    for (k, r) in rows {
        let n = r[0];
        println!(
            "{k:<14} n {:>5}  press 0/1/2 {:.2}/{:.2}/{:.2}  ahead {:.2}  xG {:.3}  dist {:.1}",
            n, r[1] / n, r[2] / n, r[3] / n, r[4] / n, r[5] / n, r[6] / n
        );
    }
}

#[test]
#[ignore = "diagnostic"]
/// Where the striker receives in the final third and what he does next.
fn diag_striker_receptions() {
    let squads = squads();
    let values = ValueTable::cached();
    let mut by_cell = BTreeMap::<String, [f64; 6]>::new();
    let mut before = BTreeMap::<String, f64>::new();
    let n = 300;
    for f in 0..n {
        let inp = input(
            team(&squads, "ARS", Plan::default()),
            team(&squads, "CHE", Plan::default()),
            f,
        );
        let out = simulate(&inp, values);
        let ev = &out.events;
        for (i, e) in ev.iter().enumerate() {
            let side = usize::from(e.team.min(1));
            if e.kind == EventKind::Shot && i > 0 {
                let slot = usize::from(e.actor) % 11;
                let role = inp.teams[side].plan.formation.slots()[slot].role;
                if role == super::tactics::Role::Striker {
                    let p = &ev[i - 1];
                    let who = if p.actor == e.actor { "self" } else if p.team == e.team { "mate" } else { "opp" };
                    let key = format!("{:?}/{:?}/{who}", p.kind, p.outcome);
                    *before.entry(key).or_default() += 1.0;
                }
            }
            let Some(t) = e.target else { continue };
            if e.kind != EventKind::Pass || e.outcome != Outcome::Complete || e.to.band() < 4 {
                continue;
            }
            let slot = usize::from(t) % 11;
            let role = inp.teams[side].plan.formation.slots()[slot].role;
            if role != super::tactics::Role::Striker {
                continue;
            }
            let r = by_cell.entry(e.to.label()).or_default();
            r[0] += 1.0;
            if let Some(next) = ev[i + 1..].iter().find(|x| x.team == e.team && x.actor == t) {
                let k = match next.kind {
                    EventKind::Shot => 1,
                    EventKind::Pass => 2,
                    EventKind::Carry => 3,
                    EventKind::Dribble => 4,
                    _ => 5,
                };
                r[k] += 1.0;
            }
        }
    }
    let m = 2.0 * f64::from(n as u32);
    for (k, v) in &before {
        println!("striker shot after {k:<40} {:>5.2}", v / m);
    }
    for (cell, r) in by_cell {
        println!(
            "{cell:<6} receptions {:>5.2}  then shot {:>5.2} pass {:>5.2} carry {:>5.2} dribble {:>5.2} other {:>5.2}",
            r[0] / m, r[1] / m, r[2] / m, r[3] / m, r[4] / m, r[5] / m
        );
    }
}

#[test]
#[ignore = "diagnostic"]
/// Aerial threat by slot role across the league's generated XIs.
fn diag_aerial_by_slot() {
    let squads = squads();
    let mut sum = BTreeMap::<String, (f64, f64)>::new();
    for code in squads.codes() {
        let t = team(&squads, &code, Plan::default());
        for (i, p) in t.players.iter().enumerate() {
            let role = format!("{:?}", t.plan.formation.slots()[i].role);
            let e = sum.entry(role).or_default();
            e.0 += p.skills.aerial + 0.5 * p.skills.height;
            e.1 += 1.0;
        }
    }
    for (r, (s, n)) in sum {
        println!("{r:<14} aerial+0.5h {:.2}", s / n);
    }
}

#[test]
#[ignore = "diagnostic"]
/// Goals and shots by slot role over full double round-robin seasons, and the top
/// scorer's share of each team's goals.
fn diag_season_scorers() {
    let squads = squads();
    let values = ValueTable::cached();
    let codes = squads.codes();
    let mut goals = BTreeMap::<String, f64>::new();
    let mut shots = BTreeMap::<String, f64>::new();
    let mut tops = Vec::new();
    let mut top_roles = BTreeMap::<String, f64>::new();
    for season in 0..3_u64 {
        let mut per = vec![[0.0_f64; 11]; codes.len()];
        let mut fixture = season * 1000;
        for (h, home) in codes.iter().enumerate() {
            for (a, away) in codes.iter().enumerate() {
                if h == a {
                    continue;
                }
                fixture += 1;
                let inp = input(
                    team(&squads, home, Plan::default()),
                    team(&squads, away, Plan::default()),
                    fixture,
                );
                let out = simulate(&inp, values);
                for e in &out.events {
                    let side = usize::from(e.team.min(1));
                    let slot = usize::from(e.actor) % 11;
                    let role = format!("{:?}", inp.teams[side].plan.formation.slots()[slot].role);
                    let club = if side == 0 { h } else { a };
                    if e.kind == EventKind::Goal {
                        *goals.entry(role.clone()).or_default() += 1.0;
                        per[club][slot] += 1.0;
                    }
                    if e.kind == EventKind::Shot {
                        *shots.entry(role).or_default() += 1.0;
                    }
                }
            }
        }
        for row in &per {
            let total: f64 = row.iter().sum();
            let (slot, top) = row.iter().enumerate().fold((0, 0.0), |b, (i, &g)| if g > b.1 { (i, g) } else { b });
            tops.push(top / total.max(1.0));
            let role = format!("{:?}", Plan::default().formation.slots()[slot].role);
            *top_roles.entry(role).or_default() += 1.0;
        }
    }
    let g: f64 = goals.values().sum();
    let s: f64 = shots.values().sum();
    for (role, n) in &goals {
        println!("{role:<14} goals {:.3}  shots {:.3}", n / g, shots[role] / s);
    }
    println!("top scorer share {:.3}", tops.iter().sum::<f64>() / tops.len() as f64);
    println!("top scorer roles {top_roles:?}");
}

#[test]
#[ignore = "diagnostic"]
/// Set-piece and open-play shots: volume, xG and goals per team-match by situation.
fn diag_set_pieces() {
    use super::engine::*;
    let squads = squads();
    let values = ValueTable::cached();
    let codes = squads.codes();
    let mut rows = BTreeMap::<String, [f64; 3]>::new();
    let mut kinds = BTreeMap::<String, f64>::new();
    let mut n = 0.0;
    let matches: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
    for f in 0..matches {
        let h = &codes[(f % 20) as usize];
        let a = &codes[((f / 20 + f + 1) % 20) as usize];
        if h == a {
            continue;
        }
        let inp = input(team(&squads, h, Plan::default()), team(&squads, a, Plan::default()), f);
        let out = simulate(&inp, values);
        n += 2.0;
        for (i, e) in out.events.iter().enumerate() {
            if matches!(e.kind, EventKind::Corner | EventKind::FreeKick) {
                *kinds.entry(format!("{:?}", e.kind)).or_default() += 1.0;
            }
            // Direct free kicks: the taker's free-kick skill and how often he scores.
            let next = out.events.get(i + 1);
            if e.kind == EventKind::FreeKick
                && next.is_some_and(|s| s.kind == EventKind::Shot && s.actor == e.actor)
            {
                let side = usize::from(e.team.min(1));
                let skill = inp.teams[side].players[usize::from(e.actor) % 11].skills.free_kick;
                let shot = next.expect("checked");
                *kinds.entry("direct: shots".into()).or_default() += 1.0;
                *kinds.entry("direct: taker skill sum".into()).or_default() += skill;
                *kinds.entry("direct: xG".into()).or_default() += f64::from(shot.xg);
                *kinds.entry("direct: goals".into()).or_default() +=
                    f64::from(u8::from(shot.outcome == Outcome::Goal));
            }
            if e.kind != EventKind::Shot || e.outcome == Outcome::None {
                continue;
            }
            let side = usize::from(e.team.min(1));
            let role = inp.teams[side].plan.formation.slots()[usize::from(e.actor) % 11].role;
            let sp = e.flags & F_SET_PIECE != 0 && e.flags & F_PENALTY == 0;
            if !sp && e.flags & F_HEADER == 0 {
                let x = if side == 0 { e.at.0 } else { 105.0 - e.at.0 };
                let zone = if x >= 94.5 { "6yd" } else if x >= 88.5 { "box" } else { "out" };
                let r = rows.entry(format!("~ {role:?} p{} {zone}", e.pressure)).or_default();
                r[0] += 1.0;
                r[1] += f64::from(e.xg);
                r[2] += f64::from(u8::from(e.outcome == Outcome::Goal));
            }
            let tag = format!(
                "{} {} {:?}",
                if sp { "set-piece" } else { "open" },
                if e.flags & F_HEADER != 0 { "header" } else { "foot" },
                role
            );
            let r = rows.entry(tag).or_default();
            r[0] += 1.0;
            r[1] += f64::from(e.xg);
            r[2] += f64::from(u8::from(e.outcome == Outcome::Goal));
        }
    }
    for (k, v) in &kinds {
        println!("{k:<10} per team-match {:.3}", v / n);
    }
    let shots = kinds.get("direct: shots").copied().unwrap_or(0.0);
    println!(
        "direct free kicks: {shots} shots, taker skill {:.2}, xG/shot {:.3}, goals/shot {:.3}",
        kinds.get("direct: taker skill sum").copied().unwrap_or(0.0) / shots,
        kinds.get("direct: xG").copied().unwrap_or(0.0) / shots,
        kinds.get("direct: goals").copied().unwrap_or(0.0) / shots,
    );
    for (k, [s, x, g]) in rows {
        println!("{k:<36} shots {:.3}  xG/shot {:.3}  goals {:.3}", s / n, x / s, g / n);
    }
}

/// Spec 03 §10: the preview and the engine agree about exposure. Over the same fixtures
/// the overlap opens the left channel in the engine as it does on the board (more of the
/// opponent's transition actions go into it), and the centre, which the board never shows
/// open, sees far fewer than the flanks, which it shows open half the time. (The board
/// also marks the half-spaces open with the full-backs; the engine's attackers use them
/// about as little as the centre, so the board over-warns there.) Over 300 fixtures the
/// quieter flank sees 1.46 times the centre's entries under rules revision 12 (1.25 under
/// 11, 1.74 under 6); over 100 fixtures 1.15 is about two standard errors below that.
#[test]
fn preview_agrees_with_engine_exposure() {
    let squads = squads();
    let values = ValueTable::shipped();
    let entries = |plan: Plan| {
        let mut lanes = [0_u32; 5];
        for fixture in 0..100 {
            let home = team(&squads, "ARS", plan);
            let out = simulate(&input(home, team(&squads, "CHE", Plan::default()), fixture), &values);
            let mut restart = f32::NEG_INFINITY;
            for e in &out.events {
                // The board previews the open-play shape. The first seconds after a
                // restart still reflect the men sent forward or left up for the routine.
                if e.team == 0 && matches!(e.kind, EventKind::Corner | EventKind::FreeKick
                    | EventKind::ThrowIn | EventKind::Penalty)
                {
                    restart = e.t;
                }
                if e.team == 1 && e.flags & super::engine::F_EXPOSED != 0 && e.t - restart > 12.0 {
                    // Their frame mirrors ours: their lane 4 is our left.
                    lanes[4 - usize::from(e.to.lane())] += 1;
                }
            }
        }
        lanes
    };
    let overlap_plan = Plan { overlap_left: true, ..Plan::default() };
    let (plain, overlap) = (entries(Plan::default()), entries(overlap_plan));
    let board = (super::preview::preview(&Plan::default()), super::preview::preview(&overlap_plan));
    assert!(board.1.left_channel() > board.0.left_channel());
    let left = |lanes: [u32; 5]| lanes[0] + lanes[1];
    assert!(left(overlap) as f64 > 1.2 * left(plain) as f64, "{plain:?} {overlap:?}");
    assert_eq!(board.0.exposed[2], 0.0);
    assert!(f64::from(plain[0].min(plain[4])) > 1.15 * f64::from(plain[2]), "{plain:?}");
}

/// League baselines for the brief's probes: per team-match xG conceded by route, its
/// spread between matches, and the spread between teams' true rates (three seasons).
#[test]
#[ignore]
fn diag_brief_baselines() {
    use super::brief::{ROUTES, conceded};
    let squads = squads();
    let values = ValueTable::cached();
    use super::career::{HOME_ON_PAPER, baseline, house_formation};
    let codes = squads.codes();
    // Careers give every AI club a house plan and shape (career::baseline,
    // house_formation): each season here draws them afresh, as a new career would, and a
    // club-season is a team.
    let paper: Vec<f64> = codes
        .iter()
        .map(|code| {
            let t = team(&squads, code, Plan::default());
            t.players.iter().map(|p| f64::from(squads.player(p.id).unwrap().ability)).sum::<f64>()
                / t.players.len() as f64
        })
        .collect();
    let seasons = 6;
    let mut per_team = vec![Vec::<[f64; 4]>::new(); codes.len() * seasons];
    let mut fixture = 0;
    for season in 0..seasons {
        let rng = crate::rng::WorldRng::new(7000 + season as u64);
        let plan = |c: usize, o: usize, home: bool| {
            let edge = paper[c] - paper[o] + if home { HOME_ON_PAPER } else { -HOME_ON_PAPER };
            let club = squads.club(&codes[c]).unwrap();
            baseline(&rng, club.0, house_formation(&rng, club), edge)
        };
        for (h, home) in codes.iter().enumerate() {
            for (a, away) in codes.iter().enumerate() {
                if h == a {
                    continue;
                }
                fixture += 1;
                let inp = input(
                    team(&squads, home, plan(h, a, true)),
                    team(&squads, away, plan(a, h, false)),
                    fixture,
                );
                let out = simulate(&inp, values);
                for (side, club) in [(0, h), (1, a)] {
                    let mut row = [0.0; 4];
                    for shot in conceded(&out, side) {
                        let r = ROUTES.iter().position(|&x| x == shot.route).unwrap();
                        row[r] += shot.xg;
                    }
                    per_team[season * codes.len() + club].push(row);
                }
            }
        }
    }
    for (r, route) in ROUTES.iter().enumerate() {
        let all: Vec<f64> = per_team.iter().flatten().map(|row| row[r]).collect();
        let mean = all.iter().sum::<f64>() / all.len() as f64;
        let var = all.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / all.len() as f64;
        let means: Vec<f64> = per_team
            .iter()
            .map(|rows| rows.iter().map(|row| row[r]).sum::<f64>() / rows.len() as f64)
            .collect();
        let n = per_team[0].len() as f64;
        let between = means.iter().map(|m| (m - mean).powi(2)).sum::<f64>() / means.len() as f64;
        let true_sd = (between - var / n).max(0.0).sqrt();
        let lo = means.iter().copied().fold(f64::MAX, f64::min);
        let hi = means.iter().copied().fold(f64::MIN, f64::max);
        eprintln!(
            "{:<20} mean {mean:.4} match sd {:.4} team sd {true_sd:.4} (team means {lo:.3}-{hi:.3}, n {n})",
            route.label(),
            var.sqrt()
        );
    }
}

/// The brief's league baselines are the engine's: over one round robin of the shipped
/// squads, each route's xG conceded per team-match is near its baseline mean.
#[test]
fn baselines_match_the_engine() {
    use super::brief::{BASELINES, ROUTES, conceded};
    use super::career::{HOME_ON_PAPER, baseline, house_formation};
    let squads = squads();
    let values = ValueTable::cached();
    let codes = squads.codes();
    let paper = |code: &str| {
        let t = team(&squads, code, Plan::default());
        t.players.iter().map(|p| f64::from(squads.player(p.id).unwrap().ability)).sum::<f64>()
            / t.players.len() as f64
    };
    // House plans and shapes as a career draws them.
    let rng = crate::rng::WorldRng::new(5000);
    let plan = |code: &str, opp: &str, home: bool| {
        let edge = paper(code) - paper(opp) + if home { HOME_ON_PAPER } else { -HOME_ON_PAPER };
        let club = squads.club(code).unwrap();
        baseline(&rng, club.0, house_formation(&rng, club), edge)
    };
    let mut sums = [0.0; 4];
    let mut n = 0.0;
    let mut fixture = 5000;
    for (h, home) in codes.iter().enumerate() {
        for away in codes.iter().skip(h + 1) {
            fixture += 1;
            let inp = input(
                team(&squads, home, plan(home, away, true)),
                team(&squads, away, plan(away, home, false)),
                fixture,
            );
            let out = simulate(&inp, values);
            for side in 0..2 {
                n += 1.0;
                for shot in conceded(&out, side) {
                    sums[ROUTES.iter().position(|&r| r == shot.route).unwrap()] += shot.xg;
                }
            }
        }
    }
    for (r, base) in BASELINES.iter().enumerate() {
        let mean = sums[r] / n;
        let se = base.match_sd / f64::sqrt(n);
        assert!((mean - base.mean).abs() < 4.0 * se + 0.05 * base.mean, "{:?} {mean}", ROUTES[r]);
    }
}

/// What each shipped style does for a weak side against a strong one and the reverse:
/// goals and xG for and against, paired seeds at both venues. Env modes break it down:
/// PARTS (a style's pieces), PROFILE and SHAPE (shots and positions against a deep line),
/// LINEPROF (balls in behind a high line), PRESSPARTS (the press's pieces), FORM, FORMXI,
/// FORMCLONE and FORMPROF (the three formations, down to identical players).
#[test]
#[ignore]
fn diag_styles() {
    let squads = squads();
    let values = ValueTable::cached();
    let run = |subject: &str, opp: &str, plan: Plan, opp_plan: Plan| {
        let (mut gf, mut ga, mut xf, mut xa, mut pts) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let n = 400;
        for seed in 0..n {
            for home in [true, false] {
                let (h, a) = if home {
                    (team(&squads, subject, plan), team(&squads, opp, opp_plan))
                } else {
                    (team(&squads, opp, opp_plan), team(&squads, subject, plan))
                };
                let out = simulate(&input(h, a, 9000 + seed), values);
                let (me, them) = if home { (0, 1) } else { (1, 0) };
                gf += f64::from(out.score[me]);
                ga += f64::from(out.score[them]);
                xf += out.stats[me].xg;
                xa += out.stats[them].xg;
                pts += match out.score[me].cmp(&out.score[them]) {
                    std::cmp::Ordering::Greater => 3.0,
                    std::cmp::Ordering::Equal => 1.0,
                    std::cmp::Ordering::Less => 0.0,
                };
            }
        }
        let m = f64::from(2 * n as u32);
        format!("GF {:.2} GA {:.2} xGF {:.2} xGA {:.2} pts {:.2}", gf / m, ga / m, xf / m, xa / m, pts / m)
    };
    let style = |name: &str, formation| Plan { formation, ..Plan::style(name).unwrap() };
    let f = super::Formation::F433;
    if std::env::var("PROFILE").is_ok() {
        use super::engine::{F_SET_PIECE, F_THROUGH, F_TRANSITION};
        for line in [0.0, -0.7] {
            let plan = Plan { line, ..Plan::default() };
            let (mut shots, mut xg, mut dist, mut through, mut sp, mut tr, mut entries, mut poss, mut blocked) =
                (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            let n = 300;
            for seed in 0..n {
                let out = simulate(
                    &input(team(&squads, "ARS", Plan::default()), team(&squads, "HUL", plan), 9000 + seed),
                    values,
                );
                entries += f64::from(out.stats[0].box_entries);
                poss += out.stats[0].possession_s / (out.stats[0].possession_s + out.stats[1].possession_s);
                for e in out.events.iter().filter(|e| e.team == 0 && e.kind == EventKind::Shot) {
                    shots += 1.0;
                    xg += f64::from(e.xg);
                    dist += 105.0 - f64::from(e.at.0).min(105.0);
                    if e.flags & F_THROUGH != 0 { through += f64::from(e.xg); }
                    if e.flags & F_SET_PIECE != 0 { sp += f64::from(e.xg); }
                    if e.flags & F_TRANSITION != 0 { tr += f64::from(e.xg); }
                    if e.outcome == Outcome::Blocked { blocked += 1.0; }
                }
            }
            let m = f64::from(n as u32);
            eprintln!(
                "HUL line {line:+.1}: ARS shots {:.1} xG {:.2} xG/shot {:.3} x-dist {:.1} \
                 through xG {:.2} set-piece xG {:.2} transition xG {:.2} \
                 box entries {:.1} poss {:.2} blocked {:.2}",
                shots / m, xg / m, xg / shots, dist / shots, through / m, sp / m, tr / m, entries / m, poss / m, blocked / shots
            );
        }
        return;
    }
    if std::env::var("SHAPE").is_ok() {
        // Where Hull's outfielders stand while Arsenal have the ball near Hull's box.
        for line in [0.0, -0.7] {
            let plan = Plan { line, ..Plan::default() };
            let (mut frames, mut in_box, mut near, mut back, mut mid, mut fwd) =
                (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
            let (mut shots, mut cone) = (0.0, 0.0);
            let n = 60;
            for seed in 0..n {
                let mut inp = input(
                    team(&squads, "ARS", Plan::default()),
                    team(&squads, "HUL", plan),
                    9000 + seed,
                );
                inp.record_positions = true;
                let out = simulate(&inp, values);
                for f in &out.frames {
                    if f.ball.0 < 75.0 || !f.carrier.is_some_and(|c| c < 11) {
                        continue;
                    }
                    frames += 1.0;
                    let own = |k: usize| 105.0 - f64::from(f.players[k].0);
                    for k in 12..22 {
                        let (x, y) = (own(k), f64::from(f.players[k].1));
                        if x < 16.5 && (y - 34.0).abs() < 20.16 {
                            in_box += 1.0;
                        }
                        if x < 25.0 {
                            near += 1.0;
                        }
                    }
                    back += (12..16).map(own).sum::<f64>() / 4.0;
                    mid += (16..19).map(own).sum::<f64>() / 3.0;
                    fwd += (19..22).map(own).sum::<f64>() / 3.0;
                }
                for e in out.events.iter().filter(|e| e.team == 0 && e.kind == EventKind::Shot) {
                    let Some(f) = out.frames.iter().rev().find(|f| f.t <= e.t) else { continue };
                    let from = super::geom::Pt::new(f64::from(f.ball.0), f64::from(f.ball.1));
                    shots += 1.0;
                    cone += (12..22)
                        .filter(|&k| {
                            let p = f.players[k];
                            super::geom::Pt::new(f64::from(p.0), f64::from(p.1)).in_shot_cone(from)
                        })
                        .count() as f64;
                }
            }
            eprintln!(
                "HUL line {line:+.1}: in box {:.2} within 25 m {:.2} | back {:.1} mid {:.1} \
                 fwd {:.1} m | cone at shot {:.2} ({} frames)",
                in_box / frames, near / frames, back / frames, mid / frames, fwd / frames,
                cone / shots, frames
            );
        }
        return;
    }
    if std::env::var("WINGPROF").is_ok() {
        // What each attacking slot does on the ball: actions per match and value added
        // (v_post - v_pre) per action, by kind, in a clone 4-2-3-1 against a clone 4-3-3.
        use super::Formation::{F4231, F433};
        let clones = |formation| {
            let mut t = team(&squads, "CHE", Plan { formation, ..Plan::default() });
            for (i, p) in t.players.iter_mut().enumerate().skip(1) {
                p.skills = super::skills::Skills { height: 0.0, ..Default::default() };
                p.left_footed = i % 2 == 1;
                p.familiarity = Default::default();
            }
            t
        };
        let kinds = [
            EventKind::Pass,
            EventKind::Carry,
            EventKind::Dribble,
            EventKind::Cross,
            EventKind::Shot,
        ];
        let mut acc = BTreeMap::<&str, [(f64, f64); 5]>::new();
        let n = 300;
        // `FORM` picks the subject's shape (default 4-2-3-1).
        let me = std::env::var("FORM").ok().and_then(|f| super::Formation::parse(&f));
        let me = me.unwrap_or(F4231);
        for seed in 0..n {
            let out = simulate(&input(clones(me), clones(F433), 9000 + seed), values);
            for e in out.events.iter().filter(|e| e.team == 0) {
                let Some(k) = kinds.iter().position(|&k| k == e.kind) else { continue };
                let slot = me.slots()[usize::from(e.actor) % 11].label;
                let r = &mut acc.entry(slot).or_default()[k];
                r.0 += 1.0;
                r.1 += f64::from(e.v_post - e.v_pre);
            }
        }
        let m = f64::from(n as u32);
        for (slot, r) in &acc {
            let line: Vec<String> = r
                .iter()
                .zip(["pass", "carry", "dribble", "cross", "shot"])
                .map(|((c, v), k)| format!("{k} {:.1}/{:+.4}", c / m, v / c.max(1.0)))
                .collect();
            eprintln!("{slot:<4} {}", line.join("  "));
        }
        return;
    }
    if std::env::var("FORMDEF").is_ok() {
        // Where each side's chains start and what they are worth, by start third, plus
        // the pressure on build-up from the own third and how often it reaches the last.
        use super::Formation::F433;
        let clones = |formation| {
            let mut t = team(&squads, "CHE", Plan { formation, ..Plan::default() });
            for (i, p) in t.players.iter_mut().enumerate().skip(1) {
                p.skills = super::skills::Skills { height: 0.0, ..Default::default() };
                p.left_footed = i % 2 == 1;
                p.familiarity = Default::default();
            }
            t
        };
        let only = std::env::var("ONLY").unwrap_or_default();
        for formation in super::Formation::ALL {
            let label = formation.label();
            if !only.is_empty() && !only.split(',').any(|o| o == label) {
                continue;
            }
            // [side][third] = (chains, xg); build = (decisions, pressure sum, reach)
            let mut acc = [[(0.0_f64, 0.0_f64); 3]; 2];
            let mut build = [(0.0_f64, 0.0_f64, 0.0_f64, 0.0_f64); 2];
            let n = 300;
            for seed in 0..n {
                for home in [true, false] {
                    let (h, a) = if home {
                        (clones(formation), clones(F433))
                    } else {
                        (clones(F433), clones(formation))
                    };
                    let out = simulate(&input(h, a, 9000 + seed), values);
                    let me = if home { 0 } else { 1 };
                    let mut start: BTreeMap<u32, (usize, usize, u8)> = BTreeMap::new();
                    for e in &out.events {
                        let side = if usize::from(e.team) == me { 0 } else { 1 };
                        let third = usize::from(e.from.band().min(5)) / 2;
                        let entry = start.entry(e.chain).or_insert((side, third, 0));
                        entry.2 = entry.2.max(e.from.band());
                        if e.from.band() <= 1 && e.kind == EventKind::Pass {
                            build[side].0 += 1.0;
                            build[side].1 += f64::from(e.pressure);
                        }
                        if e.kind == EventKind::Shot {
                            acc[entry.0][entry.1].1 += f64::from(e.xg);
                        }
                    }
                    for (side, third, max) in start.values() {
                        acc[*side][*third].0 += 1.0;
                        if *third == 0 {
                            build[*side].2 += 1.0;
                            if *max >= 4 {
                                build[*side].3 += 1.0;
                            }
                        }
                    }
                }
            }
            let m = f64::from(2 * n as u32);
            for (side, who) in [(0, label), (1, "4-3-3 opp")] {
                let t: Vec<String> = acc[side]
                    .iter()
                    .zip(["own", "mid", "final"])
                    .map(|((c, x), name)| format!("{name} {:.0}/{:.2}", c / m, x / m))
                    .collect();
                let b = build[side];
                eprintln!(
                    "{label:<8} {who:<9}: chains/xG by start {}  build pressure {:.2} reach {:.2}",
                    t.join("  "),
                    b.1 / b.0.max(1.0),
                    b.3 / b.2.max(1.0)
                );
            }
        }
        return;
    }
    if std::env::var("FORMPROF").is_ok() {
        use super::engine::{F_SET_PIECE, F_TRANSITION};
        let club = std::env::var("CLUB").unwrap_or_else(|_| "CHE".into());
        let only = std::env::var("ONLY").unwrap_or_default();
        for formation in super::Formation::ALL {
            let label = formation.label();
            if !only.is_empty() && !only.split(',').any(|o| o == label) {
                continue;
            }
            let plan = Plan { formation, ..Plan::default() };
            // [poss, shots, xg, entries, crosses, pass%, sp xg, tr xg, possessions]
            let mut acc = [[0.0_f64; 9]; 2];
            let n = 300;
            let clone = |plan: Plan| {
                let mut t = team(&squads, &club, plan);
                if std::env::var("CLONES").is_ok() {
                    for (i, p) in t.players.iter_mut().enumerate().skip(1) {
                        p.skills = super::skills::Skills { height: 0.0, ..Default::default() };
                        p.left_footed = i % 2 == 1;
                    }
                }
                t
            };
            let mut roles = std::collections::BTreeMap::<&str, [f64; 2]>::new();
            for seed in 0..n {
                let out = simulate(&input(clone(plan), clone(Plan::default()), 9000 + seed), values);
                for e in out.events.iter().filter(|e| e.kind == EventKind::Shot && e.team == 0) {
                    let slot = formation.slots()[usize::from(e.actor) % 11].label;
                    let r = roles.entry(slot).or_default();
                    r[0] += 1.0;
                    r[1] += f64::from(e.xg);
                }
                let total = out.stats[0].possession_s + out.stats[1].possession_s;
                for s in 0..2 {
                    let st = &out.stats[s];
                    acc[s][0] += st.possession_s / total;
                    acc[s][1] += f64::from(st.shots);
                    acc[s][2] += st.xg;
                    acc[s][3] += f64::from(st.box_entries);
                    acc[s][4] += f64::from(st.crosses);
                    acc[s][5] += f64::from(st.completed) / f64::from(st.passes.max(1));
                    acc[s][8] += f64::from(st.possessions);
                }
                for e in out.events.iter().filter(|e| e.kind == EventKind::Shot) {
                    let s = usize::from(e.team);
                    if e.flags & F_SET_PIECE != 0 { acc[s][6] += f64::from(e.xg); }
                    if e.flags & F_TRANSITION != 0 { acc[s][7] += f64::from(e.xg); }
                }
            }
            let m = f64::from(n as u32);
            let line: Vec<String> = roles
                .iter()
                .map(|(k, v)| format!("{k} {:.1}/{:.2}", v[0] / f64::from(n as u32), v[1] / f64::from(n as u32)))
                .collect();
            eprintln!("{club} {label} shots/xG by slot: {}", line.join("  "));
            for (s, who) in [(0, label), (1, "4-3-3 opp")] {
                let a = acc[s].map(|v| v / m);
                eprintln!(
                    "{club} {who:<9}: poss {:.2} shots {:.1} xG {:.2} entries {:.1} crosses {:.1} \
                     pass% {:.2} sp {:.2} tr {:.2} possessions {:.0}",
                    a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8]
                );
            }
        }
        return;
    }
    if std::env::var("LINEPROF").is_ok() {
        // What a balanced side does against a high line: balls in behind and their worth.
        use super::engine::{F_THROUGH, F_TRANSITION};
        for line in [0.0, 0.6] {
            let plan = Plan { line, ..Plan::default() };
            let mut acc = [0.0_f64; 10];
            let n = 300;
            for seed in 0..n {
                let out = simulate(
                    &input(team(&squads, "CHE", Plan::default()), team(&squads, "CHE", plan), 9000 + seed),
                    values,
                );
                acc[9] += out.stats[0].possession_s / (out.stats[0].possession_s + out.stats[1].possession_s);
                acc[8] += f64::from(out.stats[0].offsides);
                for e in out.events.iter().filter(|e| e.team == 0) {
                    match e.kind {
                        EventKind::Pass if e.flags & F_THROUGH != 0 => {
                            acc[0] += 1.0;
                            if e.outcome == Outcome::Complete { acc[1] += 1.0; }
                        }
                        EventKind::Shot => {
                            acc[2] += 1.0;
                            acc[3] += f64::from(e.xg);
                            if e.flags & F_THROUGH != 0 { acc[4] += 1.0; acc[5] += f64::from(e.xg); }
                            if e.flags & F_TRANSITION != 0 { acc[6] += f64::from(e.xg); }
                        }
                        EventKind::Offside => acc[7] += 1.0,
                        _ => {}
                    }
                }
            }
            // Chains after a completed ball in behind: what came of them.
            let (mut balls, mut shots_after, mut xg_after, mut to_band) = (0.0, 0.0, 0.0, 0.0);
            let mut next: std::collections::BTreeMap<String, f64> = std::collections::BTreeMap::new();
            for seed in 0..n {
                let out = simulate(
                    &input(team(&squads, "CHE", Plan::default()), team(&squads, "CHE", plan), 9000 + seed),
                    values,
                );
                for (i, e) in out.events.iter().enumerate() {
                    if e.team != 0 || e.kind != EventKind::Pass || e.flags & F_THROUGH == 0
                        || e.outcome != Outcome::Complete
                    {
                        continue;
                    }
                    balls += 1.0;
                    to_band += f64::from(e.to.band());
                    let rest = out.events[i + 1..].iter().filter(|x| x.chain == e.chain);
                    if let Some(x) = out.events[i + 1..].iter().find(|x| x.chain == e.chain && x.team == 0
                        && !matches!(x.kind, EventKind::Run | EventKind::MarkLost | EventKind::Press | EventKind::Contact))
                    {
                        *next.entry(format!("{:?}/{:?}", x.kind, x.outcome)).or_default() += 1.0;
                    }
                    for x in rest.filter(|x| x.kind == EventKind::Shot && x.team == 0) {
                        shots_after += 1.0;
                        xg_after += f64::from(x.xg);
                    }
                }
            }
            let mut top: Vec<_> = next.into_iter().collect();
            top.sort_by(|a, b| b.1.total_cmp(&a.1));
            let top: Vec<String> = top.iter().take(6).map(|(k, v)| format!("{k} {:.0}%", 100.0 * v / balls)).collect();
            eprintln!(
                "opp line {line:+.1}: per completed ball in behind: band {:.2} shots {:.3} \
                 xG {:.3} | next: {}",
                to_band / balls, shots_after / balls, xg_after / balls, top.join(", ")
            );
            let a = acc.map(|v| v / f64::from(n as u32));
            eprintln!(
                "opp line {line:+.1}: through {:.1} done {:.1} \
                 | shots {:.1} xG {:.2} | through shots {:.2} xG {:.2} \
                 | transition xG {:.2} | offsides {:.1}/{:.1} | poss {:.2}",
                a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7], a[8], a[9]
            );
        }
        return;
    }
    if std::env::var("PRESSPARTS").is_ok() {
        let base = Plan::default();
        for (label, plan) in [
            ("balanced", base),
            ("line +0.6", Plan { line: 0.6, ..base }),
            ("press 0.9", Plan { press: 0.9, ..base }),
            ("cp 5 s", Plan { counter_press_s: 5.0, ..base }),
            ("high-press", style("high-press", f)),
            ("hp soft", Plan { line: 0.4, press: 0.75, counter_press_s: 4.0, ..base }),
            ("hp l.3", Plan { line: 0.3, press: 0.9, counter_press_s: 5.0, ..base }),
            ("hp l.2", Plan { line: 0.2, press: 0.85, counter_press_s: 5.0, ..base }),
        ] {
            if std::env::var("ONLY").is_ok_and(|only| !label.starts_with(only.as_str())) {
                continue;
            }
            eprintln!("CHE {label:<10} v CHE balanced: {}", run("CHE", "CHE", plan, base));
        }
        return;
    }
    if std::env::var("FORMCLONE").is_ok() {
        // The shape alone: ten identical average outfielders on each side. `STYLE` plays
        // both sides in a shipped style (balanced, high-press, low-block) and `OPPSTYLE`
        // the opponent in another.
        use super::Formation;
        let style = std::env::var("STYLE").ok().and_then(|s| Plan::style(&s));
        let style = style.unwrap_or_default();
        let opp_style = std::env::var("OPPSTYLE").ok().and_then(|s| Plan::style(&s));
        let opp_style = opp_style.unwrap_or(style);
        let clones = |formation, plan: Plan| {
            let mut t = team(&squads, "CHE", Plan { formation, ..plan });
            for (i, p) in t.players.iter_mut().enumerate().skip(1) {
                p.skills = super::skills::Skills { height: 0.0, ..Default::default() };
                p.left_footed = i % 2 == 1;
                p.familiarity = Default::default();
            }
            t
        };
        let only = std::env::var("ONLY").unwrap_or_default();
        let opp = std::env::var("OPP").ok().and_then(|o| Formation::parse(&o));
        let opp = opp.unwrap_or(Formation::F433);
        let opp_label = opp.label();
        for formation in Formation::ALL {
            let label = formation.label();
            if !only.is_empty() && !only.split(',').any(|o| o == label) {
                continue;
            }
            let (mut xf, mut xa, mut pts, mut dd) = (0.0, 0.0, 0.0, 0.0);
            let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
            for seed in 0..n {
                for home in [true, false] {
                    let (h, a) = if home {
                        (clones(formation, style), clones(opp, opp_style))
                    } else {
                        (clones(opp, opp_style), clones(formation, style))
                    };
                    let out = simulate(&input(h, a, 9000 + seed), values);
                    let (me, them) = if home { (0, 1) } else { (1, 0) };
                    xf += out.stats[me].xg;
                    xa += out.stats[them].xg;
                    dd += (out.stats[me].xg - out.stats[them].xg).powi(2);
                    pts += match out.score[me].cmp(&out.score[them]) {
                        std::cmp::Ordering::Greater => 3.0,
                        std::cmp::Ordering::Equal => 1.0,
                        std::cmp::Ordering::Less => 0.0,
                    };
                }
            }
            let m = f64::from(2 * n as u32);
            let diff = (xf - xa) / m;
            let se = ((dd / m - diff * diff) / m).sqrt();
            eprintln!(
                "clones {label:<8} v {opp_label}: xGF {:.3} xGA {:.3} diff {diff:+.3}±{se:.3} pts {:.2}",
                xf / m,
                xa / m,
                pts / m
            );
        }
        return;
    }
    if std::env::var("PARTS").is_ok() {
        let base = Plan::default();
        for (label, plan) in [
            ("balanced", base),
            ("line -0.7", Plan { line: -0.7, ..base }),
            ("press 0.2", Plan { press: 0.2, ..base }),
            ("direct +1", Plan { directness: 1, ..base }),
            ("low-block", style("low-block", f)),
            ("lb 442", Plan { formation: super::Formation::F442, line: -0.7, ..base }),
            ("lb p.2", Plan { line: -0.7, press: 0.2, ..base }),
            ("lb d+1", Plan { line: -0.7, directness: 1, ..base }),
            ("lb 4231", Plan { formation: super::Formation::F4231, line: -0.7, directness: 1, ..base }),
            ("lb p.35", Plan { line: -0.7, press: 0.35, directness: 1, ..base }),
            ("442 bal", Plan { formation: super::Formation::F442, ..base }),
        ] {
            eprintln!("HUL {label:<10} v ARS balanced: {}", run("HUL", "ARS", plan, base));
        }
        return;
    }
    for (subject, opp) in [("HUL", "ARS"), ("ARS", "HUL"), ("HUL", "CHE"), ("CHE", "HUL")] {
        for name in ["balanced", "low-block", "high-press"] {
            eprintln!("{subject} {name:<10} v {opp} balanced: {}", run(subject, opp, style(name, f), Plan::default()));
        }
    }
}

#[test]
#[ignore = "diagnostic: on-paper XI strength by club"]
fn diag_paper() {
    let squads = squads();
    let mut rows: Vec<(String, f64)> = squads
        .codes()
        .into_iter()
        .map(|code| {
            let t = team(&squads, &code, Plan::default());
            let m = t.players.iter().map(|p| f64::from(squads.player(p.id).unwrap().ability)).sum::<f64>()
                / t.players.len() as f64;
            (code, m)
        })
        .collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (code, m) in rows {
        eprintln!("{code} {m:.1}");
    }
}

/// Spec 01 §5.12 fatigue: energy left at full time by role, and the share of goals after
/// 75:00 (target 20-25% with added time), over a balanced round robin.
#[test]
#[ignore = "diagnostic: in-match fatigue by role"]
fn diag_fatigue() {
    let squads = squads();
    let values = ValueTable::cached();
    let codes = squads.codes();
    let mut by_role: BTreeMap<&str, (f64, f64)> = BTreeMap::new();
    let (mut goals, mut late) = (0.0, 0.0);
    let mut fixture = 0;
    let rounds: u32 = std::env::var("ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    for (h, home) in codes.iter().enumerate().cycle().take(codes.len() * rounds as usize) {
        for (a, away) in codes.iter().enumerate() {
            if h == a {
                continue;
            }
            fixture += 1;
            let inp = input(
                team(&squads, home, Plan::default()),
                team(&squads, away, Plan::default()),
                fixture,
            );
            let out = simulate(&inp, values);
            for (i, e) in out.energy.iter().enumerate() {
                let slot = super::Formation::F433.slots()[i % 11].label;
                let r = by_role.entry(slot).or_default();
                r.0 += f64::from(*e);
                r.1 += 1.0;
            }
            for e in out.events.iter().filter(|e| e.kind == EventKind::Goal) {
                goals += 1.0;
                if out.clock(e.t) >= 75.0 * 60.0 {
                    late += 1.0;
                }
            }
        }
    }
    let line: Vec<String> = by_role.iter().map(|(k, (s, n))| format!("{k} {:.3}", s / n)).collect();
    eprintln!("energy at full time: {}", line.join("  "));
    eprintln!("goals after 75:00 {:.3} of {goals}", late / goals);
}

/// How goals spread across matches (the 0-0 share's lever). Real PL 2024/25-2025/26:
/// total goals variance/mean 0.895, a team's goals 0.99, 0-0 5.7% at 2.84 goals. Splits
/// the engine's spread into the shape itself (identical clones), the squads' strengths,
/// house styles and in-game posture. `N` matches per arm (default 2000).
#[test]
#[ignore = "diagnostic: goal dispersion by source"]
fn diag_dispersion() {
    use rayon::prelude::*;
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    let clone = |plan: Plan| {
        let mut t = team(&squads, "CHE", plan);
        for (i, p) in t.players.iter_mut().enumerate().skip(1) {
            p.skills = super::skills::Skills { height: 0.0, ..Default::default() };
            p.left_footed = i % 2 == 1;
        }
        t
    };
    let codes = squads.codes();
    // A fixed 4 / 6 / 10 split of high press, low block and balanced, as the career's.
    let styled = |k: usize| match k % 10 {
        0 | 5 => Plan::style("high-press").unwrap(),
        1 | 4 | 8 => Plan::style("low-block").unwrap(),
        _ => Plan::default(),
    };
    let pl = |k: usize, styles: bool| {
        team(&squads, &codes[k], if styles { styled(k) } else { Plan::default() })
    };
    let pair = |m: u64| {
        let k = codes.len();
        let home = m as usize % k;
        let away = (home + 1 + (m as usize / k) % (k - 1)) % k;
        (home, away)
    };
    type Arm<'a> = (&'a str, Box<dyn Fn(u64) -> (TeamInput, TeamInput) + Sync + 'a>, bool);
    let arms: Vec<Arm> = vec![
        ("clones adapt", Box::new(|_| (clone(Plan::default()), clone(Plan::default()))), true),
        ("clones fixed", Box::new(|_| (clone(Plan::default()), clone(Plan::default()))), false),
        ("PL adapt", Box::new(|m| { let (h, a) = pair(m); (pl(h, false), pl(a, false)) }), true),
        ("PL fixed", Box::new(|m| { let (h, a) = pair(m); (pl(h, false), pl(a, false)) }), false),
        ("PL styles", Box::new(|m| { let (h, a) = pair(m); (pl(h, true), pl(a, true)) }), true),
    ];
    let mut arms = arms;
    if std::env::var("STYLES").is_ok() {
        // Every style pairing between identical players, each style in its own formation
        // or all in FORM (default the style's: low block 4-4-2).
        let form = match std::env::var("FORM").as_deref() {
            Ok("4-3-3") => Some(super::Formation::F433),
            Ok("4-4-2") => Some(super::Formation::F442),
            _ => None,
        };
        let st = move |name: &str| {
            let p = Plan::style(name).unwrap();
            form.map_or(p, |formation| Plan { formation, ..p })
        };
        arms = Vec::new();
        for (label, h, a) in [
            ("bal v bal", "balanced", "balanced"),
            ("hp v bal", "high-press", "balanced"),
            ("lb v bal", "low-block", "balanced"),
            ("hp v hp", "high-press", "high-press"),
            ("lb v lb", "low-block", "low-block"),
            ("hp v lb", "high-press", "low-block"),
        ] {
            let (hp, ap) = (st(h), st(a));
            arms.push((label, Box::new(move |_| (clone(hp), clone(ap))), true));
        }
    }
    let only = std::env::var("ONLY").unwrap_or_default();
    for (label, make, adapt) in &arms {
        if !only.is_empty() && !label.starts_with(only.as_str()) {
            continue;
        }
        let rows: Vec<[f64; 10]> = (0..n)
            .into_par_iter()
            .map(|m| {
                let (h, a) = make(m);
                let mut i = input(h, a, 20_000 + m);
                i.adapt = [*adapt; 2];
                let out = simulate(&i, values);
                // Goals while level at 0-0 and after the first goal, and minutes in each.
                let first = out
                    .events
                    .iter()
                    .find(|e| e.kind == EventKind::Goal)
                    .map_or(96.0 * 60.0, |e| out.clock(e.t));
                let end = 90.0 * 60.0 + f64::from(out.added_min[1]) * 60.0;
                [
                    f64::from(out.score[0]),
                    f64::from(out.score[1]),
                    out.stats[0].xg,
                    out.stats[1].xg,
                    f64::from(out.stats[0].possessions + out.stats[1].possessions),
                    first.min(end) / 60.0,
                    (end - first).max(0.0) / 60.0,
                    f64::from(out.score[0] + out.score[1]).max(1.0) - 1.0,
                    f64::from(out.stats[0].shots),
                    f64::from(out.stats[1].shots),
                ]
            })
            .collect();
        let m = rows.len() as f64;
        let mean = |k: usize| rows.iter().map(|r| r[k]).sum::<f64>() / m;
        let cov = |j: usize, k: usize| {
            let (mj, mk) = (mean(j), mean(k));
            rows.iter().map(|r| (r[j] - mj) * (r[k] - mk)).sum::<f64>() / m
        };
        let tot: Vec<f64> = rows.iter().map(|r| r[0] + r[1]).collect();
        let tmu = tot.iter().sum::<f64>() / m;
        let tvar = tot.iter().map(|t| (t - tmu).powi(2)).sum::<f64>() / m;
        let xtot: Vec<f64> = rows.iter().map(|r| r[2] + r[3]).collect();
        let xmu = xtot.iter().sum::<f64>() / m;
        let xsd = (xtot.iter().map(|t| (t - xmu).powi(2)).sum::<f64>() / m).sqrt();
        let nil = tot.iter().filter(|&&t| t == 0.0).count() as f64 / m;
        let draws = rows.iter().filter(|r| r[0] == r[1]).count() as f64 / m;
        let team_vm = (cov(0, 0) + cov(1, 1)) / (mean(0) + mean(1));
        let corr = cov(0, 1) / (cov(0, 0) * cov(1, 1)).sqrt();
        let xcorr = cov(2, 3) / (cov(2, 2) * cov(3, 3)).sqrt();
        let scored = rows.iter().filter(|r| r[0] + r[1] > 0.0).count() as f64;
        // Goal rate (per 90) before the first goal, and after it in matches with one.
        let before = scored / rows.iter().map(|r| r[5]).sum::<f64>() * 90.0;
        let after = rows.iter().map(|r| r[7]).sum::<f64>()
            / rows.iter().filter(|r| r[0] + r[1] > 0.0).map(|r| r[6]).sum::<f64>()
            * 90.0;
        let mut shots: Vec<f64> = rows.iter().flat_map(|r| [r[8], r[9]]).collect();
        shots.sort_by(f64::total_cmp);
        let pct = |q: f64| shots[((shots.len() - 1) as f64 * q) as usize];
        eprintln!("{label:<13} team shots P10 {} P50 {} P90 {}", pct(0.1), pct(0.5), pct(0.9));
        eprintln!(
            "{label:<13} n {m:.0} goals {tmu:.3} var/mean {:.3} team {team_vm:.3} corr {corr:+.3} \
             0-0 {nil:.4} (poisson {:.4}) draws {draws:.3} | xG sd {xsd:.3} xG corr {xcorr:+.3} poss sd {:.1} | \
             rate/90 before 1st {before:.2} after {after:.2}",
            tvar / tmu,
            (-tmu).exp(),
            cov(4, 4).sqrt(),
        );
    }
}

/// The AI clubs' kick-off plans from their drawn philosophies (spec 03 §5.9), and how a
/// scout labels them, over `SEEDS` worlds (default 5). `PHI_DUMP` prints every `phi`.
#[test]
#[ignore = "diagnostic: house plans by club"]
fn diag_house_plans() {
    use super::career::{house_formation, house_plan, philosophy};
    let squads = squads();
    let seeds: u64 = std::env::var("SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(5);
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    let (mut lines, mut presses, mut flags) = (Vec::new(), Vec::new(), [0_u32; 4]);
    for seed in 1..=seeds {
        let rng = crate::rng::WorldRng::new(seed);
        for code in squads.codes() {
            let phi = philosophy(&rng, squads.club(&code).unwrap());
            let shape = house_formation(&rng, squads.club(&code).unwrap());
            let plan = house_plan(phi, shape);
            *counts.entry(plan.approach()).or_default() += 1;
            *counts.entry(shape.label()).or_default() += 1;
            lines.push(plan.line);
            presses.push(plan.press);
            flags[0] += u32::from(plan.counter_press_s > 0.0);
            flags[1] += u32::from(plan.directness != 0);
            flags[2] += u32::from(plan.overlap_left);
            flags[3] += u32::from(plan.long_throw);
            let labels = plan.instructions.labels();
            for label in labels.iter().filter(|l| !l.is_empty()) {
                *counts.entry(label).or_default() += 1;
            }
            *counts.entry(["no instruction", "one instruction", "two", "three", "four+"]
                [labels.iter().filter(|l| !l.is_empty()).count().min(4)]).or_default() += 1;
            if std::env::var("PHI_DUMP").is_ok() {
                let p: Vec<String> = phi.iter().map(|x| format!("{x:.4}")).collect();
                println!("PHI {}", p.join(" "));
            }
            if seed == 1 {
                let p: Vec<String> = phi.iter().map(|x| format!("{x:.2}")).collect();
                let (summary, label) = (plan.summary(), plan.approach());
                eprintln!("{code} phi [{}] -> {summary} ({label})", p.join(" "));
            }
        }
    }
    let n = lines.len() as f64;
    let sd = |v: &[f64]| {
        let m = v.iter().sum::<f64>() / n;
        (m, (v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / n).sqrt())
    };
    eprintln!("{counts:?} over {n} club-worlds");
    eprintln!("line mean/sd {:?} press mean/sd {:?}", sd(&lines), sd(&presses));
    let [press, direct, overlap, throws] = flags;
    eprintln!("counter-press {press} directness≠0 {direct} overlap {overlap} long throw {throws}");
}

/// What playing men out of position costs (spec 04 §5.5, rules revision 6): Arsenal's
/// XI as the staff place it against the same XI with two pairs swapped, a winger at
/// left-back and the left-back on the left wing, then a centre-back at right-back and
/// the right-back in the middle. The last arm swaps the wide pair but keeps every
/// player's familiarity natural, which leaves only the skills each brings to the slot.
#[test]
#[ignore]
fn diag_positions() {
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
    let base = team(&squads, "ARS", Plan::default());
    let swapped = |pairs: &[(usize, usize)], natural: bool| {
        let mut t = base.clone();
        for &(a, b) in pairs {
            t.players.swap(a, b);
        }
        if natural {
            for p in &mut t.players {
                p.familiarity = Default::default();
            }
        }
        t
    };
    let arms = [
        ("as placed", base.clone()),
        ("winger at LB, LB on the wing", swapped(&[(1, 8)], false)),
        ("CB at RB, RB at CB", swapped(&[(3, 4)], false)),
        ("both swaps", swapped(&[(1, 8), (3, 4)], false)),
        ("wide swap, natural familiarity", swapped(&[(1, 8)], true)),
    ];
    for (label, side) in arms {
        let (mut xf, mut xa, mut gd, mut pts) = (0.0, 0.0, 0.0, 0.0);
        for seed in 0..n {
            for home in [true, false] {
                let opp = team(&squads, "CHE", Plan::default());
                let (h, a) = if home { (side.clone(), opp) } else { (opp, side.clone()) };
                let out = simulate(&input(h, a, 7000 + seed), values);
                let (me, them) = if home { (0, 1) } else { (1, 0) };
                xf += out.stats[me].xg;
                xa += out.stats[them].xg;
                gd += f64::from(out.score[me]) - f64::from(out.score[them]);
                pts += match out.score[me].cmp(&out.score[them]) {
                    std::cmp::Ordering::Greater => 3.0,
                    std::cmp::Ordering::Equal => 1.0,
                    std::cmp::Ordering::Less => 0.0,
                };
            }
        }
        let m = (2 * n) as f64;
        println!(
            "{label:<32} xGF {:.3} xGA {:.3} GD {:+.3} pts {:.3}",
            xf / m,
            xa / m,
            gd / m,
            pts / m
        );
    }
    let names: Vec<String> = base
        .players
        .iter()
        .zip(super::Formation::F433.positions())
        .map(|(p, pos)| format!("{} {}", pos.code(), p.name))
        .collect();
    println!("XI: {}", names.join(", "));
}

const FORMATIONS: [super::Formation; 6] = super::Formation::ALL;

/// Rules revision 7: a plan with the default roles plays the formation tables as they are,
/// and every role at every duty it allows keeps the slot on the pitch. A slot drawn for
/// another role than its family's default (a wing-back) keeps its shapes and plays that
/// role's choices, load and runs.
#[test]
fn roles_move_slots_within_the_pitch_and_defaults_change_nothing() {
    use super::{Duty, RoleId, Roles, SlotRole, tactics::Tune};
    for formation in FORMATIONS {
        let table = formation.slots_under(super::RULES);
        let plan = Plan { formation, ..Plan::default() };
        for (def, base) in plan.slots().iter().zip(table) {
            assert_eq!(
                (def.build, def.attack, def.defence, def.transition, def.recovery),
                (base.build, base.attack, base.defence, base.transition, base.recovery),
                "{} {}",
                formation.label(),
                base.label
            );
            let own = base.anchor == RoleId::default_for(base.role);
            assert_eq!(def.tune == Tune::NEUTRAL, own, "{} {}", formation.label(), base.label);
        }
        for (slot, base) in table.iter().enumerate() {
            for &role in RoleId::allowed_in(base) {
                for &duty in role.duties() {
                    let mut roles = Roles::default();
                    roles.0[slot] = Some(SlotRole { role, duty });
                    let plan = Plan { formation, roles, ..Plan::default() };
                    assert!(plan.valid(), "{} {} {}", base.label, role.code(), duty.key());
                    let def = plan.slots()[slot];
                    for (band, lane) in [def.build, def.attack, def.defence, def.transition] {
                        assert!((0.0..=5.0).contains(&band) && (0.0..=4.0).contains(&lane));
                    }
                    assert!((0.1..=1.0).contains(&def.recovery));
                    assert!((0.5..=1.6).contains(&def.tune.load), "{}", def.tune.load);
                }
            }
        }
        // A role from another family does not fit, nor a wide centre-back in a back four.
        let mut roles = Roles::default();
        roles.0[1] = Some(SlotRole { role: RoleId::CbP, duty: Duty::Mix });
        assert!(!Plan { formation, roles, ..Plan::default() }.valid());
        let mut roles = Roles::default();
        roles.0[2] = Some(SlotRole { role: RoleId::CbW, duty: Duty::Mix });
        let wide = Plan { formation, roles, ..Plan::default() }.valid();
        assert_eq!(wide, formation.back_three(), "{}", formation.label());
    }
}

#[test]
fn roles_serialise_only_when_named() {
    use super::{Duty, RoleId, SlotRole};
    let json = serde_json::to_string(&Plan::default()).expect("plan");
    assert!(!json.contains("roles"));
    let mut plan = Plan::default();
    plan.roles.0[4] = Some(SlotRole { role: RoleId::FbO, duty: Duty::Push });
    plan.roles.0[9] = Some(SlotRole { role: RoleId::StT, duty: Duty::Mix });
    let json = serde_json::to_string(&plan).expect("plan");
    assert!(json.contains("FB-O") && json.contains("push") && json.contains("ST-T"));
    let back: Plan = serde_json::from_str(&json).expect("plan back");
    assert_eq!(back, plan);
}

/// Naming a slot's default role plays the same match as naming none; an overlapping
/// full-back on Push makes the overlap run on his own flank.
#[test]
fn named_default_roles_play_the_same_match_and_fb_o_push_overlaps() {
    use super::{Duty, RoleId, SlotRole};
    let squads = squads();
    let values = ValueTable::cached();
    let play = |plan: Plan| {
        simulate(
            &input(team(&squads, "ARS", plan), team(&squads, "CHE", Plan::default()), 31),
            values,
        )
    };
    let base = play(Plan::default());
    let mut named = Plan::default();
    named.roles.0[1] = Some(SlotRole { role: RoleId::FbO, duty: Duty::Mix });
    named.roles.0[9] = Some(SlotRole { role: RoleId::StF, duty: Duty::Push });
    assert_eq!(play(named).hash, base.hash);
    let overlaps = |out: &super::MatchOutput, actor: u8| {
        out.events
            .iter()
            .filter(|e| e.kind == EventKind::Run && e.actor == actor)
            .filter(|e| e.flags & super::engine::F_RUN_OVERLAP != 0)
            .count()
    };
    assert_eq!(overlaps(&base, 4), 0);
    let mut push = Plan::default();
    push.roles.0[4] = Some(SlotRole { role: RoleId::FbO, duty: Duty::Push });
    let out = play(push);
    assert!(overlaps(&out, 4) > 0, "the right-back overlaps");
    assert_eq!(overlaps(&out, 1), 0, "the left-back does not");
}

/// Rules revision 8 adds the roles' tracking share and recovery depth relative to the slot
/// default: default plans play the revision 7 match, and a CB-P pair (tracks less, stays
/// upfield on recovery) plays it only from revision 8.
#[test]
fn tracking_and_recovery_depth_start_at_rules_8() {
    use super::{Duty, RoleId, SlotRole, engine::simulate_under};
    let squads = squads();
    let values = ValueTable::cached();
    let play = |plan: Plan, rules: u8| {
        let inp = input(team(&squads, "ARS", plan), team(&squads, "CHE", Plan::default()), 47);
        simulate_under(&inp, values, rules).hash
    };
    assert_eq!(play(Plan::default(), 7), play(Plan::default(), 8));
    let mut cbp = Plan::default();
    for slot in [2, 3] {
        cbp.roles.0[slot] = Some(SlotRole { role: RoleId::CbP, duty: Duty::Mix });
    }
    let slots = cbp.slots();
    assert!(slots[2].tune.track < 0.0 && slots[2].tune.depth < 0.0, "{:?}", slots[2].tune);
    assert_ne!(play(cbp, 7), play(cbp, 8));
    let mut hold = Plan::default();
    hold.roles.0[1] = Some(SlotRole { role: RoleId::FbH, duty: Duty::Mix });
    let tune = hold.slots()[1].tune;
    assert!(tune.track > 0.0 && tune.depth > 0.0, "{tune:?}");
}

/// Clean breaks (spec 01 §5.10): a carrier with no outfield opponent goal-side and none
/// within `CLEAR` m (default 4). Reports how often a break from each starting depth ends in
/// a shot, its xG and goals, and the carrier's lead over the nearest chaser, then the
/// through balls (passes to a runner, not overlaps) settled and in transition. `N` matches
/// of `HOME_CLUB` v `AWAY_CLUB` under rules revision `RULES` (default the current one),
/// both sides playing line `LINE` (default 0); `DUMP=k` prints the first k breaks that
/// start short of `DUMP_X` m.
#[test]
#[ignore = "diagnostic: breakaways by starting depth"]
fn diag_breakaways() {
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
    let home = std::env::var("HOME_CLUB").unwrap_or_else(|_| "ARS".into());
    let away = std::env::var("AWAY_CLUB").unwrap_or_else(|_| "CHE".into());
    const BINS: [f32; 4] = [35.0, 52.5, 70.0, 88.0];
    // (breaks, with a shot, xG, goals, seconds to the shot, shot distance) by start depth.
    let mut by_x = [[0.0f64; 6]; 3];
    // The same by the lead over the nearest chaser at the start: <8 m, 8-15, 15+.
    let mut by_lead = [[0.0f64; 6]; 3];
    // Through balls (not overlaps), settled and in transition: (tried, completed, offside,
    // passer depth, target band).
    let mut through = [[0.0f64; 5]; 2];
    let rules: Option<u8> = std::env::var("RULES").ok().and_then(|v| v.parse().ok());
    let rules = rules.unwrap_or(super::engine::RULES);
    let min_clear: f32 = std::env::var("CLEAR").ok().and_then(|v| v.parse().ok()).unwrap_or(4.0);
    let mut dump: u32 = std::env::var("DUMP").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let line: f64 = std::env::var("LINE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let dump_x: f32 = std::env::var("DUMP_X").ok().and_then(|v| v.parse().ok()).unwrap_or(105.0);
    let plan = Plan { line, ..Plan::default() };
    for seed in 0..n {
        let mut inp =
            input(team(&squads, &home, plan), team(&squads, &away, plan), 9000 + seed);
        inp.record_positions = true;
        let out = super::engine::simulate_under(&inp, values, rules);
        let shots: Vec<_> = out.events.iter().filter(|e| e.kind == EventKind::Shot).collect();
        for e in out.events.iter().filter(|e| e.kind == EventKind::Pass) {
            use super::engine::{F_OVERLAP, F_THROUGH, F_TRANSITION};
            if e.flags & F_THROUGH == 0 || e.flags & F_OVERLAP != 0 {
                continue;
            }
            let k = usize::from(e.flags & F_TRANSITION != 0);
            through[k][0] += 1.0;
            through[k][1] += f64::from(u8::from(e.outcome == Outcome::Complete));
            through[k][2] += f64::from(u8::from(e.outcome == Outcome::Offside));
            through[k][3] += f64::from(if e.team == 0 { e.at.0 } else { 105.0 - e.at.0 });
            through[k][4] += f64::from(e.to.band());
        }
        let mut busy_until = f32::MIN;
        for (f, fr) in out.frames.iter().enumerate() {
            let Some(c) = fr.carrier else { continue };
            if fr.t < busy_until {
                continue;
            }
            let s = usize::from(c) / 11;
            let own = |p: (f32, f32)| if s == 0 { p } else { (105.0 - p.0, 68.0 - p.1) };
            let ball = own(fr.ball);
            if ball.0 < BINS[0] || ball.0 >= BINS[3] {
                continue;
            }
            let opp = (1 - s) * 11;
            let outfield = (opp + 1..opp + 11).filter(|&k| fr.players[k].0 >= 0.0);
            let mut lead = f32::MAX;
            let mut clear = true;
            for k in outfield {
                let q = own(fr.players[k]);
                let d = ((q.0 - ball.0).powi(2) + (q.1 - ball.1).powi(2)).sqrt();
                if q.0 > ball.0 || d < min_clear {
                    clear = false;
                    break;
                }
                lead = lead.min(d);
            }
            if !clear {
                continue;
            }
            // The break lasts until the side loses the ball or play stops.
            let end = out.frames[f..]
                .iter()
                .find(|g| g.carrier.is_none_or(|k| usize::from(k) / 11 != s))
                .map_or(f32::MAX, |g| g.t);
            busy_until = end;
            if dump > 0 && ball.0 < dump_x {
                dump -= 1;
                let q: Vec<String> = (opp..opp + 11)
                    .map(|k| own(fr.players[k]))
                    .map(|q| format!("({:.0},{:.0})", q.0, q.1))
                    .collect();
                println!("-- t {:.1} ball ({:.0},{:.0}) opp {}", fr.t, ball.0, ball.1, q.join(" "));
                for e in out.events.iter().filter(|e| e.t >= fr.t - 0.5 && e.t <= end + 1.0) {
                    let at = own(e.at);
                    println!(
                        "   {:6.1} T{} {:?} a{} ->{:?} at ({:.0},{:.0}) {:?} xg {:.3} fl {}",
                        e.t, e.team, e.kind, e.actor, e.target, at.0, at.1, e.outcome, e.xg,
                        e.flags
                    );
                }
            }
            let shot = shots
                .iter()
                .find(|e| usize::from(e.team) == s && e.t >= fr.t && e.t <= end + 1.0);
            let bx = BINS.iter().take_while(|&&b| ball.0 >= b).count() - 1;
            let bl = if lead < 8.0 { 0 } else if lead < 15.0 { 1 } else { 2 };
            for row in [&mut by_x[bx], &mut by_lead[bl]] {
                row[0] += 1.0;
                if let Some(e) = shot {
                    let at = own(e.at);
                    row[1] += 1.0;
                    row[2] += f64::from(e.xg);
                    row[3] += f64::from(u8::from(e.outcome == Outcome::Goal));
                    row[4] += f64::from(e.t - fr.t);
                    row[5] += f64::from(((105.0 - at.0).powi(2) + (34.0 - at.1).powi(2)).sqrt());
                }
            }
        }
    }
    let m = n as f64;
    let show = |name: String, r: &[f64; 6]| {
        let k = r[1].max(1.0);
        println!(
            "{name:<14} breaks/match {:.2}  shot {:.0}%  xG/break {:.3}  xG/shot {:.3}  \
             goals/break {:.3}  {:.1} s to shot from {:.1} m",
            r[0] / m,
            100.0 * r[1] / r[0].max(1.0),
            r[2] / r[0].max(1.0),
            r[2] / k,
            r[3] / r[0].max(1.0),
            r[4] / k,
            r[5] / k
        );
    };
    for (b, r) in by_x.iter().enumerate() {
        show(format!("from {:.0}-{:.0} m", BINS[b], BINS[b + 1]), r);
    }
    for (b, r) in by_lead.iter().enumerate() {
        show(["lead <8 m", "lead 8-15 m", "lead 15+ m"][b].to_string(), r);
    }
    for (k, r) in through.iter().enumerate() {
        println!(
            "through balls {}: {:.2}/match, completed {:.0}%, offside {:.0}%, from {:.1} m, \
             to band {:.2}",
            ["settled", "transition"][k],
            r[0] / m,
            100.0 * r[1] / r[0].max(1.0),
            100.0 * r[2] / r[0].max(1.0),
            r[3] / r[0].max(1.0),
            r[4] / r[0].max(1.0)
        );
    }
}

/// Rules revision 9 changes movement in behind for every plan: runs attack the space past
/// the line, their markers sprint after them, and a carrier with nobody goal-side runs on.
/// Revisions 7 and 8 still play the same default match.
#[test]
fn movement_in_behind_starts_at_rules_9() {
    use super::engine::simulate_under;
    let squads = squads();
    let values = ValueTable::cached();
    let play = |rules: u8| {
        let inp = input(
            team(&squads, "ARS", Plan::default()),
            team(&squads, "CHE", Plan::default()),
            47,
        );
        simulate_under(&inp, values, rules).hash
    };
    assert_eq!(play(7), play(8));
    assert_ne!(play(8), play(9));
}

/// Rules revision 10 drives breaks into the box and makes fewer runs in behind, so matches
/// change from it; T10's counter makes more counter runs from it, not fewer.
#[test]
fn breaks_driven_home_start_at_rules_10() {
    use super::Instructions;
    use super::engine::simulate_under;
    let squads = squads();
    let values = ValueTable::cached();
    let play = |rules: u8| {
        let inp = input(
            team(&squads, "ARS", Plan::default()),
            team(&squads, "CHE", Plan::default()),
            47,
        );
        simulate_under(&inp, values, rules).hash
    };
    assert_ne!(play(9), play(10));
    let share =
        |counter: i8| Instructions { counter, ..Instructions::default() }.counter_run_share();
    assert!(share(-1) < share(0) && share(0) < share(1));
}

/// Rules revision 11 slides the defending block toward the ball as a unit (spec 01
/// §5.10): with the ball by the left touchline the right-back tucks in, where before he
/// held his flank. Matches change from it.
#[test]
fn the_block_slides_as_a_unit_from_rules_11() {
    use super::engine::simulate_under;
    use super::geom::Pt;
    use super::tactics::{Phase, target_under};
    let plan = Plan::default();
    let slots = plan.slots();
    let rb = slots.iter().find(|s| s.label == "RB").expect("right-back");
    let ball = Pt::new(60.0, 4.0);
    let at = |rules: u8| target_under(rb, &plan, Phase::Defence, ball, rules);
    assert!(at(11).y < at(10).y - 5.0, "{:?} {:?}", at(10), at(11));
    assert_eq!(at(11).x, at(10).x);
    let squads = squads();
    let values = ValueTable::cached();
    let play = |rules: u8| {
        let home = team(&squads, "ARS", Plan::default());
        let inp = input(home, team(&squads, "CHE", Plan::default()), 47);
        simulate_under(&inp, values, rules).hash
    };
    assert_ne!(play(10), play(11));
}

/// Rules 12 adds third-man runs into a dragged defender's zone; revision 11 matches keep
/// replaying without them.
#[test]
fn third_man_runs_start_at_rules_12() {
    use super::engine::simulate_under;
    let squads = squads();
    let values = ValueTable::cached();
    let play = |rules: u8, marking: i8| {
        let mut plan = Plan::default();
        plan.instructions.marking = marking;
        let home = team(&squads, "ARS", Plan::default());
        let inp = input(home, team(&squads, "CHE", plan), 47);
        simulate_under(&inp, values, rules).hash
    };
    assert_ne!(play(11, 1), play(12, 1));
    assert_ne!(play(11, 0), play(12, 0));
    assert_eq!(play(12, 1), play(12, 1));
}

/// Rules 13 prices a shot clean through; revision 12 matches keep replaying without it.
#[test]
fn clean_shots_start_at_rules_13() {
    use super::engine::simulate_under;
    let squads = squads();
    let values = ValueTable::cached();
    let play = |rules: u8| {
        let home = team(&squads, "ARS", Plan::default());
        let inp = input(home, team(&squads, "CHE", Plan::default()), 47);
        simulate_under(&inp, values, rules).hash
    };
    assert_ne!(play(12), play(13));
}

/// Counters against the home side after it loses the ball in open play, by where it lost
/// it and, between halfway and 75 m, by its rest defence (outfielders goal-side of the
/// ball; spec 01 §5.10): the opponent's shots and xG in the next 15 s while it keeps the
/// ball. `ARM` picks the home roles: base, fbo (full-backs FB-O on Push), hold (FB-H),
/// push (centre-mids on Push), cbp (CB-P), allin (fbo + push + CB-P on Push), safe (FB-H
/// and CM-C on Hold). `HOME_CLUB` and `AWAY_CLUB` pick the sides (ARS v CHE). `N`
/// matches (default 400); `DUMP=k` prints the first k chains after a midfield loss with
/// four or fewer behind the ball. It also splits both sides' shots by kind and gives the
/// xG within 6 s of an open-play cross. `RULES` picks the rules revision (default current).
#[test]
#[ignore = "diagnostic: counters by turnover spot and rest defence"]
fn diag_counters() {
    use super::{Duty, RoleId, Roles, SlotRole};
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
    let arm = std::env::var("ARM").unwrap_or_else(|_| "base".into());
    let mut dump: u32 = std::env::var("DUMP").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut roles = Roles::default();
    let mut set = |slots: &[usize], role, duty| {
        for &k in slots {
            roles.0[k] = Some(SlotRole { role, duty });
        }
    };
    match arm.as_str() {
        "fbo" => set(&[1, 4], RoleId::FbO, Duty::Push),
        "hold" => set(&[1, 4], RoleId::FbH, Duty::Mix),
        "push" => set(&[6, 7], RoleId::CmB, Duty::Push),
        "cbp" => set(&[2, 3], RoleId::CbP, Duty::Mix),
        "allin" => {
            set(&[1, 4], RoleId::FbO, Duty::Push);
            set(&[6, 7], RoleId::CmB, Duty::Push);
            set(&[2, 3], RoleId::CbP, Duty::Push);
        }
        "safe" => {
            set(&[1, 4], RoleId::FbH, Duty::Hold);
            set(&[6, 7], RoleId::CmC, Duty::Hold);
        }
        _ => {}
    }
    let rules: Option<u8> = std::env::var("RULES").ok().and_then(|v| v.parse().ok());
    let rules = rules.unwrap_or(super::engine::RULES);
    let formation = std::env::var("FORM").ok().and_then(|f| super::Formation::parse(&f));
    let formation = formation.unwrap_or_default();
    let plan = Plan { formation, roles, ..Plan::default() };
    let home = std::env::var("HOME_CLUB").unwrap_or_else(|_| "ARS".into());
    let away = std::env::var("AWAY_CLUB").unwrap_or_else(|_| "CHE".into());
    let mut pts = 0.0;
    // Their shots by kind: set piece, counter (transition), open-play header, rebound,
    // settled inside the box, settled from outside; (shots, xG). And possession seconds.
    let mut kinds = [[(0.0, 0.0); 6]; 2];
    // Open-play crosses by either side and the xG of the crossing side's shots within 6 s
    // in the same chain; the same for cut-backs is not separable, so all crosses.
    let (mut crosses, mut cross_xg, mut cross_goals) = (0.0, 0.0, 0.0);
    let mut poss = [0.0; 2];
    const BINS: [f32; 6] = [0.0, 20.0, 35.0, 52.5, 65.0, 80.0];
    // (turnovers, shots, xG) by rest defence (midfield losses) and by spot.
    let mut by_rest = [(0.0, 0.0, 0.0); 11];
    let mut by_spot = [(0.0, 0.0, 0.0); 6];
    // Midfield losses by the opponent's men at least 5 m upfield of the ball (its outlets).
    let mut by_outlets = [(0.0, 0.0, 0.0); 11];
    let (mut xf, mut xa) = (0.0, 0.0);
    for seed in 0..n {
        let mut inp = input(
            team(&squads, &home, plan),
            team(&squads, &away, Plan::default()),
            9000 + seed,
        );
        inp.record_positions = true;
        let out = super::engine::simulate_under(&inp, values, rules);
        pts += match out.score[0].cmp(&out.score[1]) {
            std::cmp::Ordering::Greater => 3.0,
            std::cmp::Ordering::Equal => 1.0,
            std::cmp::Ordering::Less => 0.0,
        };
        xf += out.stats[0].xg;
        xa += out.stats[1].xg;
        poss[0] += out.stats[0].possession_s;
        poss[1] += out.stats[1].possession_s;
        for e in out.events.iter().filter(|e| e.kind == EventKind::Shot) {
            use super::engine::{F_HEADER, F_REBOUND, F_SET_PIECE, F_TRANSITION};
            let from_goal = if e.team == 1 { e.at.0 } else { 105.0 - e.at.0 };
            let k = if e.flags & F_SET_PIECE != 0 {
                0
            } else if e.flags & F_TRANSITION != 0 {
                1
            } else if e.flags & F_HEADER != 0 {
                2
            } else if e.flags & F_REBOUND != 0 {
                3
            } else if from_goal <= 16.5 && (e.at.1 - 34.0).abs() <= 20.16 {
                4
            } else {
                5
            };
            kinds[usize::from(e.team)][k].0 += 1.0;
            kinds[usize::from(e.team)][k].1 += f64::from(e.xg);
        }
        let shots: Vec<_> = out.events.iter().filter(|e| e.kind == EventKind::Shot).collect();
        for c in out.events.iter().filter(|e| e.kind == EventKind::Cross) {
            if c.flags & super::engine::F_SET_PIECE != 0 {
                continue;
            }
            crosses += 1.0;
            for e in &shots {
                if e.chain == c.chain && e.team == c.team && e.t >= c.t && e.t <= c.t + 6.0 {
                    cross_xg += f64::from(e.xg);
                    cross_goals += f64::from(u8::from(e.outcome == Outcome::Goal));
                }
            }
        }
        let restarts: Vec<f32> = out
            .events
            .iter()
            .filter(|e| {
                matches!(
                    e.kind,
                    EventKind::ThrowIn
                        | EventKind::GoalKick
                        | EventKind::Corner
                        | EventKind::FreeKick
                        | EventKind::KickOff
                        | EventKind::Penalty
                )
            })
            .map(|e| e.t)
            .collect();
        let mut prev: Option<usize> = None;
        for (f, fr) in out.frames.iter().enumerate() {
            let side = fr.carrier.map(|c| usize::from(c) / 11);
            let live = !restarts.iter().any(|&t| (t - fr.t).abs() < 1.0);
            if let (Some(0), Some(1), true) = (prev, side, live) {
                let bx = fr.ball.0;
                let on = |k: usize| fr.players[k].0 >= 0.0;
                let rest = (1..11).filter(|&k| on(k) && fr.players[k].0 < bx).count();
                let t0 = fr.t;
                let end = out.frames[f..]
                    .iter()
                    .find(|g| g.carrier.is_some_and(|c| c < 11))
                    .map_or(f32::MAX, |g| g.t)
                    .min(t0 + 15.0);
                let (mut s, mut x) = (0.0, 0.0);
                for e in &shots {
                    if e.team == 1 && e.t >= t0 && e.t <= end {
                        s += 1.0;
                        x += f64::from(e.xg);
                    }
                }
                let midfield = bx > 52.5 && bx < 75.0;
                if dump > 0 && midfield && rest <= 4 {
                    dump -= 1;
                    let xs = |r: std::ops::Range<usize>| {
                        r.map(|k| format!("{:.0}", fr.players[k].0)).collect::<Vec<_>>().join(" ")
                    };
                    println!(
                        "-- t {t0:.1} ball ({:.0},{:.0}) home x [{}] away x [{}]",
                        fr.ball.0,
                        fr.ball.1,
                        xs(1..11),
                        xs(12..22)
                    );
                    for e in out.events.iter().filter(|e| e.t >= t0 - 0.5 && e.t <= end + 0.5) {
                        println!(
                            "   {:6.1} T{} {:?} a{} ->{:?} at ({:.0},{:.0}) {:?} xg {:.3} fl {}",
                            e.t, e.team, e.kind, e.actor, e.target, e.at.0, e.at.1, e.outcome,
                            e.xg, e.flags
                        );
                    }
                }
                let spot = BINS.iter().take_while(|&&b| bx >= b).count() - 1;
                let outlets = (12..22).filter(|&k| on(k) && fr.players[k].0 < bx - 5.0).count();
                if midfield {
                    by_outlets[outlets].0 += 1.0;
                    by_outlets[outlets].1 += s;
                    by_outlets[outlets].2 += x;
                }
                let rest_bin = midfield.then_some(&mut by_rest[rest]);
                for b in [&mut by_spot[spot]].into_iter().chain(rest_bin) {
                    b.0 += 1.0;
                    b.1 += s;
                    b.2 += x;
                }
            }
            if side.is_some() {
                prev = side;
            }
        }
    }
    let m = n as f64;
    println!(
        "{home} ({arm}) v {away}: xGF {:.3} xGA {:.3} points {:.3} per match",
        xf / m,
        xa / m,
        pts / m
    );
    println!("possession share {:.3}", poss[0] / (poss[0] + poss[1]));
    println!(
        "open-play crosses {:.1} per match, xG within 6 s {:.4} and goals {:.4} per cross",
        crosses / m,
        cross_xg / crosses.max(1.0),
        cross_goals / crosses.max(1.0)
    );
    let names = ["set piece", "counter", "header", "rebound", "settled, box", "settled, outside"];
    for (side, who) in [(0, "our"), (1, "their")] {
        for (name, (n, x)) in names.iter().zip(kinds[side]) {
            println!("{who:<5} {name:<17} shots {:.2}  xG {:.3} per match", n / m, x / m);
        }
    }
    let total: f64 = by_spot.iter().map(|b| b.0).sum();
    println!("open-play losses per match {:.1}", total / m);
    let show = |label: String, b: (f64, f64, f64)| {
        if b.0 > 0.0 {
            println!(
                "{label:<16} share {:5.1}%  shots/loss {:.4}  xG/loss {:.4}  xG/match {:.4}",
                100.0 * b.0 / total,
                b.1 / b.0,
                b.2 / b.0,
                b.2 / m
            );
        }
    };
    for (k, b) in by_spot.iter().enumerate() {
        show(format!("lost at {:>4}+ m", BINS[k]), *b);
    }
    for (r, b) in by_rest.iter().enumerate() {
        show(format!("midfield, {r} back"), *b);
    }
    for (r, b) in by_outlets.iter().enumerate() {
        show(format!("midfield, {r} outlets"), *b);
    }
}

/// Switches of play (a completed pass from one flank lane to the other side of the middle,
/// beyond our first band, as the experiment harness counts them) against passes that reach
/// a wide lane from the middle or along the same flank: the receiver's space when the ball
/// arrives (nearest opponent, opponents within 10 m), how fast it closes (1.5 s later),
/// and the xG his side makes in the next 12 s. Spec 03 T9's switch needs an isolated
/// winger; spec 01 §5.10's block shift decides whether there is one.
/// `N=400 RULES=10 HOME_CLUB=ARS AWAY_CLUB=CHE`.
#[test]
#[ignore = "diagnostic: switches of play"]
fn diag_switches() {
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
    let home = std::env::var("HOME_CLUB").unwrap_or_else(|_| "ARS".into());
    let away = std::env::var("AWAY_CLUB").unwrap_or_else(|_| "CHE".into());
    let rules: Option<u8> = std::env::var("RULES").ok().and_then(|v| v.parse().ok());
    let rules = rules.unwrap_or(super::engine::RULES);
    // Per group: (passes, nearest at reception, within 10 m, nearest 1.5 s on, xG in 12 s,
    // with a shot in 12 s, pass length).
    let names = ["switch", "middle to wide", "same flank to wide"];
    let mut acc = [[0.0f64; 7]; 3];
    // `MARKING=-1|0|1` sets both sides' T17 marking.
    let marking: i8 = std::env::var("MARKING").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut plan = Plan::default();
    plan.instructions.marking = marking;
    for seed in 0..n {
        let mut inp = input(team(&squads, &home, plan), team(&squads, &away, plan), 9000 + seed);
        inp.record_positions = true;
        let out = super::engine::simulate_under(&inp, values, rules);
        let shots: Vec<_> = out.events.iter().filter(|e| e.kind == EventKind::Shot).collect();
        for e in out.events.iter().filter(|e| e.kind == EventKind::Pass) {
            if e.outcome != Outcome::Complete || e.from.band() < 2 {
                continue;
            }
            let Some(j) = e.target else { continue };
            let (fl, tl) = (e.from.lane(), e.to.lane());
            let wide_to = tl == 0 || tl == 4;
            let group = if fl <= 1 && tl >= 3 || fl >= 3 && tl <= 1 {
                if !wide_to {
                    continue;
                }
                0
            } else if wide_to && fl == 2 {
                1
            } else if wide_to && (fl <= 1 && tl == 0 || fl >= 3 && tl == 4) {
                2
            } else {
                continue;
            };
            let s = usize::from(e.team);
            let Some(f) = out.frames.iter().position(|g| g.t >= e.t && g.carrier == Some(j))
            else {
                continue;
            };
            let fr = &out.frames[f];
            let opp = (1 - s) * 11;
            let near = |g: &super::engine::Frame| {
                let r = g.players[usize::from(j)];
                let mut d1 = f32::MAX;
                let mut within = 0.0;
                for k in opp + 1..opp + 11 {
                    let q = g.players[k];
                    if q.0 < 0.0 {
                        continue;
                    }
                    let d = ((q.0 - r.0).powi(2) + (q.1 - r.1).powi(2)).sqrt();
                    d1 = d1.min(d);
                    if d < 10.0 {
                        within += 1.0;
                    }
                }
                (f64::from(d1), within)
            };
            let (d1, within) = near(fr);
            let later = out.frames[f..].iter().find(|g| g.t >= fr.t + 1.5).unwrap_or(fr);
            let (d2, _) = near(later);
            let xg: f64 = shots
                .iter()
                .filter(|x| usize::from(x.team) == s && x.t >= e.t && x.t <= e.t + 12.0)
                .map(|x| f64::from(x.xg))
                .sum();
            let a = &mut acc[group];
            a[0] += 1.0;
            a[1] += d1;
            a[2] += within;
            a[3] += d2;
            a[4] += xg;
            a[5] += f64::from(u8::from(xg > 0.0));
            let from = e.at;
            let to = fr.ball;
            a[6] += f64::from(((to.0 - from.0).powi(2) + (to.1 - from.1).powi(2)).sqrt());
        }
    }
    println!("rules {rules}, {n} matches, {home} v {away} (both sides), marking {marking}");
    for (g, a) in acc.iter().enumerate() {
        let c = a[0].max(1.0);
        println!(
            "{:20} /match {:5.2}  len {:4.1} m  nearest {:4.1} m  within 10 m {:4.2}  \
             nearest +1.5 s {:4.1} m  xG 12 s {:.4}  shot {:.3}",
            names[g], a[0] / n as f64, a[6] / c, a[1] / c, a[2] / c, a[3] / c, a[4] / c,
            a[5] / c
        );
    }
}

/// Shots clean through (rules 13's `CLEAN_SHOT`): with no outfield opponent goal-side of
/// the shooter, against all shots and those inside 20 m. `N` matches of ARS v CHE.
#[test]
#[ignore = "diagnostic: clean-through shots"]
fn diag_clean_shots() {
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(200);
    // [shots, xg, goals, dist] for: all open-play, clean (nobody goal-side), clean & d<20
    let mut t = [[0.0f64; 4]; 3];
    for seed in 0..n {
        let mut inp = input(
            team(&squads, "ARS", Plan::default()),
            team(&squads, "CHE", Plan::default()),
            9000 + seed,
        );
        inp.record_positions = true;
        let out = super::engine::simulate(&inp, values);
        for e in out.events.iter().filter(|e| e.kind == EventKind::Shot) {
            let s = usize::from(e.team);
            let own = |p: (f32, f32)| if s == 0 { p } else { (105.0 - p.0, 68.0 - p.1) };
            let at = own(e.at);
            let Some(fr) = out.frames.iter().rev().find(|f| f.t <= e.t) else { continue };
            let opp = (1 - s) * 11;
            let clean = (opp + 1..opp + 11)
                .filter(|&k| fr.players[k].0 >= 0.0)
                .all(|k| own(fr.players[k]).0 < at.0);
            let d = (((105.0 - at.0).powi(2) + (34.0 - at.1).powi(2)) as f64).sqrt();
            let g = f64::from(u8::from(e.outcome == Outcome::Goal));
            let rows: &[usize] = match (clean, d < 20.0) {
                (true, true) => &[0, 1, 2],
                (true, false) => &[0, 1],
                _ => &[0],
            };
            for &r in rows {
                t[r][0] += 1.0;
                t[r][1] += f64::from(e.xg);
                t[r][2] += g;
                t[r][3] += d;
            }
        }
    }
    let nm = n as f64;
    for (name, r) in ["all", "clean", "clean <20m"].iter().zip(t) {
        println!(
            "{name:<12} shots/match {:.2}  xG/shot {:.3}  goals/shot {:.3}  dist {:.1}",
            r[0] / nm, r[1] / r[0], r[2] / r[0], r[3] / r[0]
        );
    }
}

#[test]
fn domestic_environment_starts_at_14_and_leaves_the_english_engine_alone() {
    let squads = squads();
    let values = ValueTable::cached();
    let mut game = input(
        team(&squads, "ARS", Plan::default()),
        team(&squads, "CHE", Plan::default()),
        47,
    );
    let play = |game: &MatchInput, rules| super::engine::simulate_under(game, values, rules).hash;
    assert_eq!(play(&game, 13), play(&game, 14));
    game.teams[0].team = crate::TeamId(401);
    assert_eq!(play(&game, 13), play(&game, 14));
    game.teams[1].team = crate::TeamId(402);
    assert_ne!(play(&game, 13), play(&game, 14));
}

/// The level-tie lever is the nations' lower divisions' alone: no top division, English
/// division or older rules revision has it, and it takes the same share of the odds of
/// scoring from a shot in each.
#[test]
fn only_the_nations_lower_divisions_shoot_less_while_level() {
    let squads = squads();
    let side = |id: u64| {
        let mut team = team(&squads, "ARS", Plan::default());
        team.team = crate::TeamId(id);
        team
    };
    let at = |home: u64, away: u64, division: u8, rules: u8| {
        let mut game = input(side(home), side(away), 1);
        game.division = division;
        super::engine::Environment::shots(&game, rules)
    };
    let latest = super::engine::DISCIPLINE_RULES;
    let mut edges = Vec::new();
    for pack in [crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::TURKEY, crate::ITALY] {
        let clubs = crate::league_clubs(pack).unwrap();
        let (a, b) = (clubs[0].id.0, clubs[1].id.0);
        let (_, level, open) = at(a, b, 1, latest);
        assert_eq!(level, open, "{pack}");
        for division in [2, 3] {
            let (home, level, open) = at(a, b, division, latest);
            assert!(((level - open).exp() - (-0.35f64).exp()).abs() < 1e-12, "{pack} {division}");
            assert!(home > 0.0 && open > 0.0);
            edges.push((home, open));
            let (_, level, open) = at(a, b, division, 13);
            assert_eq!(level, open);
        }
    }
    // Ten divisions, each with its own fit.
    edges.sort_by(|a, b| a.partial_cmp(b).unwrap());
    edges.dedup();
    assert_eq!(edges.len(), 10);
    for division in 1..=3 {
        let (_, level, open) = at(101, 102, division, super::engine::ENVIRONMENT_RULES);
        assert_eq!(level, open);
    }
}

/// What one player in one slot is worth to the engine: ARS's XI against CHE over paired
/// seeds, with the slot `SLOT` (default 2, a centre-back in 4-3-3) filled by each listed
/// player id (`IDS`, comma-separated). Checks the staff's slot cost against the engine.
#[test]
#[ignore]
fn diag_slot_value() {
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
    let slot: usize = std::env::var("SLOT").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
    let ids: Vec<u64> = std::env::var("IDS")
        .unwrap_or_else(|_| "10207,10209,10219".into())
        .split(',')
        .filter_map(|v| v.parse().ok())
        .collect();
    let base = team(&squads, "ARS", Plan::default());
    let pos = super::Formation::F433.positions()[slot];
    let names: Vec<String> = base.players.iter()
        .zip(super::Formation::F433.positions())
        .map(|(p, pos)| format!("{} {} {}", pos.code(), p.id.0, p.name))
        .collect();
    println!("XI: {}", names.join(", "));
    let picked = &squads.players[&base.players[slot].id];
    let picked_profile = crate::positions::profile(&squads.rng, picked);
    let mut arms = vec![(format!("as picked ({} {}, ability {}, {:.0}%, fit {:+.2})",
        picked.id.0, picked.name, picked.ability, 100.0 * picked_profile.familiarity.at(pos),
        super::skills::slot_fit(&super::Skills::derive_under(&squads.rng, picked, super::RULES), pos, picked_profile.primary)),
        base.clone())];
    for id in ids {
        let player = &squads.players[&crate::PersonId(id)];
        let mut side = base.clone();
        side.players[slot] = super::career::player_input_under(&squads.rng, player, 1.0, super::RULES);
        let profile = crate::positions::profile(&squads.rng, player);
        let skills = super::Skills::derive_under(&squads.rng, player, super::RULES);
        arms.push((
            format!("{} {} (ability {}, {:.0}% at {}, fit {:+.2})", id, player.name, player.ability,
                100.0 * profile.familiarity.at(pos), pos.code(),
                super::skills::slot_fit(&skills, pos, profile.primary)),
            side,
        ));
    }
    for (label, side) in arms {
        let (mut xf, mut xa, mut pts) = (0.0, 0.0, 0.0);
        for seed in 0..n {
            for home in [true, false] {
                let opp = team(&squads, "CHE", Plan::default());
                let (h, a) = if home { (side.clone(), opp) } else { (opp, side.clone()) };
                let out = simulate(&input(h, a, 7000 + seed), values);
                let (me, them) = if home { (0, 1) } else { (1, 0) };
                xf += out.stats[me].xg;
                xa += out.stats[them].xg;
                pts += match out.score[me].cmp(&out.score[them]) {
                    std::cmp::Ordering::Greater => 3.0,
                    std::cmp::Ordering::Equal => 1.0,
                    std::cmp::Ordering::Less => 0.0,
                };
            }
        }
        let m = (2 * n) as f64;
        println!("{label:<52} xGF {:.3} xGA {:.3} pts {:.3}", xf / m, xa / m, pts / m);
    }
}

/// Rules revision 16's staff read a player's skills in a slot: with ARS's generated
/// squad they field a back four of defenders, where revision 14's picks (familiarity
/// only) put a winger at centre-back and a striker at right-back.
#[test]
fn the_staff_play_defenders_in_defence_from_rules_16() {
    let squads = squads();
    let club = squads.club("ARS").expect("club");
    let squad: Vec<&crate::Player> =
        squads.players.values().filter(|p| p.team == club).collect();
    let pick = |rules: u8| {
        super::career::best_xi(&squads.rng, &squad, super::Formation::F433, rules, |p| {
            crate::engine::latent(p.ability)
        })
    };
    let back_four = |xi: &[crate::PersonId]| -> Vec<crate::Position> {
        let chosen: Vec<&crate::Player> = xi.iter().map(|id| &squads.players[id]).collect();
        let slots = super::career::arrange_under(&squads.rng, &chosen, super::Formation::F433, 16);
        slots[1..5].iter().map(|id| squads.players[id].position).collect()
    };
    assert!(back_four(&pick(14)).iter().any(|&p| p != crate::Position::Defender));
    assert!(back_four(&pick(16)).iter().all(|&p| p == crate::Position::Defender));
    for player in &squad {
        let profile = crate::positions::profile(&squads.rng, player);
        let skills = super::Skills::derive_under(&squads.rng, player, 16);
        assert_eq!(super::skills::slot_fit(&skills, profile.primary, profile.primary), 0.0);
    }
}

/// Each club's staff XI under revision 14's slot cost against revision 16's, each
/// against the same opponents over paired seeds (`N`, default 100 per club): what reading
/// skills in a slot is worth on the pitch.
#[test]
#[ignore]
fn diag_selection_rules() {
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(100);
    let side = |code: &str, rules: u8| {
        let club = squads.club(code).expect("club");
        let mut squad: Vec<&crate::Player> =
            squads.players.values().filter(|p| p.team == club).collect();
        squad.sort_by(|a, b| b.ability.cmp(&a.ability).then(a.id.cmp(&b.id)));
        let plan = Plan::default();
        let xi = super::career::best_xi(&squads.rng, &squad, plan.formation, rules, |p| {
            crate::engine::latent(p.ability)
        });
        let chosen: Vec<&crate::Player> = squad.iter().copied().filter(|p| xi.contains(&p.id)).collect();
        let slots = super::career::arrange_under(&squads.rng, &chosen, plan.formation, super::RULES);
        let mut t = team(&squads, code, plan);
        t.players = slots.iter()
            .map(|id| super::career::player_input_under(&squads.rng, &squads.players[id], 1.0, super::RULES))
            .collect();
        (t, xi)
    };
    let codes: Vec<String> = squads.clubs.values().map(|c| c.code.clone()).collect();
    let (mut changed, mut gain, mut xga) = (0, 0.0, 0.0);
    for (k, code) in codes.iter().enumerate() {
        let (old, old_xi) = side(code, 14);
        let (new, new_xi) = side(code, 16);
        if old_xi.iter().collect::<std::collections::BTreeSet<_>>()
            == new_xi.iter().collect::<std::collections::BTreeSet<_>>()
        {
            continue;
        }
        changed += 1;
        let describe = |t: &TeamInput| t.players.iter().zip(super::Formation::F433.positions())
            .map(|(p, pos)| {
                let pl = &squads.players[&p.id];
                let primary = crate::positions::profile(&squads.rng, pl).primary;
                format!("{}:{}({}{})", pos.code(), pl.name.split(' ').last().unwrap_or(""), primary.code(), pl.ability)
            })
            .collect::<Vec<_>>()
            .join(" ");
        if std::env::var("SHOW").is_ok() {
            println!("{code} r14: {}\n{code} r16: {}", describe(&old), describe(&new));
        }
        let opp = team(&squads, &codes[(k + 1) % codes.len()], Plan::default());
        let (mut pts, mut xa) = ([0.0; 2], [0.0; 2]);
        for (arm, mine) in [old, new].into_iter().enumerate() {
            for seed in 0..n {
                for home in [true, false] {
                    let (h, a) = if home { (mine.clone(), opp.clone()) } else { (opp.clone(), mine.clone()) };
                    let out = simulate(&input(h, a, 9000 + seed), values);
                    let (me, them) = if home { (0, 1) } else { (1, 0) };
                    xa[arm] += out.stats[them].xg;
                    pts[arm] += match out.score[me].cmp(&out.score[them]) {
                        std::cmp::Ordering::Greater => 3.0,
                        std::cmp::Ordering::Equal => 1.0,
                        std::cmp::Ordering::Less => 0.0,
                    };
                }
            }
        }
        let m = (2 * n) as f64;
        println!("{code}: pts {:.3} -> {:.3}, xGA {:.3} -> {:.3}", pts[0] / m, pts[1] / m, xa[0] / m, xa[1] / m);
        gain += (pts[1] - pts[0]) / m;
        xga += (xa[1] - xa[0]) / m;
    }
    println!("{changed} of {} XIs changed; mean points {:+.3}, xGA {:+.3} a match",
        codes.len(), gain / f64::from(changed.max(1)), xga / f64::from(changed.max(1)));
}

/// Rules revision 17 changes only the inputs (`career::match_input` adds each player's
/// confidence shift): with no shift the engine plays exactly as at 16.
#[test]
fn rules_17_without_a_shift_plays_as_16() {
    let squads = squads();
    let values = ValueTable::cached();
    for fixture in 0..3 {
        let match_input = input(
            team(&squads, "ARS", Plan::default()),
            team(&squads, "CHE", Plan::default()),
            8100 + fixture,
        );
        let at = |rules| {
            let out = super::engine::simulate_under(&match_input, values, rules);
            serde_json::to_string(&out).expect("output serialises")
        };
        assert_eq!(at(16), at(super::engine::MORALE_RULES));
    }
}

#[test]
fn rules_18_change_only_tier_two_including_playoffs() {
    let squads = squads();
    let values = ValueTable::cached();
    for id in [100, 20_000, 29_000, 30_000] {
        let mut game = input(
            team(&squads, "ARS", Plan::default()),
            team(&squads, "CHE", Plan::default()),
            id,
        );
        game.division = crate::league::tier_of(crate::EventId(id));
        let at = |rules| {
            let out = super::engine::simulate_under(&game, values, rules);
            serde_json::to_vec(&out).unwrap()
        };
        assert_eq!(at(17) != at(18), matches!(id, 20_000 | 29_000), "fixture {id}");
    }
}

/// Spec 04 §5.13's paired validation of confidence's execution effect: a side with
/// every player at `C = +1` against the same side at `C = −1`, over paired seeds against
/// the next club (`N` seeds a club, default 40, home and away), must differ by at most
/// 0.12 goals a match. `PRESSURE` sets the trait (default 0, the largest shift: ±0.10 z).
#[test]
#[ignore]
fn diag_confidence() {
    let squads = squads();
    let values = ValueTable::cached();
    let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(40);
    let pressure: f64 = std::env::var("PRESSURE").ok().and_then(|v| v.parse().ok()).unwrap_or(0.0);
    let codes: Vec<String> = squads.clubs.values().map(|c| c.code.clone()).collect();
    let shifted = |code: &str, confidence: f64| {
        let mut side = team(&squads, code, Plan::default());
        let z = crate::morale::exec_shift(confidence, pressure);
        for player in side.players.iter_mut().chain(side.bench.iter_mut()) {
            player.skills.shift_execution(z);
        }
        side
    };
    // [arm][goals for, goals against, xG for, shots for, points]
    let mut sums = [[0.0; 5]; 2];
    let mut diffs = Vec::new();
    for (k, code) in codes.iter().enumerate() {
        let opp = team(&squads, &codes[(k + 1) % codes.len()], Plan::default());
        let mut club = [0.0; 2];
        for (arm, confidence) in [1.0, -1.0].into_iter().enumerate() {
            let mine = shifted(code, confidence);
            for seed in 0..n {
                for home in [true, false] {
                    let pair = (mine.clone(), opp.clone());
                    let (h, a) = if home { pair } else { (pair.1, pair.0) };
                    let out = super::engine::simulate_under(&input(h, a, 9500 + seed), values, 17);
                    let (me, them) = if home { (0, 1) } else { (1, 0) };
                    let points = match out.score[me].cmp(&out.score[them]) {
                        std::cmp::Ordering::Greater => 3.0,
                        std::cmp::Ordering::Equal => 1.0,
                        std::cmp::Ordering::Less => 0.0,
                    };
                    let row = [
                        f64::from(out.score[me]),
                        f64::from(out.score[them]),
                        out.stats[me].xg,
                        out.stats[me].shots as f64,
                        points,
                    ];
                    for (sum, value) in sums[arm].iter_mut().zip(row) {
                        *sum += value;
                    }
                    club[arm] += row[0] - row[1];
                }
            }
        }
        diffs.push((club[0] - club[1]) / (2 * n) as f64);
    }
    let m = (codes.len() as u64 * 2 * n) as f64;
    let names = ["goals for", "goals against", "xG for", "shots for", "points"];
    println!("pressure {pressure}: shift {:+.3} z", crate::morale::exec_shift(1.0, pressure));
    for (k, name) in names.iter().enumerate() {
        println!("{name:<14} C=+1 {:.3}  C=-1 {:.3}  diff {:+.3}", sums[0][k] / m, sums[1][k] / m,
            (sums[0][k] - sums[1][k]) / m);
    }
    let mean = diffs.iter().sum::<f64>() / diffs.len() as f64;
    let var = diffs.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / (diffs.len() - 1) as f64;
    let sd = var.sqrt();
    println!("goal difference a match {mean:+.3} (club spread sd {sd:.3}, se {:.3})",
        sd / (diffs.len() as f64).sqrt());
}
