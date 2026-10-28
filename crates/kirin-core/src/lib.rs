//! Document-independent agent harness. Adapters own models, tools and persistence.
mod context;
mod engine;
mod run_journal;
mod schema;
mod scope_topology;
mod skill_catalog;
mod skill_commands;
mod skill_templates;
mod skill_tool_selectors;
mod types;
pub use context::*;
pub use engine::*;
pub use schema::*;
pub use scope_topology::*;
pub use skill_commands::*;
pub use skill_templates::RenderedSkillInstructions;
pub use skill_tool_selectors::SkillToolSelector;
pub use types::*;

/// Validated instances expose read-only data. Alter a DTO and validate again.
/// ```compile_fail
/// use kirin_core::{Budget, Scope};
/// let mut budget = Budget::default();
/// budget.model_turns = 0;
/// ```
/// ```compile_fail
/// use kirin_core::Scope;
/// let scope = Scope { principal: "".into(), tenant: "t".into(), session: "s".into() };
/// ```
pub struct ConstructionInvariant;
