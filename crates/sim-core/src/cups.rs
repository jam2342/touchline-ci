//! The domestic cups as data (M8, `planning/m8-cups-plan.md`): one table of rounds a
//! country, read by `world/cups.rs`. The rules and their sources are in
//! `planning/rules/cups.md`. The FA Cup is older and keeps its own code (`world/cup.rs`).
//!
//! A tie's id is worked out from its place: `FIRST + 200 × round + 2 × tie + leg` within
//! its season's block, the same in the opening season and later.

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Weekday};

use crate::{EventId, calendar, v2::Level, world::SEASON_EVENT_SPACING};

/// The rule's model.
pub const MODEL: u8 = 1;
/// The local ids the cups take in every season's block, and those of one round.
pub(crate) const FIRST: u64 = 80_000;
pub(crate) const IDS: u64 = 2_000;
const ROUND: u64 = 200;
/// The season careers open in, whose dates and first draws are the real ones.
pub(crate) const OPENING: i32 = 2026;

/// Where a cup tie sits: its round, its number there and its leg (0 the first or only).
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Place {
    pub round: u8,
    pub tie: u8,
    pub leg: u8,
}

impl Place {
    pub fn id(self, block: u64) -> EventId {
        EventId(block + FIRST + ROUND * u64::from(self.round) + 2 * u64::from(self.tie) + u64::from(self.leg))
    }

    /// The place of a fixture id, if it is a tie of one of these cups.
    pub fn of(id: EventId) -> Option<Self> {
        let k = (id.0 % SEASON_EVENT_SPACING).checked_sub(FIRST).filter(|&k| k < IDS)?;
        Some(Self { round: (k / ROUND) as u8, tie: (k % ROUND / 2) as u8, leg: (k % 2) as u8 })
    }
}

/// Which clubs come in at a round. A division's clubs are in the order of last season's
/// final tables, best first: clubs that came down, then those that stayed, then those that
/// came up. Second teams are never in a cup, and the pool counts as the division below the
/// last.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Take {
    /// Those places of a division.
    Places(u8, &'static [std::ops::Range<usize>]),
    /// Every club of this division and those under it.
    From(u8),
    /// As many clubs drawn from this division and those under it, among those not already
    /// in, as bring the round to this many.
    Fill(u8, usize),
    /// The best placed of this division, then of those under it, among those not already
    /// in, until the round holds this many: a second team above them leaves a place free.
    Next(u8, usize),
    /// Spain's Supercopa clubs: the champion, the runner-up and the cup's finalists.
    Supercopa,
    /// The top division without them.
    NotSupercopa,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Pairing {
    /// One pot. Clubs that go through without a tie are the last balls left in it.
    Open,
    /// The better half against the other.
    Halves,
    /// Clubs of the third division and below against the rest, then what is left over
    /// among itself (the DFB-Pokal's second round).
    Amateurs,
    /// The highest division against the lowest, and so inwards.
    Extremes,
    /// The numbered places k from `.0` to `.1`, each against 2 × `.1` + 1 − k. The winner
    /// takes the lower number.
    Bracket(u8, u8),
}

/// Who is at home (in the first leg, where there are two).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Home {
    /// The first ball drawn.
    First,
    /// A club so many divisions below the other or more; otherwise the first ball.
    Lower(u8),
    /// The lesser half's club (`Pairing::Halves`).
    LowerHalf,
    /// A club of the third division or below against one from above; otherwise the first.
    Amateur,
    /// The lower number of a bracket, in the second leg where there are two.
    Number,
}

/// When a round is drawn.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Drawn {
    /// As the season turns on 1 July.
    Turn,
    /// On the first day with matches from this one on.
    From(u32, u32),
    /// As soon as the round before is settled.
    Settled,
}

/// A date in the season that starts in a year.
#[derive(Clone, Copy, Debug)]
pub(crate) enum When {
    /// The first such weekday from this day of the season on.
    From(u32, u32, Weekday),
    /// So many days from the leagues' opening Saturday.
    Opening(i64),
    /// So many days from the last Sunday of the leagues' season.
    Close(i64),
    /// So many days from the start of an international break.
    Break(usize, i64),
    /// So many days from an FA Cup weekend's Saturday.
    FaCup(usize, i64),
}

