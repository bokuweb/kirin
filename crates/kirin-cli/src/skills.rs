//! Offline managed package operations, independent of runtime/provider config.
use clap::Subcommand;
use kirin_core::{Result, digest};
use kirin_skill_store::{PackageSource, ReviewedPackage, SkillPackage, SkillStore};
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf};
use tokio::io::AsyncWriteExt;

#[derive(Subcommand)]
pub(super) enum SkillsCommand {
    /// Write a validated byte-preserving directory bundle as JSON to stdout.
    Pack {
        #[arg(long)]
        directory: PathBuf,
        #[arg(long)]
        provider: String,
        #[arg(long)]
        identifier: String,
    },
    /// Validate a bundle; print its full origin/content digest and instruction text.
    Inspect {
        #[arg(long)]
        bundle: PathBuf,
    },
    /// Install/update exact reviewed bytes. Hash approval is not a malware scan.
    Install {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        bundle: PathBuf,
        /// Exact digest from inspect, after reviewing the complete bundle.
        #[arg(long)]
        approve_digest: String,
        /// Current store revision from list; use 0 for a new store.
        #[arg(long)]
        expected_revision: u64,
    },
    /// Validate all active package bytes and print the installed provenance.
    List {
        #[arg(long)]
        store: PathBuf,
    },
    /// Unpublish a managed package; retain immutable versions on disk.
    Remove {
        #[arg(long)]
        store: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        expected_revision: u64,
    },
}
impl SkillsCommand {
    pub(super) async fn execute(self) -> Result<()> {
        // Pretty-printed byte arrays can exceed the bounded bundle reader even
        // when the raw package is valid. Keep the distributable encoding compact.
        let compact = matches!(&self, Self::Pack { .. });
        let value = match self {
            Self::Pack {
                directory,
                provider,
                identifier,
            } => serde_json::to_value(SkillPackage::read_directory(
                PackageSource::try_new(provider, identifier)?,
                directory,
            )?)?,
            Self::Inspect { bundle } => {
                let package = SkillPackage::read_json(bundle)?;
                let files: BTreeMap<_, _> = package
                    .files()
                    .iter()
                    .map(|(path, bytes)| {
                        (path, json!({"bytes":bytes.len(), "sha256":digest(bytes)}))
                    })
                    .collect();
                json!({"name":package.name(), "source":package.source(), "digest":package.digest(),
                    "skill": std::str::from_utf8(&package.files()["SKILL.md"]).map_err(|_|kirin_core::Error::Integrity)?, "files":files})
            }
            Self::Install {
                store,
                bundle,
                approve_digest,
                expected_revision,
            } => {
                // Invalid approval must not initialize or mutate storage.
                let package =
                    ReviewedPackage::try_new(SkillPackage::read_json(bundle)?, &approve_digest)?;
                let revision = SkillStore::try_new(store)?.install(&package, expected_revision)?;
                json!({"revision":revision})
            }
            Self::List { store } => serde_json::to_value(SkillStore::try_open(store)?.snapshot()?)?,
            Self::Remove {
                store,
                name,
                expected_revision,
            } => {
                let revision = SkillStore::try_open(store)?.uninstall(&name, expected_revision)?;
                json!({"revision":revision})
            }
        };
        let mut bytes = if compact {
            serde_json::to_vec(&value)?
        } else {
            serde_json::to_vec_pretty(&value)?
        };
        bytes.push(b'\n');
        let mut stdout = tokio::io::stdout();
        stdout.write_all(&bytes).await?;
        stdout.flush().await?;
        Ok(())
    }
}
