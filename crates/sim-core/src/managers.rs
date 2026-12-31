//! Managers as people (board model 4; spec 09 §5.17 to §5.23, `planning/m7-managers-plan.md`).
//! Every club has a manager and a first-team coach. When the manager goes, the coach has
//! the side until the club appoints: from the men out of work, from smaller clubs, from
//! other clubs' coaches, or the coach himself. You are scored by the same formula
//! (`jobs::Parts`) and approached in the same order.
//!
//! This is the bookkeeping and the draws. `world::managers` runs it through a career in
//! date order and gives it the results. Nothing here is stored: the same seed, results
//! and acts of yours always give the same people. The numbers are *priors* from spec 09
//! unless they say otherwise.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::hidden::normal;
use crate::jobs::{self, Parts};
use crate::packages::Package;
use crate::rng::{Stream, WorldRng};
use crate::v2::career;
use crate::{SimInstant, TeamId};

/// A person's number in a career, in the order they came into the game.
pub type Id = u32;
/// The number of the career's own manager.
pub const YOU: Id = 0;

/// Spec 09's manager market (`MGR_MARKET`). Kinds 1 to 8 are board models 2 and 3's
/// (`world::board`, `world::jobs`): 4 is the caretaker's spell, 7 the invitation to you.
const MGR_MARKET: u16 = 0x0905;
const CARETAKER_SPELL: u16 = 4;
const INVITE: u16 = 7;
const MADE: u16 = 20;
const NOISE: u16 = 21;
const ANSWER: u16 = 22;
const RELEASE: u16 = 23;
const KNOWN: u16 = 24;
const RETIRES: u16 = 25;
const LEAVES: u16 = 26;
const CLAUSE: u16 = 27;

const DAY: i64 = 86_400;
const YEAR: f64 = 365.25 * 86_400.0;
const MONTH: f64 = 30.44 * 86_400.0;

/// The caretaker's spell: two to five weeks (spec 07 §5.25's 2-4 weeks, spec 09 §5.20's
/// 21-30 day median from vacancy to announcement).
const CARETAKER_DAYS: (i64, i64) = (14, 35);
/// The names on a club's list, the caretaker's included (§5.20): as many as board model 3
/// drew for you to compete with.
pub const SHORTLIST: usize = 8;
/// A club only takes a manager from a club whose reputation is this much smaller, and who
/// has been there this long.
const STEP_UP: f64 = 5.0;
const SETTLED: i64 = 180 * DAY;
/// A manager takes the first months out of work off (*prior*). After them he comes to a
/// club's mind with a weight that halves every `KNOWN_MONTHS`; a manager in work it could
/// take and another club's coach have fixed ones. Fitted together (`diag_managers_market`)
/// to a sacked manager's time out of work (5 to 10 months), §5.22's quarter of jobs going
/// to first-time managers and §5.20's quarter going to the caretaker, whose score gains
/// `CARETAKER_BONUS` for being there.
const REST_MONTHS: f64 = 3.0;
const KNOWN_MONTHS: f64 = 8.0;
const MANAGER_KNOWN: f64 = 0.8;
const COACH_KNOWN: f64 = 0.25;
const CARETAKER_BONUS: f64 = 0.05;
/// A coach carries his club's name: his reputation is at least this much below its own
/// (*prior*).
const COACH_NAME: f64 = 20.0;
/// A club has a release clause in its manager's contract this often, and lets him talk to
/// another club this often without one (§5.20).
const CLAUSES: f64 = 1.0 / 3.0;
/// The men out of work the game keeps, for each club in its leagues: when fewer are left
/// at a season's end, managers from abroad and from lower down come on to the market.
const FREE_PER_CLUB: f64 = 1.0;
/// A man out of work for two years at a season's end finds other work in the game with
/// this chance, and after four he always has (§10.3: nobody waits five years).
const OTHER_WORK: f64 = 0.35;
/// The share of coaches who have managed before, lower down.
const MANAGED_BEFORE: f64 = 0.3;

/// Divisions that count apart in a man's record: three played ones and what is below.
const LEVELS: usize = 4;

/// Why a manager left.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Cause {
    Sacked,
    /// Another club took him.
    Poached,
    Retired,
    /// You handed in your notice.
    Resigned,
    /// Your club dropped out of the leagues this world plays.
    Dropped,
}

/// What somebody does now.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Work {
    Manages(TeamId),
    /// First-team coach, or caretaker while his club has no manager.
    Coaches(TeamId),
    Free,
    Retired,
    /// Other work in the game: he is not coming back.
    Elsewhere,
}

/// One spell in charge of a club, and the league matches in it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stint {
    pub club: TeamId,
    pub from: SimInstant,
    pub to: Option<SimInstant>,
    pub caretaker: bool,
    /// Why it ended; `None` while it lasts, and for a caretaker.
    pub ended: Option<Cause>,
    pub games: u32,
    pub points: f64,
    pub expected: f64,
}

/// A season's league matches so far, for the reputation it ends with.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Tally {
    games: u32,
    points: f64,
    expected: f64,
    club: Option<TeamId>,
    /// Cups and European trophies (board model 5).
    cups: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub id: Id,
    /// What his draws are keyed by: his first club's number for a manager in post when the
    /// career opens, so its style of play is what it was before managers were people.
    pub(crate) key: u64,
    pub born: SimInstant,
    pub work: Work,
    /// Since when he has had his job, or been out of work.
    pub since: SimInstant,
    /// League matches he had managed at each level before the career knew him.
    pub before: [u32; LEVELS],
    /// His philosophy (spec 03 §5.9), his wherever he works.
    style: [f64; 7],
    loyalty: f64,
    /// Reputation (§5.17) as it stood at `faded`, and the best it has been.
    reputation: f64,
    peak: f64,
    faded: SimInstant,
    /// League matches in this career: `Σ (points − expected)/σ_game`, and how many at
    /// each level.
    residual: f64,
    levels: [u32; LEVELS],
    season: Tally,
    /// He has said yes to a club and starts there soon.
    agreed: Option<TeamId>,
    clause: bool,
    pub stints: Vec<Stint>,
}

impl Person {
    pub fn age(&self, at: SimInstant) -> f64 {
        (at.seconds() - self.born.seconds()) as f64 / YEAR
    }

    pub fn reputation(&self, at: SimInstant) -> f64 {
        match self.work {
            Work::Free => {
                let out = |to: SimInstant| months(self.since, to).min(jobs::FADES_MONTHS);
                jobs::idle(self.reputation, self.peak, out(at) - out(self.faded))
            }
            _ => self.reputation,
        }
    }

    fn settle_reputation(&mut self, at: SimInstant) {
        self.reputation = self.reputation(at);
        self.faded = at;
    }

    fn games(&self) -> u32 {
        self.levels.iter().sum()
    }

    /// League matches managed at `division` or above.
    fn games_at(&self, division: u8) -> u32 {
        let level = level_of(division);
        (0..=level).map(|k| self.before[k] + self.levels[k]).sum()
    }

    /// Whether he has ever been a club's manager, not counting a caretaker's weeks.
    pub fn has_managed(&self) -> bool {
        self.before.iter().any(|&n| n > 0) || self.stints.iter().any(|s| !s.caretaker)
    }

    /// Whether `team` has sacked him or he walked out on it: neither has the other back.
    pub fn done_with(&self, team: TeamId) -> bool {
        self.stints.iter().any(|s| s.club == team && matches!(s.ended, Some(Cause::Sacked | Cause::Resigned)))
    }

