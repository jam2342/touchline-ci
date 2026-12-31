//! What UEFA pays its clubs, to the cent and to the day (rules/uefa.md, "Money"; Circular
//! 48/2026). Euros, in cents. UEFA has printed 2026/27 only, so later seasons pay the same on
//! the same days of the same weeks (*prior*).
//!
//! **The pot is the total.** Everything a competition pays is stated but one thing, and that
//! is what makes the sum come out: the ranking shares. The part of a win that nobody takes
//! from a draw goes into them (UEFA says so), and here they are the whole of what is left of
//! the pot once all else is paid. Without a draw that makes a share €274,399 in the Champions
//! League, €75,733 and €27,333 in the others, against €275,000, €75,000 and €28,000 in the
//! circular, which rounds them.
//!
//! **What UEFA does not say**, and what stands in for it:
//! - which country's broadcasters pay most: the order of the access list;
//! - the order of clubs inside a country: their five-year coefficients;
//! - each club's ten-year coefficient: its five-year one;
//! - when qualifying is paid: with the start of the Europa League;
//! - the day in October for the last of the starting fee: the third Friday;
//! - where the rest of qualifying's pot goes: `unspent` says how much that is, and nobody
//!   gets it. Nor is `SOLIDARITY` shared out, for the split is not known.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use chrono::{Duration, NaiveDate};
use serde::Deserialize;

use super::abroad::{self, level_from};
use super::access::Stage;
use super::calendar::{Calendar, calendar};
use super::continent::Continent;
use super::edition::Edition;
use super::{Competition, OPENING, Round};
use crate::TeamId;

/// For clubs that did not play in Europe, in cents: 7% of the gross. How it is split by
/// country is in a circular that was not found.
pub const SOLIDARITY: i64 = 308_000_000 * 100;

const SUPER_CUP: u16 = 0x0831;

/// What a payment is for.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum What {
    SuperCup,
    /// Out in the Champions League's play-offs.
    PlayOffLoser,
    Start,
    StartBalance,
    /// The value pillar, three quarters and then the rest.
    Value,
    ValueBalance,
    /// Wins and draws in the first half of the league phase, and in the second.
    Results,
    LaterResults,
    /// Shares for the place in the table, and the extra for the first eight and the next.
    Ranking,
    Place,
    /// Reaching a round.
    Reached(Round),
    Winner,
    /// A round of qualifying played, going out of the Conference League's, and a champion
    /// that is in no league phase.
    Qualifying,
    OutOfQualifying,
    Champion,
}