impl When {
    pub fn date(self, year: i32) -> NaiveDate {
        let template = calendar::template(year);
        match self {
            Self::From(month, day, weekday) => {
                let from = NaiveDate::from_ymd_opt(year + i32::from(month < 7), month, day).expect("a date");
                let ahead = (7 + weekday.num_days_from_monday() - from.weekday().num_days_from_monday()) % 7;
                from + Duration::days(i64::from(ahead))
            }
            Self::Opening(days) => template.opening + Duration::days(days),
            Self::Close(days) => template.final_day + Duration::days(days),
            Self::Break(k, days) => template.windows[k].0 + Duration::days(days),
            Self::FaCup(k, days) => template.cup_rounds[k] + Duration::days(days),
        }
    }
}

/// A leg's dates: 2026/27's real one and the rule for later seasons. A round that takes
/// several days counts from its first.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Leg {
    pub opening: (i32, u32, u32),
    pub when: When,
}

impl Leg {
    pub fn date(&self, year: i32) -> NaiveDate {
        let (y, m, d) = self.opening;
        if year == OPENING { NaiveDate::from_ymd_opt(y, m, d).expect("a date") } else { self.when.date(year) }
    }
}

/// How a tie's gate is shared once the staging is paid, in hundredths.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Gate {
    /// The host keeps it.
    Host,
    /// The visitor's part and the organiser's.
    Shared { visitor: u8, organiser: u8 },
    /// The winner's part of it, wherever it is played (Turkey). The rest is the loser's.
    Winner(u8),
    /// Neutral ground: the organiser keeps it.
    None,
}

/// What a club is paid for a round, in pence: for playing in it, and for winning or losing
/// its tie.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Prize {
    pub part: i128,
    pub won: i128,
    pub lost: i128,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Round {
    /// The tie's name wherever a fixture is shown, and the round's own.
    pub title: &'static str,
    pub name: &'static str,
    pub enter: &'static [Take],
    /// The clubs left in the cup after it, before the next round's come in.
    pub left: usize,
    pub pairing: Pairing,
    pub home: Home,
    pub drawn: Drawn,
    /// One leg or two.
    pub legs: &'static [Leg],
    /// Its kick-offs as days from the leg's date and London time, in turn over the ties.
    pub slots: &'static [(i64, u32, u32)],
    pub level: Level,
    pub neutral: bool,
    pub gate: Gate,
    pub prize: Prize,
}

/// Where a red card's ban is served.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Reds {
    AnyMatch,
    SameCompetition,
}

/// How the country's cups count cards (rules/cups.md).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cards {
    /// Cautions in the cup that bring a one-match ban; `None` where league and cup share
    /// one count.
    pub cautions: Option<u8>,
    /// The cup's last round before the count starts again.
    pub wiped_after: u8,
    pub reds: Reds,
}

/// The state of the 2026/27 cup when careers open on 9 September 2026, from the real
/// draws. Clubs are ids; one the world does not have is made up from its pool.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Opening {
    /// The first round with ties to play.
    pub round: u8,
    /// Its real ties: the tie's number, the home and the away club, and when it is played
    /// if that is known.
    pub ties: &'static [(u8, u64, u64, Option<(u32, u32, u32, u32)>)],
    /// The clubs through to the round after already, with their number in a bracket.
    pub through: &'static [(u8, u64)],
    /// The clubs that come in at each round, where the real list is used in place of last
    /// season's tables.
    pub enter: &'static [(u8, &'static [u64])],
    /// Clubs in the order of last season's real tables, where a draw needs it.
    pub order: &'static [u64],
}

#[derive(Debug)]
pub(crate) struct Cup {
    /// Its name on the command line, and in full.
    pub key: &'static str,
    pub name: &'static str,
    pub rounds: &'static [Round],
    /// The holder comes first in the order of the top division, if he plays there.
    pub holder_first: bool,
    /// The clubs in Europe are placed ahead of the rest of the top division and so come in
    /// later (England, Turkey). Without the Europe rule last season's best stand for them.
    pub europe_first: bool,
    pub cards: Cards,
    /// The part of a usual home league match's gate that is really the cup's, by division,
    /// in thousandths: the packs' matchday income is the published total for every
    /// competition. *Fitted* to what the cup brings (`diag_cup_money`).
    pub in_pack: [u8; 3],
    pub opening: Opening,
}