    /// How free he is to leave the club he manages (§5.20's `F_avail`).
    fn release(&self) -> f64 {
        if self.clause { 0.6 } else { 0.3 }
    }

    /// Whether he still has a part in this world.
    pub fn active(&self) -> bool {
        !matches!(self.work, Work::Retired | Work::Elsewhere)
    }
}

fn level_of(division: u8) -> usize {
    usize::from(division.max(1) - 1).min(LEVELS - 1)
}

fn months(from: SimInstant, to: SimInstant) -> f64 {
    (to.seconds() - from.seconds()).max(0) as f64 / MONTH
}

fn after(at: SimInstant, days: i64) -> SimInstant {
    SimInstant::from_seconds(at.seconds() + days * DAY)
}

/// Where a club stands this season.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rung {
    /// 1 at the top; a club in no division is one below the last.
    pub division: u8,
    pub reputation: f64,
    /// Whether it plays in a league here.
    pub plays: bool,
}

/// What a candidate said when the club came for him.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Answer {
    /// Somebody above him had said yes.
    NotAsked,
    /// His club would not let him go.
    Refused,
    Declined,
    /// He takes the job, or waits for your answer to it.
    Agreed,
}

/// A name on a club's list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Candidate {
    pub who: Id,
    pub parts: Parts,
    pub score: f64,
    pub answer: Answer,
}

/// What the club made of you, with your score and place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Yours {
    pub verdict: jobs::Verdict,
    pub score: Option<f64>,
    pub place: Option<usize>,
}

/// A settled shortlist, best first.
#[derive(Clone, Debug, PartialEq)]
pub struct Settled {
    pub list: Vec<Candidate>,
    /// Who takes the job, unless you do: the caretaker if nobody said yes.
    pub next: Id,
    pub yours: Yours,
}

/// A club without a manager.
#[derive(Clone, Debug, PartialEq)]
pub struct Opening {
    pub opened: SimInstant,
    /// The shortlist is settled a week before the new man starts.
    pub decided: SimInstant,
    pub appointed: SimInstant,
    pub cause: Cause,
    pub settled: Option<Settled>,
}

/// A club's manager and coach.
#[derive(Clone, Debug, PartialEq)]
pub struct Dugout {
    /// The manager, or the last one while the coach has the side.
    pub manager: Id,
    pub coach: Id,
    pub rung: Rung,
    pub opening: Option<Opening>,
    style: [f64; 7],
    /// How many coaches it has had, for the next one's draws.
    coaches: u64,
    /// Its managers' contracts, oldest first, the caretakers' left out.
    pub packages: Vec<Package>,
}

impl Dugout {
    pub fn in_charge(&self) -> Id {
        if self.opening.is_some() { self.coach } else { self.manager }
    }
}

/// You, when a club settles a list you could be on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum You {
    /// The job is not one you could take, or you have said yes elsewhere.
    Out,
    In { applied: bool },
}

/// Everyone who manages, coaches or waits for a club.
#[derive(Clone, Debug, PartialEq)]
pub struct Market {
    pub people: Vec<Person>,
    pub clubs: BTreeMap<TeamId, Dugout>,
    /// The men who came from outside so far, for the next one's draws.
    came: u64,
}

impl Market {
    /// The people of a new career at `at`. You have `yours` from its first match under you.
    pub(crate) fn open(rng: &WorldRng, rungs: &BTreeMap<TeamId, Rung>, at: SimInstant, yours: Option<(TeamId, SimInstant)>) -> Self {
        let you = Person {
            id: YOU, key: u64::MAX, born: at, work: Work::Free, since: at, before: [0; LEVELS], style: [0.5; 7],
            loyalty: 0.0, reputation: jobs::START, peak: jobs::START, faded: at, residual: 0.0,
            levels: [0; LEVELS], season: Tally::default(), agreed: None, clause: false, stints: Vec::new(),
        };
        let mut market = Self { people: vec![you], clubs: BTreeMap::new(), came: 0 };
        for (&team, &rung) in rungs {
            let manager = match yours {
                Some((club, from)) if club == team => {
                    market.people[0].work = Work::Manages(team);
                    market.takes(YOU, team, from, false);
                    YOU
                }
                _ => {
                    let id = market.in_post(rng, team, rung, at);
                    // He was there before the career, long enough for a bigger club to come.
                    market.takes(id, team, after(at, -365), false);
                    id
                }
            };
            let style = career::philosophy_of(rng, team.0);
            let name = market.people[manager as usize].reputation(at) - rung.reputation;
            let packages = vec![Package::running(rng, team, manager, at, name)];
            market.clubs.insert(team, Dugout { manager, coach: YOU, rung, opening: None, style, coaches: 0, packages });
            market.new_coach(rng, team, at);
        }
        for _ in 0..market.floor() {
            market.arrive_free(rng, at, 30.0);
        }
        market
    }

    fn floor(&self) -> usize {
        (FREE_PER_CLUB * self.clubs.values().filter(|c| c.rung.plays).count() as f64).ceil() as usize
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, rng: &WorldRng, key: u64, at: SimInstant, age: f64, reputation: f64, before: [u32; LEVELS], work: Work) -> Id {
        let id = self.people.len() as Id;
        let made = rng.stream(MGR_MARKET, key, 0, MADE);
        self.people.push(Person {
            id, key, born: SimInstant::from_seconds(at.seconds() - (age * YEAR) as i64), work, since: at, before,
            style: career::philosophy_of(rng, key), loyalty: made.unit(20), reputation, peak: reputation, faded: at,
            residual: 0.0, levels: [0; LEVELS], season: Tally::default(), agreed: None, clause: false, stints: Vec::new(),
        });
        id
    }

    /// The manager `team` has when the career opens: about as big a name as his club.
    fn in_post(&mut self, rng: &WorldRng, team: TeamId, rung: Rung, at: SimInstant) -> Id {
        let made = rng.stream(MGR_MARKET, team.0, 0, MADE);
        let age = (49.0 + 7.0 * normal(made, 0)).clamp(34.0, 70.0);
        let reputation = (rung.reputation + 7.0 * normal(made, 1)).clamp(10.0, 90.0);
        let before = past(made, rung.division, 300.0);
        self.add(rng, team.0, at, age, reputation, before, Work::Free)
    }

    /// Give `team` a new first-team coach: a former player on his way up (§5.17's starting
    /// reputations), who now and then has managed lower down.
    fn new_coach(&mut self, rng: &WorldRng, team: TeamId, at: SimInstant) {
        let (n, division) = { let club = &self.clubs[&team]; (club.coaches, club.rung.division) };
        let key = 3 << 40 | team.0 << 16 | n;
        let made = rng.stream(MGR_MARKET, key, 0, MADE);
        let age = (42.0 + 5.0 * normal(made, 0)).clamp(33.0, 58.0);
        let reputation = match made.unit(10) {
            u if u < 0.6 => 18.0,
            u if u < 0.9 => 30.0,
            _ => 42.0 + 13.0 * made.unit(11),
        };
        let mut before = [0; LEVELS];
        if made.unit(12) < MANAGED_BEFORE {
            before[level_of(division + 1)] = 30 + (90.0 * made.unit(13)) as u32;
        }
        let reputation = reputation.max(self.clubs[&team].rung.reputation - COACH_NAME);
        let id = self.add(rng, key, at, age, reputation, before, Work::Coaches(team));
        let club = self.clubs.get_mut(&team).expect("a club");
        (club.coach, club.coaches) = (id, n + 1);
    }

