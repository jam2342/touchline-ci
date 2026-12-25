//! The season turn (finance plan step F5): what each division pays its clubs, the
//! parachute that follows a club down from the top division, and how a move between
//! divisions changes the income a club carries into the next season. Pure and
//! league-neutral: the pack states every figure, and the world says which club played
//! where.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use super::books::Schedule;
use super::ledger::ClubId;
use super::money::Pence;
use super::sponsors::Sponsors;
use super::{FinanceError, chart};

/// What one division pays each of its clubs a season.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DivisionMoney {
    /// 1 for the top division.
    pub division: u8,
    /// League money paid by league games played (by time for a division the world does
    /// not play): in England the Premier League's equal share and the average facility
    /// fees, or the EFL's central distribution.
    pub central: Pence,
    /// Paid per place on the final table from the bottom (the bottom club takes one
    /// share), once the table is final; zero where a division pays no merit.
    pub merit: Pence,
    /// Paid by time to a club with no parachute.
    pub solidarity: Pence,
    /// What a division outside England needs beside those (finance plan step X1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<Local>,
}

/// A division's own figures where England's rules do not hold (finance plan step X1).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Local {
    /// The body that pays its league money (`Party::Authority`'s id: 2 for the top
    /// division's league, 3 for the body below it).
    pub payer: u32,
    /// The employer's social costs, in percent of wages: one rate for the division, as
    /// capped contributions weigh less the more its players earn.
    pub payroll_tax: u8,
    /// The cash its clubs' boards keep in hand.
    pub floor: Pence,
    /// The most squad cost its boards carry, in basis points of football revenue, where a
    /// league rule caps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stance_cap: Option<u16>,
    /// League money by past results, best club first (`results_order`), paid with the
    /// equal share by league games played. Empty where the league pays none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ladder: Vec<Pence>,
    /// How much each past season counts here, latest first, where the division's own table
    /// does not use the country's weights (`Turn::results`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<u8>,
    /// Paid by time, for one season, to a club that has just come down from the division
    /// above with no parachute (Spain's fund for clubs that leave the second division).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landing: Option<Pence>,
    /// Half of what a league win pays, where the league pays for results (Turkey). A draw
    /// splits a win's money, so every game pays the same and `central` carries each club's
    /// average: a win brings this much more than that, and a defeat this much less.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swing: Option<Pence>,
    /// Paid for the first places on the final table, champion first, with the merit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prizes: Vec<Pence>,
}

impl DivisionMoney {
    fn prizes(&self) -> &[Pence] {
        self.local.as_ref().map_or(&[], |l| l.prizes.as_slice())
    }

    /// Whether anything is paid on the final table.
    pub fn pays_places(&self) -> bool {
        self.merit.is_positive() || !self.prizes().is_empty()
    }

    /// What finishing `place` of `places` pays, 1 the champion: merit by the place from the
    /// bottom, and any prize.
    pub fn place_money(&self, place: usize, places: usize) -> i128 {
        let merit = i128::from(self.merit.pence()) * (places + 1).saturating_sub(place) as i128;
        merit + self.prizes().get(place.saturating_sub(1)).map_or(0, |p| i128::from(p.pence()))
    }

    /// `Local::swing`, or nothing.
    pub fn swing(&self) -> i128 {
        self.local.as_ref().and_then(|l| l.swing).map_or(0, |s| i128::from(s.pence()))
    }
}

/// The parachute that follows a club relegated from the top division.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Parachute {
    pub base: Pence,
    /// Each year's share of `base`, in percent, first year first.
    pub shares: Vec<u8>,
    /// How many of `shares` a club gets when it went down after fewer than `long_run`
    /// seasons in the top division.
    pub short: u8,
    pub long_run: u8,
    /// Relegation money by history from a shared pot instead (Italy).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bands: Option<Bands>,
}

