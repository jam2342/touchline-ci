//! Detailed playing positions and position familiarity (spec 04 §5.5).
//!
//! Every player has a primary position and a familiarity in `[0, 1]` for each of the
//! fifteen positions EA's ratings use (spec 04 counts sixteen; EA's current set has
//! fifteen, and M3 seeds from it). The primary is 1.0, listed alternates 0.85-0.95, and
//! the rest come from the adjacency prior `Adj` (CB↔RB 0.55, CM↔DM 0.75, LW↔RW 0.7,
//! ST↔AM 0.6, ...).
//!
//! Generated squads carry no stored positions: they are derived from the world seed and
//! the player's place in the generated squad, like footedness. A club's eighteen
//! outfielders are built around its house shape (spec 03 §5.9), the starters' positions
//! first and cover after them, so the staff can field the shape and a manager who changes
//! it finds players out of position. M3's imported players will store their own.

use serde::{Deserialize, Serialize};

use crate::{
    Player, Position, TeamId,
    rng::{Stream, WorldRng},
    v2::{Formation, career::house_formation},
};

/// Spec 04's subsystem for generated positions and its draws: the club's list for a unit
/// and each player's alternates.
const POSITIONS: u16 = 0x0406;
const SQUAD_LIST: u16 = 1;
const ALTERNATES: u16 = 2;
/// Not a draw the game uses: it tells one world's stream from another's in `LISTS`.
const FINGERPRINT: u16 = 3;
/// Engine penalty on positional skills (`def_pos`, `off_ball`) per unit of missing
/// familiarity, spec 04 §5.5.
pub const FAMILIARITY_PENALTY: f64 = 0.25;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum Pos {
    GK,
    RB,
    CB,
    LB,
    RWB,
    LWB,
    DM,
    CM,
    RM,
    LM,
    AM,
    RW,
    LW,
    CF,
    ST,
}

use Pos::*;

pub const ALL: [Pos; 15] = [GK, RB, CB, LB, RWB, LWB, DM, CM, RM, LM, AM, RW, LW, CF, ST];

impl Pos {
    pub fn code(self) -> &'static str {
        match self {
            GK => "GK",
            RB => "RB",
            CB => "CB",
            LB => "LB",
            RWB => "RWB",
            LWB => "LWB",
            DM => "DM",
            CM => "CM",
            RM => "RM",
            LM => "LM",
            AM => "AM",
            RW => "RW",
            LW => "LW",
            CF => "CF",
            ST => "ST",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let upper = text.trim().to_ascii_uppercase();
        let text = match upper.as_str() {
            "CDM" => "DM",
            "CAM" => "AM",
            other => other,
        };
        ALL.into_iter().find(|pos| pos.code() == text)
    }

    /// The squad unit the position belongs to (the M1 position).
    pub fn unit(self) -> Position {
        match self {
            GK => Position::Goalkeeper,
            RB | CB | LB | RWB | LWB => Position::Defender,
            DM | CM | RM | LM | AM => Position::Midfielder,
            RW | LW | CF | ST => Position::Forward,
        }
    }

    /// Plays down the left flank (the side a left-footer is most natural on).
    pub fn left_side(self) -> bool {
        matches!(self, LB | LWB | LM)
    }

    pub fn right_side(self) -> bool {
        matches!(self, RB | RWB | RM)
    }

    pub(crate) fn index(self) -> usize {
        self as usize
    }
}

/// The adjacency prior `Adj[pos, pos']` (spec 04 §5.5): how much of a position a player
/// brings from another he knows. Symmetric; outfield pairs not listed are 0.25, and
/// keepers and outfielders do not cross over.
pub fn adjacency(a: Pos, b: Pos) -> f64 {
    if a == b {
        return 1.0;
    }
    if a == GK || b == GK {
        return 0.05;
    }
    PAIRS
        .iter()
        .find(|&&(x, y, _)| (x, y) == (a, b) || (y, x) == (a, b))
        .map_or(0.25, |&(_, _, f)| f)
}

