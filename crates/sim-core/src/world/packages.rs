//! Managers' contracts in a career (`crate::packages`, staff model 3): what each club's
//! manager costs it, in the books and the forecast alike, and what the pages show of it.
//!
//! A club's running costs in the opening packs hold its manager with the rest of the staff.
//! So its account for the staff gives up what a manager usually costs such a club, and the
//! head coach's takes what its own really does: a club that pays the usual man for the
//! whole of a month spends what it would have without the rule, to the penny.

use chrono::NaiveDate;

use super::{SimInstant, World, WorldError};
use crate::finance::books::{Books, REVENUE, Schedule};
use crate::finance::command::Command;
use crate::finance::ledger::{Line, Reason};
use crate::managers::{Cause, Market, YOU};
use crate::packages::{self, Package, PackageView, TermsView};
use crate::TeamId;

/// The head coach's account.
pub(super) const COACH: u16 = 5120;

/// What a club's managers cost it, as known at the end of a day.
#[derive(Clone, Debug, Default)]
pub(super) struct Bill {
    /// From when to when each was paid, and what he was on for a year, in pence.
    spells: Vec<(NaiveDate, Option<NaiveDate>, i128)>,
    /// When the next man starts, if the last has gone.
    next: Option<NaiveDate>,
    /// Pay-offs and what was paid for managers in work, on their days.
    payoffs: Vec<(NaiveDate, i128)>,
    bought: Vec<(NaiveDate, i128)>,
    /// What other clubs paid for its own.
    sold: Vec<(NaiveDate, i128)>,
}

/// The managers' part of a club's costs over some days, in pence.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Costs {
    /// The manager's wages.
    pub pay: i128,
    /// On the head coach's account: his wages, pay-offs and what was paid for him.
    pub coach: i128,
    /// What the staff's account has over its plan: less the usual man, and the tax on what
    /// the club's own is paid beyond him.
    pub staff: i128,
    /// What other clubs paid for its managers.
    pub sold: i128,
}

fn date(at: SimInstant) -> NaiveDate {
    at.to_london().date()
}

/// What a club is planned to earn in a year, Europe left out.
fn revenue(schedule: &Schedule) -> i128 {
    REVENUE.iter().map(|&account| i128::from(schedule.annual(account).pence())).sum()
}

/// What `club` was planned to earn in the year it agreed `package`. The first managers'
/// contracts are older than the books.
fn income(books: &Books, club: u32, package: &Package) -> i128 {
    let opened = books.ledger().opened(club).unwrap_or(NaiveDate::MIN);
    let day = date(package.agreed).max(opened);
    let schedule = books.schedule_at(club, day).or_else(|| books.schedule_at(club, day.pred_opt()?));
    schedule.map_or(0, revenue)
}

impl Bill {
    /// The days of `[first, last]` in `[from, to)`.
    fn days((first, last): (NaiveDate, NaiveDate), from: NaiveDate, to: Option<NaiveDate>) -> i128 {
        let after = last.succ_opt().expect("a date");
        i128::from((to.map_or(after, |to| to.min(after)) - from.max(first)).num_days().max(0))
    }

    /// The managers' part of the costs from `first` to `last`, in a season the club plans
    /// to earn `income` in, with `tax` percent on its wages. Before the first contract, and
    /// from the start of a man not yet known, the club pays the usual wage.
    pub fn over(&self, income: i128, tax: i128, span: (NaiveDate, NaiveDate)) -> Costs {
        let usual = packages::usual(income);
        let part = |yearly: i128, from: NaiveDate, to: Option<NaiveDate>| yearly * Self::days(span, from, to) / 365;
        let mut pay: i128 = self.spells.iter().map(|&(from, to, yearly)| part(yearly, from, to)).sum();
        pay += part(usual, NaiveDate::MIN, self.spells.first().map(|s| s.0));
        if !self.spells.is_empty() && let Some(next) = self.next {
            pay += part(usual, next, None);
        }
        let on = |list: &[(NaiveDate, i128)]| -> i128 { list.iter().filter(|(day, _)| span.0 <= *day && *day <= span.1).map(|(_, v)| v).sum() };
        let usual = part(usual, NaiveDate::MIN, None);
        let wages = pay + on(&self.payoffs);
        Costs { pay, coach: wages + on(&self.bought), staff: (wages - usual) * tax / 100 - usual, sold: on(&self.sold) }
    }
}

