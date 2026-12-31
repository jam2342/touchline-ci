//! Name generator v0 for generated players (spec 09 §5, M1 task).
//!
//! Each name is drawn from one culture's given-name and family-name pools, so a name is
//! always internally consistent. Culture weights approximate the nationality mix of
//! Premier League squads (*prior*; refine from real squad lists in M3). Full names are
//! unique across the world, and a block list keeps generated players from sharing the
//! name of a well-known real footballer.

use std::collections::BTreeSet;

mod home;

pub(crate) use home::{HOMES, Home};

use crate::rng::WorldRng;

/// Spec 09 §8 registry: `NAME = 0x0902`.
const NAME: u16 = 0x0902;
const CULTURE: u16 = 1;
const GIVEN: u16 = 3;
const FAMILY: u16 = 4;
const NATION: u16 = 5;
const ABROAD: u16 = 6;
const MAX_ATTEMPTS: u32 = 64;

pub(crate) struct Culture {
    weight: u32,
    given: &'static [&'static str],
    family: &'static [&'static str],
}

const CULTURES: &[Culture] = &[
    // England
    Culture {
        weight: 34,
        given: &[
            "Alfie", "Archie", "Ben", "Callum", "Charlie", "Connor", "Dan", "Dominic", "Ethan",
            "Finley", "Freddie", "George", "Harvey", "Henry", "Isaac", "Jack", "Jacob", "Jake",
            "James", "Jamie", "Jayden", "Joe", "Jordan", "Josh", "Kai", "Lewis", "Liam", "Louis",
            "Luke", "Mason", "Max", "Morgan", "Nathan", "Noah", "Oliver", "Oscar", "Reece",
            "Rhys", "Ryan", "Sam", "Toby", "Tom", "Tyler", "Will", "Zach",
        ],
        family: &[
            "Adams", "Allen", "Archer", "Bailey", "Barker", "Bennett", "Bradley", "Brooks",
            "Burton", "Carter", "Chapman", "Clarke", "Cole", "Cooper", "Dawson", "Dixon",
            "Ellis", "Fisher", "Fletcher", "Ford", "Foster", "Gibbs", "Graham", "Hall", "Harper",
            "Hayes", "Hughes", "Hunt", "Jenkins", "Knight", "Lawson", "Lowe", "Marsh", "Mason",
            "Mills", "Moss", "Nash", "Osborne", "Palmer", "Parker", "Pearce", "Porter", "Reed",
            "Rhodes", "Robinson", "Sharp", "Spencer", "Stone", "Tanner", "Turner", "Walsh",
            "Ward", "Webb", "Wells", "Whitaker", "Wood", "Wright", "Young",
        ],
    },
    // Scotland, Ireland, Wales
    Culture {
        weight: 7,
        given: &[
            "Aaron", "Cian", "Conor", "Darragh", "Dylan", "Ewan", "Fraser", "Gareth", "Owen",
            "Ross", "Rory", "Sean", "Seamus", "Stuart", "Euan", "Niall", "Lachlan", "Gethin",
        ],
        family: &[
            "Boyle", "Byrne", "Cameron", "Doyle", "Duffy", "Evans", "Fraser", "Gallagher",
            "Griffiths", "Kavanagh", "Kelly", "McAllister", "McBride", "McCann", "McGregor",
            "McKenna", "Morgan", "Murray", "O'Brien", "O'Connor", "Quinn", "Ross", "Ryan",
            "Sweeney", "Walsh",
        ],
    },
    // France
    Culture {
        weight: 7,
        given: &[
            "Adrien", "Alexis", "Antoine", "Bastien", "Clement", "Enzo", "Hugo", "Jules",
            "Kylian", "Lucas", "Mathis", "Maxime", "Nathan", "Noe", "Quentin", "Rayan", "Romain",
            "Theo", "Thomas", "Yanis",
        ],
        family: &[
            "Bernard", "Blanc", "Bonnet", "Chevalier", "Dubois", "Durand", "Fabre", "Faure",
            "Fournier", "Garnier", "Girard", "Lambert", "Laurent", "Lefevre", "Leroy", "Marchand",
            "Mercier", "Moreau", "Perrin", "Renaud", "Rousseau", "Vincent",
        ],
    },
    // Brazil
    Culture {
        weight: 6,
        given: &[
            "Arthur", "Caio", "Davi", "Diego", "Eduardo", "Felipe", "Gabriel", "Guilherme",
            "Igor", "Joao", "Lucas", "Matheus", "Murilo", "Pedro", "Rafael", "Renan", "Thiago",
            "Vitor",
        ],
        family: &[
            "Almeida", "Araujo", "Barbosa", "Cardoso", "Carvalho", "Costa", "Ferreira", "Gomes",
            "Lima", "Machado", "Moura", "Nascimento", "Oliveira", "Pereira", "Ribeiro", "Rocha",
            "Santos", "Souza", "Teixeira",
        ],
    },
    // Spain
    Culture {
        weight: 5,
        given: &[
            "Adrian", "Alvaro", "Carlos", "Dani", "Diego", "Hugo", "Ivan", "Javier", "Jorge",
            "Marcos", "Mario", "Pablo", "Raul", "Sergio", "Unai", "Victor",
        ],
        family: &[
            "Alonso", "Blanco", "Castro", "Delgado", "Diaz", "Dominguez", "Gil", "Herrera",
            "Iglesias", "Lozano", "Molina", "Navarro", "Ortega", "Ramos", "Rubio", "Serrano",
            "Torres", "Vidal",
        ],
    },
    // Portugal
    Culture {
        weight: 5,
        given: &[
            "Andre", "Bruno", "Diogo", "Duarte", "Francisco", "Goncalo", "Joao", "Miguel",
            "Nuno", "Rafael", "Rodrigo", "Ruben", "Tiago", "Tomas",
        ],
        family: &[
            "Antunes", "Correia", "Esteves", "Fonseca", "Lopes", "Marques", "Matos", "Mendes",
            "Monteiro", "Neves", "Pinto", "Ramalho", "Sousa", "Tavares", "Vieira",
        ],
    },
    // Netherlands and Belgium
    Culture {
        weight: 5,
        given: &[
            "Bram", "Daan", "Jesse", "Joris", "Lars", "Luuk", "Milan", "Ruben", "Sem", "Stijn",
            "Thijs", "Wout", "Arne", "Jens",
        ],
        family: &[
            "Bakker", "de Boer", "de Groot", "de Jong", "de Vries", "Dekker", "Janssens",
            "Kuipers", "Mulder", "Peeters", "Smit", "van Dam", "van den Berg", "van Dijkhuis",
            "Visser", "Willems",
        ],
    },
    // Germany, Austria, Switzerland
    Culture {
        weight: 3,
        given: &[
            "Felix", "Florian", "Jonas", "Julian", "Leon", "Lukas", "Moritz", "Niklas", "Paul",
            "Tim", "Yannick",
        ],
        family: &[
            "Becker", "Braun", "Fischer", "Hartmann", "Hoffmann", "Keller", "Koch", "Krause",
            "Richter", "Schmitt", "Schulz", "Vogel", "Weber", "Zimmermann",
        ],
    },
    // Nordic
    Culture {
        weight: 5,
        given: &[
            "Anders", "Elias", "Emil", "Erik", "Isak", "Jonas", "Kasper", "Magnus", "Mikkel",
            "Oskar", "Rasmus", "Sander", "Viktor",
        ],
        family: &[
            "Andersen", "Berg", "Dahl", "Eriksson", "Hansen", "Holm", "Johansson", "Larsen",
            "Lindqvist", "Lund", "Nielsen", "Nyberg", "Olsen", "Strand",
        ],
    },
    // West Africa
    Culture {
        weight: 8,
        given: &[
            "Abdoulaye", "Amadou", "Chidi", "Emeka", "Ibrahim", "Ismaila", "Kelechi", "Kwame",
            "Kofi", "Mamadou", "Moussa", "Ousmane", "Samuel", "Seydou", "Tunde", "Yaw",
        ],
        family: &[
            "Adeyemi", "Appiah", "Asante", "Bamba", "Cisse", "Diallo", "Diop", "Fofana", "Kone",
            "Mensah", "Ndiaye", "Nwosu", "Okafor", "Okonkwo", "Owusu", "Sarr", "Toure",
            "Traore",
        ],
    },
    // Argentina and Uruguay
    Culture {
        weight: 4,
        given: &[
            "Agustin", "Facundo", "Franco", "Gonzalo", "Joaquin", "Lautaro", "Mateo", "Matias",
            "Nicolas", "Santiago", "Tomas",
        ],
        family: &[
            "Acosta", "Benitez", "Cabrera", "Ferreyra", "Godoy", "Ledesma", "Medina", "Paredes",
            "Quiroga", "Rios", "Sosa", "Villalba",
        ],
    },
    // Italy
    Culture {
        weight: 2,
        given: &[
            "Alessandro", "Andrea", "Davide", "Federico", "Lorenzo", "Matteo", "Riccardo",
            "Simone",
        ],
        family: &[
            "Bianchi", "Colombo", "Conti", "Esposito", "Ferrari", "Galli", "Marino", "Ricci",
            "Romano", "Rossetti",
        ],
    },
    // Central and Eastern Europe, Balkans
    Culture {
        weight: 4,
        given: &[
            "Adam", "Dominik", "Filip", "Jakub", "Kamil", "Luka", "Marko", "Mateusz", "Nikola",
            "Stefan", "Tomas",
        ],
        family: &[
            "Horvat", "Jankovic", "Kowalski", "Kovac", "Markovic", "Nowak", "Novak", "Petrovic",
            "Simic", "Wisniewski", "Zielinski",
        ],
    },
    // Japan and South Korea
    Culture {
        weight: 2,
        given: &[
            "Daichi", "Haruto", "Kaito", "Ren", "Sota", "Yuto", "Ji-ho", "Min-jun", "Seo-jun",
        ],
        family: &[
            "Ito", "Kato", "Kobayashi", "Nakamura", "Sato", "Takahashi", "Kim", "Lee", "Park",
        ],
    },
];