    /// A manager from abroad or from lower down, out of work for up to `most` months, whose
    /// last club was the size of one here.
    fn arrive_free(&mut self, rng: &WorldRng, at: SimInstant, most: f64) {
        let key = 2 << 40 | self.came;
        self.came += 1;
        let made = rng.stream(MGR_MARKET, key, 0, MADE);
        let rungs: Vec<Rung> = self.clubs.values().map(|c| c.rung).filter(|r| r.plays).collect();
        let rung = rungs[((made.unit(10) * rungs.len() as f64) as usize).min(rungs.len() - 1)];
        let age = (52.0 + 7.0 * normal(made, 0)).clamp(36.0, 68.0);
        let reputation = (rung.reputation - 4.0 + 8.0 * normal(made, 1)).clamp(8.0, 85.0);
        let id = self.add(rng, key, at, age, reputation, past(made, rung.division, 250.0), Work::Free);
        self.people[id as usize].since = SimInstant::from_seconds(at.seconds() - (most * MONTH * made.unit(11)) as i64);
    }

    fn person(&mut self, id: Id) -> &mut Person {
        &mut self.people[id as usize]
    }

    /// `id` takes charge of `team` at `at`.
    fn takes(&mut self, id: Id, team: TeamId, at: SimInstant, caretaker: bool) {
        let person = self.person(id);
        if !caretaker {
            person.settle_reputation(at);
            (person.work, person.since, person.agreed) = (Work::Manages(team), at, None);
        }
        person.stints.push(Stint {
            club: team, from: at, to: None, caretaker, ended: None, games: 0, points: 0.0, expected: 0.0,
        });
    }

    /// A league match of `team`'s: it counts for whoever was in charge.
    pub fn play(&mut self, team: TeamId, kickoff: SimInstant, points: f64, expected: f64) {
        let Some(club) = self.clubs.get(&team) else { return };
        let (id, level) = (club.in_charge(), level_of(club.rung.division));
        let person = self.person(id);
        let Some(stint) = person.stints.last_mut().filter(|s| s.club == team && s.to.is_none() && s.from <= kickoff) else {
            return;
        };
        stint.games += 1;
        stint.points += points;
        stint.expected += expected;
        person.residual += (points - expected) / jobs::GAME_SD;
        person.levels[level] += 1;
        let season = &mut person.season;
        season.games += 1;
        season.points += points;
        season.expected += expected;
        season.club = Some(team);
    }

    /// `team` won a final: whoever had the side then has his name made by it.
    pub fn trophy(&mut self, team: TeamId, kickoff: SimInstant) {
        let Some(id) = self.clubs.get(&team).map(|club| club.in_charge()) else { return };
        let person = self.person(id);
        if person.stints.last().is_some_and(|s| s.club == team && s.to.is_none() && s.from <= kickoff) {
            person.season.cups += 1;
        }
    }

    /// When the man after one who went at `at` starts.
    pub(crate) fn starts(rng: &WorldRng, team: TeamId, at: SimInstant) -> SimInstant {
        let (low, high) = CARETAKER_DAYS;
        let spell = rng.stream(MGR_MARKET, team.0, at.seconds() as u64, CARETAKER_SPELL).unit(0);
        after(at, (low + (spell * (high - low + 1) as f64).floor() as i64).min(high))
    }

    /// `team`'s manager goes at `at`, and its coach has the side until the next one starts.
    pub(crate) fn leaves(&mut self, rng: &WorldRng, team: TeamId, at: SimInstant, cause: Cause) -> SimInstant {
        let appointed = Self::starts(rng, team, at);
        let club = self.clubs.get_mut(&team).expect("a club");
        assert!(club.opening.is_none(), "nobody to go");
        club.opening = Some(Opening {
            opened: at, decided: after(appointed, -jobs::OFFER_DAYS), appointed, cause, settled: None,
        });
        if let Some(package) = club.packages.last_mut() {
            package.ended = Some((at, Some(cause)));
        }
        let (manager, coach) = (club.manager, club.coach);
        if self.people[coach as usize].agreed.is_some() {
            // The coach is off to a club of his own: his successor has the side.
            self.person(coach).work = Work::Free;
            self.new_coach(rng, team, at);
        }
        let coach = self.clubs[&team].coach;
        let person = self.person(manager);
        let stint = person.stints.last_mut().expect("in charge");
        (stint.to, stint.ended) = (Some(at), Some(cause));
        person.settle_reputation(at);
        (person.work, person.since) = (if cause == Cause::Retired { Work::Retired } else { Work::Free }, at);
        self.takes(coach, team, at, true);
        appointed
    }

    /// The next club whose list is due to be settled, and when.
    pub(crate) fn next_list(&self) -> Option<(SimInstant, TeamId)> {
        self.clubs.iter()
            .filter_map(|(&team, club)| club.opening.as_ref().filter(|o| o.settled.is_none()).map(|o| (o.decided, team)))
            .min()
    }

    /// The next club whose new manager starts, and when.
    pub(crate) fn next_start(&self) -> Option<(SimInstant, TeamId)> {
        self.clubs.iter().filter_map(|(&team, club)| club.opening.as_ref().map(|o| (o.appointed, team))).min()
    }

    fn fit(&self, style: &[f64; 7], team: TeamId) -> f64 {
        let square: f64 = style.iter().zip(&self.clubs[&team].style).map(|(a, b)| (a - b).powi(2)).sum();
        1.0 - 0.5 * libm::sqrt(square / 7.0)
    }

    /// Whether a club of reputation `target` would come for `person`, the manager of `theirs`:
    /// it is a step up for him, and he has been there a while.
    fn step_up(&self, person: &Person, theirs: TeamId, target: f64, at: SimInstant) -> bool {
        person.since <= SimInstant::from_seconds(at.seconds() - SETTLED) && self.clubs[&theirs].rung.reputation + STEP_UP <= target
    }

    /// Whether another club can ask for `team`'s coach: he is not standing in for a manager,
    /// and his club plays where others see it.
    fn coach_free(&self, team: TeamId) -> bool {
        let club = &self.clubs[&team];
        club.opening.is_none() && club.rung.plays
    }

    fn parts(&self, person: &Person, team: TeamId, at: SimInstant, fit: f64, availability: f64) -> Parts {
        let rung = self.clubs[&team].rung;
        Parts {
            fit,
            reputation: jobs::reputation_fit(person.reputation(at), rung.reputation),
            performance: jobs::performance(person.residual, person.games() as usize),
            experience: jobs::experience(person.games_at(rung.division) as usize),
            availability,
        }
    }

