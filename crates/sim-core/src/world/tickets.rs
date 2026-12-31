//! Ticket sales in a career under the tickets rule (`crate::finance::tickets`; spec 07 §5.9,
//! planning/m7-tickets-plan.md). Each club's prices for a season are set by 1 July, by its
//! board or by the manager, and saved as finance commands. Everything else follows from them,
//! the seed and the results: who holds a season ticket, what the prices do to the crowds
//! (`World::crowds`), the season's matchday income (the club's schedule) and each gate.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

use chrono::Datelike;
use serde::Serialize;

use super::crowds::{Host, Season};
use super::finance::CashIndex;
use super::{EventKind, World, WorldError, season_of};
use crate::crowds;
use crate::finance::books::Schedule;
use crate::finance::command::Command;
use crate::finance::owner::OwnerKind;
use crate::finance::tickets::{self, House, Policy, Prices, Sale, Setter};
use crate::finance::turn::MATCHDAY;
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::{EventId, Fixture, RuleId, SimInstant, TeamId};

/// The clubs that draw most in their country, whose followers mind a price least.
const BIG: usize = 6;
/// A season's points a game are spread about a club's usual by this much (a *prior*: luck
/// alone is 1.3/√38 = 0.21).
const SPREAD: f64 = 0.3;
/// The manager sets next season's prices in these months.
const MONTHS: (u32, u32) = (4, 6);
/// The changes the board has figures for, in thousandths.
const STEPS: [i16; 4] = [-100, -50, 50, 100];

/// One club's season, with what its crowds are drawn about.
#[derive(Clone, Debug)]
pub(super) struct ClubSales {
    sale: Sale,
    host: Host,
}

type Sales = BTreeMap<TeamId, ClubSales>;
/// The seasons whose prices are all set never change again, so they are worked out once.
pub(super) type SalesCache = Mutex<BTreeMap<u16, Arc<Sales>>>;

/// What the board expects of a pair of prices next season.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketOutlook {
    /// The changes from this season's, in thousandths.
    pub season_change: i16,
    pub walk_up_change: i16,
    pub prices: Prices,
    /// The mean league crowd and its share of the seats.
    pub crowd: f64,
    pub fill: f64,
    pub holders: u32,
    pub waiting: u32,
    /// The season's income in £, and what it is over leaving the prices alone.
    pub season_tickets: i64,
    pub gate: i64,
    pub hospitality: i64,
    pub total: i64,
    pub more: i64,
}

/// A club's tickets this season, and next season's prices.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketsView {
    pub team: TeamId,
    pub club: String,
    pub name: String,
    pub season: u16,
    pub prices: Prices,
    pub seats: u32,
    /// Whether the seats or the usual gate are worked out and on no page read.
    pub estimated: bool,
    /// The mean league crowd to be expected at these prices.
    pub crowd: f64,
    pub holders: u32,
    pub waiting: u32,
    /// The season's income in £ by the club's plan.
    pub season_tickets: i64,
    pub gate: i64,
    pub hospitality: i64,
    /// Next season's prices, once somebody has set them.
    pub next: Option<Policy>,
    /// Whether the manager can set them now, and the first and last day he can.
    pub open: bool,
    pub opens: String,
    pub closes: String,
    /// What the board does if nobody says anything, in thousandths, and the most it allows.
    pub board: i16,
    pub most: i16,
    /// What it expects of leaving them alone, and of moving both, either or neither.
    pub outlook: Vec<TicketOutlook>,
}

/// A club's division in a season, the pool below the lowest played.
fn division(seasons: &BTreeMap<u16, HashMap<u32, u8>>, club: u32, season: u16) -> u8 {
    let clubs = seasons.get(&season);
    clubs.and_then(|d| d.get(&club)).copied()
        .unwrap_or_else(|| clubs.and_then(|d| d.values().max()).map_or(1, |&lowest| lowest + 1))
}