/// Relegation money paid once, in the first season down and beside the solidarity: an
/// amount by how many of its last seasons a club spent in the top division, out of one pot
/// for everyone who went down with it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Bands {
    /// Each summer's pot, and the most it may grow to with what earlier ones left.
    pub pot: Pence,
    pub cap: Pence,
    /// What the pot holds the first summer after the opening.
    pub first: Pence,
    /// The part of a payment the club keeps, in percent; the rest is its new league's.
    pub kept: u8,
    /// The amounts, the largest first.
    pub levels: Vec<Band>,
    /// The seasons (by the year each started) clubs spent in the top division shortly before
    /// the opening.
    #[serde(default)]
    pub history: BTreeMap<ClubId, BTreeSet<u16>>,
}

/// `amount` for a club that spent `seasons` of the last `of` in the top division.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Band {
    pub seasons: u8,
    pub of: u8,
    pub amount: Pence,
}

impl Bands {
    /// What a club is due in `season`, before any cut: something only if it went down the
    /// summer before. `up` holds its seasons in the top division.
    pub fn due(&self, season: u16, up: &BTreeSet<u16>) -> Option<Pence> {
        let last = season.checked_sub(1)?;
        let spent = |of: u8| (0..u16::from(of)).filter(|back| up.contains(&(last - back))).count();
        up.contains(&last).then(|| self.levels.iter().find(|b| spent(b.of) >= usize::from(b.seasons)).map(|b| b.amount))?
    }

    /// Pay a summer's claims from `pot`, all cut alike if it is short. Returns what each
    /// club keeps, and the next summer's pot.
    pub fn pay(&self, pot: Pence, claims: &[Pence]) -> (Vec<Pence>, Pence) {
        let (held, asked) = (i128::from(pot.pence()), claims.iter().map(|c| i128::from(c.pence())).sum::<i128>());
        let cut = |claim: &Pence| if asked > held { i128::from(claim.pence()) * held / asked } else { i128::from(claim.pence()) };
        let kept = claims.iter().map(|c| Pence::new((cut(c) * i128::from(self.kept) / 100) as i64)).collect();
        let left = (held - asked).max(0) as i64;
        (kept, Pence::new((self.pot.pence() + left).min(self.cap.pence())))
    }

    fn check(&self) -> Result<(), String> {
        let falls = self.levels.windows(2).all(|w| w[0].amount.pence() >= w[1].amount.pence());
        let fits = self.levels.iter().all(|b| b.seasons >= 1 && b.seasons <= b.of && b.amount.is_positive());
        let pots = self.pot.is_positive() && self.cap.pence() >= self.pot.pence() && self.first.pence() <= self.cap.pence();
        if self.levels.is_empty() || !falls || !fits || !pots || self.first.is_negative() || self.kept > 100 {
            return Err("the relegation money's bands or pot are inconsistent".into());
        }
        Ok(())
    }
}

/// What a move from one division to another does to the income a club carries over, in
/// percent of the season before.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Move {
    pub from: u8,
    pub to: u8,
    pub matchday: u16,
    pub commercial: u16,
    /// What the club's running costs come to after the move (pack format 5). Packs before
    /// it, and the turns saved from them, carry the costs over whole.
    #[serde(default = "carried", skip_serializing_if = "is_carried")]
    pub overheads: u16,
}

fn carried() -> u16 {
    100
}

fn is_carried(percent: &u16) -> bool {
    *percent == carried()
}

/// A club's top-division history before the books opened: its last season there (by the
/// year it started) and how many seasons in a row it had played there by then.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TopFlight {
    pub last: u16,
    pub run: u8,
}

/// Everything the season turn reads.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Turn {
    pub divisions: Vec<DivisionMoney>,
    pub parachute: Parachute,
    pub moves: Vec<Move>,
    /// By club, for every club that had played in the top division before the opening.
    #[serde(default)]
    pub history: BTreeMap<ClubId, TopFlight>,
    /// Where league money follows past results: how much each past season counts, latest
    /// first, and each club's place in its country, division on division, in the seasons
    /// before the opening (one place stands in for them all).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<u8>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub placed: BTreeMap<ClubId, u16>,
}

