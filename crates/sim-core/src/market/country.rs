//! What each country's leagues let a club register and borrow (market model 5 in the
//! country worlds). England's lists and the FA's points are `super::permits`; elsewhere
//! nobody needs points, and the leagues count nationalities instead. Every figure is a
//! published 2026/27 rule, with its source in `planning/rules/`.

use chrono::NaiveDate;

use super::permits::{self, Limits};

/// The loans a club may have running, and what it may take in a season.
#[derive(Clone, Copy, Debug)]
pub struct Loans {
    /// Players here on loan at once, and out.
    pub at_once: usize,
    pub out: usize,
    /// Of either from, or to, one club.
    pub from_one: usize,
    /// Taken in one season.
    pub season: usize,
    /// Whether a player his club trained does not count before the season he turns 21 ends.
    pub trained_free: bool,
}

/// One country's rules.
#[derive(Debug)]
pub struct Country {
    pub nation: &'static str,
    /// The countries whose own players learn their football here.
    pub own: &'static [&'static str],
    /// The countries whose players need no work permit, where anyone does.
    pub neighbours: &'static [&'static str],
    /// Whether the rest need the FA's points.
    pub permits: bool,
    /// The age from which months here count towards being trained here.
    pub trained_from: f64,
    /// By division, and then below the last one played.
    lists: [Limits; 4],
    loans: [Loans; 4],
    /// The loans from a season on, where they are known to change.
    later_loans: Option<(u16, Loans)>,
    /// The most outsiders a club may bring from abroad in a season: with none already here,
    /// and with some.
    arrivals: [(usize, usize); 4],
    /// Countries one of whose players may come beyond that, where any may.
    pub extras: &'static [&'static [&'static str]],
    /// Whether a country's players are neither in the European Union nor treated as if
    /// they were by an agreement with it.
    outsider: fn(&str) -> bool,
    /// What a player costs here against one who stands as high in England's leagues: the
    /// top division's squads by Transfermarkt's values in July 2026, the twenty dearest at
    /// each club, over the Premier League's £518m a club. The strength scale starts every
    /// country's leagues at the same levels, so this is where they differ. About £218m in
    /// the Bundesliga, £179m in Ligue 1, £232m in LaLiga, £233m in Serie A and £77m in the
    /// Süper Lig.
    pub price: f64,
    /// What clubs abroad ask for a player against the usual fee here, and the log of what
    /// they go to for one from here. England is the richest market, so the rest ask and pay
    /// less; elsewhere they include England's clubs. France sells the most: its two leagues
    /// made 34% of their income from players in 2024/25 (`planning/rules/france.md`). The
    /// Süper Lig buys about what it sells. *Priors*, checked by `diag_long_career`'s net.
    pub abroad: (f64, f64),
    /// Players abroad whose contracts have ended who would come here in a summer, for each
    /// club (**fitted**, with `diag_world_health`, to the top division's share of free
    /// signings in life).
    pub free_abroad: f64,
    /// The same from market model 12, whose clubs have room for fewer of them (**fitted**).
    pub free_abroad_12: f64,
    /// How much better than elsewhere the men on offer here from abroad are, in points of
    /// estimate, from market model 12 (**fitted**, with `diag_world_health`: the country's
    /// players stay as good as they opened).
    pub level_abroad: f64,
    /// What players abroad ask here from market model 12, for `abroad`'s first part (**fitted**
    /// with the rest).
    pub asks_12: f64,
    /// How many seasons shorter its clubs' contracts are, from market model 12. In autumn 2026
    /// 44% of the Süper Lig's players were in the last year of theirs, and 25% to 31% of the
    /// other five top divisions' (Transfermarkt's dataset, CC0).
    pub shorter: u16,
    /// How often its clubs look for somebody to borrow, against England's (market model 11,
    /// **fitted**, with `diag_world_health`, to the top division's share of loans in life).
    pub borrows: f64,
    /// How old the men who come from clubs abroad are, for a fee and for none, from market
    /// model 14: the age at each tenth of the way up. From five seasons of real arrivals, by
    /// `data/count_ages.py` (Transfermarkt's dataset, CC0).
    pub ages_abroad: [[f64; 11]; 2],
}

