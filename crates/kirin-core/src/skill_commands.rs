use crate::{Error, Result, SkillInfo, SkillOrigin, valid_skill_name};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeSet;

/// Explicit user command. The original input is preserved independently of aliases.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCommand {
    text: String,
    name: String,
    name_end: usize,
}

/// A validated selection from a user-visible catalog; no skill body is loaded here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSelection {
    names: Vec<String>,
    instruction: String,
}
impl SkillSelection {
    pub fn names(&self) -> &[String] {
        &self.names
    }
    pub fn instruction(&self) -> &str {
        &self.instruction
    }
}

fn canonical(token: &str) -> Option<String> {
    let name = token
        .strip_prefix('/')?
        .to_ascii_lowercase()
        .replace('_', "-");
    valid_skill_name(&name).then_some(name)
}

// Python's str.split/strip also recognize the ASCII information separators.
fn separator(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
}

impl SkillCommand {
    pub fn try_new(text: impl Into<String>) -> Result<Self> {
        let text = text.into();
        if text.len() > 1_000_000 {
            return Err(Error::Invalid("skill command too large".into()));
        }
        let name_end = text.find(separator).unwrap_or(text.len());
        let name = canonical(&text[..name_end])
            .ok_or_else(|| Error::Invalid("skill command name".into()))?;
        Ok(Self {
            text,
            name,
            name_end,
        })
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    /// Text following the first command, with only leading separator whitespace removed.
    pub fn arguments(&self) -> &str {
        self.text[self.name_end..].trim_start_matches(separator)
    }
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Consume up to four further leading known commands, as in Hermes. Unknown,
    /// forbidden or repeated extra commands start the remaining instruction.
    /// The first command may recur once among extras, but its body is selected once.
    pub fn resolve(&self, catalog: &[SkillInfo]) -> Result<SkillSelection> {
        let available: BTreeSet<_> = catalog
            .iter()
            .filter(|info| info.permits(SkillOrigin::User))
            .map(|info| info.name.as_str())
            .collect();
        if !available.contains(self.name()) {
            return Err(Error::Invalid(
                "skill unavailable for user invocation".into(),
            ));
        }
        let mut names = vec![self.name.clone()];
        let mut extras = BTreeSet::new();
        let mut remaining = self.arguments();
        for _ in 0..4 {
            let stripped = remaining.trim_start_matches(separator);
            let end = stripped.find(separator).unwrap_or(stripped.len());
            // Hermes strips repeated leading slashes from extra command tokens.
            let token = &stripped[..end];
            if !token.starts_with('/') {
                break;
            }
            let Some(name) = canonical(&format!("/{}", token.trim_start_matches('/'))) else {
                break;
            };
            if !available.contains(name.as_str()) || !extras.insert(name.clone()) {
                break;
            }
            if !names.contains(&name) {
                names.push(name);
            }
            remaining = stripped[end..].trim_start_matches(separator);
        }
        Ok(SkillSelection {
            names,
            instruction: remaining.trim_matches(separator).to_owned(),
        })
    }
}
impl Serialize for SkillCommand {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
impl<'de> Deserialize<'de> for SkillCommand {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        Self::try_new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}
