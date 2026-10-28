use super::*;
use percent_encoding::percent_decode_str;
use regex::Regex;

fn expression(pattern: &str) -> Result<Regex> {
    Regex::new(pattern).map_err(|_| Error::Integrity)
}
fn path_part(input: &str) -> (&str, &str) {
    let without_fragment = input.split('#').next().unwrap_or("");
    without_fragment
        .split_once('?')
        .unwrap_or((without_fragment, ""))
}
fn decode(input: &str) -> Result<String> {
    percent_decode_str(input)
        .decode_utf8()
        .map(|s| s.into_owned())
        .map_err(|_| Error::Invalid("support path encoding".into()))
}
fn concrete_query(query: &str, flag: &Regex) -> bool {
    query.split('&').all(|part| {
        part.split_once('=').is_some_and(|(key, _)| !key.is_empty()) || flag.is_match(part)
    })
}
fn normalize(input: &str) -> Result<String> {
    let normalized = input.trim().replace('\\', "/");
    if normalized.starts_with('/')
        || normalized
            .split('/')
            .any(|part| part == ".." || part.contains(':'))
    {
        return Err(Error::Invalid("support path traversal".into()));
    }
    let path = normalized
        .split('/')
        .filter(|part| !part.is_empty() && *part != ".")
        .collect::<Vec<_>>()
        .join("/");
    SkillPackage::check_path(&path)?;
    Ok(path)
}

/// Exact references only: prose globs/placeholders and external links are not downloads.
pub(super) fn paths(text: &str) -> Result<Vec<String>> {
    let normalized = text.replace('\\', "/");
    if expression(
        r#"(?:references|templates|scripts|assets|examples)/(?:[^\s)`"'<>]*/)?\.\.(?:/|$)"#,
    )?
    .is_match(&normalized)
    {
        return Err(Error::Invalid("support path traversal".into()));
    }
    let local = expression(
        r#"(?m)(?:\]\(|`|(?:^|[\s"']))((?:references|templates|scripts|assets|examples)/[^\s)`"'<>]+)"#,
    )?;
    let same_dir = expression(r#"\]\(([^)\s"'<>]+)"#)?;
    let same_name = expression(r"^(?:\./)?[A-Za-z0-9][A-Za-z0-9._-]*$")?;
    let flag = expression(r"^(?:[A-Za-z0-9_~-]|%[0-9A-Fa-f]{2})+$")?;
    let mut paths = BTreeSet::new();
    for capture in local.captures_iter(&normalized) {
        let candidate = capture[1].trim_end_matches(['.', ',', ';', ':']);
        let (path, query) = path_part(candidate);
        let raw = decode(path)?;
        if candidate.ends_with('?')
            || raw.contains(['*', '?', '[', ']'])
            || (!query.is_empty() && !concrete_query(query, &flag))
        {
            continue;
        }
        let path = normalize(&raw)?;
        if !["references", "templates", "scripts", "assets", "examples"]
            .contains(&path.split('/').next().unwrap_or(""))
        {
            continue;
        }
        if path.contains(['*', '?', '<', '>'])
            || !path
                .as_bytes()
                .last()
                .is_some_and(u8::is_ascii_alphanumeric)
        {
            continue;
        }
        paths.insert(path);
    }
    for capture in same_dir.captures_iter(&normalized) {
        let raw = capture[1].trim_end_matches(['.', ',', ';', ':']);
        if raw.contains("://")
            || ["mailto:", "#", "/"]
                .iter()
                .any(|prefix| raw.starts_with(prefix))
        {
            continue;
        }
        // Same-directory links only admit ASCII file names. Invalid UTF-8
        // cannot become one, and an irrelevant link must not sink the skill.
        let Ok(name) = decode(path_part(raw).0) else {
            continue;
        };
        let name = name.strip_prefix("./").unwrap_or(&name);
        if name.is_empty() || name.starts_with("..") {
            continue;
        }
        if name.contains('/')
            || name.eq_ignore_ascii_case("skill.md")
            || !name.trim_start_matches('.').contains('.')
            || !same_name.is_match(name)
        {
            continue;
        }
        paths.insert(normalize(name)?);
    }
    Ok(paths.into_iter().collect())
}