impl What {
    /// In words, after the competition's name.
    pub fn title(self) -> &'static str {
        match self {
            What::SuperCup => "the Super Cup",
            What::PlayOffLoser => "out in the play-offs",
            What::Start => "starting fee",
            What::StartBalance => "the rest of the starting fee",
            What::Value => "value pillar",
            What::ValueBalance => "the rest of the value pillar",
            What::Results => "results, first half",
            What::LaterResults => "results, second half",
            What::Ranking => "ranking shares",
            What::Place => "a place in the first sixteen",
            What::Reached(Round::KnockoutPlayOff) => "the knockout play-offs",
            What::Reached(Round::Sixteen) => "the round of 16",
            What::Reached(Round::Quarter) => "the quarter-finals",
            What::Reached(Round::Semi) => "the semi-finals",
            What::Reached(_) => "the final",
            What::Winner => "winning it",
            What::Qualifying => "rounds played",
            What::OutOfQualifying => "out of the Conference League's",
            What::Champion => "a champion in no league phase",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Payment {
    pub on: NaiveDate,
    pub club: TeamId,
    /// The pot it comes out of; qualifying has one of its own.
    pub competition: Option<Competition>,
    pub what: What,
    pub cents: i64,
}

#[derive(Deserialize)]
struct Start {
    down: i64,
    balance: i64,
}

#[derive(Deserialize)]
struct Value {
    total: Option<i64>,
    european_part: Option<f64>,
    share_european: i64,
    share_other: i64,
}

/// One competition's amounts, in euros as printed.
#[derive(Deserialize)]
struct Prizes {
    total: i64,
    #[serde(default)]
    league_play_off_losers: i64,
    start: Start,
    win: i64,
    draw: i64,
    #[serde(rename = "ranking_share")]
    #[cfg_attr(not(test), allow(dead_code))]
    share: i64,
    top8: i64,
    ninth_to_16th: i64,
    #[serde(rename = "KPO")]
    play_off: i64,
    #[serde(rename = "R16")]
    sixteen: i64,
    #[serde(rename = "QF")]
    quarter: i64,
    #[serde(rename = "SF")]
    semi: i64,
    #[serde(rename = "final")]
    last: i64,
    winner: i64,
    value: Value,
}

impl Prizes {
    fn reached(&self, round: Round) -> i64 {
        match round {
            Round::KnockoutPlayOff => self.play_off,
            Round::Sixteen => self.sixteen,
            Round::Quarter => self.quarter,
            Round::Semi => self.semi,
            Round::Final => self.last,
            _ => 0,
        }
    }

    /// The two halves of the value pillar, in cents.
    fn value(&self) -> [i64; 2] {
        match (self.value.total, self.value.european_part) {
            (Some(total), Some(part)) => {
                let european = (part * 100.0).round() as i64 * total;
                [european, 100 * total - european]
            }
            _ => [self.value.share_european, self.value.share_other].map(|s| 100 * SHARES * s),
        }
    }
}

#[derive(Deserialize)]
struct SuperCup {
    each: i64,
    winner_extra: i64,
}

#[derive(Deserialize)]
struct Qualifying {
    per_round_played: i64,
    out_of_uecl: BTreeMap<String, i64>,
    champion_in_no_league_phase: i64,
}

#[derive(Deserialize)]
struct Money {
    qualifying_pot: i64,
    super_cup: SuperCup,
    competitions: BTreeMap<String, Prizes>,
    qualifying: Qualifying,
    paid_on: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

fn money() -> &'static Money {
    static MONEY: OnceLock<Money> = OnceLock::new();
    MONEY.get_or_init(|| {
        serde_json::from_str(include_str!("../../../../data/uefa/money-2026-27.json")).expect("money-2026-27.json is valid")
    })
}

fn prizes(competition: Competition) -> &'static Prizes {
    &money().competitions[competition.key()]
}

/// 36 for the first down to 1 for the last.
const SHARES: i64 = 666;

/// Splits `total` by weight with nothing lost: the largest remainders get the odd cents, and
/// level ones in the order given.
fn split(total: i64, weights: &[i64]) -> Vec<i64> {
    let sum: i128 = weights.iter().map(|&w| i128::from(w)).sum();
    let exact = |w: i64| i128::from(total) * i128::from(w);
    let mut parts: Vec<i64> = weights.iter().map(|&w| (exact(w) / sum) as i64).collect();
    let mut order: Vec<usize> = (0..weights.len()).collect();
    order.sort_by_key(|&i| std::cmp::Reverse(exact(weights[i]) % sum));
    let left = (total - parts.iter().sum::<i64>()) as usize;
    for &i in &order[..left] {
        parts[i] += 1;
    }
    parts
}

/// The day the circular pays this on, moved with the season's calendar.
fn day(competition: Competition, text: &str, calendar: &Calendar) -> NaiveDate {
    let days = &money().paid_on[competition.key()];
    let on = days.iter().find(|(_, whats)| whats.iter().any(|w| w == text)).unwrap_or_else(|| panic!("{text} has a day")).0;
    let first: NaiveDate = if on.len() == 7 {
        // "2027-10": the third Friday.
        let first: NaiveDate = format!("{on}-01").parse().expect("a month");
        let friday = (11 - i64::from(chrono::Datelike::weekday(&first).number_from_monday()) + 1) % 7;
        first + Duration::days(friday + 14)
    } else {
        on.parse().expect("a day")
    };
    let opens = |c: &Calendar| c.days(Competition::Champions, Round::League, 0)[0];
    first + (opens(calendar) - opens(&super::calendar::calendar(OPENING)))
}

/// Everything UEFA owes for the season as far as it has gone, in order of its days. What is
/// owed can be read long before it is paid: a caller pays what `on` has come for.
pub fn payments(continent: &Continent, edition: &Edition) -> Vec<Payment> {
    let calendar = calendar(edition.year);
    let runs = edition.runs();
    let mut all = Vec::new();
    for c in Competition::ALL {
        let prizes = prizes(c);
        let mut pay = |club: TeamId, what: What, on: &str, cents: i64| {
            if cents > 0 {
                all.push(Payment { on: day(c, on, &calendar), club, competition: Some(c), what, cents });
            }
        };
        let Some(league) = &edition.leagues[c as usize] else { continue };
        // Paid whatever happens, and before anyone has played.
        let mut fixed = 0;
        for &club in &league.clubs {
            pay(club, What::Start, "start.down", 100 * prizes.start.down);
            pay(club, What::StartBalance, "start.balance", 100 * prizes.start.balance);
            fixed += 100 * (prizes.start.down + prizes.start.balance);
        }
        for (club, cents) in value(continent, edition, c) {
            let first = cents * 3 / 4;
            pay(club, What::Value, "value 75%", first);
            pay(club, What::ValueBalance, "value 25%", cents - first);
            fixed += cents;
        }
        if c == Competition::Champions {
            for (i, club) in super_cup(continent).into_iter().enumerate() {
                let cup = &money().super_cup;
                let cents = 100 * (cup.each + if i == 0 { cup.winner_extra } else { 0 });
                pay(club, What::SuperCup, "Super Cup", cents);
                fixed += cents;
            }
            // Only the play-offs: a club out in the third round is paid by the Europa League.
            for tie in edition.ties.iter().filter(|t| t.stage.competition == c && t.stage.round == Round::PlayOff) {
                if let Some(club) = tie.lost_by() {
                    pay(club, What::PlayOffLoser, "play-off losers", 100 * prizes.league_play_off_losers);
                }
                fixed += 100 * prizes.league_play_off_losers;
            }
        }
        // Results. Sixteen meet in the play-offs and the round of 16, then 8, 4 and 2.
        let mut draws = 0;
        let half = c.matchdays() as u8 / 2;
        let days = [format!("results, matchdays 1 to {half}"), format!("results, matchdays {} to {}", half + 1, 2 * half)];
        let mut results: BTreeMap<(TeamId, bool), i64> = BTreeMap::new();
        for f in edition.fixtures.iter().filter(|f| f.key.competition == c && f.key.round == Round::League) {
            let Some(played) = f.result else { continue };
            draws += i64::from(played.goals[0] == played.goals[1]);
            for (side, club) in [f.key.home, f.key.away].into_iter().enumerate() {
                let (own, other) = (played.goals[side], played.goals[1 - side]);
                let euros = if own > other { prizes.win } else if own == other { prizes.draw } else { 0 };
                *results.entry((club, f.number > half)).or_default() += 100 * euros;
            }
        }
        for ((club, later), cents) in results {
            let what = if later { What::LaterResults } else { What::Results };
            pay(club, what, &days[usize::from(later)], cents);
        }
        let matches = 18 * c.matchdays() as i64;
        fixed += 100 * (matches * prizes.win - draws * (prizes.win - 2 * prizes.draw));
        fixed += 100 * 8 * (prizes.top8 + prizes.ninth_to_16th);
        for round in Round::KNOCKOUTS {
            fixed += 100 * reach(round) * prizes.reached(round);
        }
        fixed += 100 * prizes.winner;
        if league.finished {
            let shares: Vec<i64> = (1..=36).rev().collect();
            let ranking = split(100 * prizes.total - fixed, &shares);
            for (place, row) in league.table.iter().enumerate() {
                pay(row.club, What::Ranking, "ranking shares", ranking[place]);
                let extra = match place { 0..8 => prizes.top8, 8..16 => prizes.ninth_to_16th, _ => 0 };
                pay(row.club, What::Place, "top8 and ninth_to_16th", 100 * extra);
            }
        }
        for tie in edition.ties.iter().filter(|t| t.stage.competition == c && t.stage.round > Round::League) {
            for club in tie.clubs.into_iter().flatten() {
                pay(club, What::Reached(tie.stage.round), tie.stage.round.key(), 100 * prizes.reached(tie.stage.round));
            }
        }
        if let Some(club) = edition.winner(c) {
            pay(club, What::Winner, "winner", 100 * prizes.winner);
        }
    }
    all.extend(qualifying(edition, &runs, day(Competition::Europa, "start.down", &calendar), continent));
    all.sort_by_key(|p| (p.on, p.club, p.competition, p.what));
    all
}

/// The day a payment is owed from: when the last thing it is for is over. It is always paid
/// later than that.
pub fn earned(payment: &Payment, calendar: &Calendar) -> NaiveDate {
    let Some(c) = payment.competition else {
        return *calendar.draws.league.iter().max().expect("three draws");
    };
    let end = |round: Round, leg: usize| *calendar.days(c, round, leg).last().expect("a day");
    match payment.what {
        What::SuperCup => calendar.super_cup,
        What::PlayOffLoser => end(Round::PlayOff, 1),
        What::Results => end(Round::League, c.matchdays() / 2 - 1),
        What::LaterResults | What::Ranking | What::Place => end(Round::League, c.matchdays() - 1),
        What::Reached(Round::Final) | What::Winner => end(Round::Final, 0),
        What::Reached(round) => calendar.days(c, round, 0)[0],
        _ => calendar.draws.league[c as usize],
    }
}

/// How many clubs reach each round of the knockouts.
fn reach(round: Round) -> i64 {
    match round {
        Round::KnockoutPlayOff | Round::Sixteen => 16,
        Round::Quarter => 8,
        Round::Semi => 4,
        _ => 2,
    }
}

/// What the 36 clubs of a league phase get between them, shared evenly: the season a board
/// plans on before its own is played. All but the ranking is what a mean club earns, as every
/// match pays a win's money once, and the ranking is what is left if no draw adds to it.
pub fn usual(club: TeamId, c: Competition, year: i32) -> Vec<Payment> {
    let (prizes, calendar, money) = (prizes(c), calendar(year), money());
    let half = c.matchdays() as i64 / 2;
    let days = [format!("results, matchdays 1 to {half}"), format!("results, matchdays {} to {}", half + 1, 2 * half)];
    let value: i64 = prizes.value().iter().sum();
    let places = 100 * 8 * (prizes.top8 + prizes.ninth_to_16th);
    let mut rest = 100 * prizes.total - 36 * 100 * (prizes.start.down + prizes.start.balance) - value - places
        - 100 * 36 * half * prizes.win - 100 * prizes.winner;
    if c == Competition::Champions {
        rest -= 100 * (2 * money.super_cup.each + money.super_cup.winner_extra + 7 * prizes.league_play_off_losers);
    }
    let knockouts = Round::KNOCKOUTS.map(|round| (round, 100 * reach(round) * prizes.reached(round)));
    rest -= knockouts.iter().map(|(_, cents)| cents).sum::<i64>();
    let results = 36 * 100 * prizes.win * half / 2;
    let mut all = vec![
        (What::Start, "start.down", 36 * 100 * prizes.start.down),
        (What::StartBalance, "start.balance", 36 * 100 * prizes.start.balance),
        (What::Value, "value 75%", value * 3 / 4),
        (What::ValueBalance, "value 25%", value - value * 3 / 4),
        (What::Results, days[0].as_str(), results),
        (What::LaterResults, days[1].as_str(), results),
        (What::Ranking, "ranking shares", rest),
        (What::Place, "top8 and ninth_to_16th", places),
        (What::Winner, "winner", 100 * prizes.winner),
    ];
    all.extend(knockouts.map(|(round, cents)| (What::Reached(round), round.key(), cents)));
    all.into_iter()
        .map(|(what, text, cents)| Payment { on: day(c, text, &calendar), club, competition: Some(c), what, cents: cents / 36 })
        .collect()
}

/// What a club of a season may still expect beyond what `payments` has for it, if it does as
/// the mean club does: all of the league phase it cannot fall below, or, once that is drawn,
/// the rest of its results, its place and the rounds to come. Nothing after the league phase.
pub fn expected(continent: &Continent, edition: &Edition, club: TeamId) -> Vec<Payment> {
    let Some(c) = league_of(continent, edition, club) else { return Vec::new() };
    let mut all = usual(club, c, edition.year);
    let Some(league) = &edition.leagues[c as usize] else { return all };
    if league.finished {
        return Vec::new();
    }
    all.retain(|p| !matches!(p.what, What::Start | What::StartBalance | What::Value | What::ValueBalance));
    let half = c.matchdays() as u8 / 2;
    let left = |later: bool| edition.fixtures.iter().filter(|f| {
        f.key.competition == c && f.key.round == Round::League && f.result.is_none() && (f.number > half) == later
            && (f.key.home == club || f.key.away == club)
    }).count() as i64;
    for p in &mut all {
        match p.what {
            What::Results => p.cents = p.cents * left(false) / i64::from(half),
            What::LaterResults => p.cents = p.cents * left(true) / i64::from(half),
            _ => {}
        }
    }
    all.retain(|p| p.cents > 0);
    all
}

/// The league phase a club is in, or while it is still in qualifying the one it cannot fall
/// below.
pub fn league_of(continent: &Continent, edition: &Edition, club: TeamId) -> Option<Competition> {
    if let Some(c) = Competition::ALL.into_iter().find(|&c| edition.leagues[c as usize].as_ref().is_some_and(|l| l.clubs.contains(&club))) {
        return Some(c);
    }
    let mut stage = continent.field.entries.iter().find(|e| e.club == club)?.stage;
    while stage.round != Round::League {
        let tie = edition.ties.iter().find(|t| t.stage.round == stage.round && t.stage.competition == stage.competition && t.clubs.contains(&Some(club)));
        stage = if tie.is_some_and(|t| t.won_by() == Some(club)) { stage.leads_to()? } else { stage.drops_to()? };
    }
    // Its league phase is drawn, and it is not in it.
    edition.leagues[stage.competition as usize].is_none().then_some(stage.competition)
}

/// The league phase's home matches of a mean club, each with an away one, and the knockouts':
/// 44 of them before the final, among 36 clubs. In thousandths, on a day of the round.
pub fn usual_nights(c: Competition, year: i32) -> Vec<(NaiveDate, i64)> {
    let calendar = calendar(year);
    let league = (1..c.matchdays()).step_by(2).map(|n| (calendar.days(c, Round::League, n)[0], 1_000));
    league.chain([(calendar.days(c, Round::Sixteen, 0)[0], KNOCKOUT_NIGHTS)]).collect()
}

/// 16, 16, 8 and 4 ties, each with one match at each ground.
pub const KNOCKOUT_NIGHTS: i64 = 44 * 1_000 / 36;

/// Each club's part of the value pillar, in cents.
fn value(continent: &Continent, edition: &Edition, c: Competition) -> Vec<(TeamId, i64)> {
    let league = edition.leagues[c as usize].as_ref().expect("it is drawn");
    let ranking = continent.ledger.access_ranking(edition.year);
    let coefficients = continent.ledger.seeding(
        &league.clubs.iter().map(|&t| (t, edition.entered[&t])).collect::<Vec<_>>(), edition.year,
    );
    let place = |list: &[TeamId], club: TeamId| list.iter().position(|&t| t == club).expect("it is one of the 36");
    let mut market = coefficients.clone();
    market.sort_by_key(|t| ranking.iter().position(|a| *a == edition.entered[t]));
    // The mean of the two ranks, and level clubs by coefficient.
    let mut european = coefficients.clone();
    european.sort_by_key(|&t| place(&market, t) + place(&coefficients, t));
    let shares: Vec<i64> = (1..=36).rev().collect();
    let [first, second] = prizes(c).value();
    let (first, second) = (split(first, &shares), split(second, &shares));
    league.clubs.iter().map(|&t| (t, first[place(&european, t)] + second[place(&coefficients, t)])).collect()
}

/// The Super Cup's two clubs, its winner first: last season's holders of the first two titles
/// at levels from their coefficients, on neutral ground. It is played nowhere else.
pub fn super_cup(continent: &Continent) -> [TeamId; 2] {
    let [champions, europa, _] = continent.holders;
    let level = |(club, association)| {
        let ledger = &continent.ledger;
        level_from(ledger.club_five(club, association, continent.year), ledger.association_five(association, continent.year))
    };
    let levels = [level(champions), level(europa)];
    let stream = continent.rng().stream(SUPER_CUP, continent.year as u64, 0, 1);
    let played = abroad::settle(stream, levels, true, 0, abroad::quick(stream, levels, true));
    let first = match played.shootout {
        Some(side) => side == 0,
        None => played.goals[0] > played.goals[1],
    };
    if first { [champions.0, europa.0] } else { [europa.0, champions.0] }
}

/// What qualifying pays, once every play-off is over.
fn qualifying(edition: &Edition, runs: &BTreeMap<TeamId, super::coefficients::Run>, on: NaiveDate, continent: &Continent) -> Vec<Payment> {
    let ties: Vec<_> = edition.ties.iter().filter(|t| t.stage.round.is_qualifying()).collect();
    if ties.iter().any(|t| t.winner.is_none()) || edition.leagues.iter().any(Option::is_none) {
        return Vec::new();
    }
    let amounts = &money().qualifying;
    let mut all = Vec::new();
    for (&club, run) in runs {
        let mut pay = |what: What, euros: i64| {
            if euros > 0 {
                all.push(Payment { on, club, competition: None, what, cents: 100 * euros });
            }
        };
        let own: Vec<(Stage, bool)> =
            ties.iter().filter(|t| t.clubs.contains(&Some(club))).map(|t| (t.stage, t.won_by() == Some(club))).collect();
        if own.iter().any(|(s, _)| s.competition == Competition::Champions && s.round == Round::PlayOff) {
            continue;
        }
        // No fee for the league path's third round lost, or the Europa League's play-offs
        // won: those clubs are in a league phase.
        let paid = own.iter().filter(|&&(s, won)| {
            let up = s.competition == Competition::Champions && !s.champions && s.round == Round::Q3 && !won;
            let through = s.competition == Competition::Europa && s.round == Round::PlayOff && won;
            !up && !through
        });
        pay(What::Qualifying, amounts.per_round_played * paid.count() as i64);
        if let Some(round) = run.out {
            pay(What::OutOfQualifying, amounts.out_of_uecl[round.key()]);
        }
        let champion = continent.field.entries.iter().any(|e| e.club == club && e.stage.champions);
        if champion && !in_a_league(edition, club) {
            pay(What::Champion, amounts.champion_in_no_league_phase);
        }
    }
    all
}

fn in_a_league(edition: &Edition, club: TeamId) -> bool {
    edition.leagues.iter().flatten().any(|l| l.clubs.contains(&club))
}

/// What is left of the qualifying pot after these payments, in cents.
pub fn unspent(payments: &[Payment]) -> i64 {
    100 * money().qualifying_pot - payments.iter().filter(|p| p.competition.is_none()).map(|p| p.cents).sum::<i64>()
}

#[cfg(test)]
mod tests {
    use super::super::Association;
    use super::super::continent::tests::{SIX, finish, own_domestic};
    use super::*;

