//! The names of players in the country worlds (M4c). The Premier League's mix of cultures
//! would fill the 3. Liga with Englishmen, so each country draws its own players from its
//! own, larger pools, and the rest from the cultures that play there.

use super::Culture;

/// Where a country world's generated players come from.
pub(crate) struct Home {
    /// The world's pack, and the country its own players play for.
    pub pack: &'static str,
    pub nation: &'static str,
    /// The share of a club's players from there, by the division the club opened in and
    /// then for the pool. The top divisions and most second ones are counted in the
    /// 2026/27 squads, and Germany's third; the others are *priors*, but for the foreigners
    /// Turkey's lower divisions allow: at most eight of 28 in the 1. Lig, none below it.
    pub native: [f64; 4],
    /// The weights of the other players' cultures, in `super::CULTURES`' order and then
    /// Turkey and North Africa, counted in the same squads.
    pub mix: [u32; 16],
    pub(super) names: Culture,
}

/// The share of an academy's graduates from its own country (*prior*).
pub(super) const GRADUATES: f64 = 0.85;

pub(super) const TURKEY: usize = 14;
pub(super) const NORTH_AFRICA: usize = 15;

/// The countries of the two cultures only these worlds have.
pub(super) const NATIONS: [&[(&str, f64)]; 2] =
    [&[("TUR", 1.0)], &[("MAR", 0.5), ("ALG", 0.3), ("TUN", 0.1), ("EGY", 0.1)]];

pub(super) const MAGHREB: Culture = Culture {
    weight: 0,
    given: &[
        "Adel", "Amine", "Anis", "Ayoub", "Bilal", "Hamza", "Ilyas", "Ismael", "Karim", "Mehdi", "Mohamed", "Nabil",
        "Nassim", "Omar", "Rachid", "Reda", "Samir", "Sofiane", "Walid", "Yacine", "Youssef", "Zakaria",
    ],
    family: &[
        "Abdelli", "Amrani", "Aouad", "Belhadj", "Benali", "Benkirane", "Bouzid", "Chaouch", "Cherif", "El Fassi",
        "El Idrissi", "Ghazi", "Haddad", "Hamdi", "Kaddour", "Khelifi", "Mansouri", "Meziane", "Naciri", "Rahmani",
        "Saidi", "Slimani", "Tahiri", "Toumi", "Zerouali", "Ziani",
    ],
};