    /// `team` settles its shortlist at `at` and asks down it until somebody says yes.
    /// `season` is whether the league is being played.
    pub(crate) fn settle(&mut self, rng: &WorldRng, team: TeamId, at: SimInstant, you: You, season: bool) {
        let club = &self.clubs[&team];
        let opening = club.opening.as_ref().expect("no manager");
        let (target, caretaker) = (club.rung.reputation, club.coach);
        let event = team.0 << 36 | opening.opened.seconds() as u64;
        // A club that lost its manager to a bigger one doesn't take somebody else's, so one
        // sacking or retirement opens two jobs at the most.
        let poaches = opening.cause != Cause::Poached;
        let draw = |person: &Person, kind: u16| rng.stream(MGR_MARKET, person.key, event, kind);
        let noise = |person: &Person| jobs::NOISE * normal(draw(person, NOISE), 0);
        let mut list: Vec<Candidate> = Vec::new();
        let mut minds: Vec<(f64, Candidate)> = Vec::new();
        let mut fits = (0.0, 0.0);
        for person in &self.people[1..] {
            if !person.active() || person.agreed.is_some() {
                continue;
            }
            // How styles fit the club, over everyone who manages or wants to.
            let fit = self.fit(&person.style, team);
            fits = (fits.0 + fit, fits.1 + 1.0);
            let score = |parts: Parts, bonus: f64| Candidate {
                who: person.id, parts, score: parts.score() + bonus + noise(person), answer: Answer::NotAsked,
            };
            if person.id == caretaker {
                list.push(score(self.parts(person, team, at, fit, 1.0), CARETAKER_BONUS));
                continue;
            }
            // How readily he comes to mind, and how free he is to come.
            let known = match person.work {
                Work::Free => {
                    let out = months(person.since, at);
                    (out >= REST_MONTHS).then(|| (libm::pow(0.5, out / KNOWN_MONTHS), 1.0))
                }
                Work::Manages(theirs) => {
                    (poaches && self.step_up(person, theirs, target, at)).then_some((MANAGER_KNOWN, person.release()))
                }
                Work::Coaches(theirs) => self.coach_free(theirs).then_some((COACH_KNOWN, 0.6)),
                Work::Retired | Work::Elsewhere => None,
            };
            if let Some((weight, availability)) = known
                && !person.done_with(team)
                && jobs::eligible(person.reputation(at), target)
            {
                let turn = -libm::log(1.0 - draw(person, KNOWN).unit(0)) / weight;
                minds.push((turn, score(self.parts(person, team, at, fit, availability), 0.0)));
            }
        }
        // The first names to come to mind, each with a chance in proportion to his weight,
        // make the list with the caretaker.
        minds.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.who.cmp(&b.1.who)));
        // In work you come to mind as the other managers do, though you push nobody off.
        let last = minds.get(SHORTLIST - 2).map_or(f64::INFINITY, |&(turn, _)| turn);
        let you_too = -libm::log(1.0 - draw(&self.people[YOU as usize], KNOWN).unit(0)) / MANAGER_KNOWN < last;
        list.extend(minds.into_iter().take(SHORTLIST - 1).map(|(_, candidate)| candidate));
        list.sort_by(|a, b| b.score.total_cmp(&a.score).then(a.who.cmp(&b.who)));
        let yours = self.yours(rng, team, at, you, fits.0 / f64::max(fits.1, 1.0), event, &list, you_too);
        let mut taken = None;
        for candidate in &mut list {
            let person = &self.people[candidate.who as usize];
            let current = match person.work {
                Work::Manages(theirs) => self.clubs[&theirs].rung.reputation,
                _ => person.reputation(at),
            };
            candidate.answer = if taken.is_some() {
                Answer::NotAsked
            } else if candidate.who == caretaker {
                Answer::Agreed
            } else if matches!(person.work, Work::Manages(_)) && !person.clause && draw(person, RELEASE).unit(0) >= jobs::RELEASED {
                Answer::Refused
            } else {
                let loyal = matches!(person.work, Work::Manages(_)) && season;
                let need = if person.work == Work::Free { (months(person.since, at) / 12.0).min(1.0) } else { 0.0 };
                let u = 0.035 * (target - current) + 0.3 * candidate.parts.fit + 0.35 * need
                    - if loyal { 0.8 * person.loyalty } else { 0.0 };
                if draw(person, ANSWER).unit(0) < jobs::accepts(u) { Answer::Agreed } else { Answer::Declined }
            };
            if candidate.answer == Answer::Agreed {
                taken = Some((candidate.who, candidate.score));
            }
        }
        let next = taken.map_or(caretaker, |(who, _)| who);
        // You are asked if nobody above you said yes.
        let yours = match yours {
            Yours { verdict: jobs::Verdict::Offered | jobs::Verdict::Refused, score: Some(score), .. } if taken.is_some_and(|(_, s)| s > score) => {
                Yours { verdict: jobs::Verdict::Missed, ..yours }
            }
            _ => yours,
        };
        if next != caretaker {
            self.person(next).agreed = Some(team);
        }
        let opening = self.clubs.get_mut(&team).and_then(|c| c.opening.as_mut()).expect("no manager");
        opening.settled = Some(Settled { list, next, yours });
    }

    /// Where you come on `team`'s list, by the formula everyone else is scored by. No club
    /// has seen your style, so you count as fitting it as well as the average manager
    /// (`fit`). In work you are asked only where another manager would be, `known` saying
    /// whether you came to mind, unless you applied; and your club may say no. `Offered`
    /// still stands if nobody above you says yes.
    #[allow(clippy::too_many_arguments)]
    fn yours(&self, rng: &WorldRng, team: TeamId, at: SimInstant, you: You, fit: f64, event: u64, list: &[Candidate], known: bool) -> Yours {
        let none = |verdict| Yours { verdict, score: None, place: None };
        let person = &self.people[YOU as usize];
        let You::In { applied } = you else { return none(jobs::Verdict::Unavailable) };
        let club = &self.clubs[&team];
        let opening = club.opening.as_ref().expect("no manager");
        let post = match person.work {
            Work::Free => None,
            Work::Manages(theirs) if opening.cause != Cause::Poached => Some(theirs),
            _ => return none(jobs::Verdict::Unavailable),
        };
        if person.done_with(team) || !jobs::eligible(person.reputation(at), club.rung.reputation) {
            return none(jobs::Verdict::Ineligible);
        }
        let noise = jobs::NOISE * normal(rng.stream(MGR_MARKET, person.key, event, NOISE), 0);
        let availability = post.map_or(1.0, |_| person.release());
        let score = self.parts(person, team, at, fit, availability).score() + noise - if applied { jobs::UNSOLICITED } else { 0.0 };
        let place = list.iter().filter(|c| c.score > score).count() + 1;
        let invited = || match post {
            None => place <= SHORTLIST
                && rng.stream(MGR_MARKET, team.0, opening.opened.seconds() as u64, INVITE).unit(0) < jobs::invited(score),
            Some(theirs) => known && self.step_up(person, theirs, club.rung.reputation, at),
        };
        let verdict = if !(applied || invited()) {
            jobs::Verdict::NotConsidered
        } else if post.is_some() && !person.clause && rng.stream(MGR_MARKET, person.key, event, RELEASE).unit(0) >= jobs::RELEASED {
            jobs::Verdict::Refused
        } else {
            jobs::Verdict::Offered
        };
        Yours { verdict, score: Some(score), place: Some(place) }
    }

    /// The contract `team` offers `who` for the job it has settled its list for.
    pub(crate) fn terms(&self, rng: &WorldRng, team: TeamId, who: Id) -> Option<Package> {
        let club = self.clubs.get(&team)?;
        let opening = club.opening.as_ref().filter(|o| o.settled.is_some())?;
        // They talk about it when the list is settled, on the name he has then.
        let name = self.people[who as usize].reputation(opening.decided) - club.rung.reputation;
        Some(Package::new(rng, team, who, opening.decided, opening.appointed, name))
    }

    /// `team`'s new manager starts at `at`: you if `yours`, or the man who agreed. Returns
    /// him, and the club he left, whose job is open from now.
    pub(crate) fn start(&mut self, rng: &WorldRng, team: TeamId, at: SimInstant, yours: bool) -> (Id, Option<(TeamId, SimInstant)>) {
        let settled = |club: &Dugout| club.opening.as_ref()?.settled.as_ref().map(|settled| settled.next);
        let agreed = settled(&self.clubs[&team]).expect("the list was settled a week ago");
        let who = if yours { YOU } else { agreed };
        let mut package = self.terms(rng, team, who).expect("the list was settled a week ago");
        let club = self.clubs.get_mut(&team).expect("a club");
        club.opening = None;
        let caretaker = club.coach;
        club.manager = who;
        let reserve = self.person(agreed);
        reserve.agreed = None;
        if yours && reserve.work == Work::Free && !reserve.has_managed() {
            // A coach who had left his club for a job you took.
            reserve.work = Work::Elsewhere;
        }
        self.person(caretaker).stints.last_mut().expect("he had the side").to = Some(at);
        let mut left = None;
        match self.people[who as usize].work {
            Work::Manages(theirs) => left = Some((theirs, self.leaves(rng, theirs, at, Cause::Poached))),
            Work::Coaches(theirs) => self.new_coach(rng, theirs, at),
            _ => {}
        }
        self.takes(who, team, at, false);
        let bought = left.map(|(theirs, _)| theirs);
        package.bought = bought;
        self.clubs.get_mut(&team).expect("a club").packages.push(package);
        let person = self.person(who);
        person.clause = rng.stream(MGR_MARKET, person.key, at.seconds() as u64, CLAUSE).unit(0) < CLAUSES;
        (who, left)
    }

    /// The chance a man of `age` retires in a year (§5.22).
    pub fn retires(age: f64) -> f64 {
        match age {
            a if a < 60.0 => 0.02,
            a if a < 66.0 => 0.08,
            a if a < 71.0 => 0.15,
            _ => 0.25,
        }
    }

    /// The season is over: reputations move, some retire, some who have waited too long
    /// find other work, and men from outside fill the gaps they leave. Returns the clubs
    /// whose managers retired; their jobs open now (`leaves`).
    pub(crate) fn season_over(&mut self, rng: &WorldRng, at: SimInstant) -> Vec<TeamId> {
        let mut retired = Vec::new();
        let mut coaches = Vec::new();
        for k in 0..self.people.len() {
            let person = &self.people[k];
            if !person.active() {
                continue;
            }
            let on_duty = match person.work {
                Work::Coaches(team) => self.clubs[&team].opening.is_some(),
                _ => person.agreed.is_some(),
            };
            let season = person.season;
            let level = season.club.map(|club| self.clubs[&club].rung.reputation);
            let person = &mut self.people[k];
            person.settle_reputation(at);
            person.season = Tally::default();
            if let Some(level) = level {
                let n = f64::from(season.games);
                person.reputation = jobs::season(person.reputation, level, season.games, season.points / n, season.expected / n, season.cups);
                person.peak = person.peak.max(person.reputation);
            }
            if person.id == YOU || on_duty || person.agreed.is_some() {
                continue;
            }
            let roll = |kind: u16| rng.stream(MGR_MARKET, person.key, at.seconds() as u64, kind).unit(0);
            if roll(RETIRES) < Self::retires(person.age(at)) {
                match person.work {
                    Work::Manages(team) => retired.push(team),
                    Work::Coaches(team) => coaches.push(team),
                    _ => {}
                }
                if !matches!(person.work, Work::Manages(_)) {
                    (person.work, person.since) = (Work::Retired, at);
                }
            } else if person.work == Work::Free {
                let out = months(person.since, at);
                if out >= 48.0 || out >= 24.0 && roll(LEAVES) < OTHER_WORK {
                    (person.work, person.since) = (Work::Elsewhere, at);
                }
            }
        }
        for team in coaches {
            self.new_coach(rng, team, at);
        }
        while self.free().count() < self.floor() {
            self.arrive_free(rng, at, 12.0);
        }
        retired
    }

    /// The managers out of work, you left out.
    pub fn free(&self) -> impl Iterator<Item = &Person> {
        self.people[1..].iter().filter(|p| p.work == Work::Free)
    }

    /// Whether `team`'s manager has said yes to another club.
    pub fn leaving(&self, team: TeamId) -> bool {
        let club = &self.clubs[&team];
        club.opening.is_none() && self.people[club.manager as usize].agreed.is_some()
    }

    /// A new season is about to start: the managers whose contracts ran out in the summer
    /// sign others, on the names they have made and where their clubs stand now.
    pub(crate) fn renew(&mut self, rng: &WorldRng, at: SimInstant) {
        for (&team, club) in &mut self.clubs {
            let person = &self.people[club.manager as usize];
            let ran_out = club.packages.last().is_some_and(|package| package.until <= at && package.ended.is_none());
            if ran_out && person.agreed.is_none() {
                club.packages.last_mut().expect("it ran out").ended = Some((at, None));
                club.packages.push(Package::new(rng, team, club.manager, at, at, person.reputation(at) - club.rung.reputation));
            }
        }
    }

    /// Where every club stands in a new season.
    pub fn promote(&mut self, rungs: &BTreeMap<TeamId, Rung>) {
        for (team, rung) in rungs {
            if let Some(club) = self.clubs.get_mut(team) {
                club.rung = *rung;
            }
        }
    }

    /// What must hold at any moment (the tests ask after every step): every club has one
    /// man in charge, nobody is at two clubs, and each career's spells follow one another.
    pub fn check(&self) -> Result<(), String> {
        let mut seats = vec![0; self.people.len()];
        for (team, club) in &self.clubs {
            let (manager, coach) = (&self.people[club.manager as usize], &self.people[club.coach as usize]);
            if coach.work != Work::Coaches(*team) {
                return Err(format!("{team:?}'s coach {} is elsewhere: {:?}", coach.id, coach.work));
            }
            seats[club.coach as usize] += 1;
            if club.opening.is_none() {
                if manager.work != Work::Manages(*team) {
                    return Err(format!("{team:?}'s manager {} is elsewhere: {:?}", manager.id, manager.work));
                }
                seats[club.manager as usize] += 1;
            }
            let package = club.packages.last().ok_or_else(|| format!("{team:?} has never paid a manager"))?;
            let works = package.ended.is_none();
            if package.who != club.manager || works != club.opening.is_none() {
                return Err(format!("{team:?}'s manager {} is on {package:?}", club.manager));
            }
            let in_turn = club.packages.windows(2).all(|pair| pair[0].ended.is_some_and(|(at, _)| at <= pair[1].from));
            if !in_turn || club.packages.iter().any(|p| p.agreed > p.from) {
                return Err(format!("{team:?} paid two managers at once: {:?}", club.packages));
            }
            let last = self.people[club.in_charge() as usize].stints.last();
            if last.is_none_or(|s| s.club != *team || s.to.is_some() || s.caretaker != club.opening.is_some()) {
                return Err(format!("{team:?} has nobody in charge: {last:?}"));
            }
        }
        for person in &self.people {
            let seated = matches!(person.work, Work::Manages(_) | Work::Coaches(_));
            if seats[person.id as usize] != usize::from(seated) {
                return Err(format!("{} holds {} posts and is {:?}", person.id, seats[person.id as usize], person.work));
            }
            let spells = person.stints.windows(2).all(|pair| pair[0].to.is_some_and(|to| to <= pair[1].from));
            let open = person.stints.iter().filter(|s| s.to.is_none()).count();
            if !spells || open > 1 {
                return Err(format!("{} was at two clubs at once: {:?}", person.id, person.stints));
            }
        }
        Ok(())
    }
}

