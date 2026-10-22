//! JSON Lines delivery shares the bounded stream, and retains the CLI's run owner
//! until it settles even if stdout fails or the observer falls behind.
use super::{InvocationStreamError, InvocationStreamItem, Runtime};
use crate::InvocationData;
use kirin_core::{Error, Result};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

impl Runtime {
    /// Write one compact JSON object per line, flushing every event and the one
    /// terminal result/error. Validation and admission precede the first byte.
    /// Uses the same bounded queue as `try_stream`. Delivery failure waits for the
    /// run's durable completion before returning an error; it does not cancel it.
    /// Cancellation remains explicit through the supplied token or `cancel`.
    pub async fn invoke_json_lines(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        mut writer: impl AsyncWrite + Unpin,
    ) -> Result<()> {
        let mut stream = self.try_stream(data, cancel)?;
        let mut settled = false;
        let delivery = async {
            while let Some(item) = stream.recv().await {
                // recv has already joined the owner on every terminal except lag.
                settled = !matches!(
                    item,
                    InvocationStreamItem::Event { .. }
                        | InvocationStreamItem::Error {
                            code: InvocationStreamError::EventLagged
                        }
                );
                let mut bytes = serde_json::to_vec(&item)?;
                bytes.push(b'\n');
                writer.write_all(&bytes).await?;
                writer.flush().await?;
                match item {
                    InvocationStreamItem::Event { .. } => {}
                    InvocationStreamItem::Result { .. } => return Ok(()),
                    InvocationStreamItem::Error { code } => {
                        return Err(match code {
                            InvocationStreamError::EventLagged => {
                                Error::Adapter("stream delivery lagged; inspect saved state".into())
                            }
                            InvocationStreamError::Cancelled => Error::Cancelled,
                            InvocationStreamError::RuntimeError => {
                                Error::Adapter("runtime invocation failed".into())
                            }
                        });
                    }
                }
            }
            Ok(())
        }
        .await;
        if !settled {
            // Close observation before joining: no more fragments need serializing
            // or retaining. Keep the original delivery failure as the primary error.
            stream.rx.close();
            while let Ok(queued) = stream.rx.try_recv() {
                stream
                    .state
                    .bytes
                    .fetch_sub(queued.bytes, std::sync::atomic::Ordering::AcqRel);
            }
            let _ = stream.task.await;
        }
        delivery
    }
}
