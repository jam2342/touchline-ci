//! The DNCG's look at a Ligue 1 or Ligue 2 club's budget in a French career (finance plan
//! step X3): the wage ratio and the equity ratio, on 31 October, over the season the
//! budget covers. The text lists what the commission may do and scales none of it, so a
//! breach is filed as referred and no order follows, whatever the career enforces.

use super::*;
use crate::finance::rules::dncg;

/// League and other income beside matchday, commercial and cup money.
const CENTRAL: [u16; 5] = [4100, 4110, 4120, 4500, 4510];

impl World {
    pub(super) fn dncg_view(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex)
        -> Result<Option<CostView>, WorldError> {
        if !index.divisions.get(&season).and_then(|d| d.get(&club)).is_some_and(|&d| d <= 2) {
            return Ok(None);
        }
        let (working, gaps) = self.dncg_test(club, season, day, Standing::Estimate, index)?;
        Ok(Some(CostView { authority: Authority::Dncg, working, gaps }))
    }

    fn dncg_test(&self, club: u32, season: u16, day: NaiveDate, standing: Standing, index: &CashIndex)
        -> Result<(Working, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let s = self.cost_season(club, season, day, index)?;
        let mut gaps = s.gaps.clone();
        let opened = books.ledger().opened(club).expect("checked");
        let income: Vec<u16> = MATCHDAY.iter().chain(&COMMERCIAL).chain(&CUPS).chain(&CENTRAL).copied().collect();
        if opened > s.from {
            gaps.push(format!("the books open on {opened}: income before then counts at the opening run-rates"));
        }
        gaps.push("income still to come counts at today's run-rates, and only transfers already made count".into());

        // The last balance sheet: 30 June, or the one the books open with.
        let june = s.from.pred_opt().expect("a date");
        if opened > june {
            gaps.push(format!("the books open on {opened}: their opening balance sheet stands in for the last season's"));
        }
        let sheet = stood(books, club, june);
        let on_sheet = |accounts: std::ops::Range<u16>| sheet.range(accounts).map(|(_, v)| v).sum::<i128>();
        let loans = -account_balances(books, club, &[2110, 2120]).iter().sum::<i128>();
        gaps.push("every shareholder loan counts as locked for the season: the books hold no terms".into());
        if !self.has_packages() {
            gaps.push("the head coach's pay, benefits in kind and image fees are not modelled: they count as nothing".into());
        }
        gaps.push("no club changes hands here, so no new owner's three seasons apply".into());
        let inputs = dncg::Inputs {
            assessed: day,
            standing,
            player_wages: s.known(s.wages)?,
            coach_pay: s.known(s.coach)?,
            social_costs: s.known(s.tax)?,
            image_fees: s.known(0)?,
            agent_costs: s.known(s.spent(5200))?,
            amortisation: s.known(s.amortisation)?,
            impairment: s.known(s.spent(5310))?,
            cost_adjustments: Some(Vec::new()),
            operating_income: s.known(s.through(books, &income))?,
            transfer_result: s.known(s.earned(&[4400, 4410, 5500]))?,
            income_adjustments: Some(Vec::new()),
            equity: s.known(-on_sheet(3000..6000))?,
            locked_loans: s.known(loans)?,
            open_loans: s.known(0)?,
            debt: s.known(-on_sheet(2100..2110))?,
            cash: s.known(on_sheet(1000..1020))?,
            new_owner: Some(Known { value: false, known_on: day }),
        };
        Ok((dncg::test(&dncg::rules(season), &inputs).map_err(rule)?, gaps))
    }

    /// The DNCG's business on `day`: one filing a club a season, and never an order.
    pub(super) fn regulate_france(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex)
        -> Result<(), WorldError> {
        if day != dncg::rules(season).reviewed.value {
            return Ok(());
        }
        let standing = if enforced { Standing::Filed } else { Standing::Estimate };
        for club in top_two(season, index) {
            let (working, gaps) = self.dncg_test(club, season, day, standing, index)?;
            self.post(Command::File { filing: Box::new(Filing::new(club, Authority::Dncg, Check::Test, &working, gaps)) })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::regulator::Found;
    use crate::world::regulate::tests::{abroad, clubs, d, spend};
    use crate::FRANCE;

    /// The opening view worked out another way: a season of today's wages, today's
    /// run-rates since nothing has been earned, and the opening balance sheet.
    #[test]
    fn a_seasons_inputs_are_the_contracts_the_run_rates_and_the_opening_sheet() {
        let world = abroad(FRANCE, None);
        let today = world.today();
        let books = world.books().unwrap();
        let contracts = CashIndex::new(&world).current_contracts(&world, noon(today));
        for division in [1, 2] {
            for club in clubs(&world, division) {
                let view = world.cost_view(club).unwrap().unwrap();
                assert_eq!(view.authority, Authority::Dncg);
                let line = |name: &str| view.working.line(name).unwrap().pence();
                let year: i64 = contracts[&club].iter().map(|c| i64::from(c.weekly) * 100 * 52).sum();
                let rates = books.schedule_at(club, today).unwrap();
                let near = |a: i64, b: i64, slack: i64| assert!((a - b).abs() <= slack, "club {club}: {a} against {b}");
                near(line("player wages"), year, 3_000);
                near(line("social charges"), year * i64::from(rates.payroll_tax.unwrap()) / 100, 3_000);
                let income: i64 = (4000..5000).filter(|&a| a != 4400).map(|a| rates.annual(a).pence()).sum();
                near(line("operating income"), income, income / 365 + 2);
                assert_eq!(line("transfer result"), 0);
                // Assets less liabilities, from the other side of the balance sheet.
                let net: i128 = (1000..3000).map(|a| books.ledger().balance(club, a)).sum();
                assert_eq!(i128::from(line("equity")), net);
                assert_eq!(line("eligible liabilities"), line("long debt") - line("cash"));
            }
        }
        // Ligue 3 has the federation's control, which is not covered.
        assert!(clubs(&world, 3).into_iter().all(|club| world.cost_view(club).unwrap().is_none()));
    }

    /// However far over a club is, and with every rule enforced, the breach is the
    /// commission's to judge: 36 filings, no order and no points.
    #[test]
    fn a_breach_is_referred_and_never_priced() {
        let mut world = abroad(FRANCE, Some(true));
        let club = clubs(&world, 1)[3];
        spend(&mut world, club, 60_000_000_000);
        for day in [d(2026, 10, 30), d(2026, 10, 31), d(2026, 11, 1), d(2027, 3, 10), d(2027, 5, 15)] {
            let index = CashIndex::new(&world);
            world.regulate(day, &index).unwrap();
        }
        let books = world.books().unwrap();
        assert_eq!(books.filings().len(), 36);
        let filing = books.filing(&Filing::key(club, 2026, Check::Test)).unwrap();
        assert!(matches!(filing.found, Found::Referred { .. }), "{:?}", filing.found);
        assert!(books.cases().is_empty());
        // And no registration is refused, since nothing says when one would be.
        let index = CashIndex::new(&world);
        assert!(world.registration_room(club, d(2027, 1, 4), &index).unwrap().is_none());
    }

    /// Three enforced seasons with a market: 36 filings each and nothing ordered, the same
    /// stepped and skipped.
    #[test]
    #[ignore = "three seasons twice; run in release"]
    fn three_french_seasons_file_and_order_nothing() {
        let world = crate::world::regulate::tests::three_enforced_seasons(FRANCE, 36);
        assert!(world.books().unwrap().rulings().iter().all(|r| !matches!(r.because, Because::League { .. })));
    }
}