impl Country {
    /// The limits of a division, 1 the top.
    pub fn list(&self, division: u8) -> Limits {
        self.lists[usize::from(division).clamp(1, 4) - 1]
    }

    /// The most room any division here leaves nobody short of: a squad inside it is inside
    /// every list.
    pub fn smallest(&self) -> Limits {
        self.lists.iter().copied().reduce(|a, b| Limits {
            players: a.players.min(b.players),
            others: a.others.min(b.others),
            outsiders: a.outsiders.min(b.outsiders),
            natives: a.natives.max(b.natives),
            trained: a.trained.max(b.trained),
            foreigners: a.foreigners.min(b.foreigners),
            young: a.young.max(b.young),
            free: a.free.min(b.free),
            foreign_free: a.foreign_free.min(b.foreign_free),
        }).expect("four lists")
    }

    /// The age of a man from abroad, for a `unit` draw between 0 and 1.
    pub fn age_abroad(&self, free: bool, unit: f64) -> f64 {
        let tenths = &self.ages_abroad[usize::from(free)];
        let at = 10.0 * unit;
        let k = (at as usize).min(9);
        tenths[k] + (at - k as f64) * (tenths[k + 1] - tenths[k])
    }

    pub fn loans(&self, division: u8, season: u16) -> Loans {
        match self.later_loans {
            Some((from, loans)) if season >= from => loans,
            _ => self.loans[usize::from(division).clamp(1, 4) - 1],
        }
    }

    /// The most outsiders a club with `held` already here may bring from abroad in a season.
    pub fn arrivals(&self, division: u8, held: usize) -> usize {
        let (first, more) = self.arrivals[usize::from(division).clamp(1, 4) - 1];
        if held == 0 { first } else { more }
    }

    /// Whether any league here limits them.
    pub fn limits_arrivals(&self) -> bool {
        self.arrivals.iter().any(|&(first, _)| first < ANY)
    }

    pub fn is_outsider(&self, nation: &str) -> bool {
        (self.outsider)(nation)
    }

    /// The years here after which `nation`'s players may take citizenship, where that is
    /// short enough to matter to a list: two in Spain for Latin Americans and a few others
    /// (Civil Code, art. 22.1).
    pub fn citizen_after(&self, nation: &str) -> Option<f64> {
        (self.nation == "ESP" && IBERIAN.contains(&nation)).then_some(2.0)
    }

    /// Whether a contract may name the fee that frees a player: French ones may not
    /// (players' charter, art. 257).
    pub fn allows_release(&self) -> bool {
        self.nation != "FRA"
    }

    /// Whether the law already gives a player a part of his fee, so FIFA's share does not add
    /// to it (RSTP art. 21bis(3)): at least 15% in Spain unless he agrees otherwise (Real
    /// Decreto 1006/1985, art. 13(a)).
    pub fn shares_fees(&self) -> bool {
        self.nation == "ESP"
    }

    /// Whether an under-18 may sign for more than three seasons where FIFA allows it: not in
    /// France (players' charter, art. 260).
    pub fn long_deals(&self) -> bool {
        self.nation != "FRA"
    }

    /// The first day of `year` on which a club here may sign another club's player whose
    /// contract ends that June (`planning/rules/ending-contracts.md`): 1 January in most
    /// countries, the day after the third Saturday in May in England, and never in Turkey,
    /// where it takes his club's written leave.
    pub fn signs_ahead(&self, year: i32) -> Option<NaiveDate> {
        match self.nation {
            "ENG" => NaiveDate::from_weekday_of_month_opt(year, 5, chrono::Weekday::Sat, 3)?.succ_opt(),
            "TUR" => None,
            _ => NaiveDate::from_ymd_opt(year, 1, 1),
        }
    }

    /// The most an agent may take of the pay he agrees, where the law says: a tenth in
    /// France (Code du sport, art. L222-17).
    pub fn agent_cap(&self) -> Option<f64> {
        match self.nation {
            "FRA" => Some(0.10),
            _ => None,
        }
    }
}

/// No league here limits them.
const ANY: usize = usize::MAX;