/// Well-known real footballers a generated player must not share a name with (v0).
const BLOCKED: &[&str] = &[
    "Ben White", "Bruno Fernandes", "Callum Wilson", "Charlie Taylor", "Conor Gallagher",
    "Dan Burn", "Diogo Dalot", "Diogo Jota", "Harry Kane", "Harvey Barnes", "Jack Grealish",
    "Jack Harrison", "Jacob Ramsey", "Jamie Vardy", "Joe Gomez", "Joe Willock", "John Stones",
    "Jordan Henderson", "Jordan Pickford", "Kyle Walker", "Lewis Hall", "Lewis Dunk",
    "Luke Shaw", "Mason Mount", "Morgan Rogers", "Nathan Ake", "Ollie Watkins", "Reece James",
    "Ruben Dias", "Ryan Fraser", "Tyler Adams", "Will Hughes", "Joao Felix", "Joao Pedro",
    "Bruno Guimaraes", "Ruben Neves", "Lucas Paqueta", "Gabriel Jesus", "Lautaro Martinez",
    "Enzo Fernandez", "Kai Havertz", "Mamadou Sakho", "Sean Longstaff", "Jamie Gittens",
    "Moussa Diaby", "Mateo Kovacic", "Rafael Leao", "Thiago Silva", "Pedro Neto", "Luuk de Jong",
];