/// The order a results table puts `clubs` in: each past season (latest first) is worth
/// `scored + 1 − place` for a place among the `scored` best in the country and nothing
/// below them, times its weight. Equal totals go to the better latest place, then the
/// lower id.
pub fn results_order(weights: &[u8], scored: u16, clubs: &[(ClubId, Vec<Option<u16>>)]) -> Vec<ClubId> {
    let points = |place: Option<u16>| place.map_or(0, |p| (u64::from(scored) + 1).saturating_sub(u64::from(p)));
    let mut rows: Vec<_> = clubs
        .iter()
        .map(|(club, places)| {
            let total: u64 = weights.iter().zip(places).map(|(&w, &p)| u64::from(w) * points(p)).sum();
            (std::cmp::Reverse(total), places.first().copied().flatten().unwrap_or(u16::MAX), *club)
        })
        .collect();
    rows.sort_unstable();
    rows.into_iter().map(|(_, _, club)| club).collect()
}

/// Matchday and commercial accounts, which a move scales.
pub const MATCHDAY: [u16; 3] = [4200, 4210, 4220];
pub const COMMERCIAL: [u16; 5] = [4300, 4310, 4320, 4330, 4340];
/// Administration, travel, facilities and the academy, which a move scales.
pub const OVERHEADS: [u16; 4] = [5140, 5410, 5420, 5430];
/// Non-playing staff, which keeps its share of revenue.
pub const STAFF: u16 = 5130;

impl Turn {
    pub fn division(&self, division: u8) -> Option<&DivisionMoney> {
        self.divisions.iter().find(|d| d.division == division)
    }

    /// Checks the pack relies on: every division once, shares that make sense.
    pub fn check(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for d in &self.divisions {
            if !seen.insert(d.division) || d.division == 0 {
                return Err(format!("division {} is listed twice or is zero", d.division));
            }
            let local = d.local.iter().flat_map(|l| l.ladder.iter().chain([&l.floor]).chain(&l.landing).chain(&l.swing).chain(&l.prizes));
            if [d.central, d.merit, d.solidarity].iter().chain(local).any(|p| p.pence() < 0) {
                return Err(format!("division {} pays a negative amount", d.division));
            }
            if d.local.as_ref().is_some_and(|l| l.ladder.windows(2).any(|w| w[0].pence() < w[1].pence())) {
                return Err(format!("division {} pays a better record less", d.division));
            }
            if d.local.as_ref().is_some_and(|l| l.results.len() > self.results.len()) {
                return Err(format!("division {} counts more seasons than the country keeps", d.division));
            }
        }
        if let Some(bands) = &self.parachute.bands {
            bands.check()?;
        }
        let p = &self.parachute;
        // No shares and nothing to share: a country that pays no parachute.
        let none = p.shares.is_empty() && p.base.is_zero();
        if p.base.pence() < 0 || (p.shares.is_empty() && !none) || usize::from(p.short) > p.shares.len() || p.long_run == 0 {
            return Err("the parachute's shares, short years or run are inconsistent".into());
        }
        for m in &self.moves {
            if m.from == m.to || m.matchday == 0 || m.commercial == 0 || m.overheads == 0 {
                return Err(format!("the move from {} to {} is empty or not a move", m.from, m.to));
            }
            if self.division(m.from).is_none() || self.division(m.to).is_none() {
                return Err(format!("the move from {} to {} names a division with no money", m.from, m.to));
            }
        }
        Ok(())
    }

    /// The parachute a club takes in `season` (`k`, 1 for the first year after going
    /// down) given its last top-division season and the run that ended then.
    pub fn parachute_year(&self, season: u16, last: u16, run: u8) -> Option<u8> {
        let k = season.checked_sub(last)?;
        let years = if run >= self.parachute.long_run { self.parachute.shares.len() as u16 } else { u16::from(self.parachute.short) };
        (1..=years).contains(&k).then_some(k as u8)
    }

    /// The parachute's amount in its year `k`.
    pub fn parachute(&self, k: u8) -> Pence {
        let share = self.parachute.shares.get(usize::from(k).saturating_sub(1)).copied().unwrap_or(0);
        Pence::new((i128::from(self.parachute.base.pence()) * i128::from(share) / 100) as i64)
    }

