//! UEFA's squad lists (rules/uefa.md, "Squads", 31.04 to 31.13 and 32). List A has 25
//! places: 17 for anyone, and eight for men trained in the association, at least four of
//! those at the club itself. A club short of them has a shorter list. List B, the club's own
//! young men, has no end.
//!
//! The places are a matching (each man takes one that he may, each place takes one man), so
//! the men who can be listed together are a transversal matroid. That is why taking the best
//! man who still fits, one after another, gives the best list there is, and why each man
//! added in the winter costs one man at most.

/// Where a man was trained: three seasons or 36 months between 15 and 21.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Training {
    /// At the club.
    Club,
    /// At other clubs of its association.
    Country,
    Neither,
}

/// Months between 15 and 21 that make him trained (31.06, 31.07).
pub const TRAINED_MONTHS: f64 = 36.0;
/// List B's: at the club for two years since 15 (31.12), born no more than so many years
/// before the season's.
pub const YOUNG_MONTHS: f64 = 24.0;
pub const YOUNG: i32 = 21;
/// Newcomers in the winter (32).
pub const WINTER: usize = 3;
/// Goalkeepers a list must have.
const KEEPERS: usize = 2;

/// List A's places.
#[derive(Clone, Copy, Debug)]
pub struct Places {
    /// Open to anyone.
    pub anyone: usize,
    /// Kept for the locally trained, and the most of those that men of other clubs may take.
    pub local: usize,
    pub country: usize,
}

pub const LIST_A: Places = Places { anyone: 17, local: 8, country: 4 };

impl Places {
    /// Whether so many of each training fit together.
    fn hold(&self, [club, country, neither]: [usize; 3]) -> bool {
        club + country + neither <= self.most([club, country, usize::MAX / 2])
    }

    /// The most of so many of each who can be listed.
    pub fn most(&self, [club, country, neither]: [usize; 3]) -> usize {
        let local = (club + country.min(self.country)).min(self.local);
        local + (club + country + neither - local).min(self.anyone)
    }
}

/// A man who could be listed.
#[derive(Clone, Copy, Debug)]
pub struct Man<K> {
    pub key: K,
    pub training: Training,
    pub keeper: bool,
}

/// The list from `men`, the best first: his club's two best goalkeepers, then whoever still
/// fits, in order.
pub fn pick<K: Copy>(places: &Places, men: &[Man<K>]) -> Vec<Man<K>> {
    let mut keepers = 0;
    let (first, rest): (Vec<Man<K>>, Vec<Man<K>>) = men.iter().partition(|man| {
        let must = man.keeper && keepers < KEEPERS;
        keepers += usize::from(must);
        must
    });
    let mut counts = [0; 3];
    first.into_iter().chain(rest).filter(|man| {
        let mut with = counts;
        with[man.training as usize] += 1;
        let fits = places.hold(with);
        if fits {
            counts = with;
        }
        fits
    }).collect()
}

