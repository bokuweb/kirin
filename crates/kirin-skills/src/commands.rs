use kirin_core::{Error, Result, valid_skill_name};

/// A single explicit user invocation. Arguments remain literal conversation data.
/// This does not resolve a provider or authorize activation; the engine does both.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCommand {
    text: String,
    name_end: usize,
}

impl SkillCommand {
    pub fn try_new(text: impl Into<String>) -> Result<Self> {
        let text = text.into();
        if text.len() > 1_000_000 {
            return Err(Error::Invalid("skill command too large".into()));
        }
        let rest = text
            .strip_prefix('/')
            .ok_or_else(|| Error::Invalid("skill command must start with /name".into()))?;
        let name_length = rest.find(char::is_whitespace).unwrap_or(rest.len());
        if !valid_skill_name(&rest[..name_length]) {
            return Err(Error::Invalid("skill command name".into()));
        }
        Ok(Self {
            name_end: 1 + name_length,
            text,
        })
    }

    pub fn name(&self) -> &str {
        &self.text[1..self.name_end]
    }

    /// Only the separator whitespace is removed; quotes, paths and scripts stay literal.
    pub fn arguments(&self) -> &str {
        self.text[self.name_end..].trim_start()
    }

    /// The exact user input, suitable for persistence without embedding the skill body.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}
