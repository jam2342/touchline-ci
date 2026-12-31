//! Clubs abroad (market model 2, `planning/m5-market-plan.md`, step T3). They keep no
//! squads or books here. Each window they put players up for sale, drawn about the levels
//! of the English clubs that would want them, and look over the players here. A player who
//! comes is created that day; one who goes has left the world, as a free agent nobody can
//! sign. Money moves for the English side alone (`finance::deal::ABROAD`).

use crate::fmath::Exact as _;
use std::collections::BTreeMap;

use super::market::{Lot, Offered, window};
use super::registration::from_abroad;
use super::{SimInstant, World};
use crate::contract::{self, Contract, SUB_CONTRACT};
use crate::market::{self, SUB_MARKET, Standing};
use crate::{PersonId, Position, TeamId};

/// Every club abroad: one counterparty.
pub(super) const ABROAD: TeamId = TeamId(crate::finance::deal::ABROAD as u64);

/// Where a player abroad plays, by name only.
pub(super) const COUNTRIES: [&str; 12] = ["ESP", "GER", "ITA", "FRA", "POR", "NED", "BEL", "TUR", "KSA", "USA", "BRA", "SCO"];

/// The age whose usual level a club's best men are at.
pub(super) const PRIME: f64 = 27.0;

/// What a sentence calls the country of a club abroad.
pub(super) fn country_name(code: &str) -> &str {
    match code {
        "ENG" => "England",
        "ESP" => "Spain",
        "GER" => "Germany",
        "ITA" => "Italy",
        "FRA" => "France",
        "POR" => "Portugal",
        "NED" => "the Netherlands",
        "BEL" => "Belgium",
        "TUR" => "Turkey",
        "KSA" => "Saudi Arabia",
        "USA" => "the United States",
        "BRA" => "Brazil",
        "SCO" => "Scotland",
        other => other,
    }
}

