//! Transfers between a world's clubs (M5, `planning/m5-market-plan.md`): on each Monday
//! review in an open window the clubs run by the AI look at one another's players. A
//! buyer's ceiling and a seller's floor are both `crate::market::keep`, read off each
//! club's own squad, revenue and pay scale; the player says what he would move for; the
//! buyer's board approves the fee and the wage together (`super::approve`); and the deal
//! settles on both clubs' books in one command before he changes squads. There is no other
//! way for a contracted player to move.
//!
//! Every decision reads public estimates. Another club's player is seen with an error of
//! the buyer's own (`VIEW_SD`), so clubs do not all want the same man. With the scouting
//! rule he is seen through `super::scouting` instead: what the public knows sets his usual
//! fee, and what the buyer's scouts add to it sets what he is worth to the buyer.

use crate::fmath::Exact as _;
use std::collections::{BTreeMap, BTreeSet};

use chrono::Datelike;
use serde::Serialize;

use super::abroad::ABROAD;
use super::approve::{Ask, Desk, Purchase};
use super::clauses::Pass;
use super::registration::{Papers, Room};
use super::scouting::Lens;
use super::{SimInstant, World, WorldError};
use crate::contract::{self, Contract};
use crate::finance::approval::{Answer, Because, Deal as Kind, Source};
use crate::finance::command::Command;
use crate::finance::administration::AGENTS;
use crate::finance::deal::{Basis, Deal, DirectCost, SellOn};
use crate::finance::money::Pence;
use crate::market::agents::{self, Medical};
use crate::market::{self, Approach, Choice, Reply, Replied, SUB_MARKET, Stake, Standing};
use crate::positions::{self, Pos};
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::scouting::View;
use crate::{PersonId, Position, RuleId, TeamId};

const DAY: i64 = 86_400;
pub(super) const MONTH: f64 = 30.4375 * DAY as f64;
/// Agents and the other costs of a signing are paid out of the game.

/// The chance a club works on a signing on a Monday of the summer window, of January, and
/// on the last Monday of either (*prior*).
const SUMMER: f64 = 0.55;
const JANUARY: f64 = 0.30;
const LAST: f64 = 0.80;
/// The same where deadline day has rounds of its own (model 4), and in each of those.
const LAST_MONDAY: f64 = 0.55;
const ROUND: f64 = 0.30;
/// The same from model 9, which has January as quiet as it is in life: a Monday, the last
/// one and a round of deadline day, in summer and in January (*fitted* to a season's
/// signings a club and to the winter's share of them and of the fees).
const PACE: [[f64; 3]; 2] = [[0.65, 0.60, 0.30], [0.15, 0.30, 0.15]];
/// The share of the other clubs' players on a club's list in one window (*prior*).
pub(super) const NOTICED: f64 = 0.35;
/// The spread of a buyer's view of another club's player about the public estimate.
const VIEW_SD: f64 = 0.8;
/// A deal must be worth this much of its usual fee to the two clubs together, or nobody
/// bothers (spec 06 §5.3's reluctance).
pub(super) const RELUCTANCE: f64 = 0.15;
/// A player who has moved stays this long.
pub(super) const SETTLED: i64 = 180 * DAY;
/// Squad sizes: a club at `FULL` buys nobody; one sale never leaves fewer than `LEAST`,
/// nor fewer than fifteen outfielders and two keepers who can play.
const FULL: usize = 28;
/// From model 11 that counts only those of `SENIOR` or more, since a squad list has no
/// place for the others, and `CROWDED` counts everybody. Of the 114 clubs in the six real
/// top divisions, 68 open with 28 or more and all but one with at most 35.
const SENIOR: f64 = 21.0;
const CROWDED: usize = 36;
/// The keepers a club may have and still buy a better one.
const KEEPERS: usize = 5;
/// And a club takes free agents only until it has this many (*prior*: a squad list's 25,
/// less one it keeps for somebody it buys).
const FILLED: usize = 24;
const LEAST: usize = 18;
const LEAST_OUTFIELD: usize = 15;
/// What a place out of position costs, in points of estimate, for each unit of missing
/// familiarity.
const MISFIT: f64 = 4.0;
/// Who fills a place nobody in the squad can: this far below the club's level.
const STOPGAP: f64 = 4.0;

/// One player as his club sees him.
pub(super) struct Man {
    pub id: PersonId,
    pub level: f64,
    familiar: [f64; 15],
    pub keeper: bool,
}

impl Man {
    /// His level in a place.
    fn at(&self, pos: Pos, level: f64) -> f64 {
        level - MISFIT * (1.0 - self.familiar[pos.index()])
    }
}

/// A club's side and its cover: who plays where, by estimate.
pub(super) struct Side {
    slots: [Pos; 11],
    stopgap: f64,
    /// The level in each place, first choice and cover.
    first: [f64; 11],
    second: [f64; 11],
    standing: BTreeMap<PersonId, Standing>,
    worth: f64,
}

impl Side {
    fn new(slots: [Pos; 11], squad: &[&Man], stopgap: f64) -> Side {
        let mut left: Vec<&Man> = squad.iter().copied().filter(|m| !m.keeper).collect();
        let mut keepers: Vec<&Man> = squad.iter().copied().filter(|m| m.keeper).collect();
        keepers.sort_by(|a, b| b.level.total_cmp(&a.level).then(a.id.cmp(&b.id)));
        let mut side = Side { slots, stopgap, first: [stopgap; 11], second: [stopgap; 11], standing: BTreeMap::new(), worth: 0.0 };
        for (k, standing) in [Standing::Starts, Standing::Cover].into_iter().enumerate() {
            let line = if k == 0 { &mut side.first } else { &mut side.second };
            if let Some(keeper) = keepers.get(k) {
                line[0] = keeper.level.max(stopgap);
                side.standing.insert(keeper.id, standing);
            }
            // Ten stopgaps too, so the assignment always has enough men.
            let score: Vec<Vec<f64>> = slots[1..]
                .iter()
                .map(|&slot| left.iter().map(|m| m.at(slot, m.level)).chain([stopgap; 10]).collect())
                .collect();
            let picked = positions::assign(&score);
            let mut used = BTreeSet::new();
            for (slot, &j) in picked.iter().enumerate() {
                line[slot + 1] = score[slot][j];
                if let Some(man) = left.get(j) {
                    side.standing.insert(man.id, standing);
                    used.insert(man.id);
                }
            }
            left.retain(|m| !used.contains(&m.id));
        }
        side.worth = (0..11).map(|k| { let w = weight(k); w * side.first[k] + (1.0 - w) * side.second[k] }).sum();
        side
    }

    /// What one more man of `level` adds to the side's worth and where he would stand: he
    /// takes the place he improves most, and whoever had it covers there.
    pub(super) fn with(&self, man: &Man, level: f64) -> (f64, Standing) {
        let mut best = (0.0, Standing::Spare);
        for (k, &slot) in self.slots.iter().enumerate() {
            if man.keeper != (k == 0) {
                continue;
            }
            let (own, w) = (if k == 0 { level } else { man.at(slot, level) }, weight(k));
            let (gain, standing) = if own > self.first[k] {
                (w * (own - self.first[k]) + (1.0 - w) * (self.first[k] - self.second[k]), Standing::Starts)
            } else {
                ((1.0 - w) * (own - self.second[k]), Standing::Cover)
            };
            if gain > best.0 {
                best = (gain, standing);
            }
        }
        best
    }

    /// The level that would get `man` into the side ahead of somebody.
    pub(super) fn to_start(&self, man: &Man) -> f64 {
        self.slots.iter().enumerate().filter(|(k, _)| man.keeper == (*k == 0))
            .map(|(k, &slot)| self.first[k] - if k == 0 { 0.0 } else { man.at(slot, 0.0) })
            .fold(f64::INFINITY, f64::min)
    }

    pub(super) fn standing(&self, person: PersonId) -> Standing {
        self.standing.get(&person).copied().unwrap_or(Standing::Spare)
    }
}

/// The first choice's share of a place.
fn weight(slot: usize) -> f64 {
    if slot == 0 { market::KEEPER } else { market::STARTER }
}

/// `shape` at no more than `most` men: each group's share, and what rounding leaves to the
/// largest remainders.
fn trimmed(shape: [usize; 4], most: usize) -> [usize; 4] {
    let heads: usize = shape.iter().sum();
    if heads <= most {
        return shape;
    }
    let mut out = shape.map(|n| n * most / heads);
    let mut order = [0, 1, 2, 3];
    order.sort_by_key(|&g| (std::cmp::Reverse(shape[g] * most % heads), g));
    let left = most - out.iter().sum::<usize>();
    for &g in &order[..left] {
        out[g] += 1;
    }
    out
}

/// A club at the market.
pub(super) struct Club {
    pub side: Side,
    /// £ a league point.
    pub per_point: f64,
    pub keepers: usize,
    /// Whether its squad is as big as it wants.
    pub crowded: bool,
    pub banned: Option<u32>,
    /// Whether it pays too late, or is in administration, and its league registers nobody.
    pub barred: bool,
    /// What its squad list and the FA leave it room for.
    pub room: Room,
    /// The room there would be without each of the men who don't start, and the points he is
    /// worth, the least first (model 15; empty before it).
    pub swaps: Vec<(Room, f64)>,
    /// Whether it is working on a signing this Monday.
    pub buys: bool,
}

impl Club {
    /// Whether it has no room, or may not register players.
    pub(super) fn full(&self) -> bool {
        self.banned.is_some() || self.crowded
    }
}

/// A player some club might sell.
pub(super) struct Lot {
    pub seller: TeamId,
    pub age: f64,
    pub level: f64,
    pub contract: Contract,
    pub ambition: f64,
    /// The least his club would take, in £, from a club here and from one abroad: more comes
    /// off that fee (`super::fifa`).
    pub floor: f64,
    pub floor_abroad: f64,
    /// The share of a fee from a club here that the seller keeps, now or later.
    pub kept: f64,
    /// What a player like him usually goes for.
    pub usual: f64,
    /// Whether the manager must be asked first.
    pub asks: bool,
    /// On the manager's transfer list, where every club sees him.
    pub listed: bool,
    /// Where he stands at his club, and its level.
    pub here: Standing,
    pub home: f64,
    /// What his club would miss him by, in £ a season.
    pub loss: f64,
    /// The fee that frees him whatever his club says, in £.
    pub release: Option<f64>,
    /// What another club needs to register him.
    pub papers: Papers,
    /// What the public makes of him, with the scouting rule.
    pub public: Option<View>,
    /// Himself, if he is abroad: he joins the world with his first deal here.
    pub player: Option<Box<crate::Player>>,
    /// The terms of one who costs no fee.
    pub free: Option<Free>,
}

/// A player who may go for nothing.
#[derive(Clone, Copy, Debug)]
pub(super) struct Free {
    /// When the contract he has runs out, if it has not.
    pub starts: Option<SimInstant>,
    /// Whether he has nothing better to weigh an offer against: his contract is up, or his
    /// club does not want him, or he has turned it down for the last time.
    pub done: bool,
}

impl Lot {
    /// `fee` as the clubs quote it, or nothing for a free player.
    fn fee(&self, fee: f64) -> Pence {
        if self.free.is_some() { Pence::ZERO } else { market::quoted(fee) }
    }

    /// The least his club would take from `buyer`.
    fn least(&self, buyer: TeamId) -> f64 {
        if buyer == ABROAD { self.floor_abroad } else { self.floor }
    }
}

/// A buyer for a lot, with a deal both sides and the player would do.
pub(super) struct Offered {
    pub person: PersonId,
    pub buyer: TeamId,
    /// The most the buyer would pay, in £.
    pub ceiling: f64,
    pub surplus: f64,
    pub weekly: u32,
    /// How well it suits him: the log of its wage over the least he would come for.
    pub keen: f64,
    pub until: SimInstant,
}

/// A transfer between two clubs, as both sets of books have it.
#[derive(Clone, Debug, Serialize)]
pub struct TransferRow {
    pub person: PersonId,
    pub name: String,
    pub position: Position,
    pub age: f64,
    pub estimate: u8,
    /// The day in London, and its window: a year, and whether it is the summer's.
    pub date: String,
    pub window: (i32, bool),
    pub from: String,
    pub to: String,
    /// Whether one of the two is a club abroad, named by its country.
    pub abroad: bool,
    /// In pence.
    pub fee: i64,
    /// What came off the fee before the seller had it: for the clubs that trained him, and
    /// his own part.
    pub training: i64,
    pub share: i64,
    /// The clubs here among those that trained him, and what each has.
    pub trained: Vec<(String, i64)>,
    pub agent: i64,
    pub instalments: usize,
    /// His wage here: 0 for one who went abroad.
    pub weekly: u32,
    /// The last day of his contract.
    pub until: String,
}

