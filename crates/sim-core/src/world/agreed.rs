//! Players who sign for another club before their contracts are up (market model 10,
//! `planning/m5-market-plan.md`, step T10, and `planning/rules/ending-contracts.md`). At
//! the Monday reviews of the spring clubs look over the men whose contracts end that June,
//! and one who likes an offer signs from 1 July. His own club has no say and no fee. The
//! books keep the agreement (`finance::agreed`); on the day he moves with a deal that has
//! no instalments. Clubs abroad may sign them too, from 1 January.

use crate::fmath::Exact as _;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, NaiveDate};
use serde::{Deserialize, Serialize};

use super::abroad::ABROAD;
use super::approve::{Desk, Purchase};
use super::contracts::{is_review, next_review};
use super::market::{Club, Free, Lot, Man, Offered};
use super::{SimInstant, World, WorldError, season_of};
use crate::contract::{self, Contract};
use crate::finance::administration::AGENTS;
use crate::finance::agreed::Agreed;
use crate::finance::command::Command;
use crate::finance::deal::{Deal, DirectCost};
use crate::finance::money::Pence;
use crate::market::agents::Medical;
use crate::market::{self, Bid, Reply, SUB_MARKET, Standing};
use crate::{PersonId, TeamId};

/// Under this age on 30 June a man his club has offered terms costs an English club
/// compensation (Premier League rule V.17), so nobody there signs him ahead.
const COMPENSATED: f64 = 24.0;

/// What a man whose contract is ending may expect of his own club.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hope {
    Unwanted,
    Done,
    Asked,
}

/// A contract signed before the player's last one is up.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgreedRow {
    pub person: PersonId,
    pub name: String,
    pub from: String,
    /// The club he joins, or the country of the one abroad.
    pub to: String,
    pub abroad: bool,
    /// The day he signed, his first day there and his last.
    pub date: String,
    pub starts: String,
    pub until: String,
    /// What he will be on, £ a week: 0 abroad, where nobody here knows.
    pub weekly: u32,
    /// Whether he has still to go.
    pub waits: bool,
}

/// A player whose contract is running out, whom the managed club may sign from 1 July.
#[derive(Clone, Debug, Serialize)]
pub struct EndingRow {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    pub position: crate::Position,
    pub place: String,
    pub age: f64,
    pub estimate: u8,
    pub view: Option<crate::scouting::View>,
    pub starts: bool,
    pub adds: f64,
    pub weekly: u32,
    /// What the managed club's own scale would pay him.
    pub fair: u32,
}

impl World {
    /// Whether players sign elsewhere before their contracts are up in this career.
    pub(super) fn agrees(&self) -> bool {
        self.market_rule().is_some_and(|(_, model)| model >= 10)
    }

    /// The first day of `at`'s year on which clubs here may sign one another's players
    /// ahead, if they may at all and the season is not over.
    fn ahead_from(&self, at: SimInstant) -> Option<NaiveDate> {
        let day = at.to_london().date();
        self.country().signs_ahead(day.year()).filter(|_| self.agrees() && day.month() <= 6)
    }

    /// What `person` has signed for somebody else and not started at `at`.
    pub(super) fn agreement(&self, person: PersonId, at: SimInstant) -> Option<Agreed> {
        self.books()?.agreed(person.0, at.to_london().date()).copied()
    }

    /// What 1 July does to a club's weekly wages, in pence, as its board sees it at `at`:
    /// the men who have signed to come, and those whose contracts end and who are not
    /// staying. That is everyone who has signed elsewhere, has said he will retire or has no
    /// more to hope for here; at the manager's own club, everyone he has not renewed.
    pub(super) fn wages_ahead(&self, club: u32, at: SimInstant, index: &super::finance::CashIndex) -> (i128, i128) {
        let day = at.to_london().date();
        let Some(books) = self.books().filter(|_| self.agrees() && day.month() <= 6) else { return (0, 0) };
        let state = self.matchday.as_ref().expect("a career with contracts");
        let come = books.agreed_at(club, day).0.iter().map(|a| 100 * i128::from(a.weekly)).sum();
        let (turn, noon) = (contract::expiry(at, 1), crate::calendar::instant(day.and_hms_opt(12, 0, 0).expect("noon")));
        let current = index.current_contracts(self, noon);
        let ends: Vec<_> = current.get(&club).into_iter().flatten().filter(|w| w.expires == turn && w.loan.is_none()).collect();
        if ends.is_empty() {
            return (come, 0);
        }
        let team = TeamId(u64::from(club));
        let own = state.managed_at(at) == Some(team) && !state.market.assistant_at(at);
        let farewells = self.farewells(at);
        let mut squad: Vec<&crate::Player> = state.players.values().filter(|p| p.team == team).collect();
        squad.sort_by_key(|p| (std::cmp::Reverse(self.estimate_at(p, at)), p.id));
        let hopes = self.hopes(&squad, at, turn);
        let goes = |w: &&&super::finance::Wage| {
            own || farewells.contains(&w.person) || books.agreed(w.person.0, day).is_some()
                || squad.iter().position(|p| p.id == w.person).is_some_and(|k| hopes[k] != Hope::Asked)
        };
        (come, ends.iter().filter(goes).map(|w| 100 * i128::from(w.weekly)).sum())
    }