impl Cup {
    /// The round a tie is in.
    pub fn round(&self, place: Place) -> Option<&'static Round> {
        self.rounds.get(usize::from(place.round))
    }

    pub fn last(&self) -> u8 {
        self.rounds.len() as u8 - 1
    }

    /// The first round that clubs of a division come in at.
    fn enters(&self, tier: u8) -> usize {
        self.rounds.iter().position(|round| round.enter.iter().any(|take| match take {
            Take::Places(t, _) => *t == tier,
            Take::From(t) | Take::Fill(t, _) | Take::Next(t, _) => *t <= tier,
            Take::Supercopa | Take::NotSupercopa => tier == 1,
        })).unwrap_or(self.rounds.len())
    }

    /// The first days of the rounds a division's clubs are in: its league keeps off those
    /// weekends and midweeks. A final is between two clubs, whose own matches move.
    pub fn days(&self, year: i32, tier: u8) -> Vec<NaiveDate> {
        self.rounds[self.enters(tier)..].iter().filter(|round| !round.neutral)
            .flat_map(|round| round.legs)
            .map(|leg| leg.date(year))
            .collect()
    }
}

/// Pence for whole pounds, and for whole euros at the packs' fixed rate (0.86).
const fn pounds(n: i128) -> i128 {
    n * 100
}
const fn euros(n: i128) -> i128 {
    n * 86
}

const fn part(part: i128) -> Prize {
    Prize { part, won: 0, lost: 0 }
}
const fn won(won: i128) -> Prize {
    Prize { part: 0, won, lost: 0 }
}

const EVENINGS: &[(i64, u32, u32)] = &[(0, 19, 45), (1, 19, 45), (1, 20, 0), (0, 20, 0)];
/// Early and late kick-offs on two evenings, and on three.
const TWO_EVENINGS: &[(i64, u32, u32)] = &[(0, 17, 0), (0, 19, 45), (1, 17, 0), (1, 19, 45)];
const THREE_EVENINGS: &[(i64, u32, u32)] =
    &[(0, 17, 0), (1, 17, 0), (2, 17, 0), (0, 19, 30), (1, 19, 30), (2, 19, 30)];
const WEEKEND: &[(i64, u32, u32)] = &[(0, 14, 30), (1, 14, 30), (0, 17, 0), (1, 17, 0), (0, 19, 45), (1, 19, 45), (-1, 19, 45)];
const WEMBLEY: &[(i64, u32, u32)] = &[(0, 16, 30)];

const fn leg(opening: (i32, u32, u32), when: When) -> Leg {
    Leg { opening, when }
}
const fn tuesday(month: u32, day: u32) -> When {
    When::From(month, day, Weekday::Tue)
}
const fn saturday(month: u32, day: u32) -> When {
    When::From(month, day, Weekday::Sat)
}

/// A round with the usual answers, for the tables below to change.
const PLAIN: Round = Round {
    title: "", name: "", enter: &[], left: 0, pairing: Pairing::Open, home: Home::First, drawn: Drawn::Settled,
    legs: &[], slots: EVENINGS, level: Level::ExtraTime, neutral: false, gate: Gate::Host, prize: part(0),
};

const ENGLISH: Round = Round {
    level: Level::Penalties, gate: Gate::Shared { visitor: 45, organiser: 10 }, ..PLAIN
};