impl World {
    /// Whether managers have contracts: staff model 3, where managers are people.
    pub(super) fn has_packages(&self) -> bool {
        self.staff_rule().is_some_and(|(_, model)| model >= 3) && self.board_model() >= 4
    }

    /// What `club`'s managers cost it, as known at the end of `today`; `None` without the rule.
    pub(super) fn managers_bill(&self, club: u32, today: NaiveDate) -> Option<Bill> {
        if !self.has_packages() {
            return None;
        }
        let books = self.books()?;
        let market = self.market()?;
        let dugout = market.clubs.get(&TeamId(u64::from(club)))?;
        let mut bill = Bill::default();
        for package in dugout.packages.iter().filter(|p| date(p.from) <= today) {
            let money = income(books, club, package);
            let ended = package.ended.filter(|&(at, _)| date(at) <= today);
            bill.spells.push((date(package.from), ended.map(|(at, _)| date(at)), package.yearly(money)));
            match ended {
                Some((at, Some(Cause::Sacked))) => bill.payoffs.push((date(at), package.payoff(money, at))),
                Some((at, Some(Cause::Poached))) => bill.sold.push((date(at), package.compensation(money, at))),
                _ => {}
            }
            if let Some(theirs) = package.bought {
                let left = market.clubs[&theirs].packages.iter().find(|p| {
                    p.who == package.who && p.ended == Some((package.from, Some(Cause::Poached)))
                }).expect("he left them for this club");
                let price = left.compensation(income(books, theirs.0 as u32, left), package.from);
                bill.bought.push((date(package.from), price));
            }
        }
        // The one who comes next is known by his day before he is known by name.
        let later = dugout.packages.iter().find(|p| date(p.from) > today).map(|p| p.from);
        let gone = bill.spells.last().is_none_or(|(_, to, _)| to.is_some());
        bill.next = later.or_else(|| dugout.opening.as_ref().map(|o| o.appointed)).filter(|_| gone).map(date);
        Some(bill)
    }

    /// `Bill::over` for a season on `schedule`, never leaving the staff less than nothing.
    pub(super) fn manager_costs(&self, bill: &Bill, club: u32, schedule: &Schedule, span: (NaiveDate, NaiveDate), staff: i128) -> Costs {
        let books = self.books().expect("a career that pays managers has books");
        let tax = schedule.payroll_tax.map_or_else(|| books.payroll_tax(club, span.0), i128::from);
        let costs = bill.over(revenue(schedule), tax, span);
        Costs { staff: costs.staff.max(-staff), ..costs }
    }

    /// The head coach's wages from `from` to `to` as they stand on `day`, for a league's
    /// cost rule. Pay-offs and what clubs pay one another are left out: they are for
    /// losing a coach, not for having one.
    pub(super) fn coach_pay(&self, club: u32, (from, to): (NaiveDate, NaiveDate), day: NaiveDate) -> i128 {
        let Some(bill) = self.managers_bill(club, day) else { return 0 };
        let books = self.books().expect("books");
        let Some(schedule) = books.schedule_at(club, day).or_else(|| books.schedule_at(club, day.pred_opt()?)) else { return 0 };
        bill.over(revenue(schedule), 0, (from, to)).pay
    }

    /// What the staff's planned pay holds for the usual manager over `days`, on `day`'s plan.
    pub(super) fn usual_coach(&self, club: u32, day: NaiveDate, days: i64) -> i128 {
        if !self.has_packages() {
            return 0;
        }
        let schedule = self.books().and_then(|books| books.schedule_at(club, day));
        schedule.map_or(0, |s| packages::usual(revenue(s)) * i128::from(days.max(0)) / 365)
    }

