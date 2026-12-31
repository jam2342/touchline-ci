//! The academies in a career (spec 09 §5.1-§5.8, `planning/m7-youth-plan.md`), under the
//! youth rule: every club's year groups, what they have grown into, the two reviews a year
//! and the July when the chosen turn professional.
//!
//! The save keeps the manager's orders and, once a boy has signed, what it keeps of any
//! player who joined. The rest is worked out when it is wanted. A boy is his id
//! (`youth::build`) grown with spec 04's model from the July he came in, and who was kept
//! at a review follows from what his club knew that Monday.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::NaiveDate;
use rayon::prelude::*;
use serde::Serialize;

use super::approve::{Ask, Desk};
use super::wages::Standings;
use super::{World, WorldError};
use crate::attributes::{SeededPlayer, tech};
use crate::contract::{self, Contract, SUB_CONTRACT};
use crate::development::{self, Noise, Quality, Week};
use crate::finance::approval::{Answer, Because, Deal, Source};
use crate::finance::money::Pence;
use crate::finance::works::Site;
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::scouting::{POINT, Peak, View};
use crate::staff;
use crate::v2::skills::BASE_SPREAD;
use crate::youth::{self, Build, Category, Order, Step};
use crate::{PersonId, Player, Position, RuleId, SimInstant, TeamId};

/// Boys' hidden records are drawn at one age, from which a generated player has all his
/// headroom (`hidden::headroom`).
pub(super) const DRAWN_AT: f64 = 17.0;
/// The display ability his attributes are generated about before his own level is put in.
const ABOUT: u8 = 10;
/// The least of his fair wage a boy signs for if the board will not pay it all (*prior*).
const TAKES: f64 = 0.5;
/// A released boy goes on looking for a club if he would walk into the weakest first team
/// here: this many points above its level (**fitted** with `youth::START`, for squads as
/// large as they were). The rest leave the professional game.
const FINDS_A_CLUB: f64 = 0.5;
/// The same under development model 3, with `youth::START_3`: about eight a year, as it was.
const FINDS_A_CLUB_3: f64 = 1.5;
/// A club signs one if he looks as good as a man it would sign from outside: this many
/// points below its own first team at the least (`contract::OUTSIDE_LEVEL_5`).
pub(super) const WANTED: f64 = 2.1;

/// A boy at an academy.
#[derive(Clone, Copy, Debug)]
struct Boy {
    person: PersonId,
    team: TeamId,
    season: u16,
    group: usize,
    build: Build,
}

/// What he has grown into: his record and his level in points, which can be under the
/// scale's 1.
#[derive(Clone, Debug)]
struct Grown {
    record: SeededPlayer,
    level: f64,
}

/// A boy at a review, or as one would find him now.
#[derive(Clone, Debug)]
struct Case {
    boy: Boy,
    grown: Grown,
    view: View,
    chance: f64,
    advice: Step,
    why: String,
    order: Option<Step>,
    /// What happens to him.
    step: Step,
}

/// Every club's academy, and where the clubs stood when each year came in.
pub(super) struct Academies<'a> {
    world: &'a World,
    clubs: BTreeMap<TeamId, Club>,
    standings: BTreeMap<u16, Arc<Standings>>,
    opened: SimInstant,
    /// What is usual among each club's staff, with the staff rule.
    usual: BTreeMap<TeamId, f64>,
    /// Each academy's category from the first season on which it changed.
    categories: BTreeMap<u16, BTreeMap<TeamId, Category>>,
    /// What its buildings add to growth, by month, with the facilities rule.
    teaching: BTreeMap<NaiveDate, BTreeMap<TeamId, f64>>,
}

struct Club {
    shape: [usize; 4],
}

/// The academy of one club (`World::youth`).
#[derive(Clone, Debug, Serialize)]
pub struct YouthView {
    pub club: String,
    pub category: u8,
    /// Coaching hours a week, for the under-16s and for scholars.
    pub hours: (f64, f64),
    pub head: Option<String>,
    /// Scholarships for each year.
    pub places: usize,
    /// Boys his own club sees every day are known better than a rival's.
    pub ours: bool,
    /// When the under-16s hear about scholarships, and the older ones about contracts.
    pub winter: SimInstant,
    pub summer: SimInstant,
    pub boys: Vec<YouthRow>,
    /// Next July's year, from January, at one's own club.
    pub coming: Option<ComingView>,
}

/// What a club's recruiters say of the year that comes in next July: the usual one, and
/// what they have seen, with an error that is as large as they say.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct ComingView {
    pub joins: SimInstant,
    pub boys: u8,
    /// How good the year is against a usual one here, in points of the 1-20 scale.
    pub year: View,
    /// The boy they talk about most, and how much better he is than the usual one.
    pub position: Position,
    #[serde(with = "crate::finance::date")]
    pub born: NaiveDate,
    pub best: View,
}