/// Prizes for winning a tie are 2025/26's.
const EFL_CUP: Cup = Cup {
    key: "efl-cup",
    name: "EFL Cup",
    rounds: &[
        Round { title: "EFL Cup round 1", name: "Round one", enter: &[Take::From(2)], left: 36, drawn: Drawn::Turn,
            legs: &[leg((2026, 8, 7), tuesday(8, 4))], prize: won(pounds(5_000)), ..ENGLISH },
        Round { title: "EFL Cup round 2", name: "Round two", enter: &[Take::Places(1, &[8..20])], left: 24,
            legs: &[leg((2026, 8, 25), tuesday(8, 22))], prize: won(pounds(7_000)), ..ENGLISH },
        Round { title: "EFL Cup round 3", name: "Round three", enter: &[Take::Places(1, &[0..8])], left: 16,
            legs: &[leg((2026, 9, 15), When::Break(0, -6))], prize: won(pounds(10_000)), ..ENGLISH },
        Round { title: "EFL Cup round 4", name: "Round four", left: 8,
            legs: &[leg((2026, 10, 27), tuesday(10, 24))], prize: won(pounds(15_000)), ..ENGLISH },
        Round { title: "EFL Cup quarter-final", name: "Quarter-finals", left: 4,
            legs: &[leg((2026, 12, 15), tuesday(12, 13))], prize: won(pounds(25_000)), ..ENGLISH },
        Round { title: "EFL Cup semi-final", name: "Semi-finals", left: 2, level: Level::ExtraTime,
            legs: &[leg((2027, 1, 12), When::FaCup(0, 3)), leg((2027, 2, 2), When::FaCup(1, -11))],
            prize: Prize { part: 0, won: pounds(25_000), lost: pounds(25_000) }, ..ENGLISH },
        Round { title: "EFL Cup final", name: "Final", left: 1, level: Level::ExtraTime, neutral: true, gate: Gate::None,
            legs: &[leg((2027, 3, 21), When::Break(2, -1))], slots: WEMBLEY,
            prize: Prize { part: 0, won: pounds(100_000), lost: pounds(50_000) }, ..ENGLISH },
    ],
    holder_first: false,
    europe_first: true,
    cards: Cards { cautions: Some(2), wiped_after: 4, reds: Reds::AnyMatch },
    in_pack: [64, 54, 60],
    opening: Opening {
        round: 2,
        ties: &[
            (0, 106, 113, Some((9, 9, 20, 0))),    // Chelsea v Leeds
            (1, 112, 102, Some((9, 15, 19, 45))),  // Ipswich v Arsenal
            (2, 114, 120, Some((9, 15, 20, 0))),   // Liverpool v Tottenham
            (3, 819, 104, Some((9, 15, 19, 45))),  // Reading v Brentford
            (4, 722, 110, Some((9, 15, 19, 45))),  // West Ham v Fulham
            (5, 107, 103, Some((9, 16, 19, 45))),  // Coventry v Aston Villa
            (6, 109, 723, Some((9, 16, 19, 45))),  // Everton v Wolves
            (7, FLEETWOOD, 716, Some((9, 16, 19, 45))), // Fleetwood v Sheffield United
            (8, 116, 105, Some((9, 16, 20, 0))),   // Manchester United v Brighton
            (9, 115, 712, Some((9, 17, 19, 45))),  // Manchester City v Norwich
            (10, 817, 802, None),                  // Peterborough v Barnsley
        ],
        // Bournemouth, Crystal Palace, Bradford, Sunderland and Newcastle won on 8 September.
        through: &[(0, 101), (0, 108), (0, 804), (0, 119), (0, 117)],
        enter: &[],
        order: &[],
    },
};
/// Fleetwood Town, who are only in a world that has League Two (`league::ENGLAND_THREE`).
pub(crate) const FLEETWOOD: u64 = 910;

const GERMAN: Round = Round { gate: Gate::Shared { visitor: 45, organiser: 10 }, slots: TWO_EVENINGS, ..PLAIN };