impl World {
    /// The country of the club abroad that sells or buys `person`. In a country's own world
    /// England takes its place.
    pub(super) fn country_abroad(&self, person: PersonId) -> &'static str {
        let country = COUNTRIES[(person.0.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) as usize % COUNTRIES.len()];
        if self.home().is_some_and(|home| home.nation == country) { "ENG" } else { country }
    }

    /// Whether clubs abroad trade in this career.
    pub(super) fn trades_abroad(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 2)
    }

    /// Whether leaving for no club ends a running contract: a sale abroad, or retirement.
    /// Before market model 2 or contracts model 6 a club paid a retired player to the end
    /// of his.
    pub(super) fn releases_end_deals(&self) -> bool {
        self.trades_abroad() || self.players_stop()
    }

    /// When players left for no club, where that ends a running contract.
    pub(super) fn releases(&self) -> BTreeMap<PersonId, Vec<SimInstant>> {
        self.matchday.as_ref().filter(|_| self.releases_end_deals()).map(|state| state.releases()).unwrap_or_default()
    }

    /// Whether `person` was sold to a club abroad.
    pub(super) fn abroad(&self, person: PersonId) -> bool {
        let Some((state, books)) = self.matchday.as_ref().zip(self.books()).filter(|_| self.trades_abroad()) else { return false };
        state.moves.iter().rev().find(|m| m.person == person)
            .is_some_and(|m| m.to == TeamId::NONE && (self.left_for_abroad(person, m.at) || books.deal(&format!("transfer/{}/{}", person.0, m.at.to_london().date())).is_some()))
    }

    /// The `k`th player on offer from abroad in the window of `at`.
    fn foreign_id(at: SimInstant, k: usize) -> PersonId {
        let half = (window(at) & 1) * 100;
        let block = TeamId(ABROAD.0 + half + (k >> 8) as u64);
        contract::joiner_id(true, super::season_of(at), block, (k & 0xff) as u8)
    }

    /// How many of the men on offer in a window are for sale: the rest have no contract.
    fn for_sale(&self) -> usize {
        market::FOREIGN * self.matchday.as_ref().map_or(0, |state| state.clubs.len())
    }

    /// How old someone from abroad is when he comes, for his `unit` draw: as old as those the
    /// country's clubs really sign, from model 14.
    pub(super) fn foreign_age(&self, person: PersonId, unit: f64) -> Option<f64> {
        let dated = from_abroad(person) && self.market_rule().is_some_and(|(_, model)| model >= 14);
        dated.then(|| {
            let block = ((person.0 >> 8) & 0xffff) - ABROAD.0;
            let k = ((block % 100) << 8 | person.0 & 0xff) as usize;
            self.country().age_abroad(k >= self.for_sale(), unit)
        })
    }

    /// The club here, of `clubs` with the best first, that a player abroad's club is the
    /// size of: the big ones oftener.
    pub(super) fn foreign_like(&self, person: PersonId, clubs: &[TeamId]) -> TeamId {
        let unit = self.rng.stream(SUB_MARKET, person.0, 0, market::ABROAD).unit(0);
        let rank = (unit.exact_powf(market::FOREIGN_SKEW) * clubs.len() as f64) as usize;
        clubs[rank.min(clubs.len() - 1)]
    }

    /// The mean and spread of the level of `person`, who plays abroad, about the club here
    /// that his is the size of. From model 11 he is as good as men of his age are: until then
    /// a man of 20 there was as good as one of 27, and the clubs here bought the best at 20.
    fn foreign_level(&self, person: PersonId) -> (f64, f64) {
        if !self.counts_seniors() {
            return market::FOREIGN_LEVEL;
        }
        let usual = crate::development::usual_level;
        let green = usual(self.age_on_joining(person).expect("he is from outside")) - usual(PRIME);
        (market::FOREIGN_LEVEL_11.0 + self.level_abroad() + green, market::FOREIGN_LEVEL_11.1)
    }

    /// The players clubs abroad would sell in the window of `at`, less those who have come.
    pub(super) fn foreign_lots(&self, at: SimInstant, history: &crate::condition::History) -> Vec<(PersonId, Lot)> {
        let Some(state) = self.matchday.as_ref().filter(|_| self.trades_abroad()) else { return Vec::new() };
        let standings = self.standings(at).expect("a market has pay scales");
        let clubs = standings.ranked(state.clubs.keys().copied());
        let lens = self.lens(at);
        // Behind them, in summer, those whose contracts there have ended.
        let paid = self.for_sale();
        let free = if self.agrees() && window(at) & 1 == 0 { (self.free_abroad() * clubs.len() as f64).round() as usize } else { 0 };
        (0..paid + free)
            .map(|k| (Self::foreign_id(at, k), k >= paid))
            .filter(|(person, _)| !state.players.contains_key(person))
            .map(|(person, free)| {
                let draw = self.rng.stream(SUB_MARKET, person.0, 0, market::ABROAD);
                let normal = |kind| crate::hidden::normal(self.rng.stream(SUB_MARKET, person.0, 0, kind), 0);
                let like = self.foreign_like(person, &clubs);
                let home = standings.level(like);
                let position = match draw.unit(1) {
                    u if u < 0.09 => Position::Goalkeeper,
                    u if u < 0.43 => Position::Defender,
                    u if u < 0.75 => Position::Midfielder,
                    _ => Position::Forward,
                };
                let (mean, sd) = self.foreign_level(person);
                let level = home + mean + sd * normal(market::ABROAD_LEVEL);
                let ability = crate::engine::display(level);
                let noise = crate::hidden::normal(self.rng.stream(SUB_CONTRACT, person.0, 0, contract::JOIN_LEVEL), 1);
                let estimate = crate::engine::display(f64::from(ability) + crate::matchday::OWN_ESTIMATE_NOISE * noise);
                let player = crate::Player {
                    id: person,
                    team: ABROAD,
                    name: String::new(),
                    position,
                    estimate,
                    estimated_at: at,
                    ability,
                    seeded: None,
                    origin: None,
                    joined: Some(crate::Joined { at, ability, estimate }),
                };
                let age = self.age_at(&player, at);
                let keeper = position == Position::Goalkeeper;
                let months = if free { 0.0 } else { 6.0 + 42.0 * draw.unit(2) };
                let wage = standings.wage(like, self.wage_score(&player, at))
                    * market::FOREIGN_PAY * (0.2 * normal(market::ABROAD_WAGE)).exact_exp();
                let public = lens.as_ref().map(|lens| self.public_view(lens, history, &player));
                let usual = self.price() * self.abroad_pays().0 * market::fee(public.map_or(f64::from(estimate), |v| v.mean), age, keeper, months);
                let contract = Contract {
                    person,
                    team: ABROAD,
                    signed: SimInstant::from_seconds(at.seconds() - 1),
                    expires: SimInstant::from_seconds(at.seconds() + (months * super::market::MONTH) as i64),
                    weekly: contract::weekly(52.0 * wage),
                };
                let lot = Lot {
                    seller: ABROAD,
                    here: if free { Standing::Spare } else if f64::from(estimate) >= home { Standing::Starts } else { Standing::Cover },
                    home,
                    loss: 0.0,
                    age,
                    level: f64::from(estimate),
                    contract,
                    ambition: 0.5 + self.rng.stream(SUB_MARKET, person.0, 0, market::AMBITION).unit(0),
                    floor: if free { 0.0 } else { (market::FOREIGN_FLOOR * usual).max(market::LEAST_FEE) },
                    floor_abroad: f64::INFINITY,
                    // What he learned abroad comes off any fee he is sold on for here.
                    kept: 1.0 - self.owed_abroad(&player, at),
                    usual,
                    asks: false,
                    listed: false,
                    release: None,
                    papers: self.papers(&player, ABROAD, at, history),
                    public,
                    player: Some(Box::new(player)),
                    free: free.then_some(super::market::Free { starts: None, done: true }),
                };
                (person, lot)
            })
            .collect()
    }

    /// A player on offer from abroad at the next review, with his name.
    pub(super) fn foreigner(&self, person: PersonId) -> Option<Lot> {
        let at = self.next_market_day(self.now);
        contract::window_open(at)
            .then(|| self.foreign_lots(at, &self.history()).into_iter().find(|(id, _)| *id == person))
            .flatten()
            .map(|(_, lot)| lot)
    }

    /// What a player who is not (yet) in the world is called.
    pub(super) fn foreign_name(&self, person: PersonId) -> String {
        self.namer().free_name(person.0, self.came_from(person))
    }

    /// Names for new players, none of them anyone's in the world.
    pub(super) fn namer(&self) -> crate::names::NameGenerator<'_> {
        let taken = self.matchday.iter().flat_map(|state| state.players.values().map(|p| p.name.clone()));
        crate::names::NameGenerator::excluding(&self.rng, self.home(), taken)
            .with_double(self.market_rule().is_some_and(|(_, model)| model >= 7))
    }

    /// What clubs abroad would pay for the players here: about `SUITORS` of them have an
    /// admirer in a window, who comes in on one Monday or another. One the manager has
    /// listed is known abroad too.
    pub(super) fn foreign_bids(&self, at: SimInstant, person: PersonId, lot: &Lot) -> Option<Offered> {
        if !self.trades_abroad() || lot.seller == ABROAD {
            return None;
        }
        let pair = (window(at) << 32) | ABROAD.0;
        if !lot.listed && self.rng.stream(SUB_MARKET, person.0, pair, market::NOTICE).unit(0) >= market::SUITORS
            || self.rng.stream(SUB_MARKET, person.0, at.seconds() as u64, market::ACT).unit(0) >= if super::clauses::is_round(at) { 0.25 } else { 0.5 }
        {
            return None;
        }
        let normal = |kind| crate::hidden::normal(self.rng.stream(SUB_MARKET, person.0, pair, kind), 0);
        let ceiling = lot.usual * (self.abroad_pays().1 + market::SUITOR_FEE * normal(market::VIEW)).exact_exp();
        let unit = self.rng.stream(SUB_MARKET, person.0, pair, market::LENGTH).unit(0);
        let until = contract::expiry(at, contract::renewal_seasons(lot.age, unit));
        // A club of the size he plays for, where he would start.
        let least = self.least_wage(at, person, lot, ABROAD, Standing::Starts, 0.0, until);
        let wage = f64::from(lot.contract.weekly) * (market::SUITOR_PAY.0 + market::SUITOR_PAY.1 * normal(market::ABROAD_WAGE)).exact_exp();
        let surplus = ceiling - lot.floor_abroad;
        (wage >= least && surplus > super::market::RELUCTANCE * lot.usual).then(|| Offered {
            person,
            buyer: ABROAD,
            ceiling,
            surplus,
            weekly: contract::weekly(52.0 * wage),
            keen: (wage / least).exact_ln(),
            until,
        })
    }
}