#[derive(Clone, Debug, Serialize)]
pub struct YouthRow {
    pub person: PersonId,
    pub name: String,
    /// 16, 17 or 18: the year group he plays for this season.
    pub under: u8,
    pub position: Position,
    pub nation: &'static str,
    #[serde(with = "crate::finance::date")]
    pub born: NaiveDate,
    /// What is known of his level now, on the 1-20 scale, and of his best to come.
    pub level: View,
    pub peak: Peak,
    /// The chance he becomes good enough for this first team.
    pub chance: f64,
    /// When he is next decided about; `None` for an under-16 already kept.
    pub review: Option<SimInstant>,
    /// What the head of academy would do as things stand, and why.
    pub advice: Option<Step>,
    pub why: String,
    /// What the manager has said.
    pub order: Option<Step>,
}

/// What came of July's contracts, for the diagnostics.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Signed {
    pub joined: usize,
    pub released: usize,
}

fn position(group: usize) -> Position {
    [Position::Goalkeeper, Position::Defender, Position::Midfielder, Position::Forward][group]
}

fn name_of(group: usize) -> &'static str {
    ["goalkeepers", "defenders", "midfielders", "forwards"][group]
}

fn just_before(t: SimInstant) -> SimInstant {
    SimInstant::from_seconds(t.seconds() - 1)
}

/// The first Monday tick after `t` and the last by `until`.
fn weeks(t: SimInstant, until: SimInstant) -> std::ops::RangeInclusive<i64> {
    super::develop::monday_index(t) + 1..=super::develop::monday_index(until)
}

