//! The clubs' staff in a career (spec 09, `planning/m5-staff-plan.md`), under the staff
//! rule: who holds each post at every club, and the manager's hires. An AI club's staff
//! follow from the seed and its managers, the manager's from his hires too, which are all
//! the save keeps.
//!
//! What the staff change is read by `World::coaching` (growth), `Loads::care` (recovery
//! and injuries), `World::graduates` and the opposition brief. The fitness coach and the
//! medical staff never leave with a manager: whom a board sacks reads the injuries, so a
//! sacking that changed the medical staff would go round in a circle.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use serde::Serialize;

use super::{World, WorldError};
use crate::development::Quality;
use crate::finance::forecast::{Payment, Reservation, Verdict};
use crate::finance::ledger::Period;
use crate::finance::money::Pence;
use crate::finance::works::Site;
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::scouting::View;
use crate::staff::{self, Care, Desk, Hire, Post, Stint};
use crate::{RuleId, SimInstant, TeamId};

/// Staff's names come from their own corner of the name space.
const NAMES: u64 = 0x57AF << 48;
/// How much of a player's growth under this age is the academy's work.
const GROWN: f64 = 21.0;
const HALF: f64 = 0.5;

/// What each club's coaches add to its players' growth.
pub(super) struct Coaching {
    /// The assistant, the goalkeeping coach, the fitness coach and the head of the academy.
    coaches: BTreeMap<TeamId, [f64; 4]>,
    /// The training ground and the academy's buildings (`finance::works`).
    training: BTreeMap<TeamId, f64>,
    academy: BTreeMap<TeamId, f64>,
}

impl Coaching {
    /// The training a player of `team` gets at `age`: the usual, and what the men in the
    /// posts add to it. Up to 21 half of it is the academy's.
    pub(super) fn quality(&self, team: TeamId, age: f64) -> Quality {
        let base = super::develop::QUALITY;
        let [assistant, keeping, fitness, academy] = self.coaches.get(&team).copied().unwrap_or_default();
        let built = |of: &BTreeMap<TeamId, f64>| of.get(&team).copied().unwrap_or(0.0);
        let (ground, academy) = (built(&self.training), academy + built(&self.academy));
        let of = |coach: f64| {
            let coach = coach + ground;
            base * (1.0 + if age < GROWN { (1.0 - HALF) * coach + HALF * academy } else { coach })
        };
        Quality { technical: of(assistant), mental: of(assistant), physical: of(fitness), keeping: of(keeping) }
    }
}

