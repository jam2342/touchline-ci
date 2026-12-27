//! The clubs' sponsors in a career (`finance::sponsors`, `planning/m7-sponsors-plan.md`),
//! from finance model 5.
//!
//! A club's deals for a season stand on its schedule, which the books keep, so
//! `Books::schedule_at` says who sponsored it on any day and nothing here needs a memory of
//! its own. On 1 June the places in the tables settle what the market thinks of each club,
//! and the offers for the deals that end that month follow from the seed. They are signed when
//! the season turns: by the assistant's rule, or as the manager said if he said anything. Only
//! what he said is saved (`MatchdayState::sponsors`).

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use chrono::{Days, NaiveDate};
use serde::Serialize;

use super::finance::{CashIndex, to_pence};
use super::{EventKind, World, WorldError, season_of};
use crate::finance::books::{Kind, Raise, Schedule, Side};
use crate::finance::command::Command;
use crate::finance::ledger::{Line, Period, Reason, Request};
use crate::finance::money::Pence;
use crate::finance::pack::Pack;
use crate::finance::sponsors::{self as deals, Bonus, Choice, Client, DEFERRED, Deal, KIT_DEAL, Market, Offer, SPONSORSHIP, Shape, Space, Sponsors};
use crate::{SimInstant, TeamId};

/// Stream keys: the offers for a season, and the deals a club has when its books open.
const SPONSORS: u16 = 0x0720;
const OFFERS: u16 = 1;
const OPENING: u16 = 10;

/// What a season's tables say of each club to a sponsor.
#[derive(Debug, Default)]
pub(super) struct Form {
    clubs: HashMap<u32, Standing>,
}

#[derive(Clone, Copy, Debug)]
struct Standing {
    following: i32,
    results: [i32; 2],
    rank: Option<(usize, usize)>,
}

/// A deal a club has.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SponsorRow {
    pub space: Space,
    pub sponsor: String,
    /// What it pays this season, in the division the club is in.
    pub annual: Pence,
    /// Its first and last seasons.
    pub from: u16,
    pub until: u16,
    /// What it pays a division further down, and further up, in percent.
    pub fall: u16,
    pub rise: u16,
    /// What it pays on top, if the club is still in the division it signed in.
    pub bonuses: Vec<Bonus>,
}

/// An offer the manager has.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SponsorOffer {
    #[serde(flatten)]
    pub deal: SponsorRow,
    /// Its number, from 1, among the offers for its space.
    pub offer: u8,
    pub shape: Shape,
    /// Whether it comes from the sponsor who is there now.
    pub staying: bool,
    /// What the assistant counts it as worth a season.
    pub worth: Pence,
    /// Whether the assistant would take it, and whether it is the one that will be signed.
    pub assistant: bool,
    pub taken: bool,
}

/// A club's sponsors on the day it is asked.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SponsorsView {
    pub team: TeamId,
    pub club: String,
    pub name: String,
    pub season: u16,
    pub division: u8,
    pub deals: Vec<SponsorRow>,
    /// The rest of the season's sponsorship and kit income: training wear, partners, boards.
    pub rest: Pence,
    /// The offers for the season to come, from 1 June, for the manager's own club.
    pub offers: Vec<SponsorOffer>,
}

/// Put `sponsors` on a schedule that has none: the kit's account holds the kit deal, and the
/// other one the rest, so the two come to what they did.
pub(super) fn sign(schedule: &mut Schedule, sponsors: Sponsors) {
    let both = schedule.annual(SPONSORSHIP).pence() + schedule.annual(KIT_DEAL).pence();
    let kit = sponsors.on(KIT_DEAL);
    schedule.annual.insert(KIT_DEAL, kit);
    schedule.annual.insert(SPONSORSHIP, Pence::new(both - kit.pence()));
    schedule.sponsors = Some(sponsors);
}

fn noon(day: NaiveDate) -> SimInstant {
    SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon")
}

/// When the offers for `season` come in.
fn window(season: u16) -> NaiveDate {
    let (month, day) = deals::OFFERS_DAY;
    NaiveDate::from_ymd_opt(i32::from(season), month, day).expect("a date")
}