/// The countries a culture's players play for, in `CULTURES`' order, with their shares.
const NATIONS: [&[(&str, f64)]; 14] = [
    &[("ENG", 1.0)],
    &[("IRL", 0.4), ("SCO", 0.35), ("WAL", 0.15), ("NIR", 0.1)],
    &[("FRA", 1.0)],
    &[("BRA", 1.0)],
    &[("ESP", 1.0)],
    &[("POR", 1.0)],
    &[("NED", 0.6), ("BEL", 0.4)],
    &[("GER", 0.6), ("SUI", 0.2), ("AUT", 0.2)],
    &[("SWE", 0.35), ("DEN", 0.35), ("NOR", 0.3)],
    &[("NGA", 0.4), ("GHA", 0.25), ("CIV", 0.2), ("SEN", 0.15)],
    &[("ARG", 0.7), ("URU", 0.3)],
    &[("ITA", 1.0)],
    &[("CRO", 0.3), ("SRB", 0.25), ("POL", 0.25), ("CZE", 0.2)],
    &[("JPN", 0.65), ("KOR", 0.35)],
];

/// The share of a foreign club's players who come from its own country (*prior*).
const NATIVE: f64 = 0.6;

/// Where a player who came up at clubs here is from: the shares of England, and of
/// Ireland and the rest of Britain. Everyone else shares what is left, by the cultures'
/// weights. Of the 679 homegrown players in the 2026/27 Premier League and Championship
/// squads (36 months here before 21, `data/trace_training.py`), 65.7% play for England,
/// 15.6% for Ireland, Wales, Scotland or Northern Ireland and 18.7% for someone else.
const HOMEGROWN: [f64; 2] = [0.66, 0.16];

