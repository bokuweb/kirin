//! Standalone durable-session reads. Deliberately independent of runtime config:
//! offline history remains available without provider credentials or host startup.
use clap::Subcommand;
use kirin_core::*;
use kirin_store::FileStoreReader;
use std::path::PathBuf;
use tokio::io::AsyncWriteExt;

#[derive(Subcommand)]
pub(super) enum SessionCommand {
    /// Write a detached validated checkpoint as JSON to stdout.
    Show {
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        principal: String,
        #[arg(long)]
        tenant: String,
        #[arg(long)]
        session_id: String,
        /// Positive committed revision; defaults to the latest published head.
        #[arg(long)]
        revision: Option<u64>,
        /// Maximum physical bytes per checkpoint envelope (1..=1,000,000,000).
        #[arg(long, default_value = "64000000")]
        max_snapshot_bytes: u64,
    },
}
impl SessionCommand {
    pub(super) async fn execute(self) -> Result<()> {
        match self {
            Self::Show {
                state_dir,
                principal,
                tenant,
                session_id,
                revision,
                max_snapshot_bytes,
            } => {
                let query = SessionQuery::try_new(SessionQueryData {
                    scope: Scope::try_new(ScopeData {
                        principal,
                        tenant,
                        session: session_id,
                    })?,
                    revision,
                })?;
                let reader = FileStoreReader::try_with_limit(state_dir, max_snapshot_bytes)?;
                let snapshot = reader
                    .read(&query)
                    .await?
                    .ok_or_else(|| Error::Invalid("session or revision not found".into()))?;
                // Finish validation and serialization before the first output byte.
                let mut bytes = serde_json::to_vec_pretty(&snapshot)?;
                bytes.push(b'\n');
                let mut stdout = tokio::io::stdout();
                stdout.write_all(&bytes).await?;
                stdout.flush().await?;
            }
        }
        Ok(())
    }
}
