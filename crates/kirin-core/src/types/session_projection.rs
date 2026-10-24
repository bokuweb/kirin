//! Checked bulk logical-source projection boundaries.
use super::*;
use std::sync::Arc;

fn concurrency() -> usize {
    4
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SessionProjectionQueryData {
    pub principal: String,
    pub tenant: String,
    /// Raw request order, including duplicates. Projection keeps first occurrences.
    pub sessions: Vec<String>,
    #[serde(default = "concurrency")]
    pub concurrency: usize,
}
validated_type!(SessionProjectionQuery, SessionProjectionQueryData);
impl Validate for SessionProjectionQueryData {
    fn check(&self) -> Result<()> {
        Scope::try_new(ScopeData {
            principal: self.principal.clone(),
            tenant: self.tenant.clone(),
            session: "validation".into(),
        })?;
        invalid_if(
            self.sessions.len() > 1000 || !(1..=32).contains(&self.concurrency),
            "session projection limits",
        )?;
        for session in &self.sessions {
            Scope::try_new(ScopeData {
                principal: self.principal.clone(),
                tenant: self.tenant.clone(),
                session: session.clone(),
            })?;
        }
        Ok(())
    }
}
/// A detached, owned projection, absence, or per-target failure. Shared listing
/// errors retain the original error through Arc instead of losing its category.
#[derive(Debug)]
pub struct SessionProjection<T> {
    scope: Scope,
    result: std::result::Result<Option<T>, Arc<Error>>,
}
impl<T> SessionProjection<T> {
    pub fn try_new(
        scope: Scope,
        result: std::result::Result<Option<T>, Arc<Error>>,
    ) -> Result<Self> {
        scope.validate()?;
        Ok(Self { scope, result })
    }
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    pub fn result(&self) -> &std::result::Result<Option<T>, Arc<Error>> {
        &self.result
    }
    pub fn into_result(self) -> std::result::Result<Option<T>, Arc<Error>> {
        self.result
    }
}