fn row(deal: &Deal, division: u8) -> SponsorRow {
    SponsorRow {
        space: deal.space,
        sponsor: deals::sponsor_name(deal.sponsor),
        annual: deal.value_in(division),
        from: deal.from,
        until: deal.until,
        fall: deal.fall,
        rise: deal.rise,
        bonuses: if division == deal.division { deal.bonuses.clone() } else { Vec::new() },
    }
}

/// Each club's place in its table when the clubs stand in this order, from 1, and the
/// table's size.
fn places(order: impl IntoIterator<Item = u32>, group_of: &BTreeMap<u32, (u8, u8)>) -> HashMap<u32, (usize, usize)> {
    let mut sizes: BTreeMap<(u8, u8), usize> = BTreeMap::new();
    let mut at = Vec::new();
    for club in order {
        if let Some(group) = group_of.get(&club) {
            let place = sizes.entry(*group).or_default();
            *place += 1;
            at.push((club, *place, *group));
        }
    }
    at.into_iter().map(|(club, place, group)| (club, (place, sizes[&group]))).collect()
}

impl World {
    /// Whether the clubs have sponsors.
    pub fn sponsored(&self) -> bool {
        self.finance_rule().is_some_and(|(_, model)| model >= 5)
    }

    /// The deals every club of `clubs` has when its books open from `pack`. A club whose pack
    /// gives it no sponsorship or kit income has none.
    pub(super) fn opening_sponsors(&self, pack: &Pack, clubs: &[u32]) -> Result<BTreeMap<u32, Sponsors>, WorldError> {
        if !self.sponsored() {
            return Ok(BTreeMap::new());
        }
        let season = season_of(self.now);
        let index = CashIndex::new(self);
        let divisions = index.divisions.get(&season).cloned().unwrap_or_default();
        let pool = divisions.values().max().map_or(1, |&lowest| lowest + 1);
        let market = Market::new(&pack.turn);
        let mut known: Vec<(u32, u8, i32, Pence)> = Vec::new();
        for &club in clubs {
            let opening = pack.club(club).expect("the caller checked the cover");
            let on = |accounts: &[u16]| Pence::new(opening.run_rates.iter()
                .filter(|f| accounts.contains(&f.account)).map(|f| f.amount.pence()).sum());
            let income = on(&[SPONSORSHIP, KIT_DEAL]);
            if income.is_positive() {
                let division = divisions.get(&club).copied().unwrap_or(pool);
                let following = market.following(on(&crate::finance::turn::COMMERCIAL), division);
                known.push((club, division, following, income));
            }
        }
        known.sort_by_key(|&(club, _, following, _)| (Reverse(following), club));
        let none = BTreeMap::new();
        let ranks = places(known.iter().map(|k| k.0), index.groups.get(&season).unwrap_or(&none));
        Ok(known.into_iter().map(|(club, division, following, income)| {
            let client = Client { division, following, results: [0; 2], rank: ranks.get(&club).copied(), cup: false };
            let stream = |space: Space| self.rng.stream(SPONSORS, u64::from(club), u64::from(season), OPENING + space as u16);
            let deals = deals::opening(&market, &client, season, income, stream);
            (club, Sponsors { division, deals, following, results: [0; 2] })
        }).collect())
    }

    /// What `season`'s tables, as they stood on its last 1 June, do to every club's name:
    /// worked out once for an index, which must not be asked before that day.
    fn sponsor_form(&self, season: u16, index: &CashIndex) -> Result<Arc<Form>, WorldError> {
        if let Some(form) = index.form.lock().expect("no panic holds it").get(&season) {
            return Ok(form.clone());
        }
        let form = Arc::new(self.read_form(season, index)?);
        index.form.lock().expect("no panic holds it").insert(season, form.clone());
        Ok(form)
    }