const DFB_POKAL: Cup = Cup {
    key: "dfb-pokal",
    name: "DFB-Pokal",
    rounds: &[
        Round { title: "DFB-Pokal round 1", name: "Round one", left: 32, drawn: Drawn::Turn,
            enter: &[Take::Places(1, &[0..18]), Take::Places(2, &[0..18]), Take::Places(3, &[0..4]), Take::Fill(3, 64)],
            pairing: Pairing::Halves, home: Home::LowerHalf,
            legs: &[leg((2026, 8, 22), When::Opening(-7))], slots: WEEKEND, prize: part(euros(228_189)), ..GERMAN },
        Round { title: "DFB-Pokal round 2", name: "Round two", left: 16, pairing: Pairing::Amateurs, home: Home::Amateur,
            legs: &[leg((2026, 10, 27), tuesday(10, 24))], prize: part(euros(456_377)), ..GERMAN },
        Round { title: "DFB-Pokal last 16", name: "Last 16", left: 8, home: Home::Amateur,
            legs: &[leg((2026, 12, 1), tuesday(11, 27))], prize: part(euros(912_755)), ..GERMAN },
        // Real quarter-finals spread over two midweeks; these are in the first.
        Round { title: "DFB-Pokal quarter-final", name: "Quarter-finals", left: 4, home: Home::Amateur,
            legs: &[leg((2027, 2, 2), tuesday(1, 28))], prize: part(euros(1_825_509)), ..GERMAN },
        Round { title: "DFB-Pokal semi-final", name: "Semi-finals", left: 2,
            legs: &[leg((2027, 4, 20), tuesday(4, 15))], slots: EVENINGS, prize: part(euros(3_651_019)), ..GERMAN },
        Round { title: "DFB-Pokal final", name: "Final", left: 1, neutral: true, gate: Gate::None,
            legs: &[leg((2027, 5, 29), When::Close(6))], slots: &[(0, 19, 0)],
            prize: Prize { part: 0, won: euros(6_040_000), lost: euros(4_020_000) }, ..GERMAN },
    ],
    holder_first: false,
    europe_first: false,
    cards: Cards { cautions: Some(5), wiped_after: 3, reds: Reds::SameCompetition },
    in_pack: [52, 42, 44],
    opening: Opening {
        round: 1,
        // The draw of 5 September.
        ties: &[
            (0, 4216, 403, None), (1, 4312, 408, None), (2, 4310, 412, None), (3, 411, 407, None),
            (4, 401, 402, None), (5, 406, 4213, None), (6, 415, 4214, None), (7, 405, 416, None),
            (8, 413, 4218, None), (9, 4206, 410, None), (10, 414, 418, None), (11, 4412, 4211, None),
            (12, 4212, 417, None), (13, 4210, 4202, None), (14, 404, 4204, None), (15, 409, 4203, None),
        ],
        through: &[],
        enter: &[],
        order: &[],
    },
};

const FRENCH: Round = Round {
    level: Level::Penalties, home: Home::Lower(2), gate: Gate::Shared { visitor: 50, organiser: 0 }, ..PLAIN
};

const COUPE_DE_FRANCE: Cup = Cup {
    key: "coupe-de-france",
    name: "Coupe de France",
    rounds: &[
        // The clubs through to the last 64 without a tie beat clubs that are not here.
        // Drawn in mid-November in life; here before the break, which has no day to draw on.
        Round { title: "Coupe de France round 8", name: "Round eight", enter: &[Take::From(2)], left: 46,
            drawn: Drawn::From(11, 1), legs: &[leg((2026, 11, 28), saturday(11, 25))], slots: WEEKEND,
            prize: part(euros(15_000)), ..FRENCH },
        Round { title: "Coupe de France last 64", name: "Last 64", enter: &[Take::Places(1, &[0..18])], left: 32,
            legs: &[leg((2026, 12, 19), saturday(12, 16))], slots: WEEKEND, prize: part(euros(30_000)), ..FRENCH },
        Round { title: "Coupe de France last 32", name: "Last 32", left: 16,
            legs: &[leg((2027, 1, 9), saturday(1, 6))], slots: WEEKEND, prize: part(euros(50_000)), ..FRENCH },
        Round { title: "Coupe de France last 16", name: "Last 16", left: 8,
            legs: &[leg((2027, 2, 2), tuesday(1, 28))], slots: &[(1, 19, 45), (1, 17, 30), (0, 19, 45), (0, 17, 30)],
            prize: part(euros(70_000)), ..FRENCH },
        Round { title: "Coupe de France quarter-final", name: "Quarter-finals", left: 4,
            legs: &[leg((2027, 3, 2), tuesday(2, 25))], prize: part(euros(135_000)), ..FRENCH },
        Round { title: "Coupe de France semi-final", name: "Semi-finals", left: 2,
            legs: &[leg((2027, 4, 20), tuesday(4, 15))], prize: part(euros(280_000)), ..FRENCH },
        Round { title: "Coupe de France final", name: "Final", left: 1, neutral: true, gate: Gate::None, level: Level::ExtraTime,
            legs: &[leg((2027, 5, 15), When::Close(-15))], slots: &[(0, 20, 0)],
            prize: Prize { part: 0, won: euros(1_500_000), lost: euros(950_000) }, ..FRENCH },
    ],
    holder_first: false,
    europe_first: false,
    cards: Cards { cautions: None, wiped_after: 0, reds: Reds::AnyMatch },
    in_pack: [49, 92, 58],
    opening: Opening { round: 0, ties: &[], through: &[], enter: &[], order: &[] },
};

