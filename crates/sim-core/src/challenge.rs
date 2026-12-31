//! Challenges a career can start with (spec 10 §5.12, planning/m9-challenges-plan.md): a
//! handicap or a rule to keep, something to reach, and the seasons to do it in. `world`
//! judges one from what happened; nothing in play reads it, beyond the made-up order that
//! two of them open with.

use serde::{Deserialize, Serialize};

use crate::{Decision, SimInstant};

/// The model new careers get.
pub const MODEL: u8 = 1;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    /// Twelve points down on the first day, and to stay up.
    Adrift,
    /// Nobody to sign for three seasons, and to end them no lower than he began.
    Homegrown,
    /// From the lowest division to the top one in five seasons.
    Climb,
    /// The last four of a cup from below the top division in five seasons.
    Cup,
    /// First in his division in five seasons, and no fee paid for anybody.
    Thrift,
    /// Out of work on the first day, and to a club in the top division in five seasons.
    Jobless,
}

impl Kind {
    pub const ALL: [Kind; 6] = [Kind::Adrift, Kind::Homegrown, Kind::Climb, Kind::Cup, Kind::Thrift, Kind::Jobless];

    /// What the command line and the desktop call it.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Adrift => "adrift",
            Kind::Homegrown => "homegrown",
            Kind::Climb => "climb",
            Kind::Cup => "cup",
            Kind::Thrift => "thrift",
            Kind::Jobless => "jobless",
        }
    }

    /// How many seasons there are to do it in, the first one included.
    pub fn seasons(self) -> u16 {
        match self {
            Kind::Adrift => 1,
            Kind::Homegrown => 3,
            Kind::Climb | Kind::Cup | Kind::Thrift | Kind::Jobless => 5,
        }
    }

    /// The order it opens with. Twelve points is what the EFL takes for administration
    /// (planning/rules/insolvency.md); a ban of 1,095 days covers six windows.
    pub fn order(self) -> Option<Decision> {
        match self {
            Kind::Adrift => Some(Decision::Deduct(12)),
            Kind::Homegrown => Some(Decision::RegistrationBan { days: 1_095, renewals: false }),
            _ => None,
        }
    }
}

impl std::str::FromStr for Kind {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        Kind::ALL.into_iter().find(|kind| kind.name() == name).ok_or_else(|| format!("no challenge is called {name}"))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Open,
    Won,
    Lost,
}

/// What settled it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "why")]
pub enum Why {
    /// In the division he began in, or a higher one, when the time was up.
    Stayed,
    /// Up to the top division.
    Reached,
    /// In the last four of a cup.
    Cup { name: String },
    /// First in his division.
    Title,
    /// He was in charge of a club in the top division.
    Job { club: String },
    /// He paid a fee, in pounds.
    Fee { player: String, pounds: i64 },
    /// He no longer has the club.
    Left,
    /// In a lower division than he began in.
    Down,
    /// The seasons ran out.
    Late,
}

/// A finished season of the club that took the challenge.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Year {
    pub ends: SimInstant,
    /// Whether it finished first in its division.
    pub first: bool,
    /// The division it plays in next, one below the lowest if it has left them all.
    pub next: u8,
}

/// What a challenge is judged on, all of it past.
#[derive(Clone, Debug, Default)]
pub(crate) struct Facts {
    /// The division the club opened in.
    pub opened: u8,
    /// Its finished seasons, the opening one first.
    pub years: Vec<Year>,
    /// When the manager lost it or walked out.
    pub left: Option<SimInstant>,
    /// The first fee he paid.
    pub fee: Option<(SimInstant, Why)>,
    /// The first time he had the club in a cup's last four from below the top division.
    pub cup: Option<(SimInstant, Why)>,
    /// The first time he had a club in the top division.
    pub job: Option<(SimInstant, Why)>,
}