fn thousandths(from: u16, change: i16) -> u16 {
    let to = (i32::from(from) * (1_000 + i32::from(change)) + 500) / 1_000;
    to.clamp(i32::from(tickets::RANGE.0), i32::from(tickets::RANGE.1)) as u16
}

impl Prices {
    fn changed(self, season: i16, walk_up: i16) -> Self {
        Self { season_ticket: thousandths(self.season_ticket, season), walk_up: thousandths(self.walk_up, walk_up) }
    }
}

impl World {
    /// The tickets rule: when it took effect, and its model.
    pub fn tickets_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Tickets { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// The season they opened in, at the pack's prices.
    fn tickets_opened(&self) -> Option<u16> {
        self.tickets_rule().map(|(from, _)| season_of(from))
    }

    /// Have every club of a new career set its ticket prices each summer, and its gates
    /// follow its crowds. It needs the clubs' books, their owners and their grounds.
    pub fn enable_tickets(&mut self) -> Result<(), WorldError> {
        if self.tickets_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::Finance(why.into()));
        if self.books().is_none_or(|b| b.turn().is_none() || b.owners().next().is_none()) {
            return refuse("ticket prices need clubs' books and owners (--finance)");
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() {
            return refuse("ticket prices can only be switched on for a new career");
        }
        if state.clubs.keys().any(|team| !crowds::grounds().contains_key(team)) {
            return Err(WorldError::NoCrowds);
        }
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id: RuleId(rows.iter().map(|r| r.id.0).max().unwrap_or(0) + 1),
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Tickets { model: tickets::MODEL },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// A club's demand at home in `season`, before any price.
    fn house(&self, season: &Season, big: &BTreeSet<TeamId>, team: TeamId) -> Option<(Host, House)> {
        let host = season.host(team)?;
        let division = season.divisions[&team];
        let club = team.0 as u32;
        let books = self.books()?;
        let opening = books.schedule_at(club, books.ledger().opened(club)?)?;
        let visits = season.visitors_of(team).into_iter().map(|away| {
            (host.league + season.visit(team, away, host.visitor), size(season, away, &host))
        }).collect();
        Some((host, House {
            visits,
            noise: season.country.noise(division),
            seats: season.seats[&team],
            opened: f64::from(season.grounds[&team].capacity),
            share: tickets::holding(opening.annual(4210), opening.annual(4200)),
            elasticity: tickets::elasticity(division, big.contains(&team)),
            drift: season.drift[&team],
        }))
    }

    /// Every club's sales in `season`; `None` without the rule, or before the season's
    /// fixtures are out.
    fn sales(&self, season: u16) -> Option<Arc<Sales>> {
        self.tickets_rule()?;
        let books = self.books()?;
        if let Some(sales) = self.ticket_sales.lock().expect("no panic holds it").get(&season) {
            return Some(sales.clone());
        }
        let opened = self.tickets_opened()?;
        let before = if season > opened { Some(self.sales(season - 1)?) } else { None };
        let now = Season::unpriced(self, season)?;
        let last = if before.is_some() { Season::unpriced(self, season - 1) } else { None };
        let big = biggest(&now);
        let sales: Sales = now.grounds.keys().filter_map(|&team| {
            let (host, house) = self.house(&now, &big, team)?;
            let sale = match &before {
                None => Sale::opening(house),
                Some(before) => {
                    let form = last.as_ref().map_or(0.0, |last| form(last, team));
                    before.get(&team)?.sale.next(house, books.prices(team.0 as u32, season), form)
                }
            };
            Some((team, ClubSales { sale, host }))
        }).collect();
        let sales = Arc::new(sales);
        if season == opened || books.priced(season) {
            self.ticket_sales.lock().expect("no panic holds it").insert(season, sales.clone());
        }
        Some(sales)
    }

    /// What each club's prices do to the log of its demand in `season`.
    pub(super) fn price_shifts(&self, season: u16) -> BTreeMap<TeamId, f64> {
        self.sales(season).map_or_else(BTreeMap::new, |sales| {
            sales.iter().map(|(&team, s)| (team, s.sale.shift)).collect()
        })
    }

    /// Before a season's tickets go on sale: the board of every club whose prices nobody has
    /// set sets them, on what it knew in June.
    pub(super) fn price_season(&mut self, season: u16) -> Result<(), WorldError> {
        let Some(last) = self.sales(season - 1) else { return Ok(()) };
        let Some(now) = Season::unpriced(self, season) else { return Ok(()) };
        let big = biggest(&now);
        let books = self.books().expect("books");
        let policies: Vec<Policy> = books.ledger().clubs().map(|(club, _)| club)
            .filter(|&club| books.policy(club, season).is_none())
            .map(|club| {
                let (team, prices) = (TeamId(u64::from(club)), books.prices(club, season - 1));
                let owner = books.owner(club).map_or(OwnerKind::StateLinked, |o| o.kind);
                let change = last.get(&team).zip(self.house(&now, &big, team)).map_or(0.0, |(last, (_, house))| {
                    // It cannot know yet how far its support will wander this year.
                    let known = crowds::KEPT * last.sale.house.drift - house.drift;
                    board(&house, last.sale.shift + known, owner)
                });
                Policy { club, season, prices: prices.moved(change), by: Setter::Board }
            })
            .collect();
        for policy in policies {
            self.post(Command::Prices { policy })?;
        }
        Ok(())
    }

    /// What the opening pack gives a club at the gate, on season tickets and in hospitality
    /// in `season`: its opening year, moved with every change of division since as the season
    /// turn moves it (`Turn::next_schedule`), and no price in it.
    fn matchday_base(&self, club: u32, season: u16, seasons: &BTreeMap<u16, HashMap<u32, u8>>) -> Option<[i128; 3]> {
        let books = self.books()?;
        let opening = books.schedule_at(club, books.ledger().opened(club)?)?;
        let mut amounts = MATCHDAY.map(|a| i128::from(opening.annual(a).pence()));
        for year in self.tickets_opened()? + 1..=season {
            let (from, to) = (division(seasons, club, year - 1), division(seasons, club, year));
            if let Some(m) = books.turn()?.moves.iter().find(|m| (m.from, m.to) == (from, to)) {
                amounts = amounts.map(|a| a * i128::from(m.matchday) / 100);
            }
        }
        Some(amounts)
    }

    /// Put what a club's prices bring into its new season's run-rates.
    pub(super) fn price_schedule(&self, club: u32, season: u16, index: &CashIndex, schedule: &mut Schedule) -> Result<(), WorldError> {
        let Some(sales) = self.sales(season) else { return Ok(()) };
        let sale = sales.get(&TeamId(u64::from(club)));
        let Some((base, sale)) = self.matchday_base(club, season, &index.divisions).zip(sale) else { return Ok(()) };
        let effects = sale.sale.effects();
        tickets::reprice(schedule, [0, 1, 2].map(|k| tickets::part(base[k], effects[k])))
            .map_err(|e| WorldError::Finance(format!("club {club}'s ticket sales: {e}")))
    }

    /// The same for the season after `season`, in a forecast: only prices already set.
    pub(super) fn foresee_prices(&self, club: u32, season: u16, schedule: &mut Schedule) -> Result<(), WorldError> {
        let Some(policy) = self.books().and_then(|b| b.policy(club, season + 1)) else { return Ok(()) };
        let Some(sales) = self.sales(season) else { return Ok(()) };
        let Some(now) = sales.get(&TeamId(u64::from(club))) else { return Ok(()) };
        let (then, now) = (ahead(&now.sale, policy.prices, 0.0).effects(), now.sale.effects());
        let amounts = [0, 1, 2].map(|k| tickets::part(i128::from(schedule.annual(MATCHDAY[k]).pence()), then[k] / now[k]));
        tickets::reprice(schedule, amounts).map_err(|e| WorldError::Finance(format!("club {club}'s ticket sales: {e}")))
    }

    /// What each of a day's matches in `season` takes at the gate and in hospitality, in
    /// millionths of a usual league match's. Empty without the rule; a match on neutral
    /// ground is left out.
    pub(super) fn takings(&self, season: u16, played: &BTreeSet<EventId>) -> BTreeMap<EventId, [i128; 2]> {
        let Some(sales) = self.sales(season) else { return BTreeMap::new() };
        let Some(now) = Season::unpriced(self, season) else { return BTreeMap::new() };
        self.calendar.iter().filter(|e| played.contains(&e.id)).filter_map(|event| {
            let EventKind::Fixture(Fixture { home, away }) = event.kind else { return None };
            let ClubSales { sale, host } = sales.get(&home)?;
            let draw = now.draw(event, host).filter(|draw| !draw.neutral)?;
            let (demand, room) = (draw.demand + sale.shift, draw.room * sale.house.seats);
            let takings = if crate::europe::Night::of(event.id).is_some() {
                sale.night(demand)
            } else {
                sale.takings(demand, size(&now, away, host), room)
            };
            Some((event.id, takings.map(tickets::millionths)))
        }).collect()
    }

    /// What each of `added` more seats would bring `club` in a season at today's prices, in
    /// pence: next season's three matchday incomes with them, less the same without. `None`
    /// without the rule, when the money doesn't follow the crowd.
    pub(super) fn more_seats(&self, club: u32, added: &[u32], index: &CashIndex) -> Option<Vec<i128>> {
        let sales = self.sales(season_of(self.now))?;
        let sale = &sales.get(&TeamId(u64::from(club)))?.sale;
        let without = self.next_gates(club, sale, 0.0, index)?;
        added.iter().map(|&more| Some(self.next_gates(club, sale, f64::from(more), index)? - without)).collect()
    }

    /// Next season's three matchday incomes together with `more` seats, in pence.
    fn next_gates(&self, club: u32, sale: &Sale, more: f64, index: &CashIndex) -> Option<i128> {
        let base = self.matchday_base(club, season_of(self.now), &index.divisions)?;
        let effects = ahead(sale, sale.prices, more).effects();
        Some((0..3).map(|k| tickets::part(base[k], effects[k])).sum())
    }

    /// What the stands `club` has open will bring next season over the ground it began with.
    #[cfg(test)]
    pub(super) fn stands_bring(&self, club: u32, index: &CashIndex) -> Option<i128> {
        let sales = self.sales(season_of(self.now))?;
        let sale = &sales.get(&TeamId(u64::from(club)))?.sale;
        let built = sale.house.opened - sale.house.seats;
        Some(self.next_gates(club, sale, 0.0, index)? - self.next_gates(club, sale, built, index)?)
    }

    /// The season the manager can set prices for now, if he can: the next, from 1 April to
    /// 30 June.
    fn ticket_window(&self) -> Option<u16> {
        (MONTHS.0..=MONTHS.1).contains(&self.today().month()).then(|| season_of(self.now) + 1)
    }

    /// A season's prices, crowds and gates against its schedules', for `diag_long_career`.
    #[cfg(test)]
    pub(super) fn tickets_line(&self, season: u16) -> String {
        let crowds: Vec<String> = (1..=2).filter_map(|d| self.crowds(Some(season), d).ok())
            .map(|v| format!("{:.0} ({:.0}% full)", v.average, 100.0 * v.fill)).collect();
        let Some(sales) = self.sales(season) else { return format!("crowds {}", crowds.join(", ")) };
        let mut prices: Vec<f64> = sales.values().map(|s| f64::from(s.sale.prices.walk_up) / 1e3).collect();
        prices.sort_by(f64::total_cmp);
        let mean = |of: &dyn Fn(&Sale) -> f64| sales.values().map(|s| of(&s.sale)).sum::<f64>() / sales.len() as f64;
        format!("crowds {}; prices {:.3} on average, {:.3} to {:.3}; gate, season tickets and boxes {:.3}, {:.3}, {:.3} of the pack's; crowds {:.3} of what the opening prices would draw",
            crowds.join(", "), mean(&|s| f64::from(s.prices.walk_up) / 1e3), prices[0], prices[prices.len() - 1],
            mean(&|s| s.effects()[0]), mean(&|s| s.effects()[1]), mean(&|s| s.effects()[2]),
            mean(&|s| s.house.crowd(s.shift) / s.house.crowd(0.0)))
    }

    fn tickets_refused(why: impl Into<String>) -> WorldError {
        WorldError::InvalidOffer(why.into())
    }

    /// The most a club's price may rise in a year, in thousandths.
    fn most(&self, club: u32) -> i16 {
        let trust = self.books().and_then(|b| b.owner(club)).is_some_and(|o| o.kind == OwnerKind::FanTrust);
        if trust { tickets::TRUST_MOST } else { tickets::MOST }
    }

    /// Set the managed club's prices for next season, as changes from this season's in
    /// thousandths. What is not given stays as he last set it, or as it is. He can change his
    /// mind until 30 June.
    pub fn set_ticket_prices(&mut self, season_ticket: Option<i16>, walk_up: Option<i16>) -> Result<Policy, WorldError> {
        let club = self.managed_now()?.0 as u32;
        if self.tickets_rule().is_none() {
            return Err(Self::tickets_refused("this career's ticket prices are fixed (new ... --finance --tickets)"));
        }
        let Some(season) = self.ticket_window() else {
            return Err(Self::tickets_refused("next season's prices are set between 1 April and 30 June"));
        };
        if season_ticket.or(walk_up).is_none() {
            return Err(Self::tickets_refused("give a change for the season ticket, the match ticket or both"));
        }
        let most = self.most(club);
        for change in [season_ticket, walk_up].into_iter().flatten() {
            if change < -tickets::MOST || change > most {
                return Err(Self::tickets_refused(format!(
                    "the board lets a price fall {}% or rise {}% in a year", tickets::MOST / 10, most / 10,
                )));
            }
        }
        let books = self.books().expect("the rule needs books");
        let now = books.prices(club, season - 1);
        let set = books.policy(club, season).map_or(now, |p| p.prices);
        let to = now.changed(season_ticket.unwrap_or(0), walk_up.unwrap_or(0));
        let prices = Prices {
            season_ticket: if season_ticket.is_some() { to.season_ticket } else { set.season_ticket },
            walk_up: if walk_up.is_some() { to.walk_up } else { set.walk_up },
        };
        let policy = Policy { club, season, prices, by: Setter::Manager };
        self.post(Command::Prices { policy })?;
        Ok(policy)
    }

    /// A club's prices, its holders and what its board expects of a change (`club` by its
    /// code; the managed club by default).
    pub fn tickets(&self, club: Option<&str>) -> Result<TicketsView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let team = match club {
            None => self.managed_now()?,
            Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))
                .ok_or_else(|| WorldError::UnknownClub(code.to_string()))?.id,
        };
        if self.tickets_rule().is_none() {
            return Err(Self::tickets_refused("this career's ticket prices are fixed (new ... --finance --tickets)"));
        }
        let season = season_of(self.now);
        let id = team.0 as u32;
        let sales = self.sales(season).ok_or(WorldError::NoCrowds)?;
        let sale = &sales.get(&team).ok_or(WorldError::NoCrowds)?.sale;
        let books = self.books().expect("the rule needs books");
        let index = CashIndex::new(self);
        let base = self.matchday_base(id, season, &index.divisions).ok_or(WorldError::NoCrowds)?;
        let pounds = |share: [f64; 3]| [0, 1, 2].map(|k| (tickets::part(base[k], share[k]) / 100) as i64);
        let look = |season_change: i16, walk_up_change: i16| {
            let prices = sale.prices.changed(season_change, walk_up_change);
            let then = ahead(sale, prices, 0.0);
            let [gate, season_tickets, hospitality] = pounds(then.effects());
            let crowd = then.house.crowd(then.shift);
            TicketOutlook {
                season_change, walk_up_change, prices, crowd, fill: crowd / then.house.seats,
                holders: then.sold.holders.round() as u32, waiting: then.sold.waiting.round() as u32,
                season_tickets, gate, hospitality, total: gate + season_tickets + hospitality, more: 0,
            }
        };
        let mut outlook = vec![look(0, 0)];
        outlook.extend(STEPS.map(|c| look(c, c)).into_iter().chain(STEPS.map(|c| look(c, 0))).chain(STEPS.map(|c| look(0, c))));
        let still = outlook[0].total;
        outlook.iter_mut().for_each(|o| o.more = o.total - still);
        let owner = books.owner(id).map_or(OwnerKind::StateLinked, |o| o.kind);
        let board = sale.prices.moved(board(&sale.house, sale.shift + (crowds::KEPT - 1.0) * sale.house.drift, owner));
        let [gate, season_tickets, hospitality] = pounds(sale.effects());
        let ground = &crowds::grounds()[&team];
        Ok(TicketsView {
            team,
            club: state.clubs[&team].code.clone(),
            name: state.clubs[&team].name.clone(),
            season,
            prices: sale.prices,
            seats: sale.house.seats as u32,
            estimated: ground.guessed.contains(&true),
            crowd: sale.house.crowd(sale.shift),
            holders: sale.sold.holders.round() as u32,
            waiting: sale.sold.waiting.round() as u32,
            season_tickets, gate, hospitality,
            next: books.policy(id, season + 1).copied(),
            open: self.managed_club() == Some(team) && self.ticket_window().is_some(),
            opens: format!("{}-04-01", season + 1),
            closes: format!("{}-06-30", season + 1),
            board: ((f64::from(board.walk_up) / f64::from(sale.prices.walk_up) - 1.0) * 1_000.0).round() as i16,
            most: self.most(id),
            outlook,
        })
    }
}