/// League matches managed before the career, up to `most` at `division` and half as many
/// below it: most have a few seasons behind them and some a great many.
fn past(made: Stream, division: u8, most: f64) -> [u32; LEVELS] {
    let mut before = [0; LEVELS];
    before[level_of(division)] += (10.0 + most * made.unit(14).powi(2)) as u32;
    before[level_of(division + 1)] += (0.5 * most * made.unit(15)) as u32;
    before
}

/// What a market did over a career, read off the people when it is over.
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(crate) struct Record {
    /// Jobs left, by why.
    pub left: BTreeMap<u8, usize>,
    /// Managers appointed: caretakers kept on, other clubs' coaches, men taken from a club
    /// and men out of work.
    pub kept: usize,
    pub coaches: usize,
    pub poached: usize,
    pub free: usize,
    /// Of all of them, those who had never managed before.
    pub first_time: usize,
    /// The years a sacked manager who had been appointed in the career was in charge.
    pub tenures: Vec<f64>,
    /// How long everyone sacked was out: months, and whether another job ended it.
    pub out: Vec<(f64, bool)>,
}

#[cfg(test)]
impl Record {
    /// Count what happened in `market` up to `now`. Whoever was in post at `opened` had
    /// his job already.
    pub fn of(market: &Market, opened: SimInstant, now: SimInstant) -> Self {
        let mut record = Self::default();
        for person in &market.people[1..] {
            let jobs: Vec<&Stint> = person.stints.iter().filter(|s| !s.caretaker).collect();
            for (k, stint) in jobs.iter().enumerate() {
                if let Some(cause) = stint.ended {
                    *record.left.entry(cause as u8).or_default() += 1;
                }
                if stint.ended == Some(Cause::Sacked) {
                    let to = stint.to.expect("ended");
                    if stint.from > opened {
                        record.tenures.push(months(stint.from, to) / 12.0);
                    }
                    let gone = if person.active() { now } else { person.since };
                    let next = jobs.get(k + 1).map(|s| s.from);
                    record.out.push((months(to, next.unwrap_or(gone)), next.is_some()));
                }
                if stint.from <= opened {
                    continue;
                }
                let before = person.stints.iter().rev().find(|s| s.from < stint.from);
                let first = k == 0 && person.before.iter().all(|&n| n == 0);
                record.first_time += usize::from(first);
                match before {
                    Some(b) if b.caretaker && b.club == stint.club && b.to == Some(stint.from) => record.kept += 1,
                    Some(b) if b.ended == Some(Cause::Poached) && b.to == Some(stint.from) => record.poached += 1,
                    _ if k == 0 && person.key >> 40 == 3 => record.coaches += 1,
                    _ => record.free += 1,
                }
            }
        }
        record
    }