    fn read_form(&self, season: u16, index: &CashIndex) -> Result<Form, WorldError> {
        let books = self.books().expect("sponsors are in the books");
        let mut opening: BTreeMap<u32, i32> = BTreeMap::new();
        let mut held: BTreeMap<u32, &Sponsors> = BTreeMap::new();
        for schedule in books.schedules() {
            if let Some(sponsors) = &schedule.sponsors {
                opening.entry(schedule.club).or_insert(sponsors.following);
                if schedule.season() == season {
                    held.insert(schedule.club, sponsors);
                }
            }
        }
        let none = BTreeMap::new();
        let groups = index.groups.get(&season).unwrap_or(&none);
        // Where everybody finished, over the whole country: by division, by place in the
        // table and, between groups, by points; the pool by its following.
        let mut finish: Vec<((u8, usize, Reverse<i32>), u32)> = Vec::new();
        for (&(division, _), rows) in &self.tables_by(season, noon(window(season + 1)))? {
            finish.extend(rows.iter().enumerate().map(|(i, row)| ((division, i, Reverse(row.points)), row.team.0 as u32)));
        }
        let loved = |clubs: Vec<(i32, u32)>| {
            let mut clubs = clubs;
            clubs.sort_by_key(|&(following, club)| (Reverse(following), club));
            clubs.into_iter().map(|(_, club)| club).collect::<Vec<u32>>()
        };
        finish.sort();
        let mut finish: Vec<u32> = finish.into_iter().map(|(_, club)| club).filter(|club| held.contains_key(club)).collect();
        finish.extend(loved(held.iter().filter(|(club, _)| !groups.contains_key(club)).map(|(&club, s)| (s.following, club)).collect()));
        let mut slots: Vec<i32> = held.keys().map(|club| opening[club]).collect();
        slots.sort_by_key(|&following| Reverse(following));
        let expected = places(loved(held.iter().map(|(&club, s)| (s.following, club)).collect()), groups);
        let actual = places(finish.iter().copied(), groups);
        let mut sizes: BTreeMap<u8, usize> = BTreeMap::new();
        for club in &finish {
            if let Some(&(division, _)) = groups.get(club) {
                *sizes.entry(division).or_default() += 1;
            }
        }
        let following: Vec<i32> = finish.iter().map(|club| held[club].following).collect();
        let earned: Vec<f64> = finish.iter().enumerate().map(|(at, club)| match (groups.get(club), expected.get(club)) {
            (Some((division, _)), Some(&(rank, size))) => {
                let above = sizes.range(..division).map(|(_, n)| n).sum();
                deals::earned_slot(rank, actual[club].0, size, sizes[division], above)
            }
            _ => at as f64,
        }).collect();
        let after = deals::drift(&following, &earned, &slots);
        let mut clubs: HashMap<u32, Standing> = finish.iter().zip(after).map(|(&club, following)| {
            let gap = expected.get(&club).map_or(0, |&(rank, size)| deals::gap(rank, actual[&club].0, size));
            (club, Standing { following, results: [gap, held[&club].results[0]], rank: None })
        }).collect();
        let ranks = places(loved(clubs.iter().map(|(&club, s)| (s.following, club)).collect()), groups);
        for (club, standing) in &mut clubs {
            standing.rank = ranks.get(club).copied();
        }
        Ok(Form { clubs })
    }

    /// Every table of `season`, by division and group, after the results in by `at`.
    #[allow(clippy::type_complexity)]
    fn tables_by(&self, season: u16, at: SimInstant) -> Result<BTreeMap<(u8, u8), Vec<crate::Standing>>, WorldError> {
        let mut tables: BTreeMap<(u8, u8), (std::collections::BTreeSet<TeamId>, Vec<_>)> = BTreeMap::new();
        for event in &self.calendar {
            let EventKind::Fixture(fixture) = event.kind else { continue };
            let Some(section) = crate::league::section_of(event.id).filter(|_| season_of(event.at) == season) else { continue };
            let (entrants, games) = tables.entry(section).or_default();
            entrants.extend([fixture.home, fixture.away]);
            if let Some(result) = self.results.get(&event.id).filter(|_| event.at <= at) {
                games.push((fixture, result.score));
            }
        }
        tables.into_iter().map(|(section, (entrants, games))| Ok((section, self.settle_table(entrants, games, season, at)?))).collect()
    }

