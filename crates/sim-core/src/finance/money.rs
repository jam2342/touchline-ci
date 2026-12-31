//! Checked money in constant 2026 pounds, held as signed pence (finance plan, "Invariants").

use std::fmt;

use serde::{Deserialize, Serialize};

use super::FinanceError;

/// A signed amount of constant 2026 pence. Every operation is checked: an overflow is an
/// error, never a wrapped or saturated value.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Pence(i64);

impl Pence {
    pub const ZERO: Pence = Pence(0);

    pub const fn new(pence: i64) -> Self {
        Self(pence)
    }

    pub const fn pence(self) -> i64 {
        self.0
    }

    /// Whole pounds, checked.
    pub fn pounds(pounds: i64) -> Result<Self, FinanceError> {
        pounds.checked_mul(100).map(Self).ok_or(FinanceError::Overflow)
    }

    /// A legacy weekly wage in whole pounds (`Contract::weekly`), converted once at the
    /// boundary.
    pub fn from_weekly_pounds(weekly: u32) -> Self {
        Self(i64::from(weekly) * 100)
    }

    pub fn checked_add(self, other: Self) -> Result<Self, FinanceError> {
        self.0.checked_add(other.0).map(Self).ok_or(FinanceError::Overflow)
    }

    pub fn checked_sub(self, other: Self) -> Result<Self, FinanceError> {
        self.0.checked_sub(other.0).map(Self).ok_or(FinanceError::Overflow)
    }

    pub fn checked_neg(self) -> Result<Self, FinanceError> {
        self.0.checked_neg().map(Self).ok_or(FinanceError::Overflow)
    }

    pub const fn is_zero(self) -> bool {
        self.0 == 0
    }

    pub const fn is_positive(self) -> bool {
        self.0 > 0
    }

    pub const fn is_negative(self) -> bool {
        self.0 < 0
    }

    /// Sums amounts in a wider integer and fails only if the total itself overflows.
    pub fn sum<I: IntoIterator<Item = Pence>>(amounts: I) -> Result<Self, FinanceError> {
        let total: i128 = amounts.into_iter().map(|p| i128::from(p.0)).sum();
        i64::try_from(total).map(Self).map_err(|_| FinanceError::Overflow)
    }
}

impl fmt::Display for Pence {
    /// `£1,015,000.00`, or `-£85,000.00`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let negative = self.0 < 0;
        let magnitude = self.0.unsigned_abs();
        let pounds = (magnitude / 100).to_string();
        let mut grouped = String::with_capacity(pounds.len() + pounds.len() / 3);
        for (i, digit) in pounds.chars().enumerate() {
            if i > 0 && (pounds.len() - i) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(digit);
        }
        let text = format!(
            "{}£{}.{:02}",
            if negative { "-" } else { "" },
            grouped,
            magnitude % 100
        );
        f.pad(&text)
    }
}

/// Splits `total` across `weights` by largest remainder. Each weight carries a stable key,
/// and a tie in the remainder goes to the smaller key. The parts always sum to `total`.
pub fn split(total: Pence, weights: &[(u64, u64)]) -> Result<Vec<Pence>, FinanceError> {
    let weight_sum: u128 = weights.iter().map(|&(_, w)| u128::from(w)).sum();
    if weights.is_empty() || weight_sum == 0 {
        return Err(FinanceError::EmptySplit);
    }
    let magnitude = u128::from(total.0.unsigned_abs());
    let mut parts: Vec<u128> = Vec::with_capacity(weights.len());
    let mut remainders: Vec<(u128, u64, usize)> = Vec::with_capacity(weights.len());
    for (index, &(key, weight)) in weights.iter().enumerate() {
        let exact = magnitude * u128::from(weight);
        parts.push(exact / weight_sum);
        remainders.push((exact % weight_sum, key, index));
    }
    let assigned: u128 = parts.iter().sum();
    let left = (magnitude - assigned) as usize;
    // Largest remainder first; equal remainders go to the smaller key.
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    for &(_, _, index) in remainders.iter().take(left) {
        parts[index] += 1;
    }
    let sign: i64 = if total.0 < 0 { -1 } else { 1 };
    parts
        .into_iter()
        .map(|p| {
            i64::try_from(p)
                .map(|p| Pence(p * sign))
                .map_err(|_| FinanceError::Overflow)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_groups_thousands_and_keeps_the_sign() {
        assert_eq!(Pence::new(101_500_000).to_string(), "£1,015,000.00");
        assert_eq!(Pence::new(100_000_000_000).to_string(), "£1,000,000,000.00");
        assert_eq!(Pence::new(-8_500_000).to_string(), "-£85,000.00");
        assert_eq!(Pence::new(5).to_string(), "£0.05");
        assert_eq!(Pence::ZERO.to_string(), "£0.00");
    }

    #[test]
    fn one_penny_split_three_ways_goes_to_the_smallest_key() {
        let parts = split(Pence::new(1), &[(3, 1), (1, 1), (2, 1)]).unwrap();
        assert_eq!(parts, vec![Pence::ZERO, Pence::new(1), Pence::ZERO]);
    }

    #[test]
    fn a_hundred_pounds_split_three_ways_sums_exactly() {
        let parts = split(Pence::new(10_000), &[(1, 1), (2, 1), (3, 1)]).unwrap();
        assert_eq!(parts, vec![Pence::new(3_334), Pence::new(3_333), Pence::new(3_333)]);
        let negative = split(Pence::new(-10_000), &[(1, 1), (2, 1), (3, 1)]).unwrap();
        assert_eq!(Pence::sum(negative).unwrap(), Pence::new(-10_000));
    }

    #[test]
    fn uneven_weights_follow_the_largest_remainder() {
        // 7p by 1:2:4 is exactly 1, 2 and 4.
        let parts = split(Pence::new(7), &[(1, 1), (2, 2), (3, 4)]).unwrap();
        assert_eq!(parts, vec![Pence::new(1), Pence::new(2), Pence::new(4)]);
        // 10p by 1:1:1:1 leaves 2p for the two smallest keys.
        let parts = split(Pence::new(10), &[(9, 1), (4, 1), (7, 1), (5, 1)]).unwrap();
        assert_eq!(parts, vec![Pence::new(2), Pence::new(3), Pence::new(2), Pence::new(3)]);
    }

    #[test]
    fn overflow_is_an_error() {
        assert!(Pence::new(i64::MAX).checked_add(Pence::new(1)).is_err());
        assert!(Pence::new(i64::MIN).checked_neg().is_err());
        assert!(Pence::pounds(i64::MAX / 10).is_err());
        assert!(Pence::sum([Pence::new(i64::MAX), Pence::new(1)]).is_err());
        assert_eq!(
            Pence::sum([Pence::new(i64::MAX), Pence::new(1), Pence::new(-1)]).unwrap(),
            Pence::new(i64::MAX)
        );
    }

    #[test]
    fn splitting_needs_a_weight() {
        assert!(split(Pence::new(1), &[]).is_err());
        assert!(split(Pence::new(1), &[(1, 0)]).is_err());
    }
}
