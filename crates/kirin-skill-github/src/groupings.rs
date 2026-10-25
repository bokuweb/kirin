//! Checked repository-root skills.sh.json category labels. No executable content.
use super::*;

pub(super) fn parse(bytes: &[u8]) -> Result<BTreeMap<String, String>> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Integrity)?;
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Ok(BTreeMap::new());
    };
    let mut mapping = BTreeMap::new();
    let Some(groups) = value.get("groupings").and_then(serde_json::Value::as_array) else {
        return Ok(mapping);
    };
    for group in groups {
        let Some(title) = group.get("title").and_then(serde_json::Value::as_str) else {
            continue;
        };
        let Some(members) = group.get("skills").and_then(serde_json::Value::as_array) else {
            continue;
        };
        // Empty titles still occupy their key, matching first-group-wins semantics;
        // the catalog then falls back to the directory name or configured bucket.
        if !title.is_empty() && !super::taps::valid_label(title) {
            return Err(Error::Integrity);
        }
        for member in members
            .iter()
            .filter_map(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if member.len() > 1024 || member.chars().any(char::is_control) {
                return Err(Error::Integrity);
            }
            mapping
                .entry(member.to_owned())
                .or_insert_with(|| title.to_owned());
            if mapping.len() > 4096 {
                return Err(Error::Integrity);
            }
        }
    }
    Ok(mapping)
}