    /// The offers a club has for `space` from the season after `held`'s, known from 1 June.
    fn sponsor_offers(&self, club: u32, held: &Sponsors, space: Space, season: u16, form: &Form, market: &Market) -> Vec<Offer> {
        let standing = form.clubs[&club];
        let client = Client {
            division: held.division,
            following: standing.following,
            results: standing.results,
            rank: standing.rank,
            cup: self.fa_cup_rule().is_some(),
        };
        let stream = self.rng.stream(SPONSORS, u64::from(club), u64::from(season), OFFERS + space as u16);
        deals::offers(market, &client, space, season, held.deal(space), stream)
    }

    /// Which of a club's `offers` it signs: the manager's last word, or the assistant's.
    fn taken_offer(&self, club: u32, space: Space, season: u16, offers: &[Offer]) -> usize {
        let said = self.matchday.as_ref().and_then(|state| {
            state.sponsors.iter().rev().find(|c| (c.team.0 as u32, c.space, c.season) == (club, space, season))
        });
        said.map(|c| usize::from(c.offer)).filter(|&i| i < offers.len()).unwrap_or_else(|| deals::best(offers))
    }

    /// A club's sponsors for the season after `last`, when it goes from one division to
    /// another (or stays), as `day` knows them: from 1 June the deals it will sign, and
    /// before that the market's price in place of any that ends.
    pub(super) fn next_sponsors(&self, last: &Schedule, (from, to): (u8, u8), day: NaiveDate, index: &CashIndex)
        -> Result<Option<Sponsors>, WorldError> {
        let Some(held) = &last.sponsors else { return Ok(None) };
        let turn = self.books().and_then(|books| books.turn()).expect("a season that turns has its figures");
        let market = Market::new(turn);
        let season = last.season() + 1;
        debug_assert_eq!(held.division, from, "club {} is where its sponsors have it", last.club);
        let known = day >= window(season);
        let form = if known { Some(self.sponsor_form(season - 1, index)?) } else { None };
        let (following, results) = form.as_ref()
            .map_or((held.following, held.results), |form| (form.clubs[&last.club].following, form.clubs[&last.club].results));
        let deals = held.deals.iter().map(|deal| {
            if deal.until >= season {
                return deal.clone();
            }
            match &form {
                Some(form) => {
                    let offers = self.sponsor_offers(last.club, held, deal.space, season, form, &market);
                    deals::start(&market, &offers[self.taken_offer(last.club, deal.space, season, &offers)], to)
                }
                None => {
                    let client = Client { division: to, following, results, rank: None, cup: false };
                    deals::guess(&market, &client, deal.space, season)
                }
            }
        }).collect();
        Ok(Some(Sponsors { division: to, deals, following, results }))
    }

    /// A schedule's invoices still to be raised on or after `today`, on the days they are
    /// paid.
    pub(super) fn sponsors_to_pay(&self, schedule: &Schedule, club: u32, today: NaiveDate) -> Vec<(NaiveDate, i128)> {
        let (Some(sponsors), Some(books)) = (&schedule.sponsors, self.books()) else { return Vec::new() };
        let season = schedule.season();
        let mut out = Vec::new();
        for (start, end) in deals::quarters(season, schedule.from).filter(|&(_, end)| end >= today) {
            for deal in &sponsors.deals {
                let amount = deals::earned(deal.value_in(sponsors.division), season, start, end);
                if amount.is_positive() && books.obligation_by_key(&deals::invoice_key(club, deal.space, start)).is_none() {
                    out.push((start + Days::new(deals::TERMS_DAYS), i128::from(amount.pence())));
                }
            }
        }
        out
    }

    /// The sponsors' invoices raised on `day`: each quarter's, in advance.
    pub(super) fn invoice_sponsors(&mut self, day: NaiveDate) -> Result<(), WorldError> {
        let books = self.finance.as_deref().expect("a career that posts has books");
        let mut raise = Vec::new();
        for (club, _) in books.ledger().clubs() {
            let Some(schedule) = books.schedule_at(club, day) else { continue };
            let Some(sponsors) = &schedule.sponsors else { continue };
            let season = schedule.season();
            let Some((start, end)) = deals::quarters(season, schedule.from).find(|&(start, _)| start == day) else { continue };
            for deal in &sponsors.deals {
                let amount = deals::earned(deal.value_in(sponsors.division), season, start, end);
                raise.push(owed(club, deal, invoice_of(club, deal, start), DEFERRED, amount, day,
                    format!("{}, {}, {start} to {end}", deals::sponsor_name(deal.sponsor), deal.space.name())));
            }
        }
        for raise in raise.into_iter().filter(|r| r.amount.is_positive()) {
            self.post(Command::Raise { raise })?;
        }
        Ok(())
    }