impl World {
    /// The youth rule: when it took effect, and its model.
    pub fn youth_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Youth { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Give every club an academy of named boys from the start of a new career. They sign
    /// contracts and grow, so it needs both of those.
    pub fn enable_youth(&mut self) -> Result<(), WorldError> {
        if self.youth_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::InvalidSeed(why.into()));
        if self.contracts_rule().is_none_or(|(_, model)| model < 5) || self.development().is_none() {
            return refuse("academies need contracts and development (--contracts --development)");
        }
        if !self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played.is_empty() {
            return refuse("academies can only be switched on for a new career");
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Youth { model: youth::MODEL },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// Whether `person` came through one of this career's academies.
    pub(super) fn academy_boy(&self, person: PersonId) -> bool {
        contract::joined_from_outside(person) == Some(false) && self.youth_rule().is_some()
    }

    /// How old an academy boy is at `at`.
    pub(super) fn boys_age(&self, person: PersonId, at: SimInstant) -> f64 {
        youth::age(youth::born(&self.rng, person), at)
    }

    /// The clubs in the order their academies' categories went by when the career opened: by
    /// division, then by how strong they were.
    fn academy_order(&self) -> Option<Vec<TeamId>> {
        let (opened, _) = self.contracts_rule()?;
        let divisions = self.divisions_by_season();
        let first = divisions.values().next();
        let mut order: Vec<(u8, usize, TeamId)> = self.standings(opened)?.opened().into_iter().enumerate()
            .map(|(k, team)| (first.and_then(|d| d.get(&team)).copied().unwrap_or(u8::MAX), k, team))
            .collect();
        order.sort_unstable();
        Some(order.into_iter().map(|(_, _, team)| team).collect())
    }

    /// The category of `team`'s academy in each season it has been looked at, the opening
    /// one first; nothing in a career without academies.
    pub(super) fn category_history(&self, team: TeamId) -> Vec<(u16, u8)> {
        if self.youth_rule().is_none() {
            return Vec::new();
        }
        let Some(order) = self.academy_order() else { return Vec::new() };
        self.categories(&order, super::season_of(self.now)).into_iter()
            .filter_map(|(season, of)| Some((season, of.get(&team)?.0))).collect()
    }

    /// The academies, for the year groups that came in in `seasons`.
    fn open_academies(&self, seasons: impl IntoIterator<Item = u16>) -> Option<Academies<'_>> {
        self.youth_rule()?;
        let (opened, _) = self.contracts_rule()?;
        let (shapes, _) = self.opening_shapes();
        let order = self.academy_order()?;
        let seasons: BTreeSet<u16> = seasons.into_iter().collect();
        let categories = self.categories(&order, seasons.last().copied().unwrap_or(0));
        let teaching = match (seasons.first(), seasons.last()) {
            (Some(&first), Some(&last)) if self.facilities_rule().is_some() => (0..12 * (u32::from(last - first) + 3))
                .map(|k| youth::first_of_july(first).to_london().date() + chrono::Months::new(k))
                .map(|month| (month, self.facility_effects(Site::Academy, month)))
                .collect(),
            _ => BTreeMap::new(),
        };
        let clubs = order.into_iter().filter_map(|team| Some((team, Club { shape: *shapes.get(&team)? }))).collect();
        // Where the clubs stood at the end of the season before: the new one's divisions may
        // not be drawn yet, and must not change a year already in.
        let standings = seasons.into_iter()
            .filter_map(|season| Some((season, self.standings(just_before(youth::first_of_july(season)).max(opened))?)))
            .collect();
        Some(Academies { world: self, clubs, standings, opened, usual: self.academies(), categories, teaching })
    }

    /// The academies `players` came through, for `Academies::record`.
    pub(super) fn academies_of<'p>(&self, players: impl Iterator<Item = &'p Player>) -> Option<Academies<'_>> {
        self.youth_rule()?;
        let seasons: BTreeSet<u16> = players.filter(|p| self.academy_boy(p.id)).map(|p| youth::came_in(p.id)).collect();
        if seasons.is_empty() { None } else { self.open_academies(seasons) }
    }

    /// July's contracts at `at`: the boys chosen in May sign, if their boards will pay, and
    /// the others leave. One of those who is good enough for some club here is a free
    /// agent; the rest give up the professional game.
    pub(super) fn sign_scholars(&mut self, at: SimInstant, desk: &mut Option<Desk>) -> Result<Signed, WorldError> {
        let season = super::season_of(at) - 1;
        let academies = self.open_academies([season - 2, season - 1]).ok_or(WorldError::NoMatchday)?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let review = youth::summer(season);
        let teams: Vec<TeamId> = academies.clubs.keys().copied().collect();
        // Each club decides from its own boys and squad, so they are worked out side by side.
        let decided: Vec<Vec<(Case, Grown)>> = teams.par_iter().map(|&team| {
            academies.summer(team, season, review).into_iter()
                .filter(|case| case.step != Step::Extend)
                .map(|case| {
                    let grown = academies.grow(&case.boy, at).on_the_scale();
                    (case, grown)
                })
                .collect()
        }).collect();
        let standings = self.standings(at).expect("academies need contracts model 5");
        let weakest = academies.clubs.keys().map(|&team| standings.level(team)).fold(f64::MAX, f64::min);
        let finds = if self.development_model() >= 3 { FINDS_A_CLUB_3 } else { FINDS_A_CLUB };
        let mut heads: BTreeMap<TeamId, [usize; 4]> = BTreeMap::new();
        for p in state.players.values() {
            heads.entry(p.team).or_default()[p.position as usize] += 1;
        }
        let mut namer = self.namer();
        let (mut players, mut deals, mut free) = (Vec::new(), Vec::new(), Vec::new());
        for (case, grown) in decided.into_iter().flatten() {
            let (boy, team) = (case.boy, case.boy.team);
            let age = youth::age(boy.build.born, at);
            let view = academies.view(&boy, &grown, at, true);
            let estimate = crate::engine::display(view.mean);
            let player = || Player {
                id: boy.person,
                team,
                name: String::new(),
                position: position(boy.group),
                estimate,
                estimated_at: at,
                ability: crate::engine::display(grown.level),
                seeded: None,
                origin: None,
                joined: Some(crate::Joined { at, ability: crate::engine::display(grown.level), estimate }),
            };
            if case.step == Step::Offer {
                let z = crate::hidden::normal(self.rng.stream(SUB_CONTRACT, boy.person.0, 0, contract::JOIN_WAGE), 0);
                let fair = contract::weekly(52.0 * standings.wage(team, contract::score(estimate, age, z)));
                let expires = contract::expiry(at, 3);
                let squad = heads.entry(team).or_default();
                let short = squad[0] < 2 || squad[1..].iter().sum::<usize>() < 14;
                let mut ask = Ask { team, person: boy.person, was: 0, weekly: fair, until: expires };
                // Without a board to ask, one the academy would not have kept has to fit under
                // the club's payroll ceiling like any signing.
                let fits = desk.is_some() || case.advice == Step::Offer
                    || self.payroll(team, at) + deals.iter().filter(|d: &&Contract| d.team == team).map(|d| f64::from(d.weekly)).sum::<f64>()
                        + f64::from(fair) <= self.ceiling(team, at);
                if fits && self.board_signs(desk, &mut ask, case.advice == Step::Offer, short)? {
                    squad[boy.group] += 1;
                    players.push((player(), boy.season));
                    deals.push(Contract { person: boy.person, team, signed: at, expires, weekly: ask.weekly });
                    continue;
                }
                // Turned down, a boy of 17 still has a year of his scholarship.
                if boy.season + 2 == season + 1 {
                    continue;
                }
            }
            if age >= 17.0 && view.mean >= weakest + finds {
                players.push((player(), boy.season));
                free.push(boy.person);
            }
        }
        let names: Vec<String> = players.iter()
            .map(|(p, season)| namer.signs(p.id.0, self.boys_name(p.id, *season), self.came_from(p.id)))
            .collect();
        let signed = Signed { joined: deals.len(), released: free.len() };
        let state = self.matchday.as_mut().expect("checked");
        for ((mut player, _), name) in players.into_iter().zip(names) {
            player.name = name;
            state.players.insert(player.id, player);
        }
        state.contracts.extend(deals);
        for person in free {
            state.move_player(person, TeamId::NONE, at)?;
        }
        Ok(signed)
    }

    /// What `team`'s players are paid a week at `at`.
    fn payroll(&self, team: TeamId, at: SimInstant) -> f64 {
        self.matchday.iter().flat_map(|state| state.players.values())
            .filter(|p| p.team == team)
            .filter_map(|p| self.contract_at(p.id, at).filter(|c| c.team == team))
            .map(|c| f64::from(c.weekly))
            .sum()
    }

    /// Whether the board pays for a boy's first contract, at `ask.weekly` or what it cuts it
    /// to. The two it signs in a usual year are `planned` for, so they need the cash but no
    /// room in the wage budget. A bar on new signings does not reach a club's own academy,
    /// and a club short of a side signs him anyway.
    fn board_signs(&self, desk: &mut Option<Desk>, ask: &mut Ask, planned: bool, short: bool) -> Result<bool, WorldError> {
        let Some(desk) = desk else { return Ok(true) };
        let source = match desk.test(self, ask)? {
            Ok(source) => source,
            Err(Because::Banned { .. } | Because::Embargo { .. } | Because::Administration) => Source::Nothing,
            Err(Because::Budget { .. }) if planned => Source::Nothing,
            Err(because) => {
                let to = desk.most(self, ask)?;
                if f64::from(to) >= TAKES * f64::from(ask.weekly) {
                    desk.rule(ask, Deal::Graduate, because, Answer::Cut { to: Pence::new(i64::from(to) * 100) });
                    ask.weekly = to;
                    desk.test(self, ask)?.unwrap_or(Source::Nothing)
                } else {
                    desk.rule(ask, Deal::Graduate, because, if short { Answer::Emergency } else { Answer::Refused });
                    if !short {
                        return Ok(false);
                    }
                    Source::Nothing
                }
            }
        };
        desk.take(self, ask, source)?;
        Ok(true)
    }

    /// A boy's name: free of everyone who was a professional here when he came in, so it is
    /// the same whenever it is asked for.
    fn boys_name(&self, person: PersonId, season: u16) -> String {
        self.year_names(contract::first_club(person), season, youth::place_of(person) + 1).pop().expect("his own")
    }

    /// The name of a boy who never signed, for what is still said of him.
    pub fn academy_name(&self, person: PersonId) -> Option<String> {
        self.academy_boy(person).then(|| self.boys_name(person, youth::came_in(person)))
    }

    fn year_names(&self, team: TeamId, season: u16, boys: u8) -> Vec<String> {
        let july = youth::first_of_july(season);
        let taken = self.matchday.iter().flat_map(|state| state.players.values())
            .filter(|p| p.joined.is_none_or(|joined| joined.at < july))
            .map(|p| p.name.clone());
        let mut names = crate::names::NameGenerator::excluding(&self.rng, self.home(), taken).with_double(true);
        (0..boys).map(|k| youth::boy_id(season, team, k)).map(|id| names.name_at(id.0, self.came_from(id))).collect()
    }

    /// The academy of `club` (the manager's own without one), as it is known to him now.
    pub fn youth(&self, club: Option<&str>) -> Result<YouthView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let managed = self.managed_club();
        let team = match club {
            Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code)).map(|c| c.id)
                .ok_or_else(|| WorldError::InvalidOffer(format!("no club {code} in this world")))?,
            None => self.managed_now()?,
        };
        let now = self.now;
        let season = super::season_of(now);
        let academies = self.youth_open(season)?;
        let own = academies.clubs.contains_key(&team).then(|| academies.category(team, season))
            .ok_or_else(|| WorldError::InvalidOffer("that club's academy is not in this world".into()))?;
        let ours = managed == Some(team);
        let (winter, summer) = (own.winter(season), youth::summer(season));
        let level = academies.level(team, season);
        let model = self.development_model();
        let mut scholars = academies.summer(team, season, now.min(summer));
        let mut boys = Vec::new();
        for (years, under) in [(0, 16), (1, 17), (2, 18)] {
            let came = season - years;
            let mut cases = match years {
                0 => academies.winter(team, came, now.min(winter)),
                _ => scholars.extract_if(.., |c| c.boy.season == came).collect(),
            };
            if !ours {
                // The order would tell what their own coaches think.
                cases.sort_by_key(|c| c.boy.person);
            }
            let names = self.year_names(team, came, academies.category(team, came).intake());
            for case in cases {
                // Told in winter that he is not staying, or gone in summer.
                let review = if years == 0 { winter } else { summer };
                let past = now >= review;
                if past && case.step == Step::Release {
                    continue;
                }
                let grown = if past { academies.grow(&case.boy, now) } else { case.grown.clone() };
                let level_now = academies.view(&case.boy, &grown, now, ours);
                let age = youth::age(case.boy.build.born, now);
                let done = match (past, years, case.step) {
                    (false, _, _) => None,
                    (true, 0, _) => Some("has his scholarship from July"),
                    (true, _, Step::Offer) => Some("signs a professional contract on 1 July"),
                    (true, ..) => Some("stays for the second year of his scholarship"),
                };
                boys.push(YouthRow {
                    person: case.boy.person,
                    name: names[usize::from(youth::place_of(case.boy.person))].clone(),
                    under,
                    position: position(case.boy.group),
                    nation: self.boys_nation(case.boy.person),
                    born: case.boy.build.born,
                    level: level_now,
                    peak: youth::peak(model, level_now, age, academies.usual_now(case.boy.season, now)),
                    chance: youth::chance(model, level_now, age, academies.usual_now(case.boy.season, now), level),
                    review: (!past).then_some(review),
                    advice: (ours && !past).then_some(case.advice),
                    why: match done {
                        Some(done) => done.into(),
                        None if ours => case.why,
                        None => String::new(),
                    },
                    order: case.order.filter(|_| ours && !past),
                });
            }
        }
        Ok(YouthView {
            club: state.clubs[&team].code.clone(),
            category: own.0,
            hours: own.hours(),
            head: self.head_of_academy(team),
            places: own.places(),
            ours,
            winter,
            summer,
            boys,
            coming: ours.then(|| academies.coming(team, now)).flatten(),
        })
    }

    fn youth_open(&self, season: u16) -> Result<Academies<'_>, WorldError> {
        self.open_academies(season - 2..=season)
            .ok_or_else(|| WorldError::InvalidOffer("this career has no academies (new ... --youth)".into()))
    }

    fn boys_nation(&self, person: PersonId) -> &'static str {
        crate::names::nation(&self.rng, self.home(), person.0, self.came_from(person))
    }

    /// The manager's word on a boy of his academy, for the next review.
    pub fn order_youth(&mut self, person: PersonId, step: Step) -> Result<(), WorldError> {
        let team = self.managed_now()?;
        let season = super::season_of(self.now);
        let refuse = |why: String| Err(WorldError::InvalidOffer(why));
        if contract::joined_from_outside(person) != Some(false) || contract::first_club(person) != team {
            self.youth_open(season)?;
            return refuse("he is not at your academy (`youth show`)".into());
        }
        let came = youth::came_in(person);
        let (row, orders) = {
            let academies = self.youth_open(season)?;
            let view = self.youth(None)?;
            let Some(row) = view.boys.iter().find(|b| b.person == person).cloned() else {
                return refuse("he is not at your academy (`youth show`)".into());
            };
            let offered = view.boys.iter()
                .filter(|b| b.under == 16 && b.person != person && b.order == Some(Step::Offer))
                .count();
            (row, (offered, academies.category(team, season).places()))
        };
        if row.review.is_none() {
            return refuse(format!("{} {}; the review is over", row.name, row.why));
        }
        match (row.under, step) {
            (16, Step::Extend) => return refuse("an under-16 is offered a scholarship or released".into()),
            (16, Step::Offer) if orders.0 >= orders.1 => {
                return refuse(format!("you have {} scholarships a year and have offered them all", orders.1));
            }
            (18, Step::Extend) => return refuse("a scholarship is two years: offer him a contract or release him".into()),
            (17, Step::Offer) if self.boys_age(person, youth::first_of_july(season + 1)) < 17.0 => {
                return refuse(format!("{} is not 17 by 1 July, so he cannot sign professional terms yet", row.name));
            }
            _ => {}
        }
        // The review before this one, whose word stands.
        let winter = self.youth_open(season)?.category(team, came).winter(came);
        let last = if came == season { youth::first_of_july(season) } else { youth::summer(season - 1).max(winter) };
        let order = Order { at: self.now, person, step };
        let orders = &mut self.matchday.as_mut().expect("a career").youth;
        // A second thought replaces the first, so one word is kept for each review.
        orders.retain(|o| !(o.person == person && last <= o.at));
        orders.push(order);
        Ok(())
    }
}

