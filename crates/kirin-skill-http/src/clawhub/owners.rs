use super::*;
use crate::transport::FetchFailure;
use futures::{StreamExt, stream::FuturesUnordered};
use tokio::time::Instant;

/// Checked concurrency and wall-clock limits for optional catalog enrichment.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "OptionsData", into = "OptionsData")]
pub struct ClawHubOwnerOptions {
    max_workers: usize,
    budget: Duration,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionsData {
    max_workers: usize,
    budget_ms: u64,
}
impl TryFrom<OptionsData> for ClawHubOwnerOptions {
    type Error = Error;
    fn try_from(data: OptionsData) -> Result<Self> {
        Self::try_new(data.max_workers, Duration::from_millis(data.budget_ms))
    }
}
impl From<ClawHubOwnerOptions> for OptionsData {
    fn from(value: ClawHubOwnerOptions) -> Self {
        Self {
            max_workers: value.max_workers,
            budget_ms: value.budget.as_millis() as u64,
        }
    }
}
impl ClawHubOwnerOptions {
    pub fn try_new(max_workers: usize, budget: Duration) -> Result<Self> {
        if !(1..=30).contains(&max_workers)
            || budget < Duration::from_millis(1)
            || budget > Duration::from_secs(120)
            || !budget.subsec_nanos().is_multiple_of(1_000_000)
        {
            return Err(invalid());
        }
        Ok(Self {
            max_workers,
            budget,
        })
    }
    pub fn max_workers(&self) -> usize {
        self.max_workers
    }
    pub fn budget(&self) -> Duration {
        self.budget
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClawHubOwnerStop {
    Exhausted,
    Budget,
    FailureLimit,
}

/// A new checked snapshot; the input snapshot and source cache are unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(try_from = "ReportData")]
pub struct ClawHubOwnerReport {
    catalog: ClawHubCatalog,
    eligible: usize,
    processed: usize,
    enriched: usize,
    stop: ClawHubOwnerStop,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReportData {
    catalog: ClawHubCatalog,
    eligible: usize,
    processed: usize,
    enriched: usize,
    stop: ClawHubOwnerStop,
}
impl TryFrom<ReportData> for ClawHubOwnerReport {
    type Error = Error;
    fn try_from(data: ReportData) -> Result<Self> {
        Self::try_new(
            data.catalog,
            data.eligible,
            data.processed,
            data.enriched,
            data.stop,
        )
    }
}
impl ClawHubOwnerReport {
    fn try_new(
        catalog: ClawHubCatalog,
        eligible: usize,
        processed: usize,
        enriched: usize,
        stop: ClawHubOwnerStop,
    ) -> Result<Self> {
        let owners = catalog
            .entries()
            .iter()
            .filter(|e| e.address().owner().is_some())
            .count();
        if eligible > catalog.entries().len()
            || processed > eligible
            || enriched > processed
            || enriched > owners
            || owners != catalog.entries().len() - eligible + enriched
            || (stop == ClawHubOwnerStop::Exhausted && processed != eligible)
            || (stop == ClawHubOwnerStop::Budget && processed == eligible)
            || (stop == ClawHubOwnerStop::FailureLimit && processed - enriched < 50)
        {
            return Err(invalid());
        }
        Ok(Self {
            catalog,
            eligible,
            processed,
            enriched,
            stop,
        })
    }
    pub fn catalog(&self) -> &ClawHubCatalog {
        &self.catalog
    }
    pub fn eligible(&self) -> usize {
        self.eligible
    }
    pub fn processed(&self) -> usize {
        self.processed
    }
    pub fn enriched(&self) -> usize {
        self.enriched
    }
    pub fn stop(&self) -> ClawHubOwnerStop {
        self.stop
    }
}

impl ClawHubSource {
    /// Best-effort owner lookup for entries without owners. Completions preserve
    /// input order; fifty consecutive missing owners stop further admission.
    /// Budget exhaustion returns checked progress. Cancellation/source deadline
    /// returns an error, dropping every in-flight request and retry wait.
    pub async fn enrich_owners(
        &self,
        catalog: &ClawHubCatalog,
        options: &ClawHubOwnerOptions,
        cancel: CancellationToken,
    ) -> Result<ClawHubOwnerReport> {
        let operation = async {
            let end = Instant::now() + options.budget();
            let mut entries = catalog.entries().to_vec();
            let pending: Vec<_> = entries
                .iter()
                .enumerate()
                .filter_map(|(i, e)| e.address().owner().is_none().then_some(i))
                .collect();
            let eligible = pending.len();
            let mut queue = pending.into_iter();
            let mut tasks = FuturesUnordered::new();
            for i in queue.by_ref().take(options.max_workers()) {
                tasks.push(self.owner_task(i, entries[i].address().clone()));
            }
            let (mut processed, mut enriched, mut failures) = (0, 0, 0);
            let mut stop = ClawHubOwnerStop::Exhausted;
            while !tasks.is_empty() {
                let completed = tokio::select! {
                    biased;
                    _ = tokio::time::sleep_until(end) => { stop = ClawHubOwnerStop::Budget; break; },
                    completed = tasks.next() => completed,
                };
                let Some(result) = completed else {
                    break;
                };
                let (i, address) = result?;
                processed += 1;
                if let Some(address) = address {
                    let entry = &entries[i];
                    entries[i] = ClawHubEntry::try_new(
                        address,
                        entry.name().into(),
                        entry.description().into(),
                        entry.tags().to_vec(),
                    )?;
                    enriched += 1;
                    failures = 0;
                } else {
                    failures += 1;
                }
                if failures == 50 {
                    stop = ClawHubOwnerStop::FailureLimit;
                    break;
                }
                if let Some(i) = queue.next() {
                    tasks.push(self.owner_task(i, entries[i].address().clone()));
                }
            }
            // Borrowed futures, not detached worker tasks: dropping the set
            // cancels requests/backoffs before the checked result is published.
            drop(tasks);
            ClawHubOwnerReport::try_new(
                ClawHubCatalog::try_new(entries, catalog.stop())?,
                eligible,
                processed,
                enriched,
                stop,
            )
        };
        self.http.run(cancel, operation).await
    }
    async fn owner_task(
        &self,
        index: usize,
        address: ClawHubSkill,
    ) -> Result<(usize, Option<ClawHubSkill>)> {
        let mut transfer = Transfer::new(&self.http);
        let url = self.url(&["skills", address.slug()], None)?;
        for attempt in 0..3 {
            let mut delay = Duration::from_secs(2 << attempt);
            let response = tokio::time::timeout(
                Duration::from_secs(20),
                transfer.get_observed(url.clone(), JSON_BYTES),
            )
            .await;
            match response {
                Ok(Ok(Some(bytes))) => {
                    // Malformed JSON and absent/non-object owner data are a
                    // missing enrichment, matching the registry's optional field.
                    let Ok(data) = serde_json::from_slice::<Value>(&bytes) else {
                        return Ok((index, None));
                    };
                    let data = if data.is_object() {
                        detail_payload(data)
                    } else {
                        return Ok((index, None));
                    };
                    if data.get("slug").is_some_and(|slug| slug != address.slug()) {
                        return Err(Error::Integrity);
                    }
                    let enriched = address.enriched(&data)?;
                    return Ok((index, enriched.owner().is_some().then_some(enriched)));
                }
                Ok(Ok(None)) => return Ok((index, None)),
                Ok(Err(FetchFailure::Rejected(error))) => return Err(error),
                Ok(Err(FetchFailure::Status {
                    status,
                    retry_after,
                })) if status.as_u16() == 429 => {
                    delay = retry_after.unwrap_or(delay);
                }
                Ok(Err(FetchFailure::Status { status, .. })) if !status.is_server_error() => {
                    return Ok((index, None));
                }
                Err(_) | Ok(Err(FetchFailure::Transport(_) | FetchFailure::Status { .. })) => {}
            }
            if attempt < 2 {
                // Nothing can outlive the <=120-second source deadline. This
                // also avoids Instant overflow from huge finite Retry-After.
                tokio::time::sleep(delay.min(self.http.deadline)).await;
            }
        }
        Ok((index, None))
    }
}