    /// What a club's sponsors have earned it over a month, `days`' first to last.
    pub(super) fn earn_sponsors(&mut self, schedule: &Schedule, club: u32, (first, last): (NaiveDate, NaiveDate)) -> Result<(), WorldError> {
        let Some(sponsors) = &schedule.sponsors else { return Ok(()) };
        let mut by_account: BTreeMap<u16, i128> = BTreeMap::new();
        for deal in &sponsors.deals {
            let earned = deals::earned(deal.value_in(sponsors.division), schedule.season(), first, last);
            *by_account.entry(deal.space.account()).or_default() += i128::from(earned.pence());
        }
        let total: i128 = by_account.values().sum();
        if total == 0 {
            return Ok(());
        }
        let mut lines = vec![Line::debit(DEFERRED, to_pence(total)?)];
        for (account, amount) in by_account.into_iter().filter(|&(_, amount)| amount > 0) {
            lines.push(Line::credit(account, to_pence(amount)?));
        }
        self.post(Command::Post {
            request: Request {
                key: format!("sponsors/{club}/{}", Period::of(last)),
                club,
                currency: crate::finance::ledger::Currency::Gbp,
                effective: last,
                reason: Reason::Receipt,
                memo: "sponsors' money earned by the day".into(),
                lines,
                reverses: None,
            },
        })
    }

    /// The bonuses a club's sponsors owe it on the last day of its season.
    pub(super) fn sponsor_bonuses(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let books = self.finance.as_deref().expect("a career that posts has books");
        let ending: Vec<Schedule> = books.ledger().clubs()
            .filter_map(|(club, _)| books.schedule_at(club, day))
            .filter(|s| s.until == day && s.sponsors.as_ref().is_some_and(|s| s.deals.iter().any(|d| !d.bonuses.is_empty())))
            .cloned()
            .collect();
        let Some(season) = ending.first().map(Schedule::season) else { return Ok(()) };
        let close = SimInstant::from_london(day.and_hms_opt(23, 59, 59).expect("a time")).single().expect("a time");
        let none = BTreeMap::new();
        let groups = index.groups.get(&season).unwrap_or(&none);
        let tables = self.tables_by(season, close)?;
        let cup = self.cup_winner(season);
        for schedule in ending {
            let (club, sponsors) = (schedule.club, schedule.sponsors.as_ref().expect("filtered"));
            let place = groups.get(&club).and_then(|group| tables[group].iter().position(|row| row.team.0 as u32 == club)).map(|i| i + 1);
            for deal in &sponsors.deals {
                let amount = deal.bonus(sponsors.division, place, cup == Some(TeamId(u64::from(club))));
                if amount.is_positive() {
                    let key = format!("sponsor/{club}/{}/{season}/bonus", deal.space.key());
                    self.post(Command::Raise { raise: owed(club, deal, key, deal.space.account(), amount, day,
                        format!("{}'s bonus for the season", deals::sponsor_name(deal.sponsor))) })?;
                }
            }
        }
        Ok(())
    }

    /// Who won `season`'s FA Cup, once it is over.
    fn cup_winner(&self, season: u16) -> Option<TeamId> {
        self.calendar.iter().rev().find_map(|event| match event.kind {
            EventKind::Fixture(fixture) if season_of(event.at) == season && crate::league::cup_stage(event.id).is_some_and(|(round, _)| round == 5) => {
                self.tie_winner(&(event.id, fixture))
            }
            _ => None,
        })
    }

    /// The day the books know a club at: today, or yesterday on the morning a season turns.
    fn sponsor_day(&self, club: u32) -> NaiveDate {
        self.figures_at(club, self.now).to_london().date()
    }