    /// What each man of a squad, best first, may expect of his own club when his contract
    /// ends at `turn`: that it has no use for him, that it has asked him for the last time,
    /// or that it will ask again.
    fn hopes(&self, squad: &[&crate::Player], at: SimInstant, turn: SimInstant) -> Vec<Hope> {
        let mut keepers = 0;
        squad.iter().enumerate().map(|(rank, player)| {
            let keeper = (player.position == crate::Position::Goalkeeper).then(|| {
                keepers += 1;
                keepers - 1
            });
            let role = contract::Role::of(rank);
            let last = role.trigger_months() - f64::from(contract::ATTEMPTS - 1) * contract::RETRY_MONTHS;
            if !contract::keeps_on(role, self.age_at(player, at), keeper) {
                Hope::Unwanted
            } else if super::market::months(at, turn) < last {
                Hope::Done
            } else {
                Hope::Asked
            }
        }).collect()
    }

    /// Whether `person` signed for a club abroad before he left at `at`.
    pub(super) fn left_for_abroad(&self, person: PersonId, at: SimInstant) -> bool {
        let day = at.to_london().date();
        self.books().is_some_and(|books| {
            books.agreements().any(|a| (a.person, a.to, a.starts) == (person.0, ABROAD.0 as u32, day))
        })
    }

    /// The men of every club whose contracts end at `turn` and who may still sign with
    /// anybody, with what each would weigh an offer against.
    fn ending(&self, at: SimInstant, turn: SimInstant, history: &crate::condition::History) -> BTreeMap<PersonId, Lot> {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let books = self.books().expect("a market has books");
        let day = at.to_london().date();
        let farewells = self.farewells(at);
        let standings = self.standings(at).expect("contracts model 5");
        let lens = self.lens(at);
        let moves = if self.follows_fifa() { self.moves_by_person() } else { BTreeMap::new() };
        let mut squads: BTreeMap<TeamId, Vec<&crate::Player>> = BTreeMap::new();
        for player in state.players.values().filter(|p| p.team != TeamId::NONE && books.lent_on(p.id.0, day).is_none()) {
            squads.entry(player.team).or_default().push(player);
        }
        let ends = self.contracts_on(at);
        let mut lots = BTreeMap::new();
        for (&team, squad) in &mut squads {
            let up = |p: &crate::Player| ends.get(&p.id).filter(|c| c.team == team && c.expires == turn && c.signed < at).copied();
            if !squad.iter().any(|p| up(p).is_some()) {
                continue;
            }
            squad.sort_by(|a, b| self.estimate_at(b, at).cmp(&self.estimate_at(a, at)).then(a.id.cmp(&b.id)));
            let men: Vec<Man> = squad.iter().map(|p| self.man(p, at)).collect();
            let side = self.side(team, &men, at);
            for (player, hope) in squad.iter().zip(self.hopes(squad, at, turn)) {
                let Some(contract) = up(player) else { continue };
                if farewells.contains(&player.id) || books.agreed(player.id.0, day).is_some() {
                    continue;
                }
                let age = self.age_at(player, at);
                let public = lens.as_ref().map(|lens| self.public_view(lens, history, player));
                let moves = moves.get(&player.id).map_or(&[][..], Vec::as_slice);
                lots.insert(player.id, Lot {
                    seller: team,
                    age,
                    level: f64::from(self.estimate_at(player, at)),
                    contract,
                    ambition: 0.5 + self.rng.stream(SUB_MARKET, player.id.0, 0, market::AMBITION).unit(0),
                    floor: 0.0,
                    floor_abroad: 0.0,
                    kept: self.cuts(at, player, &contract, moves, TeamId::NONE).kept(),
                    usual: 0.0,
                    asks: false,
                    listed: false,
                    here: if hope != Hope::Unwanted { side.standing(player.id) } else { Standing::Spare },
                    home: standings.level(team),
                    loss: 0.0,
                    release: None,
                    papers: self.papers(player, team, at, history),
                    public,
                    player: None,
                    free: Some(Free { starts: Some(turn), done: hope != Hope::Asked }),
                });
            }
        }
        lots
    }