const SPANISH: Round = Round { pairing: Pairing::Extremes, home: Home::Lower(1), slots: THREE_EVENINGS, ..PLAIN };

const COPA_DEL_REY: Cup = Cup {
    key: "copa-del-rey",
    name: "Copa del Rey",
    rounds: &[
        // Of the real field 21 clubs play in the third division now and 17 in the fourth.
        Round { title: "Copa del Rey round 1", name: "Round one", left: 56, drawn: Drawn::From(10, 5),
            enter: &[Take::NotSupercopa, Take::Places(2, &[0..22]), Take::Places(3, &[0..21]), Take::Fill(4, 74)],
            legs: &[leg((2026, 10, 27), tuesday(10, 24))], ..SPANISH },
        Round { title: "Copa del Rey round 2", name: "Round two", left: 28,
            legs: &[leg((2026, 12, 1), tuesday(11, 27))], ..SPANISH },
        Round { title: "Copa del Rey last 32", name: "Last 32", enter: &[Take::Supercopa], left: 16,
            legs: &[leg((2026, 12, 15), tuesday(12, 12))], ..SPANISH },
        Round { title: "Copa del Rey last 16", name: "Last 16", left: 8,
            legs: &[leg((2027, 1, 5), tuesday(1, 3))], ..SPANISH },
        Round { title: "Copa del Rey quarter-final", name: "Quarter-finals", left: 4,
            legs: &[leg((2027, 1, 12), tuesday(1, 10))], ..SPANISH },
        Round { title: "Copa del Rey semi-final", name: "Semi-finals", left: 2, pairing: Pairing::Open, home: Home::First,
            legs: &[leg((2027, 2, 9), tuesday(2, 5)), leg((2027, 3, 2), tuesday(2, 26))], slots: EVENINGS, ..SPANISH },
        Round { title: "Copa del Rey final", name: "Final", left: 1, pairing: Pairing::Open, home: Home::First, neutral: true,
            gate: Gate::None, legs: &[leg((2027, 4, 24), saturday(4, 20))], slots: &[(0, 20, 0)],
            prize: Prize { part: 0, won: euros(1_200_000), lost: euros(1_000_000) }, ..SPANISH },
    ],
    holder_first: false,
    europe_first: false,
    cards: Cards { cautions: Some(3), wiped_after: 4, reds: Reds::SameCompetition },
    in_pack: [40, 36, 43],
    opening: Opening {
        round: 0,
        ties: &[],
        through: &[],
        // The real field, for the clubs of it that are here.
        enter: &[
            (0, &[
                201, 202, 204, 205, 207, 208, 209, 210, 211, 212, 213, 214, 216, 218, 219, 220,
                2201, 2202, 2203, 2204, 2205, 2206, 2208, 2209, 2210, 2211, 2212, 2213, 2214, 2215, 2216, 2217, 2218,
                2220, 2221, 2222,
                2302, 2305, 2306, 2308, 2309, 2312, 2313, 2314, 2315, 2318, 2319, 2320, 2321, 2324, 2326, 2327, 2330,
                2332, 2335, 2337, 2340,
                2404, 2405, 2406, 2410, 2411, 2412, 2417, 2418, 2419, 2420, 2429, 2430, 2435, 2436, 2437, 2439, 2440,
            ]),
            // Atlético, Barcelona, Real Madrid and Real Sociedad.
            (2, &[203, 206, 215, 217]),
        ],
        order: &[],
    },
};

