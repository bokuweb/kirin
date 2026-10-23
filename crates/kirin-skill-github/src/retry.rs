use kirin_core::{Error, Result};
use reqwest::{StatusCode, header};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Only read-only GETs use this policy; it never retries store mutations.
pub(super) struct RetryPolicy {
    backoff: Duration,
}
impl RetryPolicy {
    pub(super) fn try_new(backoff: Duration) -> Result<Self> {
        if backoff.is_zero() || backoff > Duration::from_secs(1) {
            return Err(Error::Invalid("GitHub retry backoff".into()));
        }
        Ok(Self { backoff })
    }
    pub(super) fn transport_wait(&self, attempt: usize) -> Option<Duration> {
        (attempt < 2).then(|| self.backoff * (1 << attempt))
    }
    pub(super) fn limited(status: StatusCode, headers: &header::HeaderMap) -> bool {
        status == StatusCode::TOO_MANY_REQUESTS
            || status == StatusCode::FORBIDDEN
                && (headers
                    .get("x-ratelimit-remaining")
                    .is_some_and(|v| v == "0")
                    || headers.contains_key(header::RETRY_AFTER))
    }
    pub(super) fn response_wait(
        &self,
        status: StatusCode,
        headers: &header::HeaderMap,
        attempt: usize,
        now: SystemTime,
    ) -> Option<Duration> {
        self.transport_wait(attempt)?;
        let wait = self.response_delay(status, headers, attempt, now)?;
        (wait <= Duration::from_secs(60)).then_some(wait)
    }
    pub(super) fn response_delay(
        &self,
        status: StatusCode,
        headers: &header::HeaderMap,
        attempt: usize,
        now: SystemTime,
    ) -> Option<Duration> {
        let backoff = self.backoff * (1 << attempt.min(2));
        let limited = Self::limited(status, headers);
        if !limited && !status.is_server_error() {
            return None;
        }
        // Never shorten an explicit server delay. Malformed/over-budget hints
        // terminate the request instead of risking an early retry.
        let wait = if let Some(raw) = headers.get(header::RETRY_AFTER) {
            let raw = raw.to_str().ok()?.trim();
            if raw.bytes().all(|b| b.is_ascii_digit()) && !raw.is_empty() {
                Duration::from_secs(raw.parse().ok()?)
            } else {
                httpdate::parse_http_date(raw)
                    .ok()?
                    .duration_since(now)
                    .unwrap_or_default()
            }
        } else if limited {
            if headers
                .get("x-ratelimit-remaining")
                .is_some_and(|v| v == "0")
            {
                if let Some(raw) = headers.get("x-ratelimit-reset") {
                    let raw = raw.to_str().ok()?;
                    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    let reset = UNIX_EPOCH.checked_add(Duration::from_secs(raw.parse().ok()?))?;
                    reset.duration_since(now).unwrap_or_default()
                } else {
                    Duration::from_secs(60 << attempt)
                }
            } else {
                Duration::from_secs(60 << attempt)
            }
        } else {
            backoff
        };
        Some(wait.max(backoff))
    }
}

/// A shared monotonic cooldown prevents subsequent calls from bypassing a
/// server limit. An uninterpretable delay requires a fresh client.
pub(super) enum RateLimit {
    Ready,
    Until(tokio::time::Instant),
    Unavailable,
}
impl RateLimit {
    pub(super) fn observe(&mut self, delay: Option<Duration>) {
        let Some(until) = delay.and_then(|d| tokio::time::Instant::now().checked_add(d)) else {
            *self = Self::Unavailable;
            return;
        };
        match self {
            Self::Unavailable => (),
            Self::Until(previous) => *previous = (*previous).max(until),
            Self::Ready => *self = Self::Until(until),
        }
    }
    pub(super) fn wait(&self) -> Result<Option<Duration>> {
        match self {
            Self::Ready => Ok(None),
            Self::Unavailable => Err(Error::Transient),
            Self::Until(until) => {
                let wait = until.saturating_duration_since(tokio::time::Instant::now());
                if wait > Duration::from_secs(60) {
                    Err(Error::Transient)
                } else if wait.is_zero() {
                    Ok(None)
                } else {
                    Ok(Some(wait))
                }
            }
        }
    }
}