pub(crate) const HOMES: [Home; 5] = [
    Home {
        pack: "germany",
        nation: "GER",
        native: [0.45, 0.60, 0.78, 0.85],
        mix: [35, 9, 53, 10, 7, 17, 44, 72, 73, 59, 9, 11, 133, 43, 29, 29],
        names: Culture {
            weight: 0,
            given: &[
                "Alexander", "Anton", "Ben", "Benedikt", "Bennet", "Christian", "Christoph", "Daniel", "David", "Dennis",
                "Dominik", "Elias", "Emil", "Erik", "Fabian", "Felix", "Finn", "Florian", "Frederik", "Hannes", "Henri",
                "Jakob", "Jan", "Jannik", "Johannes", "Jonas", "Jonathan", "Julian", "Justin", "Kevin", "Kilian",
                "Konstantin", "Lars", "Laurin", "Lennart", "Leon", "Leonard", "Linus", "Louis", "Luca", "Lukas", "Malte",
                "Marcel", "Marco", "Marius", "Marvin", "Matthias", "Max", "Maximilian", "Mika", "Moritz", "Nico", "Niklas",
                "Noah", "Oskar", "Pascal", "Patrick", "Paul", "Philipp", "Robin", "Sebastian", "Simon", "Stefan", "Tim",
                "Timo", "Tobias", "Tom", "Vincent", "Yannick",
            ],
            family: &[
                "Albrecht", "Arnold", "Bauer", "Baumann", "Beck", "Becker", "Berger", "Bergmann", "Bischoff", "Brandt",
                "Braun", "Busch", "Dietrich", "Ebert", "Engel", "Fischer", "Frank", "Franke", "Friedrich", "Fuchs", "Geiger",
                "Graf", "Gross", "Haas", "Hahn", "Hartmann", "Heinrich", "Hermann", "Hofmann", "Horn", "Huber", "Jansen",
                "Kaiser", "Keller", "Klein", "Koch", "Kraft", "Kramer", "Krause", "Kuhn", "Lang", "Lange", "Lehmann",
                "Lorenz", "Ludwig", "Maier", "Marx", "Mayer", "Meyer", "Moeller", "Neumann", "Otto", "Peters", "Pfeiffer",
                "Pohl", "Reuter", "Richter", "Riedel", "Roth", "Sauer", "Schaefer", "Scherer", "Schmitz", "Schneider",
                "Scholz", "Schreiber", "Schroeder", "Schubert", "Schuster", "Seidel", "Simon", "Sommer", "Stein", "Thomas",
                "Vogt", "Voigt", "Wagner", "Walter", "Weiss", "Werner", "Winkler", "Winter", "Wolf", "Ziegler",
            ],
        },
    },
    Home {
        pack: "france",
        nation: "FRA",
        native: [0.40, 0.58, 0.75, 0.80],
        mix: [22, 2, 0, 11, 12, 25, 28, 22, 28, 210, 12, 8, 30, 9, 2, 65],
        names: Culture {
            weight: 0,
            given: &[
                "Adam", "Adrien", "Alexandre", "Alexis", "Amine", "Antoine", "Arthur", "Aurelien", "Axel", "Baptiste",
                "Bastien", "Benjamin", "Clement", "Corentin", "Damien", "Dylan", "Enzo", "Ethan", "Evan", "Florian",
                "Gabin", "Gaetan", "Gauthier", "Guillaume", "Hugo", "Ibrahim", "Jeremy", "Jordan", "Jules", "Julien",
                "Kevin", "Leo", "Loic", "Lorenzo", "Louis", "Lucas", "Malo", "Mamadou", "Mathieu", "Mathis", "Maxence",
                "Maxime", "Mehdi", "Moussa", "Nathan", "Nicolas", "Nolan", "Oumar", "Pierre", "Quentin", "Rayan", "Remi",
                "Robin", "Romain", "Samuel", "Simon", "Steven", "Theo", "Thibault", "Thomas", "Titouan", "Tom", "Tony",
                "Valentin", "Victor", "William", "Yanis", "Yoann",
            ],
            family: &[
                "Andre", "Arnaud", "Aubert", "Bah", "Barbier", "Barry", "Baron", "Benoit", "Bernard", "Bertin", "Besson",
                "Blanchard", "Bonnet", "Boucher", "Bourgeois", "Brunet", "Camara", "Carpentier", "Charpentier", "Cisse",
                "Clement", "Colin", "Collet", "Coulibaly", "David", "Denis", "Diallo", "Diarra", "Dumas", "Dumont",
                "Dupont", "Durand", "Fall", "Fontaine", "Fournier", "Gaillard", "Garnier", "Gauthier", "Gerard", "Giraud",
                "Gomis", "Guerin", "Guillot", "Henry", "Hubert", "Jacquet", "Joly", "Konate", "Lacroix", "Lambert",
                "Leclerc", "Lefebvre", "Legrand", "Lemaire", "Leroux", "Lucas", "Marie", "Martin", "Masson", "Mathieu",
                "Menard", "Mercier", "Meunier", "Meyer", "Michel", "Morin", "Ndiaye", "Nicolas", "Noel", "Olivier",
                "Perrot", "Petit", "Philippe", "Picard", "Renard", "Rey", "Riviere", "Robert", "Roche", "Roger", "Rolland",
                "Roux", "Roy", "Sanogo", "Schmitt", "Simon", "Sow", "Tessier", "Traore", "Vidal",
            ],
        },
    },
    Home {
        pack: "spain",
        nation: "ESP",
        native: [0.57, 0.70, 0.85, 0.90],
        mix: [17, 3, 36, 23, 0, 24, 27, 9, 14, 64, 86, 10, 56, 8, 4, 32],
        names: Culture {
            weight: 0,
            given: &[
                "Aaron", "Abel", "Adrian", "Aitor", "Alberto", "Alejandro", "Alex", "Alvaro", "Ander", "Andres", "Angel",
                "Antonio", "Arnau", "Asier", "Borja", "Carlos", "Cesar", "Cristian", "Daniel", "David", "Diego", "Eduardo",
                "Eneko", "Enrique", "Eric", "Ernesto", "Fernando", "Fran", "Francisco", "Gabriel", "Gerard", "Gonzalo",
                "Guillermo", "Gorka", "Hector", "Hugo", "Ignacio", "Iker", "Imanol", "Ivan", "Jaime", "Javier", "Jesus",
                "Jon", "Jordi", "Jorge", "Jose", "Juan", "Julen", "Lucas", "Luis", "Manuel", "Marc", "Marcos", "Mario",
                "Martin", "Miguel", "Mikel", "Nacho", "Nil", "Oier", "Oscar", "Pablo", "Pau", "Pedro", "Pol", "Rafael",
                "Raul", "Ruben", "Samuel", "Santiago", "Sergi", "Sergio", "Unai", "Victor", "Xavi",
            ],
            family: &[
                "Aguilar", "Alonso", "Alvarez", "Arias", "Arrizabalaga", "Benitez", "Blanco", "Bravo", "Caballero",
                "Cabrera", "Calvo", "Campos", "Cano", "Carmona", "Carrasco", "Castillo", "Castro", "Cortes", "Crespo",
                "Cruz", "Delgado", "Diaz", "Diez", "Dominguez", "Duran", "Echeverria", "Esteban", "Etxeberria",
                "Fernandez", "Ferrer", "Flores", "Fuentes", "Gallardo", "Gallego", "Garcia", "Garrido", "Gimenez",
                "Gomez", "Gonzalez", "Guerrero", "Gutierrez", "Hernandez", "Herrero", "Hidalgo", "Ibanez", "Izquierdo",
                "Jimenez", "Leon", "Lopez", "Lorenzo", "Marin", "Martin", "Martinez", "Medina", "Mendez", "Mendizabal",
                "Molina", "Montero", "Montoya", "Mora", "Morales", "Moreno", "Moya", "Munoz", "Navarro", "Nieto", "Nunez",
                "Ortega", "Ortiz", "Pardo", "Parra", "Pascual", "Pastor", "Perez", "Prieto", "Puig", "Ramirez", "Rivas",
                "Roca", "Rodriguez", "Rojas", "Roman", "Romero", "Rubio", "Ruiz", "Saez", "Sala", "Sanchez", "Santana",
                "Santos", "Sanz", "Serra", "Soler", "Soto", "Suarez", "Vargas", "Vazquez", "Vega", "Velasco", "Vicente",
            ],
        },
    },
    Home {
        pack: "turkey",
        nation: "TUR",
        native: [0.49, 0.75, 1.0, 1.0],
        mix: [6, 6, 15, 14, 4, 24, 12, 18, 9, 74, 7, 5, 59, 5, 0, 10],
        names: Culture {
            weight: 0,
            given: &[
                "Abdullah", "Adem", "Ahmet", "Ali", "Alper", "Arda", "Atakan", "Baris", "Batuhan", "Berat", "Berk",
                "Berkay", "Bilal", "Bugra", "Burak", "Can", "Cem", "Cenk", "Cihan", "Deniz", "Dogukan", "Efe", "Emirhan",
                "Emre", "Enes", "Erdem", "Eren", "Erkan", "Ertugrul", "Fatih", "Furkan", "Gokhan", "Hakan", "Halil",
                "Hamza", "Hasan", "Huseyin", "Ibrahim", "Ismail", "Kaan", "Kadir", "Kerem", "Koray", "Levent", "Mehmet",
                "Mert", "Metehan", "Muhammed", "Murat", "Mustafa", "Oguz", "Oguzhan", "Okan", "Omer", "Onur", "Orhan",
                "Osman", "Ozan", "Ramazan", "Salih", "Samet", "Selim", "Semih", "Sercan", "Serdar", "Serkan", "Sinan",
                "Taha", "Tarik", "Tolga", "Ugur", "Umut", "Volkan", "Yasin", "Yigit", "Yunus", "Yusuf", "Zeki",
            ],
            family: &[
                "Acar", "Akbulut", "Akgun", "Akin", "Aksoy", "Aktas", "Alkan", "Altun", "Arslan", "Aslan", "Atalay",
                "Ates", "Avci", "Aydemir", "Aydin", "Aygun", "Balci", "Basaran", "Bayram", "Bektas", "Bilgin", "Bozkurt",
                "Bulut", "Can", "Candan", "Cakir", "Celik", "Cetin", "Ceylan", "Cinar", "Coban", "Coskun", "Demir",
                "Demirci", "Demirel", "Dincer", "Dogan", "Duman", "Durmaz", "Elmas", "Erdogan", "Erdem", "Ergin", "Eroglu",
                "Gokce", "Gul", "Guler", "Gumus", "Gunduz", "Gunes", "Gungor", "Gurbuz", "Kahraman", "Kaplan", "Kara",
                "Karaca", "Karaman", "Karatas", "Kaya", "Keskin", "Kilic", "Koc", "Korkmaz", "Kose", "Kurt", "Kurtulus",
                "Kutlu", "Ozcan", "Ozdemir", "Ozer", "Ozkan", "Ozturk", "Polat", "Sahin", "Sari", "Sarikaya", "Sen",
                "Sezer", "Simsek", "Sonmez", "Soylu", "Tas", "Tasci", "Tekin", "Tunc", "Turan", "Turk", "Turkmen", "Ucar",
                "Uysal", "Uzun", "Yalcin", "Yaman", "Yavuz", "Yildirim", "Yildiz", "Yilmaz", "Yuksel", "Yurt", "Zengin",
            ],
        },
    },
    Home {
        pack: "italy",
        nation: "ITA",
        native: [0.32, 0.73, 0.90, 0.90],
        mix: [26, 13, 49, 32, 30, 28, 41, 35, 45, 64, 51, 0, 141, 2, 6, 20],
        names: Culture {
            weight: 0,
            given: &[
                "Alberto", "Alessandro", "Alessio", "Andrea", "Angelo", "Antonio", "Christian", "Claudio", "Cristian",
                "Daniele", "Dario", "Davide", "Diego", "Domenico", "Edoardo", "Emanuele", "Enrico", "Fabio", "Fabrizio",
                "Federico", "Filippo", "Francesco", "Gabriele", "Giacomo", "Gianluca", "Gianmarco", "Giorgio", "Giovanni",
                "Giulio", "Giuseppe", "Guido", "Ivan", "Jacopo", "Leonardo", "Lorenzo", "Luca", "Luigi", "Manuel", "Marco",
                "Mario", "Matteo", "Mattia", "Michele", "Mirko", "Nicola", "Nicolo", "Paolo", "Pasquale", "Pietro",
                "Raffaele", "Riccardo", "Roberto", "Rocco", "Salvatore", "Samuele", "Sebastiano", "Simone", "Stefano",
                "Tommaso", "Umberto", "Valerio", "Vincenzo", "Vittorio",
            ],
            family: &[
                "Amato", "Barbieri", "Barone", "Basile", "Battaglia", "Bellini", "Benedetti", "Bernardi", "Bianchi",
                "Bianco", "Bruno", "Caputo", "Carbone", "Caruso", "Cattaneo", "Cirillo", "Colombo", "Conte", "Conti",
                "Coppola", "Costa", "Costantini", "D'Agostino", "D'Amico", "D'Angelo", "De Angelis", "De Luca", "De Rosa",
                "De Santis", "Esposito", "Fabbri", "Farina", "Ferrara", "Ferrari", "Ferraro", "Ferretti", "Ferri", "Fiore",
                "Fontana", "Galli", "Gallo", "Gatti", "Gentile", "Giordano", "Giuliani", "Grassi", "Grasso", "Greco",
                "Guerra", "Guidi", "Leone", "Lombardi", "Lombardo", "Longo", "Mancini", "Marchetti", "Mariani", "Marini",
                "Marino", "Martinelli", "Martini", "Martino", "Mazza", "Messina", "Milani", "Montanari", "Monti", "Morelli",
                "Moretti", "Negri", "Neri", "Orlando", "Pagano", "Palmieri", "Palumbo", "Parisi", "Pellegrino", "Pepe",
                "Piras", "Ricci", "Rinaldi", "Riva", "Rizzi", "Rizzo", "Romano", "Rossetti", "Rossi", "Ruggiero", "Russo",
                "Sala", "Sanna", "Santoro", "Sartori", "Serra", "Silvestri", "Sorrentino", "Testa", "Valentini", "Villa",
                "Vitale",
            ],
        },
    },
];