/// A league with no list of its own.
pub const NO_LIST: Limits = Limits {
    players: ANY, others: ANY, outsiders: ANY, natives: 0, trained: 0, foreigners: ANY, young: 0, free: 21, foreign_free: 21,
};

/// The European Union, the European Economic Area and Switzerland.
const UNION: [&str; 32] = [
    "AUT", "BEL", "BUL", "CRO", "CYP", "CZE", "DEN", "ESP", "EST", "FIN", "FRA", "GER", "GRE", "HUN", "IRL", "ISL", "ITA",
    "LIE", "LTU", "LUX", "LVA", "MLT", "NED", "NIR", "NOR", "POL", "POR", "ROU", "SUI", "SVK", "SVN", "SWE",
];

/// Countries whose workers an agreement with the Union treats as its own once employed:
/// Turkey, the Maghreb and the western Balkans.
const TREATED: [&str; 11] = ["TUR", "ALG", "MAR", "TUN", "ALB", "BIH", "KOS", "MKD", "MNE", "SRB", "MDA"];

const ENGLISH_LISTS: [Limits; 4] = [permits::limits(1), permits::limits(2), permits::limits(3), permits::limits(4)];

/// The Premier League's own limits, and the EFL's five loan players a match, taken as the
/// most a club will hold.
const PREMIER: Loans = Loans { at_once: 2, out: ANY, from_one: 1, season: 4, trained_free: false };
const EFL: Loans = Loans { at_once: 5, out: ANY, from_one: 2, season: 8, trained_free: false };

pub static ENGLAND: Country = Country {
    nation: "ENG",
    price: 1.0,
    abroad: (0.75, -0.40),
    free_abroad: 0.1,
    free_abroad_12: 0.1,
    level_abroad: 0.0,
    asks_12: 0.75,
    shorter: 0,
    borrows: 1.0,
    ages_abroad: [[18.0, 19.2, 20.4, 21.7, 22.3, 23.1, 24.0, 24.9, 25.8, 27.6, 32.4], [19.0, 21.1, 22.6, 23.5, 24.4, 25.3, 26.2, 27.0, 28.9, 31.1, 35.4]],
    own: &["ENG", "WAL"],
    neighbours: &["ENG", "WAL", "SCO", "NIR", "IRL"],
    permits: true,
    trained_from: 0.0,
    lists: ENGLISH_LISTS,
    loans: [PREMIER, EFL, EFL, EFL],
    later_loans: None,
    arrivals: [(ANY, ANY); 4],
    extras: &[],
    outsider: |_| false,
};

/// The DFL's list holds as many as a club likes, with twelve Germans and eight trained in
/// Germany on it (LO §3, LOS §5b). The DFB asks twelve Germans of the 3. Liga too and
/// leaves room for three from outside the Union (SpO §§10, 12a).
const LICENSED: Limits = Limits { natives: 12, trained: 8, ..NO_LIST };
const THIRD: Limits = Limits { outsiders: 3, natives: 12, ..NO_LIST };
const GERMAN_LOANS: Loans = Loans { at_once: 6, out: 6, from_one: 3, season: ANY, trained_free: true };

pub static GERMANY: Country = Country {
    nation: "GER",
    price: 0.42,
    abroad: (1.0, 0.0),
    free_abroad: 0.4,
    free_abroad_12: 0.4,
    level_abroad: 0.0,
    asks_12: 1.0,
    shorter: 0,
    borrows: 0.6,
    ages_abroad: [[18.0, 19.5, 20.5, 21.6, 22.5, 23.2, 24.1, 25.4, 26.5, 28.6, 31.7], [18.9, 21.2, 22.2, 22.9, 24.0, 24.8, 25.7, 26.7, 28.1, 29.6, 34.0]],
    own: &["GER"],
    neighbours: &[],
    permits: false,
    trained_from: 15.0,
    lists: [LICENSED, LICENSED, THIRD, THIRD],
    loans: [GERMAN_LOANS; 4],
    later_loans: None,
    arrivals: [(ANY, ANY); 4],
    extras: &[],
    outsider: |nation| !UNION.contains(&nation) && !TREATED.contains(&nation),
};

