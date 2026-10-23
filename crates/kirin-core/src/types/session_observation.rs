use super::*;

/// Origin of a detached checkpoint cut. Live cuts can precede the first commit.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionObservationSource {
    Live,
    Durable,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionObservationData {
    pub source: SessionObservationSource,
    pub scope: Scope,
    pub checkpoint: Checkpoint,
}
validated_type!(SessionObservation, SessionObservationData);
impl Validate for SessionObservationData {
    fn check(&self) -> Result<()> {
        self.scope.validate()?;
        self.checkpoint.validate()?;
        match self.source {
            SessionObservationSource::Live => invalid_if(
                self.checkpoint.session_scope.as_ref() != Some(&self.scope),
                "live observation scope",
            ),
            SessionObservationSource::Durable => SessionSnapshot::try_new(SessionSnapshotData {
                scope: self.scope.clone(),
                checkpoint: self.checkpoint.clone(),
            })
            .map(|_| ()),
        }
    }
}

/// Synchronous, read-only publication of validated checkpoint cuts. Implementations
/// must return promptly and must not panic. Attempt fragments are never published.
pub trait CheckpointObserver: Send + Sync {
    fn observe(&self, checkpoint: &Checkpoint);
}
