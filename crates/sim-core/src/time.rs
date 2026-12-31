use std::{fmt, str::FromStr};

use chrono::{DateTime, LocalResult, NaiveDate, NaiveDateTime, SecondsFormat, TimeZone, Utc};
use chrono_tz::Europe::London;
use serde::{Deserialize, Serialize};

const SIM_EPOCH: i64 = 946_684_800;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct SimInstant(i64);

impl SimInstant {
    pub const fn from_seconds(seconds: i64) -> Self {
        Self(seconds)
    }

    pub const fn seconds(self) -> i64 {
        self.0
    }

    /// The day it is in London.
    pub fn date(self) -> NaiveDate {
        self.to_london().date()
    }

    /// London wall-clock time of this instant.
    pub(crate) fn to_london(self) -> NaiveDateTime {
        DateTime::<Utc>::from_timestamp_secs(self.0 + SIM_EPOCH)
            .expect("simulation instants are in chrono's range")
            .with_timezone(&London)
            .naive_local()
    }

    pub(crate) fn from_london(local: NaiveDateTime) -> LocalResult<Self> {
        London
            .from_local_datetime(&local)
            .map(|date_time| Self(date_time.timestamp() - SIM_EPOCH))
    }
}

impl FromStr for SimInstant {
    type Err = ParseInstantError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let instant = DateTime::parse_from_rfc3339(value)?;
        if instant.timestamp_subsec_nanos() != 0 {
            return Err(ParseInstantError::WholeSeconds);
        }
        Ok(Self(instant.timestamp() - SIM_EPOCH))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ParseInstantError {
    #[error("expected an RFC 3339 timestamp with a UTC offset: {0}")]
    DateTime(#[from] chrono::ParseError),
    #[error("simulation timestamps must use whole seconds")]
    WholeSeconds,
}

impl fmt::Display for SimInstant {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let utc = self
            .0
            .checked_add(SIM_EPOCH)
            .and_then(DateTime::<Utc>::from_timestamp_secs);
        match utc {
            Some(utc) => formatter.write_str(
                &utc.with_timezone(&London)
                    .to_rfc3339_opts(SecondsFormat::Secs, false),
            ),
            None => write!(formatter, "{} seconds since 2000-01-01 UTC", self.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::*;

    #[test]
    fn both_occurrences_of_london_0130_are_distinct() {
        let local = NaiveDate::from_ymd_opt(2026, 10, 25)
            .unwrap()
            .and_hms_opt(1, 30, 0)
            .unwrap();
        let LocalResult::Ambiguous(first, second) = SimInstant::from_london(local) else {
            panic!("London 01:30 should occur twice when the clocks go back");
        };
        assert_eq!(first.to_string(), "2026-10-25T01:30:00+01:00");
        assert_eq!(second.to_string(), "2026-10-25T01:30:00+00:00");
        assert_eq!(first.to_string().parse::<SimInstant>().unwrap(), first);
        assert_eq!(second.to_string().parse::<SimInstant>().unwrap(), second);
        assert_eq!(second.seconds() - first.seconds(), 3600);
    }

    #[test]
    fn london_0130_is_skipped_when_the_clocks_go_forward() {
        let local = NaiveDate::from_ymd_opt(2027, 3, 28)
            .unwrap()
            .and_hms_opt(1, 30, 0)
            .unwrap();
        assert_eq!(SimInstant::from_london(local), LocalResult::None);
    }
}