const PAIRS: &[(Pos, Pos, f64)] = &[
    (RB, LB, 0.70),
    (RB, RWB, 0.80),
    (LB, LWB, 0.80),
    (RB, LWB, 0.55),
    (LB, RWB, 0.55),
    (RWB, LWB, 0.70),
    (CB, RB, 0.55),
    (CB, LB, 0.55),
    (CB, RWB, 0.35),
    (CB, LWB, 0.35),
    (CB, DM, 0.55),
    (RB, DM, 0.35),
    (LB, DM, 0.35),
    (RB, RM, 0.50),
    (LB, LM, 0.50),
    (RWB, RM, 0.75),
    (LWB, LM, 0.75),
    (RWB, RW, 0.50),
    (LWB, LW, 0.50),
    (DM, CM, 0.75),
    (DM, AM, 0.40),
    (DM, RM, 0.30),
    (DM, LM, 0.30),
    (CM, AM, 0.70),
    (CM, RM, 0.55),
    (CM, LM, 0.55),
    (CM, CF, 0.35),
    (RM, LM, 0.70),
    (RM, RW, 0.80),
    (LM, LW, 0.80),
    (RM, LW, 0.55),
    (LM, RW, 0.55),
    (AM, RM, 0.50),
    (AM, LM, 0.50),
    (AM, RW, 0.60),
    (AM, LW, 0.60),
    (AM, CF, 0.75),
    (AM, ST, 0.60),
    (RW, LW, 0.70),
    (RW, CF, 0.55),
    (LW, CF, 0.55),
    (RW, ST, 0.50),
    (LW, ST, 0.50),
    (CF, ST, 0.80),
];

/// The positions a player of each primary most often also plays, most common first
/// (the candidates for listed alternates).
fn alternates(primary: Pos) -> &'static [Pos] {
    match primary {
        GK => &[],
        RB => &[RWB, LB, CB, RM],
        LB => &[LWB, RB, CB, LM],
        CB => &[DM, RB, LB],
        RWB => &[RB, RM, LWB],
        LWB => &[LB, LM, RWB],
        DM => &[CM, CB],
        CM => &[DM, AM, RM, LM],
        AM => &[CM, CF, LW, RW],
        RM => &[RW, RWB, CM, LM],
        LM => &[LW, LWB, CM, RM],
        RW => &[LW, RM, AM, ST],
        LW => &[RW, LM, AM, ST],
        CF => &[ST, AM, RW, LW],
        ST => &[CF, LW, RW],
    }
}

/// Familiarity with each position, `[0, 1]`. The default knows every position, so
/// inputs without positions (headless tests, saves before revision 6) pay nothing.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Familiarity(pub [f64; 15]);

impl Default for Familiarity {
    fn default() -> Self {
        Self([1.0; 15])
    }
}

impl Familiarity {
    pub fn at(&self, pos: Pos) -> f64 {
        self.0[pos.index()]
    }

    pub fn is_natural(&self) -> bool {
        self.0.iter().all(|&f| f >= 1.0)
    }

    /// The best familiarity among some positions.
    pub fn best(&self, positions: &[Pos]) -> f64 {
        positions.iter().map(|&pos| self.at(pos)).fold(0.0, f64::max)
    }
}

/// A player's positions: the primary and his familiarity everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Profile {
    pub primary: Pos,
    pub familiarity: Familiarity,
}

impl Profile {
    fn natural(primary: Pos) -> Self {
        let mut fam = [0.0; 15];
        for pos in ALL {
            fam[pos.index()] = adjacency(primary, pos);
        }
        Self { primary, familiarity: Familiarity(fam) }
    }

    /// A player whose positions are listed by a source (spec 04 §5.5: EA's positions seed
    /// familiarity): the primary at 1, each listed alternate at its level (0.85-0.95,
    /// best first), and the adjacency prior everywhere else.
    pub fn listed(primary: Pos, alternates: &[(Pos, f64)]) -> Self {
        let mut profile = Self::natural(primary);
        for &(pos, level) in alternates {
            let fam = &mut profile.familiarity.0[pos.index()];
            *fam = fam.max(level.clamp(0.0, 1.0));
        }
        profile
    }

    /// Positions he plays well (familiarity ≥ 0.85), best first, after the primary.
    pub fn alternates(&self) -> Vec<Pos> {
        let mut known: Vec<Pos> = ALL
            .into_iter()
            .filter(|&pos| pos != self.primary && self.familiarity.at(pos) >= 0.85)
            .collect();
        known.sort_by(|a, b| {
            self.familiarity.at(*b).total_cmp(&self.familiarity.at(*a)).then(a.cmp(b))
        });
        known
    }

    /// "LB" or "LB (LWB, RB)".
    pub fn label(&self) -> String {
        let alternates = self.alternates();
        if alternates.is_empty() {
            return self.primary.code().to_string();
        }
        let list: Vec<&str> = alternates.iter().map(|pos| pos.code()).collect();
        format!("{} ({})", self.primary.code(), list.join(", "))
    }
}