impl Grown {
    /// The scale stops at 1. A boy below it joins at 1 with as much still to come, as a
    /// generated graduate does.
    fn on_the_scale(mut self) -> Grown {
        if self.level < 1.0 {
            raise(&mut self.record, (1.0 - self.level) / POINT * BASE_SPREAD, 0.0);
            self.level = 1.0;
        }
        self
    }
}

/// Move a generated record `by` attribute z, and its ceilings `more` beyond that. A long
/// throw is a knack, which level does not touch (`v2::skills::generate`).
fn raise(record: &mut SeededPlayer, by: f64, more: f64) {
    fn all<const N: usize>(values: &mut [f64; N], growth: &mut crate::hidden::Growth<N>, by: f64, more: f64, but: Option<usize>) {
        for k in (0..N).filter(|&k| Some(k) != but) {
            values[k] += by;
            growth.limits[k] = (growth.limits[k] + by + more).max(values[k]);
        }
        growth.ceiling += by + more;
    }
    let a = &mut record.attributes;
    let hidden = record.simulated.as_deref_mut().expect("a boy has a hidden record");
    all(&mut a.tech, &mut hidden.technical, by, more, Some(tech::LONG_THROW));
    all(&mut a.mental, &mut hidden.mental, by, more, None);
    all(&mut a.phys, &mut hidden.physical, by, more, None);
    if let (Some(gk), Some(growth)) = (&mut a.gk, &mut hidden.keeping) {
        all(gk, growth, by, more, None);
    }
}