    /// What a division pays the club `rank` from the top of its results table (0 first), by
    /// league games played: the equal share and its rung of the ladder. A club below the
    /// last rung takes the last.
    pub fn league_money(&self, division: u8, rank: usize) -> Option<Pence> {
        let money = self.division(division)?;
        let ladder = money.local.as_ref().map_or(&[][..], |l| l.ladder.as_slice());
        let rung = ladder.get(rank).or(ladder.last()).copied().unwrap_or(Pence::new(0));
        Some(Pence::new(money.central.pence() + rung.pence()))
    }

    /// A club's next season from the one it finished: league money (at `rank` in its new
    /// division's results table, or without one the rung it holds, the top one after going
    /// down and the last after going up) and solidarity (or its parachute), matchday and commercial income scaled by the
    /// move, running costs by the move, and non-playing staff kept at their share of revenue.
    pub fn next_schedule(
        &self,
        last: &Schedule,
        divisions: (u8, u8),
        parachute: Option<u8>,
        rank: Option<usize>,
        dates: (NaiveDate, NaiveDate),
    ) -> Result<Schedule, FinanceError> {
        self.next_schedule_with(last, divisions, parachute, Pence::ZERO, rank, None, dates)
    }

    /// `next_schedule`, with `relief` (`Bands`) paid by time beside the solidarity, and the
    /// season's `sponsors` for a club that has them: the move then scales only the rest of
    /// its commercial income, for the deals say themselves what it does to them.
    #[allow(clippy::too_many_arguments)]
    pub fn next_schedule_with(
        &self,
        last: &Schedule,
        (from_division, to_division): (u8, u8),
        parachute: Option<u8>,
        relief: Pence,
        rank: Option<usize>,
        sponsors: Option<Sponsors>,
        (from, until): (NaiveDate, NaiveDate),
    ) -> Result<Schedule, FinanceError> {
        let money = self.division(to_division).ok_or(FinanceError::NoDivision(to_division))?;
        let (matchday, commercial, overheads) = if from_division == to_division {
            (100, 100, 100)
        } else {
            let m = self
                .moves
                .iter()
                .find(|m| m.from == from_division && m.to == to_division)
                .ok_or(FinanceError::NoMove(from_division, to_division))?;
            (m.matchday, m.commercial, m.overheads)
        };
        let scale = |amount: Pence, percent: u16| -> Result<Pence, FinanceError> {
            let v = i128::from(amount.pence()) * i128::from(percent) / 100;
            i64::try_from(v).map(Pence::new).map_err(|_| FinanceError::Overflow)
        };
        let mut annual: BTreeMap<u16, Pence> = BTreeMap::new();
        for (&account, &amount) in &last.annual {
            let next = if MATCHDAY.contains(&account) {
                scale(amount, matchday)?
            } else if COMMERCIAL.contains(&account) {
                let deals = sponsors.as_ref().map_or(Pence::ZERO, |s| s.on(account));
                let rest = if sponsors.is_some() { last.by_time(account) } else { amount };
                Pence::new(scale(rest, commercial)?.pence() + deals.pence())
            } else if OVERHEADS.contains(&account) {
                scale(amount, overheads)?
            } else {
                amount
            };
            annual.insert(account, next);
        }
        let holds = money.local.as_ref().is_some_and(|l| !l.ladder.is_empty()) && from_division == to_division;
        let league = match rank {
            None if holds => last.annual(4100),
            None => self.league_money(to_division, if to_division < from_division { usize::MAX } else { 0 }).expect("it pays"),
            Some(rank) => self.league_money(to_division, rank).expect("it pays"),
        };
        annual.insert(4100, league);
        let landing = money.local.as_ref().and_then(|l| l.landing).filter(|_| from_division < to_division);
        annual.insert(4120, parachute.map_or(landing.unwrap_or(money.solidarity), |k| self.parachute(k)));
        if relief.is_positive() {
            let aid = annual.entry(4120).or_insert(Pence::ZERO);
            *aid = Pence::new(aid.pence() + relief.pence());
        }
        let revenue = |a: &BTreeMap<u16, Pence>| -> i128 {
            a.iter()
                .filter(|(code, _)| chart::lookup(**code).is_some_and(|c| c.kind == chart::Kind::Revenue))
                .map(|(_, p)| i128::from(p.pence()))
                .sum()
        };
        let (before, after) = (revenue(&last.annual), revenue(&annual));
        if let Some(staff) = last.annual.get(&STAFF)
            && before > 0
        {
            let v = i128::from(staff.pence()) * after / before;
            annual.insert(STAFF, i64::try_from(v).map(Pence::new).map_err(|_| FinanceError::Overflow)?);
        }
        let payroll_tax = money.local.as_ref().map(|l| l.payroll_tax);
        Ok(Schedule { club: last.club, from, until, annual, payroll_tax, sponsors })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(pounds: i64) -> Pence {
        Pence::new(pounds * 100)
    }

    fn england() -> Turn {
        Turn {
            divisions: vec![
                DivisionMoney { division: 1, central: m(117_600_000), merit: m(3_760_000), solidarity: m(0), local: None },
                DivisionMoney { division: 2, central: m(4_500_000), merit: m(0), solidarity: m(5_350_000), local: None },
                DivisionMoney { division: 3, central: m(1_400_000), merit: m(0), solidarity: m(800_000), local: None },
            ],
            parachute: Parachute { base: m(88_400_000), shares: vec![55, 45, 20], short: 2, long_run: 2, bands: None },
            moves: vec![
                Move { from: 1, to: 2, matchday: 70, commercial: 55, overheads: 60 },
                Move { from: 2, to: 1, matchday: 160, commercial: 200, overheads: 165 },
            ],
            history: BTreeMap::new(),
            results: Vec::new(),
            placed: BTreeMap::new(),
        }
    }

    fn day(y: i32, mo: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, mo, d).unwrap()
    }

