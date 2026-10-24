//! Opt-in inline shell preprocessing for explicitly trusted skill directories.
//! Helpers run with the host's permissions. Trusted roots are an execution
//! allowlist, not a sandbox; no source is enabled implicitly.
mod options;
mod process;
use async_trait::async_trait;
use kirin_core::*;
pub use options::*;
use std::{path::Path, sync::Arc};
use tokio_util::sync::CancellationToken;

pub struct InlineShellSource {
    inner: Arc<dyn SkillSource>,
    options: InlineShellOptions,
}
impl InlineShellSource {
    pub fn try_new(inner: Arc<dyn SkillSource>, options: InlineShellOptions) -> Result<Self> {
        Ok(Self { inner, options })
    }
}

// Match !`([^`\n]+)` without rescanning command output. Positions are UTF-8
// boundaries because the delimiters are ASCII.
fn snippets(text: &str) -> Vec<(usize, usize, &str)> {
    let mut result = vec![];
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find("!`") {
        let start = cursor + offset;
        let body = start + 2;
        cursor = body;
        if let Some(offset) = text[body..].find(['`', '\n']) {
            let end = body + offset;
            if end > body && text.as_bytes()[end] == b'`' {
                result.push((start, end + 1, &text[body..end]));
                cursor = end + 1;
            }
        }
    }
    result
}
fn trim_command(command: &str) -> &str {
    command.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}
// Templates are literal text substitutions, not shell escaping. Reject syntax-
// bearing context before running any helper, even when it creates a new snippet
// outside an existing command. Skill authors may use `pwd` for arbitrary paths.
fn validate_shell_context(skill: &ActiveSkill, scope: &Scope) -> Result<()> {
    for (tokens, value) in [
        (
            ["${KIRIN_SESSION_ID}", "${HERMES_SESSION_ID}"],
            Some(scope.session.as_str()),
        ),
        (
            ["${KIRIN_SKILL_DIR}", "${HERMES_SKILL_DIR}"],
            skill.resource_directory.as_deref(),
        ),
    ] {
        if tokens
            .iter()
            .any(|token| skill.instructions.contains(token))
            && value.is_some_and(|value| {
                !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_./:-".contains(&b))
            })
        {
            return Err(Error::Invalid(
                "unsafe inline shell template context".into(),
            ));
        }
    }
    Ok(())
}
#[async_trait]
impl SkillSource for InlineShellSource {
    fn refresh(&self) -> Result<()> {
        self.inner.refresh()
    }
    fn catalog(&self) -> Vec<SkillInfo> {
        self.inner.catalog()
    }
    fn catalog_for(&self, origin: SkillOrigin) -> Vec<SkillInfo> {
        self.inner.catalog_for(origin)
    }
    fn selection_catalog(&self) -> Vec<SkillInfo> {
        self.inner.selection_catalog()
    }
    fn selection_catalog_for(&self, origin: SkillOrigin) -> Vec<SkillInfo> {
        self.inner.selection_catalog_for(origin)
    }
    fn activate(&self, name: &str) -> Result<ActiveSkill> {
        self.inner.activate(name)
    }
    fn activate_for(&self, name: &str, origin: SkillOrigin) -> Result<ActiveSkill> {
        self.inner.activate_for(name, origin)
    }
    fn reference(&self, skill: &str, path: &str) -> Result<String> {
        self.inner.reference(skill, path)
    }
    fn reference_at(&self, skill: &str, path: &str, expected: &str) -> Result<String> {
        self.inner.reference_at(skill, path, expected)
    }
    async fn refresh_async(&self, cancel: CancellationToken) -> Result<()> {
        self.inner.refresh_async(cancel).await
    }
    async fn refresh_selection_async(
        &self,
        cancel: CancellationToken,
    ) -> Result<SkillCatalogRefresh> {
        self.inner.refresh_selection_async(cancel).await
    }
    async fn refresh_catalog_async(
        &self,
        cancel: CancellationToken,
    ) -> Result<SkillCatalogRefresh> {
        self.inner.refresh_catalog_async(cancel).await
    }
    async fn activate_for_async(
        &self,
        name: &str,
        origin: SkillOrigin,
        cancel: CancellationToken,
    ) -> Result<ActiveSkill> {
        self.inner.activate_for_async(name, origin, cancel).await
    }
    async fn reference_at_async(
        &self,
        skill: &str,
        path: &str,
        expected: &str,
        cancel: CancellationToken,
    ) -> Result<String> {
        self.inner
            .reference_at_async(skill, path, expected, cancel)
            .await
    }
    async fn render_instructions_async(
        &self,
        skill: &ActiveSkill,
        scope: &Scope,
        cancel: CancellationToken,
    ) -> Result<RenderedSkillInstructions> {
        let content = self
            .inner
            .render_instructions_async(skill, scope, cancel.clone())
            .await?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let Some(directory) = skill
            .resource_directory
            .as_ref()
            .and_then(|p| Path::new(p).canonicalize().ok())
            .filter(|p| p.is_dir() && self.options.trusts(p))
        else {
            return Ok(content);
        };
        let matches = snippets(content.as_str());
        if matches.len() > self.options.limits().max_commands {
            return Err(Error::Invalid("too many inline shell commands".into()));
        }
        if !matches.is_empty() {
            validate_shell_context(skill, scope)?;
        }
        let mut output = String::new();
        let mut cursor = 0;
        for (start, end, command) in matches {
            output.push_str(&content.as_str()[cursor..start]);
            let command = trim_command(command);
            if !command.is_empty() {
                output.push_str(&process::run(command, &directory, &self.options, &cancel).await?);
            }
            if output.len() > 1_000_000 {
                return Err(Error::Invalid(
                    "rendered skill instructions too large".into(),
                ));
            }
            cursor = end;
        }
        output.push_str(&content.as_str()[cursor..]);
        RenderedSkillInstructions::try_new(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_hermes_parser_fixtures() {
        let cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../tests/fixtures/hermes_inline_shell.json"))
                .unwrap();
        for case in cases {
            let content = case["content"].as_str().unwrap();
            let mut output = String::new();
            let mut cursor = 0;
            for (start, end, command) in snippets(content) {
                output.push_str(&content[cursor..start]);
                let command = trim_command(command);
                if command == "emit" {
                    output.push_str("!`again`");
                } else if !command.is_empty() {
                    output.push_str(&format!("<{command}>"));
                }
                cursor = end;
            }
            output.push_str(&content[cursor..]);
            assert_eq!(output, case["expected"].as_str().unwrap(), "{case}");
        }
    }
}