    /// Over a season each pot is paid out to the cent, whatever was drawn, in three countries
    /// and three seasons.
    #[test]
    fn every_pot_is_paid_out_to_the_cent() {
        for (i, own) in SIX.into_iter().enumerate().step_by(2) {
            let mut continent = Continent::opening(i as u64, Association::named(own).unwrap());
            for _ in 0..3 {
                let (done, _) = finish(&continent);
                let paid = payments(&continent, &done);
                for (c, pot) in Competition::ALL.into_iter().zip([2_467_000_000_i64, 565_000_000, 285_000_000]) {
                    let sum: i64 = paid.iter().filter(|p| p.competition == Some(c)).map(|p| p.cents).sum();
                    assert_eq!(sum, 100 * pot, "{own} {} {}", continent.year, c.name());
                }
                assert!(paid.iter().all(|p| p.cents > 0));
                // Qualifying pays 105 ties or so twice over at 175,000 and little else.
                assert!((0..100 * 132_000_000).contains(&unspent(&paid)));
                println!("{} qualifying leaves {:.1}m of 132m", continent.year, unspent(&paid) as f64 / 1e8);
                continent = continent.turn(&done, own_domestic(&continent));
            }
        }
    }

    /// Worked by hand. A share of the ranking with no draw is what the pot leaves over 666.
    /// Champions League, in millions: 2,467 − 9 (Super Cup) − 7 × 4.29 − 36 × 18.62 − 853 −
    /// 144 × 2.1 − 8 × 3 − 16 × 1 − 16 × 11 − 8 × 12.5 − 4 × 15 − 2 × 18.5 − 6.5 = 182.75,
    /// and 182.75 / 666 is 0.27440. Each draw leaves 700,000 more.
    #[test]
    fn a_share_is_what_the_circular_rounds() {
        let left = [
            2_467.0 - 9.0 - 7.0 * 4.29 - 36.0 * 18.62 - 853.0 - 144.0 * 2.1 - 24.0 - 16.0 - 176.0 - 100.0 - 60.0 - 37.0 - 6.5,
            565.0 - 36.0 * 4.31 - 666.0 * 0.297 - 144.0 * 0.45 - 7.2 - 4.8 - 28.0 - 20.0 - 16.8 - 14.0 - 6.0,
            285.0 - 36.0 * 3.17 - 666.0 * 0.086 - 108.0 * 0.4 - 4.8 - 3.2 - 12.8 - 10.4 - 10.0 - 8.0 - 3.0,
        ];
        let continent = Continent::opening(8, Association::named("Italy").unwrap());
        let (done, _) = finish(&continent);
        let paid = payments(&continent, &done);
        for (i, c) in Competition::ALL.into_iter().enumerate() {
            let share = left[i] / 666.0;
            // The circular's figure is rounded to the nearest thousand or five.
            assert!((share - prizes(c).share as f64 / 1e6).abs() < 0.001, "{} {share}", c.name());
            let league = done.leagues[i].as_ref().unwrap();
            let draws = done.fixtures.iter().filter(|f| f.key.competition == c && f.key.round == Round::League)
                .filter(|f| { let g = f.result.unwrap().goals; g[0] == g[1] }).count() as f64;
            let whole = left[i] + draws * (prizes(c).win - 2 * prizes(c).draw) as f64 / 1e6;
            let of = |place: usize| paid.iter().find(|p| p.club == league.table[place].club && p.what == What::Ranking).unwrap().cents as f64 / 1e8;
            assert!((of(0) - 36.0 * whole / 666.0).abs() < 1e-7 && (of(35) - whole / 666.0).abs() < 1e-7);
        }
    }