    #[test]
    fn the_parachute_runs_two_years_or_three_after_a_long_stay() {
        let turn = england();
        assert_eq!(turn.check(), Ok(()));
        // Down after one season: two years.
        assert_eq!(turn.parachute_year(2026, 2025, 1), Some(1));
        assert_eq!(turn.parachute_year(2027, 2025, 1), Some(2));
        assert_eq!(turn.parachute_year(2028, 2025, 1), None);
        // After two or more: three.
        assert_eq!(turn.parachute_year(2028, 2025, 2), Some(3));
        assert_eq!(turn.parachute_year(2029, 2025, 5), None);
        assert_eq!(turn.parachute_year(2025, 2025, 5), None);
        // spec 07 §5.5: £48.62m, £39.78m and £17.68m.
        assert_eq!(turn.parachute(1), m(48_620_000));
        assert_eq!(turn.parachute(2), m(39_780_000));
        assert_eq!(turn.parachute(3), m(17_680_000));
    }

    #[test]
    fn a_relegated_club_loses_income_and_sheds_costs_by_the_move() {
        let turn = england();
        let last = Schedule {
            club: 7,
            from: day(2026, 9, 9),
            until: day(2027, 6, 30),
            annual: BTreeMap::from([
                (4100, m(117_600_000)),
                (4120, m(0)),
                (4200, m(20_000_000)),
                (4300, m(40_000_000)),
                (5130, m(25_000_000)),
                (5140, m(20_000_000)),
            ]),
            payroll_tax: None, sponsors: None,
        };
        let next = turn.next_schedule(&last, (1, 2), Some(1), None, (day(2027, 7, 1), day(2028, 6, 30))).unwrap();
        assert_eq!(next.from, day(2027, 7, 1));
        assert_eq!(next.annual(4100), m(4_500_000));
        assert_eq!(next.annual(4120), m(48_620_000));
        assert_eq!(next.annual(4200), m(14_000_000));
        assert_eq!(next.annual(4300), m(22_000_000));
        assert_eq!(next.annual(5140), m(12_000_000));
        // A turn saved before the costs moved carries them whole, and saves as it was.
        let old: Move = serde_json::from_str(r#"{"from":1,"to":2,"matchday":70,"commercial":55}"#).unwrap();
        assert_eq!(serde_json::to_string(&old).unwrap(), r#"{"from":1,"to":2,"matchday":70,"commercial":55}"#);
        let before = Turn { moves: vec![old], ..england() };
        let next_before = before.next_schedule(&last, (1, 2), Some(1), None, (day(2027, 7, 1), day(2028, 6, 30))).unwrap();
        assert_eq!(next_before.annual(5140), m(20_000_000));
        // Revenue falls from £177.6m to £89.12m; staff keep their share.
        assert_eq!(i128::from(next.annual(5130).pence()), 2_500_000_000i128 * 8_912_000_000 / 17_760_000_000);
        // Staying up changes only league money, and needs no move.
        let same = turn.next_schedule(&last, (1, 1), None, None, (day(2027, 7, 1), day(2028, 6, 30))).unwrap();
        assert_eq!(same.annual, last.annual);
        assert_eq!(turn.next_schedule(&last, (1, 3), None, None, (day(2027, 7, 1), day(2028, 6, 30))), Err(FinanceError::NoMove(1, 3)));
    }

    #[test]
    fn the_results_table_weighs_the_latest_season_most() {
        let weights = [5, 4, 3, 2, 1];
        let always = |place: u16| vec![Some(place); 5];
        // Of 36 scored places the champion of every season has 15 × 36 = 540 points, the
        // second 525. A club fifth last season and first in the four before has
        // 5 × 32 + 10 × 36 = 520; one first last season and fifth before, 5 × 36 + 10 × 32
        // = 500; one that spent four seasons out of the scored places and won the last
        // has 180, less than an ever-present 24th (15 × 13 = 195).
        let fallen = vec![Some(5), Some(1), Some(1), Some(1), Some(1)];
        let risen = vec![Some(1), Some(5), Some(5), Some(5), Some(5)];
        let new = vec![Some(1), None, None, None, None];
        let clubs = [(9, new), (3, risen), (4, fallen), (2, always(2)), (1, always(1)), (6, always(24)), (8, vec![None; 5]), (7, always(37))];
        // Neither the unplaced nor a 37th place scores; the placed one is the better.
        assert_eq!(results_order(&weights, 36, &clubs), vec![1, 2, 4, 3, 6, 9, 7, 8]);
        // A lead of four places in the latest season (5 × 4 = 20 points) is worth exactly
        // as much as one of five the season before (4 × 5): the better latest place wins.
        let tie = [(1, vec![Some(10), Some(5)]), (2, vec![Some(6), Some(10)])];
        assert_eq!(results_order(&weights, 36, &tie), vec![2, 1]);
    }

    #[test]
    fn a_ladder_pays_by_rank_and_a_club_holds_its_rung_until_it_is_ranked() {
        let mut turn = england();
        turn.parachute = Parachute { base: m(0), shares: vec![], short: 0, long_run: 1, bands: None };
        for (d, ladder) in [(0, vec![m(50), m(30), m(10)]), (1, vec![m(9), m(4)])] {
            turn.divisions[d].central = m(100 - 50 * d as i64);
            turn.divisions[d].local = Some(Local {
                payer: 2, payroll_tax: 6 * (d as u8 + 1), floor: m(0), stance_cap: None, ladder, results: vec![], landing: None,
                swing: None, prizes: vec![],
            });
        }
        assert_eq!(turn.check(), Ok(()));
        // No shares: no parachute in any year, however long the stay.
        assert_eq!(turn.parachute_year(2026, 2025, 9), None);
        let last = Schedule {
            club: 7,
            from: day(2026, 7, 1),
            until: day(2027, 6, 30),
            annual: BTreeMap::from([(4100, m(130))]),
            payroll_tax: Some(6), sponsors: None,
        };
        let league = |from: u8, to: u8, rank: Option<usize>| {
            let next = turn.next_schedule(&last, (from, to), None, rank, (day(2027, 7, 1), day(2028, 6, 30))).unwrap();
            (next.annual(4100), next.payroll_tax)
        };
        assert_eq!(league(1, 1, Some(0)), (m(150), Some(6)));
        assert_eq!(league(1, 1, Some(2)), (m(110), Some(6)));
        assert_eq!(league(1, 1, Some(17)), (m(110), Some(6)));
        // Unranked it keeps what it had; down it takes the top rung, up the last.
        assert_eq!(league(1, 1, None), (m(130), Some(6)));
        assert_eq!(league(1, 2, None), (m(59), Some(12)));
        assert_eq!(league(2, 1, None), (m(110), Some(6)));
        // A ladder that pays a better record less is refused.
        turn.divisions[1].local.as_mut().unwrap().ladder = vec![m(4), m(9)];
        assert_eq!(turn.check(), Err("division 2 pays a better record less".into()));
    }

    /// Spain's fund for the clubs that leave the second division: once, on the way down,
    /// and never beside a parachute.
    #[test]
    fn a_landing_is_paid_for_one_season_and_not_beside_a_parachute() {
        let mut turn = england();
        turn.moves.push(Move { from: 2, to: 3, matchday: 50, commercial: 50, overheads: 50 });
        turn.moves.push(Move { from: 3, to: 2, matchday: 200, commercial: 200, overheads: 200 });
        turn.divisions[2].local = Some(Local {
            payer: 3, payroll_tax: 24, floor: m(0), stance_cap: None, ladder: vec![], results: vec![], landing: Some(m(1_250_000)),
            swing: None, prizes: vec![],
        });
        assert_eq!(turn.check(), Ok(()));
        let last = Schedule {
            club: 7, from: day(2026, 7, 1), until: day(2027, 6, 30), annual: BTreeMap::from([(4100, m(130))]), payroll_tax: None, sponsors: None,
        };
        let aid = |from: u8, to: u8, parachute: Option<u8>| {
            turn.next_schedule(&last, (from, to), parachute, None, (day(2027, 7, 1), day(2028, 6, 30))).unwrap().annual(4120)
        };
        assert_eq!(aid(2, 3, None), m(1_250_000));
        assert_eq!(aid(3, 3, None), m(800_000), "the division's solidarity from the second season on");
        assert_eq!(aid(2, 3, Some(2)), m(39_780_000));
        assert_eq!(aid(3, 2, None), m(5_350_000));
        // A division cannot rank on more seasons than the country's table goes back.
        turn.divisions[2].local.as_mut().unwrap().results = vec![1];
        assert_eq!(turn.check(), Err("division 3 counts more seasons than the country keeps".into()));
    }

    /// Lega Serie A's relegation money (planning/rules/italy.md, 1.5): 10, 15 or 25m by one
    /// season up, two of the last three or three of the last four, 60m a summer, 75m at most,
    /// and a tenth of each payment to Lega B.
    fn italy() -> Bands {
        let band = |seasons, of, amount| Band { seasons, of, amount: m(amount) };
        Bands {
            pot: m(60_000_000),
            cap: m(75_000_000),
            first: m(75_000_000),
            kept: 90,
            levels: vec![band(3, 4, 25_000_000), band(2, 3, 15_000_000), band(1, 1, 10_000_000)],
            history: BTreeMap::new(),
        }
    }

    #[test]
    fn relegation_money_follows_the_seasons_spent_up() {
        let bands = italy();
        assert_eq!(bands.check(), Ok(()));
        let due = |up: &[u16]| bands.due(2026, &up.iter().copied().collect());
        // The three that went down in 2026 and what the league paid them: Verona, up since
        // 2019, 25m; Cremonese, up in 2022/23 and 2025/26 (two of four, one of three), and
        // Pisa 10m each.
        assert_eq!(due(&[2022, 2023, 2024, 2025]), Some(m(25_000_000)));
        assert_eq!(due(&[2022, 2025]), Some(m(10_000_000)));
        assert_eq!(due(&[2025]), Some(m(10_000_000)));
        // Two of the last three, next to each other or not; three of four with a gap.
        assert_eq!(due(&[2024, 2025]), Some(m(15_000_000)));
        assert_eq!(due(&[2023, 2025]), Some(m(15_000_000)));
        assert_eq!(due(&[2022, 2023, 2025]), Some(m(25_000_000)));
        // Nothing to a club that went down a year earlier.
        assert_eq!(due(&[2021, 2022, 2023, 2024]), None);
        assert_eq!(due(&[]), None);
    }

    /// 25 + 10 + 10 leave 15 of 60, which makes the next pot 75. Three long stays claim 75
    /// and take it whole; from a fresh 60 they are cut to four fifths, 20m each.
    #[test]
    fn a_short_pot_cuts_every_claim_alike_and_a_full_one_rolls_over() {
        let bands = italy();
        let (kept, next) = bands.pay(m(60_000_000), &[m(25_000_000), m(10_000_000), m(10_000_000)]);
        assert_eq!((kept, next), (vec![m(22_500_000), m(9_000_000), m(9_000_000)], m(75_000_000)));
        let three = [m(25_000_000); 3];
        assert_eq!(bands.pay(m(75_000_000), &three), (vec![m(22_500_000); 3], m(60_000_000)));
        assert_eq!(bands.pay(m(60_000_000), &three), (vec![m(18_000_000); 3], m(60_000_000)));
        // Nobody claims: the pot stops at its cap.
        assert_eq!(bands.pay(m(75_000_000), &[]), (vec![], m(75_000_000)));
        // It never pays out more than it holds, whatever is asked.
        for pot in [0, 1, 7, 100, 4_999] {
            for claims in [[3, 5, 11], [2_500, 1_500, 1_000], [9_999, 1, 1]] {
                let (kept, _) = Bands { kept: 100, ..italy() }.pay(Pence::new(pot), &claims.map(Pence::new));
                let paid: i64 = kept.iter().map(|p| p.pence()).sum();
                assert!(paid <= pot && paid <= claims.iter().sum::<i64>());
                assert!(paid + 2 >= pot.min(claims.iter().sum()), "a penny a club at most is lost to rounding");
            }
        }
    }

    #[test]
    fn relief_is_paid_beside_the_solidarity_for_one_season() {
        let turn = england();
        let last = Schedule {
            club: 7, from: day(2026, 7, 1), until: day(2027, 6, 30),
            annual: BTreeMap::from([(4100, m(117_600_000))]), payroll_tax: None, sponsors: None,
        };
        let days = (day(2027, 7, 1), day(2028, 6, 30));
        let down = turn.next_schedule_with(&last, (1, 2), None, m(9_000_000), None, None, days).unwrap();
        assert_eq!(down.annual(4120), m(14_350_000));
        let after = turn.next_schedule(&down, (2, 2), None, None, days).unwrap();
        assert_eq!(after.annual(4120), m(5_350_000));
    }

    /// The Super Lig's top six share 393 between them (126, 101, 76, 51, 26 and 13), and a
    /// league that pays merit alone pays what it always did.
    #[test]
    fn places_pay_merit_and_prizes() {
        let turn = england();
        let premier = turn.division(1).unwrap();
        assert_eq!(premier.place_money(1, 20), 20 * 376_000_000);
        assert_eq!(premier.place_money(20, 20), 376_000_000);
        assert!(!turn.division(2).unwrap().pays_places());
        let mut lig = turn.division(3).unwrap().clone();
        lig.local = Some(Local {
            payer: 2, payroll_tax: 2, floor: m(0), stance_cap: None, ladder: vec![], results: vec![], landing: None, swing: Some(m(5)),
            prizes: [126, 101, 76, 51, 26, 13].map(m).to_vec(),
        });
        assert!(lig.pays_places());
        assert_eq!((1..=18).map(|place| lig.place_money(place, 18)).sum::<i128>(), 39_300);
        assert_eq!((lig.place_money(6, 18), lig.place_money(7, 18), lig.swing()), (1_300, 0, 500));
    }
}
