//! The clubs' training grounds and academies in a career, under the facilities rule (spec 09
//! §5.1, §5.2 and §5.7, planning/m7-facilities-plan.md). `finance::works` has the arithmetic.
//!
//! Each 1 September a board spends what it can spare (`World::spend_spare`): half goes into
//! the ground, and the rest is shared between the training ground and the academy. Next
//! July the work is in use and changes how the club's players and boys grow, against what
//! the other clubs' do. Every July the academies are looked at again, and one that has
//! fallen behind changes places with one of the category below. Only the money and the
//! manager's words are saved.
//!
//! From model 2 the ground's half is put by until it pays for a stand, in careers with ticket
//! prices. A board orders one when the crowds it turns away would pay for it.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};
use serde::Serialize;

use super::finance::{CashIndex, to_pence};
use super::forecast::Scenario;
use super::{World, WorldError};
use crate::finance::chart::CASH;
use crate::finance::command::Command;
use crate::finance::forecast::{Payment, Reservation, Verdict};
use crate::finance::money::Pence;
use crate::finance::owner::financial_year;
use crate::finance::works::{self, Site, Stand, Works};
use crate::hidden::normal;
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::youth::{self, Category};
use crate::{RuleId, SimInstant, TeamId};

const SUB_WORKS: u16 = 0x0907;
/// How much of what the two get goes to the academy where the manager has not said: a half,
/// give or take (*prior*). Some clubs believe in their academies more than others.
const LEANS: (f64, f64) = (500.0, 120.0);
/// The least the manager may ask for at once.
const LEAST: i64 = 10_000 * 100;
/// The sizes of stand a board has figures for, in thousandths of the ground as it is.
const STANDS: [u32; 4] = [100, 150, 200, 250];
/// A board orders a stand that pays for itself in this many years (a *prior*).
const PAYS: i128 = 20;

/// A club's training ground and academy (`World::facilities`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FacilitiesView {
    pub team: TeamId,
    pub club: String,
    pub name: String,
    pub ours: bool,
    pub sites: Vec<SiteRow>,
    /// The academy's category, in careers with academies, and each change since it opened.
    pub category: Option<u8>,
    pub changes: Vec<CategoryChange>,
    /// What the club has put in since the career began, in £, latest first.
    pub built: Vec<WorksRow>,
    /// The academy's part of what the board gives the two, in thousandths.
    pub leaning: u16,
    /// Whether the manager chose it.
    pub said: bool,
    /// What the board would let the manager build now, in £, out of his squad budget.
    pub most: i64,
    /// The ground, in careers whose gates follow the crowds.
    pub ground: Option<GroundRow>,
}