/// A visitor's size against the others', as `House::visits` has it.
fn size(season: &Season, away: TeamId, host: &Host) -> f64 {
    season.size.get(&away).map_or(0.0, |size| (size - host.visitor).clamp(-1.0, 1.0))
}

/// The clubs with the country's biggest usual gates, the lower id first of equals.
fn biggest(season: &Season) -> BTreeSet<TeamId> {
    let mut order: Vec<(std::cmp::Reverse<u32>, TeamId)> =
        season.grounds.iter().map(|(&team, ground)| (std::cmp::Reverse(ground.gate), team)).collect();
    order.sort_unstable();
    order.into_iter().take(BIG).map(|(_, team)| team).collect()
}

/// How a club's season went against its others in the division, in standard deviations, no
/// more than two either way.
fn form(season: &Season, team: TeamId) -> f64 {
    let run = season.run(team, SimInstant::from_seconds(i64::MAX));
    if run.matches == 0 {
        return 0.0;
    }
    let took = f64::from(run.points) / f64::from(run.matches);
    ((took - run.before.unwrap_or(crowds::POINTS)) / SPREAD).clamp(-2.0, 2.0)
}

fn board(house: &House, shift: f64, owner: OwnerKind) -> f64 {
    tickets::board_moves(house.excess(shift), house.excess(-house.drift), house.elasticity, owner)
}

/// Next season at `prices` as far as anyone can tell now, with `more` seats: the same
/// division and visitors, a usual season on the pitch, and as much of the club's wandering
/// as is usually kept.
fn ahead(sale: &Sale, prices: Prices, more: f64) -> Sale {
    let fades = (crowds::KEPT - 1.0) * sale.house.drift;
    let mut house = sale.house.clone();
    house.visits.iter_mut().for_each(|(middle, _)| *middle += fades);
    house.drift += fades;
    house.seats += more;
    sale.next(house, prices, 0.0)
}

#[cfg(test)]
pub(super) mod tests;