/// The culture `person` is drawn from: one of all of them, or for a player who came up in
/// the country `at`, its own or another. Nobody abroad is English.
fn culture_of(rng: &WorldRng, person: u64, at: Option<&str>) -> usize {
    let own = at.and_then(|at| NATIONS.iter().position(|nations| nations.iter().any(|(nation, _)| *nation == at)));
    let unit = |k| (rng.draw(NAME, person, 0, ABROAD, k) >> 11) as f64 / (1_u64 << 53) as f64;
    let first = if own == Some(0) {
        let [english, british] = HOMEGROWN;
        match unit(0) {
            u if u < english => return 0,
            u if u < english + british => return 1,
            _ => 2,
        }
    } else {
        if let Some(own) = own.filter(|_| unit(0) < NATIVE) {
            return own;
        }
        usize::from(at.is_some())
    };
    let total: u32 = CULTURES[first..].iter().map(|culture| culture.weight).sum();
    let mut ticket = pick(rng.draw(NAME, person, 0, CULTURE, 0), total);
    first + CULTURES[first..].iter()
        .position(|culture| {
            if ticket < culture.weight {
                true
            } else {
                ticket -= culture.weight;
                false
            }
        })
        .expect("the ticket is below the total weight")
}

/// Where a country world's player is from: the world's own country, or a culture by its
/// place among `CULTURES`, Turkey and North Africa.
enum From {
    Home,
    Culture(usize),
}

/// The countries of a culture, those two included.
fn nations(culture: usize) -> &'static [(&'static str, f64)] {
    NATIONS.get(culture).copied().unwrap_or_else(|| home::NATIONS[culture - NATIONS.len()])
}

impl Home {
    /// Where `person` is from. A player at a club abroad (`at`) is its own country's more
    /// often than not; one who came up here, an academy's graduate among them, is nearly
    /// always this one's.
    fn origin(&self, rng: &WorldRng, person: u64, at: Option<&str>) -> From {
        let unit = |k| (rng.draw(NAME, person, 0, ABROAD, k) >> 11) as f64 / (1_u64 << 53) as f64;
        if let Some(at) = at.filter(|&at| at != self.nation) {
            let own = (0..self.mix.len()).find(|&c| nations(c).iter().any(|(nation, _)| *nation == at));
            if let Some(own) = own.filter(|_| unit(0) < NATIVE) {
                return From::Culture(own);
            }
        } else {
            let person = crate::PersonId(person);
            let share = self.native[usize::from(crate::league::opening_division(crate::contract::first_club(person))) - 1];
            let graduate = at.is_some() || crate::contract::joined_from_outside(person) == Some(false);
            if unit(0) < if graduate { share.max(home::GRADUATES) } else { share } {
                return From::Home;
            }
        }
        let mut ticket = pick(rng.draw(NAME, person, 0, CULTURE, 0), self.mix.iter().sum());
        let culture = self.mix.iter().position(|&weight| {
            let here = ticket < weight;
            ticket = ticket.saturating_sub(weight);
            here
        });
        From::Culture(culture.expect("the ticket is below the total weight"))
    }
}

