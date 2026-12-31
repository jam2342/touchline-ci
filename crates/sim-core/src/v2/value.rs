//! State value `V` (spec 01 §5.18): the discounted next-goal value of an engine state to
//! the team in possession, in goal units, with goals terminal at ±1.
//!
//! The M2 table has an open-play part indexed by ball cell (own frame), attacking
//! transition, carrier pressure and defenders goal-side of the ball, plus small restart
//! tables. Spec 01 Phase A (a historical anchor from Wyscout/StatsBomb) needs datasets
//! that are not in the repository yet, so the slice starts from a hand-written xT-shaped
//! prior and runs Phase B: neutral reference rollouts, discounted returns and damped,
//! shrunk updates (`sim-cli v2 fit-value`). The fitted table ships in
//! `data/v2_value.json` and its id is stamped on every match.

use serde::{Deserialize, Serialize};

use super::geom::{Cell, Pt};

pub const OPEN: usize = 30 * 2 * 3 * 4;
pub const CORNER: usize = OPEN;
pub const PENALTY: usize = OPEN + 1;
pub const GOAL_KICK: usize = OPEN + 2;
pub const KICK_OFF: usize = OPEN + 3;
pub const FREE_KICK: usize = OPEN + 4;
pub const THROW_IN: usize = FREE_KICK + 30;
pub const LEN: usize = THROW_IN + 30;
/// Discount horizon in ball-in-play seconds (spec 01 §5.18: T = 120 s).
pub const HORIZON_S: f64 = 120.0;

const SHIPPED: &str = include_str!("../../../../data/v2_value.json");

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ValueTable {
    pub id: String,
    pub iteration: u32,
    pub matches: u32,
    pub v: Vec<f32>,
}

pub fn open_index(cell: Cell, transition: bool, pressure: u8, ahead: u8) -> usize {
    let bucket = match ahead {
        0 => 0,
        1..=2 => 1,
        3..=4 => 2,
        _ => 3,
    };
    ((cell.0 as usize * 2 + usize::from(transition)) * 3 + pressure.min(2) as usize) * 4 + bucket
}

impl ValueTable {
    /// The shipped table, or the prior when none has been fitted yet.
    pub fn shipped() -> Self {
        serde_json::from_str::<Self>(SHIPPED)
            .ok()
            .filter(|table| table.v.len() == LEN)
            .unwrap_or_else(Self::prior)
    }

    /// The shipped table, parsed once per process.
    pub fn cached() -> &'static Self {
        static TABLE: std::sync::OnceLock<ValueTable> = std::sync::OnceLock::new();
        TABLE.get_or_init(Self::shipped)
    }

    pub fn get(&self, index: usize) -> f64 {
        f64::from(self.v[index])
    }

    /// xT-shaped prior: value rises toward the opponent's goal and falls near one's own;
    /// pressure lowers it, transitions and fewer defenders goal-side raise it.
    pub fn prior() -> Self {
        let mut v = vec![0.0_f32; LEN];
        for cell in 0..30_u8 {
            let c = Cell(cell);
            let centre = Pt::grid(f64::from(c.band()), f64::from(c.lane()));
            let attack = 0.30 * libm::exp(-centre.goal_dist() / 12.0) + 0.012;
            let danger = 0.02 * libm::exp(-centre.mirror().goal_dist() / 10.0);
            for transition in [false, true] {
                for pressure in 0..3_u8 {
                    for ahead in [0_u8, 1, 3, 5] {
                        // Few defenders goal-side matters less deep in the box, where
                        // there is little room behind them.
                        let free: f64 = [1.8, 1.3, 1.0, 0.85][open_index(c, false, 0, ahead) % 4];
                        let mult = if c.band() == 5 { free.min(1.2) } else { free }
                            * if transition { 1.2 } else { 1.0 }
                            * (1.0 - 0.12 * f64::from(pressure));
                        let value = attack * mult - danger * (1.0 + 0.3 * f64::from(pressure));
                        v[open_index(c, transition, pressure, ahead)] = value as f32;
                    }
                }
            }
            v[FREE_KICK + cell as usize] = (attack * 1.2) as f32;
            v[THROW_IN + cell as usize] = (attack * 0.9 - danger) as f32;
        }
        v[CORNER] = 0.035;
        v[PENALTY] = 0.76;
        v[GOAL_KICK] = 0.0;
        v[KICK_OFF] = 0.0;
        Self { id: "prior-v0".into(), iteration: 0, matches: 0, v }
    }

    /// One Phase B update from rollout returns `(index, G)`: per-state means shrunk
    /// toward the cell-level mean (n0 = 200), then a damped step from the current table.
    pub fn update(&self, samples: &[(u32, f32)], matches: u32) -> (Self, f64) {
        let mut sum = vec![0.0_f64; LEN];
        let mut n = vec![0.0_f64; LEN];
        for &(index, g) in samples {
            sum[index as usize] += f64::from(g);
            n[index as usize] += 1.0;
        }
        // Parent: the same cell and transition flag, pooled over pressure and defenders.
        let mut parent = vec![0.0_f64; 60];
        let mut parent_n = vec![0.0_f64; 60];
        for index in 0..OPEN {
            parent[index / 12] += sum[index];
            parent_n[index / 12] += n[index];
        }
        const N0: f64 = 200.0;
        let mut v = self.v.clone();
        let mut max_delta = 0.0_f64;
        for index in 0..LEN {
            let prior = if index < OPEN {
                let p = index / 12;
                (parent[p] + N0 * self.get(index)) / (parent_n[p] + N0)
            } else {
                self.get(index)
            };
            let hat = (sum[index] + N0 * prior) / (n[index] + N0);
            let next = 0.5 * self.get(index) + 0.5 * hat;
            max_delta = max_delta.max((next - self.get(index)).abs());
            v[index] = next as f32;
        }
        let id = format!("phase-b-{}-{}", self.iteration + 1, hash(&v));
        (
            Self { id, iteration: self.iteration + 1, matches: self.matches + matches, v },
            max_delta,
        )
    }
}

fn hash(values: &[f32]) -> String {
    let bytes: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
    format!("{:08x}", xxhash_rust::xxh3::xxh3_64(&bytes) as u32)
}