/// Years from the July a year group came in to `at`.
fn years_since(season: u16, at: SimInstant) -> f64 {
    (at.seconds() - youth::first_of_july(season).seconds()) as f64 / (365.25 * 86_400.0)
}

impl Academies<'_> {
    /// The record of an academy boy who turned professional on `player.joined`, as he was
    /// that day.
    pub(super) fn record(&self, player: &Player) -> Option<SeededPlayer> {
        let joined = player.joined.filter(|_| contract::joined_from_outside(player.id) == Some(false))?;
        let boy = self.boy(contract::first_club(player.id), youth::came_in(player.id), youth::place_of(player.id))?;
        Some(self.grow(&boy, joined.at).on_the_scale().record)
    }

    /// The category `team`'s academy had when the year of `season` came in. A year keeps the
    /// places, hours and dates it came in on.
    fn category(&self, team: TeamId, season: u16) -> Category {
        self.categories.range(..=season).next_back().and_then(|(_, of)| of.get(&team)).copied().unwrap_or(Category(4))
    }

    fn boy(&self, team: TeamId, season: u16, place: u8) -> Option<Boy> {
        let club = self.clubs.get(&team)?;
        let person = youth::boy_id(season, team, place);
        let rng = &self.world.rng;
        Some(Boy { person, team, season, group: youth::group(rng, person, &club.shape), build: youth::build(rng, person) })
    }

    /// The level of the club's first team as its academy knew it in the July of `season`.
    fn level(&self, team: TeamId, season: u16) -> f64 {
        self.standings[&season].level(team)
    }

    /// How far the head of the academy at `at` is from the usual man, in z.
    fn head(&self, team: TeamId, at: SimInstant) -> f64 {
        self.usual.get(&team).map_or(0.0, |&usual| self.world.academy_head(team, usual, self.opened, at.max(self.opened)))
    }

    /// What the academy's buildings add to growth at `at`.
    fn buildings(&self, team: TeamId, at: SimInstant) -> f64 {
        let month = super::facilities::month(at);
        self.teaching.get(&month).and_then(|of| of.get(&team)).copied().unwrap_or(0.0)
    }

    /// The level the boys of a year start about, in points, as anyone can work it out.
    fn start(&self, boy: &Boy) -> f64 {
        self.level(boy.team, boy.season) + POINT * (youth::intake(self.world.development_model()).0 + self.category(boy.team, boy.season).reach())
            + youth::evened(self.clubs.len())
    }

    /// The level the usual boy of a year starts at, over all the academies.
    fn usual_start(&self, season: u16, model: u8) -> f64 {
        let levels = self.clubs.keys().map(|&team| self.level(team, season));
        levels.sum::<f64>() / self.clubs.len().max(1) as f64 + POINT * youth::intake(model).0 + youth::evened(self.clubs.len())
    }

    /// The level of the usual boy of a year at `at`, over all the academies.
    fn usual_now(&self, season: u16, at: SimInstant) -> f64 {
        let model = self.world.development_model();
        youth::usual(model, self.usual_start(season, model), years_since(season, at)).value
    }

    /// The boy at `until`: spec 04's weekly development from the July he came in, with his
    /// academy's training and youth football.
    fn grow(&self, boy: &Boy, until: SimInstant) -> Grown {
        let world = self.world;
        let joined = youth::first_of_july(boy.season);
        let seed = Player {
            id: boy.person,
            team: boy.team,
            name: String::new(),
            position: position(boy.group),
            estimate: ABOUT,
            estimated_at: joined,
            ability: ABOUT,
            seeded: None,
            origin: None,
            joined: None,
        };
        let model = world.development_model();
        let mut record = world.generated_record(&seed, DRAWN_AT);
        let coach = |at| staff::growth(self.head(boy.team, at));
        let level = self.start(boy)
            + POINT * (boy.build.now() + youth::year(&world.rng, boy.team, boy.season) + youth::RECRUITS * coach(joined));
        let slope = BASE_SPREAD / POINT;
        raise(
            &mut record,
            (level - f64::from(ABOUT)) * slope,
            youth::intake(model).1 * slope - boy.build.ahead() * BASE_SPREAD
                - development::Params::of(model).regress * (level - self.usual_start(boy.season, model)) * slope,
        );
        let hidden = record.simulated.as_deref_mut().expect("just drawn");
        hidden.maturation = boy.build.maturation;
        let before = development::ability(&record.attributes);
        let category = self.category(boy.team, boy.season);
        let (mut quality, mut factor) = (Quality::uniform(super::develop::QUALITY), (u32::MAX, 1.0));
        for k in weeks(joined, until) {
            let at = super::develop::monday(k);
            let age = youth::age(boy.build.born, SimInstant::from_seconds(at.seconds() + 7 * 43_200));
            let year = u32::from(super::season_of(at).saturating_sub(boy.season));
            // The head of the academy is looked up once a month.
            if k % 4 == 0 || factor.0 != year {
                // The buildings come last: the older careers' product must round as it did.
                let taught = super::develop::QUALITY * category.training(year > 0) * (1.0 + youth::TEACHES * coach(at));
                quality = Quality::uniform(taught * (1.0 + self.buildings(boy.team, at)));
            }
            if factor.0 != year {
                factor = (year, development::season_factor(world.seed, boy.person, year, age));
            }
            let week = Week { age, quality, exposure: youth::YOUTH_FOOTBALL, season: factor.1, severe_injuries: 0 };
            let hidden = record.simulated.as_deref().expect("just drawn");
            development::develop(model, hidden, &mut record.attributes, record.primary, &week, Noise::Seeded {
                seed: world.seed, person: boy.person, week: u64::try_from(k).unwrap_or(0),
            });
        }
        let level = level + (development::ability(&record.attributes) - before) / slope;
        Grown { record, level }
    }

    /// What is known at `at` of the year that comes in next July (`ComingView`): nothing
    /// before January.
    fn coming(&self, team: TeamId, at: SimInstant) -> Option<ComingView> {
        let rng = &self.world.rng;
        let season = super::season_of(at) + 1;
        let joins = youth::first_of_july(season);
        let error = youth::word_error(joins.seconds() - at.seconds())?;
        self.clubs.get(&team)?;
        let boys = self.category(team, season).intake();
        let year = youth::year(rng, team, season);
        let all: Vec<Boy> = (0..boys).filter_map(|k| self.boy(team, season, k)).collect();
        // Each boy against the usual one at 15, as the recruiters see him.
        let level = |boy: &Boy| POINT * (boy.build.now() + year);
        let mean = all.iter().map(level).sum::<f64>() / all.len() as f64;
        let (best, view) = all.iter().map(|boy| (boy, youth::word(self.world.development_model(), rng, boy.person, level(boy), error)))
            .max_by(|a, b| a.1.mean.total_cmp(&b.1.mean))?;
        Some(ComingView {
            joins,
            boys,
            year: youth::word_on_year(self.world.development_model(), rng, team, season, mean, boys, error),
            position: position(best.group),
            born: best.build.born,
            best: view,
        })
    }

    fn view(&self, boy: &Boy, grown: &Grown, at: SimInstant, ours: bool) -> View {
        let usual = youth::usual(self.world.development_model(), self.start(boy), years_since(boy.season, at));
        youth::view(&self.world.rng, boy.person, grown.level, youth::age(boy.build.born, at), usual, ours)
    }

    /// The boy as his club sees him at `at`, with no advice yet.
    fn case(&self, boy: Boy, at: SimInstant) -> Case {
        let grown = self.grow(&boy, at);
        let age = youth::age(boy.build.born, at);
        let view = self.view(&boy, &grown, at, true);
        let usual = self.usual_now(boy.season, at);
        let chance = youth::chance(self.world.development_model(), view, age, usual, self.level(boy.team, boy.season));
        Case { boy, grown, view, chance, advice: Step::Release, why: String::new(), order: None, step: Step::Release }
    }

    /// The manager's last word on `person` after `from` and by `until`, if he had the club.
    fn order(&self, team: TeamId, person: PersonId, from: SimInstant, until: SimInstant) -> Option<Step> {
        let state = self.world.matchday.as_ref()?;
        if state.managed_at(until) != Some(team) {
            return None;
        }
        let from = from.max(state.spell_start(until));
        state.youth.iter().rev().find(|o| o.person == person && from <= o.at && o.at <= until).map(|o| o.step)
    }

    /// The under-16s of `season` as the review of `at` finds them: the best goalkeeper and
    /// the best of the others get the scholarships.
    fn winter(&self, team: TeamId, season: u16, at: SimInstant) -> Vec<Case> {
        if !self.clubs.contains_key(&team) {
            return Vec::new();
        }
        let category = self.category(team, season);
        let places = category.places();
        let mut cases: Vec<Case> = (0..category.intake())
            .filter_map(|k| self.boy(team, season, k))
            .map(|boy| self.case(boy, at))
            .collect();
        cases.sort_by(best_first);
        if let Some(keeper) = cases.iter().position(|c| c.boy.group == 0) {
            let keeper = cases.remove(keeper);
            cases.insert(0, keeper);
        }
        for (k, case) in cases.iter_mut().enumerate() {
            let odds = percent(case.chance);
            (case.advice, case.why) = if case.boy.group == 0 {
                (Step::Offer, format!("the year's goalkeeper: {odds} to be good enough"))
            } else if k < places {
                (Step::Offer, format!("one of the best {places} of his year: {odds} to be good enough"))
            } else {
                (Step::Release, format!("{places} scholarships a year, and others look better: {odds} to be good enough"))
            };
            case.order = self.order(team, case.boy.person, youth::first_of_july(season), at);
        }
        // The manager's offers come first, then the advice as far as there are places.
        let mut left = places - cases.iter().filter(|c| c.order == Some(Step::Offer)).count().min(places);
        for case in &mut cases {
            case.step = match case.order {
                Some(step) => step,
                None if case.advice == Step::Offer && left > 0 => {
                    left -= 1;
                    Step::Offer
                }
                None => Step::Release,
            };
        }
        cases
    }

    /// The scholars of the year that came in in `season` who are still there for the review
    /// of season `review`.
    fn scholars(&self, team: TeamId, season: u16, review: u16) -> Vec<Boy> {
        let mut boys: Vec<Boy> = self.winter(team, season, self.category(team, season).winter(season)).into_iter()
            .filter(|case| case.step == Step::Offer)
            .map(|case| case.boy)
            .collect();
        if review == season + 1 {
            return boys;
        }
        let last = youth::summer(season + 1);
        if last < self.opened {
            // Before the career the best of a year had already signed.
            let best = boys.iter().filter(|boy| self.of_age(boy, season + 2)).map(|&boy| self.case(boy, last))
                .min_by(best_first).map(|c| c.boy.person);
            boys.retain(|boy| Some(boy.person) != best);
            return boys;
        }
        let state = self.world.matchday.as_ref().expect("a career");
        let july = youth::first_of_july(season + 2);
        boys.retain(|boy| {
            state.players.get(&boy.person).and_then(|p| p.joined).is_none_or(|joined| joined.at > july)
                && self.order(team, boy.person, self.category(team, season).winter(season), last) != Some(Step::Release)
        });
        boys
    }

    /// Whether he is 17, and can sign professional terms, on the 1 July that starts `season`.
    fn of_age(&self, boy: &Boy, season: u16) -> bool {
        youth::age(boy.build.born, youth::first_of_july(season)) >= 17.0
    }

    /// The scholars of both years as the summer review of `season` finds them at `at`: two
    /// professional contracts a club, for the best of them and where the squad will be
    /// shortest.
    fn summer(&self, team: TeamId, season: u16, at: SimInstant) -> Vec<Case> {
        let Some(club) = self.clubs.get(&team) else { return Vec::new() };
        let mut cases: Vec<Case> = [season - 1, season - 2].into_iter()
            .flat_map(|came| self.scholars(team, came, season))
            .map(|boy| self.case(boy, at))
            .collect();
        cases.sort_by(best_first);
        let mut counts = self.world.staying(team, at, youth::first_of_july(season + 1));
        let mut chosen: BTreeSet<PersonId> = BTreeSet::new();
        for case in &mut cases {
            let second = case.boy.season + 2 == season;
            let odds = percent(case.chance);
            (case.advice, case.why) = if second {
                (Step::Release, format!("two contracts a year, and others come first: {odds} to be good enough"))
            } else if self.of_age(&case.boy, season + 1) {
                (Step::Extend, format!("a second year of his scholarship to come: {odds} to be good enough"))
            } else {
                (Step::Extend, format!("not 17 by 1 July: {odds} to be good enough"))
            };
            case.order = self.order(team, case.boy.person, youth::summer(season - 1), at);
        }
        for turn in 0..contract::YOUTH_INTAKE {
            let free = |case: &&Case| !chosen.contains(&case.boy.person) && self.of_age(&case.boy, season + 1);
            let gap = |g: usize| club.shape[g].saturating_sub(counts[g]);
            // The best of them signs whatever he plays; the squad's needs choose the next.
            let short = (0..4).filter(|&g| turn > 0 && gap(g) > 0 && cases.iter().filter(free).any(|c| c.boy.group == g))
                .max_by_key(|&g| (gap(g), std::cmp::Reverse(g)));
            // Best first, so the first who fits is the pick.
            let Some(pick) = cases.iter().filter(free).find(|c| short.is_none_or(|g| c.boy.group == g)) else { break };
            let (person, odds) = (pick.boy.person, percent(pick.chance));
            let why = match short {
                Some(g) => format!("the squad will be {} {} short: {odds} to be good enough", gap(g), name_of(g)),
                None => format!("the best of the scholars: {odds} to be good enough"),
            };
            counts[pick.boy.group] += 1;
            chosen.insert(person);
            let case = cases.iter_mut().find(|c| c.boy.person == person).expect("just picked");
            (case.advice, case.why) = (Step::Offer, why);
        }
        for case in &mut cases {
            case.step = case.order.unwrap_or(case.advice);
        }
        cases
    }
}