/// A club's ground and what it could become.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroundRow {
    pub name: String,
    /// Its seats this season, and when the career began.
    pub seats: u32,
    pub opened_with: u32,
    /// Whether those are worked out and on no page read.
    pub estimated: bool,
    /// What the club has put by for it, in £.
    pub saved: i64,
    pub stands: Vec<StandRow>,
    /// What stands of a few sizes would cost and bring; empty while one is being built.
    pub offers: Vec<StandOffer>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StandRow {
    #[serde(with = "crate::finance::date")]
    pub ordered: NaiveDate,
    /// The first season it is in use.
    pub season: u16,
    pub seats: u32,
    pub cost: i64,
    pub asked: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StandOffer {
    pub seats: u32,
    /// In £: what it costs, and what a season at today's prices would bring with it over one
    /// without.
    pub cost: i64,
    pub more: i64,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteRow {
    pub site: Site,
    pub title: &'static str,
    /// What there is against what is usual for a club of its size, 1 when the career began.
    pub stock: f64,
    /// Its place among the clubs of the world by how it stands, and of how many.
    pub place: usize,
    pub of: usize,
    /// What it adds to growth against the mean club's, as a share.
    pub growth: f64,
    /// The same in a year, when all that is being built now is open.
    pub coming: f64,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorksRow {
    #[serde(with = "crate::finance::date")]
    pub date: NaiveDate,
    #[serde(with = "crate::finance::date")]
    pub opens: NaiveDate,
    pub training: i64,
    pub academy: i64,
    pub ground: i64,
    pub asked: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryChange {
    pub season: u16,
    pub from: u8,
    pub to: u8,
}

/// The first of the month of `at`.
pub(super) fn month(at: SimInstant) -> NaiveDate {
    at.to_london().date().with_day(1).expect("a month begins")
}

/// The 1 July that starts a season.
fn july(season: u16) -> NaiveDate {
    NaiveDate::from_ymd_opt(i32::from(season), 7, 1).expect("a date")
}

fn pounds(pence: Pence) -> i64 {
    pence.pence() / 100
}

impl World {
    /// The facilities rule: when it took effect, and its model.
    pub fn facilities_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Facilities { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Have the money clubs spend on their training grounds and academies count, from the
    /// start of a new career. It comes from boards that spend what they can spare.
    pub fn enable_facilities(&mut self) -> Result<(), WorldError> {
        self.enable_facilities_model(works::MODEL)
    }

    pub(crate) fn enable_facilities_model(&mut self, model: u8) -> Result<(), WorldError> {
        if self.facilities_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::Finance(why.into()));
        if self.market_rule().is_none_or(|(_, model)| model < 6) || self.books().is_none() {
            return refuse("clubs build with what their boards can spare (--finance --budgets enforce --transfers)");
        }
        if self.development().is_none() {
            return refuse("training grounds and academies change how players grow (--development)");
        }
        if !self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played.is_empty() {
            return refuse("facilities can only be switched on for a new career");
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Facilities { model },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        self.facilities = works::Facilities::read(self.books().expect("checked").log()).of_model(model);
        Ok(())
    }

    /// The academy's part of what `club`'s board gives the two on `day`, in thousandths.
    fn leaning(&self, club: u32, day: NaiveDate) -> u16 {
        self.books().and_then(|books| books.leaning(club, day)).unwrap_or_else(|| {
            let z = normal(self.rng.stream(SUB_WORKS, u64::from(club), 0, 1), 0);
            (LEANS.0 + LEANS.1 * z).clamp(200.0, 800.0) as u16
        })
    }

    /// September's `money`: what goes into the ground with nothing to show for it, which is
    /// all of it without the rule and none from `works::STANDS`, and the works to pay for.
    pub(super) fn september(
        &self, club: u32, day: NaiveDate, money: i128, index: &CashIndex,
    ) -> Result<(i128, Option<Works>), WorldError> {
        let Some((_, model)) = self.facilities_rule().filter(|_| money > 0) else {
            return Ok((money, None));
        };
        let needs = model < works::STANDS || !self.wants_no_stand(club, index);
        let (ground, training, academy) = works::split(money, self.leaning(club, day), needs);
        let (spent, put_by) = if model >= works::STANDS { (0, ground) } else { (ground, 0) };
        let works = Works {
            club, date: day, training: to_pence(training)?, academy: to_pence(academy)?, ground: to_pence(put_by)?, asked: false,
        };
        Ok((spent, (works.total() > 0).then_some(works)))
    }

    /// Whether clubs can build stands: only where the money follows the crowds.
    fn builds_stands(&self) -> bool {
        self.facilities_rule().is_some_and(|(_, model)| model >= works::STANDS) && self.tickets_rule().is_some()
    }

    /// The stand `club` is building today, if it is.
    fn being_built(&self, club: u32) -> Option<Stand> {
        let season = super::season_of(self.now);
        self.facilities.stands(club).iter().copied().find(|s| s.season() > season)
    }

    fn seats(&self, club: u32) -> Option<u32> {
        let ground = crate::crowds::grounds().get(&TeamId(u64::from(club)))?;
        Some(ground.capacity + self.facilities.added(club, super::season_of(self.now)))
    }

    /// What `seats` more would cost `club`, in pence.
    fn stand_cost(&self, club: u32, seats: u32) -> i128 {
        works::stand_cost(self.facilities.income(club), seats)
    }

    /// Stands of `STANDS`' sizes: their seats, what they cost and what they would bring in a
    /// season, in pence. None while one is being built.
    fn stand_offers(&self, club: u32, index: &CashIndex) -> Vec<(u32, i128, i128)> {
        let Some(now) = self.seats(club).filter(|_| self.builds_stands() && self.being_built(club).is_none()) else {
            return Vec::new();
        };
        let seats = STANDS.map(|part| now * part / 1_000);
        let more = self.more_seats(club, &seats, index).unwrap_or_default();
        seats.into_iter().zip(more).map(|(seats, more)| (seats, self.stand_cost(club, seats), more)).collect()
    }

    /// Whether no stand would pay for itself: the ground has room as it is, so there is
    /// nothing more to put by for. Before `works::ASKS` a board only asked with the money for
    /// one in hand.
    fn wants_no_stand(&self, club: u32, index: &CashIndex) -> bool {
        let asks = self.facilities_rule().is_some_and(|(_, model)| model >= works::ASKS);
        (if asks { self.builds_stands() && self.seats(club).is_some() } else { self.affords_a_stand(club) })
            && self.being_built(club).is_none()
            && !self.stand_offers(club, index).iter().any(|&(_, cost, more)| PAYS * more > cost)
    }

    /// Whether it has put by what the smallest costs. Most have not, and this is quick to ask.
    fn affords_a_stand(&self, club: u32) -> bool {
        let smallest = self.seats(club).map_or(0, |seats| seats * STANDS[0] / 1_000);
        self.builds_stands()
            && smallest > 0
            && self.stand_cost(club, smallest) <= self.facilities.saved(club)
    }

    /// A board that has put enough by orders the stand that is worth most over `PAYS` years
    /// less its cost, if any is worth its cost.
    pub(super) fn board_stand(&mut self, club: u32, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        if !self.affords_a_stand(club) {
            return Ok(());
        }
        let saved = self.facilities.saved(club);
        let best = self.stand_offers(club, index).into_iter()
            .filter(|&(_, cost, more)| cost <= saved && PAYS * more > cost)
            .max_by_key(|&(seats, cost, more)| (PAYS * more - cost, seats));
        if let Some((seats, cost, _)) = best {
            self.order_stand_of(Stand { club, date: day, seats, cost: to_pence(cost)?, asked: false })?;
        }
        Ok(())
    }

    fn order_stand_of(&mut self, stand: Stand) -> Result<(), WorldError> {
        self.post(Command::Stand { stand })?;
        self.facilities.order(stand);
        Ok(())
    }

    /// Order a stand of `seats` for the managed club out of what it has put by. The manager
    /// may want one the board would not have built.
    pub fn order_stand(&mut self, seats: u32) -> Result<Stand, WorldError> {
        let club = self.managed_now()?.0 as u32;
        self.facilities(None)?;
        let refuse = |why: String| Err(WorldError::InvalidOffer(why));
        let Some(now) = self.seats(club).filter(|_| self.builds_stands()) else {
            return refuse("the grounds of this career do not grow (new ... --facilities --tickets)".into());
        };
        if let Some(stand) = self.being_built(club) {
            return refuse(format!("the last stand is still being built and opens in July {}", stand.season()));
        }
        let (least, most) = (now * works::STAND.0 / 1_000, now * works::STAND.1 / 1_000);
        if !(least..=most).contains(&seats) {
            return refuse(format!("a stand here has {least} to {most} seats"));
        }
        let (cost, saved) = (self.stand_cost(club, seats), self.facilities.saved(club));
        if cost > saved {
            return refuse(format!("{seats} seats cost {} and the club has put {} by", to_pence(cost)?, to_pence(saved)?));
        }
        let stand = Stand { club, date: self.today(), seats, cost: to_pence(cost)?, asked: true };
        self.order_stand_of(stand)?;
        Ok(stand)
    }

    fn ground_row(&self, club: u32) -> Option<GroundRow> {
        let ground = crate::crowds::grounds().get(&TeamId(u64::from(club))).filter(|_| self.builds_stands())?;
        Some(GroundRow {
            name: ground.name.clone(),
            seats: self.seats(club)?,
            opened_with: ground.capacity,
            estimated: ground.guessed[0],
            saved: (self.facilities.saved(club) / 100) as i64,
            stands: self.facilities.stands(club).iter().rev().map(|s| StandRow {
                ordered: s.date, season: s.season(), seats: s.seats, cost: pounds(s.cost), asked: s.asked,
            }).collect(),
            offers: self.stand_offers(club, &CashIndex::new(self)).into_iter()
                .map(|(seats, cost, more)| StandOffer { seats, cost: (cost / 100) as i64, more: (more / 100) as i64 }).collect(),
        })
    }

    /// Pay for `works` and remember them for the players' growth.
    pub(super) fn build(&mut self, works: Works) -> Result<(), WorldError> {
        self.post(Command::Works { works })?;
        self.facilities.add(works);
        Ok(())
    }

    /// What each club's `site` adds to growth at `at`, against the mean club's. Together they
    /// come to nothing. They are looked at on the first of each month (`month`).
    pub(super) fn facility_effects(&self, site: Site, day: NaiveDate) -> BTreeMap<TeamId, f64> {
        if self.facilities_rule().is_none() {
            return BTreeMap::new();
        }
        let most = match site {
            Site::Training => works::TRAINS,
            Site::Academy => works::TEACHES,
            Site::Ground => 0.0,
        };
        self.facilities.standing(site, day).into_iter()
            .map(|(club, v)| (TeamId(u64::from(club)), most * v)).collect()
    }

    /// What `club`'s manager has given up of his squad budget this financial year, in pence.
    pub(super) fn given_up(&self, club: u32, today: NaiveDate) -> i128 {
        self.books().map_or(0, |books| {
            books.works(club).iter()
                .filter(|w| w.asked && w.date <= today && financial_year(w.date) == financial_year(today))
                .map(Works::total).sum()
        })
    }

    /// The academies' categories in each season to `last`, given the clubs in their opening
    /// `order` (`youth::Category::of`). A club changes its category on 1 July, by where it
    /// stood in its country then and the July before (`youth::audit`).
    pub(super) fn categories(&self, order: &[TeamId], last: u16) -> BTreeMap<u16, BTreeMap<TeamId, Category>> {
        let opening: Vec<Category> = (0..order.len()).map(Category::of).collect();
        let first = self.facilities_rule().map(|(from, _)| super::season_of(from));
        let mut out = BTreeMap::new();
        let mut keep = |season: u16, now: &[Category]| {
            out.insert(season, order.iter().copied().zip(now.iter().copied()).collect());
        };
        let Some(first) = first else {
            keep(0, &opening);
            return out;
        };
        keep(0, &opening);
        let divisions = self.divisions_by_season();
        let pool = divisions.values().flat_map(|d| d.values()).max().map_or(1, |lowest| lowest + 1);
        let division = |team: TeamId, season: u16| divisions.get(&season).and_then(|d| d.get(&team)).copied().unwrap_or(pool);
        let income = |team: TeamId| libm::log(self.facilities.income(team.0 as u32).max(1) as f64);
        // What a club of each division usually earns.
        let usual: BTreeMap<u8, f64> = (1..=pool).map(|tier| {
            let mut of: Vec<f64> = order.iter().filter(|&&t| division(t, first) == tier).map(|&t| income(t)).collect();
            of.sort_unstable_by(f64::total_cmp);
            (tier, of.get(of.len() / 2).copied().unwrap_or(0.0))
        }).collect();
        // The n-th club of the order opens with the n-th largest income, so nobody is out of
        // his place on the first day.
        let mut rungs: Vec<f64> = order.iter().map(|&t| income(t)).collect();
        rungs.sort_unstable_by(|a, b| b.total_cmp(a));
        let standing = |season: u16| -> Vec<f64> {
            order.iter().zip(&rungs).map(|(&team, rung)| {
                let moved = usual[&division(team, season.saturating_sub(1).max(first))] - usual[&division(team, first)];
                // Its buildings and coaches stay when it moves: half of what the money does.
                rung + 0.5 * moved + libm::log(self.facilities.stock(team.0 as u32, Site::Academy, july(season)))
            }).collect()
        };
        let (mut now, mut before) = (opening, standing(first));
        for season in first + 1..=last {
            let score = standing(season);
            youth::audit(&mut now, &score, &before);
            keep(season, &now);
            before = score;
        }
        out
    }

    /// A club's facilities as anyone can see them; the manager's own without `club`.
    pub fn facilities(&self, club: Option<&str>) -> Result<FacilitiesView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if self.facilities_rule().is_none() {
            return Err(WorldError::Finance("this career's clubs build nothing (new ... --facilities)".into()));
        }
        let team = match club {
            Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code)).map(|c| c.id)
                .ok_or_else(|| WorldError::InvalidOffer(format!("no club {code} in this world")))?,
            None => self.managed_now()?,
        };
        let (id, today) = (team.0 as u32, self.today());
        let books = self.books().expect("the rule needs books");
        let next = month(self.now) + chrono::Months::new(12);
        let sites = Site::ALL.map(|site| {
            let effects = self.facility_effects(site, month(self.now));
            let mine = effects.get(&team).copied().unwrap_or(0.0);
            let coming = self.facility_effects(site, next);
            SiteRow {
                site,
                title: site.title(),
                stock: self.facilities.stock(id, site, today),
                place: 1 + effects.values().filter(|&&v| v > mine).count(),
                of: effects.len(),
                growth: mine,
                coming: coming.get(&team).copied().unwrap_or(0.0),
            }
        });
        let history = self.category_history(team);
        let ours = self.managed_club() == Some(team);
        Ok(FacilitiesView {
            team,
            club: state.clubs[&team].code.clone(),
            name: state.clubs[&team].name.clone(),
            ours,
            sites: sites.to_vec(),
            category: history.last().map(|&(_, category)| category),
            changes: history.windows(2).filter(|two| two[0].1 != two[1].1)
                .map(|two| CategoryChange { season: two[1].0, from: two[0].1, to: two[1].1 }).collect(),
            built: books.works(id).iter().rev().map(|w| WorksRow {
                date: w.date,
                opens: w.opens(),
                training: pounds(w.training),
                academy: pounds(w.academy),
                ground: pounds(w.ground),
                asked: w.asked,
            }).collect(),
            leaning: self.leaning(id, today),
            said: books.leaning(id, today).is_some(),
            most: if ours { (self.may_build(id)? / 100) as i64 } else { 0 },
            ground: self.ground_row(id),
        })
    }

    /// The most the board lets the manager put into them today, in pence, to the thousand
    /// pounds. It is judged as a fee would be (`Desk::afford`): his squad budget has room for
    /// it, the club pays its bills and has the cash, and every offer and hold still fits.
    fn may_build(&self, club: u32) -> Result<i128, WorldError> {
        const STEP: i128 = 100_000;
        let (index, today) = (CashIndex::new(self), self.today());
        let books = self.books().expect("a club that builds has books");
        if books.in_administration(club).is_some() || books.arrears(club, today).owed > 0 {
            return Ok(0);
        }
        let most = self.board_budget(club, self.now, &index).headroom.min(books.ledger().balance(club, CASH)).max(0) / STEP;
        let forecast = self.forecast_at(club, Scenario::Base, self.now, &index, None)?;
        let mut held: Vec<Reservation> = books.reservations(club).cloned().collect();
        held.extend(self.offer_holds(club));
        let (floor, pay) = (self.floor_at(&index, club, self.now), self.pay(club, today));
        let fits = |steps: i128| {
            let payments = vec![Payment { date: today, amount: Pence::new((steps * STEP) as i64) }];
            let project = Reservation { key: "works/asked".into(), club, memo: String::new(), payments, wage: None };
            matches!(forecast.quote(&held, &project, floor, &pay), Verdict::Fits { .. })
        };
        if most == 0 || !fits(1) {
            return Ok(0);
        }
        let (mut low, mut high) = (1, most);
        while low < high {
            let middle = (low + high + 1) / 2;
            if fits(middle) { low = middle } else { high = middle - 1 }
        }
        Ok(low * STEP)
    }

    /// From today `academy` thousandths of what the board gives the two go to the academy.
    pub fn lean(&mut self, academy: u16) -> Result<(), WorldError> {
        let club = self.managed_now()?.0 as u32;
        self.facilities(None)?;
        if academy > 1_000 {
            return Err(WorldError::InvalidOffer("the academy's part is from 0 to 100%".into()));
        }
        self.post(Command::Lean { club, date: self.today(), academy })?;
        Ok(())
    }

    /// Put `pounds` of this year's squad budget into one of the two, which opens in ten
    /// months, or by for the ground's next stand.
    pub fn build_now(&mut self, site: Site, pounds: i64) -> Result<Works, WorldError> {
        let club = self.managed_now()?.0 as u32;
        self.facilities(None)?;
        let refuse = |why: String| Err(WorldError::InvalidOffer(why));
        let amount = Pence::new(pounds.checked_mul(100).unwrap_or(0));
        if amount.pence() < LEAST {
            return refuse(format!("nobody builds anything for under {}", Pence::new(LEAST)));
        }
        let today = self.today();
        if self.books().expect("checked").works(club).iter().any(|w| w.asked && w.date == today) {
            return refuse("the board has agreed to one project today; ask again tomorrow".into());
        }
        let most = self.may_build(club)?;
        if i128::from(amount.pence()) > most {
            return refuse(format!("the board would go to {} now", to_pence(most)?));
        }
        if site == Site::Ground && !self.builds_stands() {
            return refuse("the grounds of this career do not grow (new ... --facilities --tickets)".into());
        }
        let on = |this: Site| if this == site { amount } else { Pence::ZERO };
        let works = Works {
            club, date: today, training: on(Site::Training), academy: on(Site::Academy), ground: on(Site::Ground), asked: true,
        };
        self.build(works)?;
        Ok(works)
    }
}

#[cfg(test)]
mod tests;