    /// A club's sponsors now (the manager's own without `club`), and the offers he has.
    pub fn sponsors(&self, club: Option<&str>) -> Result<SponsorsView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let team = match club {
            Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code)).map(|c| c.id)
                .ok_or_else(|| WorldError::InvalidOffer(format!("no club {code} in this world")))?,
            None => self.managed_now()?,
        };
        self.sponsors_of(team, self.managed_club() == Some(team))
    }

    fn sponsors_of(&self, team: TeamId, ours: bool) -> Result<SponsorsView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let club = team.0 as u32;
        let day = self.sponsor_day(club);
        let schedule = self.books().and_then(|books| books.schedule_at(club, day))
            .filter(|s| s.sponsors.is_some())
            .ok_or_else(|| WorldError::InvalidOffer("this career's clubs have no sponsors (new careers with --finance do)".into()))?;
        let held = schedule.sponsors.as_ref().expect("filtered");
        let season = schedule.season();
        let mut offers = Vec::new();
        if ours && day >= window(season + 1) {
            let index = CashIndex::new(self);
            let form = self.sponsor_form(season, &index)?;
            let market = Market::new(self.books().and_then(|b| b.turn()).expect("a sponsored season has its turn"));
            for deal in held.deals.iter().filter(|d| d.until == season) {
                let all = self.sponsor_offers(club, held, deal.space, season + 1, &form, &market);
                let (assistant, taken) = (deals::best(&all), self.taken_offer(club, deal.space, season + 1, &all));
                offers.extend(all.iter().enumerate().map(|(i, offer)| SponsorOffer {
                    deal: row(&offer.deal, offer.deal.division),
                    offer: i as u8 + 1,
                    shape: offer.shape,
                    staying: offer.staying,
                    worth: offer.worth,
                    assistant: i == assistant,
                    taken: i == taken,
                }));
            }
        }
        let known = &state.clubs[&team];
        Ok(SponsorsView {
            team,
            club: known.code.clone(),
            name: known.name.clone(),
            season,
            division: held.division,
            deals: held.deals.iter().map(|d| row(d, held.division)).collect(),
            rest: Pence::new(schedule.by_time(SPONSORSHIP).pence() + schedule.by_time(KIT_DEAL).pence()),
            offers,
        })
    }

    /// The manager takes offer `number` (from 1) for `space`. His last word before the season
    /// turns is the one that is signed.
    pub fn order_sponsor(&mut self, space: Space, number: u8) -> Result<(), WorldError> {
        let team = self.managed_now()?;
        let view = self.sponsors_of(team, true)?;
        let refuse = |why: String| Err(WorldError::InvalidOffer(why));
        let ends = view.deals.iter().find(|d| d.space == space).expect("a club has all three").until;
        if ends > view.season {
            return refuse(format!("your {} deal runs until June {}", space.name(), ends + 1));
        }
        if view.offers.is_empty() {
            return refuse("sponsors make their offers on 1 June".into());
        }
        if !view.offers.iter().any(|o| o.deal.space == space && o.offer == number) {
            return refuse(format!("there is no offer {number} for the {}", space.name()));
        }
        let choice = Choice { at: self.now, team, season: view.season + 1, space, offer: number - 1 };
        let said = &mut self.matchday.as_mut().expect("a career").sponsors;
        said.retain(|c| (c.team, c.season, c.space) != (team, choice.season, space));
        said.push(choice);
        Ok(())
    }
}

fn invoice_of(club: u32, deal: &Deal, start: NaiveDate) -> String {
    deals::invoice_key(club, deal.space, start)
}

/// What a sponsor owes a club from `day`.
fn owed(club: u32, deal: &Deal, key: String, counter: u16, amount: Pence, day: NaiveDate, memo: String) -> Raise {
    Raise {
        key,
        club,
        side: Side::Receivable,
        kind: Kind::Sponsorship,
        account: 1100,
        party: deals::party(deal.sponsor),
        counter,
        amount,
        effective: day,
        due: day + Days::new(deals::TERMS_DAYS),
        reason: Reason::Receipt,
        memo,
    }
}

#[cfg(test)]
mod tests;