/// Countries with an association, cooperation or stabilisation agreement with the Union, as
/// the French players' charter lists them (2026/27, general annex 3).
const ASSOCIATED: [&str; 20] = [
    "ALB", "ALG", "ARM", "AZE", "BIH", "BLR", "GEO", "KAZ", "KGZ", "MAR", "MDA", "MKD", "MNE", "RUS", "SMR", "SRB", "TUN",
    "TUR", "UKR", "UZB",
];

/// The Samoa Agreement's countries in Africa, the Caribbean and the Pacific, from the same
/// annex, where their football association has a code.
const SAMOA: [&str; 70] = [
    "ANG", "ATG", "BAH", "BDI", "BEN", "BFA", "BLZ", "BOT", "BRB", "CGO", "CHA", "CIV", "CMR", "COD", "COK", "COM", "CPV",
    "CTA", "DJI", "DMA", "DOM", "ERI", "ETH", "FIJ", "GAB", "GAM", "GHA", "GNB", "GRN", "GUI", "GUY", "HAI", "JAM", "KEN",
    "LBR", "LCA", "LES", "MAD", "MDV", "MLI", "MOZ", "MRI", "MTN", "MWI", "NAM", "NGA", "NIG", "PNG", "RWA", "SAM", "SDN",
    "SEN", "SEY", "SKN", "SLE", "SOL", "SOM", "STP", "SUR", "SWZ", "TAN", "TGA", "TLS", "TOG", "TRI",
    "UGA", "VAN", "VIN", "ZAM", "ZIM",
];

/// Associations of their own whose players are French or Dutch citizens.
const OVERSEAS: [&str; 8] = ["ARU", "CUW", "GLP", "GUF", "MTQ", "NCL", "REU", "TAH"];

/// The Ibero-American countries, with Andorra, the Philippines and Equatorial Guinea.
const IBERIAN: [&str; 23] = [
    "AND", "ARG", "BOL", "BRA", "CHI", "COL", "CRC", "CUB", "DOM", "ECU", "EQG", "GUA", "HON", "MEX", "NCA", "PAN", "PAR",
    "PER", "PHI", "PUR", "SLV", "URU", "VEN",
];

/// Neither of the Union, nor from a country whose agreement with it bars discrimination at
/// work. France and Spain both word it so; the list is France's, and Spain's own was not found.
fn without_agreement(nation: &str) -> bool {
    ![&UNION[..], &ASSOCIATED, &SAMOA, &OVERSEAS].iter().any(|list| list.contains(&nation))
}

/// The charter limits players without an agreement, by contracts held (art. 553), and the
/// loans of every division together (art. 266). Nothing was found for Ligue 3 or below.
const fn french(outsiders: usize) -> Limits {
    Limits { outsiders, ..NO_LIST }
}
const FRENCH_LOANS: Loans = Loans { at_once: 5, out: 7, from_one: 2, season: ANY, trained_free: false };

pub static FRANCE: Country = Country {
    nation: "FRA",
    price: 0.35,
    abroad: (1.0, 0.35),
    free_abroad: 0.2,
    free_abroad_12: 1.0,
    level_abroad: 0.0,
    asks_12: 0.75,
    shorter: 0,
    borrows: 0.7,
    ages_abroad: [[18.5, 20.1, 21.4, 22.2, 22.8, 23.7, 24.6, 25.5, 26.9, 28.8, 34.1], [18.5, 20.5, 22.1, 23.1, 24.1, 25.2, 26.3, 27.4, 29.0, 31.3, 35.3]],
    own: &["FRA"],
    neighbours: &[],
    permits: false,
    trained_from: 15.0,
    lists: [french(4), french(2), french(ANY), french(ANY)],
    loans: [FRENCH_LOANS; 4],
    later_loans: None,
    arrivals: [(ANY, ANY); 4],
    extras: &[],
    outsider: without_agreement,
};

/// Twenty-five first-team licences, and places for players from outside the Union in the
/// top two divisions (RFEF competition rules 2026/27, arts. 22, 57). Loans are article 81's.
const fn spanish(outsiders: usize) -> Limits {
    Limits { players: 25, others: 25, outsiders, ..NO_LIST }
}
const SPANISH_LOANS: Loans = Loans { at_once: 6, out: 6, from_one: 3, season: ANY, trained_free: true };