/// The players' first index in a generated squad for each unit, and its size there.
fn unit_span(unit: Position) -> (u64, u64) {
    match unit {
        Position::Goalkeeper => (0, 3),
        Position::Defender => (3, 6),
        Position::Midfielder => (9, 6),
        Position::Forward => (15, 6),
    }
}

/// The generated squad's positions for a unit, starters for the house shape first and
/// cover after them: (starters, cover). The last cover place is drawn from a few.
fn unit_list(formation: Formation, unit: Position) -> (&'static [Pos], &'static [Pos]) {
    match (unit, formation) {
        (Position::Goalkeeper, _) => (&[GK], &[GK, GK]),
        (Position::Defender, f) if f.back_three() => (&[CB, CB, CB, LWB, RWB], &[]),
        (Position::Defender, _) => (&[CB, CB, LB, RB], &[CB]),
        (Position::Midfielder, Formation::F433) => (&[DM, CM, CM], &[CM, AM]),
        (Position::Midfielder, Formation::F4231) => (&[DM, CM, AM], &[DM, CM]),
        (Position::Midfielder, Formation::F442) => (&[LM, CM, CM, RM], &[CM]),
        (Position::Forward, Formation::F433) => (&[LW, ST, RW], &[ST]),
        (Position::Forward, Formation::F4231) => (&[LW, ST, RW], &[ST]),
        (Position::Forward, Formation::F442) => (&[ST, ST], &[ST, CF]),
        (Position::Midfielder, Formation::F343) => (&[DM, CM], &[CM, CM]),
        (Position::Midfielder, Formation::F352 | Formation::F532) => (&[DM, CM, CM], &[CM]),
        (Position::Forward, Formation::F343) => (&[LW, ST, RW], &[ST]),
        (Position::Forward, Formation::F352 | Formation::F532) => (&[ST, ST], &[ST, CF]),
    }
}

/// The drawn last places of a unit's cover, by the house shape.
fn flex(formation: Formation, unit: Position) -> &'static [Pos] {
    match (unit, formation) {
        (Position::Goalkeeper, _) => &[GK],
        (Position::Defender, f) if f.back_three() => &[CB, RWB, LWB, RB, LB],
        (Position::Defender, _) => &[RB, LB, RB, LB, RWB, LWB],
        (Position::Midfielder, Formation::F433) => &[DM, CM, RM, LM],
        (Position::Midfielder, Formation::F4231) => &[AM, CM, RM, LM],
        (Position::Midfielder, Formation::F442) => &[DM, LM, RM, AM],
        (Position::Forward, Formation::F433) => &[LW, RW, CF],
        (Position::Forward, Formation::F4231) => &[LW, RW, CF],
        (Position::Forward, Formation::F442) => &[LW, RW, CF],
        (Position::Midfielder, Formation::F343) => &[DM, CM, AM, RM, LM],
        (Position::Midfielder, Formation::F352 | Formation::F532) => &[DM, CM, AM],
        (Position::Forward, Formation::F343) => &[LW, RW, CF],
        (Position::Forward, Formation::F352 | Formation::F532) => &[LW, RW, CF],
    }
}

/// Shuffle `list` in place with draws from `ordinal` on.
fn shuffle(list: &mut [Pos], stream: Stream, ordinal: &mut u32) {
    for k in (1..list.len()).rev() {
        let j = stream.below(*ordinal, k + 1);
        *ordinal += 1;
        list.swap(k, j);
    }
}

thread_local! {
    /// Generated players' profiles by world, player, unit and first club, which are all
    /// `profile` reads. The staff ask for one for every player in every slot they weigh,
    /// and drawing it means drawing the club's house shape and unit list again.
    static PROFILES: std::cell::RefCell<std::collections::HashMap<(u64, u64, u64, u64), Profile>> =
        Default::default();
}

/// A club's positions for one unit of its generated squad, in squad order (the order
/// of the unit's ability depth, best first on average).
fn squad_positions(rng: &WorldRng, team: TeamId, unit: Position) -> Vec<Pos> {
    let formation = house_formation(rng, team);
    let (starters, cover) = unit_list(formation, unit);
    let (_, size) = unit_span(unit);
    let stream = rng.stream(POSITIONS, team.0, unit_span(unit).0, SQUAD_LIST);
    let mut ordinal = 0;
    let mut first: Vec<Pos> = starters.to_vec();
    let mut rest: Vec<Pos> = cover.to_vec();
    let pool = flex(formation, unit);
    while first.len() + rest.len() < size as usize {
        rest.push(pool[stream.below(ordinal, pool.len())]);
        ordinal += 1;
    }
    shuffle(&mut first, stream, &mut ordinal);
    shuffle(&mut rest, stream, &mut ordinal);
    // One club in four has a starter's position among its cover and the reverse.
    if stream.unit(ordinal) < 0.25 && !first.is_empty() && !rest.is_empty() {
        let a = stream.below(ordinal + 1, first.len());
        let b = stream.below(ordinal + 2, rest.len());
        std::mem::swap(&mut first[a], &mut rest[b]);
    }
    first.extend(rest);
    first.truncate(size as usize);
    first
}