impl World {
    /// The market rule: when it took effect, and its model.
    pub fn market_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Market { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Open the transfer market from the start of a new career. Every deal goes through the
    /// buyer's board, so it needs enforced budgets, and wages priced on each club's scale.
    pub fn enable_market(&mut self) -> Result<(), WorldError> {
        self.enable_market_model(market::MODEL)
    }

    pub(crate) fn enable_market_model(&mut self, model: u8) -> Result<(), WorldError> {
        if self.market_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::Finance(format!("the transfer market needs {why}")));
        if self.spending_rule().is_none_or(|(_, model)| model < 2) {
            return refuse("boards that approve every deal (--budgets enforce)");
        }
        if self.contracts_rule().is_none_or(|(_, model)| model < 5) {
            return refuse("contracts priced on each club's scale (--contracts)");
        }
        if !self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played.is_empty() {
            return refuse("a new career");
        }
        if self.home().is_some_and(|home| market::country::of(home.nation).is_none()) {
            return refuse("the country's transfer rules, which are built for England, France, Germany, Italy, Spain and Turkey");
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Market { model },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// Keep the registers in step with the contracts at an event: a new deal for a bought
    /// player spreads what is left of his fee over it, and one whose contract ran out
    /// leaves the books, even if his old club takes him back the same day: that deal has no
    /// fee to spread. `known` is how many contracts there were before the event.
    pub(super) fn settle_registrations(&mut self, at: SimInstant, known: usize, leaving: &[PersonId]) -> Result<(), WorldError> {
        if self.market_rule().is_none() {
            return Ok(());
        }
        let day = at.to_london().date();
        let books = self.books().expect("a market has books");
        let mut commands = Vec::new();
        for &person in leaving {
            if let Some(asset) = books.held_asset(person.0) {
                commands.push(Command::FreeRelease { asset: asset.key.clone(), date: day });
            }
        }
        for contract in &self.matchday.as_ref().expect("a career with contracts").contracts[known..] {
            if leaving.contains(&contract.person) {
                continue;
            }
            let end = contract::last_day(contract.expires).to_london().date();
            if let Some(asset) = books.held_asset(contract.person.0)
                && asset.club == contract.team.0 as u32
                && end > asset.contract_end
            {
                commands.push(Command::Extend { asset: asset.key.clone(), date: day, contract_end: end });
            }
        }
        for command in commands {
            self.post(command)?;
        }
        Ok(())
    }

    /// The clubs' business on one Monday: the manager's bids and the sales he has agreed,
    /// then at most one signing and one sale a club, the deals with most in them first. A
    /// club after one of the manager's players asks him first, unless he has listed the
    /// player at that price. Returns how many players moved.
    pub(super) fn trade(
        &mut self,
        at: SimInstant,
        history: &crate::condition::History,
        desk: &mut Option<Desk>,
    ) -> Result<usize, WorldError> {
        if self.market_rule().is_none() {
            return Ok(0);
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let managed = state.managed_at(at);
        let due: Vec<market::Bid> = state.market.bids.iter().filter(|bid| !bid.ahead && self.next_market_day(bid.at) == at).copied().collect();
        let sales: Vec<Approach> = state.market.approaches.iter()
            .filter(|a| state.market.answered(a).is_some_and(|answer| answer.accept && self.next_market_day(answer.at) == at))
            .copied().collect();
        // A bid made for a club he has since left goes with the job.
        let stands = |made: SimInstant| managed.is_some() && state.managed_at(made) == managed;
        let (due, gone): (Vec<_>, Vec<_>) = due.into_iter().partition(|bid| stands(bid.at));
        let (sales, lost): (Vec<_>, Vec<_>) = sales.into_iter().partition(|a| stands(a.at));
        let gone = gone.iter().map(|bid| bid.person).chain(lost.iter().map(|a| a.person)).collect::<Vec<_>>();
        self.reply(at, gone, Reply::Closed);
        if !contract::window_open(at) {
            self.reply(at, due.iter().map(|bid| bid.person).chain(sales.iter().map(|a| a.person)), Reply::Closed);
            return Ok(0);
        }
        let Some(desk) = desk.as_mut() else { return Ok(0) };
        // Requests for a loan are answered after the day's transfers (`place_loans`).
        let due: Vec<_> = due.into_iter().filter(|bid| !bid.loan).collect();
        let (clubs, lots) = self.market_day(at, history)?;
        let mut bids = self.bids(at, &clubs, &lots);
        bids.sort_by(|a, b| b.surplus.total_cmp(&a.surplus).then(a.person.cmp(&b.person)).then(a.buyer.cmp(&b.buyer)));
        // The bids for each player, in the same order.
        let mut suitors: BTreeMap<PersonId, Vec<usize>> = BTreeMap::new();
        for (k, bid) in bids.iter().enumerate() {
            suitors.entry(bid.person).or_default().push(k);
        }
        let (mut bought, mut sold) = (BTreeSet::new(), BTreeSet::new());
        // Nobody else takes a player on the day he fails a medical.
        let (mut moved, mut failed) = (BTreeSet::new(), BTreeSet::new());
        let managed_trades = managed.is_some() && self.matchday.as_ref().is_some_and(|state| state.market.assistant_at(at));
        // The manager trades as much as he likes; the other clubs still do one deal a day.
        for sale in sales {
            let reply = self.close_sale(at, &sale, &clubs, &lots, history, desk)?;
            if reply == Reply::Done {
                bought.extend(Some(sale.buyer).filter(|&team| team != ABROAD));
                sold.insert(lots[&sale.person].seller);
                moved.insert(sale.person);
            }
            self.reply(at, [sale.person], reply);
        }
        for bid in due {
            let team = managed.expect("his bids stand");
            let reply = match lots.get(&bid.person) {
                _ if moved.contains(&bid.person) => Reply::Closed,
                Some(lot) if lot.seller == ABROAD || !sold.contains(&lot.seller) => {
                    let rival = bids.iter().filter(|b| b.person == bid.person).map(|b| b.ceiling).fold(0.0, f64::max);
                    let others: Vec<&Offered> = bids.iter().filter(|o| o.person == bid.person && !bought.contains(&o.buyer)).collect();
                    self.answer_bid(at, team, &bid, lot, rival, &others, &clubs, history, desk)?
                }
                _ => Reply::NotForSale,
            };
            if let Reply::Hijacked { by } = reply {
                bought.extend(Some(by).filter(|&team| team != ABROAD));
            }
            if matches!(reply, Reply::Done | Reply::Hijacked { .. }) {
                sold.extend(Some(lots[&bid.person].seller).filter(|&team| team != ABROAD));
                moved.insert(bid.person);
            }
            self.reply(at, [bid.person], reply);
        }
        for (k, bid) in bids.iter().enumerate() {
            let lot = &lots[&bid.person];
            // The manager hears of one club a player at a time, and not again from one he
            // has turned away this window. From model 2 a club that has signed somebody
            // today may still ask.
            let mut asking = Some(lot.seller) == managed && lot.asks;
            let busy = bought.contains(&bid.buyer) && !(asking && self.trades_abroad());
            if moved.contains(&bid.person) || failed.contains(&bid.person) || busy || sold.contains(&lot.seller) {
                continue;
            }
            // The next club willing to go for him sets the least he fetches.
            let suitors = &suitors[&bid.person];
            let rival = suitors[suitors.partition_point(|&other| other <= k)..]
                .iter()
                .map(|&other| &bids[other])
                .filter(|other| !bought.contains(&other.buyer))
                .map(|other| other.ceiling)
                .fold(0.0, f64::max);
            let mut price = if lot.free.is_some() { 0.0 } else { self.asking_price(at, bid.person, lot).max(lot.least(bid.buyer)).max(rival).min(bid.ceiling) };
            // Nor is there any use in asking in the window's last round.
            let late = self.has_agents() && !contract::window_open(self.next_market_day(at));
            let free = !asking || !late && self.may_ask(at, bid);
            // A club that meets his release clause need not ask, nor pay any more.
            let freed = lot.release.filter(|&fee| bid.ceiling >= fee && (price >= fee || !free));
            if let Some(fee) = freed {
                (price, asking) = (fee, false);
            } else if !free {
                continue;
            }
            // Before anything is signed another club may match it and suit him better.
            let others = suitors.iter().map(|&o| &bids[o]).filter(|o| o.buyer != bid.buyer && !bought.contains(&o.buyer));
            let bid = if asking { bid } else { self.thief(at, bid.person, bid.keen, price, others).unwrap_or(bid) };
            // A smaller club selling a young player keeps a share of the next profit, and
            // takes less now. The manager strikes his own bargains.
            let points = if freed.is_some() || Some(lot.seller) == managed && !managed_trades { 0 } else { self.sell_on(at, bid.person, lot, bid.buyer) };
            let kept = 1.0 - agents::sell_on_worth(points, lot.age);
            price *= kept;
            // His club would sooner take its floor than lose the sale to the buyer's board.
            let (mut agreed, mut refused) = (None, None);
            // Nobody insults the manager with it, though.
            let least = if asking || freed.is_some() { price } else { (lot.least(bid.buyer) * kept).min(price) };
            for fee in [price, least] {
                // A club abroad answers to no board here.
                let purchase = self.purchase(at, bid.buyer, bid.person, bid.weekly, bid.until, lot.fee(fee));
                let backed = if bid.buyer == ABROAD { Ok(Source::Budget) } else { desk.afford(self, &purchase)? };
                match backed {
                    Ok(source) => {
                        agreed = Some((purchase, source));
                        break;
                    }
                    Err(because) => {
                        refused.get_or_insert((purchase, because));
                        if fee <= least || matches!(because, Because::Arrears { .. }) {
                            break;
                        }
                    }
                }
            }
            let Some((purchase, source)) = agreed else {
                if let Some((purchase, because)) = refused {
                    desk.rule(&purchase.ask, Kind::Purchase, because, Answer::Refused);
                }
                continue;
            };
            if asking {
                let fee = purchase.fee().pence() as u64 / 100;
                let approach = Approach { at, person: bid.person, buyer: bid.buyer, fee, weekly: bid.weekly, until: bid.until };
                self.matchday.as_mut().expect("a career with contracts").market.approaches.push(approach);
                bought.extend(Some(bid.buyer).filter(|&team| team != ABROAD));
                sold.insert(lot.seller);
                continue;
            }
            let purchase = match self.examine(at, bid.person, lot.age, bid.buyer, history) {
                Medical::Clear => purchase,
                Medical::Concern if lot.free.is_some() => purchase,
                // Money off, if his club will still sell.
                Medical::Concern => {
                    let fee = (purchase.fee().pence() as f64 / 100.0 * (1.0 - agents::CONCERN_CUT)).max(least);
                    self.purchase(at, bid.buyer, bid.person, bid.weekly, bid.until, market::quoted(fee))
                }
                Medical::Fail => {
                    failed.insert(bid.person);
                    continue;
                }
            };
            self.complete(at, lot, &purchase, source, points, desk)?;
            // Clubs abroad are many, so they are never done for the day.
            bought.extend(Some(bid.buyer).filter(|&team| team != ABROAD));
            sold.extend(Some(lot.seller).filter(|&team| team != ABROAD));
            moved.insert(bid.person);
        }
        Ok(moved.len())
    }

    /// What a player's club asks for him, whoever is buying: drawn once a window about the
    /// usual fee, and never under what he is worth to it.
    pub(super) fn asking_price(&self, at: SimInstant, person: PersonId, lot: &Lot) -> f64 {
        let z = crate::hidden::normal(self.rng.stream(SUB_MARKET, person.0, window(at), market::PRICE), 0);
        (lot.usual * (market::FEE_SD * z).exact_exp()).max(lot.floor)
    }

    /// Keep what the manager is told about each of `people`.
    pub(super) fn reply(&mut self, at: SimInstant, people: impl IntoIterator<Item = PersonId>, reply: Reply) {
        let replies = &mut self.matchday.as_mut().expect("a career with contracts").market.replies;
        replies.extend(people.into_iter().map(|person| Replied { at, person, reply }));
    }

    /// Whether a club may ask the manager about a player: nobody else is waiting for his
    /// answer, and he has not turned this club away in the same window.
    fn may_ask(&self, at: SimInstant, bid: &Offered) -> bool {
        let market = &self.matchday.as_ref().expect("a career with contracts").market;
        market.approaches.iter().rev().filter(|a| a.person == bid.person).all(|a| {
            let answered = market.answered(a);
            let waiting = answered.is_none() && a.last() > at;
            !waiting && !(a.buyer == bid.buyer && window(a.at) == window(at))
        })
    }

    /// Answer the manager's bid: his club first, then the player, then the manager's own
    /// board on the day. The deal is done if all three agree.
    #[allow(clippy::too_many_arguments)]
    fn answer_bid(&mut self, at: SimInstant, team: TeamId, bid: &market::Bid, lot: &Lot, rival: f64, others: &[&Offered],
        clubs: &BTreeMap<TeamId, Club>, history: &crate::condition::History, desk: &mut Desk) -> Result<Reply, WorldError> {
        if let Some(case) = clubs[&team].banned {
            return Ok(Reply::Blocked { case });
        }
        if let Some(refused) = self.no_permit(at, team, &lot.papers, history) {
            return Ok(refused);
        }
        let price = self.asking_price(at, bid.person, lot).max(rival) * (1.0 - agents::sell_on_worth(bid.sell_on, lot.age));
        let price = lot.release.map_or(price, |fee| price.min(fee));
        let warned = self.warned(bid.person, at);
        let wants = lot.fee(price).pence() as u64 / 100;
        let wants = warned.map_or(wants, |fee| wants.min(fee));
        if bid.fee < wants {
            return Ok(Reply::Price { wants, rival: rival > 0.0 });
        }
        let until = contract::expiry(at, bid.seasons);
        let players = &self.matchday.as_ref().expect("a career with contracts").players;
        let player = lot.player.as_deref().unwrap_or_else(|| &players[&bid.person]);
        let standings = self.standings(at).expect("contracts model 5");
        let man = self.man(player, at);
        let (_, there) = clubs[&team].side.with(&man, man.level);
        let step = (standings.level(team) - lot.home) / 3.0;
        let least = self.least_wage(at, bid.person, lot, team, there, step, until);
        if f64::from(bid.weekly) < least {
            // Past twice what the club's scale pays him he is not coming for the money.
            let fair = standings.wage(team, self.wage_score(player, at));
            let opening = if self.has_agents() { self.agent(bid.person).opening() } else { 1.0 };
            let wants = (least * opening / 100.0).ceil() as u32 * 100;
            return Ok(if least > 2.0 * fair.max(f64::from(lot.contract.weekly)) { Reply::Unwilling } else { Reply::Wage { wants } });
        }
        let keen = (f64::from(bid.weekly) / least).exact_ln();
        if let Some(other) = self.thief(at, bid.person, keen, bid.fee as f64, others.iter().copied()) {
            let theirs = self.purchase(at, other.buyer, bid.person, other.weekly, other.until, super::dealings::pounds(bid.fee));
            let backed = if other.buyer == ABROAD { Ok(Source::Budget) } else { desk.afford(self, &theirs)? };
            if let Ok(source) = backed && self.examine(at, bid.person, lot.age, other.buyer, history) != Medical::Fail {
                self.complete(at, lot, &theirs, source, 0, desk)?;
                return Ok(Reply::Hijacked { by: other.buyer });
            }
        }
        let purchase = self.purchase(at, team, bid.person, bid.weekly, until, super::dealings::pounds(bid.fee));
        match desk.afford(self, &purchase)? {
            Err(because) => Ok(Reply::Board { because }),
            Ok(source) => {
                let found = if warned.is_some() { Medical::Clear } else { self.examine(at, bid.person, lot.age, team, history) };
                if found == Medical::Fail || found == Medical::Concern && lot.free.is_none() {
                    let less = market::quoted((bid.fee as f64 * (1.0 - agents::CONCERN_CUT)).max(lot.floor.min(bid.fee as f64)));
                    let fail = found == Medical::Fail;
                    return Ok(Reply::Medical { fail, wants: (less.pence() as u64 / 100).min(bid.fee) });
                }
                self.complete(at, lot, &purchase, source, bid.sell_on, desk)?;
                Ok(Reply::Done)
            }
        }
    }

    /// Complete a sale the manager agreed, if the buyer still can.
    fn close_sale(&mut self, at: SimInstant, sale: &Approach, clubs: &BTreeMap<TeamId, Club>, lots: &BTreeMap<PersonId, Lot>,
        history: &crate::condition::History, desk: &mut Desk) -> Result<Reply, WorldError> {
        let Some(lot) = lots.get(&sale.person).filter(|lot| lot.seller != sale.buyer) else { return Ok(Reply::NotForSale) };
        if sale.buyer != ABROAD {
            let Some(club) = clubs.get(&sale.buyer).filter(|club| !club.crowded) else { return Ok(Reply::Closed) };
            if let Some(case) = club.banned {
                return Ok(Reply::Blocked { case });
            }
        }
        // The lots were drawn up before the day's first sale.
        let keeper = |p: &&crate::Player| p.position == Position::Goalkeeper;
        let state = self.matchday.as_ref().expect("a career with contracts");
        let (keepers, rest): (Vec<_>, Vec<_>) = state.players.values().filter(|p| p.team == lot.seller).partition(keeper);
        let going = &state.players[&sale.person];
        if keepers.len() + rest.len() <= LEAST || if keeper(&going) { keepers.len() <= 2 } else { rest.len() <= LEAST_OUTFIELD } {
            return Ok(Reply::NotForSale);
        }
        let purchase = self.purchase(at, sale.buyer, sale.person, sale.weekly, sale.until, super::dealings::pounds(sale.fee));
        let backed = if sale.buyer == ABROAD { Ok(Source::Budget) } else { desk.afford(self, &purchase)? };
        match backed {
            Err(because) => Ok(Reply::Board { because }),
            // They stand by the price for anything short of a failure.
            Ok(_) if self.examine(at, sale.person, lot.age, sale.buyer, history) == Medical::Fail => {
                Ok(Reply::Medical { fail: true, wants: 0 })
            }
            Ok(source) => {
                self.complete(at, lot, &purchase, source, 0, desk)?;
                Ok(Reply::Done)
            }
        }
    }

    /// The least a week `person` would join `buyer` for, a club `step` levels above his own
    /// where he would stand `there`, on a contract to `until`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn least_wage(&self, at: SimInstant, person: PersonId, lot: &Lot, buyer: TeamId, there: Standing, step: f64,
        until: SimInstant) -> f64 {
        let pair = (window(at) << 32) | buyer.0;
        f64::from(lot.contract.weekly) * market::demand(&Choice {
            age: lot.age,
            ambition: lot.ambition,
            here: lot.here,
            there,
            level: step,
            europe: self.european_draw(at, lot.seller, buyer),
            years: (until.seconds() - lot.contract.expires.seconds()) as f64 / (12.0 * MONTH),
            mood: crate::hidden::normal(self.rng.stream(SUB_MARKET, person.0, pair, market::MOOD), 0),
        })
    }

    /// Settle a deal on both clubs' books, then give him his contract and move him.
    /// His old club keeps `points` basis points of the profit on his next sale.
    fn complete(&mut self, at: SimInstant, lot: &Lot, purchase: &Purchase, source: Source, points: u32, desk: &mut Desk) -> Result<(), WorldError> {
        let (comes, goes) = (lot.seller == ABROAD, purchase.ask.team == ABROAD);
        if !goes {
            desk.bought(self, purchase, source)?;
        }
        if !comes {
            desk.sold(self, lot.seller, lot.contract.weekly)?;
        }
        let day = at.to_london().date();
        let bid = &purchase.ask;
        let books = self.books().expect("a market has books");
        let state = self.matchday.as_ref().expect("a career with contracts");
        let cuts = state.players.get(&bid.person).map(|player| {
            let moves: Vec<_> = state.moves.iter().filter(|m| m.person == bid.person).copied().collect();
            self.cuts(at, player, &lot.contract, &moves, bid.team)
        }).unwrap_or_default();
        let deal = Deal {
            key: format!("transfer/{}/{day}", bid.person.0),
            buyer: bid.team.0 as u32,
            seller: lot.seller.0 as u32,
            person: bid.person.0,
            registered: day,
            contract_end: contract::last_day(bid.until).to_london().date(),
            instalments: purchase.instalments.clone(),
            direct: purchase.agent.is_positive().then_some(DirectCost { payee: AGENTS, amount: purchase.agent, after: purchase.agent_due.map_or(0, |due| (due - day).num_days() as u16) }),
            seller_asset: books.held_asset(bid.person.0).map(|asset| asset.key.clone()),
            sell_ons: (points > 0 && !comes && !goes).then(|| SellOn {
                beneficiary: lot.seller.0 as u32,
                basis: Basis::ProfitOverFee,
                basis_points: points,
                deductions: Pence::ZERO,
                original_fee: purchase.fee(),
                cap: None,
            }).into_iter().collect(),
            training: cuts.training,
            player_share: cuts.player,
        };
        self.post(Command::Deal { deal: Box::new(deal) })?;
        // One who comes from abroad starts here today; one who goes is nobody's here.
        let arrival = lot.player.as_deref().map(|player| crate::Player {
            team: bid.team,
            name: self.foreign_name(bid.person),
            estimated_at: at,
            joined: player.joined.map(|joined| crate::Joined { at, ..joined }),
            ..player.clone()
        });
        let state = self.matchday.as_mut().expect("a career with contracts");
        match arrival {
            Some(player) => {
                state.players.insert(player.id, player);
            }
            None => state.move_player(bid.person, if goes { TeamId::NONE } else { bid.team }, at)?,
        }
        if goes {
            return Ok(());
        }
        state.contracts.push(Contract { person: bid.person, team: bid.team, signed: at, expires: bid.until, weekly: bid.weekly });
        Ok(())
    }

    /// The players on the managed club's sheet for a match about to kick off: the sheet is
    /// in and they play, so nobody deals for them until it is over.
    fn named_for_today(&self, at: SimInstant) -> BTreeSet<PersonId> {
        let Some(state) = self.matchday.as_ref() else { return BTreeSet::new() };
        self.managed_fixtures()
            .filter(|(event, _)| super::sheet_deadline(event.at) < at && at <= super::kickoff(event.at))
            .filter_map(|(event, _)| state.lineups.get(&event.id))
            .flat_map(|sheet| sheet.lineup.starters.iter().chain(&sheet.lineup.bench).copied())
            .collect()
    }

    /// Whether January is as quiet as in life (model 9).
    pub(super) fn quiet_january(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 9)
    }

    /// Whether clubs count their squads by those old enough to need a place on a list
    /// (model 11).
    pub(super) fn counts_seniors(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 11)
    }