    /// Whether a club here may sign the man in `lot` ahead: in England not one under 24
    /// whom his club still wants, because he would cost compensation.
    fn may_sign_ahead(&self, lot: &Lot, turn: SimInstant, at: SimInstant) -> bool {
        let then = lot.age + (turn.seconds() - at.seconds()) as f64 / (365.25 * 86_400.0);
        !(self.country().nation == "ENG" && then < COMPENSATED && lot.free.is_some_and(|free| !free.done))
    }

    /// `team` as it would be next season: its men now, less those with nothing to stay for
    /// and those who have signed elsewhere, and with those it has signed.
    fn club_ahead(&self, team: TeamId, at: SimInstant, lots: &BTreeMap<PersonId, Lot>, room: super::registration::Room,
        index: &super::finance::CashIndex) -> Club {
        let state = self.matchday.as_ref().expect("a career with contracts");
        let day = at.to_london().date();
        let (come, go) = self.books().expect("a market has books").agreed_at(team.0 as u32, day);
        let gone: BTreeSet<u64> = go.iter().map(|a| a.person).collect();
        let done = |p: &crate::Player| lots.get(&p.id).is_some_and(|lot| lot.free.is_some_and(|free| free.done));
        let men: Vec<Man> = state.players.values()
            .filter(|p| p.team == team && !gone.contains(&p.id.0) && !done(p))
            .chain(come.iter().filter_map(|a| state.players.get(&PersonId(a.person))))
            .map(|p| self.man(p, at)).collect();
        let banned = self.registration_block(team, at, contract::OfferKind::Sign);
        let barred = self.embargo(team.0 as u32, day, index).is_some();
        let crowded = self.crowded(men.iter().map(|m| self.age_at(&state.players[&m.id], at)));
        let idle = self.slack(team, at, index);
        Club {
            per_point: self.per_point(team, at, idle),
            idle,
            keepers: men.iter().filter(|m| m.keeper).count(),
            crowded,
            side: self.side(team, &men, at),
            buys: banned.is_none() && !barred && !crowded,
            banned,
            barred,
            room,
        }
    }

    /// The deal that would bring `person` to `buyer` from `turn`.
    fn ahead_purchase(&self, turn: SimInstant, buyer: TeamId, person: PersonId, weekly: u32, until: SimInstant) -> Purchase {
        Purchase { starts: Some(turn.to_london().date()), ..self.purchase(turn, buyer, person, weekly, until, Pence::ZERO) }
    }

