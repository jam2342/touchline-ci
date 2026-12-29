use super::*;
use std::collections::BTreeSet;

const PACKS: [&str; 6] = [crate::league::ENGLAND, crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::ITALY, crate::TURKEY];

/// Every place has its own id, and gives itself back, in every season's block. A round has
/// at most 100 ties (200 ids) and a cup ten rounds (2,000).
#[test]
fn every_place_has_its_own_id() {
    for block in [0, 2027 * SEASON_EVENT_SPACING] {
        let mut ids = BTreeSet::new();
        for round in 0..10 {
            for tie in 0..100 {
                for leg in 0..2 {
                    let place = Place { round, tie, leg };
                    let id = place.id(block);
                    assert_eq!(Place::of(id), Some(place));
                    assert_eq!(id.0 / SEASON_EVENT_SPACING, block / SEASON_EVENT_SPACING);
                    ids.insert(id);
                }
            }
        }
        assert_eq!(ids.len() as u64, IDS);
        assert_eq!(Place::of(EventId(block + FIRST - 1)), None);
        assert_eq!(Place::of(EventId(block + FIRST + IDS)), None);
    }
    for pack in PACKS {
        assert!(of(pack).unwrap().rounds.len() <= 10);
    }
}

/// The clubs of each round add up: what is left after a round and what comes in are the
/// next one's field, no round has more ties than half its field, and one club is left at
/// the end. The clubs that come in are counted by hand from the rules' tables, for a world
/// with `sizes` clubs that may enter in each division, the pool last.
#[test]
fn each_cup_ends_with_one_club() {
    let plays = |pack, sizes: &[usize]| -> Vec<usize> {
        let cup = of(pack).unwrap();
        let mut left = 0;
        let mut ties = Vec::new();
        for round in cup.rounds {
            let mut field: usize = left;
            for take in round.enter {
                let new = match take {
                    Take::Places(tier, places) => places.iter().map(|p| p.end.min(sizes[usize::from(*tier) - 1]) - p.start).sum(),
                    Take::From(tier) => sizes[usize::from(*tier) - 1..].iter().sum(),
                    Take::Fill(_, all) | Take::Next(_, all) => all - field,
                    Take::Supercopa => 4,
                    Take::NotSupercopa => sizes[0] - 4,
                };
                field += new;
            }
            ties.push(field - round.left);
            assert!(2 * (field - round.left) <= field, "{}: {field} clubs", round.title);
            left = round.left;
        }
        assert_eq!(left, 1);
        ties
    };
    assert_eq!(plays(crate::league::ENGLAND, &[20, 24, 24]), [12, 24, 16, 8, 4, 2, 1]);
    assert_eq!(plays(crate::league::ENGLAND, &[20, 24, 24, 24]), [36, 24, 16, 8, 4, 2, 1]);
    assert_eq!(plays(crate::GERMANY, &[18, 18, 18, 22]), [32, 16, 8, 4, 2, 1]);
    assert_eq!(plays(crate::FRANCE, &[18, 18, 18, 24]), [14, 32, 16, 8, 4, 2, 1]);
    assert_eq!(plays(crate::SPAIN, &[20, 20, 32, 25]), [18, 28, 16, 8, 4, 2, 1]);
    assert_eq!(plays(crate::ITALY, &[20, 20, 57, 36]), [4, 16, 8, 8, 4, 2, 1]);
    assert_eq!(plays(crate::TURKEY, &[18, 20, 35, 24]), [36, 27, 16, 8, 4, 2, 1]);
}

/// A bracket's numbers: every place from 1 to the number left before a round plays once or
/// waits, and the mirror of k is another place.
#[test]
fn a_bracket_uses_every_number_once() {
    let mut clubs = 44;
    for round in of(crate::ITALY).unwrap().rounds {
        let Pairing::Bracket(from, to) = round.pairing else { panic!("Italy's cup is one bracket") };
        let playing: Vec<u8> = (from..=to).flat_map(|k| [k, 2 * to + 1 - k]).collect();
        let distinct: BTreeSet<u8> = playing.iter().copied().collect();
        assert_eq!(distinct.len(), playing.len());
        // The numbers in play are the last ones: those before `from` wait.
        assert_eq!(distinct, (from..=clubs).collect());
        clubs = to;
        assert_eq!(usize::from(clubs), round.left);
    }
}

