use crate::{Error, Result, SkillInfo, SkillOrigin};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};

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

fn normalized_command(token: &str) -> Option<String> {
    let name = token.strip_prefix('/')?.to_lowercase().replace('_', "-");
    valid_command_name(&name).then_some(name)
}

// Python re's Unicode \w includes letters and numbers, but not combining marks
// classified as Other_Alphabetic by Rust's char::is_alphanumeric.
fn word_character(c: char) -> bool {
    use unicode_general_category::{GeneralCategory::*, get_general_category};
    matches!(
        get_general_category(c),
        UppercaseLetter
            | LowercaseLetter
            | TitlecaseLetter
            | ModifierLetter
            | OtherLetter
            | DecimalNumber
            | LetterNumber
            | OtherNumber
    )
}

// Command aliases may be Unicode, but package identities retain the stricter ASCII grammar.
fn valid_command_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 64
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name.chars().all(|c| word_character(c) || c == '-')
}

// Python's str.split/strip also recognize the ASCII information separators.
fn separator(character: char) -> bool {
    character.is_whitespace() || matches!(character, '\u{1c}'..='\u{1f}')
}

// DeepSeek's implicit gestures use ECMAScript RegExp \s, independently of
// Hermes command aliases/Python whitespace. In particular BOM is whitespace,
// while NEL and the ASCII information separators are not.
pub(crate) fn user_skill_gestures(text: &str) -> impl Iterator<Item = &str> {
    text.split(ecmascript_whitespace)
        .filter_map(|token| token.strip_prefix('/'))
        .filter(|name| crate::valid_skill_name(name))
}

pub(crate) fn ecmascript_whitespace(c: char) -> bool {
    matches!(c, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}'
        | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}')
}

impl SkillCommand {
    /// Hermes-compatible display-name slugging within Kirin's bounded command grammar.
    /// This never changes the canonical package ID used for activation or persistence.
    pub fn slugify_display_name(display: &str) -> Result<String> {
        if display.chars().count() > 256 || display.chars().any(char::is_control) {
            return Err(Error::Invalid("skill display name".into()));
        }
        let mut slug = String::new();
        for c in display.to_lowercase().chars() {
            let c = if c == ' ' || c == '_' { '-' } else { c };
            if c == '-' {
                if !slug.is_empty() && !slug.ends_with('-') {
                    slug.push(c);
                }
            } else if word_character(c) {
                slug.push(c);
            }
        }
        let slug = slug.trim_end_matches('-').to_owned();
        if !valid_command_name(&slug) {
            return Err(Error::Invalid("skill display name".into()));
        }
        Ok(slug)
    }
    pub fn try_new(text: impl Into<String>) -> Result<Self> {
        let text = text.into();
        if text.len() > 1_000_000 {
            return Err(Error::Invalid("skill command too large".into()));
        }
        let name_end = text.find(separator).unwrap_or(text.len());
        let name = normalized_command(&text[..name_end])
            .ok_or_else(|| Error::Invalid("skill command name".into()))?;
        Ok(Self {
            text,
            name,
            name_end,
        })
    }
    /// Normalized command key; use `resolve` to obtain canonical package IDs.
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
        self.resolve_reserved(catalog, catalog)
    }

    // Preserve a source's origin-specific projection while reserving hidden IDs.
    // Only the offered catalog contributes invocable aliases and identities.
    pub(crate) fn resolve_reserved(
        &self,
        catalog: &[SkillInfo],
        complete_catalog: &[SkillInfo],
    ) -> Result<SkillSelection> {
        let permitted: Vec<_> = catalog
            .iter()
            .filter(|info| info.permits(SkillOrigin::User))
            .collect();
        let canonical_names: BTreeSet<_> =
            permitted.iter().map(|info| info.name.as_str()).collect();
        let mut available: BTreeMap<String, Option<&str>> = canonical_names
            .iter()
            .map(|name| ((*name).to_owned(), Some(*name)))
            .collect();
        let reserved: BTreeSet<_> = complete_catalog
            .iter()
            .chain(catalog)
            .map(|info| info.name.as_str())
            .collect();
        for info in &permitted {
            if let Some(display) = &info.display_name {
                let alias = Self::slugify_display_name(display)?;
                // Stable package IDs always win. Ambiguous display aliases fail closed,
                // independently of catalog order, rather than selecting an arbitrary body.
                if !reserved.contains(alias.as_str()) {
                    available
                        .entry(alias)
                        .and_modify(|name| {
                            if *name != Some(info.name.as_str()) {
                                *name = None;
                            }
                        })
                        .or_insert(Some(info.name.as_str()));
                }
            }
        }
        let first = available
            .get(self.name())
            .and_then(|name| *name)
            .ok_or_else(|| Error::Invalid("skill unavailable for user invocation".into()))?;
        let mut names = vec![first.to_owned()];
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
            let Some(name) = normalized_command(&format!("/{}", token.trim_start_matches('/')))
            else {
                break;
            };
            let Some(selected) = available.get(&name).and_then(|name| *name) else {
                break;
            };
            if !extras.insert(name) {
                break;
            }
            if !names.iter().any(|name| name == selected) {
                names.push(selected.to_owned());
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