    /// Whether a squad of these ages is as big as a club wants.
    pub(super) fn crowded(&self, ages: impl Iterator<Item = f64>) -> bool {
        let (mut heads, mut seniors) = (0, 0);
        for age in ages {
            heads += 1;
            seniors += usize::from(age >= SENIOR);
        }
        if self.counts_seniors() { seniors >= FULL || heads >= CROWDED } else { heads >= FULL }
    }

    /// The shape free agents fill a squad up to: its opening one, and from model 11 the same
    /// shape at no more than `FILLED` men, so that a club which opened with thirty leaves
    /// itself room to buy.
    pub(super) fn filled(&self, shape: [usize; 4]) -> [usize; 4] {
        if self.counts_seniors() { trimmed(shape, FILLED) } else { shape }
    }

    /// The chance a club works on a signing at a review.
    fn pace(&self, at: SimInstant) -> f64 {
        let january = at.to_london().date().month0() == 0;
        let (round, last) = (super::clauses::is_round(at), market::last_review(at));
        if self.quiet_january() {
            PACE[usize::from(january)][if round { 2 } else { usize::from(last) }]
        } else if round {
            ROUND
        } else if last {
            if self.has_agents() { LAST_MONDAY } else { LAST }
        } else if january {
            JANUARY
        } else {
            SUMMER
        }
    }

