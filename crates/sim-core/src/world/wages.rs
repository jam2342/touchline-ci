//! Where each club stands, in pay and in quality, over a long career (contracts model 5).
//!
//! Pay: up to model 4 every new
//! wage was a multiple of an old one: a renewal's of the last deal, a free agent's ask of
//! his last wage, a graduate's of his club's median. Each player who left and came back
//! cheaper, and each one replaced by a graduate, lowered what the next deal started from,
//! so over a long career wages fell away whatever the squads were worth.
//!
//! Here each club has a pay scale: what it pays a player for each unit of
//! `contract::score` (his estimate, age and own draw). The scale is fixed by the opening
//! contracts, so the same player costs the same in 2027 and 2047, in the constant money
//! the books keep. A club that changes division moves to its new division's pay, keeping
//! half of what set it apart from the old one's.
//!
//! Quality: up to model 4 graduates and players from outside the league were drawn about
//! their club's level of the day. They then improve, which lifts the level the next ones
//! are drawn about, so with development on every squad climbed towards 20. From model 5
//! they are drawn about the club's opening level, moved with its division like its pay.

use crate::fmath::Exact as _;
use std::collections::BTreeMap;

use super::World;
use crate::contract::{self, SUB_CONTRACT};
use crate::{Player, SimInstant, TeamId};

/// The share of a club's own standing in its division's pay that goes with it to another.
const KEPT: f64 = 0.5;

/// Every club's standing at a moment.
#[derive(Debug, PartialEq)]
pub(super) struct Standings {
    clubs: BTreeMap<TeamId, Standing>,
}

#[derive(Debug, PartialEq)]
struct Standing {
    /// The log of what it pays a week for a unit of score, now and when it opened.
    pay: f64,
    opened: f64,
    /// The mean estimate of its best players when it opened, and moved with its division.
    first: f64,
    level: f64,
}

impl Standings {
    /// A player's fair weekly wage at `team` for his `score`, unrounded.
    pub(super) fn wage(&self, team: TeamId, score: f64) -> f64 {
        self.clubs.get(&team).map_or(0.0, |s| (s.pay + score).exact_exp())
    }

    /// How far the club's pay has moved since it opened, with its division.
    pub(super) fn growth(&self, team: TeamId) -> f64 {
        self.clubs.get(&team).map_or(1.0, |s| (s.pay - s.opened).exact_exp())
    }

    /// The level its graduates and outside signings are drawn about, on the 1-20 scale.
    pub(super) fn level(&self, team: TeamId) -> f64 {
        self.clubs.get(&team).map_or(10.5, |s| s.level)
    }

    /// `clubs` by their level now, best first.
    pub(super) fn ranked(&self, clubs: impl IntoIterator<Item = TeamId>) -> Vec<TeamId> {
        let mut levels: Vec<(f64, TeamId)> = clubs.into_iter().map(|team| (self.level(team), team)).collect();
        levels.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        levels.into_iter().map(|(_, team)| team).collect()
    }

    /// The clubs by the level they opened at, best first.
    pub(super) fn opened(&self) -> Vec<TeamId> {
        let mut order: Vec<(f64, TeamId)> = self.clubs.iter().map(|(&team, s)| (s.first, team)).collect();
        order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        order.into_iter().map(|(_, team)| team).collect()
    }
}

/// What the standings were worked out from: the contracts the career opened with and the
/// fixtures, which are only ever added to. An estimate as of the opening never moves, so
/// while these hold the standings do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Basis {
    season: u16,
    contracts: usize,
    fixtures: usize,
}

pub(super) type StandingsCache = std::sync::Mutex<Option<(Basis, std::sync::Arc<Standings>)>>;

