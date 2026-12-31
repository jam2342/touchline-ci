//! Agents, clauses and medicals (market model 4, `planning/m5-market-plan.md`, step T5):
//! the parts of a deal that are neither the fee nor the wage. Every draw is keyed by the
//! player, his agent or his contract, so nothing here needs saving.

use crate::fmath::Exact as _;
use super::{RESALE, SUB_MARKET};
use crate::PersonId;
use crate::rng::WorldRng;

/// An agent's number, his character and what he does with it.
pub(crate) const AGENT_OF: u16 = 13;
pub(crate) const CHARACTER: u16 = 14;
/// A deal's leak, sell-on and medical, and a contract's release clause.
pub(crate) const LEAK: u16 = 15;
pub(crate) const SELL_ON: u16 = 16;
pub(crate) const MEDICAL: u16 = 17;
pub(crate) const RELEASE: u16 = 18;

/// How many agents work here: about one for every five or six professionals (spec 06
/// §5.10). The first few have most of the clients.
pub const AGENTS: u64 = 320;

/// A player's agent. Each trait runs from 0 to 1 and is hidden from the manager.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Agent {
    pub number: u64,
    pub greed: f64,
    pub loyalty: f64,
    pub honesty: f64,
    pub aggression: f64,
}

/// The agent who speaks for `person`.
pub(crate) fn agent(rng: &WorldRng, person: PersonId) -> Agent {
    let unit = rng.stream(SUB_MARKET, person.0, 0, AGENT_OF).unit(0);
    let number = ((unit * unit * AGENTS as f64) as u64).min(AGENTS - 1);
    let draws = rng.stream(SUB_MARKET, number, 0, CHARACTER);
    // The middle of three uniforms is Beta(2, 2).
    let nature = |k: u32| {
        let mut three = [draws.unit(3 * k), draws.unit(3 * k + 1), draws.unit(3 * k + 2)];
        three.sort_by(f64::total_cmp);
        three[1]
    };
    Agent { number, greed: nature(0), loyalty: nature(1), honesty: nature(2), aggression: nature(3) }
}

impl Agent {
    /// His fee from the buying club, as a share of everything the contract pays: 4% to 14%.
    /// Spec 06 §5.10's 3% to 10% (*prior*) gave 5% of all fees over four seasons; this gives
    /// the 6-12% it expects, with the selling side's agents in it.
    pub fn rate(&self) -> f64 {
        0.04 + 0.10 * self.greed
    }

    /// How far above the least his client would take he opens.
    pub fn opening(&self) -> f64 {
        1.0 + 0.15 * self.greed
    }

    /// The chance word of a deal gets out before it is signed: the spec's daily rate over
    /// about five days of terms and tests.
    pub fn leaks(&self) -> f64 {
        (2.5 * (1.0 - self.loyalty) * self.aggression).min(0.8)
    }

    /// How much better, in log points of what he asks, another club must suit his client
    /// before the two go back on their word.
    pub fn word(&self) -> f64 {
        0.10 + 0.15 * self.honesty
    }

    /// The chance he gets a release clause into a contract (*prior*; about one in ten).
    pub fn wants_release(&self) -> f64 {
        0.03 + 0.14 * self.aggression
    }
}

/// A release clause, as a multiple of what the player usually went for when he signed:
/// about 2.2 times, seldom under 1.5 (*prior*).
pub fn release(normal: f64) -> f64 {
    (2.2f64.exact_ln() + 0.35 * normal).exact_exp().max(1.5)
}

/// Sellers ask for a sell-on only for players younger than this, going to a bigger club,
/// and about this often (*prior*).
pub const SELL_ON_AGE: f64 = 23.0;
pub const SELL_ON_CHANCE: f64 = 0.40;
/// The most of the next profit a seller may keep, in basis points.
pub const SELL_ON_MOST: u32 = 2_000;

/// A seller's sell-on, in basis points of the profit: 10%, 15% or 20%.
pub fn sell_on(unit: f64) -> u32 {
    [1_000, 1_500, 2_000][((unit * 3.0) as usize).min(2)]
}

/// What a share of a player's next profit is worth to the club that keeps it, as a share of
/// the fee now: the average rise on a young player who is sold again, over all of them
/// (*prior*). Nobody pays for one on a player whose price has peaked.
pub fn sell_on_worth(points: u32, age: f64) -> f64 {
    let rise = if age < SELL_ON_AGE { 0.35 } else if age < 26.0 { 0.15 } else { 0.0 };
    f64::from(points) / 10_000.0 * RESALE * rise
}

/// The least a club must be bid to be left with `net`, when it keeps `kept` of the fee
/// (`fifa`) and `points` of the fee's profit over `paid` go to the club it bought him from.
pub fn grossed(net: f64, points: u32, paid: f64, kept: f64) -> f64 {
    let share = f64::from(points) / 10_000.0;
    if net > kept * paid { (net - share * paid) / (kept - share) } else { net / kept }
}

/// What the doctors say of a player before he signs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Medical {
    Clear,
    /// A risk worth money off.
    Concern,
    /// A risk no club here takes.
    Fail,
}

/// The injury risk, against an average player's, past which a medical raises a concern or
/// fails, and how far the doctors' reading strays (log sd). *Fitted* so about 8% of deals
/// raise one and 1.5% fail (*priors*).
pub const CONCERN: f64 = 1.57;
pub const FAILS: f64 = 2.2;
pub const READING_SD: f64 = 0.15;
/// What a concern takes off the fee.
pub const CONCERN_CUT: f64 = 0.15;

pub fn medical(risk: f64, normal: f64) -> Medical {
    match risk * (READING_SD * normal).exact_exp() {
        r if r > FAILS => Medical::Fail,
        r if r > CONCERN => Medical::Concern,
        _ => Medical::Clear,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_few_agents_have_most_of_the_clients() {
        let rng = WorldRng::new(1);
        let mut clients = vec![0; AGENTS as usize];
        for person in 0..1_800 {
            let him = agent(&rng, PersonId(person));
            assert_eq!(him, agent(&rng, PersonId(person)));
            assert!((0.04..=0.14).contains(&him.rate()) && (0.0..=0.8).contains(&him.leaks()));
            clients[him.number as usize] += 1;
        }
        clients.sort_by(|a, b| b.cmp(a));
        assert!((60..150).contains(&clients[0]), "{}", clients[0]);
        assert!(clients[..32].iter().sum::<i32>() > 450);
    }

    #[test]
    fn a_sell_on_leaves_the_seller_its_floor() {
        let gross = grossed(5e6, 2_000, 2e6, 1.0);
        assert!((gross - 0.2 * (gross - 2e6) - 5e6).abs() < 1.0);
        assert_eq!(grossed(1e6, 2_000, 2e6, 1.0), 1e6);
        // With 5% of the fee gone as well, either side of the £2m he cost.
        let left = |fee: f64| 0.95 * fee - 0.2 * (fee - 2e6).max(0.0);
        for net in [1e6, 1.89e6, 1.91e6, 5e6] {
            assert!((left(grossed(net, 2_000, 2e6, 0.95)) - net).abs() < 1e-6);
        }
        assert_eq!(sell_on_worth(2_000, 29.0), 0.0);
        assert!(sell_on_worth(2_000, 20.0) > sell_on_worth(1_000, 20.0));
    }
}