    /// The spring's business in men whose contracts are ending: the manager's offers are
    /// answered first, then on a Monday each club here that is looking, and any abroad,
    /// makes its own, and each man takes the one that suits him best. Returns how many
    /// signed.
    pub(super) fn sign_ahead(&mut self, at: SimInstant, history: &crate::condition::History, desk: &mut Option<Desk>)
        -> Result<usize, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let managed = state.managed_at(at);
        let due: Vec<Bid> = if self.agrees() {
            state.market.bids.iter().filter(|bid| bid.ahead && self.next_market_day(bid.at) == at).copied().collect()
        } else {
            Vec::new()
        };
        let (day, turn) = (at.to_london().date(), contract::expiry(at, 1));
        if !self.agrees() || day.month() > 6 || due.is_empty() && !is_review(at) {
            self.reply(at, due.iter().map(|bid| bid.person), Reply::Closed);
            return Ok(0);
        }
        let Some(desk) = desk.as_mut() else { return Ok(0) };
        let manager = managed.filter(|_| !state.market.assistant_at(at));
        let mut lots = self.ending(at, turn, history);
        let index = super::finance::CashIndex::new(self);
        let mut signed = 0;
        for bid in due {
            let team = managed.filter(|_| self.matchday.as_ref().expect("checked").managed_at(bid.at) == managed);
            let reply = match (team, lots.get(&bid.person)) {
                (Some(team), Some(lot)) if lot.seller != team && self.may_sign_ahead(lot, turn, at) => {
                    self.answer_ahead(at, turn, team, &bid, lot, history, desk, &lots, &index)?
                }
                (Some(_), _) => Reply::NotForSale,
                (None, _) => Reply::Closed,
            };
            if reply == Reply::Done {
                lots.remove(&bid.person);
                signed += 1;
            }
            self.reply(at, [bid.person], reply);
        }
        if !is_review(at) {
            return Ok(signed);
        }
        let mut offers = Vec::new();
        for (&person, lot) in &lots {
            offers.extend(self.foreign_ahead(at, turn, person, lot));
        }
        if let Some(from) = self.ahead_from(at).filter(|&from| day >= from) {
            let mondays = ((turn.to_london().date() - from).num_days() / 7).max(1) as f64;
            let looks = |team: &TeamId| {
                self.rng.stream(SUB_MARKET, team.0, at.seconds() as u64, market::AHEAD).unit(0) < market::LOOKS_AHEAD / mondays
            };
            let state = self.matchday.as_ref().expect("checked");
            let looking: Vec<TeamId> = state.clubs.keys().copied().filter(|team| Some(*team) != manager && looks(team)).collect();
            let rooms = if looking.is_empty() { BTreeMap::new() } else { self.rooms(at, history) };
            let standings = self.standings(at).expect("contracts model 5");
            let lens = self.lens(at);
            let near = self.neighbourhood(at);
            for team in looking {
                let club = self.club_ahead(team, at, &lots, rooms[&team], &index);
                if !club.buys {
                    continue;
                }
                for (&person, lot) in lots.iter().filter(|(_, lot)| lot.seller != team && self.may_sign_ahead(lot, turn, at)) {
                    let pair = (u64::from(season_of(at)) << 32) | team.0;
                    let known = market::KNOWN_AHEAD * Self::heard_of(&near, lot.seller, team, false);
                    if self.rng.stream(SUB_MARKET, person.0, pair, market::AHEAD_NOTICE).unit(0) >= known {
                        continue;
                    }
                    let player = &state.players[&person];
                    let level = self.seen(at, lens.as_ref(), lot, player, team);
                    let man = (&self.man(player, at), self.wage_score(player, at), level);
                    offers.extend(self.weigh_up(at, person, lot, man, team, &club, &standings).ok());
                }
            }
        }
        offers.sort_by(|a, b| b.keen.total_cmp(&a.keen).then(a.person.cmp(&b.person)).then(a.buyer.cmp(&b.buyer)));
        let (mut busy, mut gone) = (BTreeSet::new(), BTreeSet::new());
        for offer in offers {
            if gone.contains(&offer.person) || busy.contains(&offer.buyer) {
                continue;
            }
            let lot = &lots[&offer.person];
            if self.examine(at, offer.person, lot.age, offer.buyer, history) == Medical::Fail {
                continue;
            }
            let purchase = self.ahead_purchase(turn, offer.buyer, offer.person, offer.weekly, offer.until);
            if offer.buyer != ABROAD {
                // The board says no quietly: there will be other men next week.
                let Ok(source) = desk.afford(self, &purchase)? else { continue };
                desk.bought(self, &purchase, source)?;
                busy.insert(offer.buyer);
            }
            self.agree(at, lot.seller, &purchase)?;
            gone.insert(offer.person);
        }
        Ok(signed + gone.len())
    }

    /// What a club abroad offers a man whose contract is ending: some have one that wants
    /// them, which calls on one Monday or another of the six months.
    fn foreign_ahead(&self, at: SimInstant, turn: SimInstant, person: PersonId, lot: &Lot) -> Option<Offered> {
        let season = u64::from(season_of(at));
        let draw = self.rng.stream(SUB_MARKET, person.0, season, market::AHEAD_ABROAD);
        let opened = turn.to_london().date().with_month(1)?;
        let calls = opened + chrono::Days::new((draw.unit(1) * 175.0) as u64);
        let day = at.to_london().date();
        if draw.unit(0) >= market::SUITORS_AHEAD || !(calls..calls + chrono::Days::new(7)).contains(&day) {
            return None;
        }
        let normal = |kind| crate::hidden::normal(self.rng.stream(SUB_MARKET, person.0, season, kind), 0);
        let until = contract::expiry(turn, self.seasons(lot.age, draw.unit(2)));
        let mut least = self.least_wage(at, person, lot, ABROAD, Standing::Starts, 0.0, until);
        let now = f64::from(lot.contract.weekly);
        if lot.free.is_some_and(|free| free.done) {
            least = least.min(now);
        }
        let wage = now * (market::SUITOR_PAY.0 + market::SUITOR_PAY.1 * normal(market::AHEAD_ABROAD)).exact_exp();
        (wage >= least).then(|| Offered {
            person,
            buyer: ABROAD,
            ceiling: 0.0,
            surplus: 0.0,
            weekly: contract::weekly(52.0 * wage),
            keen: (wage / least).exact_ln(),
            until,
        })
    }

    /// Answer the manager's offer to a man whose contract is ending: the player first, then
    /// the doctors and the manager's own board.
    #[allow(clippy::too_many_arguments)]
    fn answer_ahead(&mut self, at: SimInstant, turn: SimInstant, team: TeamId, bid: &Bid, lot: &Lot, history: &crate::condition::History,
        desk: &mut Desk, lots: &BTreeMap<PersonId, Lot>, index: &super::finance::CashIndex) -> Result<Reply, WorldError> {
        if let Some(case) = self.registration_block(team, at, contract::OfferKind::Sign) {
            return Ok(Reply::Blocked { case });
        }
        if let Some(refused) = self.no_permit(at, team, &lot.papers, history) {
            return Ok(refused);
        }
        let club = self.club_ahead(team, at, lots, self.rooms(at, history)[&team], index);
        let standings = self.standings(at).expect("contracts model 5");
        let player = &self.matchday.as_ref().expect("a career").players[&bid.person];
        let man = self.man(player, at);
        let until = contract::expiry(turn, bid.seasons);
        let (_, there) = club.side.with(&man, man.level);
        let step = (standings.level(team) - lot.home) / 3.0;
        let fair = standings.wage(team, self.wage_score(player, at));
        let mut least = self.least_wage(at, bid.person, lot, team, there, step, until);
        if lot.free.is_some_and(|free| free.done) {
            least = least.min(fair);
        }
        if f64::from(bid.weekly) < least {
            let wants = (least * self.agent(bid.person).opening() / 100.0).ceil() as u32 * 100;
            return Ok(if least > 2.0 * fair.max(f64::from(lot.contract.weekly)) { Reply::Unwilling } else { Reply::Wage { wants } });
        }
        if self.examine(at, bid.person, lot.age, team, history) == Medical::Fail {
            return Ok(Reply::Medical { fail: true, wants: 0 });
        }
        let purchase = self.ahead_purchase(turn, team, bid.person, bid.weekly, until);
        match desk.afford(self, &purchase)? {
            Err(because) => Ok(Reply::Board { because }),
            Ok(source) => {
                desk.bought(self, &purchase, source)?;
                self.agree(at, lot.seller, &purchase)?;
                Ok(Reply::Done)
            }
        }
    }

    fn agree(&mut self, at: SimInstant, from: TeamId, purchase: &Purchase) -> Result<(), WorldError> {
        let starts = purchase.starts.expect("it starts when his contract is up");
        self.post(Command::Agree { agreed: Agreed {
            person: purchase.ask.person.0,
            from: from.0 as u32,
            to: purchase.ask.team.0 as u32,
            date: at.to_london().date(),
            starts,
            until: contract::last_day(purchase.ask.until).to_london().date(),
            weekly: purchase.ask.weekly,
            agent: purchase.agent,
            due: purchase.agent_due.unwrap_or(starts),
        } })
    }

    /// The day the agreements start: each man goes straight to his new club, with his
    /// contract there and its agent's fee on the books. A club that may no longer register
    /// him loses him, and he is a free agent. Those who go abroad leave as their contracts
    /// run out (`left_for_abroad`). True if a squad changed.
    pub(super) fn start_agreed(&mut self, at: SimInstant) -> Result<bool, WorldError> {
        if !self.agrees() {
            return Ok(false);
        }
        let day = at.to_london().date();
        let farewells = self.farewells(at);
        let books = self.books().expect("a market has books");
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let due: Vec<Agreed> = books.agreements()
            .filter(|a| a.starts == day && a.to != ABROAD.0 as u32)
            .filter(|a| state.players[&PersonId(a.person)].team.0 as u32 == a.from && !farewells.contains(&PersonId(a.person)))
            .copied().collect();
        let index = super::finance::CashIndex::new(self);
        let mut moved = false;
        for a in due {
            let (person, team) = (PersonId(a.person), TeamId(u64::from(a.to)));
            if self.registration_block(team, at, contract::OfferKind::Sign).is_some() || self.registration_bar(a.to, day, &index).is_some() {
                continue;
            }
            if let Some(asset) = self.books().and_then(|books| books.held_asset(a.person)) {
                let asset = asset.key.clone();
                self.post(Command::FreeRelease { asset, date: day })?;
            }
            self.post(Command::Deal { deal: Box::new(Deal {
                key: format!("transfer/{}/{day}", a.person),
                buyer: a.to,
                seller: a.from,
                person: a.person,
                registered: day,
                contract_end: a.until,
                instalments: Vec::new(),
                direct: a.agent.is_positive().then_some(DirectCost { payee: AGENTS, amount: a.agent, after: (a.due - day).num_days() as u16 }),
                seller_asset: None,
                sell_ons: Vec::new(),
                training: Vec::new(),
                player_share: 0,
            }) })?;
            let expires = crate::calendar::instant(a.until.succ_opt().expect("a date").and_hms_opt(0, 0, 0).expect("midnight"));
            let state = self.matchday.as_mut().expect("checked");
            state.move_player(person, team, at)?;
            state.contracts.push(Contract { person, team, signed: at, expires, weekly: a.weekly });
            moved = true;
        }
        Ok(moved)
    }

    /// Offer a man whose contract is ending one that starts on 1 July: a wage in £ a week
    /// and a number of seasons. He answers at the next review.
    pub fn sign_from_july(&mut self, person: PersonId, weekly: u32, seasons: u16) -> Result<super::dealings::BidReceipt, WorldError> {
        let invalid = |message: String| Err(WorldError::InvalidOffer(message));
        let team = self.trading()?;
        if !self.agrees() {
            return invalid("nobody signs ahead in this career (its transfer market is older)".into());
        }
        let answer = self.next_market_day(self.now);
        let day = answer.to_london().date();
        match self.ahead_from(answer) {
            Some(from) if day >= from => {}
            Some(from) => return invalid(format!("clubs here may approach players whose contracts are ending from {from}")),
            None if self.country().signs_ahead(day.year()).is_none() => {
                return invalid("clubs here may not sign one another's players before their contracts are up".into());
            }
            None => return invalid("clubs may approach players whose contracts end in June in the last months before it".into()),
        }
        let (history, turn) = (self.history(), contract::expiry(answer, 1));
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(player) = state.players.get(&person) else { return invalid(format!("no player with id {}", person.0)) };
        if let Some(agreed) = self.agreement(person, self.now) {
            return invalid(format!("{} has signed for another club from {}", player.name, agreed.starts));
        }
        let lots = self.ending(answer, turn, &history);
        let Some(lot) = lots.get(&person).filter(|lot| lot.seller != team) else {
            return invalid(format!("{} is not a player at another club whose contract ends this June", player.name));
        };
        if !self.may_sign_ahead(lot, turn, answer) {
            return invalid(format!("{}'s club has offered him terms and he is under 24, so he would cost compensation", player.name));
        }
        if let Some(case) = self.registration_block(team, self.now, contract::OfferKind::Sign) {
            return invalid(format!("simulated case {case} blocks this registration"));
        }
        if weekly < 100 {
            return invalid("offer at least £100 a week".into());
        }
        let longest = contract::longest(lot.age);
        if seasons == 0 || seasons > longest {
            return invalid(format!("offer 1 to {longest} seasons"));
        }
        if state.market.bids.iter().any(|b| b.person == person && self.next_market_day(b.at) > self.now) {
            return invalid(format!("{} has not answered you yet", player.name));
        }
        let bid = Bid { at: self.now, person, fee: 0, weekly, seasons, loan: false, ahead: true, sell_on: 0 };
        let mut desk = self.busy_desk(team)?;
        let purchase = self.bid_purchase(team, &bid);
        if let Err(because) = desk.afford(self, &purchase)? {
            return invalid(format!("the board refuses: {because}"));
        }
        let receipt = super::dealings::BidReceipt {
            person,
            name: player.name.clone(),
            club: state.clubs.get(&lot.seller).map(|c| c.code.clone()).unwrap_or_default(),
            fee: 0,
            weekly,
            seasons,
            answer,
            usual: (0, 0),
            weekly_now: lot.contract.weekly,
            agent: self.has_agents().then(|| self.agent_name(&self.agent(person))),
            agent_fee: purchase.agent.pence() as u64 / 100,
            release: None,
        };
        self.matchday.as_mut().expect("checked").market.bids.push(bid);
        Ok(receipt)
    }

    /// The deal the manager's offer to a man out of contract in June would make.
    pub(super) fn ahead_bid(&self, team: TeamId, bid: &Bid) -> Purchase {
        let turn = contract::expiry(self.next_market_day(bid.at), 1);
        self.ahead_purchase(turn, team, bid.person, bid.weekly, contract::expiry(turn, bid.seasons))
    }

    /// Other clubs' players whom the managed club may sign from 1 July, those who would add
    /// most first; empty when it is too early.
    pub fn ending_contracts(&self) -> Result<Vec<EndingRow>, WorldError> {
        let team = self.trading()?;
        let at = next_review(self.now);
        if !self.ahead_from(at).is_some_and(|from| at.to_london().date() >= from) {
            return Ok(Vec::new());
        }
        let (history, turn) = (self.history(), contract::expiry(at, 1));
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let lots = self.ending(at, turn, &history);
        let club = self.club_ahead(team, at, &lots, self.rooms(at, &history)[&team], &super::finance::CashIndex::new(self));
        let standings = self.standings(at).expect("contracts model 5");
        let eyes = self.eyes(team, at);
        let mut rows: Vec<EndingRow> = lots.iter()
            .filter(|(_, lot)| lot.seller != team && self.may_sign_ahead(lot, turn, at))
            .map(|(&person, lot)| {
                let p = &state.players[&person];
                let view = eyes.as_ref().map(|eyes| self.through(eyes, p).1);
                let level = view.map_or(lot.level, |own| own.mean.clamp(1.0, 20.0));
                let (gain, there) = club.side.with(&self.man(p, at), level);
                EndingRow {
                    person,
                    name: p.name.clone(),
                    club: state.clubs[&lot.seller].code.clone(),
                    position: p.position,
                    place: crate::positions::profile(&self.rng, p).primary.code().to_string(),
                    age: lot.age,
                    estimate: level.round() as u8,
                    view,
                    starts: there == Standing::Starts,
                    adds: market::POINTS * gain,
                    weekly: lot.contract.weekly,
                    fair: contract::weekly(52.0 * standings.wage(team, self.wage_score_of(p, level.round() as u8, at))),
                }
            }).collect();
        rows.sort_by(|a, b| b.adds.total_cmp(&a.adds).then(a.person.cmp(&b.person)));
        Ok(rows)
    }

    /// Every contract signed ahead, oldest first.
    pub fn agreements(&self) -> Result<Vec<AgreedRow>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let today = self.today();
        let code = |club: u32, person| state.clubs.get(&TeamId(u64::from(club)))
            .map_or_else(|| self.country_abroad(person).to_string(), |c| c.code.clone());
        let mut rows: Vec<AgreedRow> = self.books().into_iter().flat_map(|books| books.agreements()).map(|a| {
            let (person, abroad) = (PersonId(a.person), a.to == ABROAD.0 as u32);
            AgreedRow {
                person,
                name: state.players[&person].name.clone(),
                from: code(a.from, person),
                to: code(a.to, person),
                abroad,
                date: a.date.to_string(),
                starts: a.starts.to_string(),
                until: a.until.to_string(),
                weekly: if abroad { 0 } else { a.weekly },
                waits: a.waits(today),
            }
        }).collect();
        rows.sort_by(|a, b| a.date.cmp(&b.date).then(a.person.cmp(&b.person)));
        Ok(rows)
    }
}

#[cfg(test)]
mod tests;