    /// The other clubs' money for `club`'s managers from `first` to `day`, on its books.
    pub(super) fn post_compensation(&mut self, club: u32, day: NaiveDate, amount: i128) -> Result<(), WorldError> {
        if amount <= 0 {
            return Ok(());
        }
        let amount = super::finance::to_pence(amount)?;
        self.post(Command::Post {
            request: super::finance::request(format!("manager/{club}/{day}"), club, day, Reason::Receipt,
                "paid by another club for the manager".into(), vec![Line::debit(1000, amount), Line::credit(COACH, amount)]),
        })
    }

    /// The contract `team`'s manager has today, for the pages: whole pounds.
    pub(super) fn package_view(&self, market: &Market, team: TeamId) -> Option<PackageView> {
        if !self.has_packages() {
            return None;
        }
        let package = market.clubs.get(&team)?.packages.last().filter(|p| p.ended.is_none())?;
        let money = income(self.books()?, team.0 as u32, package);
        let pounds = |pence: i128| (pence / 100) as i64;
        Some(PackageView {
            yearly: pounds(package.yearly(money)),
            until: crate::contract::last_day(package.until),
            payoff: pounds(package.payoff(money, self.now)),
            compensation: pounds(package.compensation(money, self.now)),
        })
    }

    /// What `club` offers you for the job it has settled its list for: £ a year, and to when.
    pub(super) fn terms_offered(&self, club: TeamId) -> Option<TermsView> {
        if !self.has_packages() {
            return None;
        }
        let package = self.market()?.terms(&self.rng, club, YOU)?;
        let yearly = package.yearly(income(self.books()?, club.0 as u32, &package));
        Some(TermsView { yearly: (yearly / 100) as i64, until: crate::contract::last_day(package.until) })
    }

    /// What you have earned from football so far, pay-offs included, in £.
    pub(super) fn earned(&self) -> Option<i64> {
        if !self.has_packages() {
            return None;
        }
        let today = date(self.now);
        let books = self.books()?;
        let mut pence = 0;
        for (&team, dugout) in &self.market()?.clubs {
            for package in dugout.packages.iter().filter(|p| p.who == YOU) {
                let money = income(books, team.0 as u32, package);
                let to = package.ended.map_or(today, |(at, _)| date(at));
                pence += package.yearly(money) * i128::from((to - date(package.from)).num_days().max(0)) / 365;
                if let Some((at, Some(Cause::Sacked))) = package.ended {
                    pence += package.payoff(money, at);
                }
            }
        }
        Some((pence / 100) as i64)
    }

