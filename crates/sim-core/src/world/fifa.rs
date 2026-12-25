//! FIFA's rules on fees and young players' contracts in a career (market model 8,
//! `planning/m5-market-plan.md`, step T8). Nothing here is saved: where a player learned his
//! football, what comes off his fee and how long his contract is protected are read off
//! the seed, his moves and his contracts each time.

use std::collections::BTreeMap;

use chrono::NaiveDate;

use super::abroad::ABROAD;
use super::registration::from_abroad;
use super::{SimInstant, World, season_of};
use crate::contract::{self, Contract};
use crate::finance::deal::Training;
use crate::market::fifa;
use crate::matchday::Move;
use crate::{PersonId, Player, TeamId};

/// Who held a player's registration.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum Place {
    /// A club of the world, during the career.
    Club(TeamId),
    /// A club of this country before the career, or outside its leagues, which nobody names.
    Here,
    Abroad,
}

/// What comes off a fee before his club has it, in millionths of it.
#[derive(Clone, Debug, Default)]
pub(super) struct Cuts {
    pub training: Vec<Training>,
    pub player: u32,
}

impl Cuts {
    /// The share his club keeps.
    pub fn kept(&self) -> f64 {
        let off = self.training.iter().map(|t| t.share).sum::<u32>() + self.player;
        f64::from(fifa::WHOLE - off) / f64::from(fifa::WHOLE)
    }
}

/// An under-18's contract of more than three seasons.
#[derive(Clone, Copy, Debug)]
pub(super) struct LongDeal {
    pub person: PersonId,
    pub team: TeamId,
    pub signed: SimInstant,
    pub expires: SimInstant,
}

fn day(at: SimInstant) -> NaiveDate {
    at.to_london().date()
}

