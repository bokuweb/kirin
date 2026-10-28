use super::*;
use kirin_skill_index::{IndexCatalog, MAX_INDEX_BYTES};

const INDEX_URL: &str = "https://hermes-agent.nousresearch.com/docs/api/skills-index.json";

/// Fixed public catalog endpoint. Every redirect and resolved address uses the shared guard.
pub struct HermesIndexHttp {
    pub(super) http: WellKnownSource,
    pub(super) url: Url,
}
#[async_trait::async_trait]
impl kirin_skill_index::IndexTransport for HermesIndexHttp {
    async fn fetch(&self, cancel: CancellationToken) -> Result<IndexCatalog> {
        HermesIndexHttp::fetch(self, cancel).await
    }
}
impl HermesIndexHttp {
    pub fn try_new(deadline: Duration) -> Result<Self> {
        Ok(Self {
            http: WellKnownSource::try_new(deadline)?,
            url: Url::parse(INDEX_URL).map_err(|_| invalid_url())?,
        })
    }
    pub async fn fetch(&self, cancel: CancellationToken) -> Result<IndexCatalog> {
        let bytes = self
            .http
            .run(cancel.child_token(), async {
                // Identity avoids CDN compression negotiation failures and bounds actual JSON bytes.
                Transfer::new(&self.http)
                    .get_identity(self.url.clone(), MAX_INDEX_BYTES)
                    .await
            })
            .await?;
        // Large catalogs must not block cancellation or consume the network-only deadline.
        let parsed = tokio::task::spawn_blocking(move || IndexCatalog::try_from_remote(&bytes));
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = parsed => result.map_err(|_| Error::Adapter("central index decoding worker".into()))?,
        }
    }
}
