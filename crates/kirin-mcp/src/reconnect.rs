use kirin_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Immutable, admitted retry bounds. A short-lived success keeps its outage budget.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "PolicyData", into = "PolicyData")]
pub struct ReconnectPolicy {
    enabled: bool,
    initial_delay_ms: u64,
    max_delay_ms: u64,
    max_attempts: u32,
}
#[derive(Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PolicyData {
    enabled: bool,
    initial_delay_ms: u64,
    max_delay_ms: u64,
    max_attempts: u32,
}
impl Default for PolicyData {
    fn default() -> Self {
        Self {
            enabled: true,
            initial_delay_ms: 500,
            max_delay_ms: 30_000,
            max_attempts: 10,
        }
    }
}
impl TryFrom<PolicyData> for ReconnectPolicy {
    type Error = Error;
    fn try_from(value: PolicyData) -> Result<Self> {
        Self::try_new(
            value.enabled,
            value.initial_delay_ms,
            value.max_delay_ms,
            value.max_attempts,
        )
    }
}
impl From<ReconnectPolicy> for PolicyData {
    fn from(value: ReconnectPolicy) -> Self {
        Self {
            enabled: value.enabled,
            initial_delay_ms: value.initial_delay_ms,
            max_delay_ms: value.max_delay_ms,
            max_attempts: value.max_attempts,
        }
    }
}
impl Default for ReconnectPolicy {
    fn default() -> Self {
        PolicyData::default()
            .try_into()
            .expect("valid reconnect defaults")
    }
}
impl ReconnectPolicy {
    pub fn try_new(
        enabled: bool,
        initial_delay_ms: u64,
        max_delay_ms: u64,
        max_attempts: u32,
    ) -> Result<Self> {
        if initial_delay_ms == 0
            || initial_delay_ms > max_delay_ms
            || max_delay_ms > 2_147_483_647
            || max_attempts == 0
        {
            return Err(Error::Invalid("MCP reconnect policy".into()));
        }
        Ok(Self {
            enabled,
            initial_delay_ms,
            max_delay_ms,
            max_attempts,
        })
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn initial_delay(&self) -> Duration {
        Duration::from_millis(self.initial_delay_ms)
    }
    pub fn max_delay(&self) -> Duration {
        Duration::from_millis(self.max_delay_ms)
    }
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }
    pub(super) fn delay(&self, attempt: u32) -> Duration {
        Duration::from_millis(
            self.initial_delay_ms
                .saturating_mul(
                    1u64.checked_shl(attempt.saturating_sub(1))
                        .unwrap_or(u64::MAX),
                )
                .min(self.max_delay_ms),
        )
    }
}

pub(super) enum Decision {
    Retry(Duration),
    Disabled,
    Exhausted,
}
pub(super) struct Budget {
    policy: ReconnectPolicy,
    attempts: u32,
    exhausted: bool,
}
impl From<ReconnectPolicy> for Budget {
    fn from(policy: ReconnectPolicy) -> Self {
        Self {
            policy,
            attempts: 0,
            exhausted: false,
        }
    }
}
impl Budget {
    pub(super) fn next(&mut self, uptime: Option<Duration>) -> Decision {
        if self.exhausted {
            return Decision::Exhausted;
        }
        if !self.policy.enabled {
            return Decision::Disabled;
        }
        if uptime.is_some_and(|uptime| uptime >= self.policy.max_delay()) {
            self.attempts = 0;
        }
        if self.attempts >= self.policy.max_attempts {
            self.exhausted = true;
            return Decision::Exhausted;
        }
        self.attempts += 1;
        Decision::Retry(self.policy.delay(self.attempts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[derive(Clone, Debug)]
    enum Command {
        FailedAttempt,
        BriefSuccess(u16),
        StableSuccess(u16),
    }
    proptest! {
        #![proptest_config(ProptestConfig::with_cases(128))]
        #[test]
        fn retry_histories_match_an_independent_outage_model(
            enabled in any::<bool>(),
            initial in 1u64..100,
            extra in 0u64..1000,
            limit in 1u32..16,
            history in proptest::collection::vec(
                prop_oneof![
                    Just(Command::FailedAttempt),
                    (0u16..1000).prop_map(Command::BriefSuccess),
                    (0u16..1000).prop_map(Command::StableSuccess),
                ],
                1..128,
            )
        ) {
            let ceiling = initial + extra;
            let mut sut = Budget::from(
                ReconnectPolicy::try_new(enabled, initial, ceiling, limit).unwrap()
            );
            let mut used = 0u32;
            let mut terminal = false;
            for (step, command) in history.into_iter().enumerate() {
                let uptime = match command {
                    Command::FailedAttempt => None,
                    Command::BriefSuccess(value) => Some(u64::from(value) % ceiling),
                    Command::StableSuccess(value) => Some(ceiling + u64::from(value)),
                };
                if !terminal && enabled && uptime.is_some_and(|value| value >= ceiling) {
                    used = 0;
                }
                let expected = if terminal {
                    None
                } else if !enabled {
                    Some(0)
                } else if used == limit {
                    terminal = true;
                    None
                } else {
                    let delay = (0..used).fold(initial, |value, _| (value * 2).min(ceiling));
                    used += 1;
                    Some(delay)
                };
                let actual = match sut.next(uptime.map(Duration::from_millis)) {
                    Decision::Retry(delay) => Some(delay.as_millis() as u64),
                    Decision::Disabled => Some(0),
                    Decision::Exhausted => None,
                };
                prop_assert_eq!(
                    actual, expected, "step={}, command={:?}, used={}, terminal={}",
                    step, command, used, terminal
                );
                prop_assert_eq!(sut.attempts, used);
                prop_assert_eq!(sut.exhausted, terminal);
            }
        }
    }
}