/// The list with up to three newcomers: `men` is everybody at the club now, the best first,
/// and `held` says who was on the list before. The best newcomers who get on come in, each
/// for the last man who no longer fits.
pub fn refresh<K: Copy + PartialEq>(places: &Places, men: &[Man<K>], held: impl Fn(K) -> bool) -> Vec<Man<K>> {
    let mut on: Vec<K> = men.iter().filter(|man| held(man.key)).map(|man| man.key).collect();
    let mut came = 0;
    for new in men.iter().filter(|man| !held(man.key)) {
        if came == WINTER {
            break;
        }
        let pool: Vec<Man<K>> = men.iter().filter(|man| on.contains(&man.key) || man.key == new.key).copied().collect();
        let list = pick(places, &pool);
        if list.iter().any(|man| man.key == new.key) {
            on = list.iter().map(|man| man.key).collect();
            came += 1;
        }
    }
    let pool: Vec<Man<K>> = men.iter().filter(|man| on.contains(&man.key)).copied().collect();
    pick(places, &pool)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Training::{Club, Country, Neither};

    fn squad(club: usize, country: usize, neither: usize) -> Vec<Man<usize>> {
        [(Neither, neither), (Country, country), (Club, club)].into_iter()
            .flat_map(|(training, n)| std::iter::repeat_n(training, n)).enumerate()
            .map(|(key, training)| Man { key, training, keeper: false }).collect()
    }

    /// By hand, from the articles: 25 with four of each kind of local men; a club that trained
    /// nobody itself has 21 places; one with nobody local has 17; one that trained eight needs
    /// no one else's; and local men past their own places take anyone's.
    #[test]
    fn a_list_is_as_long_as_the_club_trains() {
        for (club, country, neither, long) in [
            (4, 4, 20, 25), (0, 9, 20, 21), (0, 0, 30, 17), (8, 0, 20, 25), (1, 6, 20, 22), (10, 10, 0, 20), (15, 15, 0, 25), (0, 30, 0, 21),
            (2, 3, 17, 22), (3, 1, 10, 14),
        ] {
            assert_eq!(pick(&LIST_A, &squad(club, country, neither)).len(), long, "{club} {country} {neither}");
            assert_eq!(LIST_A.most([club, country, neither]), long);
        }
    }

    /// Against every list there is: for each squad of seven by training, and small places so
    /// that they bind, taking the best who fits gives the longest list and the greatest sum of
    /// any weights that fall down the order. Each man added takes the place of one at most.
    #[test]
    fn the_best_first_is_the_best_list() {
        const N: usize = 7;
        let places = [Places { anyone: 2, local: 2, country: 1 }, Places { anyone: 1, local: 3, country: 2 }, Places { anyone: 3, local: 1, country: 1 }];
        let weights: [[u32; N]; 3] = [[7, 6, 5, 4, 3, 2, 1], [64, 32, 16, 8, 4, 2, 1], [9, 9, 9, 8, 1, 1, 1]];
        for squad in 0..3_usize.pow(N as u32) {
            let men: Vec<Man<usize>> = (0..N).map(|key| Man {
                key, training: [Club, Country, Neither][squad / 3_usize.pow(key as u32) % 3], keeper: false,
            }).collect();
            for places in &places {
                let list = pick(places, &men);
                let sum = |on: &dyn Fn(usize) -> bool, w: &[u32; N]| (0..N).filter(|&k| on(k)).map(|k| w[k]).sum::<u32>();
                let mut best = [0; 3];
                let mut longest = 0;
                for set in 0..1_u32 << N {
                    let mut counts = [0; 3];
                    men.iter().filter(|m| set >> m.key & 1 == 1).for_each(|m| counts[m.training as usize] += 1);
                    if places.hold(counts) {
                        longest = longest.max(set.count_ones() as usize);
                        for (best, w) in best.iter_mut().zip(&weights) {
                            *best = (*best).max(sum(&|k| set >> k & 1 == 1, w));
                        }
                    }
                }
                assert_eq!(list.len(), longest);
                for (best, w) in best.iter().zip(&weights) {
                    assert_eq!(sum(&|k| list.iter().any(|m| m.key == k), w), *best);
                }
                let without: Vec<usize> = pick(places, &men[1..]).iter().map(|m| m.key).collect();
                assert!(without.iter().filter(|k| !list.iter().any(|m| m.key == **k)).count() <= 1);
            }
        }
    }

    /// Two goalkeepers are on it before the best of the rest, and no third is owed a place.
    #[test]
    fn two_goalkeepers_come_first() {
        let mut men = squad(0, 0, 25);
        for k in [18, 21, 24] {
            men[k].keeper = true;
        }
        let list: Vec<usize> = pick(&LIST_A, &men).iter().map(|m| m.key).collect();
        assert_eq!(list, [[18, 21].as_slice(), &(0..15).collect::<Vec<_>>()].concat());
    }

    /// February: of five new men three come in, the best of them, each for the last of the
    /// old; nobody left out in the autumn counts as an old one; a list with room loses nobody.
    #[test]
    fn three_men_come_in_the_winter() {
        // Best first: five new ones at 0, 2, 4, 6 and 8 among twenty others.
        let men = squad(0, 0, 22);
        let new = [0, 2, 4, 6, 8];
        let list: Vec<usize> = refresh(&LIST_A, &men, |k| !new.contains(&k)).iter().map(|m| m.key).collect();
        assert_eq!(list, [0, 1, 2, 3, 4, 5, 7, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18]);
        let few = squad(0, 0, 10);
        assert_eq!(refresh(&LIST_A, &few, |k| k > 1).len(), 10);
        assert_eq!(refresh(&LIST_A, &few, |k| k > 4).len(), 8);
        // One worse than all who are on it does not get on a full list.
        assert_eq!(refresh(&LIST_A, &men, |k| k < 17).iter().map(|m| m.key).max(), Some(16));
    }
}