    pub fn add(&mut self, other: Self) {
        for (cause, n) in other.left {
            *self.left.entry(cause).or_default() += n;
        }
        self.kept += other.kept;
        self.coaches += other.coaches;
        self.poached += other.poached;
        self.free += other.free;
        self.first_time += other.first_time;
        self.tenures.extend(other.tenures);
        self.out.extend(other.out);
    }

    pub fn appointed(&self) -> usize {
        self.kept + self.coaches + self.poached + self.free
    }

    pub fn vacancies(&self) -> usize {
        self.left.values().sum()
    }

    /// The median months out of work of the sacked who came back, and the share of all the
    /// sacked who had by `within` months (Kaplan and Meier's, for those still waiting).
    pub fn waits(&self, within: f64) -> (f64, f64) {
        let mut back: Vec<f64> = self.out.iter().filter(|o| o.1).map(|o| o.0).collect();
        back.sort_by(f64::total_cmp);
        let mut out = self.out.clone();
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut waiting = 1.0;
        for (k, &(t, found)) in out.iter().enumerate() {
            if found && t <= within {
                waiting *= 1.0 - 1.0 / (out.len() - k) as f64;
            }
        }
        (back.get(back.len() / 2).copied().unwrap_or(f64::NAN), 1.0 - waiting)
    }