/// The managed club's staff.
#[derive(Clone, Debug, Serialize)]
pub struct StaffView {
    pub club: String,
    pub posts: Vec<StaffRow>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StaffRow {
    pub post: Post,
    pub title: &'static str,
    pub name: String,
    pub since: SimInstant,
    pub until: SimInstant,
    /// How good he is as far as the club knows, and what is usual here.
    pub level: View,
    pub usual: f64,
    pub weekly: u32,
    /// What he is worth against the usual man, in words.
    pub worth: String,
    /// What letting him go tomorrow would cost, in £.
    pub payoff: u32,
}

/// A man looking for work.
#[derive(Clone, Debug, Serialize)]
pub struct CandidateRow {
    #[serde(skip)]
    pub(crate) person: u64,
    pub post: Post,
    pub number: u8,
    pub name: String,
    pub level: View,
    /// What he asks here, in £ a week.
    pub weekly: u32,
    pub worth: String,
    /// Whether he would come to a club of this size.
    pub comes: bool,
    /// The club a former player stopped at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub played: Option<String>,
}

/// What came of a hire.
#[derive(Clone, Debug, serde::Deserialize, Serialize)]
pub struct HireReceipt {
    pub name: String,
    pub post: Post,
    pub from: SimInstant,
    pub until: SimInstant,
    pub weekly: u32,
    /// What the man before him was paid to go, and his name.
    pub payoff: u32,
    pub before: String,
}

impl World {
    /// The staff rule: when it took effect, and its model.
    pub fn staff_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Staff { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Give every club named staff from the start of a new career. They are paid from the
    /// books, and what is usual at a club comes from its opening contracts.
    pub fn enable_staff(&mut self) -> Result<(), WorldError> {
        self.enable_staff_model(staff::MODEL)
    }

    pub(crate) fn enable_staff_model(&mut self, model: u8) -> Result<(), WorldError> {
        if self.staff_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::Finance(why.into()));
        if self.books().is_none() || self.contracts_rule().is_none_or(|(_, model)| model < 5) {
            return refuse("staff are paid from a club's books (--finance)");
        }
        if !self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played.is_empty() {
            return refuse("staff can only be switched on for a new career");
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Staff { model },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// What is usual among each club's staff: by how strong its squad was when the career
    /// opened, all career.
    fn staff_usual(&self) -> BTreeMap<TeamId, f64> {
        let order = self.standings(self.opened()).map(|s| s.opened()).unwrap_or_default();
        let last = order.len().saturating_sub(1).max(1) as f64;
        order.iter().enumerate().map(|(k, &team)| (team, staff::usual(k as f64 / last))).collect()
    }

    /// When each new manager of `team` took charge, as far as the boards' reviews have
    /// run. The manager himself keeps the staff he finds.
    fn newcomers(&self, team: TeamId) -> Vec<SimInstant> {
        let state = self.matchday.as_ref().expect("a career");
        self.managers.as_ref().and_then(|m| m.changes.get(&team)).into_iter().flatten()
            .map(|change| change.appointed)
            .filter(|&at| state.managed_at(at) != Some(team))
            .collect()
    }

    fn staff_desk<'a>(&'a self, team: TeamId, post: Post, usual: f64, opened: SimInstant, managers: &'a [SimInstant]) -> Desk<'a> {
        let hires = self.matchday.as_ref().map_or(&[][..], |state| &state.staff);
        Desk {
            rng: &self.rng,
            team,
            post,
            usual,
            opened,
            managers,
            hires: hires.iter().filter(|h| h.team == team && h.post == post).collect(),
        }
    }

    /// What the coaches and buildings of every club add to growth in the week from `at`;
    /// `None` without either rule.
    pub(super) fn coaching(&self, at: SimInstant) -> Option<Coaching> {
        if self.staff_rule().is_none() && self.facilities_rule().is_none() {
            return None;
        }
        let coaches = self.staff_rule().map(|(opened, _)| self.staff_usual().into_iter().map(|(team, usual)| {
            let managers = self.newcomers(team);
            let adds = [Post::Assistant, Post::Goalkeeping, Post::Fitness, Post::Academy]
                .map(|post| staff::growth(self.staff_desk(team, post, usual, opened, &managers).above(at)));
            (team, adds)
        }).collect()).unwrap_or_default();
        let month = super::facilities::month(at);
        let [training, academy] = Site::ALL.map(|site| self.facility_effects(site, month));
        Some(Coaching { coaches, training, academy })
    }

    /// What each club's fitness coach and medical staff give its players, from each date,
    /// up to a year past the calendar.
    pub(super) fn care_by_club(&self) -> BTreeMap<TeamId, Vec<(SimInstant, Care)>> {
        let Some((opened, _)) = self.staff_rule() else { return BTreeMap::new() };
        let end = self.calendar.last().map_or(self.now, |e| e.at).max(self.now);
        let end = SimInstant::from_seconds(end.seconds() + 365 * 86_400);
        self.staff_usual().into_iter().map(|(team, usual)| {
            let lines = [Post::Fitness, Post::Physio, Post::Doctor].map(|post| {
                let desk = self.staff_desk(team, post, usual, opened, &[]);
                desk.stints(end).iter().map(|s| (s.from, staff::quality(staff::above(desk.level(s), usual)))).collect::<Vec<_>>()
            });
            let dates: BTreeSet<SimInstant> = lines.iter().flatten().map(|(from, _)| *from).collect();
            let care = dates.into_iter().map(|date| {
                let [recovery, rehab, doctor] = [0, 1, 2].map(|k| {
                    lines[k].iter().rev().find(|(from, _)| *from <= date).expect("in post from the opening day").1
                });
                (date, Care { recovery, medical: crate::medical::Staff { rehab, doctor } })
            });
            (team, care.collect())
        }).collect()
    }

    /// What `team`'s head of academy adds to a graduate's level at `at`, in z.
    pub(super) fn graduates(&self, usual: &BTreeMap<TeamId, f64>, team: TeamId, at: SimInstant) -> f64 {
        let (Some((opened, _)), Some(&usual)) = (self.staff_rule(), usual.get(&team)) else { return 0.0 };
        staff::graduates(self.staff_desk(team, Post::Academy, usual, opened, &[]).above(at)) / 3.0
    }

    /// How far `team`'s head of academy at `at` is from the usual man there, in z.
    pub(super) fn academy_head(&self, team: TeamId, usual: f64, opened: SimInstant, at: SimInstant) -> f64 {
        self.staff_desk(team, Post::Academy, usual, opened, &[]).above(at)
    }

    /// His name, with the staff rule.
    pub(super) fn head_of_academy(&self, team: TeamId) -> Option<String> {
        let (opened, _) = self.staff_rule()?;
        let usual = *self.staff_usual().get(&team)?;
        Some(self.staff_name(self.staff_desk(team, Post::Academy, usual, opened, &[]).holder(self.now).person))
    }

    /// `staff_usual` with the rule, and nothing without it.
    pub(super) fn academies(&self) -> BTreeMap<TeamId, f64> {
        if self.staff_rule().is_some() { self.staff_usual() } else { BTreeMap::new() }
    }

    /// How many of an opponent's matches the managed club's analysts study.
    pub(super) fn studied(&self) -> usize {
        let (Some((opened, _)), Some(team)) = (self.staff_rule(), self.managed_club()) else { return 12 };
        let Some(&usual) = self.staff_usual().get(&team) else { return 12 };
        staff::studied(self.staff_desk(team, Post::Analyst, usual, opened, &self.newcomers(team)).above(self.now))
    }

    /// What `club`'s staff cost from `first` to `last` beyond what its accounts plan for
    /// them, in pence, as known at the end of `today`: the men its manager hired.
    pub(super) fn staff_costs(&self, club: u32, first: NaiveDate, last: NaiveDate, today: NaiveDate) -> i128 {
        let team = TeamId(u64::from(club));
        let Some((opened, _)) = self.staff_rule() else { return 0 };
        if !self.matchday.as_ref().is_some_and(|state| state.staff.iter().any(|h| h.team == team)) {
            return 0;
        }
        let start = |day: NaiveDate| crate::calendar::instant(day.and_hms_opt(0, 0, 0).expect("midnight"));
        let next = |day: NaiveDate| start(day.succ_opt().expect("a date"));
        Post::ALL.iter()
            .map(|&post| self.staff_desk(team, post, 0.0, opened, &[]).cost((start(first), next(last)), next(today)))
            .sum()
    }

    fn staff_now(&self) -> Result<(TeamId, f64, SimInstant), WorldError> {
        let team = self.managed_now()?;
        let (opened, _) = self.staff_rule().ok_or_else(|| {
            WorldError::InvalidOffer("this career has no named staff (new ... --finance --staff)".into())
        })?;
        let usual = self.staff_usual().get(&team).copied().unwrap_or_else(|| staff::usual(1.0));
        Ok((team, usual, opened))
    }

    /// The club's revenue in £ a year, by this season's plan.
    fn staff_revenue(&self, team: TeamId) -> f64 {
        let day = self.figures_at(team.0 as u32, self.now).to_london().date();
        self.books().and_then(|books| books.schedule_at(team.0 as u32, day))
            .map_or(0.0, |s| self.yearly_income(team.0 as u32, s, day) as f64 / 100.0)
    }

    fn staff_name(&self, person: u64) -> String {
        if let Some((player, _)) = staff::played(person) {
            return self.matchday.as_ref().expect("a career").players[&player].name.clone();
        }
        crate::names::NameGenerator::new(&self.rng, self.home()).name(NAMES | person)
    }

    /// The managed club's staff today.
    pub fn staff(&self) -> Result<StaffView, WorldError> {
        let (team, usual, opened) = self.staff_now()?;
        let (managers, revenue) = (self.newcomers(team), self.staff_revenue(team));
        let posts = Post::ALL.iter().map(|&post| {
            let desk = self.staff_desk(team, post, usual, opened, &managers);
            let stint = desk.holder(self.now);
            let level = desk.known(&stint, self.now);
            let weekly = self.staff_wage(&stint, post, revenue, level.mean, usual);
            StaffRow {
                post,
                title: post.title(),
                name: self.staff_name(stint.person),
                since: stint.from,
                until: crate::contract::last_day(stint.until),
                level,
                usual,
                weekly,
                worth: staff::worth(post, staff::above(level.mean, usual)),
                payoff: staff::payoff(weekly, stint.until, self.tomorrow()),
            }
        }).collect();
        Ok(StaffView { club: self.matchday.as_ref().expect("a career").clubs[&team].code.clone(), posts })
    }

    fn staff_wage(&self, stint: &Stint, post: Post, revenue: f64, level: f64, usual: f64) -> u32 {
        stint.weekly.unwrap_or_else(|| staff::weekly(post, revenue, staff::above(level, usual)))
    }

    fn tomorrow(&self) -> SimInstant {
        let next = self.today().succ_opt().expect("a date");
        crate::calendar::instant(next.and_hms_opt(0, 0, 0).expect("midnight"))
    }

    /// The men looking for work, by post.
    pub fn staff_candidates(&self) -> Result<Vec<CandidateRow>, WorldError> {
        let (team, usual, _) = self.staff_now()?;
        let revenue = self.staff_revenue(team);
        let (quarter, since) = staff::quarter(self.now);
        let state = self.matchday.as_ref().expect("a career");
        let hired = &state.staff;
        Ok(Post::ALL.iter().flat_map(|&post| (1..=staff::LOOKING_NOW).map(move |number| (post, number)))
            .map(|(post, number)| (post, number, staff::looker(quarter, post, number), since))
            .chain(self.former_players())
            .filter(|&(_, _, person, since)| {
                staff::still_looking(&self.rng, person, since, self.now) && hired.iter().all(|h| h.person != person)
            })
            .map(|(post, number, person, _)| {
                let level = staff::hearsay(&self.rng, person, usual);
                let z = staff::above(level.mean, usual);
                CandidateRow {
                    person,
                    post,
                    number,
                    name: self.staff_name(person),
                    level,
                    weekly: staff::weekly(post, revenue, z),
                    worth: staff::worth(post, z),
                    comes: level.mean <= usual + staff::REACH,
                    played: staff::played(person).map(|(player, _)| {
                        let last = state.moves.iter().rev().find(|m| m.person == player && m.from != TeamId::NONE);
                        last.map_or_else(String::new, |m| self.known_as(m.from))
                    }),
                }
            })
            .collect())
    }

    /// The players who stopped and have begun to look for a post by today (staff model 2):
    /// each post's are numbered after the others looking for it, in the order they began.
    fn former_players(&self) -> Vec<(Post, u8, u64, SimInstant)> {
        if self.staff_rule().is_none_or(|(_, model)| model < 2) {
            return Vec::new();
        }
        let mut all: Vec<(Post, SimInstant, u64)> = self.matchday.iter().flat_map(|state| &state.farewells)
            .filter_map(|f| {
                let coach = f.coach?;
                Some((coach.post, staff::ready(&self.rng, coach.person, crate::contract::expiry(f.at, 1)), coach.person))
            })
            // Nobody looks for longer than five months.
            .filter(|(_, from, _)| *from <= self.now && self.now.seconds() - from.seconds() <= 150 * 86_400)
            .collect();
        all.sort_unstable();
        let mut number = BTreeMap::new();
        all.into_iter().map(|(post, from, person)| {
            let k = number.entry(post).or_insert(staff::LOOKING_NOW);
            *k = k.saturating_add(1);
            (post, *k, person, from)
        }).collect()
    }

    /// Take on the `number`th man looking for `post` for `seasons`, from tomorrow. The one
    /// he replaces is paid off, and the board must be able to pay for both.
    pub fn hire_staff(&mut self, post: Post, number: u8, seasons: u16) -> Result<HireReceipt, WorldError> {
        let (team, usual, opened) = self.staff_now()?;
        let refuse = |why: String| Err(WorldError::InvalidOffer(why));
        if !(1..=3).contains(&seasons) {
            return refuse("staff sign for one to three seasons".into());
        }
        let Some(who) = self.staff_candidates()?.into_iter().find(|c| c.post == post && c.number == number) else {
            return refuse("nobody of that number is looking for the post now".into());
        };
        if !who.comes {
            return refuse(format!("{} is waiting for a bigger club", who.name));
        }
        let from = self.tomorrow();
        let managers = self.newcomers(team);
        let desk = self.staff_desk(team, post, usual, opened, &managers);
        if desk.hires.iter().any(|h| h.from > self.now) {
            return refuse("somebody you hired starts in that post tomorrow".into());
        }
        let revenue = self.staff_revenue(team);
        let before = desk.holder(from);
        let owed = self.staff_wage(&before, post, revenue, desk.known(&before, self.now).mean, usual);
        let club = team.0 as u32;
        let hire = Hire {
            from,
            team,
            post,
            person: who.person,
            until: staff::term(from, seasons),
            weekly: who.weekly,
            over: staff::over(post, revenue, who.weekly, self.pay(club, self.today()).tax_percent),
            payoff: staff::payoff(owed, before.until, from),
        };
        let before = self.staff_name(before.person);
        self.approve_staff(club, &hire, &who.name)?;
        self.matchday.as_mut().expect("a career").staff.push(hire);
        Ok(HireReceipt {
            name: who.name,
            post,
            from,
            until: crate::contract::last_day(hire.until),
            weekly: hire.weekly,
            payoff: hire.payoff,
            before,
        })
    }

    /// Whether the board can pay a new man for his contract and the one he replaces off:
    /// the same days as the books will post them on.
    fn approve_staff(&self, club: u32, hire: &Hire, name: &str) -> Result<(), WorldError> {
        let alone = Desk {
            rng: &self.rng, team: hire.team, post: hire.post, usual: 0.0, opened: hire.from, managers: &[], hires: vec![hire],
        };
        let day = |at: SimInstant| at.to_london().date();
        let start = |day: NaiveDate| crate::calendar::instant(day.and_hms_opt(0, 0, 0).expect("midnight"));
        let mut payments = Vec::new();
        let mut period = Period::of(day(hire.from));
        while start(period.first_day()) < hire.until {
            let next = period.next();
            let cost = alone.cost((start(period.first_day()), start(next.first_day())), hire.from);
            if cost > 0 {
                payments.push(Payment { date: period.last_day(), amount: Pence::new(cost as i64) });
            }
            period = next;
        }
        if payments.is_empty() {
            return Ok(());
        }
        let hold = Reservation {
            key: format!("staff/{club}/{:?}", hire.post), club, memo: format!("{name}'s wages"), payments, wage: None,
        };
        match self.quote(&hold)? {
            Verdict::Fits { .. } => Ok(()),
            Verdict::Refused(short) => Err(WorldError::InvalidOffer(format!(
                "the board will not pay: on {} cash would be {} short of what it keeps", short.date, Pence::new(short.gap as i64),
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::market::tests::{career, london, play_until};
    use super::*;
    use crate::{Until, WorkerCount};

    fn staffed(seed: u64) -> World {
        let mut world = career(seed);
        world.enable_staff().unwrap();
        world
    }

    /// Hire the best man on offer for each post the board will pay for.
    fn hire_all(world: &mut World) -> Vec<HireReceipt> {
        let rows = world.staff_candidates().unwrap();
        Post::ALL.iter().filter_map(|&post| {
            let best = rows.iter().filter(|c| c.post == post && c.comes).max_by(|a, b| a.level.mean.total_cmp(&b.level.mean))?;
            world.hire_staff(post, best.number, 2).ok()
        }).collect()
    }

    #[test]
    fn staff_need_books_and_the_manager_hires_from_tomorrow() {
        let mut bare = World::new_league(crate::ENGLAND, 3, TeamId(102), crate::v2::career::MatchEngine::V2).unwrap();
        assert!(bare.enable_staff().unwrap_err().to_string().contains("--finance"));
        assert!(career(3).staff().is_err());

        let mut world = staffed(3);
        let before = world.staff().unwrap();
        assert_eq!(before.posts.iter().map(|r| r.post).collect::<Vec<_>>(), Post::ALL);
        assert!(before.posts.iter().all(|r| r.level.sd == 0.0 && r.since == world.now()));
        let looking = world.staff_candidates().unwrap();
        assert!(looking.len() >= Post::ALL.len(), "{}", looking.len());
        let hired = hire_all(&mut world);
        assert!(hired.len() >= 5, "{hired:?}");
        // He starts tomorrow, and nobody can be hired over him today or hired twice.
        assert_eq!(world.staff().unwrap().posts[0].name, before.posts[0].name);
        assert_eq!(world.staff_candidates().unwrap().len(), looking.len() - hired.len());
        let again = world.staff_candidates().unwrap().into_iter().find(|c| c.post == hired[0].post && c.comes);
        if let Some(c) = again {
            assert!(world.hire_staff(c.post, c.number, 1).unwrap_err().to_string().contains("tomorrow"));
        }
        assert!(world.hire_staff(Post::Doctor, 9, 1).is_err());
        assert!(world.hire_staff(Post::Doctor, 1, 4).is_err());
        play_until(&mut world, london(2026, 9, 12), Until::NextStop);
        let after = world.staff().unwrap();
        for r in &hired {
            let row = after.posts.iter().find(|x| x.post == r.post).unwrap();
            assert_eq!((&row.name, row.weekly, row.since), (&r.name, r.weekly, r.from));
            assert!(row.level.sd > 0.0);
        }
    }

    /// A player who stopped in the summer and is ready now is on the list after the five
    /// others, under his own name, from the day he is ready and for five months at most;
    /// and the club that takes him on has him in the post.
    #[test]
    fn a_former_player_looks_for_a_post() {
        let mut world = staffed(3);
        let stopped = crate::contract::expiry(london(2026, 4, 6), 1);
        let coach = |person: crate::PersonId| staff::Coach { post: Post::Academy, person: 1 << 63 | 128 << 48 | person.0 };
        let (rng, now) = (crate::rng::WorldRng::new(3), world.now());
        let ready = |person| staff::ready(&rng, coach(person).person, stopped);
        let state = world.matchday.as_mut().unwrap();
        let people: Vec<crate::PersonId> = state.players.keys().copied().collect();
        state.farewells = people.iter()
            .map(|&person| crate::contract::Farewell { person, at: london(2026, 4, 6), coach: Some(coach(person)) }).collect();
        let theirs = |world: &World| world.staff_candidates().unwrap().into_iter().filter(|c| c.played.is_some()).collect::<Vec<_>>();
        let looking = theirs(&world);
        let expected: BTreeSet<u64> = people.iter().filter(|&&p| {
            ready(p) <= now && staff::still_looking(&rng, coach(p).person, ready(p), now)
        }).map(|&p| coach(p).person).collect();
        assert_eq!(looking.iter().map(|c| c.person).collect::<BTreeSet<_>>(), expected);
        // Everybody is ready some day in three years, so of so many a few are by now.
        assert!(expected.len() >= 5, "{}", expected.len());
        assert!(looking.iter().all(|c| c.post == Post::Academy && c.number > staff::LOOKING_NOW));
        let who = looking.iter().find(|c| c.comes).unwrap();
        let player = &world.matchday().unwrap().players[&staff::played(who.person).unwrap().0];
        assert_eq!(who.name, player.name);
        let receipt = world.hire_staff(Post::Academy, who.number, 1).unwrap();
        assert_eq!(receipt.name, who.name);
        assert_eq!(theirs(&world).len(), looking.len() - 1);
        play_until(&mut world, london(2026, 9, 12), Until::NextStop);
        assert_eq!(world.staff().unwrap().posts.iter().find(|r| r.post == Post::Academy).unwrap().name, receipt.name);
    }

    /// The forecast made on the day of the hires has the running costs the books post, to
    /// the penny, and they are the club's plan and what the new men cost.
    #[test]
    fn the_books_and_the_forecast_agree_about_the_staff() {
        let mut world = staffed(3);
        let plain = world.forecast(102, crate::CashScenario::Base).unwrap();
        let hired = hire_all(&mut world);
        let forecast = world.forecast(102, crate::CashScenario::Base).unwrap();
        let overheads = |f: &crate::finance::forecast::Forecast, month: u32| -> i128 {
            f.flows.iter().filter(|flow| flow.what == "overheads" && flow.date == Period { year: 2026, month }.last_day()).map(|f| -f.amount).sum()
        };
        let payoffs: i128 = hired.iter().map(|r| i128::from(r.payoff) * 100).sum();
        let hires = world.matchday().unwrap().staff.clone();
        let weekly: i128 = hires.iter().map(|h| i128::from(h.over) * 100).sum();
        // From 10 September: 21 days of it, then 31.
        for (month, expected) in [(9, payoffs + weekly * 21 / 7), (10, weekly * 31 / 7)] {
            let more = overheads(&forecast, month) - overheads(&plain, month);
            assert!((more - expected).abs() <= hires.len() as i128, "{month}: {more} not {expected}");
        }
        play_until(&mut world, london(2026, 11, 2), Until::NextStop);
        for month in [9, 10] {
            let key = format!("overheads/102/2026-{month:02}");
            let posted: i128 = world.books().unwrap().ledger().journals_of(102).filter(|j| j.request.key == key)
                .flat_map(|j| &j.request.lines).filter(|l| l.account == 1000).map(|l| -i128::from(l.amount.pence())).sum();
            assert_eq!(posted, overheads(&forecast, month));
        }
    }

    /// Staff who all come out at the usual level would leave a career as it was: with the
    /// rule on, the football and the books change only through what the staff add.
    #[test]
    fn every_club_has_staff_about_its_usual_level() {
        let world = staffed(4);
        let usual = world.staff_usual();
        assert_eq!(usual.len(), world.matchday().unwrap().clubs.len());
        let (low, high) = usual.values().fold((f64::MAX, f64::MIN), |(l, h), &u| (l.min(u), h.max(u)));
        assert_eq!((low, high), (9.0, 14.0));
        let care = world.care_by_club();
        let first: Vec<Care> = care.values().map(|list| list[0].1).collect();
        for of in [|c: &Care| c.recovery, |c: &Care| c.medical.rehab, |c: &Care| c.medical.doctor] {
            // Quality moves a sixth for a z, and the men found spread 2.2 points.
            let (n, sd) = (first.len() as f64, 2.2 / 18.0);
            let mean = first.iter().map(of).sum::<f64>() / n;
            assert!((mean - 0.5).abs() < 4.0 * sd / n.sqrt(), "{mean}");
        }
    }

    /// Two seasons with sackings: played in one go, stop by stop, and rebuilt from the
    /// facts a save keeps, the staff, the players and the books are the same.
    #[test]
    #[ignore = "two seasons twice: run in release"]
    fn two_staffed_seasons_skip_and_rebuild_exactly() {
        let made = || {
            let mut world = World::new_league(crate::ENGLAND, 5, TeamId(102), crate::v2::career::MatchEngine::V2).unwrap();
            let systems = crate::Systems { contracts: true, development: true, ..crate::Systems::new_career(crate::v2::career::MatchEngine::V2) };
            systems.enable(&mut world).unwrap();
            world.enable_finance().unwrap();
            world.open_books(&super::super::finance::synthetic_pack(crate::ENGLAND).unwrap()).unwrap();
            world.enable_spending().unwrap();
            world.enable_market().unwrap();
            world.enable_staff().unwrap();
            hire_all(&mut world);
            world
        };
        let end = london(2028, 8, 1);
        let run = |until: Until, workers: WorkerCount| {
            let mut world = made();
            while world.now() < end {
                if let Some(view) = world.matchday_view().ok().flatten()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                if world.advance(until, workers).is_err() {
                    break;
                }
            }
            world
        };
        let (whole, steps) = (run(Until::FullTime, WorkerCount::all()), run(Until::NextStop, WorkerCount::ONE));
        assert_eq!(whole.now(), steps.now());
        assert_eq!(whole.state_hash(), steps.state_hash());
        // Coaches came with managers.
        let changes: usize = whole.matchday().unwrap().clubs.keys().map(|&team| whole.newcomers(team).len()).sum();
        assert!(changes >= 10, "{changes} new managers");
    }
}