/// The player's positions (spec 04 §5.5). A seeded player's are stored. A generated
/// player has his primary from the club's squad list, up to two listed alternates at
/// 0.85-0.95, and the adjacency prior elsewhere.
pub(crate) fn profile(rng: &WorldRng, player: &Player) -> Profile {
    if let Some(seeded) = &player.seeded {
        return Profile { primary: seeded.primary, familiarity: seeded.familiarity };
    }
    let world = rng.stream(POSITIONS, u64::MAX, 0, FINGERPRINT).draw(0);
    let key = (world, player.id.0, unit_span(player.position).0, player.origin().0);
    if let Some(profile) = PROFILES.with_borrow(|profiles| profiles.get(&key).copied()) {
        return profile;
    }
    let profile = generated_profile(rng, player);
    PROFILES.with_borrow_mut(|profiles| {
        // Calibration runs many worlds: start again before the memo grows large.
        if profiles.len() >= 1 << 14 {
            profiles.clear();
        }
        profiles.insert(key, profile);
    });
    profile
}

fn generated_profile(rng: &WorldRng, player: &Player) -> Profile {
    let (start, size) = unit_span(player.position);
    let index = (player.id.0 % 100).checked_sub(1 + start).filter(|&i| i < size);
    let primary = match index {
        Some(i) => squad_positions(rng, player.origin(), player.position)[i as usize],
        // Outside the generated layout: the unit's commonest position.
        None => match player.position {
            Position::Goalkeeper => GK,
            Position::Defender => CB,
            Position::Midfielder => CM,
            Position::Forward => ST,
        },
    };
    let mut profile = Profile::natural(primary);
    let stream = rng.stream(POSITIONS, player.id.0, 0, ALTERNATES);
    let roll = stream.unit(0);
    let count = if roll < 0.35 {
        0
    } else if roll < 0.8 {
        1
    } else {
        2
    };
    let mut pool: Vec<Pos> = alternates(primary).to_vec();
    for k in 0..count {
        if pool.is_empty() {
            break;
        }
        // The commoner alternates are likelier: weights n, n-1, ..., 1.
        let n = pool.len();
        let total = n * (n + 1) / 2;
        let mut pick = stream.below(1 + 2 * k, total);
        let mut chosen = 0;
        for (j, weight) in (1..=n).rev().enumerate() {
            if pick < weight {
                chosen = j;
                break;
            }
            pick -= weight;
        }
        let pos = pool.remove(chosen);
        let level = 0.85 + 0.10 * stream.unit(2 + 2 * k);
        let fam = &mut profile.familiarity.0[pos.index()];
        *fam = fam.max(level);
    }
    profile
}

/// Left-footed (rules revision 6): flank players mostly kick with the foot of their
/// flank, wide forwards often with the other (inverted), everyone else one in five.
/// Before revision 6 one player in four, whatever his position. A seeded player kicks
/// with his stored foot.
pub(crate) fn left_footed(rng: &WorldRng, player: &Player, rules: u8) -> bool {
    if let Some(seeded) = &player.seeded {
        return seeded.attributes.foot == crate::attributes::Foot::Left;
    }
    let draw = rng.draw(0x0405, player.id.0, 1, 2, 0);
    if rules < 6 {
        return draw >> 62 == 0;
    }
    let share = left_foot_share(profile(rng, player).primary);
    ((draw >> 11) as f64 / (1_u64 << 53) as f64) < share
}

/// The share of players at a position who are left-footed.
pub(crate) fn left_foot_share(pos: Pos) -> f64 {
    match pos {
        LB | LWB | LM => 0.8,
        RB | RWB | RM => 0.08,
        LW | RW => 0.35,
        _ => 0.2,
    }
}

/// Positional skill penalty for playing at `familiarity` (spec 04 §5.5: `def_pos` and
/// `off_ball` effective z −0.25·(1−Fam)).
pub fn penalty(familiarity: f64) -> f64 {
    FAMILIARITY_PENALTY * (1.0 - familiarity.clamp(0.0, 1.0))
}