impl World {
    /// Whether FIFA's shares of a fee and its rules for the young apply.
    pub(super) fn follows_fifa(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 8)
    }

    /// Everybody's moves, for `stays`.
    pub(super) fn moves_by_person(&self) -> BTreeMap<PersonId, Vec<Move>> {
        let mut moves: BTreeMap<PersonId, Vec<Move>> = BTreeMap::new();
        for change in self.matchday.iter().flat_map(|state| &state.moves) {
            moves.entry(change.person).or_default().push(*change);
        }
        moves
    }

    /// Where a player has been registered and from which day, in order; `None` while he had
    /// no club. A loan counts for the borrower, as his registration goes with him.
    pub(super) fn stays(&self, player: &Player, moves: &[Move]) -> Vec<(NaiveDate, Option<Place>)> {
        let start = NaiveDate::MIN;
        let first = Some(Place::Club(player.origin()));
        let mut stays = match player.joined {
            Some(joined) if from_abroad(player.id) => vec![(start, Some(Place::Abroad)), (day(joined.at), first)],
            Some(joined) if contract::joined_from_outside(player.id) == Some(true) => {
                vec![(start, Some(Place::Here)), (day(joined.at), first)]
            }
            // An academy has had its graduates since they were boys.
            Some(_) => vec![(start, first)],
            None => {
                let mut stays = vec![(start, Some(Place::Here))];
                if let Some((left, back)) = self.away(player) {
                    stays.push((left, Some(Place::Abroad)));
                    stays.push((back, Some(Place::Here)));
                }
                // The club he opened at is named only from then: nobody knows how long he
                // had been there.
                stays.push((day(self.opened()), first));
                stays
            }
        };
        stays.extend(moves.iter().map(|m| (day(m.at), (m.to != TeamId::NONE).then_some(Place::Club(m.to)))));
        stays
    }

    /// The shares of a fee for `player`, sold today to `buyer` while on `contract`.
    pub(super) fn cuts(&self, at: SimInstant, player: &Player, contract: &Contract, moves: &[Move], buyer: TeamId) -> Cuts {
        let seller = contract.team;
        // A club abroad pays its own country's clubs and ours out of what it is paid. None of
        // the world's clubs trained him: nobody who leaves the world comes back.
        if !self.follows_fifa() || seller == ABROAD {
            return Cuts::default();
        }
        let leaves = buyer == ABROAD;
        let parts = fifa::solidarity(self.born_in(player), day(at), &self.stays(player, moves));
        let (mut outside, mut training) = (0, Vec::new());
        for (place, share) in parts {
            match place {
                Place::Abroad => outside += share,
                // Between clubs of one country only the clubs of others are owed.
                Place::Here if leaves => outside += share,
                Place::Club(team) if leaves && team != seller => training.push(Training { club: team.0 as u32, share }),
                _ => {}
            }
        }
        if outside > 0 {
            training.push(Training { club: ABROAD.0 as u32, share: outside });
        }
        let owed = leaves
            && !self.country().shares_fees()
            && fifa::low_paid(contract.weekly)
            // Signed since the rules changed; a row written since may carry an older deal.
            && day(contract.signed) >= fifa::FROM
            && day(self.agreed(contract)) >= fifa::FROM;
        Cuts { training, player: if owed { fifa::PLAYER } else { 0 } }
    }

    /// What clubs abroad would be owed of a fee for a player still there, once he is here.
    pub(super) fn owed_abroad(&self, player: &Player, at: SimInstant) -> f64 {
        if !self.follows_fifa() {
            return 0.0;
        }
        let parts = fifa::solidarity(self.born_in(player), day(at), &[(NaiveDate::MIN, Some(Place::Abroad))]);
        f64::from(parts.values().sum::<u32>()) / f64::from(fifa::WHOLE)
    }

    /// When a contract was agreed: a loan, its end or a new division writes his terms down
    /// again without a new deal.
    pub(super) fn agreed(&self, contract: &Contract) -> SimInstant {
        self.matchday.iter().flat_map(|state| &state.contracts)
            .filter(|c| (c.person, c.team, c.expires) == (contract.person, contract.team, contract.expires))
            .map(|c| c.signed).min().unwrap_or(contract.signed)
    }

    /// The last day `contract` is protected, as FIFA counts it. The deals a career opens
    /// with have no signing day.
    pub(super) fn protected_until(&self, player: &Player, contract: &Contract) -> Option<NaiveDate> {
        let signed = self.agreed(contract);
        let end = day(contract::last_day(contract.expires));
        (self.follows_fifa() && signed > self.opened())
            .then(|| fifa::protected_until(self.age_at(player, signed), day(signed), end))
    }

    /// The most seasons `player` may sign with `team` for at `at`, if it has already signed
    /// `more` of the young to long deals that day.
    pub(super) fn longest(&self, player: &Player, team: TeamId, at: SimInstant, more: usize) -> u16 {
        let age = self.age_at(player, at);
        let longest = contract::longest(age);
        if age >= 18.0 || !self.follows_fifa() || day(at) < fifa::FROM || !self.country().long_deals() {
            return longest;
        }
        let moves: Vec<Move> = self.matchday.iter().flat_map(|state| &state.moves)
            .filter(|m| m.person == player.id).copied().collect();
        let stays = self.stays(player, &moves);
        let since = stays.last().filter(|(_, place)| *place == Some(Place::Club(team))).map(|&(since, _)| since);
        let served = since.is_some_and(|since| since <= day(at) - chrono::Months::new(fifa::REGISTERED_MONTHS));
        let signed = || {
            let deals = self.long_deals();
            deals.iter().filter(|d| d.team == team && season_of(d.signed) == season_of(at)).count() + more
        };
        if served && signed() < fifa::LONG_DEALS { fifa::MINOR_LONG } else { longest }
    }

    /// Every deal of more than three seasons an under-18 has signed.
    pub(super) fn long_deals(&self) -> Vec<LongDeal> {
        let Some(state) = self.matchday.as_ref().filter(|_| self.follows_fifa()) else { return Vec::new() };
        let mut deals: Vec<LongDeal> = Vec::new();
        // Read for every club's wages, so the cheap test comes first.
        let from = crate::calendar::instant(fifa::FROM.and_hms_opt(0, 0, 0).expect("a time"));
        for c in &state.contracts {
            let long = c.signed >= from
                && c.expires > contract::expiry(c.signed, fifa::MINOR)
                && state.players.get(&c.person).is_some_and(|p| self.age_at(p, c.signed) < 18.0);
            // The first row is the deal; later ones carry it on.
            if long && !deals.iter().any(|d| (d.person, d.team, d.expires) == (c.person, c.team, c.expires)) {
                deals.push(LongDeal { person: c.person, team: c.team, signed: c.signed, expires: c.expires });
            }
        }
        deals
    }

    /// The rises FIFA writes into those deals, due as a season turns at `at`: each goes on
    /// to its old end at the new wage.
    pub(super) fn raise_minors(&mut self, at: SimInstant) {
        let mut raised = Vec::new();
        for deal in self.long_deals() {
            let season = season_of(at) + 1 - season_of(deal.signed);
            let now = self.contract_at(deal.person, at).filter(|c| (c.team, c.expires) == (deal.team, deal.expires));
            let Some(now) = now else { continue };
            let weekly = fifa::minor_wage(now.weekly, season, self.established(deal.person, deal.team, season_of(at) - 1));
            if weekly > now.weekly {
                raised.push(Contract { signed: at, weekly, ..*now });
            }
        }
        let Some(state) = self.matchday.as_mut() else { return };
        for new in raised {
            // One back from a loan this morning has a row for the day already.
            match state.contracts.iter_mut().find(|c| (c.person, c.signed) == (new.person, at)) {
                Some(row) => row.weekly = new.weekly,
                None => state.contracts.push(new),
            }
        }
    }

    /// Whether he played more than half of ten of the club's matches in a season.
    fn established(&self, person: PersonId, team: TeamId, season: u16) -> bool {
        let Some(state) = self.matchday.as_ref() else { return false };
        self.calendar.iter()
            .filter(|event| season_of(event.at) == season)
            .filter_map(|event| state.played.get(&event.id))
            .filter(|played| {
                played.appearances.iter().any(|a| (a.person, a.team) == (person, team) && a.minutes > fifa::HALF)
            })
            .count() >= fifa::APPEARANCES
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::matchday::{Appearance, PlayedFixture};
    use crate::world::finance::CashIndex;
    use crate::world::forecast::Scenario;
    use crate::world::market::tests::{career, career_in, london};
    use crate::{EventId, ScheduledEvent};

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn turn(year: i32) -> SimInstant {
        contract::expiry(london(year, 6, 1), 1)
    }

    /// (Clubs here, clubs outside the world, the player) in millionths.
    fn split(cuts: &Cuts) -> (Vec<(u32, u32)>, u32, u32) {
        let abroad = ABROAD.0 as u32;
        let here = cuts.training.iter().filter(|t| t.club != abroad).map(|t| (t.club, t.share)).collect();
        (here, cuts.training.iter().filter(|t| t.club == abroad).map(|t| t.share).sum(), cuts.player)
    }

    /// The opening squads: a man over 23 leaves the country with all of the 5% owed to clubs
    /// nobody here names. Sold here, a native who never left owes nothing, one who came as a
    /// man owes all of his years abroad, and nobody owes more to another country than he
    /// would altogether. A career of model 7 owes nothing.
    #[test]
    fn the_opening_squads_owe_what_their_years_say() {
        let world = career(1);
        let state = world.matchday().unwrap();
        let at = world.now();
        let (mut stayed, mut came) = (0, 0);
        for player in state.players.values() {
            let contract = world.contract_at(player.id, at).unwrap();
            let (here, all, own) = split(&world.cuts(at, player, contract, &[], ABROAD));
            let (_, foreign, none) = split(&world.cuts(at, player, contract, &[], TeamId::NONE));
            // Nobody has signed since 2027 yet.
            assert!(here.is_empty() && own == 0 && none == 0);
            assert!(foreign <= all + 1 && all <= fifa::SOLIDARITY);
            if world.born_in(player) + 23 < 2026 {
                // Two places round down a millionth each at most.
                assert!(all >= fifa::SOLIDARITY - 2, "{} {all}", player.name);
                match world.away(player) {
                    None => { assert_eq!(foreign, 0); stayed += 1 }
                    Some((left, back)) if left == NaiveDate::MIN && back >= date(world.born_in(player) + 24, 1, 1) => {
                        assert_eq!(foreign, fifa::SOLIDARITY);
                        came += 1;
                    }
                    _ => {}
                }
            }
        }
        assert!(stayed > 100 && came > 20, "{stayed} {came}");
    }

    /// A boy born in 2008, at A when the career opened on 9 September 2026, sold to B on 11
    /// January 2027 and abroad on 1 July 2028. Before it: four years at 0.25% and two at
    /// 0.5%, 2%, and 251 days of 2026. A: 114 days of 2026 and ten of 2027. B sells him, and
    /// its own part stays with it.
    #[test]
    fn a_club_that_sold_him_on_has_its_years_when_he_goes_abroad() {
        let world = career(1);
        let state = world.matchday().unwrap();
        assert_eq!(day(world.opened()), date(2026, 9, 9));
        let player = state.players.values().find(|p| world.born_in(p) == 2008 && world.away(p).is_none()).expect("a boy");
        let (a, b, c) = (player.team, TeamId(player.team.0 % 20 + 101), TeamId(120));
        assert!(a != b && c != a);
        let moves = [Move { person: player.id, at: london(2027, 1, 11), from: a, to: b }];
        let held = Contract { team: b, signed: london(2027, 1, 11), ..*world.contract_at(player.id, world.now()).unwrap() };
        let at = london(2028, 7, 1);
        let (here, outside, _) = split(&world.cuts(at, player, &held, &moves, ABROAD));
        assert_eq!(outside, 20_000 + 5_000 * 251 / 365);
        assert_eq!(here, [(a.0 as u32, 5_000 * (114 + 10) / 365)]);
        // Sold on here, nobody is owed a thing: every club that trained him is English.
        assert_eq!(split(&world.cuts(at, player, &held, &moves, c)), (vec![], 0, 0));
    }

    /// The player's own twentieth: only abroad, only under £129,000 a year, and only on a
    /// contract of 2027 or later. A deal carried on by a later row keeps its first day.
    #[test]
    fn a_low_paid_player_has_his_part_from_2027() {
        let mut world = career(1);
        let player = world.matchday().unwrap().players.values().next().unwrap().clone();
        let (old, new, at) = (london(2026, 12, 31), london(2027, 1, 1), london(2028, 7, 3));
        let held = |signed, weekly| Contract { person: player.id, team: player.team, signed, expires: turn(2030), weekly };
        let own = |world: &World, contract: Contract, buyer| world.cuts(at, &player, &contract, &[], buyer).player;
        assert_eq!(own(&world, held(new, 2_480), ABROAD), 50_000);
        assert_eq!(own(&world, held(new, 2_481), ABROAD), 0);
        assert_eq!(own(&world, held(new, 2_480), TeamId::NONE), 0);
        assert_eq!(own(&world, held(old, 2_480), ABROAD), 0);
        let state = world.matchday.as_mut().unwrap();
        state.contracts.extend([held(old, 2_000), held(london(2027, 7, 1), 2_480)]);
        assert_eq!(own(&world, held(london(2027, 7, 1), 2_480), ABROAD), 0);
        let anew = Contract { expires: turn(2031), ..held(london(2027, 7, 1), 2_480) };
        assert_eq!(own(&world, anew, ABROAD), 50_000);

        // Spain's own law gives him a part already.
        let first = crate::league_clubs(crate::SPAIN).unwrap()[0].id;
        let spain = career_in(crate::SPAIN, 1, first);
        let player = spain.matchday().unwrap().players.values().next().unwrap();
        let held = Contract { person: player.id, team: player.team, signed: new, expires: turn(2030), weekly: 1_000 };
        assert_eq!(spain.cuts(at, player, &held, &[], ABROAD).player, 0);
    }

    /// A career with a summer's academy boys, at `now`.
    fn with_boys(mut world: World, now: SimInstant) -> (World, Vec<Player>) {
        world.youth_intake(turn(2027)).unwrap();
        world.now = now;
        let boys = world.matchday().unwrap().players.values()
            .filter(|p| p.joined.is_some() && world.age_at(p, london(2027, 9, 6)) < 18.0).cloned().collect();
        (world, boys)
    }

    fn sign(world: &mut World, boy: &Player, team: TeamId, signed: SimInstant, seasons: u16) -> Contract {
        let contract = Contract { person: boy.id, team, signed, expires: contract::expiry(signed, seasons), weekly: 1_000 };
        world.matchday.as_mut().unwrap().contracts.push(contract);
        contract
    }

    #[test]
    fn an_academy_may_keep_five_boys_a_season_for_five_years() {
        let (mut world, boys) = with_boys(career(1), london(2027, 9, 6));
        let at = london(2027, 9, 6);
        let (boy, club) = (&boys[0], boys[0].team);
        assert_eq!(world.longest(boy, club, at, 0), 5);
        assert_eq!((world.longest(boy, club, at, 4), world.longest(boy, club, at, 5)), (5, 3));
        // Not with another club, nor the day before the rules changed.
        assert_eq!(world.longest(boy, TeamId(club.0 + 1), at, 0), 3);
        assert_eq!(world.longest(boy, club, london(2026, 12, 31), 0), 3);
        assert_eq!(world.longest(boy, club, london(2027, 1, 1), 0), 5);
        // Five long deals in the season, and there is no sixth until the next.
        for (n, other) in boys[1..6].iter().enumerate() {
            assert_eq!(world.longest(boy, club, at, 0), 5, "after {n}");
            sign(&mut world, other, club, at, 4);
        }
        assert_eq!(world.longest(boy, club, at, 0), 3);
        let next = london(2028, 7, 3);
        let young = boys.iter().find(|p| world.age_at(p, next) < 18.0).expect("one still 17");
        assert_eq!(world.longest(young, young.team, next, 0), 5);
        // A man may always sign for five. The opening squads' boys have not been at their
        // clubs long enough.
        let state = world.matchday().unwrap();
        for p in state.players.values().filter(|p| p.joined.is_none()) {
            let age = world.age_at(p, london(2027, 1, 4));
            assert_eq!(world.longest(p, p.team, london(2027, 1, 4), 0), if age < 18.0 { 3 } else { 5 });
        }
        // The French charter allows nobody under 18 more than three.
        let first = crate::league_clubs(crate::FRANCE).unwrap()[0].id;
        let (france, boys) = with_boys(career_in(crate::FRANCE, 1, first), at);
        assert!(boys.iter().all(|b| france.longest(b, b.team, at, 0) == 3) && !boys.is_empty());
    }

    /// £1,000 a week over five seasons from September 2027: £1,100 from July 2030, or
    /// £1,300 if he played more than 45 minutes in ten of the club's matches the season
    /// before, and nothing more in the fifth unless he played in the fourth.
    #[test]
    fn a_boys_long_deal_rises_in_its_fourth_season() {
        for (minutes, fourth) in [(None, 1_100), (Some(45), 1_100), (Some(46), 1_300)] {
            let (mut world, boys) = with_boys(career(1), london(2027, 9, 6));
            let (boy, club) = (boys[0].clone(), boys[0].team);
            let long = sign(&mut world, &boy, club, london(2027, 9, 6), 5);
            let short = sign(&mut world, &boys[1], club, london(2027, 9, 6), 3);
            let template = world.calendar[0].clone();
            for k in 0..10u32 {
                let id = EventId(9_900_000 + u64::from(k));
                world.calendar.push(ScheduledEvent { id, at: london(2029, 9, 1 + k), ..template.clone() });
                let last = if k == 9 { minutes } else { minutes.map(|_| 90) };
                let appearances = last.map(|minutes| Appearance { person: boy.id, team: club, minutes }).into_iter().collect();
                let played = PlayedFixture { appearances, shots: vec![], substitutions: vec![], injuries: vec![], v2: None };
                world.matchday.as_mut().unwrap().played.insert(id, played);
            }
            let pay = |world: &mut World, year| {
                world.now = turn(year);
                world.raise_minors(turn(year));
                world.contract_at(boy.id, turn(year)).unwrap().weekly
            };
            assert_eq!([2028, 2029, 2030, 2031].map(|year| pay(&mut world, year)), [1_000, 1_000, fourth, fourth]);
            let rows = &world.matchday().unwrap().contracts;
            let risen: Vec<_> = rows.iter().filter(|c| c.person == boy.id && c.signed > long.signed).collect();
            assert_eq!(risen, [&Contract { signed: turn(2030), weekly: fourth, ..long }]);
            assert_eq!(world.agreed(risen[0]), long.signed);
            assert!(!rows.iter().any(|c| c.person == boys[1].id && c.signed > short.signed));
        }
    }

    /// The forecast knows the rise is coming. A long deal signed in January 2027 pays £100 a
    /// week more from July 2029, the last six months of a 36-month forecast: six twelfths
    /// of £5,200, and 14% of it in National Insurance, £2,964.
    #[test]
    fn the_forecast_counts_a_rise_that_is_sure_to_come() {
        let (mut world, boys) = with_boys(career(1), london(2027, 1, 11));
        let (boy, club) = (&boys[0], boys[0].team);
        let paid = |world: &World| {
            let index = CashIndex::new(world);
            let forecast = world.forecast_at(club.0 as u32, Scenario::Base, world.now, &index, None).unwrap();
            assert_eq!(forecast.horizon, date(2029, 12, 31));
            forecast.flows.iter().filter(|f| f.what.starts_with("payroll")).map(|f| f.amount).sum::<i128>()
        };
        // The same deal from the day before the rules changed never rises.
        let signed = sign(&mut world, boy, club, london(2027, 1, 4), 5);
        let rising = paid(&world);
        world.matchday.as_mut().unwrap().contracts.pop();
        world.matchday.as_mut().unwrap().contracts.push(Contract { signed: london(2026, 12, 31), ..signed });
        let more = (paid(&world) - rising) as f64 / 100.0;
        // Each month rounds to the penny.
        assert!((more - 1.14 * 2_600.0).abs() < 0.2, "£{more}");
    }

    /// A contract signed the day the rules change is protected by its years; the last one
    /// of 2026 by the old ones. The deals the career opened with have no signing day.
    #[test]
    fn protection_is_read_off_the_day_he_signed() {
        let world = career(1);
        let state = world.matchday().unwrap();
        let age = |p: &&Player| world.age_at(p, london(2027, 1, 1));
        let boy = state.players.values().find(|p| age(p) < 22.0).unwrap();
        let held = |signed| Contract { person: boy.id, team: boy.team, signed, expires: turn(2032), weekly: 5_000 };
        assert_eq!(world.protected_until(boy, &held(london(2026, 12, 31))), Some(date(2029, 12, 30)));
        assert_eq!(world.protected_until(boy, &held(london(2027, 1, 1))), Some(date(2030, 12, 31)));
        assert_eq!(world.protected_until(boy, world.contract_at(boy.id, world.now()).unwrap()), None);
    }
}