/// The country a generated player plays for, by the culture his name is from; `home` and
/// `at` as in `NameGenerator`.
pub(crate) fn nation(rng: &WorldRng, home: Option<&Home>, person: u64, at: Option<&str>) -> &'static str {
    let list = match home.map(|home| (home, home.origin(rng, person, at))) {
        None => NATIONS[culture_of(rng, person, at)],
        Some((home, From::Home)) => return home.nation,
        Some((_, From::Culture(culture))) => nations(culture),
    };
    let abroad_at = at.filter(|&at| home.is_none_or(|home| home.nation != at));
    if let Some((own, _)) = list.iter().find(|(nation, _)| Some(*nation) == abroad_at) {
        return own;
    }
    // A foreigner of the home country's own culture is a neighbour's.
    let abroad = |nation: &str| home.is_none_or(|home| home.nation != nation);
    let all: f64 = if home.is_some() { list.iter().filter(|(n, _)| abroad(n)).map(|(_, share)| share).sum() } else { 1.0 };
    let mut unit = all * ((rng.draw(NAME, person, 0, NATION, 0) >> 11) as f64 / (1_u64 << 53) as f64);
    list.iter().filter(|(n, _)| abroad(n)).find(|(_, share)| { unit -= share; unit < 0.0 }).unwrap_or(&list[0]).0
}

/// Draws unique, culturally consistent names. Call in a fixed order (sorted person IDs)
/// so the result is deterministic.
pub(crate) struct NameGenerator<'a> {
    rng: &'a WorldRng,
    /// The country, in a country world outside England.
    home: Option<&'static Home>,
    used: BTreeSet<String>,
    /// Whether a player whose culture has run out of names takes a second family name.
    /// Careers from before it give him his number instead.
    double: bool,
}

impl<'a> NameGenerator<'a> {
    pub(crate) fn new(rng: &'a WorldRng, home: Option<&'static Home>) -> Self {
        Self {
            rng,
            home,
            used: BTreeSet::new(),
            double: home.is_some(),
        }
    }

    /// The same names, with second family names once a culture has run out.
    pub(crate) fn with_double(mut self, double: bool) -> Self {
        self.double |= double;
        self
    }

    /// A generator that also avoids `taken`, for players created during a career.
    pub(crate) fn excluding(rng: &'a WorldRng, home: Option<&'static Home>, taken: impl IntoIterator<Item = String>) -> Self {
        Self { rng, home, used: taken.into_iter().collect(), double: home.is_some() }
    }

    pub(crate) fn name(&mut self, person: u64) -> String {
        self.name_at(person, None)
    }

    /// The name of a player who came up in the country `at`, if one is given.
    pub(crate) fn name_at(&mut self, person: u64, at: Option<&str>) -> String {
        let name = self.free_name(person, at);
        self.used.insert(name.clone());
        name
    }

    /// The name an academy boy known as `name` signs with: his own, or with a second family
    /// name if a professional here has it already.
    pub(crate) fn signs(&mut self, person: u64, name: String, at: Option<&str>) -> String {
        let name = if self.used.contains(&name) {
            let other = self.free_name(person, at);
            let family = other.split_once(' ').map_or(other.as_str(), |(_, family)| family);
            Some(format!("{name} {family}")).filter(|full| !self.used.contains(full)).unwrap_or(other)
        } else {
            name
        };
        self.used.insert(name.clone());
        name
    }

    /// The name `name_at` would give him, without taking it.
    pub(crate) fn free_name(&self, person: u64, at: Option<&str>) -> String {
        let culture = match self.home.map(|home| (home, home.origin(self.rng, person, at))) {
            None => &CULTURES[culture_of(self.rng, person, at)],
            Some((home, From::Home)) => &home.names,
            Some((_, From::Culture(home::TURKEY))) => &HOMES.iter().find(|h| h.nation == "TUR").expect("Turkey's names").names,
            Some((_, From::Culture(home::NORTH_AFRICA))) => &home::MAGHREB,
            Some((_, From::Culture(culture))) => &CULTURES[culture],
        };
        let one = |kind, attempt, list: &[&'static str]| {
            list[pick(self.rng.draw(NAME, person, 0, kind, attempt), list.len() as u32) as usize]
        };
        let free = |full: &String| {
            let full = full.as_str();
            let blocked = BLOCKED.contains(&full) || self.home.is_some() && home::BLOCKED.contains(&full);
            !blocked && !self.used.contains(full)
        };
        let single = |attempt| {
            format!("{} {}", one(GIVEN, attempt, culture.given), one(FAMILY, attempt, culture.family))
        };
        if let Some(full) = (0..MAX_ATTEMPTS).map(single).find(free) {
            return full;
        }
        // A small culture most of whose names are taken: Portugal's lists make 210, and a
        // world of two thousand players can want nearly all of them.
        let pair = |attempt| {
            let second = one(FAMILY, attempt + MAX_ATTEMPTS, culture.family);
            (second != one(FAMILY, attempt, culture.family)).then(|| format!("{} {second}", single(attempt)))
        };
        let double = self.double.then(|| (0..MAX_ATTEMPTS).filter_map(pair).find(free)).flatten();
        double.unwrap_or_else(|| format!("{} {} {person}", culture.given[0], culture.family[0]))
    }
}