    /// Every club at the market and every player whose club would listen.
    pub(super) fn market_day(&self, at: SimInstant, history: &crate::condition::History)
        -> Result<(BTreeMap<TeamId, Club>, BTreeMap<PersonId, Lot>), WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let books = self.books().expect("a market has books");
        let horizon = SimInstant::from_seconds(at.seconds() + contract::AVAILABLE_DAYS * DAY);
        let out = |person| history.spells(person, at, &self.rng).iter().any(|s| s.covers(at) && s.until > horizon);
        let january = at.to_london().date().month0() == 0;
        let chance = self.pace(at);
        let develops = self.development().is_some();
        let swapping = self.makes_room();
        let rooms = self.rooms(at, history);
        let named = self.named_for_today(at);
        // The manager buys and sells for himself, unless the assistant does it for him.
        let manager = state.managed_at(at).filter(|_| !state.market.assistant_at(at));
        let mut men: BTreeMap<TeamId, Vec<Man>> = BTreeMap::new();
        for player in state.players.values().filter(|p| p.team != TeamId::NONE) {
            men.entry(player.team).or_default().push(self.man(player, at));
        }
        let recent = |then: SimInstant| then.seconds() > at.seconds() - SETTLED;
        let mut settled: BTreeSet<PersonId> = state.moves.iter().rev().take_while(|m| recent(m.at))
            .filter(|m| !books.came_back_on(m.person.0, m.at.to_london().date()))
            .map(|m| m.person).collect();
        if self.trades_abroad() {
            // From model 3 an academy's new graduates may go straight out.
            let graduate = |p: &crate::Player| self.lends() && contract::joined_from_outside(p.id) == Some(false);
            settled.extend(state.players.values().filter(|p| p.joined.is_some_and(|j| recent(j.at)) && !graduate(p)).map(|p| p.id));
        }
        // One who has signed for somebody else from July stays until then.
        settled.extend(books.agreements().filter(|a| a.waits(at.to_london().date())).map(|a| PersonId(a.person)));
        let standings = self.standings(at).expect("contracts model 5");
        let lens = self.lens(at);
        let current = self.contracts_on(at);
        let (mut clubs, mut lots) = (BTreeMap::new(), BTreeMap::new());
        let index = (self.late_rules() || self.spends_idle()).then(|| super::finance::CashIndex::new(self));
        let moves = if self.follows_fifa() { self.moves_by_person() } else { BTreeMap::new() };
        // Everybody's registration, and when his deal was first signed.
        let (held, first) = (books.held_assets(), self.first_signed());
        for (&team, squad) in &men {
            let per_point = self.per_point(team, at, index.as_ref());
            let all: Vec<&Man> = squad.iter().collect();
            let side = self.side(team, squad, at);
            let (slots, stopgap) = (side.slots, side.stopgap);
            let away: BTreeSet<PersonId> = squad.iter().map(|m| m.id).filter(|&id| out(id)).collect();
            let mut fit = [0; 2];
            for man in squad.iter().filter(|m| !away.contains(&m.id)) {
                fit[usize::from(!man.keeper)] += 1;
            }
            let banned = self.registration_block(team, at, contract::OfferKind::Sign);
            let act = self.rng.stream(SUB_MARKET, team.0, at.seconds() as u64, market::ACT).unit(0) < chance;
            // An administrator sells anybody at a fair price, and asks no manager.
            let run = books.in_administration(team.0 as u32).is_some();
            let barred = index.as_ref().is_some_and(|index| self.embargo(team.0 as u32, at.to_london().date(), index).is_some());
            let mut swaps = Vec::new();
            for man in squad.iter().filter(|m| !settled.contains(&m.id) && !away.contains(&m.id) && !named.contains(&m.id)) {
                // One who signed a new deal this morning is not for sale this afternoon: a
                // moment holds one contract a player.
                let Some(&contract) = current.get(&man.id).filter(|c| c.team == team && c.signed < at) else { continue };
                // Nor is one here on loan theirs to sell.
                if books.lent_on(man.id.0, at.to_london().date()).is_some() {
                    continue;
                }
                if squad.len() <= LEAST || (man.keeper && fit[0] <= 2) || (!man.keeper && fit[1] <= LEAST_OUTFIELD) {
                    continue;
                }
                let others: Vec<&Man> = all.iter().copied().filter(|m| m.id != man.id).collect();
                let loss = if side.standing(man.id) == Standing::Spare { 0.0 } else { side.worth - Side::new(slots, &others, stopgap).worth };
                let player = &state.players[&man.id];
                let papers = self.papers(player, team, at, history);
                if !rooms[&team].spares(&papers) {
                    continue;
                }
                if swapping && side.standing(man.id) != Standing::Starts {
                    swaps.push((rooms[&team].without(&papers), loss.max(0.0)));
                }
                let age = self.age_at(player, at);
                let months = months(at, contract.expires);
                let public = lens.as_ref().map(|lens| self.public_view(lens, history, player));
                let usual = self.price() * market::fee(public.map_or(man.level, |v| v.mean), age, man.keeper, months);
                let moves = moves.get(&man.id).map_or(&[][..], Vec::as_slice);
                let kept = |buyer| self.cuts(at, player, &contract, moves, buyer).kept();
                let (kept, kept_abroad) = (kept(TeamId::NONE), kept(ABROAD));
                let mut floor = market::keep(&Stake {
                    points: market::POINTS * loss.max(0.0),
                    per_point,
                    wage: self.yearly(team, contract.weekly, at),
                    level: man.level,
                    age,
                    keeper: man.keeper,
                    months: market::retained(months),
                    develops,
                    price: self.price() * kept,
                });
                let mut cap = market::FLOOR_CAP;
                if january && side.standing(man.id) == Standing::Starts {
                    let more = if self.quiet_january() { market::MIDSEASON_9 } else { market::MIDSEASON };
                    floor *= more;
                    cap *= more;
                }
                let floor = floor.min(cap * usual).max(market::LEAST_FEE);
                // What it owes the clubs that trained him and the one it bought him from comes
                // out of the sale.
                let clause = held.get(&man.id.0).and_then(|asset| asset.sell_ons.first());
                let (points, paid) = clause.map_or((0, 0.0), |c| (c.basis_points, c.original_fee.pence() as f64 / 100.0));
                let gross = |kept| agents::grossed(floor, points, paid, kept);
                let (mut floor, mut floor_abroad) = (gross(kept), gross(kept_abroad));
                let release = self.release_for(contract.person, first[&(contract.person, contract.team, contract.expires)], contract.expires);
                // A listed player goes at his price; for the rest the manager is asked.
                let listed = (Some(team) == manager).then(|| state.market.listed(man.id, at, false)).flatten();
                if let Some(fee) = listed {
                    (floor, floor_abroad) = (fee as f64, fee as f64);
                }
                if run {
                    let fair = (usual * (-market::FEE_SD).exact_exp()).max(market::LEAST_FEE);
                    (floor, floor_abroad) = (floor.min(fair), floor_abroad.min(fair));
                }
                if let Some(fee) = release {
                    (floor, floor_abroad) = (floor.min(fee), floor_abroad.min(fee));
                }
                let ambition = 0.5 + self.rng.stream(SUB_MARKET, man.id.0, 0, market::AMBITION).unit(0);
                lots.insert(man.id, Lot { seller: team, age, level: man.level, contract, ambition, floor, floor_abroad, kept, usual, asks: Some(team) == manager && listed.is_none() && !run, listed: listed.is_some() || run,
                    here: side.standing(man.id), home: standings.level(team), loss: per_point * market::POINTS * loss.max(0.0), release,
                    papers, public, player: None, free: None });
            }
            let crowded = self.crowded(squad.iter().map(|m| self.age_at(&state.players[&m.id], at)));
            swaps.sort_by(|a, b| a.1.total_cmp(&b.1));
            clubs.insert(team, Club {
                swaps,
                buys: act && banned.is_none() && !barred && !crowded && Some(team) != manager,
                banned,
                barred,
                room: rooms[&team],
                crowded,
                keepers: squad.iter().filter(|m| m.keeper).count(),
                side,
                per_point,
            });
        }
        lots.extend(self.foreign_lots(at, history));
        Ok((clubs, lots))
    }

    /// Everyone's contract in force at `at`: the last he signed.
    pub(super) fn contracts_on(&self, at: SimInstant) -> BTreeMap<PersonId, Contract> {
        let mut current: BTreeMap<PersonId, Contract> = BTreeMap::new();
        for c in self.matchday.iter().flat_map(|state| &state.contracts).filter(|c| c.signed <= at && at < c.expires) {
            if current.get(&c.person).is_none_or(|held| held.signed <= c.signed) {
                current.insert(c.person, *c);
            }
        }
        current
    }

    /// Whether money a club has left makes it want players more (model 13).
    fn spends_idle(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 13)
    }

    /// Whether a club whose list is full signs a man who would start and leaves one out who
    /// does not (model 15).
    fn makes_room(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 15)
    }

    /// What a league point is worth to a club, in £: a share of its income, and more to one
    /// whose board has money left for the squad.
    pub(super) fn per_point(&self, team: TeamId, at: SimInstant, index: Option<&super::finance::CashIndex>) -> f64 {
        let books = self.books().expect("a market has books");
        let club = team.0 as u32;
        let day = self.figures_at(club, at).to_london().date();
        let revenue = books.schedule_at(club, day).map_or(0, |s| self.yearly_income(club, s, day));
        let usual = revenue as f64 / 100.0 * market::POINT_SHARE;
        match index.filter(|_| self.spends_idle()) {
            Some(index) => {
                let budget = self.board_budget(club, at, index);
                usual * market::keener(budget.headroom as f64 / budget.revenue.max(1) as f64)
            }
            None => usual,
        }
    }

    /// Every bid worth making: the buyer has seen him, there is money in it for both clubs,
    /// and he would come for a wage the buyer's scale stretches to.
    fn bids(&self, at: SimInstant, clubs: &BTreeMap<TeamId, Club>, lots: &BTreeMap<PersonId, Lot>) -> Vec<Offered> {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let standings = self.standings(at).expect("contracts model 5");
        // One look a window: a deal that failed cannot be drawn again next week.
        let window = window(at);
        let lens = self.lens(at);
        let near = self.neighbourhood(at);
        let mut bids = Vec::new();
        for (&person, lot) in lots {
            let player = lot.player.as_deref().unwrap_or_else(|| &state.players[&person]);
            let man = self.man(player, at);
            let score = self.wage_score(player, at);
            bids.extend(self.foreign_bids(at, person, lot));
            for (&buyer, club) in clubs.iter().filter(|(team, club)| club.buys && **team != lot.seller) {
                let pair = (window << 32) | buyer.0;
                let noticed = NOTICED * Self::heard_of(&near, lot.seller, buyer, false);
                if !lot.listed && self.rng.stream(SUB_MARKET, person.0, pair, market::NOTICE).unit(0) >= noticed {
                    continue;
                }
                let level = self.seen(at, lens.as_ref(), lot, player, buyer);
                bids.extend(self.weigh_up(at, person, lot, (&man, score, level), buyer, club, &standings).ok());
            }
        }
        bids
    }

    /// The bid `buyer` would make for a player, or why it would not.
    pub(super) fn weigh(&self, at: SimInstant, person: PersonId, lot: &Lot, player: &crate::Player, buyer: TeamId, club: &Club)
        -> Result<Offered, Pass> {
        let standings = self.standings(at).expect("contracts model 5");
        let level = self.seen(at, self.lens(at).as_ref(), lot, player, buyer);
        self.weigh_up(at, person, lot, (&self.man(player, at), self.wage_score(player, at), level), buyer, club, &standings)
    }

    /// The level `buyer` takes another club's player to be at, in the window of `at`.
    pub(super) fn seen(&self, at: SimInstant, lens: Option<&Lens>, lot: &Lot, player: &crate::Player, buyer: TeamId) -> f64 {
        let level = match lens.zip(lot.public) {
            Some((lens, public)) => self.club_view(lens, public, player, buyer).mean,
            None => {
                let pair = (window(at) << 32) | buyer.0;
                lot.level + VIEW_SD * crate::hidden::normal(self.rng.stream(SUB_MARKET, player.id.0, pair, market::VIEW), 0)
            }
        };
        level.clamp(1.0, 20.0)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn weigh_up(&self, at: SimInstant, person: PersonId, lot: &Lot, (man, score, level): (&Man, f64, f64), buyer: TeamId, club: &Club,
        standings: &super::wages::Standings) -> Result<Offered, Pass> {
        let (mut gain, there) = club.side.with(man, level);
        // From model 11 a club with its three still takes one who would be its first choice.
        let most = if self.counts_seniors() && there == Standing::Starts { KEEPERS } else { 3 };
        if man.keeper && club.keepers >= most {
            return Err(Pass::Keepers);
        }
        if !club.room.takes(&lot.papers) {
            let place = club.swaps.iter().find(|(room, _)| there == Standing::Starts && room.takes(&lot.papers));
            let Some((_, worth)) = place else { return Err(Pass::Papers) };
            gain -= worth;
        }
        let pair = (window(at) << 32) | buyer.0;
        let unit = self.rng.stream(SUB_MARKET, person.0, pair, market::LENGTH).unit(0);
        let from = lot.free.and_then(|free| free.starts).unwrap_or(at);
        let until = contract::expiry(from, self.seasons(lot.age, unit));
        let step = (standings.level(buyer) - lot.home) / 3.0;
        let mut least = self.least_wage(at, person, lot, buyer, there, step, until);
        if lot.free.is_some_and(|free| free.done) {
            // As a free agent does, he would take what the club's own scale pays.
            least = least.min(standings.wage(buyer, score));
        }
        let Some(wage) = market::offer(least, standings.wage(buyer, score)) else { return Err(Pass::Wages) };
        let weekly = contract::weekly(52.0 * wage);
        let worth = market::keep(&Stake {
            points: market::POINTS * gain,
            per_point: club.per_point,
            wage: self.yearly(buyer, weekly, at),
            level,
            age: lot.age,
            keeper: man.keeper,
            months: months(from, until),
            develops: self.development().is_some(),
            price: self.price() * lot.kept,
        });
        let ceiling = if self.has_agents() {
            worth - self.agent_fee(from, person, weekly, until, Pence::ZERO).pence() as f64 / 100.0
        } else {
            worth / (1.0 + market::AGENT)
        };
        let surplus = ceiling - lot.floor;
        if surplus > RELUCTANCE * lot.usual && surplus > 0.0 {
            Ok(Offered { person, buyer, ceiling, surplus, weekly, keen: (wage / least).exact_ln(), until })
        } else {
            Err(Pass::Value(ceiling))
        }
    }

    /// A year of a weekly wage at `team` with its employer's tax, in £.
    pub(super) fn yearly(&self, team: TeamId, weekly: u32, at: SimInstant) -> f64 {
        let tax = self.books().expect("a market has books").payroll_tax(team.0 as u32, at.to_london().date());
        f64::from(weekly) * 52.0 * (100 + tax) as f64 / 100.0
    }

    /// The deal a club would sign a player on, for `fee`.
    pub(super) fn purchase(&self, at: SimInstant, buyer: TeamId, person: PersonId, weekly: u32, until: SimInstant, fee: Pence) -> Purchase {
        let day = at.to_london().date();
        // A free transfer has none, and its agent is paid when a fee would be.
        let instalments = if fee.is_zero() { Vec::new() } else { market::schedule(fee, day) };
        let first = crate::finance::ledger::Period::of(day).next().first_day();
        Purchase {
            ask: Ask { team: buyer, person, was: 0, weekly, until },
            // From model 4 the agent waits for his with the selling club.
            agent_due: self.has_agents().then_some(first),
            starts: None,
            instalments,
            agent: if buyer == ABROAD { Pence::ZERO } else { self.agent_fee(at, person, weekly, until, fee) },
        }
    }

    /// A club's side in its manager's formation.
    pub(super) fn side(&self, team: TeamId, squad: &[Man], at: SimInstant) -> Side {
        let slots = crate::v2::career::formation_of(&self.rng, self.manager_key(team, at)).positions();
        let mut levels: Vec<f64> = squad.iter().map(|m| m.level).collect();
        levels.sort_by(|a, b| b.total_cmp(a));
        levels.truncate(super::contracts::STRENGTH_DEPTH);
        let stopgap = (levels.iter().sum::<f64>() / levels.len().max(1) as f64 - STOPGAP).max(1.0);
        Side::new(slots, &squad.iter().collect::<Vec<_>>(), stopgap)
    }

    pub(super) fn man(&self, player: &crate::Player, at: SimInstant) -> Man {
        Man {
            id: player.id,
            level: f64::from(self.estimate_at(player, at)),
            familiar: positions::profile(&self.rng, player).familiarity.0,
            keeper: player.position == Position::Goalkeeper,
        }
    }

    /// Every transfer between two clubs so far, oldest first.
    pub fn transfers(&self) -> Result<Vec<TransferRow>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(books) = self.books() else { return Ok(Vec::new()) };
        let code = |team: TeamId, person: PersonId| {
            state.clubs.get(&team).map_or_else(|| self.country_abroad(person).to_string(), |c| c.code.clone())
        };
        let arrivals = state.players.values().filter_map(|p| Some(crate::matchday::Move { person: p.id, at: p.joined?.at, from: ABROAD, to: p.origin() }));
        let mut moves: Vec<crate::matchday::Move> = state.moves.iter().copied().chain(arrivals).collect();
        moves.sort_by_key(|m| (m.at, m.person));
        let eyes = self.onlooker();
        Ok(moves.iter()
            .filter_map(|m| {
                let day = m.at.to_london().date();
                let deal = books.deal(&format!("transfer/{}/{day}", m.person.0))?;
                let player = &state.players[&m.person];
                let contract = state.contracts.iter().find(|c| c.person == m.person && c.signed == m.at);
                Some(TransferRow {
                    person: m.person,
                    name: player.name.clone(),
                    position: player.position,
                    age: self.age_at(player, m.at),
                    estimate: self.shown(eyes.as_ref(), player, self.estimate_at(player, m.at)),
                    date: day.to_string(),
                    window: (day.year(), day.month0() > 0),
                    from: code(m.from, m.person),
                    to: code(m.to, m.person),
                    abroad: m.from == ABROAD || m.to == TeamId::NONE,
                    fee: deal.fee().map_or(0, Pence::pence),
                    training: deal.shared().0.pence(),
                    share: deal.shared().1.pence(),
                    trained: deal.training.iter().filter(|t| t.club != ABROAD.0 as u32)
                        .map(|t| (code(TeamId(t.club as _), m.person), deal.trained(t).pence())).collect(),
                    agent: deal.direct.map_or(0, |d| d.amount.pence()),
                    instalments: deal.instalments.len(),
                    weekly: contract.map_or(0, |c| c.weekly),
                    until: deal.contract_end.to_string(),
                })
            })
            .collect())
    }
}