pub static SPAIN: Country = Country {
    nation: "ESP",
    price: 0.45,
    abroad: (1.0, 0.0),
    free_abroad: 1.5,
    free_abroad_12: 5.0,
    level_abroad: -0.3,
    asks_12: 1.0,
    shorter: 0,
    borrows: 0.7,
    ages_abroad: [[18.0, 20.0, 21.7, 22.6, 24.1, 24.9, 25.7, 26.5, 27.6, 28.8, 33.7], [19.3, 21.0, 22.8, 24.1, 24.9, 26.1, 27.2, 28.3, 29.4, 31.4, 36.8]],
    own: &["ESP"],
    neighbours: &[],
    permits: false,
    trained_from: 15.0,
    lists: [spanish(3), spanish(2), spanish(ANY), spanish(ANY)],
    loans: [SPANISH_LOANS; 4],
    later_loans: None,
    arrivals: [(ANY, ANY); 4],
    extras: &[],
    outsider: without_agreement,
};

/// Serie A lists 25, of whom eight were trained in Italy, and leaves out everyone under 23 on
/// 31 December (C.U. 245/A). Four of the eight must be the club's own, which is not told
/// apart here. Serie B lists 18 born 24 years before the season or earlier, and Serie C 23;
/// both as the press reports them, and Serie C's youth age is taken from Serie B.
const SERIE_A: Limits = Limits { players: 25, others: 17, free: 22, foreign_free: 22, ..NO_LIST };
const SERIE_B: Limits = Limits { players: 18, others: 18, free: 23, foreign_free: 23, ..NO_LIST };
const SERIE_C: Limits = Limits { players: 23, others: 23, ..SERIE_B };
const ITALIAN_LOANS: Loans = Loans { at_once: 9, out: 9, from_one: ANY, season: 9, trained_free: false };

/// Italy limits no squad's outsiders, only those who come from abroad in a season: three to a
/// Serie A club with none, two to the others, and none below. One British and one Albanian
/// player may come beside them (C.U. 240/A). Turkey and the rest of `TREATED` are outside.
pub static ITALY: Country = Country {
    nation: "ITA",
    price: 0.45,
    abroad: (1.0, 0.0),
    free_abroad: 0.2,
    free_abroad_12: 0.2,
    level_abroad: 0.0,
    asks_12: 1.0,
    shorter: 0,
    borrows: 0.9,
    ages_abroad: [[18.3, 20.0, 21.3, 22.1, 22.6, 23.4, 24.1, 24.9, 25.7, 27.6, 31.8], [19.4, 21.2, 22.4, 23.6, 24.4, 25.3, 26.0, 27.0, 28.6, 30.9, 37.1]],
    own: &["ITA"],
    neighbours: &[],
    permits: false,
    trained_from: 15.0,
    lists: [SERIE_A, SERIE_B, SERIE_C, SERIE_C],
    loans: [ITALIAN_LOANS; 4],
    later_loans: None,
    arrivals: [(3, 2), (0, 0), (0, 0), (0, 0)],
    extras: &[&["ENG", "SCO", "WAL"], &["ALB"]],
    outsider: |nation| !UNION.contains(&nation),
};

/// The A list of 28 has at most 14 foreigners in the Süper Lig, the last of them only with
/// four born in 2003 or later, and 8 in the 1. Lig, with two; the 2. Lig's 25 are all
/// Turkish (the 2026/27 statutes, Annex 2). A Turk born in 2006 or later needs no place, nor
/// does a foreigner in the 1. Lig. The 3. Lig is taken to be as the 2.
const SUPER_LIG: Limits =
    Limits { players: 28, others: 28, natives: 14, foreigners: 14, young: 4, free: 20, foreign_free: permits::NEVER, ..NO_LIST };
const FIRST_LIG: Limits = Limits { natives: 18, foreigners: 8, young: 2, foreign_free: 20, ..SUPER_LIG };
const SECOND_LIG: Limits = Limits { players: 25, others: 25, natives: 0, foreigners: 0, young: 0, ..SUPER_LIG };
/// Seven in and seven out in 2026/27, three a pair of clubs (transfer instruction, art. 15
/// and temporary art. 19), and the standing six after it.
const TURKISH_LOANS: Loans = Loans { at_once: 7, out: 7, from_one: 3, season: ANY, trained_free: true };