fn pick(random: u64, len: u32) -> u32 {
    ((u128::from(random) * u128::from(len)) >> 64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_deterministic_and_never_blocked() {
        let rng = WorldRng::new(9);
        let mut first = NameGenerator::new(&rng, None);
        let names: Vec<_> = (1..=2_000).map(|id| first.name(id)).collect();
        let unique: BTreeSet<_> = names.iter().collect();
        assert_eq!(unique.len(), names.len());
        assert!(names.iter().all(|name| !BLOCKED.contains(&name.as_str())));
        let mut again = NameGenerator::new(&rng, None);
        assert!((1..=2_000).map(|id| again.name(id)).eq(names.iter().cloned()));
    }

    /// A world that has used every single name of every culture still names 2,000 more
    /// players without a number: the smallest culture (Japan and Korea's, 9 by 9) has
    /// 9 × 9 × 8 = 648 double names, and about 2 in 76 of the players, some 53, want one.
    /// A draw then fails only if 64 in a row are taken: below (53/648)^64.
    #[test]
    fn a_culture_out_of_names_gives_a_second_family_name() {
        let rng = WorldRng::new(5);
        let every = || CULTURES.iter()
            .flat_map(|c| c.given.iter().flat_map(|g| c.family.iter().map(move |f| format!("{g} {f}"))));
        let mut names = NameGenerator::excluding(&rng, None, every()).with_double(true);
        let singles: BTreeSet<String> = every().collect();
        let mut seen = BTreeSet::new();
        for person in 1..=2_000 {
            let free = names.free_name(person, None);
            let name = names.name_at(person, None);
            assert_eq!(free, name);
            assert!(!name.contains(|c: char| c.is_ascii_digit()), "{name}");
            assert!(!singles.contains(&name) && seen.insert(name));
        }
        let old = NameGenerator::excluding(&rng, None, every()).free_name(7, None);
        assert!(old.ends_with(" 7"), "older careers keep the number: {old}");
    }

    #[test]
    fn every_pool_entry_is_well_formed() {
        for culture in CULTURES {
            assert!(culture.weight > 0 && !culture.given.is_empty() && !culture.family.is_empty());
            for part in culture.given.iter().chain(culture.family) {
                assert_eq!(part.trim(), *part);
                assert!(!part.is_empty());
            }
        }
    }

    #[test]
    fn a_players_country_goes_with_his_name() {
        let rng = WorldRng::new(3);
        assert_eq!(NATIONS.len(), CULTURES.len());
        for nations in NATIONS {
            assert!((nations.iter().map(|(_, share)| share).sum::<f64>() - 1.0).abs() < 1e-9);
        }
        let share = |at, wanted: &str| (1..=4_000).filter(|&p| nation(&rng, None, p, at) == wanted).count() as f64 / 4_000.0;
        assert!((0.31..0.37).contains(&share(None, "ENG")));
        assert!((0.60..0.72).contains(&share(Some("ESP"), "ESP")));
        assert_eq!(share(Some("USA"), "ENG"), 0.0);
        // Who came up here: 0.66 English and 0.16 from Ireland and the rest of Britain,
        // which is 0.4, 0.35, 0.15 and 0.1 of them, so 0.064, 0.056, 0.024 and 0.016. The
        // rest is 0.18. Four standard errors of 4,000 draws, 4·√(q(1−q)/4,000), either way.
        let mut british = 0.0;
        let error = |q: f64| 4.0 * (q * (1.0 - q) / 4_000.0).sqrt();
        for (nation, q) in
            [("ENG", 0.66), ("IRL", 0.064), ("SCO", 0.056), ("WAL", 0.024), ("NIR", 0.016)]
        {
            let found = share(Some("ENG"), nation);
            assert!((found - q).abs() < error(q), "{nation}: {found} for {q}");
            british += found;
        }
        assert!((1.0 - british - 0.18).abs() < error(0.18));
        assert!((1..=500).all(|p| culture_of(&rng, p, None) > 0 || nation(&rng, None, p, None) == "ENG"));
    }

    #[test]
    fn a_squad_draws_from_several_cultures() {
        let rng = WorldRng::new(1);
        let mut names = NameGenerator::new(&rng, None);
        let families: BTreeSet<_> = (0..21)
            .map(|id| names.name(10_100 + id).split(' ').next_back().unwrap().to_owned())
            .collect();
        assert!(families.len() >= 18, "{families:?}");
    }

    /// Each country world draws its own share of natives, and the rest in the proportions
    /// of `mix`: binomial shares, checked to four standard errors.
    #[test]
    fn a_country_world_draws_its_own_players() {
        let rng = WorldRng::new(5);
        for home in &HOMES {
            assert!((home::NATIONS.iter().flat_map(|n| n.iter()).map(|(_, share)| share).sum::<f64>() - 2.0).abs() < 1e-9);
            let near = |share: f64, wanted: f64, n: usize| {
                let error = (wanted * (1.0 - wanted) / n as f64).sqrt();
                assert!((share - wanted).abs() <= 4.0 * error + 1e-12, "{}: {share} for {wanted}", home.pack);
            };
            let first = |tier: u8| {
                let clubs = (1..10_000).map(crate::TeamId).filter(|&team| crate::league::opening_division(team) == tier);
                let of = |team: &crate::TeamId| crate::league::nation_of([*team, *team]).is_some_and(|n| n.pack == home.pack);
                clubs.filter(of).map(|team| team.0).collect::<Vec<_>>()
            };
            let mut foreign = [0_usize; 16];
            for tier in 1..=4 {
                let people: Vec<u64> = first(tier).into_iter().flat_map(|team| (1..=100).map(move |k| team * 100 + k)).collect();
                assert!(people.len() >= 1_800);
                let mut native = 0;
                for &person in &people {
                    match home.origin(&rng, person, None) {
                        From::Home => native += 1,
                        From::Culture(culture) => foreign[culture] += 1,
                    }
                    let country = nation(&rng, Some(home), person, None);
                    assert_eq!(country == home.nation, matches!(home.origin(&rng, person, None), From::Home));
                }
                near(native as f64 / people.len() as f64, home.native[usize::from(tier) - 1], people.len());
                // Whoever came up here is its own at an academy's rate, and nobody else's.
                let own = people.iter().filter(|&&p| nation(&rng, Some(home), p, Some(home.nation)) == home.nation).count();
                near(own as f64 / people.len() as f64, home.native[usize::from(tier) - 1].max(home::GRADUATES), people.len());
            }
            let (all, weights) = (foreign.iter().sum::<usize>(), home.mix.iter().sum::<u32>());
            for (seen, weight) in foreign.iter().zip(home.mix) {
                near(*seen as f64 / all as f64, f64::from(weight) / f64::from(weights), all);
            }
        }
    }

    /// The pools are large enough that a world's players keep names of their own.
    #[test]
    fn a_country_world_runs_out_of_no_names() {
        for home in &HOMES {
            for list in [home.names.given, home.names.family, home::MAGHREB.given, home::MAGHREB.family] {
                assert_eq!(list.iter().collect::<BTreeSet<_>>().len(), list.len(), "{}", home.pack);
            }
            let rng = WorldRng::new(2);
            let mut names = NameGenerator::new(&rng, Some(home));
            // Three thousand natives: the pool is at least one and a half times that.
            assert!(home.names.given.len() * home.names.family.len() >= 4_500);
            for id in 1..=3_000 {
                let name = names.name(id);
                assert!(!name.contains(|c: char| c.is_ascii_digit()) && !home::BLOCKED.contains(&name.as_str()), "{name}");
            }
        }
    }
}