impl World {
    /// The clubs' standings at `at`; `None` before contracts model 5. A market asks for them
    /// with every price, so the last ones are kept.
    pub(super) fn standings(&self, at: SimInstant) -> Option<std::sync::Arc<Standings>> {
        let (start, _) = self.contracts_rule().filter(|(_, model)| *model >= 5)?;
        let basis = Basis {
            season: super::season_of(at),
            contracts: self.matchday.as_ref()?.contracts.iter().filter(|c| c.signed == start).count(),
            fixtures: self.calendar.len(),
        };
        let last = || self.standings.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, kept)) = last().as_ref().filter(|(known, _)| *known == basis) {
            return Some(kept.clone());
        }
        let fresh = std::sync::Arc::new(self.fresh_standings(at)?);
        *last() = Some((basis, fresh.clone()));
        Some(fresh)
    }

    /// The standings from the contracts and the fixtures.
    pub(super) fn fresh_standings(&self, at: SimInstant) -> Option<Standings> {
        let (start, _) = self.contracts_rule().filter(|(_, model)| *model >= 5)?;
        let state = self.matchday.as_ref()?;
        let mut sums: BTreeMap<TeamId, (f64, f64, Vec<u8>)> = BTreeMap::new();
        for c in state.contracts.iter().filter(|c| c.signed == start) {
            let Some(player) = state.players.get(&c.person) else { continue };
            let sum = sums.entry(c.team).or_default();
            sum.0 += f64::from(c.weekly);
            sum.1 += self.wage_score(player, start).exact_exp();
            sum.2.push(self.estimate_at(player, start));
        }
        // Each club's opening pay and level.
        let opening: BTreeMap<TeamId, [f64; 2]> = sums
            .into_iter()
            .map(|(team, (paid, units, mut estimates))| {
                estimates.sort_unstable_by(|a, b| b.cmp(a));
                estimates.truncate(super::contracts::STRENGTH_DEPTH);
                let level = estimates.iter().map(|&e| f64::from(e)).sum::<f64>() / estimates.len() as f64;
                (team, [(paid / units).exact_ln(), level])
            })
            .collect();
        // The divisions of the opening season and of this one, or the last one drawn.
        let seasons = self.divisions_by_season();
        let first = seasons.values().next();
        let now = seasons.range(..=super::season_of(at)).next_back().map(|(_, d)| d);
        // Below the played divisions is the pool, which no fixture names.
        let of = |divisions: Option<&BTreeMap<TeamId, u8>>, team: &TeamId| divisions.and_then(|d| d.get(team)).copied().unwrap_or(u8::MAX);
        let mut sums: BTreeMap<u8, ([f64; 2], f64)> = BTreeMap::new();
        for (team, own) in &opening {
            let sum = sums.entry(of(first, team)).or_default();
            sum.0[0] += own[0];
            sum.0[1] += own[1];
            sum.1 += 1.0;
        }
        let mean = |division: u8| sums.get(&division).map(|(sum, n)| sum.map(|x| x / n));
        let clubs = opening
            .iter()
            .map(|(&team, &own)| {
                let (was, is) = (of(first, &team), of(now, &team));
                let [pay, level] = match (mean(was), mean(is)) {
                    (Some(old), Some(new)) if was != is => std::array::from_fn(|k| new[k] + KEPT * (own[k] - old[k])),
                    _ => own,
                };
                (team, Standing { pay, opened: own[0], first: own[1], level })
            })
            .collect();
        Some(Standings { clubs })
    }

    /// Each season's divisions, from its league fixtures. The pool is in none.
    pub(super) fn divisions_by_season(&self) -> BTreeMap<u16, BTreeMap<TeamId, u8>> {
        let mut seasons: BTreeMap<u16, BTreeMap<TeamId, u8>> = BTreeMap::new();
        for event in &self.calendar {
            let super::EventKind::Fixture(f) = event.kind else { continue };
            let Some(division) = crate::league::division_of(event.id) else { continue };
            let teams = seasons.entry(super::season_of(event.at)).or_default();
            teams.insert(f.home, division);
            teams.insert(f.away, division);
        }
        seasons
    }

    /// The promotion rises and relegation cuts in every contract at a club that changes
    /// division (`contract::division_clause`, from model 5), once the new season's fixtures
    /// are out: each deal goes on to its old end at the new wage, from just after the turn.
    pub(super) fn apply_division_clauses(&mut self) {
        if self.contracts_rule().is_none_or(|(_, model)| model < 5) {
            return;
        }
        let seasons = self.divisions_by_season();
        let season = super::season_of(self.now);
        let (Some(was), Some(is)) = (season.checked_sub(1).and_then(|s| seasons.get(&s)), seasons.get(&season)) else { return };
        let pool = |divisions: &BTreeMap<TeamId, u8>| divisions.values().max().map_or(u8::MAX, |lowest| lowest + 1);
        let (then_pool, now_pool) = (pool(was), pool(is));
        let from = SimInstant::from_seconds(self.now.seconds() + 1);
        let state = self.matchday.as_ref().expect("a career with contracts");
        let mut changed = Vec::new();
        for player in state.players.values().filter(|p| p.team != TeamId::NONE) {
            let division = |divisions: &BTreeMap<TeamId, u8>, pool| divisions.get(&player.team).copied().unwrap_or(pool);
            let clause = contract::division_clause(division(was, then_pool), division(is, now_pool));
            if clause == 1.0 {
                continue;
            }
            let Some(now) = self.contract_at(player.id, self.now).filter(|c| c.team == player.team) else { continue };
            changed.push(contract::Contract { signed: from, weekly: contract::weekly(52.0 * clause * f64::from(now.weekly)), ..*now });
        }
        self.matchday.as_mut().expect("checked").contracts.extend(changed);
    }

    /// A player's wage score at `at`, with the draw his first wage was set by.
    pub(super) fn wage_score(&self, player: &Player, at: SimInstant) -> f64 {
        self.wage_score_of(player, self.estimate_at(player, at), at)
    }

    /// His wage score if he were at `estimate`: what another club would think fair.
    pub(super) fn wage_score_of(&self, player: &Player, estimate: u8, at: SimInstant) -> f64 {
        let kind = if player.joined.is_some() { contract::JOIN_WAGE } else { contract::WAGE };
        let z = crate::hidden::normal(self.rng.stream(SUB_CONTRACT, player.id.0, 0, kind), 0);
        contract::score(estimate, self.age_at(player, at), z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::career::MatchEngine;
    use crate::{ENGLAND, Systems, Until, WorkerCount};

    fn career(seed: u64, budgets: bool) -> World {
        career_in(ENGLAND, seed, budgets)
    }

    fn career_in(pack: &str, seed: u64, budgets: bool) -> World {
        let managed = if pack == ENGLAND { TeamId(102) } else { crate::league_clubs(pack).unwrap()[0].id };
        let mut world = World::new_league(pack, seed, managed, MatchEngine::V2).unwrap();
        let systems = Systems { contracts: true, development: true, sackings: false, ..Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        let finance = std::env::var("FINANCE").map_or(super::super::FINANCE_MODEL, |v| v.parse().unwrap());
        world.enable_finance_model(finance).unwrap();
        world.open_books(&super::super::finance::synthetic_pack(pack).unwrap()).unwrap();
        if budgets {
            world.enable_spending().unwrap();
        }
        world
    }

    /// On the opening day the scale prices every contract at what it pays, so nothing jumps
    /// at the first renewals, and a career on model 4 has no scale. A club's pay is what its
    /// contracts add to over what its scores add to, so it is out by the mean of their
    /// roundings. With each wage `w` out by at most half its step `h`, a fair wage is
    /// then within `h + w (H / (W - H))` of the contract, `H` and `W` summed over the club.
    #[test]
    fn the_scale_prices_the_opening_contracts_at_what_they_pay() {
        let world = career(2, false);
        let at = world.now();
        let standings = world.standings(at).unwrap();
        let state = world.matchday().unwrap();
        // Wages are rounded to £100, or £1,000 above £20,000.
        let half = |weekly: u32| if weekly >= 20_000 { 500.0 } else { 50.0 };
        let mut clubs: BTreeMap<TeamId, (f64, f64)> = BTreeMap::new();
        for c in &state.contracts {
            let sum = clubs.entry(c.team).or_default();
            *sum = (sum.0 + f64::from(c.weekly), sum.1 + half(c.weekly));
        }
        for c in &state.contracts {
            let fair = standings.wage(c.team, world.wage_score(&state.players[&c.person], at));
            let (paid, out) = clubs[&c.team];
            let h = half(c.weekly);
            let most = h + (f64::from(c.weekly) + h) * out / (paid - out);
            assert!((fair - f64::from(c.weekly)).abs() <= most, "{fair} against {}, at most {most} out", c.weekly);
        }
        assert!(state.clubs.keys().all(|&team| (standings.growth(team) - 1.0).abs() < 1e-12));
    }

    /// At the turn every deal at a club that changed division goes on at its clause's wage to
    /// its old end; the rest are untouched, and a model 4 career has no clauses.
    #[test]
    fn relegation_cuts_and_promotion_lifts_every_deal_once() {
        for model in [4, 5] {
            let mut world = World::new_league(ENGLAND, 2, TeamId(102), MatchEngine::V2).unwrap();
            world.enable_contracts_model(model).unwrap();
            let fixtures: Vec<_> = world.calendar.iter().filter(|e| crate::league::division_of(e.id).is_some()).copied().collect();
            let in_division = |d: u8| fixtures.iter().find_map(|e| match e.kind {
                crate::EventKind::Fixture(f) if crate::league::division_of(e.id) == Some(d) => Some(f.home),
                _ => None,
            }).unwrap();
            let (down, up) = (in_division(1), in_division(2));
            let swap = |team: TeamId| if team == up { down } else if team == down { up } else { team };
            for mut event in fixtures.clone() {
                event.at = SimInstant::from_seconds(event.at.seconds() + 365 * 86_400);
                if let crate::EventKind::Fixture(f) = &mut event.kind {
                    (f.home, f.away) = (swap(f.home), swap(f.away));
                }
                world.calendar.push(event);
            }
            let before = world.matchday().unwrap().contracts.clone();
            world.now = contract::expiry(world.now, 1);
            world.apply_division_clauses();
            let after = &world.matchday().unwrap().contracts;
            assert_eq!(after[..before.len()], before[..]);
            let changed = &after[before.len()..];
            if model == 4 {
                assert!(changed.is_empty());
                continue;
            }
            let running = |team: TeamId| before.iter().filter(|c| c.team == team && c.expires > world.now).count();
            assert_eq!(changed.len(), running(down) + running(up));
            assert!(running(down) > 5 && running(up) > 5);
            for new in changed {
                let old = before.iter().find(|c| c.person == new.person).unwrap();
                let clause = if new.team == down { 0.6 } else { 1.25 };
                assert_eq!((new.team, new.expires), (old.team, old.expires));
                assert_eq!(new.weekly, contract::weekly(52.0 * clause * f64::from(old.weekly)));
                let later = SimInstant::from_seconds(world.now.seconds() + 60);
                assert_eq!(world.contract_at(new.person, later), Some(new));
            }
        }
    }

    /// A club that goes up is paid and stocked like its new division, keeping half of what
    /// set it apart in the old one; the clubs that stay keep their standing.
    #[test]
    fn a_new_division_moves_a_clubs_pay_and_level() {
        let mut world = career(2, false);
        let at = world.now();
        let before = world.standings(at).unwrap();
        // Next season's list, with the first clubs of each division changing places.
        let mut fixtures: Vec<_> = world.calendar.iter().filter(|e| crate::league::division_of(e.id).is_some()).copied().collect();
        let of = |division: u8| {
            let mut teams: Vec<TeamId> = fixtures.iter().filter(|e| crate::league::division_of(e.id) == Some(division))
                .filter_map(|e| if let crate::EventKind::Fixture(f) = e.kind { Some(f.home) } else { None }).collect();
            teams.sort_unstable();
            teams.dedup();
            teams
        };
        let (first, second) = (of(1), of(2));
        let (down, up) = (first[0], second[0]);
        let swap = |team: TeamId| if team == up { down } else if team == down { up } else { team };
        for event in &mut fixtures {
            event.at = SimInstant::from_seconds(event.at.seconds() + 365 * 86_400);
            if let crate::EventKind::Fixture(f) = &mut event.kind {
                (f.home, f.away) = (swap(f.home), swap(f.away));
            }
        }
        world.calendar.extend(fixtures);
        let after = world.standings(SimInstant::from_seconds(at.seconds() + 365 * 86_400)).unwrap();
        let mean = |teams: &[TeamId]| teams.iter().map(|t| before.level(*t)).sum::<f64>() / teams.len() as f64;
        let expected = mean(&first) + 0.5 * (before.level(up) - mean(&second));
        assert!((after.level(up) - expected).abs() < 1e-9);
        assert!(after.growth(up) > 1.5 && after.growth(down) < 0.7, "{} {}", after.growth(up), after.growth(down));
        assert!(first[1..].iter().chain(&second[1..]).all(|&team| after.growth(team) == 1.0 && after.level(team) == before.level(team)));
    }

    /// The shares of a season's minutes in the top division that players of 21, 24, 27, 30,
    /// 33, 35 and 37 or more on 1 August had, in per cent. The Premier League's from
    /// 2016/17 to 2025/26 were 94, 75, 45, 19, 5.2, 1.6 and 0.4 (`development::Params`).
    pub(super) fn minutes_by_age(world: &World, season: u16) -> [f64; 7] {
        let state = world.matchday().unwrap();
        let august = crate::calendar::instant(
            chrono::NaiveDate::from_ymd_opt(season.into(), 8, 1).unwrap().and_hms_opt(0, 0, 0).unwrap());
        let (mut shares, mut all) = ([0.0; 7], 0.0);
        for event in world.calendar.iter().filter(|e| super::super::season_of(e.at) == season) {
            if crate::league::division_of(event.id) != Some(1) {
                continue;
            }
            for a in state.played.get(&event.id).iter().flat_map(|p| &p.appearances) {
                let (age, minutes) = (world.age_at(&state.players[&a.person], august), f64::from(a.minutes));
                all += minutes;
                for (share, from) in shares.iter_mut().zip([21.0, 24.0, 27.0, 30.0, 33.0, 35.0, 37.0]) {
                    *share += if age >= from { minutes } else { 0.0 };
                }
            }
        }
        shares.map(|share: f64| 100.0 * share / f64::max(all, 1.0))
    }

    /// What became of the players of 30 or more in a season: who left his club and how, and
    /// who found one.
    fn veterans_line(world: &World, season: u16) -> String {
        let state = world.matchday().unwrap();
        let mut n: BTreeMap<&str, u32> = BTreeMap::new();
        for m in state.moves.iter().filter(|m| super::super::season_of(SimInstant::from_seconds(m.at.seconds() - 1)) == season) {
            if world.age_at(&state.players[&m.person], m.at) < 30.0 {
                continue;
            }
            let runs = state.contracts.iter().filter(|c| c.person == m.person && c.signed < m.at)
                .max_by_key(|c| c.signed).is_some_and(|c| c.expires > m.at);
            *n.entry(match (m.from, m.to) {
                (TeamId::NONE, _) => "signed free",
                (_, TeamId::NONE) if world.retired(m.person, m.at) => "stopped",
                (_, TeamId::NONE) if runs => "sold abroad",
                (_, TeamId::NONE) => "contract up",
                _ => "moved",
            }).or_default() += 1;
        }
        let came = state.players.values().filter(|p| p.joined.is_some_and(|j| super::super::season_of(SimInstant::from_seconds(j.at.seconds() - 1)) == season
            && world.age_at(p, j.at) >= 30.0)).count();
        format!("30 or more: {n:?}, {came} from outside")
    }

    /// Where the season's league minutes went: every player by where he came from, his
    /// share of the minutes in each division, and this country's own players' share of those.
    fn minutes_line(world: &World, season: u16) -> String {
        let state = world.matchday().unwrap();
        let mut minutes: BTreeMap<(u8, &str), (f64, f64)> = BTreeMap::new();
        for event in world.calendar.iter().filter(|e| super::super::season_of(e.at) == season) {
            let Some(division) = crate::league::division_of(event.id) else { continue };
            let Some(played) = state.played.get(&event.id) else { continue };
            for a in &played.appearances {
                let player = &state.players[&a.person];
                let from = match contract::joined_from_outside(player.id) {
                    _ if player.joined.is_none() => "opening",
                    Some(false) => "academy",
                    _ if world.came_from(player.id).is_some_and(|c| c != world.country().nation) => "abroad",
                    _ => "outside",
                };
                for key in [(division, from), (division, "all"), (0, from), (0, "all")] {
                    let sum = minutes.entry(key).or_default();
                    sum.0 += f64::from(a.minutes);
                    sum.1 += if world.nation(player) == world.country().nation { f64::from(a.minutes) } else { 0.0 };
                }
            }
        }
        minutes.iter().map(|((division, from), (all, english))| {
            let share = 100.0 * all / minutes[&(*division, "all")].0;
            format!("{division}/{from} {share:.0}% ({:.0}% native)", 100.0 * english / all)
        }).collect::<Vec<_>>().join(", ")
    }

    /// Every club's cash by what moved it since journal `from`, summed by the division it
    /// is in, in £m. Each journal balances, so the groups add up to the change in cash.
    fn cash_lines(world: &World, from: usize, season: u16) -> Vec<String> {
        const GROUPS: [(&str, &[u16]); 14] = [
            ("league", &[4100, 4110, 4120, 4130, 4140]),
            ("matchday", &[4200, 4210, 4220, 2030, 5400]),
            ("commercial", &[4300, 4310, 4320, 4330, 4340, 2035]),
            ("wages", &[5100, 5110]),
            ("staff", &[5120, 5130]),
            ("running", &[5140, 5410, 5420, 5430]),
            ("transfers", &[1110, 1200, 1210, 1220, 2010, 4400, 5200, 5300, 5310, 4410, 5500]),
            ("interest", &[5700]),
            ("owner", &[2110, 3200]),
            ("ground", &[1300]),
            ("bank", &[2100, 2105]),
            ("timing", &[1100, 1400, 2000, 2020]),
            ("levies", &[5600]),
            ("distributed", &[3100]),
        ];
        let divisions = world.divisions_by_season();
        let books = world.books().unwrap();
        let mut sums: BTreeMap<u8, BTreeMap<&str, i128>> = BTreeMap::new();
        for journal in &books.ledger().journals()[from..] {
            let team = TeamId(u64::from(journal.request.club));
            let division = divisions.get(&season).and_then(|d| d.get(&team)).copied().unwrap_or(9);
            for line in &journal.request.lines {
                let cash = crate::finance::chart::is_cash(line.account);
                let group = GROUPS.iter().find(|(_, accounts)| accounts.contains(&line.account));
                let group = if cash { "cash" } else { group.map_or("other", |g| g.0) };
                let amount = i128::from(line.amount.pence());
                let sum = sums.entry(division).or_default().entry(group).or_default();
                *sum += if cash { amount } else { -amount };
            }
        }
        sums.iter().map(|(division, groups)| {
            let moved: i128 = groups.iter().filter(|(g, _)| **g != "cash").map(|(_, v)| v).sum();
            assert_eq!(moved, groups.get("cash").copied().unwrap_or(0));
            let parts: Vec<String> = ["cash"].into_iter().chain(GROUPS.iter().map(|g| g.0))
                .chain(["other"])
                .filter_map(|g| Some(format!("{g} {:+.0}", *groups.get(g)? as f64 / 1e8)))
                .collect();
            format!("  D{division} {}", parts.join(", "))
        }).collect()
    }

    /// A long career in one process, a line a season: squads (heads, age, estimate, the
    /// mean of each club's best fourteen), the wage bill against the opening one and
    /// against income, who joined, and with `BUDGETS=1` the clubs behind with their bills
    /// and those that have ever missed two payrolls running. With `MARKET=1` too, each
    /// season's transfers: how many, their fees against income, January's share, the median
    /// fee, the movers' age, and the Premier League's spend on the divisions below.
    /// `SCOUTING=1` hides the clubs' players from one another, and `STAFF=1` gives
    /// them named staff, and `YOUTH=1` academies of named boys (`world::youth`), with a
    /// line on who came through and where they are now. `RULES=1` enforces the leagues'
    /// cost rules and ends with who paid late and who went into administration. `CUPS=1`
    /// adds the domestic cups and Europe. `FINANCE=4`
    /// plays without sponsors, on finance model 4. `SEED`,
    /// `SEASONS`.
    #[test]
    #[ignore = "diagnostic: cargo test -p sim-core --release diag_long_career -- --ignored --nocapture"]
    fn diag_long_career() {
        let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
        let pack = std::env::var("PACK").unwrap_or_else(|_| ENGLAND.into());
        let mut world = career_in(&pack, env("SEED", 1), env("BUDGETS", 0) == 1);
        if env("RULES", 0) == 1 {
            world.enable_regulation(true).unwrap();
        }
        if env("MARKET", 0) == 1 {
            world.enable_market_model(env("MODEL", u64::from(crate::market::MODEL)) as u8).unwrap();
            world.set_market_assistant(true).unwrap();
            if env("SCOUTING", 0) == 1 {
                world.enable_scouting().unwrap();
            }
        }
        if env("STAFF", 0) == 1 {
            world.enable_staff().unwrap();
        }
        if env("YOUTH", 0) == 1 {
            world.enable_youth().unwrap();
        }
        if env("TICKETS", 0) == 1 {
            world.enable_tickets().unwrap();
        }
        if env("OWNERS", 0) == 1 {
            world.enable_owners().unwrap();
        }
        if env("FACILITIES", 0) == 1 {
            world.enable_facilities().unwrap();
        }
        if env("CUPS", 0) == 1 {
            world.enable_cups().unwrap();
            world.enable_europe().unwrap();
        }
        let mut deals = 0;
        let mut journals = world.books().unwrap().ledger().journals().len();
        let workers: WorkerCount = std::env::var("WORKERS")
            .map_or(WorkerCount::all(), |w| w.parse().unwrap());
        let mut before = (0i128, 0i128);
        let mut opening = 0.0;
        let mut clock = std::time::Instant::now();
        for season in 0..=env("SEASONS", 10) {
            if season > 0 {
                if season > 1 {
                    world.advance(Until::FullTime, workers).unwrap();
                }
                while !world.season_ended() {
                    if let Some(view) = world.matchday_view().unwrap()
                        && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                        && view.at_deadline
                        && !view.sheet_submitted
                    {
                        world.submit_lineup(fixture.id, lineup).unwrap();
                    }
                    world.advance(Until::FullTime, workers).unwrap();
                }
            }
            let at = world.now();
            let state = world.matchday().unwrap();
            let mut squads: BTreeMap<TeamId, Vec<u8>> = BTreeMap::new();
            let (mut age, mut bill) = (0.0, 0.0);
            for p in state.players.values().filter(|p| p.team != TeamId::NONE) {
                squads.entry(p.team).or_default().push(world.estimate_at(p, at));
                age += world.age_at(p, at);
                bill += world.contract_at(p.id, at).map_or(0.0, |c| f64::from(c.weekly) * 52.0 / 1e6);
            }
            if season == 0 {
                opening = bill;
            }
            let heads: usize = squads.values().map(Vec::len).sum();
            let estimate = squads.values().flatten().map(|&e| f64::from(e)).sum::<f64>() / heads as f64;
            let mut best: Vec<f64> = squads
                .values_mut()
                .map(|s| {
                    s.sort_unstable_by(|a, b| b.cmp(a));
                    s.iter().take(14).map(|&e| f64::from(e)).sum::<f64>() / 14.0
                })
                .collect();
            best.sort_by(f64::total_cmp);
            let least = squads.values().map(Vec::len).min().unwrap();
            let books = world.books().unwrap();
            let (mut income, mut wages, mut cash) = (0i128, 0i128, 0i128);
            let (mut behind, mut twice) = (0, 0);
            for (club, _) in books.ledger().clubs() {
                income -= crate::finance::books::REVENUE.iter().map(|&a| super::super::finance::account_balances(books, club, &[a])[0]).sum::<i128>();
                wages += super::super::finance::account_balances(books, club, &[5100])[0];
                cash += super::super::finance::account_balances(books, club, &[1000])[0];
                behind += usize::from(books.arrears(club, world.today()).owed > 0);
                let late = books.late_payrolls(club, world.today());
                twice += usize::from(late.windows(2).any(|w| (w[1].0 - w[0].0).num_days() < 32));
            }
            let (mut grads, mut outs) = ((0, 0.0), (0, 0.0));
            for p in state.players.values().filter(|p| p.team != TeamId::NONE && p.joined.is_some()) {
                let kind = if contract::joined_from_outside(p.id) == Some(true) { &mut outs } else { &mut grads };
                *kind = (kind.0 + 1, kind.1 + f64::from(world.estimate_at(p, at)));
            }
            if let Ok(view) = world.owners() {
                let mut kinds: BTreeMap<&str, u32> = BTreeMap::new();
                for row in &view.clubs {
                    *kinds.entry(row.owner.kind.label()).or_default() += 1;
                }
                let years = season as f64 * view.clubs.len() as f64;
                let top: Vec<_> = view.sold.iter().filter(|s| s.price.is_some()).collect();
                println!("  clubs sold {} ({:.1}% a year), for sale {}, by an administrator {}; owned by {kinds:?}", top.len(),
                    100.0 * top.len() as f64 / years.max(1.0), view.clubs.iter().filter(|c| c.sale.is_some()).count(), view.sold.len() - top.len());
            }
            println!("  graduates {} at {:.2}, from outside {} at {:.2}", grads.0, grads.1 / f64::from(grads.0.max(1)), outs.0, outs.1 / f64::from(outs.0.max(1)));
            // Every graduate against his first club's level, by how old he is now, and the
            // share still at a club here.
            let standings = world.standings(at).unwrap();
            let mut ages: BTreeMap<u8, (u32, u32, f64, f64)> = BTreeMap::new();
            for p in state.players.values().filter(|p| contract::joined_from_outside(p.id) == Some(false)) {
                let age = world.age_at(p, at);
                let row = ages.entry((age.min(27.0) as u8 / 2) * 2).or_default();
                *row = (row.0 + 1, row.1 + u32::from(p.team != TeamId::NONE), row.2 + f64::from(p.ability) - standings.level(contract::first_club(p.id)),
                    row.3 + world.contract_at(p.id, at).map_or(0.0, |c| f64::from(c.weekly)));
            }
            println!("  graduates by age: {}", ages.iter().map(|(age, r)| {
                let n = f64::from(r.0);
                format!("{age}+ {} ({:.0}% at a club, {:+.1} against his first club, £{:.0} a week)", r.0, 100.0 * f64::from(r.1) / n, r.2 / n, r.3 / f64::from(r.1.max(1)))
            }).collect::<Vec<_>>().join("; "));
            println!(
                "season {season}: {:.1} heads (least {least}), age {:.1}, estimate {estimate:.2}, best 14s {:.1}-{:.1}-{:.1}; wages £{bill:.0}m ({:.2} of opening), {:.1}% of the season's income; cash £{:.0}m; behind {behind}, ever twice running {twice}; {:.0}s",
                heads as f64 / squads.len() as f64,
                age / heads as f64,
                best[0],
                best[best.len() / 2],
                best[best.len() - 1],
                bill / opening,
                100.0 * (wages - before.1) as f64 / ((income - before.0).max(1)) as f64,
                cash as f64 / 1e8,
                clock.elapsed().as_secs_f64(),
            );
            clock = std::time::Instant::now();
            if season > 0 {
                let year = super::super::season_of(SimInstant::from_seconds(at.seconds() - 86_400));
                println!("  {}", world.tickets_line(year));
                println!("  minutes {}", minutes_line(&world, year));
                println!("  {}", veterans_line(&world, year));
                println!("  minutes at 21, 24, 27, 30, 33, 35 and 37 or more: {:.1?}", minutes_by_age(&world, year));
                for line in cash_lines(&world, journals, year) {
                    println!("{line}");
                }
                journals = books.ledger().journals().len();
                let mut held: Vec<(f64, String)> = books.ledger().clubs().map(|(club, _)| {
                    let cash = super::super::finance::account_balances(books, club, &[1000])[0];
                    let schedule = books.schedule_at(club, world.today().pred_opt().unwrap());
                    let year: i64 = schedule.map_or(0, |s| {
                        crate::finance::books::REVENUE.iter().map(|&a| s.annual(a).pence()).sum()
                    });
                    let code = &state.clubs[&TeamId(u64::from(club))].code;
                    let (cash, year) = (cash as f64 / 1e8, year as f64 / 1e8);
                    (cash, format!("{code} £{cash:.0}m ({year:.0})"))
                }).collect();
                held.sort_by(|a, b| b.0.total_cmp(&a.0));
                let held: Vec<String> = held.into_iter().take(12).map(|(_, line)| line).collect();
                println!("  most cash (year's income) {}", held.join(", "));
            }
            let rows: Vec<_> = world.transfers().unwrap().into_iter().filter(|r| r.fee > 0).collect();
            if rows.len() > deals {
                let new = &rows[deals..];
                let mut fees: Vec<f64> = new.iter().map(|r| r.fee as f64 / 1e8).collect();
                fees.sort_by(f64::total_cmp);
                let total: f64 = fees.iter().sum();
                let winter: f64 = new.iter().filter(|r| !r.window.1).map(|r| r.fee as f64 / 1e8).sum();
                let ages = new.iter().map(|r| r.age).sum::<f64>() / new.len() as f64;
                println!(
                    "  {} transfers for £{total:.0}m ({:.1}% of income), January {:.0}% of fees and {:.0}% of deals; median £{:.1}m, top £{:.0}m; age {ages:.1}",
                    new.len(), 1e10 * total / (income - before.0).max(1) as f64, 100.0 * winter / total,
                    100.0 * new.iter().filter(|r| !r.window.1).count() as f64 / new.len() as f64,
                    fees[fees.len() / 2], fees[fees.len() - 1],
                );
                let abroad = |came: bool| {
                    let part: Vec<_> = new.iter().filter(|r| r.abroad && (r.weekly > 0) == came).collect();
                    let n = part.len().max(1) as f64;
                    (part.len(), part.iter().map(|r| r.fee as f64 / 1e8).sum::<f64>(),
                        part.iter().map(|r| r.age).sum::<f64>() / n, part.iter().map(|r| f64::from(r.estimate)).sum::<f64>() / n)
                };
                let ((ins, paid, a, e), (outs, got, b, f)) = (abroad(true), abroad(false));
                println!("  from abroad {ins} for £{paid:.0}m (age {a:.1}, estimate {e:.1}); to abroad {outs} for £{got:.0}m (age {b:.1}, estimate {f:.1}); net {:.1}% of income",
                    1e10 * (paid - got) / (income - before.0).max(1) as f64);
                let books = world.books().unwrap();
                let clauses = new.iter().filter(|r| books.deal(&format!("transfer/{}/{}", r.person.0, r.date)).is_some_and(|d| !d.sell_ons.is_empty())).count();
                let agents: f64 = new.iter().map(|r| r.agent as f64 / 1e8).sum();
                println!("  agents £{agents:.0}m ({:.1}% of fees); {clauses} sell-ons; {} deals on a deadline day", 100.0 * agents / total,
                    new.iter().filter(|r| r.date.ends_with("-31")).count());
                println!("  {}", world.registration_line());
                deals = rows.len();
            }
            let lent: Vec<_> = world.loans().unwrap().into_iter().filter(|l| l.from.as_str() > (at.to_london().date() - chrono::Duration::days(370)).to_string().as_str()).collect();
            if !lent.is_empty() {
                let n = lent.len() as f64;
                let share = lent.iter().map(|l| f64::from(l.weekly) / f64::from(l.wage)).sum::<f64>() / n;
                println!("  {} loans, age {:.1}, borrower pays {:.0}% of the wage, {} with a fee, {:.0} minutes, {} called back", lent.len(),
                    lent.iter().map(|l| l.age).sum::<f64>() / n, 100.0 * share, lent.iter().filter(|l| l.fee > 0).count(),
                    lent.iter().map(|l| f64::from(l.played.1)).sum::<f64>() / n, lent.iter().filter(|l| !l.back.ends_with("07-01")).count());
            }
            for (club, _) in books.ledger().clubs() {
                let arrears = books.arrears(club, world.today());
                if arrears.owed == 0 {
                    continue;
                }
                let team = TeamId(u64::from(club));
                let paid: f64 = state.players.values().filter(|p| p.team == team)
                    .filter_map(|p| world.contract_at(p.id, at)).map(|c| f64::from(c.weekly) * 52.0 / 1e6).sum();
                let schedule = books.schedule_at(club, world.today().pred_opt().unwrap());
                let annual = |accounts: &[u16]| schedule.map_or(0.0, |s| accounts.iter().map(|&a| s.annual(a).pence() as f64).sum::<f64>() / 1e8);
                println!(
                    "    {} owes £{:.1}m ({:.1}m wages, {} days), drawn {}; wages £{paid:.1}m a year, income £{:.1}m, other costs £{:.1}m; {}, put in £{:.1}m; best 14 {:.1}",
                    state.clubs[&team].code, arrears.owed as f64 / 1e8, arrears.wages as f64 / 1e8, arrears.oldest, world.facility(club).0,
                    annual(&crate::finance::books::REVENUE), annual(&[5130, 5140, 5410, 5420, 5430]),
                    books.owner(club).map_or("no owner".into(), |o| format!("{} worth £{:.0}m", o.kind.label(), o.wealth.pence() as f64 / 1e8)),
                    books.funding(club).iter().map(|(_, a)| *a as f64 / 1e8).sum::<f64>(),
                    { let mut e: Vec<f64> = state.players.values().filter(|p| p.team == team).map(|p| f64::from(world.estimate_at(p, at))).collect(); e.sort_by(|a, b| b.total_cmp(a)); e.iter().take(14).sum::<f64>() / 14.0 },
                );
            }
            before = (income, wages);
        }
        for line in super::super::regulate::late_lines(&world) {
            println!("{line}");
        }
    }
}