    /// Worked example 8: every match won and first throughout is €110.82m before the value
    /// pillar, at the circular's rounded share.
    #[test]
    fn a_perfect_season_is_110_82_million() {
        let p = prizes(Competition::Champions);
        let knockouts: i64 = [Round::Sixteen, Round::Quarter, Round::Semi, Round::Final].map(|r| p.reached(r)).iter().sum();
        let sum = p.start.down + p.start.balance + 8 * p.win + 36 * p.share + p.top8 + knockouts + p.winner;
        assert_eq!(sum, 110_820_000);
    }

    /// Each club's season adds up from what it did, by the figures in rules/uefa.md; and the
    /// value pillar runs from 1.28m for a club last on both lists to 46.1m for one first on
    /// both (36 to 1: 853m / 666 = 1.2808m).
    #[test]
    fn a_clubs_payments_follow_its_run() {
        let continent = Continent::opening(3, Association::named("France").unwrap());
        let (done, _) = finish(&continent);
        let paid = payments(&continent, &done);
        for (club, run) in done.runs() {
            let Some(league) = run.league else { continue };
            let c = league.competition;
            let sum = |f: &dyn Fn(What) -> bool| paid.iter().filter(|p| p.club == club && p.competition == Some(c) && f(p.what)).map(|p| p.cents).sum::<i64>();
            let row = &done.leagues[c as usize].as_ref().unwrap().table[league.place];
            let results = [[210, 70], [45, 15], [40, 0]][c as usize];
            let draw = if c == Competition::Conference { 133_000 } else { results[1] * 10_000 };
            assert_eq!(sum(&|w| matches!(w, What::Results | What::LaterResults)), 100 * (i64::from(row.won) * results[0] * 10_000 + i64::from(row.drawn) * draw));
            let stages = [[1_000, 11_000, 12_500, 15_000, 18_500, 6_500], [300, 1_750, 2_500, 4_200, 7_000, 6_000], [200, 800, 1_300, 2_500, 4_000, 3_000]][c as usize];
            let played_off = (8..24).contains(&league.place);
            let mut want = if played_off { stages[0] } else { 0 };
            want += stages[1..1 + league.rounds as usize].iter().sum::<i64>();
            want += if done.winner(c) == Some(club) { stages[5] } else { 0 };
            assert_eq!(sum(&|w| matches!(w, What::Reached(_) | What::Winner)), 100_000 * want, "{club:?}");
            let value = sum(&|w| matches!(w, What::Value | What::ValueBalance));
            if c == Competition::Champions {
                assert!((128_000_000..=4_611_000_000).contains(&value), "{value}");
            }
        }
    }

