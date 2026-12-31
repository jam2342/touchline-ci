//! The academies in a career: what is kept, what is conserved, and the diagnostics behind
//! the fitted numbers.

use super::*;
use crate::v2::career::MatchEngine;
use crate::world::develop;
use crate::world::scouting::tests::{honesty, still_to_come};
use crate::{Systems, Until, WorkerCount};

fn env(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn career(pack: &str, seed: u64) -> World {
    let managed = if pack == crate::ENGLAND { TeamId(102) } else { crate::league_clubs(pack).unwrap()[0].id };
    let mut world = World::new_league(pack, seed, managed, MatchEngine::V2).unwrap();
    let systems = Systems { contracts: true, development: true, youth: true, sackings: false, ..Systems::new_career(MatchEngine::V2) };
    systems.enable(&mut world).unwrap();
    world
}

/// The mean and standard deviation of a sample, and its size.
fn spread(xs: &[f64]) -> (f64, f64, usize) {
    let n = xs.len() as f64;
    let mean = xs.iter().sum::<f64>() / n;
    (mean, (xs.iter().map(|x| (x - mean) * (x - mean)).sum::<f64>() / (n - 1.0)).sqrt(), xs.len())
}

fn midnight(year: i32, month: u32, day: u32) -> SimInstant {
    crate::calendar::instant(NaiveDate::from_ymd_opt(year, month, day).unwrap().and_hms_opt(0, 0, 0).unwrap())
}

/// Every boy of the years that came in in `seasons`, kept or not.
fn everybody(academies: &Academies, seasons: std::ops::RangeInclusive<u16>) -> Vec<Boy> {
    academies.clubs.iter()
        .flat_map(|(&team, _)| seasons.clone().map(move |season| (team, season)))
        .flat_map(|(team, season)| (0..academies.category(team, season).intake()).map(move |k| (team, season, k)))
        .filter_map(|(team, season, k)| academies.boy(team, season, k))
        .collect()
}

/// `views` of (truth, view) hold the truth as often, and miss by as much, as they say.
fn assert_honest(what: &str, views: &[(f64, View)]) {
    let (within, squares, _) = honesty(views);
    let n = views.len() as f64;
    // In units of the claimed error the misses have mean 0 and variance 1, and four in five
    // are inside the range; the mean square of a normal has variance 2/n.
    let off = views.iter().map(|(truth, v)| (truth - v.mean) / v.sd).sum::<f64>() / n;
    println!("{what}: {n} views, {within:.3} in the range, {squares:.3} of the claimed variance, off by {off:+.3}");
    assert!((within - 0.8).abs() < 4.0 * (0.16 / n).sqrt() + 0.02, "{what}: {within}");
    assert!((squares - 1.0).abs() < 4.0 * (2.0 / n).sqrt() + 0.08, "{what}: {squares}");
    assert!(off.abs() < 4.0 / n.sqrt() + 0.06, "{what}: {off}");
}

/// Everything the manager is told of a boy's level is as uncertain as it says, for his own
/// club's coaches, for everybody else, at each age, for those who were kept because they
/// looked good, and for what is said of next year.
#[test]
fn what_is_said_of_a_boy_is_as_uncertain_as_it_says() {
    let world = career(crate::ENGLAND, 11);
    let academies = world.open_academies(2026..=2028).unwrap();
    let boys = everybody(&academies, 2026..=2028);
    for (days, what) in [(40, "at 15"), (420, "at 16"), (690, "at 17"), (1050, "at 18")] {
        let at = |boy: &Boy| SimInstant::from_seconds(youth::first_of_july(boy.season).seconds() + days * 86_400);
        let grown: Vec<Grown> = boys.par_iter().map(|boy| academies.grow(boy, at(boy))).collect();
        for ours in [true, false] {
            let views: Vec<(f64, View)> = boys.iter().zip(&grown)
                .map(|(boy, grown)| (grown.level, academies.view(boy, grown, at(boy), ours))).collect();
            assert_honest(&format!("{what}, ours {ours}"), &views);
            // Picking the ones who look best does not flatter them.
            let kept: Vec<(f64, View)> = boys.iter().zip(&views)
                .filter(|(boy, (_, view))| view.mean > academies.start(boy) + youth::usual(develop::MODEL, 0.0, days as f64 / 365.25).value + 0.7)
                .map(|(_, &v)| v).collect();
            assert!(kept.len() > 200);
            assert_honest(&format!("{what}, the best, ours {ours}"), &kept);
        }
    }
    let (mut years, mut best) = (Vec::new(), Vec::new());
    for season in 2027..=2036u16 {
        for &team in academies.clubs.keys() {
            assert!(academies.coming(team, midnight(i32::from(season) - 1, 12, 20)).is_none());
            for month in [1, 6] {
                let said = academies.coming(team, midnight(i32::from(season), month, 3)).unwrap();
                let boys: Vec<Boy> = (0..said.boys).filter_map(|k| academies.boy(team, season, k)).collect();
                let level = |b: &Boy| POINT * (b.build.now() + youth::year(&world.rng, team, season)) - youth::usual(develop::MODEL, 0.0, 0.0).value;
                years.push((boys.iter().map(level).sum::<f64>() / boys.len() as f64, said.year));
                let him = boys.iter().find(|b| b.build.born == said.born && position(b.group) == said.position).unwrap();
                best.push((level(him), said.best));
            }
        }
    }
    // Two looks at one year are not two samples, so half of each.
    for (what, views) in [("years to come", years), ("the best to come", best)] {
        for half in 0..2 {
            assert_honest(what, &views.iter().skip(half).step_by(2).copied().collect::<Vec<_>>());
        }
    }
}

/// Every place goes to somebody and nobody is counted twice: a year is its category's
/// size, its scholars are its category's places, one is a goalkeeper, no outfield boy goes
/// before one with a smaller chance, and in July two of the scholars who are 17 sign.
#[test]
fn every_boy_is_kept_or_let_go_once() {
    let world = career(crate::ENGLAND, 3);
    let academies = world.open_academies(2024..=2027).unwrap();
    assert_eq!(academies.clubs.keys().filter(|&&team| academies.category(team, 2026) == Category(1)).count(), 31);
    for &team in academies.clubs.keys() {
        let category = academies.category(team, 2026);
        let winter = category.winter(2026);
        let cases = academies.winter(team, 2026, winter);
        let kept: Vec<&Case> = cases.iter().filter(|c| c.step == Step::Offer).collect();
        assert_eq!((cases.len(), kept.len()), (usize::from(category.intake()), category.places()));
        assert_eq!(kept.iter().filter(|c| c.boy.group == 0).count(), 1);
        let least = kept.iter().filter(|c| c.boy.group > 0).map(|c| c.chance).fold(1.0, f64::min);
        assert!(cases.iter().filter(|c| c.step == Step::Release).all(|c| c.chance <= least));
        // The review reads what the coaches see and never what he is.
        for c in &cases {
            assert_eq!(c.chance, youth::chance(develop::MODEL, c.view, youth::age(c.boy.build.born, winter), academies.usual_now(2026, winter), academies.level(team, 2026)));
        }
        let review = academies.summer(team, 2026, youth::summer(2026));
        // The year before last has already given one to the squad; all of last year are here.
        assert_eq!(review.iter().filter(|c| c.boy.season == 2025).count(), category.places());
        assert_eq!(review.iter().filter(|c| c.boy.season == 2024).count(), category.places() - 1);
        let signs: Vec<&Case> = review.iter().filter(|c| c.step == Step::Offer).collect();
        assert_eq!(signs.len(), contract::YOUTH_INTAKE);
        // Nobody who could have signed was likelier to make it than the likeliest who does.
        let likeliest = |cases: &mut dyn Iterator<Item = &Case>| cases.map(|c| c.chance).fold(0.0, f64::max);
        assert_eq!(likeliest(&mut signs.iter().copied()), likeliest(&mut review.iter().filter(|c| academies.of_age(&c.boy, 2027))));
        for c in &review {
            let age = youth::age(c.boy.build.born, youth::first_of_july(2027));
            let old = c.boy.season == 2024;
            // Three school years of birthdays: 16.8 to 17.8 and 17.8 to 18.9 on 1 July.
            assert!(if old { 17.8..18.9 } else { 16.8..17.9 }.contains(&age), "{age}");
            assert!(c.step != Step::Offer || age >= 17.0);
            assert!(c.step != Step::Release || old);
        }
    }
}

/// July's contracts: three seasons from 1 July at the wage the club's own scale gives, no
/// boy under 17, and a record that says what his level says. The ones nobody kept who are
/// good enough are free agents, and the squads grow by two a club.
#[test]
fn july_signs_two_a_club_on_the_clubs_own_scale() {
    let mut world = career(crate::ENGLAND, 3);
    let at = youth::first_of_july(2027);
    let before = world.matchday().unwrap().clone();
    let signed = world.sign_scholars(at, &mut None).unwrap();
    let state = world.matchday().unwrap();
    assert_eq!(state.players.len(), before.players.len() + signed.joined + signed.released);
    assert_eq!(state.contracts.len(), before.contracts.len() + signed.joined);
    assert!(signed.joined <= contract::YOUTH_INTAKE * state.clubs.len());
    assert!(signed.joined * 100 >= 99 * contract::YOUTH_INTAKE * state.clubs.len(), "{}", signed.joined);
    let standings = world.standings(at).unwrap();
    let new: Vec<&Player> = state.players.values().filter(|p| p.joined.is_some()).collect();
    let academies = world.academies_of(new.iter().copied()).unwrap();
    for player in &new {
        let age = world.age_on_joining(player.id).unwrap();
        assert!((17.0..19.0).contains(&age), "{age}");
        let (_, _, record, start) = world.record_of(player, Some(&academies));
        // The day the career opened plus the time since is his age that day.
        let (opened, _) = world.contracts_rule().unwrap();
        assert!((start + (at.seconds() - opened.seconds()) as f64 / (365.25 * 86_400.0) - age).abs() < 1e-9);
        // What he can do is what any player of his level can: 0.45 of an attribute is a z,
        // and a z three points. Rounding loses half a point, and level does not touch a long
        // throw, so its share of what he has grown is over.
        let like = development::ability(&world.generated_record(player, DRAWN_AT).attributes);
        let out = POINT * (development::ability(&record.attributes) - like) / BASE_SPREAD;
        let boy = academies.boy(contract::first_club(player.id), youth::came_in(player.id), youth::place_of(player.id)).unwrap();
        let came = youth::first_of_july(boy.season);
        let grown = (academies.grow(&boy, at).level - academies.grow(&boy, came).level).max(0.0);
        let throw = if boy.group == 0 { 0.0 } else { 0.4 / record.attributes.tech.len() as f64 };
        assert!((-0.5 - 1e-9..=0.5 + throw * grown + 1e-9).contains(&out), "{out} after {grown}");
        // Asked again from a world that has moved on, he is the same boy.
        let again = academies.record(player).unwrap();
        assert_eq!(serde_json::to_string(&again).unwrap(), serde_json::to_string(&record).unwrap());
        match state.contracts[before.contracts.len()..].iter().find(|c| c.person == player.id) {
            Some(c) => {
                assert_eq!((c.team, c.signed, player.team), (contract::first_club(player.id), at, c.team));
                assert_eq!(c.expires, contract::expiry(at, 3));
                assert_eq!(contract::last_day(c.expires).to_london().date(), NaiveDate::from_ymd_opt(2030, 6, 30).unwrap());
                assert_eq!(c.weekly, contract::weekly(52.0 * standings.wage(c.team, world.wage_score(player, at))));
            }
            None => assert_eq!(player.team, TeamId::NONE),
        }
    }
    let names: BTreeSet<&str> = state.players.values().map(|p| p.name.as_str()).collect();
    assert_eq!(names.len(), state.players.len(), "a name twice");
}

/// The academies of a country of many small clubs, or of one league, turn out graduates as
/// good against their clubs as England's, whose long careers the start was fitted to.
#[test]
fn graduates_are_as_good_in_every_country() {
    let graduates = |pack: &str| -> Vec<f64> {
        (1..=3).flat_map(|seed| {
            let mut world = career(pack, seed);
            let at = youth::first_of_july(2027);
            world.sign_scholars(at, &mut None).unwrap();
            let standings = world.standings(at).unwrap();
            world.matchday().unwrap().players.values()
                .filter(|p| p.joined.is_some() && p.team != TeamId::NONE)
                .map(|p| f64::from(p.ability) - standings.level(p.team))
                .collect::<Vec<_>>()
        }).collect()
    };
    let (england, sd, n) = spread(&graduates(crate::ENGLAND));
    for pack in ["spain", "germany", "premier-league"] {
        let (mean, other, m) = spread(&graduates(pack));
        let error = (sd * sd / n as f64 + other * other / m as f64).sqrt();
        println!("{pack}: {mean:+.2} against {england:+.2}, give or take {error:.2}");
        // The scale stops at 1, which lifts a boy or two in the weakest divisions.
        assert!((mean - england).abs() < 3.0 * error, "{pack}: {mean} against {england}, {error}");
    }
}

/// The manager's word is followed at the review and nowhere else, a second thought
/// replaces the first, and what the rules do not allow is refused.
#[test]
fn the_manager_has_the_last_word_on_his_own_boys() {
    let bare = {
        let mut world = World::new_league(crate::ENGLAND, 3, TeamId(102), MatchEngine::V2).unwrap();
        let why = world.enable_youth().unwrap_err().to_string();
        assert!(why.contains("--contracts"), "{why}");
        world
    };
    assert!(bare.youth(None).unwrap_err().to_string().contains("--youth"));
    let mut world = career(crate::ENGLAND, 3);
    let team = TeamId(102);
    let view = world.youth(None).unwrap();
    let year = |under: u8| view.boys.iter().filter(|b| b.under == under).cloned().collect::<Vec<_>>();
    let (u16s, u17s, u18s) = (year(16), year(17), year(18));
    assert_eq!((u16s.len(), u17s.len(), u18s.len()), (12, 8, 7));
    // Advice is his own club's business, and so is the order of a rival's list.
    let rival = world.youth(Some("CHE")).unwrap();
    assert!(!rival.ours && rival.coming.is_none());
    assert!(rival.boys.iter().all(|b| b.advice.is_none() && b.why.is_empty() || b.review.is_none()));
    assert!(rival.boys.chunk_by(|a, b| a.under == b.under).all(|year| year.is_sorted_by_key(|b| b.person)));
    assert!(world.order_youth(rival.boys[0].person, Step::Offer).is_err());

    let last = u16s.iter().rfind(|b| b.advice == Some(Step::Release)).unwrap();
    let first = u16s.iter().find(|b| b.advice == Some(Step::Offer) && b.position != Position::Goalkeeper).unwrap();
    assert!(world.order_youth(last.person, Step::Extend).is_err());
    assert!(world.order_youth(u18s[0].person, Step::Extend).is_err());
    world.order_youth(last.person, Step::Release).unwrap();
    world.order_youth(last.person, Step::Offer).unwrap();
    world.order_youth(first.person, Step::Release).unwrap();
    assert_eq!(world.matchday().unwrap().youth.len(), 2);
    let young = u17s.iter().find(|b| world.boys_age(b.person, youth::first_of_july(2027)) < 17.0);
    if let Some(young) = young {
        assert!(world.order_youth(young.person, Step::Offer).unwrap_err().to_string().contains("not 17"));
    }
    let away = u17s.iter().rfind(|b| b.advice == Some(Step::Extend)).unwrap();
    let in_ = u18s.iter().rfind(|b| b.advice == Some(Step::Release)).unwrap();
    world.order_youth(away.person, Step::Release).unwrap();
    world.order_youth(in_.person, Step::Offer).unwrap();
    {
        let academies = world.open_academies(2024..=2026).unwrap();
        let kept = academies.scholars(team, 2026, 2027);
        assert_eq!(kept.len(), 8);
        assert!(kept.iter().any(|b| b.person == last.person) && kept.iter().all(|b| b.person != first.person));
    }
    // Eight offers are all there are.
    let said = world.matchday().unwrap().youth.clone();
    let refused = u16s.iter().filter(|boy| world.order_youth(boy.person, Step::Offer).is_err()).count();
    assert_eq!(refused, 4);
    world.matchday.as_mut().unwrap().youth = said;
    let payroll = world.payroll(team, world.now);
    world.sign_scholars(youth::first_of_july(2027), &mut None).unwrap();
    let state = world.matchday().unwrap();
    let his = state.players.values().filter(|p| p.joined.is_some() && p.team == team).count();
    assert!(state.players.get(&away.person).is_none_or(|p| p.team == TeamId::NONE));
    // Two by the advice and one of the manager's, if the payroll had room for him.
    assert_eq!(his, 2 + usize::from(state.players.get(&in_.person).is_some_and(|p| p.team == team)));
    assert!(payroll > 0.0);
}

/// Two seasons with everything on and the manager's word on his boys: played in one go on
/// every core, and stop by stop on one, the career is the same.
#[test]
#[ignore = "two seasons twice: run in release"]
fn two_youth_seasons_skip_exactly() {
    let end = midnight(2028, 8, 1);
    let run = |until: Until, workers: WorkerCount| {
        let mut world = World::new_league(crate::ENGLAND, 5, TeamId(102), MatchEngine::V2).unwrap();
        let systems = Systems { contracts: true, development: true, youth: true, ..Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&crate::world::finance::synthetic_pack(crate::ENGLAND).unwrap()).unwrap();
        world.enable_spending().unwrap();
        world.enable_market().unwrap();
        world.enable_staff().unwrap();
        let boys = world.youth(None).unwrap().boys;
        for boy in boys.iter().filter(|b| b.under == 18).take(4) {
            world.order_youth(boy.person, Step::Offer).unwrap();
        }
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
    let state = whole.matchday().unwrap();
    let signed = state.contracts.iter().filter(|c| contract::joined_from_outside(c.person) == Some(false)
        && state.players[&c.person].joined.is_some_and(|j| j.at == c.signed)).count();
    let summers = usize::from(whole.now() >= youth::first_of_july(2027)) + usize::from(whole.now() >= youth::first_of_july(2028));
    // Two a club each July and what the manager added, less the ones a board would not pay.
    let most = summers * contract::YOUTH_INTAKE * state.clubs.len();
    assert!(summers == 2 && (most * 4 / 5..=most + 2).contains(&signed), "{signed} of {most}");
}

/// The chances and the bands hold too: boys of every year played out as regulars with
/// their own hidden traits, twice over.
#[test]
#[ignore = "slow: run in release"]
fn a_boys_chance_is_the_share_who_make_it() {
    let mut rows: Vec<(usize, f64, f64, bool, bool)> = Vec::new();
    for seed in 1..=2 {
        let world = career(crate::ENGLAND, seed);
        let academies = world.open_academies(2026..=2026).unwrap();
        let boys = everybody(&academies, 2026..=2026);
        for (stage, months) in [5, 23, 35].into_iter().enumerate() {
            let at = SimInstant::from_seconds(youth::first_of_july(2026).seconds() + months * 2_629_800);
            rows.par_extend(boys.par_iter().flat_map_iter(|boy| {
                let grown = academies.grow(boy, at);
                let view = academies.view(boy, &grown, at, true);
                let (age, level) = (youth::age(boy.build.born, at), academies.level(boy.team, 2026));
                let usual = academies.usual_now(boy.season, at);
                let (chance, peak) = (youth::chance(develop::MODEL, view, age, usual, level), youth::peak(develop::MODEL, view, age, usual));
                let hidden = grown.record.simulated.as_deref().unwrap().clone();
                let (attributes, place, person) = (grown.record.attributes.clone(), grown.record.primary, boy.person);
                (0..2u64).map(move |luck| {
                    let best = grown.level + still_to_come(&hidden, &mut attributes.clone(), place, age, person, 77 + luck);
                    (stage, chance, f64::from(u8::from(best >= level - 1.0)), (peak.low..=peak.high).contains(&best), best < peak.middle)
                })
            }));
        }
    }
    for stage in 0..3 {
        let of: Vec<_> = rows.iter().filter(|r| r.0 == stage).collect();
        let n = of.len() as f64;
        let mean = |f: &dyn Fn(&(usize, f64, f64, bool, bool)) -> f64| of.iter().map(|r| f(r)).sum::<f64>() / n;
        let (said, came) = (mean(&|r| r.1), mean(&|r| r.2));
        let (within, below) = (mean(&|r| f64::from(u8::from(r.3))), mean(&|r| f64::from(u8::from(r.4))));
        println!("stage {stage}: {n} careers, {said:.3} said, {came:.3} came true; {within:.3} in the band, {below:.3} under its middle");
        for (from, to) in [(0.0, 0.1), (0.1, 0.25), (0.25, 0.5), (0.5, 0.75), (0.75, 1.0)] {
            let part: Vec<_> = of.iter().filter(|r| (from..to).contains(&r.1)).collect();
            let m = part.len().max(1) as f64;
            let (said, came) = (part.iter().map(|r| r.1).sum::<f64>() / m, part.iter().map(|r| r.2).sum::<f64>() / m);
            println!("  {from}-{to}: {} said {said:.3}, came {came:.3}", part.len());
            // Two careers of one boy are not two boys, so the errors are those of m/2.
            assert!((said - came).abs() < 4.0 * (said * (1.0 - said) / (m / 2.0)).sqrt() + 0.08, "{stage} {from}: {said} {came}");
        }
        assert!((said - came).abs() < 0.06, "{stage}: {said} {came}");
        assert!((within - 0.5).abs() < 0.08 && (below - 0.5).abs() < 0.08, "{stage}: {within} {below}");
    }
}

/// What a year group is worth each half year against where its club stood: the figures
/// `youth::USUAL` holds.
#[test]
#[ignore = "a measurement: run in release"]
fn diag_youth_years() {
    let mut points: Vec<[Vec<f64>; 2]> = vec![Default::default(); 7];
    for seed in 1..=env("N", 4) {
        let world = career(crate::ENGLAND, seed);
        let academies = world.open_academies([2026]).unwrap();
        let boys: Vec<Boy> = academies.clubs.iter()
            .flat_map(|(&team, _)| (0..academies.category(team, 2026).intake()).map(move |k| (team, k)))
            .filter_map(|(team, k)| academies.boy(team, 2026, k))
            .collect();
        for (half, points) in points.iter_mut().enumerate() {
            let at = SimInstant::from_seconds(youth::first_of_july(2026).seconds() + half as i64 * 15_778_800);
            for (keeper, x) in boys.par_iter()
                .map(|boy| (boy.group == 0, academies.grow(boy, at).level - academies.start(boy)))
                .collect::<Vec<_>>()
            {
                points[usize::from(keeper)].push(x);
            }
        }
    }
    for (half, [field, keepers]) in points.iter().enumerate() {
        let (f, k) = (spread(field), spread(keepers));
        println!("{:.1} years: outfield {:+.2} ± {:.2} ({}), keepers {:+.2} ± {:.2} ({})", half as f64 / 2.0, f.0, f.1, f.2, k.0, k.1, k.2);
    }
}

/// The amounts still to come at 15 to 19 that `youth::TO_COME` holds, for boys of every
/// year played out as regulars.
#[test]
#[ignore = "a measurement: run in release"]
fn diag_youth_to_come() {
    for age in 15..=19 {
        let mut all = Vec::new();
        for seed in 1..=env("N", 4) {
            let world = career(crate::ENGLAND, seed);
            let academies = world.open_academies([2026]).unwrap();
            all.par_extend(everybody(&academies, 2026..=2026).par_iter().map(|boy| {
                let birthday = f64::from(age) * 365.25 * 86_400.0;
                let at = crate::calendar::instant(boy.build.born.and_hms_opt(0, 0, 0).unwrap()).seconds() + birthday as i64;
                let grown = academies.grow(boy, SimInstant::from_seconds(at));
                let hidden = grown.record.simulated.as_deref().unwrap().clone();
                let above = grown.level - academies.usual_now(boy.season, SimInstant::from_seconds(at));
                (above, still_to_come(&hidden, &mut grown.record.attributes.clone(), grown.record.primary, f64::from(age), boy.person, 5))
            }));
        }
        println!("{age}: {}", super::super::scouting::tests::to_come_row(&all));
    }
}

/// How a player goes on from the day he joined, as a squad player: his level in points at
/// 21 and his best.
fn career_of(world: &World, player: &Player) -> [f64; 2] {
    let (_, _, record, _) = world.record_of(player, world.academies_of([player].into_iter()).as_ref());
    let joined = player.joined.unwrap().at;
    let age = world.age_on_joining(player.id).unwrap();
    let hidden = record.simulated.as_deref().unwrap();
    let mut attributes = record.attributes.clone();
    let start = development::ability(&attributes);
    let (mut at21, mut best) = (f64::from(player.ability), 0.0f64);
    let first = super::super::develop::monday_index(joined) + 1;
    for k in 0..52 * 13 {
        let now = age + k as f64 / 52.18;
        let year = k as u32 / 52;
        let week = Week {
            age: now,
            quality: Quality::uniform(super::super::develop::QUALITY),
            exposure: 0.45,
            season: development::season_factor(world.seed, player.id, year, now),
            severe_injuries: 0,
        };
        development::develop(develop::MODEL, hidden, &mut attributes, record.primary, &week, Noise::Seeded {
            seed: world.seed, person: player.id, week: (first + k) as u64,
        });
        let level = f64::from(player.ability) + POINT * (development::ability(&attributes) - start) / BASE_SPREAD;
        if now <= 21.0 {
            at21 = level;
        }
        best = best.max(level);
    }
    [at21, best]
}

/// The first July of a career with academies against the same July without them: how many
/// graduates, how good on the day, at 21 and at their best, against the club's level.
#[test]
#[ignore = "a measurement: run in release"]
fn diag_youth_against_the_old_intake() {
    let pack = std::env::var("PACK").unwrap_or(crate::ENGLAND.into());
    let mut figures: [Vec<[f64; 6]>; 2] = Default::default();
    let mut released: Vec<f64> = Vec::new();
    let mut by_category: BTreeMap<Category, Vec<f64>> = BTreeMap::new();
    for seed in 1..=env("N", 4) {
        let at = youth::first_of_july(2027);
        for (new, figures) in figures.iter_mut().enumerate() {
            let mut world = career(&pack, seed);
            if new == 0 {
                let rows = world.rules.rows().iter().filter(|r| !matches!(r.payload, RulePayload::Youth { .. })).copied().collect();
                world.rules = RuleSet::new(rows).unwrap();
                world.youth_intake(at).unwrap();
            } else {
                world.sign_scholars(at, &mut None).unwrap();
                let standings = world.standings(at).unwrap();
                let state = world.matchday().unwrap();
                let weakest = state.clubs.keys().map(|&team| standings.level(team)).fold(f64::MAX, f64::min);
                released.extend(state.players.values().filter(|p| p.team == TeamId::NONE).map(|p| f64::from(p.estimate) - weakest));
            }
            let standings = world.standings(at).unwrap();
            let state = world.matchday.as_ref().unwrap();
            let graduates: Vec<&Player> = state.players.values()
                .filter(|p| p.joined.is_some() && p.team != TeamId::NONE).collect();
            if new == 1 {
                let academies = world.open_academies([]).unwrap();
                for p in &graduates {
                    by_category.entry(academies.category(p.team, 2026)).or_default().push(f64::from(p.ability) - standings.level(p.team));
                }
            }
            figures.par_extend(graduates.par_iter().map(|p| {
                let level = standings.level(p.team);
                let [at21, best] = career_of(&world, p);
                let age = world.age_on_joining(p.id).unwrap();
                [f64::from(p.ability) - level, f64::from(p.estimate) - level, at21 - level, best - level, age, f64::from(p.estimate) - f64::from(p.ability)]
            }));
        }
    }
    for (name, rows) in ["old", "new"].iter().zip(&figures) {
        println!("{name}: {} graduates", rows.len());
        for (k, what) in ["ability", "estimate", "at 21", "best", "age", "estimate less ability"].iter().enumerate() {
            let (mean, sd, _) = spread(&rows.iter().map(|r| r[k]).collect::<Vec<_>>());
            println!("  {what}: {mean:+.2} ± {sd:.2}");
        }
    }
    for (category, levels) in &by_category {
        let (mean, sd, n) = spread(levels);
        println!("category {}: {mean:+.2} ± {sd:.2} ({n})", category.0);
    }
    let seeds = env("N", 4) as f64;
    for from in -3..=4 {
        println!("released {from:+} or more from the weakest first team: {:.1} a year", released.iter().filter(|&&x| x >= f64::from(from)).count() as f64 / seeds);
    }
}