pub(super) fn months(at: SimInstant, expires: SimInstant) -> f64 {
    (expires.seconds() - at.seconds()) as f64 / MONTH
}

/// A number for the window `at` falls in.
pub(super) fn window(at: SimInstant) -> u64 {
    let day = at.to_london().date();
    u64::from(day.year() as u32) << 1 | u64::from(day.month0() == 0)
}


#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::finance::register::Exit;
    use crate::v2::career::MatchEngine;
    use crate::{ENGLAND, Systems, Until, WorkerCount};
    use chrono::NaiveDate;

    pub(in crate::world) fn career(seed: u64) -> World {
        career_at(seed, TeamId(102))
    }

    pub(in crate::world) fn career_at(seed: u64, team: TeamId) -> World {
        career_in(ENGLAND, seed, team)
    }

    pub(in crate::world) fn career_in(pack: &str, seed: u64, team: TeamId) -> World {
        let model = std::env::var("MODEL").ok().and_then(|v| v.parse().ok()).unwrap_or(market::MODEL);
        career_on(pack, seed, team, model)
    }

    fn career_of_model(model: u8) -> World {
        career_on(crate::ENGLAND, 1, TeamId(102), model)
    }

    /// With SQUADS and EA set, on real squads (these stay on this Mac).
    pub(in crate::world) fn career_on(pack: &str, seed: u64, team: TeamId, model: u8) -> World {
        let mut world = World::new_league(pack, seed, team, MatchEngine::V2).unwrap();
        if let (Some(squads), Some(rows)) = (std::env::var_os("SQUADS"), std::env::var_os("EA")) {
            let source = crate::real_squads::SquadSource::load(squads.as_ref(), rows.as_ref()).unwrap();
            world.replace_squads(source.seed_for(pack, seed).unwrap().0).unwrap();
        }
        let systems = Systems { contracts: true, development: true, sackings: false, ..Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&super::super::finance::synthetic_pack(pack).unwrap()).unwrap();
        assert!(world.enable_market().unwrap_err().to_string().contains("--budgets enforce"));
        world.enable_spending().unwrap();
        world.enable_market_model(model).unwrap();
        world
    }

    /// A man whose deal ran out leaves the register, and signing him again the same day is a
    /// new deal with no fee in it; a renewal spreads what is left of his fee over its term.
    #[test]
    fn a_player_back_the_day_he_left_costs_nothing_more() {
        let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        for back in [true, false] {
            let mut world = career(1);
            let club = 102;
            let person = world.matchday().unwrap().players.values().find(|p| p.team.0 == club).unwrap().id;
            let registration = crate::finance::register::Registration {
                key: "bought".into(), club: club as u32, person: person.0,
                acquired: date(2026, 7, 1), contract_end: date(2027, 6, 30),
                cost: Pence::new(300_000_000), amortised: Pence::ZERO, from: world.today(),
            };
            world.post(Command::Register { registration }).unwrap();
            let at = contract::expiry(world.now(), 1);
            let known = world.matchday().unwrap().contracts.len();
            let again = Contract { person, team: TeamId(club), signed: at, expires: contract::expiry(at, 2), weekly: 1_000 };
            world.matchday.as_mut().unwrap().contracts.push(again);
            world.settle_registrations(at, known, if back { std::slice::from_ref(&person) } else { &[] }).unwrap();
            let asset = world.books().unwrap().held_asset(person.0);
            assert_eq!(asset.map(|a| a.contract_end), (!back).then_some(date(2029, 6, 30)));
        }
    }

    pub(in crate::world) fn london(y: i32, m: u32, d: u32) -> SimInstant {
        SimInstant::from_london(NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(12, 0, 0).unwrap()).single().unwrap()
    }

    pub(in crate::world) fn play_until(world: &mut World, end: SimInstant, until: Until) {
        while world.now() < end {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            // Only a stop turns the season.
            let until = if world.season_ended() { Until::NextStop } else { until };
            world.advance(until, WorkerCount::all()).unwrap();
        }
    }

    /// Every shape of up to forty men comes down to the most a club fills itself to, each
    /// group within a man of its exact share, and a shape that fits is left alone.
    #[test]
    fn a_trimmed_shape_keeps_its_proportions() {
        for k in 0..=5 {
            for d in 0..=14 {
                for m in 0..=14 {
                    for f in 0..=7 {
                        let shape = [k, d, m, f];
                        let (heads, out) = (k + d + m + f, trimmed(shape, FILLED));
                        assert_eq!(out.iter().sum::<usize>(), heads.min(FILLED), "{shape:?}");
                        if heads <= FILLED {
                            assert_eq!(out, shape);
                        }
                        for g in 0..4 {
                            assert!(heads <= FILLED || (out[g] * heads).abs_diff(shape[g] * FILLED) < heads, "{shape:?} {out:?}");
                        }
                    }
                }
            }
        }
        // By hand: 24 of 30 is four in five, so 3.2, 8, 8 and 4.8.
        assert_eq!(trimmed([4, 10, 10, 6], 24), [3, 8, 8, 5]);
    }

    /// Up to model 10 a club is full at 28 heads whoever they are. From model 11 it is full
    /// at 28 men of 21 or more, or at 36 of any age. Free agents then fill it to 24.
    #[test]
    fn the_young_take_no_place_from_a_signing() {
        for model in [10, market::MODEL] {
            let world = career_of_model(model);
            for seniors in 0..=40 {
                for young in 0..=40 {
                    let ages = std::iter::repeat_n(21.0, seniors).chain(std::iter::repeat_n(20.99, young));
                    let full = if model > 10 { seniors >= 28 || seniors + young >= 36 } else { seniors + young >= 28 };
                    assert_eq!(world.crowded(ages), full, "model {model}: {seniors} and {young}");
                }
            }
            assert_eq!(world.filled([4, 10, 10, 6]), if model > 10 { [3, 8, 8, 5] } else { [4, 10, 10, 6] });
        }
    }

    /// Twenty windows of men on offer from abroad. Up to model 10 the mean level about the
    /// club's own is the same at every age; from model 11 it follows what is usual at an age.
    #[test]
    fn men_abroad_are_as_good_as_their_age() {
        use {super::super::abroad::PRIME, crate::development::usual_level};
        for model in [10, market::MODEL] {
            let world = career_of_model(model);
            let history = world.history();
            let mut by_age: BTreeMap<u32, Vec<f64>> = BTreeMap::new();
            for year in 2027..2037 {
                for month in [1, 7] {
                    for (_, lot) in world.foreign_lots(london(year, month, 20), &history) {
                        by_age.entry(lot.age as u32).or_default().push(lot.level - lot.home);
                    }
                }
            }
            for (age, of) in by_age.range(18..36).filter(|(_, of)| of.len() > 50) {
                let n = of.len() as f64;
                let mean = of.iter().sum::<f64>() / n;
                let sd = (of.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt();
                let want = if model > 10 {
                    market::FOREIGN_LEVEL_11.0 + world.level_abroad() + usual_level(f64::from(*age) + 0.5) - usual_level(PRIME)
                } else {
                    market::FOREIGN_LEVEL.0
                };
                // Four standard errors, and what whole levels up to 20 take off.
                assert!((mean - want).abs() < 4.0 * sd / n.sqrt() + 0.1, "model {model}, {age}: {mean:.2} against {want:.2} from {n}");
            }
        }
    }

    /// How old the men on offer from abroad are: anything from 20 to 31 alike up to model 13,
    /// and then as the country's tenths say, a tenth of them between each two ages. `n` men
    /// put `n / 10` there, give or take a binomial's spread, and their mean is the tenths'.
    #[test]
    fn men_abroad_are_as_old_as_the_countrys_own_arrivals() {
        for pack in [crate::ENGLAND, crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::ITALY, crate::TURKEY] {
            let club = crate::league_clubs(pack).unwrap()[0].id;
            for model in [13, market::MODEL] {
                let world = career_on(pack, 1, club, model);
                let history = world.history();
                let mut ages = [Vec::new(), Vec::new()];
                for (year, month) in (2027..2033).flat_map(|year| [(year, 1), (year, 7)]) {
                    for (_, lot) in world.foreign_lots(london(year, month, 20), &history) {
                        ages[usize::from(lot.free.is_some())].push(lot.age);
                    }
                }
                for (free, ages) in ages.iter().enumerate() {
                    let n = ages.len() as f64;
                    let tenths = if model > 13 { world.country().ages_abroad[free] } else { std::array::from_fn(|k| 20.0 + 1.1 * k as f64) };
                    assert!(tenths.windows(2).all(|w| w[0] < w[1]) && tenths[0] >= 18.0, "{pack}");
                    for w in tenths.windows(2) {
                        let share = ages.iter().filter(|&&age| (w[0]..w[1]).contains(&age)).count() as f64 / n;
                        assert!((share - 0.1).abs() < 4.5 * (0.09 / n).sqrt(), "{pack} {model}: {share:.3} of {n} from {} to {}", w[0], w[1]);
                    }
                    let want = tenths.windows(2).map(|w| (w[0] + w[1]) / 20.0).sum::<f64>();
                    let mean = ages.iter().sum::<f64>() / n;
                    let sd = (ages.iter().map(|age| (age - mean).powi(2)).sum::<f64>() / n).sqrt();
                    assert!((mean - want).abs() < 4.5 * sd / n.sqrt(), "{pack} {model}: {mean:.2} against {want:.2} from {n}");
                }
            }
        }
    }

    /// A club with three keepers buys no fourth before model 11, and then only one better than
    /// all it has, up to five.
    #[test]
    fn a_fourth_keeper_is_a_better_one() {
        for model in [10, market::MODEL] {
            let world = career_of_model(model);
            let at = world.next_market_day(world.now());
            let history = world.history();
            let (clubs, lots) = world.market_day(at, &history).unwrap();
            let (standings, state) = (world.standings(at).unwrap(), world.matchday().unwrap());
            let (mut bids, mut kept) = (0, 0);
            for (&person, lot) in &lots {
                let player = lot.player.as_deref().unwrap_or_else(|| &state.players[&person]);
                let (man, score) = (world.man(player, at), world.wage_score(player, at));
                for (&buyer, club) in clubs.iter().filter(|(t, club)| man.keeper && **t != lot.seller && club.keepers >= 3) {
                    let best = state.players.values().filter(|p| p.team == buyer && p.position == Position::Goalkeeper)
                        .map(|p| world.man(p, at).level).fold(0.0, f64::max);
                    match world.weigh_up(at, person, lot, (&man, score, lot.level), buyer, club, &standings) {
                        Err(Pass::Keepers) => assert!(model == 10 || lot.level <= best || club.keepers >= 5),
                        other => {
                            assert!(model > 10 && lot.level > best && club.keepers < 5, "{buyer:?} has {} up to {best}", club.keepers);
                            kept += 1;
                            bids += usize::from(other.is_ok());
                        }
                    }
                }
            }
            assert_eq!((bids > 0, kept > bids), (model > 10, model > 10), "model {model}: {bids} of {kept}");
        }
    }

    /// Where the top division's deals die (`PACK`, `SEED`, `SQUADS`, `EA`): at two Mondays of
    /// the second summer, which clubs may buy, and what becomes of every pair of a club and
    /// a player it has noticed.
    #[test]
    #[ignore = "diagnostic: run in release"]
    fn diag_dead_deals() {
        let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
        let clubs = crate::league_clubs(&pack).unwrap();
        let top: BTreeSet<TeamId> = clubs.iter().map(|c| c.id).take(20).collect();
        let mut world = career_in(&pack, 1, clubs[0].id);
        world.set_market_assistant(true).unwrap();
        world.enable_scouting().unwrap();
        for day in [london(2026, 8, 24), london(2027, 7, 5), london(2027, 8, 2)] {
            play_until(&mut world, day, Until::Instant(day));
            let at = world.now();
            let history = world.history();
            let (clubs, lots) = world.market_day(at, &history).unwrap();
            let clubs: BTreeMap<_, _> = clubs.into_iter().filter(|(t, _)| top.contains(t)).collect();
            let state = world.matchday().unwrap();
            let count = |team: TeamId| state.players.values().filter(|p| p.team == team).count();
            let heads: Vec<usize> = clubs.keys().map(|&t| count(t)).collect();
            let standings = world.standings(at).unwrap();
            let lens = world.lens(at);
            let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
            let mut names: BTreeMap<TeamId, usize> = BTreeMap::new();
            let (mut ratio, mut gains) = (vec![], vec![]);
            for (&person, lot) in &lots {
                let player = lot.player.as_deref().unwrap_or_else(|| &state.players[&person]);
                let (man, score) = (world.man(player, at), world.wage_score(player, at));
                for (&buyer, club) in clubs.iter().filter(|(t, _)| **t != lot.seller) {
                    let pair = (window(at) << 32) | buyer.0;
                    if world.rng.stream(SUB_MARKET, person.0, pair, market::NOTICE).unit(0) >= NOTICED { continue; }
                    let level = world.seen(at, lens.as_ref(), lot, player, buyer);
                    let gain = club.side.with(&man, level).0;
                    let why = match world.weigh_up(at, person, lot, (&man, score, level), buyer, club, &standings) {
                        Ok(_) => { *names.entry(buyer).or_default() += 1; "bid" }
                        Err(_) if gain <= 0.0 => "adds nothing",
                        Err(Pass::Keepers) => "keepers",
                        Err(Pass::Papers) => "papers",
                        Err(Pass::Wages) => "wages",
                        Err(Pass::Value(v)) => { ratio.push(v / lot.floor); gains.push(gain); if v <= 0.0 { "worth nothing" } else { "under his price" } }
                    };
                    *counts.entry(why).or_default() += 1;
                }
            }
            let full = clubs.values().filter(|c| c.crowded).count();
            let able: usize = names.iter().filter(|(t, _)| !clubs[t].crowded).map(|(_, n)| n).sum();
            println!("{at}: heads {:.1} (most {}), full {full}, banned or barred {}, lots {} of {}, bids at clubs with room {able}; {counts:?}",
                heads.iter().sum::<usize>() as f64 / heads.len() as f64, heads.iter().max().unwrap(),
                clubs.values().filter(|c| c.barred || c.banned.is_some()).count(),
                lots.values().filter(|l| top.contains(&l.seller)).count(), lots.len());
        }
        let deals = world.transfers().unwrap();
        println!("deals {}", deals.len());
        let mut refused: BTreeMap<String, usize> = BTreeMap::new();
        for r in world.books().unwrap().rulings().iter().filter(|r| top.contains(&TeamId(u64::from(r.club)))) {
            *refused.entry(format!("{:?} {:?} {}", r.deal, r.answer, format!("{:?}", r.because).split([' ', '(']).next().unwrap())).or_default() += 1;
        }
        println!("{refused:#?}");
    }

    /// Who has the best men, and why the richest clubs don't (`PACK`, `SEED`, `YEARS`): on the
    /// first Monday of an August every three years, where the sixty best play, and what a
    /// club of the top division's richest third says to each of those it hasn't got.
    #[test]
    #[ignore = "diagnostic: run in release"]
    fn diag_where_the_best_play() {
        let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
        let years: i32 = std::env::var("YEARS").ok().and_then(|y| y.parse().ok()).unwrap_or(13);
        let mut world = super::super::health::tests::strongest(&pack, 1);
        world.set_market_assistant(true).unwrap();
        world.enable_scouting().unwrap();
        world.enable_staff().unwrap();
        world.enable_youth().unwrap();
        world.enable_facilities().unwrap();
        world.enable_cups().unwrap();
        world.enable_europe().unwrap();
        world.enable_board(2).unwrap();
        for year in (2027..=2027 + years).step_by(3) {
            let first = (1..8).map(|d| london(year, 8, d)).find(|at| at.to_london().date().weekday() == chrono::Weekday::Mon).unwrap();
            play_until(&mut world, first, Until::Instant(first));
            let at = world.now();
            let history = world.history();
            let (clubs, lots) = world.market_day(at, &history).unwrap();
            let state = world.matchday().unwrap();
            let standings = world.standings(at).unwrap();
            let lens = world.lens(at);
            let books = world.books().unwrap();
            let mut tier: BTreeMap<u8, Vec<(u64, TeamId)>> = BTreeMap::new();
            for (team, d) in world.cup_tiers(super::super::season_of(at).into()) {
                let day = at.to_london().date();
                let income = books.schedule_at(team.0 as u32, day).map_or(0, |s| world.yearly_income(team.0 as u32, s, day));
                tier.entry(d).or_default().push((income as u64, team));
            }
            for clubs in tier.values_mut() { clubs.sort_by(|a, b| b.cmp(a)); }
            let top = &tier[&1];
            let third = top.len().div_ceil(3);
            let place = |team: TeamId| top.iter().position(|(_, t)| *t == team).map_or("below", |k| ["rich", "middle", "poor"][k / third]);
            let rich: Vec<TeamId> = top[..third].iter().map(|(_, t)| *t).collect();
            let mut best: Vec<&crate::Player> = state.players.values().filter(|p| p.team != TeamId::NONE).collect();
            best.sort_by(|a, b| b.ability.cmp(&a.ability).then(a.id.cmp(&b.id)));
            best.truncate(60);
            let mut at_clubs: BTreeMap<&str, (usize, f64, f64)> = BTreeMap::new();
            let mut why: BTreeMap<&str, usize> = BTreeMap::new();
            let (mut short, mut gains) = (vec![], vec![]);
            let mut starts = [0, 0];
            for p in &best {
                let e = at_clubs.entry(place(p.team)).or_default();
                *e = (e.0 + 1, e.1 + f64::from(p.ability), e.2 + world.age_at(p, at));
                if rich.contains(&p.team) { continue; }
                let Some(lot) = lots.get(&p.id) else { *why.entry("not for sale").or_default() += rich.len(); continue };
                starts[usize::from(lot.here != Standing::Starts)] += 1;
                let (man, score) = (world.man(p, at), world.wage_score(p, at));
                for &buyer in &rich {
                    let club = &clubs[&buyer];
                    let level = world.seen(at, lens.as_ref(), lot, p, buyer);
                    let gain = club.side.with(&man, level).0;
                    let pass = match world.weigh_up(at, p.id, lot, (&man, score, level), buyer, club, &standings) {
                        Ok(_) if club.crowded => "bid, but full",
                        Ok(_) => "bid",
                        Err(_) if gain <= 0.2 => "adds little",
                        Err(Pass::Keepers) => "keepers",
                        Err(Pass::Papers) => "papers",
                        Err(Pass::Wages) => "wages",
                        Err(Pass::Value(v)) => { short.push(v / lot.floor); gains.push(gain); "under his price" }
                    };
                    *why.entry(pass).or_default() += 1;
                }
            }
            let mid = |mut v: Vec<f64>| { v.sort_by(f64::total_cmp); if v.is_empty() { 0.0 } else { v[v.len() / 2] } };
            let mean: Vec<String> = at_clubs.iter().map(|(k, (n, l, a))| format!("{k} {n} (level {:.1}, aged {:.1})", l / *n as f64, a / *n as f64)).collect();
            println!("BEST {year} {}; elsewhere {starts:?} start or not; {why:?}; ceiling over floor {:.2}, gain {:.2}; full {}", mean.join(", "),
                mid(short), mid(gains), rich.iter().filter(|t| clubs[t].crowded).count());
        }
    }

    /// The last round of deadline day is at noon. A side whose sheet is in for a match that
    /// kicks off soon after keeps everyone on it, and no one else is held back.
    #[test]
    fn a_player_on_todays_sheet_is_not_sold_before_kick_off() {
        let mut world = career(1);
        let ten = crate::calendar::instant(chrono::NaiveDate::from_ymd_opt(2027, 1, 31).unwrap().and_hms_opt(10, 0, 0).unwrap());
        play_until(&mut world, ten, Until::Instant(ten));
        let noon = SimInstant::from_seconds(ten.seconds() + 2 * 3_600);
        let us = world.matchday().unwrap().managed;
        let lots = |world: &World| -> BTreeSet<PersonId> {
            let history = world.history();
            world.market_day(noon, &history).unwrap().1.into_iter().filter(|(_, lot)| lot.seller == us).map(|(p, _)| p).collect()
        };
        let (free, view) = (lots(&world), world.matchday_view().unwrap().unwrap());
        let (id, sheet) = (view.next_fixture.unwrap().id, view.lineup.unwrap());
        let named: BTreeSet<PersonId> = sheet.starters.iter().chain(&sheet.bench).copied().collect();
        assert!(free.intersection(&named).count() > 0 && free.difference(&named).count() > 0);
        world.matchday.as_mut().unwrap().lineups.insert(id, crate::SubmittedLineup { at: ten, lineup: sheet });
        // Kick-off is an hour and three quarters or so before the event, the result.
        let event = world.calendar.iter().position(|e| e.id == id).unwrap();
        let after = world.calendar[event].at.seconds() - super::super::kickoff(world.calendar[event].at).seconds();
        for (minutes, held) in [(-1, false), (0, true), (30, true), (74, true), (75, false), (200, false)] {
            world.calendar[event].at = SimInstant::from_seconds(noon.seconds() + minutes * 60 + after);
            let want = if held { free.difference(&named).copied().collect() } else { free.clone() };
            assert_eq!(lots(&world), want, "a kick-off {minutes} minutes after noon");
        }
    }

    /// Every penny of a fee is somebody's: the club that sold him, those that trained him or
    /// him, on the books of each that has any here, under FIFA's limits.
    fn check_shares(world: &World, deal: &Deal) {
        let books = world.books().unwrap();
        let (seller, abroad) = (deal.seller, ABROAD.0 as u32);
        let of = |suffix: &str| -> i64 {
            let key = |n| format!("deal/{}/instalment/{n}{suffix}", deal.key);
            let parts = (1..=deal.instalments.len()).filter_map(|n| books.obligation_by_key(&key(n)));
            parts.map(|ob| ob.amount.pence()).sum()
        };
        let (fee, (training, own)) = (deal.fee().unwrap().pence(), deal.shared());
        assert!(20 * training.pence() <= fee && 20 * own.pence() <= fee);
        if seller != abroad {
            assert_eq!(of("/receivable") + training.pence(), fee);
            assert_eq!(of("/player"), own.pence());
        }
        if deal.buyer != abroad {
            assert_eq!(of("/payable") + if seller == abroad { 0 } else { of("/training/60000/payable") }, fee);
            assert_eq!(own.pence(), 0);
        }
        for part in deal.training.iter().filter(|t| t.club != abroad) {
            assert!(deal.buyer == abroad && part.club != seller);
            assert_eq!(of(&format!("/training/{}/receivable", part.club)), deal.trained(part).pence());
        }
        assert!(own.pence() == 0 || deal.registered >= crate::market::fifa::FROM);
        assert!(world.follows_fifa() || deal.training.is_empty() && deal.player_share == 0);
    }

    /// Everything the market promises about a career's deals so far: each is on both
    /// clubs' books and in the register, inside a window, one in and one out a day at every
    /// club but the manager's, and nobody moves twice in 180 days.
    pub(in crate::world) fn check_deals(world: &World) -> usize {
        let (state, books) = (world.matchday().unwrap(), world.books().unwrap());
        let mut last: BTreeMap<PersonId, SimInstant> = BTreeMap::new();
        let (mut ins, mut outs) = (BTreeSet::new(), BTreeSet::new());
        let mut count = 0;
        let arrivals = state.players.values()
            .filter_map(|p| Some(crate::matchday::Move { person: p.id, at: p.joined?.at, from: ABROAD, to: p.origin() }))
            .filter(|m| books.deal(&format!("transfer/{}/{}", m.person.0, m.at.to_london().date())).is_some());
        let mut moves: Vec<_> = state.moves.iter().copied().chain(arrivals).collect();
        moves.sort_by_key(|m| m.at);
        let ours = state.managed;
        for m in moves {
            // Loans are checked apart (`loans::tests`).
            let day = m.at.to_london().date();
            if books.loans_of(m.person.0).iter().any(|l| l.loan.from == day && m.to.0 as u32 == l.loan.borrower || l.ended == Some(day) && m.from.0 as u32 == l.loan.borrower) {
                continue;
            }
            // A move to no club is a contract run out, a player who stops, or a sale abroad
            // with it running.
            let runs = state.contracts.iter().filter(|c| c.person == m.person && c.signed < m.at)
                .max_by_key(|c| c.signed).is_some_and(|c| c.expires > m.at);
            if m.from == TeamId::NONE || m.to == TeamId::NONE && (!runs || world.retired(m.person, m.at)) {
                continue;
            }
            let day = m.at.to_london().date();
            let deal = books.deal(&format!("transfer/{}/{day}", m.person.0)).expect("no move without a deal");
            let id = |team: TeamId| if team == TeamId::NONE { ABROAD.0 as u32 } else { team.0 as u32 };
            assert_eq!((deal.buyer, deal.seller), (id(m.to), id(m.from)));
            check_shares(world, deal);
            assert!(contract::window_open(m.at));
            // Those who signed ahead all move on 1 July.
            let ahead = books.agreements().any(|a| (a.person, a.starts) == (m.person.0, day));
            assert!(!ahead || deal.is_free());
            assert!(ahead || [m.to, m.from].contains(&ours) || m.to == TeamId::NONE || ins.insert((m.to, m.at)));
            assert!(ahead || [m.to, m.from].contains(&ours) || m.from == ABROAD || outs.insert((m.from, m.at)));
            assert!(last.insert(m.person, m.at).is_none_or(|then| m.at.seconds() - then.seconds() >= SETTLED));
            count += 1;
            if m.to == TeamId::NONE {
                assert!(world.contract_at(m.person, m.at).is_none() && books.held_asset(m.person.0).is_none());
                assert_eq!(state.players[&m.person].team, TeamId::NONE, "he came back");
                continue;
            }
            let contract = state.contracts.iter().find(|c| c.person == m.person && c.signed == m.at).unwrap();
            assert_eq!(contract.team, m.to);
            let asset = books.asset(&deal.key).unwrap();
            assert_eq!(asset.club, deal.buyer);
        }
        // The register agrees with the squads: whoever holds a registration has the player.
        for asset in books.assets() {
            let player = &state.players[&PersonId(asset.person)];
            match asset.exit {
                None => {
                    let club = books.lent_on(asset.person, world.today()).map_or(player.team.0 as u32, |loan| loan.parent);
                    assert_eq!(club, asset.club, "{} is held by a club he left", player.name)
                }
                Some(Exit::Released(_) | Exit::Sold(_)) => {}
            }
        }
        for (club, _) in books.ledger().clubs() {
            assert!(books.reconcile(club).is_empty(), "club {club}");
        }
        assert_eq!(world.transfers().unwrap().len(), count);
        count
    }

    #[test]
    fn a_place_goes_to_the_best_man_and_a_signing_adds_what_he_improves() {
        let world = career(3);
        let state = world.matchday().unwrap();
        let at = world.now();
        let squad: Vec<Man> = state.players.values().filter(|p| p.team == TeamId(101)).map(|p| world.man(p, at)).collect();
        let men: Vec<&Man> = squad.iter().collect();
        let slots = crate::v2::tactics::Formation::F433.positions();
        let side = Side::new(slots, &men, 5.0);
        assert_eq!(side.standing.values().filter(|s| **s == Standing::Starts).count(), 11);
        assert!((0..11).all(|k| side.first[k] >= 5.0 && side.second[k] >= 5.0));
        // The quick reading of a signing is never above the full one.
        for player in state.players.values().filter(|p| p.team == TeamId(103)) {
            let man = world.man(player, at);
            for level in [6.0, 14.0, 20.0] {
                let (gain, standing) = side.with(&man, level);
                let signed = Man { level, id: man.id, familiar: man.familiar, keeper: man.keeper };
                let all: Vec<&Man> = men.iter().copied().chain([&signed]).collect();
                let full = Side::new(slots, &all, 5.0);
                // The full reading picks the best eleven first and its cover after, so it
                // can trade a little cover for a better side.
                assert!(gain <= full.worth - side.worth + 1.0, "{gain} against {}", full.worth - side.worth);
                assert!(gain > 0.0 || standing == Standing::Spare);
                if level == 20.0 {
                    assert_eq!(standing, Standing::Starts);
                }
            }
        }
    }

    /// What the history kept through every transfer and rollover says of each player is what
    /// one built afresh says.
    fn check_history(world: &World) {
        assert!(world.history.lock().unwrap().is_some(), "an advance leaves its history for the next");
        check_shortcuts(world);
        let (kept, fresh) = (world.history(), world.history_before(None));
        let at = world.now();
        assert_eq!(*world.standings(at).unwrap(), world.fresh_standings(at).unwrap());
        for player in world.matchday().unwrap().players.values() {
            let says = |history: &crate::condition::History| {
                let spells = history.spells(player.id, at, &world.rng);
                (spells, history.readiness(player.id, player.team, at, &world.rng), history.medical_risk(player.id, at, &world.rng))
            };
            assert_eq!(format!("{:?}", says(&kept)), format!("{:?}", says(&fresh)), "{}", player.name);
        }
    }

    /// What is gathered once for a day's business says what looking it up each time would:
    /// every man's registration, when each deal was signed, who is banned at a club, whose
    /// player each was when a past season opened, and which jobs are still open.
    fn check_shortcuts(world: &World) {
        let (state, at, history) = (world.matchday().unwrap(), world.now(), world.history());
        let first = world.first_signed();
        for c in &state.contracts {
            assert_eq!(world.release_for(c.person, first[&(c.person, c.team, c.expires)], c.expires), world.release_clause(c));
        }
        let books = world.books().unwrap();
        let held = books.held_assets();
        for player in state.players.values() {
            assert_eq!(held.get(&player.id.0).map(|a| &a.key), books.held_asset(player.id.0).map(|a| &a.key), "{}", player.name);
        }
        for &team in state.clubs.keys() {
            let banned = history.suspended(team, at);
            for player in state.players.values() {
                assert_eq!(banned.contains_key(&player.id), history.is_suspended(player.id, team, at), "{} at {}", player.name, team.0);
            }
        }
        let opened = london(super::super::season_of(at).into(), 7, 2);
        let (then, squads) = (state.squads_at(opened), state.teams_at(opened));
        for player in then.players.values() {
            assert_eq!((player.team, player.team), (squads[&player.id], state.team_at(player.id, opened)), "{}", player.name);
            let moved = state.moves.iter().any(|m| m.person == player.id && m.at <= opened);
            assert!(!moved || player.origin() == state.players[&player.id].origin());
        }
        world.check_vacancies(at);
    }

    /// The same in a career with everything that bans, sells and appoints, where the days'
    /// business reads them all: through the turn of a season and a January in Spain, whose
    /// clubs sign in the spring for July and are tested by their league.
    #[test]
    #[ignore = "a season and a half with everything on: run in release"]
    fn a_full_career_keeps_its_shortcuts() {
        let mut world = career_in(crate::SPAIN, 1, crate::league_clubs(crate::SPAIN).unwrap()[0].id);
        world.set_market_assistant(true).unwrap();
        world.enable_scouting().unwrap();
        world.enable_cups().unwrap();
        world.enable_europe().unwrap();
        for month in [london(2027, 2, 3), london(2027, 5, 10), london(2027, 9, 5), london(2028, 2, 3)] {
            play_until(&mut world, month, Until::NextStop);
            check_history(&world);
        }
    }

    /// What a point is worth on the first day, in every country: a fixed share of a year's
    /// income under model 12, and under model 13 that, with 3% more for each hundredth of the
    /// income its board has left, to a half. So a club over its budget pays what it did, no
    /// club pays less, and none pays more than 2.5 times as much.
    #[test]
    fn money_left_over_makes_a_club_keener_from_model_thirteen() {
        for pack in [ENGLAND, crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::ITALY, crate::TURKEY] {
            let team = crate::league_clubs(pack).unwrap()[0].id;
            let (old, new) = (career_on(pack, 1, team, 12), career_on(pack, 1, team, 13));
            let index = super::super::finance::CashIndex::new(&new);
            let (at, mut kinds) = (new.now(), [0, 0]);
            for team in new.cup_tiers(2026).into_keys() {
                let budget = new.board_budget(team.0 as u32, at, &index);
                let left = budget.headroom as f64 / budget.revenue as f64;
                let more = new.per_point(team, at, Some(&index)) / old.per_point(team, at, Some(&index));
                assert!((more - (1.0 + 3.0 * left.max(0.0).min(0.5))).abs() < 1e-12, "{pack} {}: {left} left, {more}", team.0);
                assert!((1.0..=2.5).contains(&more));
                kinds[usize::from(left > 0.0)] += 1;
            }
            assert!(kinds[1] > 0, "{pack}: {kinds:?}");
        }
    }

    /// How many signings a club can expect to work on, by hand. January 2027 has Mondays on
    /// the 4th, 11th, 18th and 25th and a deadline on the 31st; July and August have nine, the
    /// last on the 30th, and a deadline on the 31st. From model 9 that is 3 x 0.15 + 0.30 +
    /// 3 x 0.15 = 1.2 against 8 x 0.65 + 0.60 + 3 x 0.30 = 6.7: January has 0.152 of them,
    /// and had 0.288 before (2.35 against 5.85, less the sums of `ROUND`).
    #[test]
    fn january_is_quiet_from_model_nine() {
        let expected = |model, from: SimInstant, to: SimInstant| {
            let world = career_of_model(model);
            std::iter::successors(Some(world.next_market_day(from)), |&t| Some(world.next_market_day(t)))
                .take_while(|&t| t < to).filter(|&t| contract::window_open(t)).map(|t| world.pace(t)).sum::<f64>()
        };
        let (january, summer) = ((london(2027, 1, 1), london(2027, 2, 1)), (london(2027, 7, 1), london(2027, 9, 1)));
        for (model, winter, warm) in [(9, 1.2, 6.7), (8, 2.35, 5.85)] {
            let of = |(from, to)| expected(model, from, to);
            assert!((of(january) - winter).abs() < 1e-9 && (of(summer) - warm).abs() < 1e-9, "{model}: {} {}", of(january), of(summer));
        }
    }

    /// A January's business is the same however far each advance reaches, and nobody buys on
    /// money he does not have.
    #[test]
    fn a_january_trades_the_same_stepped_and_skipped() {
        a_january(|| career(1));
    }

    fn a_january(career: impl Fn() -> World) -> World {
        let end = london(2027, 2, 3);
        let mut world = career();
        play_until(&mut world, end, Until::NextStop);
        let mut skipped = career();
        play_until(&mut skipped, end, Until::Instant(end));
        let count = check_deals(&world);
        assert!(count > 20, "only {count} deals");
        check_history(&world);
        check_history(&skipped);
        let abroad = world.transfers().unwrap().iter().filter(|t| t.abroad).count();
        assert!(abroad > 5 && abroad < count, "{abroad} of {count} with clubs abroad");
        let moves = |world: &World| world.matchday().unwrap().moves.iter().filter(|m| m.at < end).copied().collect::<Vec<_>>();
        assert_eq!(moves(&world), moves(&skipped));
        let fees = |world: &World| world.transfers().unwrap().iter().map(|r| (r.person, r.fee, r.weekly, r.training, r.share)).collect::<Vec<_>>();
        assert_eq!(fees(&world), fees(&skipped));
        let books = world.books().unwrap();
        for (club, _) in books.ledger().clubs() {
            let mut cash = 0i128;
            for journal in books.ledger().journals_of(club) {
                cash += journal.request.lines.iter().filter(|l| l.account == 1000).map(|l| i128::from(l.amount.pence())).sum::<i128>();
                assert!(cash >= 0, "club {club} has {cash} after {}", journal.request.key);
            }
        }
        // His first club plays on without him: the squads of every past match stand.
        world.check().unwrap();
        world
    }

    /// Germany's January under its own rules: no contract ends before June, so a club has
    /// at least as many Germans and homegrown players as the league asks, or as it opened
    /// with; nobody needs a permit; and no 3. Liga side fields a fourth from outside.
    #[test]
    fn a_german_january_keeps_every_clubs_own_players() {
        let bayern = crate::league_clubs(crate::GERMANY).unwrap()[0].id;
        let world = a_january(|| career_in(crate::GERMANY, 1, bayern));
        let state = world.matchday().unwrap();
        let country = world.country();
        let mut most = 0;
        for club in state.clubs.values() {
            let view = world.registration(Some(&club.code)).unwrap();
            assert!(view.natives >= view.keeps.0 && view.trained >= view.keeps.1, "{view:?}");
            assert!(view.keeps.0 <= 12 && view.keeps.1 <= 8 && view.taken == 0 && !view.permits);
            most = most.max(view.keeps.0);
        }
        assert_eq!(most, 12);
        let mut full = 0;
        for event in world.calendar.iter().filter(|e| crate::league::tier_of(e.id) == 3 && e.at > london(2026, 9, 2)) {
            let Some(played) = state.played.get(&event.id) else { continue };
            let mut outside: BTreeMap<TeamId, usize> = BTreeMap::new();
            for a in &played.appearances {
                *outside.entry(a.team).or_default() += usize::from(country.is_outsider(world.nation(&state.players[&a.person])));
            }
            assert!(outside.values().all(|&n| n <= 3), "{outside:?}");
            full += outside.values().filter(|&&n| n == 3).count();
        }
        assert!(full > 0, "the limit never binds");
        assert!(super::super::loans::tests::check_loans(&world) > 5);
    }

    /// The most players from outside the Union a side fielded in a division after its first
    /// list.
    fn most_outsiders(world: &World, division: u8) -> usize {
        let state = world.matchday().unwrap();
        let mut most = 0;
        for event in world.calendar.iter().filter(|e| crate::league::tier_of(e.id) == division && e.at > london(2026, 9, 2)) {
            let Some(played) = state.played.get(&event.id) else { continue };
            let mut outside: BTreeMap<TeamId, usize> = BTreeMap::new();
            for a in &played.appearances {
                *outside.entry(a.team).or_default() += usize::from(world.outsider(&state.players[&a.person], event.at));
            }
            most = most.max(outside.into_values().max().unwrap_or(0));
        }
        most
    }

    /// France's January under its own rules: no list but the places for players without an
    /// agreement, four in Ligue 1 and two in Ligue 2, nobody short of a permit, the
    /// charter's loans, and no agent paid more than a tenth of what he agreed.
    #[test]
    fn a_french_january_keeps_to_the_charter() {
        let first = crate::league_clubs(crate::FRANCE).unwrap()[0].id;
        let world = a_january(|| career_in(crate::FRANCE, 1, first));
        let state = world.matchday().unwrap();
        for (division, places) in [(1, 4), (2, 2)] {
            let most = most_outsiders(&world, division);
            assert!(most <= places, "{most} in Ligue {division}");
        }
        for club in state.clubs.values() {
            let view = world.registration(Some(&club.code)).unwrap();
            assert!(view.keeps == (0, 0) && view.taken == 0 && !view.permits, "{view:?}");
        }
        let (from, until) = (london(2027, 1, 11), london(2029, 6, 30));
        let mut capped = 0;
        for &person in state.players.keys().take(400) {
            let pay = 1_000.0 * (until.seconds() - from.seconds()) as f64 / (7.0 * 86_400.0);
            let fee = world.agent_fee(from, person, 1_000, until, crate::finance::money::Pence::ZERO).pence() as f64 / 100.0;
            assert!(fee <= 0.1 * pay, "{fee} on {pay}");
            capped += usize::from(fee >= 0.1 * pay - 1.0);
        }
        assert!(capped > 0, "the tenth never binds");
        assert!(state.contracts.iter().all(|c| world.release_clause(c).is_none()), "the charter bans release clauses");
        assert!(super::super::loans::tests::check_loans(&world) > 5);
    }

    /// Spain's January under its own rules: 25 first-team licences, three players from
    /// outside in Primera and two in Segunda, and the federation's loans.
    #[test]
    fn a_spanish_january_keeps_to_the_licences() {
        let first = crate::league_clubs(crate::SPAIN).unwrap()[0].id;
        let world = a_january(|| career_in(crate::SPAIN, 1, first));
        let state = world.matchday().unwrap();
        for (division, places) in [(1, 3), (2, 2)] {
            let most = most_outsiders(&world, division);
            assert!(most <= places, "{most} in division {division}");
        }
        let now = world.now();
        for (&team, club) in &state.clubs {
            let view = world.registration(Some(&club.code)).unwrap();
            assert!(view.keeps == (0, 0) && view.taken == 0 && !view.permits, "{view:?}");
            let out = world.unlisted(state, team, now);
            let licences = world.country().list(1);
            let seniors = state.players.values().filter(|p| p.team == team && world.senior(p, now, &licences) && !out.contains(&p.id)).count();
            assert!(seniors <= 25, "{} lists {seniors}", club.code);
        }
        // Two years on, nobody new is an outsider and no Latin American still is.
        let later = SimInstant::from_seconds(now.seconds() + 2 * 366 * 86_400);
        let mut citizens = 0;
        for player in state.players.values().filter(|p| p.joined.is_none_or(|j| j.at <= now)) {
            let (then, after) = (world.outsider(player, now), world.outsider(player, later));
            assert!(then || !after, "{}", player.name);
            if ["ARG", "BRA", "COL", "URU"].contains(&world.nation(player)) {
                assert!(!after, "{}", player.name);
                citizens += usize::from(then);
            }
        }
        assert!(citizens > 0, "nobody waits for a passport");
        assert!(state.contracts.iter().any(|c| world.release_clause(c).is_some()));
    }

    /// By January every Italian list is within its league's, no Serie A club has brought more
    /// than its two or three players from outside the Union with one Briton and one Albanian,
    /// and nobody below has brought any.
    #[test]
    fn an_italian_january_keeps_to_the_lists_and_the_seasons_arrivals() {
        let first = crate::league_clubs(crate::ITALY).unwrap()[0].id;
        let world = a_january(|| career_in(crate::ITALY, 1, first));
        let state = world.matchday().unwrap();
        let country = world.country();
        let mut below = 0;
        for club in state.clubs.values() {
            let view = world.registration(Some(&club.code)).unwrap();
            assert!(view.players <= view.limits.players && view.others <= view.limits.others && !view.permits, "{view:?}");
            let (used, most) = view.arrivals.unwrap();
            assert!(used <= most && most <= if view.division == Some(1) { 3 } else { 0 }, "{} {used} of {most}", view.club);
            // Counted again from the players: everyone who came from outside is one of them.
            let foreign = state.players.values().filter(|p| super::super::registration::from_abroad(p.id)).filter(|p| state.team_at(p.id, p.joined.unwrap().at) == club.id);
            let nations: Vec<&str> = foreign.map(|p| world.nation(p)).collect();
            below += if view.division == Some(1) { 0 } else { nations.len() as i32 };
            let nations: Vec<&str> = nations.into_iter().filter(|n| country.is_outsider(n)).collect();
            assert!(nations.len() <= used + 2 && (used > 0 || nations.is_empty() || nations.iter().all(|n| ["ENG", "SCO", "WAL", "ALB"].contains(n))), "{nations:?}");
        }
        // The ban below Serie A keeps players out: had the clubs chosen without it, all of
        // those who came being from the Union would be a chance of less than one in twenty.
        let offered = world.foreign_lots(london(2027, 1, 30), &world.history());
        let outside = offered.iter().filter(|(_, lot)| country.is_outsider(world.nation(lot.player.as_ref().unwrap()))).count();
        let share = outside as f64 / offered.len() as f64;
        assert!((1.0 - share).powi(below) < 0.05, "{below} came with {share:.2} of those on offer from outside");
        // Nobody left off a list has played since it went in.
        for event in world.calendar.iter().filter(|e| crate::league::tier_of(e.id) == 2 && e.at > london(2026, 9, 2)) {
            let Some(played) = state.played.get(&event.id) else { continue };
            let mut listed: BTreeMap<TeamId, usize> = BTreeMap::new();
            for a in &played.appearances {
                let born = world.born_in(&state.players[&a.person]);
                *listed.entry(a.team).or_default() += usize::from(born <= 2002);
            }
            assert!(listed.values().all(|&n| n <= 18), "{listed:?}");
        }
        assert!(super::super::loans::tests::check_loans(&world) > 5);
    }

    /// By January every Turkish list is within its league's: no more than 14 foreigners in the
    /// Süper Lig, 8 in the 1. Lig and none in the 2. Lig, the last with the young ones the
    /// league asks for. Nobody else has played, and no club has sold itself short of Turks.
    #[test]
    fn a_turkish_january_keeps_to_the_foreigners_each_league_allows() {
        let first = crate::league_clubs(crate::TURKEY).unwrap()[0].id;
        let world = a_january(|| career_in(crate::TURKEY, 1, first));
        let state = world.matchday().unwrap();
        for club in state.clubs.values() {
            let view = world.registration(Some(&club.code)).unwrap();
            let limits = view.limits;
            assert!(view.players <= limits.players && view.foreigners <= limits.foreigners && view.natives >= view.keeps.0, "{view:?}");
            assert!(view.foreigners < limits.foreigners.max(1) || view.young >= limits.young, "{view:?}");
            assert!(view.arrivals.is_none() && view.taken == 0);
        }
        let mut most = [0; 3];
        for event in world.calendar.iter().filter(|e| e.at > london(2026, 9, 2)) {
            let Some(played) = state.played.get(&event.id) else { continue };
            let Some(division) = crate::league::division_of(event.id).filter(|&d| d <= 3) else { continue };
            let mut foreign: BTreeMap<TeamId, usize> = BTreeMap::new();
            for a in &played.appearances {
                let player = &state.players[&a.person];
                let needs = world.country().list(division).needs_place(2026, world.born_in(player), false);
                *foreign.entry(a.team).or_default() += usize::from(needs && world.nation(player) != "TUR");
            }
            let limit = [14, 8, 0][usize::from(division) - 1];
            assert!(foreign.values().all(|&n| n <= limit), "{division} {foreign:?}");
            most[usize::from(division) - 1] = foreign.values().copied().fold(most[usize::from(division) - 1], usize::max);
        }
        assert!(most[0] > 0 && most[1] > 0, "{most:?}");
        assert!(super::super::loans::tests::check_loans(&world) > 5);
    }

    /// Three seasons of windows: every club keeps a side, and the register follows every
    /// renewal, sale and expiry.
    #[test]
    #[ignore = "three seasons twice: run in release"]
    fn three_seasons_of_transfers_keep_every_side_and_skip_exactly() {
        three_seasons(400, || career(2));
    }

    #[test]
    #[ignore = "three seasons twice: run in release"]
    fn three_scouted_seasons_of_transfers_keep_every_side_and_skip_exactly() {
        three_seasons(400, || {
            let mut world = career(3);
            world.enable_scouting().unwrap();
            world
        });
    }

    #[test]
    #[ignore = "three seasons twice: run in release"]
    fn three_german_seasons_of_transfers_keep_every_side_and_skip_exactly() {
        let bayern = crate::league_clubs(crate::GERMANY).unwrap()[0].id;
        three_seasons(400, || career_in(crate::GERMANY, 2, bayern));
    }

    #[test]
    #[ignore = "three seasons twice: run in release"]
    fn three_french_seasons_of_transfers_keep_every_side_and_skip_exactly() {
        let first = crate::league_clubs(crate::FRANCE).unwrap()[0].id;
        three_seasons(400, || career_in(crate::FRANCE, 2, first));
    }

    #[test]
    #[ignore = "three seasons twice: run in release"]
    fn three_italian_seasons_of_transfers_keep_every_side_and_skip_exactly() {
        let first = crate::league_clubs(crate::ITALY).unwrap()[0].id;
        three_seasons(400, || career_in(crate::ITALY, 2, first));
    }

    #[test]
    #[ignore = "three seasons twice: run in release"]
    fn three_spanish_seasons_of_transfers_keep_every_side_and_skip_exactly() {
        let first = crate::league_clubs(crate::SPAIN).unwrap()[0].id;
        three_seasons(400, || career_in(crate::SPAIN, 2, first));
    }

    #[test]
    #[ignore = "three seasons twice: run in release"]
    fn three_turkish_seasons_of_transfers_keep_every_side_and_skip_exactly() {
        let first = crate::league_clubs(crate::TURKEY).unwrap()[0].id;
        // Its 97 clubs trade less than the others', and two of the four divisions take no
        // foreigners: the floor is a deal a club a season.
        three_seasons(3 * 97, || career_in(crate::TURKEY, 2, first));
    }

    fn three_seasons(floor: usize, career: impl Fn() -> World) {
        let end = london(2029, 7, 3);
        let mut world = career();
        while world.now() < end {
            let next = SimInstant::from_seconds(world.now().seconds() + 1);
            play_until(&mut world, next, Until::NextStop);
            let state = world.matchday().unwrap();
            for &team in state.clubs.keys() {
                let squad: Vec<_> = state.players.values().filter(|p| p.team == team).collect();
                let keepers = squad.iter().filter(|p| p.position == Position::Goalkeeper).count();
                assert!(keepers >= 2 && squad.len() - keepers >= 14, "{team:?} has {keepers} of {} at {}", squad.len(), world.now());
            }
            let day = chrono::Datelike::ordinal(&world.now().to_london().date());
            if (245..250).contains(&day) {
                check_history(&world);
            }
        }
        check_history(&world);
        let deals = check_deals(&world);
        println!("{deals} deals in three seasons");
        assert!(deals > floor, "{deals}");
        assert!(super::super::loans::tests::check_loans(&world) > 100);
        let books = world.books().unwrap();
        assert!(books.assets().any(|a| matches!(a.exit, Some(Exit::Released(_)))));
        assert!(books.assets().any(|a| matches!(a.exit, Some(Exit::Sold(_)))));
        assert!(books.log().iter().any(|c| matches!(c, Command::Extend { .. })));
        let mut skipped = career();
        play_until(&mut skipped, end, Until::SeasonEnd);
        let june = crate::finance::ledger::Period { year: 2029, month: 6 };
        for (club, _) in books.ledger().clubs() {
            let closes = |world: &World| world.books().unwrap().ledger().closes(club).iter().filter(|c| c.period <= june).cloned().collect::<Vec<_>>();
            assert_eq!(closes(&world), closes(&skipped), "club {club}");
        }
    }
}