pub static TURKEY: Country = Country {
    nation: "TUR",
    price: 0.15,
    abroad: (0.75, -0.40),
    free_abroad: 5.0,
    free_abroad_12: 8.0,
    level_abroad: 0.3,
    asks_12: 0.75,
    shorter: 1,
    borrows: 0.5,
    ages_abroad: [[19.0, 21.3, 22.8, 23.6, 24.6, 25.4, 26.5, 27.7, 28.6, 30.1, 32.3], [19.7, 22.3, 24.3, 25.7, 26.7, 27.8, 28.5, 29.7, 30.7, 32.1, 35.7]],
    own: &["TUR"],
    neighbours: &[],
    permits: false,
    trained_from: 15.0,
    lists: [SUPER_LIG, FIRST_LIG, SECOND_LIG, SECOND_LIG],
    loans: [TURKISH_LOANS; 4],
    later_loans: Some((2027, Loans { at_once: 6, out: 6, ..TURKISH_LOANS })),
    arrivals: [(ANY, ANY); 4],
    extras: &[],
    outsider: |_| false,
};

/// The rules of a country, by the nation its own players play for.
pub fn of(nation: &str) -> Option<&'static Country> {
    [&ENGLAND, &GERMANY, &FRANCE, &SPAIN, &ITALY, &TURKEY].into_iter().find(|country| country.nation == nation)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The third Saturday in May is the 15th in 2027 (the 1st is a Saturday), the 20th in
    /// 2028 (a Monday) and the 19th in 2029 (a Tuesday); clubs may approach the day after.
    #[test]
    fn clubs_may_sign_ahead_from_the_day_their_rules_give() {
        let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d);
        for (year, day) in [(2027, 16), (2028, 21), (2029, 20)] {
            assert_eq!(ENGLAND.signs_ahead(year), date(year, 5, day));
            for country in [&GERMANY, &FRANCE, &SPAIN, &ITALY] {
                assert_eq!(country.signs_ahead(year), date(year, 1, 1));
            }
            assert_eq!(TURKEY.signs_ahead(year), None);
        }
    }

    #[test]
    fn the_union_and_its_agreements_are_apart() {
        assert!(TREATED.iter().all(|nation| !UNION.contains(nation)));
        assert_eq!(UNION.iter().collect::<std::collections::BTreeSet<_>>().len(), UNION.len());
        // The 27 members, Iceland, Liechtenstein, Norway, Switzerland, and Northern
        // Ireland, whose players may hold an Irish passport.
        assert_eq!(UNION.len(), 27 + 4 + 1);
        for (nation, outside) in [("GER", false), ("TUR", false), ("SUI", false), ("BRA", true), ("ENG", true), ("JPN", true), ("SEN", true)] {
            assert_eq!(GERMANY.is_outsider(nation), outside, "{nation}");
        }
    }

    /// The smallest list is no larger than any division's.
    #[test]
    fn the_smallest_list_fits_them_all() {
        for country in [&ENGLAND, &GERMANY, &FRANCE, &SPAIN, &ITALY, &TURKEY] {
            let small = country.smallest();
            for division in 1..=5 {
                let list = country.list(division);
                assert!(small.players <= list.players && small.others <= list.others && small.outsiders <= list.outsiders);
                assert!(small.natives >= list.natives && small.trained >= list.trained);
                assert!(small.foreigners <= list.foreigners && small.young >= list.young);
                // Whoever needs a place on some list needs one on the smallest.
                for (born, native) in (1995..2012).flat_map(|born| [(born, true), (born, false)]) {
                    assert!(list.needs_place(2026, born, native) <= small.needs_place(2026, born, native));
                }
            }
        }
        assert_eq!((ENGLAND.smallest().players, ENGLAND.smallest().others), (22, 14));
        assert_eq!((GERMANY.list(1).natives, GERMANY.list(3).outsiders), (12, 3));
        assert_eq!([1, 2].map(|d| FRANCE.list(d).outsiders), [4, 2]);
        assert_eq!([1, 2].map(|d| (SPAIN.list(d).players, SPAIN.list(d).outsiders)), [(25, 3), (25, 2)]);
    }

    /// Nobody is on two lists, and the two countries read them alike.
    #[test]
    fn an_agreement_with_the_union_frees_a_place() {
        let all: Vec<&str> = [&UNION[..], &ASSOCIATED, &SAMOA, &OVERSEAS].concat();
        assert_eq!(all.iter().collect::<std::collections::BTreeSet<_>>().len(), all.len());
        for (nation, outside) in [
            ("FRA", false), ("POR", false), ("SUI", false), ("MAR", false), ("TUR", false), ("SEN", false), ("CIV", false),
            ("MTQ", false), ("BRA", true), ("ARG", true), ("USA", true), ("JPN", true), ("ENG", true), ("RSA", true), ("EGY", true),
        ] {
            assert_eq!((FRANCE.is_outsider(nation), SPAIN.is_outsider(nation)), (outside, outside), "{nation}");
        }
        // The Civil Code's two years: Latin Americans in Spain, and nobody in France.
        for (nation, years) in [("BRA", Some(2.0)), ("ARG", Some(2.0)), ("PHI", Some(2.0)), ("USA", None), ("JPN", None), ("ENG", None)] {
            assert_eq!((SPAIN.citizen_after(nation), FRANCE.citizen_after(nation)), (years, None), "{nation}");
        }
    }

    /// Turkey's published lists for 2026/27: whoever is born in 2006 or later is free of
    /// them, but for foreigners in the Süper Lig and the 2. Lig.
    #[test]
    fn turkeys_lists_and_loans_are_the_published_ones() {
        let row = |d: u8| { let l = TURKEY.list(d); (l.players, l.foreigners, l.young, l.natives) };
        assert_eq!([1, 2, 3].map(row), [(28, 14, 4, 14), (28, 8, 2, 18), (25, 0, 0, 0)]);
        for division in 1..=3 {
            let needs = |born, native| TURKEY.list(division).needs_place(2026, born, native);
            assert!(needs(2005, true) && !needs(2006, true) && needs(2005, false));
            assert_eq!(needs(2006, false), division != 2);
            assert_eq!(needs(2012, false), division != 2);
        }
        // At least four born in 2003 or later: the season less `YOUNG`.
        assert_eq!(2026 - permits::YOUNG, 2003);
        for (season, most) in [(2026, 7), (2027, 6), (2030, 6)] {
            let loans = TURKEY.loans(1, season);
            assert_eq!((loans.at_once, loans.out, loans.from_one, loans.trained_free), (most, most, 3, true));
        }
    }

    /// Italy's published ages and numbers for 2026/27: a Serie A player under 23 on 31
    /// December 2026 was born in 2004 or later, and Serie B's list is for those of 2002 or
    /// earlier. The British and the Albanians are outsiders with a place of their own.
    #[test]
    fn italys_lists_and_arrivals_are_the_published_ones() {
        let free = |division: u8| (1995..2012).find(|&born| !ITALY.list(division).needs_place(2026, born, true)).unwrap();
        assert_eq!([1, 2, 3].map(free), [2004, 2003, 2003]);
        assert_eq!([1, 2, 3].map(|d| (ITALY.list(d).players, ITALY.list(d).others)), [(25, 17), (18, 18), (23, 23)]);
        assert_eq!([(1, 0), (1, 1), (1, 9), (2, 0), (3, 4)].map(|(d, held)| ITALY.arrivals(d, held)), [3, 2, 2, 0, 0]);
        for (nation, outside) in [("ITA", false), ("SUI", false), ("ALB", true), ("ENG", true), ("TUR", true), ("ARG", true)] {
            assert_eq!(ITALY.is_outsider(nation), outside, "{nation}");
        }
        assert!(ITALY.extras.iter().flat_map(|names| names.iter()).all(|nation| ITALY.is_outsider(nation)));
        assert!(ITALY.limits_arrivals() && !ENGLAND.limits_arrivals() && !GERMANY.limits_arrivals());
    }
}
