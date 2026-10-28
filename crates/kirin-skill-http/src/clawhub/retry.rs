use super::*;
use crate::transport::FetchFailure;

/// Absence/status/transport failures leave a catalog hole. Validation failures
/// still abort the walk instead of being hidden by a retry or cached snapshot.
pub(super) async fn catalog_page(transfer: &mut Transfer<'_>, url: Url) -> Result<Option<Value>> {
    match transfer.get_observed(url, JSON_BYTES).await {
        Ok(Some(bytes)) => decode_json(&bytes).map(Some),
        Ok(None) | Err(FetchFailure::Status { .. } | FetchFailure::Transport(_)) => Ok(None),
        Err(FetchFailure::Rejected(error)) => Err(error),
    }
}

/// Only ZIP throttling is retried. Other HTTP/transport failures permit the
/// version-file fallback; URL and size rejections remain terminal errors.
pub(super) async fn zip(transfer: &mut Transfer<'_>, url: Url) -> Result<Option<Vec<u8>>> {
    for attempt in 0..3 {
        match transfer.get_observed(url.clone(), ZIP_BYTES).await {
            Ok(bytes) => return Ok(bytes),
            Err(FetchFailure::Status {
                status,
                retry_after,
            }) if status.as_u16() == 429 => {
                if attempt < 2 {
                    let delay = retry_after
                        .unwrap_or(Duration::from_secs(5))
                        .as_secs()
                        .min(15);
                    tokio::time::sleep(Duration::from_secs(delay)).await;
                }
            }
            Err(FetchFailure::Status { .. } | FetchFailure::Transport(_)) => return Ok(None),
            Err(FetchFailure::Rejected(error)) => return Err(error),
        }
    }
    Ok(None)
}