    /// The days of the circular, and later seasons' in step with the calendar: nothing is paid
    /// before it is won, and all in order.
    #[test]
    fn payments_come_on_their_days_and_after_what_they_are_for() {
        let mut continent = Continent::opening(6, Association::named("Spain").unwrap());
        for year in 2026..2030 {
            let (done, _) = finish(&continent);
            let paid = payments(&continent, &done);
            if year == 2026 {
                let on = |c: Competition, what: What| paid.iter().find(|p| p.competition == Some(c) && p.what == what).unwrap().on.to_string();
                assert_eq!(on(Competition::Champions, What::Start), "2026-09-18");
                assert_eq!(on(Competition::Europa, What::Start), "2026-09-25");
                assert_eq!(on(Competition::Conference, What::Ranking), "2027-01-15");
                assert_eq!(on(Competition::Champions, What::Reached(Round::Semi)), "2027-05-14");
                assert_eq!(on(Competition::Champions, What::StartBalance), "2027-10-15");
            }
            let days = calendar(year);
            for p in &paid {
                assert!(p.on > earned(p, &days), "{year} {p:?}");
            }
            assert!(paid.windows(2).all(|w| w[0].on <= w[1].on));
            continent = continent.turn(&done, own_domestic(&continent));
        }
    }

    /// By hand, in millions: the mean Champions League club gets (2,467 - 9 for the Super Cup
    /// - 7 x 4.29 for August's losers) / 36 = 67.44, the Europa League's 565 / 36 = 15.69 and
    /// the Conference League's 285 / 36 = 7.92. And 44 home ties among 36 clubs are 1.222 each.
    #[test]
    fn the_usual_season_is_a_thirty_sixth_of_the_pot() {
        for (c, pot) in Competition::ALL.into_iter().zip([2_467.0 - 9.0 - 30.03, 565.0, 285.0]) {
            for year in [2026, 2031] {
                let all = usual(TeamId(1), c, year);
                let sum = all.iter().map(|p| p.cents).sum::<i64>() as f64 / 1e8;
                assert!((sum - pot / 36.0).abs() < 1e-6, "{} {sum}", c.name());
                assert!(all.iter().all(|p| p.cents > 0 && p.on > earned(p, &calendar(year))));
            }
            assert_eq!(usual_nights(c, 2027).iter().map(|n| n.1).sum::<i64>(), if c == Competition::Conference { 4_222 } else { 5_222 });
        }
    }