/// Well-known footballers these pools would otherwise name.
pub(super) const BLOCKED: &[&str] = &[
    "Andrea Conti", "Antonio Conte", "Antonio Sanabria", "Arda Guler", "Arda Turan", "Burak Yilmaz", "Christian Guenter",
    "Christian Vidal", "Daniele De Rossi", "David Lopez", "Diego Lopez", "Emre Can", "Eric Garcia", "Fabian Ruiz",
    "Federico Bernardeschi", "Fernando Hierro", "Fernando Torres", "Francesco Totti", "Gabriel Paulista", "Hector Moreno",
    "Ivan Alonso", "Jonas Hofmann", "Jordi Alba", "Jose Maria Gimenez", "Juan Roman Riquelme", "Julian Brandt",
    "Kaan Ayhan", "Kerem Demirbay", "Lars Bender", "Lorenzo Pellegrini", "Lucas Hernandez", "Lucas Vazquez", "Luis Suarez",
    "Marc Bartra", "Marco Reus", "Mario Gomez", "Mario Hermoso", "Max Kruse", "Miguel Gutierrez", "Mikel Merino",
    "Nacho Fernandez", "Nico Schlotterbeck", "Nicolo Zaniolo", "Niklas Suele", "Oscar Mingueza", "Pablo Sarabia",
    "Paolo Rossi", "Philipp Lahm", "Pol Lirola", "Raul Garcia", "Raul Jimenez", "Roberto Mancini", "Sebastian Rudy",
    "Sergi Roberto", "Sergio Ramos", "Sergio Rico", "Stefan Ortega", "Theo Hernandez", "Thomas Lemar", "Timo Werner",
    "Tolga Cigerci", "Umut Bulut", "Victor Ruiz", "Yusuf Yazici", "Cenk Tosun", "Nicolas Fuellkrug", "Marcel Schmelzer",
    "Andre Schuerrle", "Aaron Martin", "Ivan Sanchez", "Diego Conde", "Marcos Alonso", "Julian Weigl",
];
