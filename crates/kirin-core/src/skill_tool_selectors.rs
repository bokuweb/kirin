use crate::{Error, Result, valid_tool_name};
use serde::{Deserialize, Deserializer, Serialize};

/// A literal advisory declaration, not an executable tool name or permission grant.
/// The optional scope is opaque: host tool policy alone authorizes execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct SkillToolSelector(String);

impl SkillToolSelector {
    /// Accept a plain name or `Name(nonempty scope)`, bounded to 1024 bytes.
    /// Scopes may contain spaces, but not control characters, other whitespace,
    /// or parentheses. No shell parsing or wildcard interpretation is performed.
    pub fn try_new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        let valid = if let Some((name, tail)) = value.split_once('(') {
            valid_tool_name(name)
                && tail.strip_suffix(')').is_some_and(|scope| {
                    !scope.trim().is_empty()
                        && scope.chars().all(|c| {
                            !c.is_control()
                                && (!c.is_whitespace() || c == ' ')
                                && c != '('
                                && c != ')'
                        })
                })
        } else {
            valid_tool_name(&value)
        };
        if value.len() > 1024 || !valid {
            return Err(Error::Invalid("skill allowed-tools selector".into()));
        }
        Ok(Self(value))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The base name is only for checking availability, never for granting access.
    pub fn tool_name(&self) -> &str {
        self.0.split_once('(').map_or(&self.0, |(name, _)| name)
    }

    pub fn scope(&self) -> Option<&str> {
        self.0
            .split_once('(')
            .map(|(_, tail)| &tail[..tail.len() - 1])
    }

    /// Parse a space-separated declaration, preserving spaces inside a scope.
    /// The entire list is checked before any result is returned; max 24000 bytes.
    pub fn parse_list(value: &str) -> Result<Vec<Self>> {
        if value.len() > 24_000 {
            return Err(Error::Invalid("skill allowed-tools list too large".into()));
        }
        let mut result = Vec::new();
        let mut start = 0;
        let mut scoped = false;
        for (offset, c) in value.char_indices() {
            match c {
                '(' if !scoped => scoped = true,
                ')' if scoped => scoped = false,
                '(' | ')' => return Err(Error::Invalid("skill allowed-tools scope".into())),
                c if c.is_whitespace() && !scoped => {
                    if start < offset {
                        result.push(Self::try_new(&value[start..offset])?);
                    }
                    start = offset + c.len_utf8();
                }
                _ => {}
            }
        }
        if start < value.len() {
            result.push(Self::try_new(&value[start..])?);
        }
        Ok(result)
    }
}

impl<'de> Deserialize<'de> for SkillToolSelector {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        Self::try_new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}