/// How it stands: the first thing to settle it does so for good. A season's end comes before
/// anything else of that moment, so a club that goes out of the divisions, which ends its
/// manager's job, has gone down.
pub(crate) fn judge(kind: Kind, facts: &Facts) -> Option<(SimInstant, Outcome, Why)> {
    let last = usize::from(kind.seasons());
    let stayed = |year: &Year| if year.next <= facts.opened { (Outcome::Won, Why::Stayed) } else { (Outcome::Lost, Why::Down) };
    let ends = facts.years.iter().take(last).enumerate().filter_map(|(k, year)| {
        let done = match kind {
            Kind::Adrift | Kind::Homegrown => (k + 1 == last).then(|| stayed(year)),
            Kind::Climb => (year.next == 1).then_some((Outcome::Won, Why::Reached)),
            Kind::Thrift => year.first.then_some((Outcome::Won, Why::Title)),
            Kind::Cup | Kind::Jobless => None,
        };
        let (outcome, why) = done.or_else(|| (k + 1 == last).then_some((Outcome::Lost, Why::Late)))?;
        Some((year.ends, outcome, why))
    });
    let fee = facts.fee.clone().filter(|_| kind == Kind::Thrift).map(|(at, why)| (at, Outcome::Lost, why));
    let cup = facts.cup.clone().filter(|_| kind == Kind::Cup).map(|(at, why)| (at, Outcome::Won, why));
    // A club that goes up with him in charge does so at a season's end, the last included.
    let job = facts.job.clone().filter(|_| kind == Kind::Jobless).map(|(at, why)| (at, Outcome::Won, why));
    let left = facts.left.filter(|_| kind != Kind::Jobless).map(|at| (at, Outcome::Lost, Why::Left));
    job.into_iter().chain(ends).chain(fee).chain(cup).chain(left).min_by_key(|&(at, ..)| at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(day: i64) -> SimInstant {
        SimInstant::from_seconds(day * 86_400)
    }

    /// Seasons of 365 days: where the club goes after each, and whether it was first.
    fn years(of: &[(u8, bool)]) -> Vec<Year> {
        (1..).zip(of).map(|(k, &(next, first))| Year { ends: at(k * 365), first, next }).collect()
    }

    fn found(kind: Kind, facts: &Facts) -> Option<(i64, Outcome, Why)> {
        judge(kind, facts).map(|(at, outcome, why)| (at.seconds() / 86_400, outcome, why))
    }

    /// Every path of three divisions over a challenge's seasons, 3^5 of them at most, judged
    /// against the rule in words.
    #[test]
    fn every_path_through_the_divisions_is_judged_by_the_rule() {
        for kind in [Kind::Adrift, Kind::Homegrown, Kind::Climb] {
            let last = usize::from(kind.seasons());
            for path in 0..3_u32.pow(last as u32) {
                let steps: Vec<(u8, bool)> = (0..last as u32).map(|k| ((path / 3_u32.pow(k) % 3) as u8 + 1, false)).collect();
                for opened in 1..=3 {
                    let facts = Facts { opened, years: years(&steps), ..Facts::default() };
                    let expected = match kind {
                        Kind::Climb => match steps.iter().position(|&(next, _)| next == 1) {
                            Some(k) => (365 * (k as i64 + 1), Outcome::Won, Why::Reached),
                            None => (365 * last as i64, Outcome::Lost, Why::Late),
                        },
                        _ if steps[last - 1].0 <= opened => (365 * last as i64, Outcome::Won, Why::Stayed),
                        _ => (365 * last as i64, Outcome::Lost, Why::Down),
                    };
                    assert_eq!(found(kind, &facts), Some(expected), "{kind:?} {opened} {steps:?}");
                }
            }
        }
    }

    /// What settles it first settles it: adding anything later changes nothing, and adding
    /// anything earlier takes its place.
    #[test]
    fn the_first_thing_to_settle_it_stands() {
        let fee = |day| Some((at(day), Why::Fee { player: "A".into(), pounds: 1 }));
        let cup = |day| Some((at(day), Why::Cup { name: "Cup".into() }));
        let title = Facts { opened: 1, years: years(&[(1, false), (1, true)]), ..Facts::default() };
        for day in 1..1_000 {
            let paid = found(Kind::Thrift, &Facts { fee: fee(day), ..title.clone() }).unwrap();
            assert_eq!((paid.0, paid.1), if day < 730 { (day, Outcome::Lost) } else { (730, Outcome::Won) });
            let gone = found(Kind::Thrift, &Facts { left: Some(at(day)), ..title.clone() }).unwrap();
            assert_eq!(gone, if day < 730 { (day, Outcome::Lost, Why::Left) } else { (730, Outcome::Won, Why::Title) });
            let won = found(Kind::Cup, &Facts { cup: cup(day), left: Some(at(500)), ..title.clone() }).unwrap();
            assert_eq!((won.0, won.1), if day <= 500 { (day, Outcome::Won) } else { (500, Outcome::Lost) });
        }
        // Neither a cup nor a fee nor a job settles any other.
        let job = |day| Some((at(day), Why::Job { club: "B".into() }));
        for kind in Kind::ALL {
            let facts = Facts { opened: 2, fee: fee(1), cup: cup(1), job: job(1), ..Facts::default() };
            assert_eq!(found(kind, &facts).is_some(), matches!(kind, Kind::Thrift | Kind::Cup | Kind::Jobless), "{kind:?}");
        }
        // Going up on the last day of the last season is in time, a day later is not, and
        // losing a job on the way costs nothing.
        for day in 1..=2_000 {
            let facts = Facts { opened: 2, years: years(&[(2, false); 5]), job: job(day), left: Some(at(9)), ..Facts::default() };
            let expected = if day <= 1_825 { (day, Outcome::Won, Why::Job { club: "B".into() }) } else { (1_825, Outcome::Lost, Why::Late) };
            assert_eq!(found(Kind::Jobless, &facts), Some(expected));
        }
    }

    /// Nothing is settled before the last season unless something settles it, and always then.
    #[test]
    fn time_runs_out_when_it_says() {
        for kind in Kind::ALL {
            let last = usize::from(kind.seasons());
            for played in 0..=last + 2 {
                let facts = Facts { opened: 2, years: years(&vec![(2, false); played]), ..Facts::default() };
                assert_eq!(found(kind, &facts).map(|f| f.0), (played >= last).then_some(365 * last as i64), "{kind:?}");
            }
            assert_eq!(kind.name().parse::<Kind>(), Ok(kind));
        }
    }

    #[test]
    fn going_out_of_the_divisions_is_going_down() {
        let facts = Facts { opened: 3, years: years(&[(4, false)]), left: Some(at(365)), ..Facts::default() };
        assert_eq!(found(Kind::Adrift, &facts), Some((365, Outcome::Lost, Why::Down)));
        assert_eq!(found(Kind::Climb, &facts), Some((365, Outcome::Lost, Why::Left)));
    }
}