/// The likeliest to make it first, then by what is thought of him and his id.
fn best_first(a: &Case, b: &Case) -> std::cmp::Ordering {
    b.chance.total_cmp(&a.chance).then(b.view.mean.total_cmp(&a.view.mean)).then(a.boy.person.cmp(&b.boy.person))
}

fn percent(chance: f64) -> String {
    if chance < 0.005 { "under 1%".into() } else { format!("{:.0}%", 100.0 * chance) }
}

impl World {
    /// How many of `team`'s players at `at` it will still have at `july`, by position group:
    /// those whose contracts run on, with its own men out on loan and without the ones it
    /// borrows.
    fn staying(&self, team: TeamId, at: SimInstant, july: SimInstant) -> [usize; 4] {
        let state = self.matchday.as_ref().expect("a career");
        let day = at.to_london().date();
        let lent: BTreeMap<PersonId, TeamId> = self.books().into_iter().flat_map(|books| books.lent())
            .filter(|l| l.loan.from <= day && l.loan.back > day && l.ended.is_none_or(|ended| ended > day))
            .map(|l| (PersonId(l.loan.person), TeamId(u64::from(l.loan.parent))))
            .collect();
        let teams = state.teams_at(at);
        let mut last: BTreeMap<PersonId, SimInstant> = BTreeMap::new();
        for c in state.contracts.iter().filter(|c| c.team == team && c.signed <= at) {
            let until = last.entry(c.person).or_insert(c.expires);
            *until = (*until).max(c.expires);
        }
        let mut counts = [0; 4];
        for (person, _) in last.into_iter().filter(|&(_, until)| until > july) {
            let home = lent.get(&person).or_else(|| teams.get(&person));
            if home == Some(&team) {
                counts[state.players[&person].position as usize] += 1;
            }
        }
        counts
    }
}

#[cfg(test)]
mod tests;