/// The best way to place players in slots: `score[slot][player]`, more slots than
/// players not allowed. Returns the player for each slot, maximising the total
/// (Hungarian method; ties go to the earlier player).
pub(crate) fn assign(score: &[Vec<f64>]) -> Vec<usize> {
    let n = score.len();
    if n == 0 {
        return Vec::new();
    }
    let m = score[0].len();
    assert!(m >= n, "at least as many players as slots");
    // Minimise cost = -score; potentials u (slots), v (players); 1-based with 0 as a
    // dummy column.
    let inf = f64::INFINITY;
    let mut u = vec![0.0; n + 1];
    let mut v = vec![0.0; m + 1];
    let mut way = vec![0_usize; m + 1];
    let mut owner = vec![0_usize; m + 1];
    for i in 1..=n {
        owner[0] = i;
        let mut j0 = 0;
        let mut min = vec![inf; m + 1];
        let mut used = vec![false; m + 1];
        loop {
            used[j0] = true;
            let i0 = owner[j0];
            let mut delta = inf;
            let mut j1 = 0;
            for j in 1..=m {
                if used[j] {
                    continue;
                }
                let cost = -score[i0 - 1][j - 1] - u[i0] - v[j];
                if cost < min[j] - 1e-12 {
                    min[j] = cost;
                    way[j] = j0;
                }
                if min[j] < delta - 1e-12 {
                    delta = min[j];
                    j1 = j;
                }
            }
            for j in 0..=m {
                if used[j] {
                    u[owner[j]] += delta;
                    v[j] -= delta;
                } else {
                    min[j] -= delta;
                }
            }
            j0 = j1;
            if owner[j0] == 0 {
                break;
            }
        }
        loop {
            let j1 = way[j0];
            owner[j0] = owner[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }
    let mut picked = vec![0; n];
    for j in 1..=m {
        if owner[j] != 0 {
            picked[owner[j] - 1] = j - 1;
        }
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacency_is_symmetric_and_bounded() {
        for a in ALL {
            for b in ALL {
                let f = adjacency(a, b);
                assert_eq!(f, adjacency(b, a), "{a:?} {b:?}");
                assert!((0.0..=1.0).contains(&f));
            }
        }
        assert_eq!(adjacency(CB, RB), 0.55);
        assert_eq!(adjacency(CM, DM), 0.75);
        assert_eq!(adjacency(LW, RW), 0.7);
        assert_eq!(adjacency(ST, AM), 0.6);
    }

    #[test]
    fn codes_round_trip() {
        for pos in ALL {
            assert_eq!(Pos::parse(pos.code()), Some(pos));
        }
        assert_eq!(Pos::parse("cdm"), Some(DM));
    }

    #[test]
    fn assignment_finds_the_best_total() {
        // Greedy would put player 0 in slot 0 (3) and leave slot 1 with 0: total 3.
        let score = vec![vec![3.0, 2.0, 0.0], vec![2.9, 0.0, 0.0]];
        let picked = assign(&score);
        assert_eq!(picked, vec![1, 0]);
        let total: f64 = picked.iter().enumerate().map(|(i, &j)| score[i][j]).sum();
        assert!((total - 4.9).abs() < 1e-9);
    }

    #[test]
    fn assignment_matches_brute_force() {
        let rng = WorldRng::new(7);
        let stream = rng.stream(1, 2, 3, 4);
        for case in 0..40_u32 {
            let n = 1 + (case % 5) as usize;
            let m = n + (case % 3) as usize;
            let score: Vec<Vec<f64>> = (0..n)
                .map(|i| (0..m).map(|j| stream.unit(case * 100 + (i * m + j) as u32)).collect())
                .collect();
            let picked = assign(&score);
            let total: f64 = picked.iter().enumerate().map(|(i, &j)| score[i][j]).sum();
            let mut best = f64::MIN;
            let mut perm: Vec<usize> = (0..m).collect();
            permute(&mut perm, 0, n, &mut |p| {
                let t: f64 = (0..n).map(|i| score[i][p[i]]).sum();
                best = best.max(t);
            });
            assert!((total - best).abs() < 1e-9, "case {case}: {total} vs {best}");
        }
    }

    fn permute(p: &mut Vec<usize>, k: usize, n: usize, visit: &mut dyn FnMut(&[usize])) {
        if k == n {
            visit(p);
            return;
        }
        for i in k..p.len() {
            p.swap(k, i);
            permute(p, k + 1, n, visit);
            p.swap(k, i);
        }
    }
}