/// The rule for later seasons gives back 2026/27's real day for every round but those
/// listed, whose reasons stand beside them.
#[test]
fn the_date_rules_give_the_real_season() {
    let mut moved = Vec::new();
    for pack in PACKS {
        for round in of(pack).unwrap().rounds {
            for leg in round.legs {
                let (rule, real) = (leg.when.date(OPENING), leg.date(OPENING));
                if rule != real {
                    moved.push((round.title, (real - rule).num_days()));
                }
            }
        }
    }
    assert_eq!(moved, [
        // Played from a Friday in 2026; a Tuesday before the Championship starts otherwise.
        ("EFL Cup round 1", 3),
        // The Bundesliga opened a week after the Premier League in 2026. In later seasons
        // every league here opens on the template's Saturday, and the cup a week before.
        ("DFB-Pokal round 1", 7),
        // Both leagues end on 22 or 23 May 2027 and the final is six days on. In later
        // seasons they end on the template's Sunday, and the final is again six days on.
        ("DFB-Pokal final", -7),
        ("Türkiye Kupası final", -7),
    ]);
}

/// To 2080: each leg is at least five days after the day the one before could end, so a
/// round can always be drawn in time (`world/cups.rs`), and every cup is over before the
/// season turns.
#[test]
fn rounds_leave_time_for_the_draw_to_2080() {
    for pack in PACKS {
        let cup = of(pack).unwrap();
        for year in OPENING + 1..2080 {
            let mut before: Option<NaiveDate> = None;
            for round in cup.rounds {
                for leg in round.legs {
                    let day = leg.date(year);
                    if let Some(before) = before {
                        assert!((day - before).num_days() >= 5, "{} {year}: {before} then {day}", round.title);
                    }
                    before = Some(day + Duration::days(round.slots.iter().map(|slot| slot.0).max().unwrap()));
                }
            }
            assert!(before.unwrap() < NaiveDate::from_ymd_opt(year + 1, 6, 25).unwrap());
        }
    }
}

/// To 2080 a round with its own draw date is drawn in time. The draw waits for a day with
/// matches, and there are none in an international break, so what counts is the first
/// Saturday from that date outside one; the ties need five days' notice after it.
#[test]
fn no_draw_waits_out_a_break_to_2080() {
    for pack in PACKS {
        for round in of(pack).unwrap().rounds {
            let Drawn::From(month, day) = round.drawn else { continue };
            for year in OPENING..2080 {
                let template = calendar::template(year);
                let open = |d: &NaiveDate| !calendar::excluded(d.and_hms_opt(15, 0, 0).unwrap(), &template);
                let first = NaiveDate::from_ymd_opt(year, month, day).unwrap();
                let saturday = first.iter_days().find(|d| d.weekday() == Weekday::Sat && open(d)).unwrap();
                let leg = round.legs[0].date(year);
                assert!((leg - saturday).num_days() >= 5, "{} {year}: drawn on {saturday} for {leg}", round.title);
            }
        }
    }
}

/// To 2080 every division's season still has all its rounds with the cup's days closed: no
/// league weekend on a cup weekend, and no league midweek in a cup midweek.
#[test]
fn leagues_keep_off_the_cup_to_2080() {
    for (pack, counts) in [
        (crate::GERMANY, [34, 34, 38]), (crate::FRANCE, [34, 34, 34]), (crate::SPAIN, [38, 42, 38]),
        (crate::ITALY, [38, 38, 0]), (crate::TURKEY, [34, 38, 34]),
    ] {
        let cup = of(pack).unwrap();
        let (mut kept, mut seasons) = (0, 0);
        for year in OPENING + 1..2080 {
            for (tier, count) in (1_u8..).zip(counts).filter(|(_, count)| *count > 0) {
                let days = cup.days(year, tier);
                let rounds = calendar::rounds_off_the_cup(year, count, &days).unwrap();
                assert_eq!(rounds.len(), count, "{pack} {tier} {year}");
                seasons += 1;
                kept += usize::from(rounds.iter().all(|round| {
                    days.iter().all(|&day| !(0..=1).contains(&(round.core.date() - day).num_days()))
                }));
            }
        }
        println!("{pack}: {kept} of {seasons} seasons clear of every cup day");
        // A 42-round season has no room to spare in some years; those matches move instead.
        assert!(pack == crate::SPAIN || kept == seasons, "{pack}: {kept} of {seasons}");
    }
}