const ITALIAN: Round = Round {
    level: Level::Penalties, home: Home::Number, gate: Gate::Shared { visitor: 45, organiser: 10 }, ..PLAIN
};

const COPPA_ITALIA: Cup = Cup {
    key: "coppa-italia",
    name: "Coppa Italia",
    rounds: &[
        // Every number is given out before the first round.
        Round { title: "Coppa Italia preliminary round", name: "Preliminary round", left: 40, drawn: Drawn::Turn,
            enter: &[Take::Places(1, &[0..20]), Take::Places(2, &[0..20]), Take::Next(3, 44)],
            pairing: Pairing::Bracket(37, 40), legs: &[leg((2026, 8, 8), When::Opening(-14))], slots: WEEKEND, ..ITALIAN },
        Round { title: "Coppa Italia last 64", name: "Last 64", left: 24, pairing: Pairing::Bracket(9, 24),
            legs: &[leg((2026, 8, 15), When::Opening(-7))], slots: WEEKEND, ..ITALIAN },
        Round { title: "Coppa Italia last 32", name: "Last 32", left: 16, pairing: Pairing::Bracket(9, 16),
            legs: &[leg((2026, 9, 1), tuesday(8, 29))], slots: THREE_EVENINGS, ..ITALIAN },
        // The rest are spread over three midweeks in life; these are in the first.
        Round { title: "Coppa Italia last 16", name: "Last 16", left: 8, pairing: Pairing::Bracket(1, 8),
            legs: &[leg((2026, 12, 1), tuesday(11, 28))], slots: THREE_EVENINGS, prize: part(euros(400_000)), ..ITALIAN },
        Round { title: "Coppa Italia quarter-final", name: "Quarter-finals", left: 4, pairing: Pairing::Bracket(1, 4),
            legs: &[leg((2027, 2, 2), tuesday(1, 28))], slots: THREE_EVENINGS, prize: part(euros(800_000)), ..ITALIAN },
        Round { title: "Coppa Italia semi-final", name: "Semi-finals", left: 2, pairing: Pairing::Bracket(1, 2),
            level: Level::ExtraTime, gate: Gate::Host, prize: part(euros(1_600_000)),
            legs: &[leg((2027, 3, 2), tuesday(2, 26)), leg((2027, 4, 20), tuesday(4, 15))], ..ITALIAN },
        Round { title: "Coppa Italia final", name: "Final", left: 1, pairing: Pairing::Bracket(1, 1), neutral: true,
            level: Level::ExtraTime, gate: Gate::None, legs: &[leg((2027, 5, 19), When::Close(-11))], slots: &[(0, 20, 0)],
            prize: Prize { part: 0, won: euros(4_500_000), lost: euros(2_000_000) }, ..ITALIAN },
    ],
    holder_first: true,
    europe_first: false,
    cards: Cards { cautions: Some(2), wiped_after: 2, reds: Reds::SameCompetition },
    in_pack: [89, 98, 16],
    opening: Opening {
        round: 2,
        // Genoa v Südtirol for Inter, Fiorentina v Pisa for Napoli.
        ties: &[(7, 311, 3218, Some((9, 15, 17, 0))), (6, 303, 3216, Some((9, 15, 20, 0)))],
        // Inter, Napoli, Roma, Como, Milan, Juventus, Atalanta and Bologna are seeded; Palermo,
        // Udinese, Sassuolo, Monza, Cremonese and Verona are through to them.
        through: &[
            (1, 309), (2, 315), (3, 304), (4, 308), (5, 301), (6, 312), (7, 305), (8, 306),
            (9, 3215), (10, 319), (11, 318), (12, 302), (13, 3208), (14, 3210),
        ],
        enter: &[],
        order: &[],
    },
};

const TURKISH: Round = Round { pairing: Pairing::Halves, slots: THREE_EVENINGS, gate: Gate::Winner(60), ..PLAIN };