    pub fn print(&self, seasons: f64) {
        let appointed = self.appointed().max(1) as f64;
        let share = |n: usize| 100.0 * n as f64 / appointed;
        let left = |cause: Cause| self.left.get(&(cause as u8)).copied().unwrap_or(0) as f64 / seasons;
        eprintln!(
            "a season: {:.2} sacked, {:.2} taken by another club, {:.2} retired",
            left(Cause::Sacked), left(Cause::Poached), left(Cause::Retired)
        );
        eprintln!(
            "{} appointed: {:.0}% caretakers kept on, {:.0}% other clubs' coaches, {:.0}% from another club, {:.0}% out of work; {:.0}% had never managed",
            self.appointed(), share(self.kept), share(self.coaches), share(self.poached), share(self.free), share(self.first_time)
        );
        let mut tenures = self.tenures.clone();
        tenures.sort_by(f64::total_cmp);
        let (median, _) = self.waits(0.0);
        eprintln!(
            "sacked after {:.2} years on average (median {:.2}, {} of them); back in work after a median of {median:.1} months ({} of {}); {:.0}% back within a year, {:.0}% within two",
            tenures.iter().sum::<f64>() / tenures.len().max(1) as f64, tenures.get(tenures.len() / 2).copied().unwrap_or(f64::NAN),
            tenures.len(), self.out.iter().filter(|o| o.1).count(), self.out.len(),
            100.0 * self.waits(12.0).1, 100.0 * self.waits(24.0).1
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRIME: SimInstant = SimInstant::from_seconds(9_725 * DAY + 6 * 3_600);

    /// `counts[k]` clubs in division `k + 1`, and `pool` in none.
    fn ladder(counts: &[usize], pool: usize) -> BTreeMap<TeamId, Rung> {
        let mut rungs = BTreeMap::new();
        for (k, &n) in counts.iter().enumerate() {
            for rank in 1..=n {
                let division = k as u8 + 1;
                rungs.insert(TeamId((100 * k + rank) as u64), Rung {
                    division, reputation: jobs::rung(division, Some((rank, n))), plays: true,
                });
            }
        }
        for k in 0..pool {
            let division = counts.len() as u8 + 1;
            rungs.insert(TeamId((900 + k) as u64), Rung { division, reputation: jobs::rung(division, None), plays: false });
        }
        rungs
    }

    /// Seasons of football without the football: every club plays once a week for 38 weeks,
    /// its points drawn, and a board that has seen eight matches sacks a manager by his
    /// recent results. The market is checked after every step.
    fn seasons(seed: u64, counts: &[usize], pool: usize, years: usize, mut each: impl FnMut(&Market, usize)) -> (Market, SimInstant) {
        let rng = WorldRng::new(seed);
        let rungs = ladder(counts, pool);
        let mut market = Market::open(&rng, &rungs, PRIME, None);
        market.check().unwrap();
        let mut under: BTreeMap<TeamId, (u32, f64)> = BTreeMap::new();
        let mut now = PRIME;
        for year in 0..years {
            for week in 0..52 {
                let monday = after(PRIME, 7 * (52 * year as i64 + week));
                loop {
                    let list = market.next_list().map(|(t, team)| (t, 1, team));
                    let start = market.next_start().map(|(t, team)| (t, 0, team));
                    let Some((when, kind, team)) = list.into_iter().chain(start).min().filter(|d| d.0 <= monday) else { break };
                    if kind == 1 {
                        market.settle(&rng, team, when, You::Out, week < 38);
                        // One sacking opens two jobs at the most: a club that lost its man
                        // to another doesn't take a third club's.
                        let opening = market.clubs[&team].opening.as_ref().unwrap();
                        let next = opening.settled.as_ref().unwrap().next as usize;
                        let from_a_club = matches!(market.people[next].work, Work::Manages(_));
                        assert!(!from_a_club || opening.cause != Cause::Poached);
                    } else {
                        market.start(&rng, team, when, false);
                        under.remove(&team);
                    }
                    market.check().unwrap();
                }
                now = monday;
                if week < 38 {
                    for &team in rungs.keys().filter(|&t| rungs[t].plays) {
                        let draw = rng.stream(1, team.0, monday.seconds() as u64, 1);
                        let points = match draw.unit(0) { u if u < 0.38 => 3.0, u if u < 0.62 => 1.0, _ => 0.0 };
                        market.play(team, monday, points, 1.38);
                        let form = under.entry(team).or_default();
                        (form.0, form.1) = (form.0 + 1, 0.9 * form.1 + (points - 1.38));
                        let hazard = 0.009 * libm::exp(-0.35 * form.1);
                        if form.0 > 8 && market.clubs[&team].opening.is_none() && !market.leaving(team) && draw.unit(1) < hazard {
                            market.leaves(&rng, team, monday, Cause::Sacked);
                            market.check().unwrap();
                        }
                    }
                } else if week == 38 {
                    for team in market.season_over(&rng, monday) {
                        market.leaves(&rng, team, monday, Cause::Retired);
                    }
                    market.check().unwrap();
                    each(&market, year);
                }
            }
        }
        (market, now)
    }

    /// Thirty seasons in one division and in three keep every club with one man in charge
    /// and nobody at two (`seasons` checks after each step), lose nobody, and move the jobs
    /// as spec 09 §5.20 and §5.22 say. The shares are checked to four standard errors of
    /// their own noise about bands a tenth either side of the spec's quarter.
    #[test]
    fn thirty_seasons_keep_the_market_whole_and_moving() {
        for (counts, pool, worlds) in [(&[20][..], 0, 6), (&[20, 24][..], 24, 3)] {
            let mut record = Record::default();
            for seed in 1..=worlds {
                let clubs = counts.iter().sum::<usize>() + pool;
                let playing = counts.iter().sum::<usize>();
                let mut before = 0;
                let (market, now) = seasons(seed, counts, pool, 30, |market, _| {
                    assert!(market.free().count() >= playing, "somebody for every club");
                    assert!(market.people.len() >= before, "nobody is forgotten");
                    before = market.people.len();
                });
                // Everyone who ever came is at a club, out of work, or gone for good.
                let count = |f: fn(&Person) -> bool| market.people[1..].iter().filter(|p| f(p)).count();
                let empty = market.clubs.values().filter(|c| c.opening.is_some()).count();
                assert_eq!(count(|p| matches!(p.work, Work::Coaches(_))), clubs);
                assert_eq!(count(|p| matches!(p.work, Work::Manages(_))), clubs - empty);
                let gone = count(|p| !p.active());
                assert_eq!(market.people.len() - 1, 2 * clubs - empty + market.free().count() + gone);
                record.add(Record::of(&market, PRIME, now));
            }
            // Every club that lost its man to another had been picked by one whose man was
            // sacked or retired.
            let left = |cause: Cause| record.left.get(&(cause as u8)).copied().unwrap_or(0);
            assert!(left(Cause::Poached) <= left(Cause::Sacked) + left(Cause::Retired));
            assert!(record.poached > 0 && record.coaches > 0 && record.kept > 0 && record.free > 0);
            let n = record.appointed() as f64;
            for share in [record.kept as f64 / n, record.first_time as f64 / n] {
                let se = (0.25 * 0.75 / n).sqrt();
                assert!((share - 0.25).abs() < 0.10 + 4.0 * se, "{share} of {n}");
            }
            let (median, _) = record.waits(12.0);
            assert!((5.0..=10.0).contains(&median), "{median} months out of work");
            // Spec 09 §10.3: at least one and a half men waiting for every job a season.
            let yearly = record.vacancies() as f64 / (30 * worlds) as f64;
            assert!(counts.iter().sum::<usize>() as f64 >= 1.5 * yearly, "{yearly} vacancies");
        }
    }

    /// You are judged as they are: with a rival's record, reputation and fit you get his
    /// score to the noise, and an application costs what §5.23 says.
    #[test]
    fn you_are_scored_by_the_same_formula() {
        let rng = WorldRng::new(5);
        let rungs = ladder(&[20], 0);
        let mut market = Market::open(&rng, &rungs, PRIME, None);
        let team = TeamId(10);
        let rival = market.free().next().unwrap().id;
        {
            let rival = market.person(rival);
            (rival.reputation, rival.peak, rival.residual) = (45.0, 45.0, 12.0);
            rival.before = [0; LEVELS];
            rival.levels = [60, 0, 0, 0];
        }
        let copy = market.people[rival as usize].clone();
        market.people[YOU as usize] = Person { id: YOU, key: u64::MAX, ..copy };
        let appointed = market.leaves(&rng, team, PRIME, Cause::Sacked);
        let at = after(appointed, -jobs::OFFER_DAYS);
        let (you, them) = (&market.people[0], &market.people[rival as usize]);
        let parts = market.parts(them, team, at, 0.8, 1.0);
        assert_eq!(market.parts(you, team, at, 0.8, 1.0), parts);
        // Worked: 60 matches of 150; a belief of 12 x 1.2/(60 + 30) = 0.16 points a match,
        // which is erf(4 x 0.16/sqrt 2) of the way up; and the reputation's distance.
        assert!((parts.experience - 0.4).abs() < 1e-12);
        assert!((parts.performance - 0.5 * (1.0 + libm::erf(0.64 / std::f64::consts::SQRT_2))).abs() < 1e-12);
        let away = rungs[&team].reputation - them.reputation(at);
        assert!((parts.reputation - (1.0 - away / 40.0)).abs() < 1e-12, "{away}");
        // The noise is drawn for the person and the job, so asking and applying differ by
        // the cost of applying alone.
        let asked = market.yours(&rng, team, at, You::In { applied: false }, 0.8, 9, &[], false).score.unwrap();
        let applied = market.yours(&rng, team, at, You::In { applied: true }, 0.8, 9, &[], false).score.unwrap();
        assert!((asked - applied - 0.03).abs() < 1e-12);
        assert!((asked - parts.score()).abs() < 5.0 * jobs::NOISE);
        assert_eq!(market.yours(&rng, team, at, You::Out, 0.8, 9, &[], false).verdict, jobs::Verdict::Unavailable);
        // A club that sacked him, or you, is not asked again.
        let sacked = Stint {
            club: team, from: PRIME, to: Some(PRIME), caretaker: false, ended: Some(Cause::Sacked), games: 9, points: 9.0, expected: 12.0,
        };
        market.person(YOU).stints.push(sacked);
        market.person(rival).stints.push(sacked);
        assert_eq!(market.yours(&rng, team, at, You::In { applied: true }, 0.8, 9, &[], false).verdict, jobs::Verdict::Ineligible);
        market.settle(&rng, team, at, You::Out, true);
        let settled = market.clubs[&team].opening.as_ref().unwrap().settled.as_ref().unwrap();
        assert!(settled.list.len() == SHORTLIST && settled.list.iter().all(|c| c.who != rival));
    }

    /// In work you come to a club's mind as often as another manager would in your place,
    /// your club says no as often as theirs do, and nothing the others do depends on you.
    #[test]
    fn a_bigger_club_may_ask_for_you_as_for_anyone() {
        let rng = WorldRng::new(5);
        let rungs = ladder(&[20, 24], 0);
        let (yours, theirs) = (TeamId(15), TeamId(16));
        let mut market = Market::open(&rng, &rungs, PRIME, Some((yours, after(PRIME, -365))));
        let twin = market.clubs[&theirs].manager;
        for id in [YOU, twin] {
            let person = market.person(id);
            (person.reputation, person.peak, person.clause, person.before) = (45.0, 45.0, false, [90, 0, 0, 0]);
        }
        let settle = |market: &Market, team: TeamId, day: i64, cause: Cause, you: You| {
            let mut market = market.clone();
            let appointed = market.leaves(&rng, team, after(PRIME, day), cause);
            market.settle(&rng, team, after(appointed, -jobs::OFFER_DAYS), you, true);
            market
        };
        let of = |market: &Market, team: TeamId| market.clubs[&team].opening.as_ref().unwrap().settled.clone().unwrap();
        let (mut n, mut asked, mut listed, mut refused, mut free) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for day in 0..500 {
            for team in (2..=9).map(TeamId) {
                let out = settle(&market, team, day, Cause::Sacked, You::Out);
                let [silent, applied] = [false, true].map(|applied| settle(&market, team, day, Cause::Sacked, You::In { applied }));
                let (out, silent, applied) = {
                    assert!(out.people == silent.people && out.people == applied.people);
                    (of(&out, team), of(&silent, team), of(&applied, team))
                };
                assert!(out.list == silent.list && out.list == applied.list && out.next == silent.next && out.next == applied.next);
                assert_eq!(out.yours.verdict, jobs::Verdict::Unavailable);
                n += 1.0;
                asked += f64::from(u8::from(silent.yours.verdict != jobs::Verdict::NotConsidered));
                listed += f64::from(u8::from(out.list.iter().any(|c| c.who == twin)));
                match applied.yours.verdict {
                    jobs::Verdict::Offered => free += 1.0,
                    jobs::Verdict::Refused => refused += 1.0,
                    verdict => assert_eq!(verdict, jobs::Verdict::Missed),
                }
                // A club that lost its man to another asks for nobody's.
                let poached = settle(&market, team, day, Cause::Poached, You::In { applied: true });
                assert_eq!(of(&poached, team).yours.verdict, jobs::Verdict::Unavailable);
            }
            // No step up: they don't come for you, though you may go to them.
            for team in [16, 101].map(TeamId) {
                let [silent, applied] = [false, true]
                    .map(|applied| of(&settle(&market, team, day, Cause::Sacked, You::In { applied }), team).yours.verdict);
                assert!(silent == jobs::Verdict::NotConsidered && applied != jobs::Verdict::NotConsidered);
            }
        }
        // His twin is one more name to beat, which takes a little off.
        let (a, b) = (asked / n, listed / n);
        let se = (a * (1.0 - a) / n + b * (1.0 - b) / n).sqrt();
        assert!(b > 0.05 && (a - b).abs() < 4.0 * se + 0.05 * b, "asked {a}, the twin listed {b}, {n} jobs");
        let (heard, share) = (refused + free, refused / (refused + free));
        let expected = 1.0 - jobs::RELEASED;
        assert!((share - expected).abs() < 4.0 * (expected * (1.0 - expected) / heard).sqrt(), "{share} of {heard} refused");
        // Newly appointed, nobody comes for you.
        market.person(YOU).since = after(PRIME, -30);
        for team in (2..=9).map(TeamId) {
            let settled = of(&settle(&market, team, 0, Cause::Sacked, You::In { applied: false }), team);
            assert_eq!(settled.yours.verdict, jobs::Verdict::NotConsidered);
        }
    }

    /// Out of work a name of 30 fades by §5.17's half-life of 24 months towards 35% of its
    /// peak, 10.5, for a year and then no more. Worked: 10.5 + 19.5/2^(1/4) after six months
    /// and 10.5 + 19.5/2^(1/2) after twelve. Settling it on the way changes nothing.
    #[test]
    fn a_name_fades_for_a_year_out_of_work() {
        let market = Market::open(&WorldRng::new(5), &ladder(&[20], 0), PRIME, None);
        let you = market.people[YOU as usize].clone();
        let on = |months: f64| SimInstant::from_seconds(PRIME.seconds() + (months * MONTH) as i64);
        for (out, expected) in [(0.0, 30.0), (6.0, 26.897_481), (12.0, 24.288_582), (13.0, 24.288_582), (60.0, 24.288_582)] {
            assert!((you.reputation(on(out)) - expected).abs() < 1e-5, "{out} months: {}", you.reputation(on(out)));
            for stop in [3.0, 11.0, 12.0, 30.0] {
                let mut settled = you.clone();
                settled.settle_reputation(on(f64::min(stop, out)));
                assert!((settled.reputation(on(out)) - expected).abs() < 1e-5, "settled at {stop}");
            }
        }
    }

    /// §5.22's chances by age, and as many retire as they add up to.
    #[test]
    fn managers_retire_by_their_age() {
        assert_eq!([59.9, 60.0, 65.9, 66.0, 70.9, 71.0].map(Market::retires), [0.02, 0.08, 0.08, 0.15, 0.15, 0.25]);
        let (mut mean, mut variance, mut went) = (0.0, 0.0, 0.0);
        for seed in 1..=60 {
            let rng = WorldRng::new(seed);
            let mut market = Market::open(&rng, &ladder(&[20, 24], 24), PRIME, None);
            let at = after(PRIME, 266);
            for person in market.people[1..].iter().filter(|p| p.active()) {
                let p = Market::retires(person.age(at));
                (mean, variance) = (mean + p, variance + p * (1.0 - p));
            }
            let retired = market.season_over(&rng, at);
            went += (retired.len() + market.people.iter().filter(|p| p.work == Work::Retired).count()) as f64;
        }
        assert!((went - mean).abs() < 4.0 * f64::sqrt(variance), "{went} went, {mean} expected");
    }

    /// What the market gives without a match engine, to fit its numbers by (ignored
    /// diagnostic): `N` careers of `SEASONS` seasons, in the Premier League alone and in a
    /// world of three divisions' clubs.
    #[test]
    #[ignore]
    fn diag_managers_market() {
        let env = |k: &str, d: usize| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (worlds, years) = (env("N", 20), env("SEASONS", 30));
        for (counts, pool) in [(&[20][..], 0), (&[20, 24][..], 24)] {
            let mut record = Record::default();
            let mut free = vec![0.0; years];
            for seed in 1..=worlds {
                let (market, now) = seasons(seed as u64, counts, pool, years, |market, year| {
                    free[year] += market.free().filter(|p| p.has_managed()).count() as f64 / worlds as f64;
                });
                record.add(Record::of(&market, PRIME, now));
            }
            eprintln!("--- {counts:?} and {pool} below");
            record.print((worlds * years) as f64);
            let yearly = record.vacancies() as f64 / (worlds * years) as f64;
            let lowest = free.iter().copied().fold(f64::INFINITY, f64::min);
            eprintln!(
                "{yearly:.1} vacancies a season; out of work at a season's end {:.1}, at the least {lowest:.1} ({:.2} times)",
                free.iter().sum::<f64>() / years as f64, lowest / yearly
            );
        }
    }
}