    /// What `team` paid the man who left it at `at` to go, or was paid for him, in £.
    pub fn parting(&self, team: TeamId, at: SimInstant) -> Option<i64> {
        if !self.has_packages() {
            return None;
        }
        let package = self.market()?.clubs.get(&team)?.packages.iter().find(|p| p.ended.is_some_and(|(ended, why)| ended == at && why.is_some()))?;
        let money = income(self.books()?, team.0 as u32, package);
        let pence = match package.ended?.1? {
            Cause::Sacked => package.payoff(money, at),
            Cause::Poached => package.compensation(money, at),
            _ => return None,
        };
        Some((pence / 100) as i64)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::super::market::tests::{career, london, play_until};
    use super::*;
    use crate::Until;
    use chrono::Datelike;
    use crate::finance::ledger::Period;

    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    /// A market's career in England whose boards can sack, so that its managers have contracts.
    fn with_contracts() -> World {
        let mut world = career(3);
        world.enable_sackings().unwrap();
        world.enable_staff().unwrap();
        assert!(world.has_packages());
        world
    }

    /// Worked by hand, in a club that plans to earn £36.5m a year, so that the usual man
    /// costs it £730,000, £2,000 a day, with 10% tax on wages. Its man is on £1,095,000,
    /// £3,000 a day, and is sacked on the 11th for £50,000; the next, on £365,000 or £1,000
    /// a day, starts on the 21st and costs £20,000.
    #[test]
    fn a_month_of_two_managers_is_the_sum_on_paper() {
        let pounds = |v: i128| v * 100;
        let bill = Bill {
            spells: vec![(d(2026, 8, 1), Some(d(2026, 10, 11)), pounds(1_095_000)), (d(2026, 10, 21), None, pounds(365_000))],
            next: None,
            payoffs: vec![(d(2026, 10, 11), pounds(50_000))],
            bought: vec![(d(2026, 10, 21), pounds(20_000))],
            sold: Vec::new(),
        };
        let income = pounds(36_500_000);
        let costs = bill.over(income, 10, (d(2026, 10, 1), d(2026, 10, 31)));
        // Ten days at £3,000 and eleven at £1,000; 31 days of the usual man are £62,000.
        assert_eq!(costs.pay, pounds(41_000));
        assert_eq!(costs.coach, pounds(111_000));
        assert_eq!(costs.staff, pounds((91_000 - 62_000) / 10 - 62_000));
        // Split anywhere, a month comes to the same.
        for day in 2..=31 {
            let parts = [(1, day - 1), (day, 31)].map(|(a, b)| bill.over(income, 0, (d(2026, 10, a), d(2026, 10, b))));
            assert_eq!(parts[0].coach + parts[1].coach, costs.coach, "{day}");
            assert_eq!(parts[0].staff + parts[1].staff, -pounds(62_000), "{day}");
        }
        // Until anyone is known, and after a man who is yet to come, the club pays the usual wage.
        let nobody = Bill::default().over(income, 10, (d(2026, 10, 1), d(2026, 10, 31)));
        assert_eq!(nobody, Costs { pay: pounds(62_000), coach: pounds(62_000), staff: -pounds(62_000), sold: 0 });
        let waiting = Bill { spells: vec![bill.spells[0]], next: Some(d(2026, 10, 21)), ..Bill::default() };
        assert_eq!(waiting.over(income, 10, (d(2026, 10, 1), d(2026, 10, 31))).pay, pounds(30_000 + 22_000));
    }

    /// Four months of England with contracts for the managers. Each club's head coach's
    /// account holds what its contracts come to by the day, the staff's plan is lighter by
    /// the usual man, and what clubs pay for each other's managers is what they get.
    #[test]
    fn the_books_hold_what_the_contracts_say() {
        let mut world = with_contracts();
        play_until(&mut world, london(2027, 1, 2), Until::FullTime);
        let books = world.books().unwrap();
        let market = world.market().unwrap();
        let mut opened: BTreeMap<NaiveDate, usize> = BTreeMap::new();
        let (mut sacked, mut bought, mut sold) = (0, 0, 0);
        for (&team, dugout) in &market.clubs {
            let club = team.0 as u32;
            let from = books.ledger().opened(club).unwrap();
            *opened.entry(from).or_default() += 1;
            let to = d(2026, 12, 31);
            let schedule = books.schedule_at(club, to).unwrap();
            let (income, tax) = (revenue(schedule), books.payroll_tax(club, to));
            let on = |account: u16| -> i128 {
                books.ledger().journals_of(club)
                    .filter(|j| j.request.reason != Reason::Opening && j.request.effective <= to)
                    .flat_map(|j| &j.request.lines).filter(|l| l.account == account).map(|l| i128::from(l.amount.pence())).sum()
            };
            // Day by day: whoever was in charge that day, at the usual wage before anyone.
            let (mut wages, mut lumps) = (0.0, 0.0);
            let mut day = from;
            while day <= to {
                let on_it = dugout.packages.iter().find(|p| date(p.from) <= day && p.ended.is_none_or(|(at, _)| day < date(at)));
                wages += match on_it {
                    Some(package) => package.yearly(income) as f64,
                    None if day < date(dugout.packages[0].from) => income as f64 / 50.0,
                    None => 0.0,
                } / 365.0;
                day = day.succ_opt().unwrap();
            }
            for package in &dugout.packages {
                match package.ended {
                    Some((at, Some(Cause::Sacked))) => {
                        lumps += package.payoff(income, at) as f64;
                        sacked += 1;
                    }
                    Some((at, Some(Cause::Poached))) => sold += package.compensation(income, at),
                    _ => {}
                }
            }
            let fees: i128 = world.managers_bill(club, to).unwrap().bought.iter().map(|(_, v)| v).sum();
            bought += fees;
            let taken: i128 = books.ledger().journals_of(club).filter(|j| j.request.key.starts_with("manager/"))
                .flat_map(|j| &j.request.lines).filter(|l| l.account == COACH).map(|l| -i128::from(l.amount.pence())).sum();
            // A month's sum is cut to the penny for each contract in it.
            let slack = 4.0 * 3.0;
            let coach = (on(COACH) + taken - fees) as f64;
            assert!((coach - wages - lumps).abs() < slack, "{club}: {coach} against {wages} and {lumps}");
            let days = f64::from((to - from).num_days() as i32 + 1);
            let usual = income as f64 / 50.0 / 365.0 * days;
            let plan = schedule.annual(crate::finance::turn::STAFF).pence() as f64 / 365.0 * days;
            let staff = plan - usual + (wages + lumps - usual) * tax as f64 / 100.0;
            assert!((on(crate::finance::turn::STAFF) as f64 - staff).abs() < slack, "{club}: {} against {staff}", on(5130));
        }
        assert_eq!((opened.len(), bought), (1, sold));
        assert!(sacked >= 3, "{sacked} sacked");
    }

    /// In a month when a club sacks one manager and the next one starts, the forecast made
    /// the day after he does has the overheads the books post at the month's end.
    #[test]
    fn the_forecast_knows_a_sacking() {
        let mut world = with_contracts();
        let both = |world: &World| world.market()?.clubs.iter().find_map(|(&team, dugout)| {
            let [.., one, two] = &dugout.packages[..] else { return None };
            let (gone, why) = one.ended?;
            let period = Period::of(date(gone));
            let known = Period::of(date(two.from)) == period && date(two.from) < world.today() && world.today() < period.last_day();
            (why == Some(Cause::Sacked) && known).then_some((team.0 as u32, period))
        });
        while both(&world).is_none() {
            let next = SimInstant::from_seconds(world.now().seconds() + 86_400);
            assert!(world.today() < d(2027, 5, 1), "nobody was replaced within a month");
            play_until(&mut world, next, Until::Instant(next));
        }
        let (club, period) = both(&world).unwrap();
        let overheads = |world: &World| -> i128 {
            let forecast = world.forecast(club, crate::CashScenario::Base).unwrap();
            forecast.flows.iter().filter(|f| f.what == "overheads" && f.date == period.last_day()).map(|f| -f.amount).sum()
        };
        let expected = overheads(&world);
        let end = london(period.last_day().year(), period.last_day().month(), period.last_day().day());
        let end = SimInstant::from_seconds(end.seconds() + 2 * 86_400);
        play_until(&mut world, end, Until::Instant(end));
        let key = format!("overheads/{club}/{period}");
        let posted: i128 = world.books().unwrap().ledger().journals_of(club).filter(|j| j.request.key.starts_with(&key))
            .flat_map(|j| &j.request.lines).filter(|l| l.amount.pence() > 0).map(|l| i128::from(l.amount.pence())).sum();
        assert!(expected > 0 && posted == expected, "{club} in {period}: {posted} against {expected}");
    }

    /// What managers are paid and what sackings cost (`PACK`, `SEED`, `SEASONS`, and `STAFF=2` for
    /// managers without contracts), a line for
    /// each division: a year's pay in the middle of it, the least and the most, as money and
    /// as a share of what the club earns, then a season's sackings, what they cost, and the
    /// managers other clubs came and paid for.
    #[test]
    #[ignore = "diagnostic: run in release"]
    fn diag_packages() {
        let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
        let mut world = super::super::health::tests::strongest(&pack, env("SEED", 1));
        world.set_market_assistant(true).unwrap();
        world.enable_scouting().unwrap();
        world.enable_staff_model(env("STAFF", u64::from(crate::staff::MODEL)) as u8).unwrap();
        world.enable_cups().unwrap();
        world.enable_europe().unwrap();
        world.enable_board(crate::board::CUPS_MODEL).unwrap();
        #[derive(Default)]
        struct Division { pay: Vec<f64>, share: Vec<f64>, sacked: usize, payoffs: Vec<f64>, bought: Vec<f64>, income: f64 }
        let mut all: BTreeMap<u8, Division> = BTreeMap::new();
        let seasons = env("SEASONS", 5);
        for season in 0..seasons {
            let from = world.now();
            crate::calibration::play_out(&mut world, crate::WorkerCount::all()).unwrap();
            let divisions = super::super::board::divisions_of(super::super::board::editions(&world.calendar).last().unwrap());
            let (books, market) = (world.books().unwrap(), world.market().unwrap());
            market.check().unwrap();
            let changes = &world.managers.as_ref().unwrap().changes;
            for (team, (division, _)) in divisions {
                let (row, club) = (all.entry(division).or_default(), team.0 as u32);
                // The new season's schedule is only written once it opens.
                let day = date(world.now());
                let schedule = books.schedule_at(club, day).or_else(|| books.schedule_at(club, day.pred_opt()?)).unwrap();
                let earns = revenue(schedule) as f64 / 1e8;
                row.income += earns;
                row.sacked += changes.get(&team).map_or(0, |c| c.iter().filter(|c| c.sacked > from && c.cause == Some(Cause::Sacked)).count());
                for package in market.clubs.get(&team).map_or(&[][..], |dugout| &dugout.packages[..]) {
                    let money = income(books, club, package);
                    match package.ended {
                        None => {
                            row.pay.push(package.yearly(money) as f64 / 1e8);
                            row.share.push(100.0 * package.yearly(money) as f64 / 1e8 / earns);
                        }
                        Some((at, Some(Cause::Sacked))) if at > from => {
                            row.payoffs.push(package.payoff(money, at) as f64 / 1e8);
                        }
                        Some((at, Some(Cause::Poached))) if at > from => row.bought.push(package.compensation(money, at) as f64 / 1e8),
                        _ => {}
                    }
                }
            }
            if season + 1 < seasons {
                world.advance(Until::NextStop, crate::WorkerCount::all()).unwrap();
            }
        }
        let per = seasons as f64;
        for (division, mut row) in all {
            println!("SACKED {pack} {division}: {:.1} a season", row.sacked as f64 / per);
            if row.pay.is_empty() {
                continue;
            }
            let sorted = |v: &mut Vec<f64>| { v.sort_by(f64::total_cmp); (v[0], v[v.len() / 2], v[v.len() - 1]) };
            let (pay, share) = (sorted(&mut row.pay), sorted(&mut row.share));
            let total = |v: &[f64]| v.iter().sum::<f64>();
            println!("PACKAGES {pack} {division}: £{:.2}m a year ({:.2} to {:.2}), {:.1}% of income ({:.1} to {:.1}); {:.1} pay-offs a season of £{:.2}m each, \
                the dearest £{:.1}m, {:.2}% of all income; {:.1} bought for £{:.2}m each",
                pay.1, pay.0, pay.2, share.1, share.0, share.2, row.payoffs.len() as f64 / per, total(&row.payoffs) / row.payoffs.len().max(1) as f64,
                row.payoffs.iter().copied().fold(0.0, f64::max), 100.0 * total(&row.payoffs) / row.income,
                row.bought.len() as f64 / per, total(&row.bought) / row.bought.len().max(1) as f64);
        }
    }
}