    /// What the 36 have been told and what they may still expect add up to the pot, less what
    /// the circular's other money takes: in September, half way, and in February, whoever won.
    /// Before the draw nobody can fall below the league phase he ends in, or one lower.
    #[test]
    fn told_and_expected_make_up_the_pot() {
        let mut continent = Continent::opening(5, Association::named("Germany").unwrap());
        for year in 2026..2028 {
            let (done, played) = finish(&continent);
            let at = |month: u32, d: u32, y: i32| format!("{y}-{month:02}-{d:02}T12:00:00Z").parse().unwrap();
            for now in [at(9, 1, year), at(11, 15, year), at(12, 20, year), at(1, 15, year + 1)] {
                let known = played.iter().filter(|(k, _)| done.fixtures.iter().any(|f| f.key == **k && f.at <= now)).map(|(k, p)| (*k, *p)).collect();
                let seen = continent.edition(&known, now);
                let told = payments(&continent, &seen);
                for (c, pot) in Competition::ALL.into_iter().zip([2_467_000_000_i64, 565_000_000, 285_000_000]) {
                    let league = seen.leagues[c as usize].as_ref().unwrap();
                    if league.finished {
                        assert!(league.clubs.iter().all(|&t| expected(&continent, &seen, t).is_empty()));
                        continue;
                    }
                    let mut sum: i64 = told.iter().filter(|p| p.competition == Some(c)).map(|p| p.cents).sum();
                    sum += league.clubs.iter().flat_map(|&t| expected(&continent, &seen, t)).map(|p| p.cents).sum::<i64>();
                    // Each draw so far has left a part of a win to a ranking not yet shared out.
                    let draws = seen.fixtures.iter().filter(|f| f.key.competition == c && f.key.round == Round::League)
                        .filter(|f| f.result.is_some_and(|r| r.goals[0] == r.goals[1])).count() as i64;
                    let missing = 100 * (pot - draws * (prizes(c).win - 2 * prizes(c).draw)) - sum;
                    assert!((0..36 * 40).contains(&missing), "{year} {} {missing}", c.name());
                }
            }
            for now in [at(7, 1, year), at(8, 10, year)] {
                let seen = continent.edition(&BTreeMap::new(), now);
                for entry in &continent.field.entries {
                    let end = Competition::ALL.into_iter().find(|&c| done.leagues[c as usize].as_ref().unwrap().clubs.contains(&entry.club));
                    let bound = league_of(&continent, &seen, entry.club);
                    assert!(bound.is_none() || end.is_some_and(|end| end <= bound.unwrap()), "{year} {entry:?} {bound:?} {end:?}");
                    assert!(entry.stage.round != Round::League || bound == end);
                }
            }
            continent = continent.turn(&done, own_domestic(&continent));
        }
    }

    /// Splits lose nothing, and the odd cents go to the largest remainders: 100 by 3, 2 and 2
    /// is 42.86, 28.57 and 28.57, so 43, 29 and 28.
    #[test]
    fn splits_lose_no_cent() {
        assert_eq!(split(100, &[3, 2, 2]), [43, 29, 28]);
        let shares: Vec<i64> = (1..=36).rev().collect();
        for total in [1, 665, 666, 667, 62_269_000_000_i64] {
            let parts = split(total, &shares);
            assert_eq!(parts.iter().sum::<i64>(), total);
            assert!(parts.iter().zip(&shares).all(|(&p, &w)| (p as f64 - total as f64 * w as f64 / 666.0).abs() < 1.0));
        }
    }
}