const TURKIYE_KUPASI: Cup = Cup {
    key: "turkiye-kupasi",
    name: "Türkiye Kupası",
    rounds: &[
        Round { title: "Türkiye Kupası round 3", name: "Round three", left: 36, drawn: Drawn::From(10, 9),
            enter: &[Take::Places(1, &[9..15]), Take::Places(2, &[0..3, 10..16]), Take::Places(3, &[0..33]), Take::From(4)],
            legs: &[leg((2026, 10, 27), tuesday(10, 24))], ..TURKISH },
        Round { title: "Türkiye Kupası round 4", name: "Round four", left: 27,
            enter: &[Take::Places(1, &[5..9, 15..18]), Take::Places(2, &[3..10, 16..20])],
            legs: &[leg((2026, 12, 1), tuesday(11, 28))], ..TURKISH },
        Round { title: "Türkiye Kupası round 5", name: "Round five", left: 16, enter: &[Take::Places(1, &[0..5])],
            legs: &[leg((2026, 12, 22), tuesday(12, 16))], ..TURKISH },
        Round { title: "Türkiye Kupası last 16", name: "Last 16", left: 8,
            legs: &[leg((2027, 1, 12), tuesday(1, 9))], ..TURKISH },
        Round { title: "Türkiye Kupası quarter-final", name: "Quarter-finals", left: 4,
            legs: &[leg((2027, 2, 9), tuesday(2, 5))], ..TURKISH },
        Round { title: "Türkiye Kupası semi-final", name: "Semi-finals", left: 2, gate: Gate::Host,
            legs: &[leg((2027, 3, 2), tuesday(2, 26)), leg((2027, 4, 20), tuesday(4, 15))], ..TURKISH },
        Round { title: "Türkiye Kupası final", name: "Final", left: 1, neutral: true, gate: Gate::None,
            legs: &[leg((2027, 5, 29), When::Close(6))], slots: &[(0, 18, 45)], ..TURKISH },
    ],
    holder_first: true,
    europe_first: true,
    // The number of cautions was not found: three, as in Spain (*assumed*).
    cards: Cards { cautions: Some(3), wiped_after: 4, reds: Reds::SameCompetition },
    in_pack: [66, 73, 162],
    opening: Opening {
        round: 0,
        ties: &[],
        through: &[],
        enter: &[],
        // The TFF's own ranking. Hatayspor and Adana Demirspor were not in round three.
        order: &[
            618, 609, 608, 604, 603, 612, 617, 616, 615, 614, 601, 610, 613, 611, 607, 606, 602, 605,
            6201, 6211, 6210, 6207, 6204, 6216, 6212, 6202, 6213, 6218, 6209, 6217, 6208, 6220, 6205, 6219,
            6206, 6203, 6214, 6215,
            6335, 6334, 6315, 6307, 6303, 6322, 6330, 6316, 6312, 6324, 6309, 6328, 6329, 6314, 6325, 6323, 6304,
            6301, 6326, 6320, 6305, 6313, 6327, 6331, 6332, 6318, 6333, 6317, 6311, 6319, 6306, 6321, 6308,
            6310, 6302,
        ],
    },
};

/// The cup a country's world plays under the rule.
pub(crate) fn of(pack: &str) -> Option<&'static Cup> {
    Some(match pack {
        crate::league::ENGLAND => &EFL_CUP,
        crate::GERMANY => &DFB_POKAL,
        crate::FRANCE => &COUPE_DE_FRANCE,
        crate::SPAIN => &COPA_DEL_REY,
        crate::ITALY => &COPPA_ITALIA,
        crate::TURKEY => &TURKIYE_KUPASI,
        _ => return None,
    })
}

/// Every kick-off a leg may have, in the order tie `tie` takes them.
pub(crate) fn kick_offs(round: &Round, leg: usize, tie: usize, year: i32) -> Vec<NaiveDateTime> {
    let day = round.legs[leg].date(year);
    let n = round.slots.len();
    (0..n).map(|k| round.slots[(tie + k) % n])
        .map(|(days, hour, minute)| (day + Duration::days(days)).and_hms_opt(hour, minute, 0).expect("a time"))
        .collect()
}

#[cfg(test)]
mod tests;
