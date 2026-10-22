use crate::{ActiveSkill, ActiveSkillData, Error, Result, Scope};
use std::path::{Component, Path};

const MAX_INSTRUCTIONS: usize = 1_000_000;
const MAX_DIRECTORY: usize = 32_768;
const MAX_SESSION: usize = 512;

#[derive(Clone, Copy)]
enum Variable {
    Directory,
    Session,
}

/// Match only complete known tokens in the original source. Replacement values
/// are never scanned, evaluated or interpreted as paths or shell expressions.
fn visit(content: &str, mut part: impl FnMut(&str, Option<Variable>)) {
    let mut remaining = content;
    while let Some(offset) = remaining.find('$') {
        part(&remaining[..offset], None);
        remaining = &remaining[offset..];
        let token = [
            ("${KIRIN_SKILL_DIR}", Variable::Directory),
            ("${HERMES_SKILL_DIR}", Variable::Directory),
            ("${KIRIN_SESSION_ID}", Variable::Session),
            ("${HERMES_SESSION_ID}", Variable::Session),
        ]
        .into_iter()
        .find(|(text, _)| remaining.starts_with(text));
        if let Some((text, variable)) = token {
            part(text, Some(variable));
            remaining = &remaining[text.len()..];
        } else {
            part("$", None);
            remaining = &remaining[1..];
        }
    }
    part(remaining, None);
}

pub(crate) fn validate(skill: &ActiveSkillData) -> Result<()> {
    if let Some(directory) = &skill.resource_directory {
        let path = Path::new(directory);
        if directory.len() > MAX_DIRECTORY
            || directory.contains('\0')
            || !path.is_absolute()
            || path.components().any(|part| {
                !matches!(
                    part,
                    Component::Prefix(_) | Component::RootDir | Component::Normal(_)
                )
            })
        {
            return Err(Error::Invalid("skill resource directory".into()));
        }
    }
    // Reserve the longest admitted session at construction. A valid ActiveSkill
    // can always render for any valid Scope without producing an oversized body.
    if skill.instructions.len() > MAX_INSTRUCTIONS {
        return Err(Error::Invalid("skill instructions too large".into()));
    }
    let mut length = 0usize;
    visit(&skill.instructions, |literal, variable| {
        let size = match variable {
            Some(Variable::Directory) => skill
                .resource_directory
                .as_ref()
                .map_or(literal.len(), String::len),
            Some(Variable::Session) => MAX_SESSION,
            None => literal.len(),
        };
        length = length.saturating_add(size);
    });
    if length > MAX_INSTRUCTIONS {
        return Err(Error::Invalid(
            "expanded skill instructions too large".into(),
        ));
    }
    Ok(())
}

impl ActiveSkill {
    /// Render known directory/session tokens for this turn. Unknown or unavailable
    /// values remain literal, as do user arguments and shell snippets.
    pub fn render_instructions(&self, scope: &Scope) -> String {
        let mut rendered = String::with_capacity(self.instructions.len());
        visit(&self.instructions, |literal, variable| {
            rendered.push_str(match variable {
                Some(Variable::Directory) => self.resource_directory.as_deref().unwrap_or(literal),
                Some(Variable::Session) => &scope.session,
                None => literal,
            });
        });
        rendered
    }
}
