use kirin_core::{Error, Result, digest};

/// A validated local namespace and original wire name with a stable model name.
/// Clean `namespace__tool` names are preserved. Lossy names are limited to 64
/// ASCII characters and qualified by a 12-hex SHA-256 hash of the identity pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpToolIdentity {
    namespace: String,
    raw_name: String,
    public_name: String,
}
impl McpToolIdentity {
    pub fn try_new(namespace: impl Into<String>, raw_name: impl Into<String>) -> Result<Self> {
        let namespace = namespace.into();
        let raw_name = raw_name.into();
        validate_namespace(&namespace)?;
        if raw_name.is_empty() || raw_name.len() > 8192 {
            return Err(Error::Invalid("MCP raw tool name".into()));
        }
        let joined = format!("{namespace}__{raw_name}");
        let normalized: String = joined
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let public_name = if normalized == joined && normalized.len() <= 64 {
            normalized
        } else {
            // JSON framing keeps the pair unambiguous even when raw names
            // contain separators or NUL. Never recover a wire name by parsing it.
            let hash = digest(serde_json::to_vec(&(&namespace, &raw_name))?);
            format!(
                "{}_{}",
                &normalized[..normalized.len().min(51)],
                &hash[..12]
            )
        };
        Ok(Self {
            namespace,
            raw_name,
            public_name,
        })
    }
    pub fn namespace(&self) -> &str {
        &self.namespace
    }
    pub fn raw_name(&self) -> &str {
        &self.raw_name
    }
    pub fn public_name(&self) -> &str {
        &self.public_name
    }
}

pub(super) fn validate_namespace(namespace: &str) -> Result<()> {
    if namespace.trim().is_empty()
        || namespace.len() > 256
        || namespace
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err(Error::Invalid("MCP namespace".into()));
    }
    Ok(())
}
