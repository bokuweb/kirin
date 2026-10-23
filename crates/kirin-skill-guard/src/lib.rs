//! Bounded static skill scanning and host-selected installation policy.
//!
//! Scan reports are observations, never deserializable installation authority.
//! `review` rescans the exact digest-approved package before releasing it to a store.
mod context;

use fancy_regex::RegexBuilder;
use kirin_core::{Error, Result};
use kirin_skill_store::{ReviewedPackage, SkillPackage};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};

pub const SCANNER_VERSION: &str = "kirin-guard-v1-hermes-v10";
const MAX_FINDINGS: usize = 4096;
const MAX_LINES: usize = 20_000;
const MAX_LINE_BYTES: usize = 32_768;
const MAX_CHECKS: usize = 2_000_000;

/// Host-selected policy, never inferred from a package's self-declared origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrustLevel {
    Builtin,
    Trusted,
    Community,
    AgentCreated,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Safe,
    Caution,
    Dangerous,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Allow,
    Block,
    Ask,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Critical,
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pattern_id: String,
    severity: Severity,
    category: String,
    file: String,
    line: usize,
    #[serde(rename = "match")]
    matched: String,
    description: String,
}
impl Finding {
    pub fn pattern_id(&self) -> &str {
        &self.pattern_id
    }
    pub fn severity(&self) -> Severity {
        self.severity
    }
    pub fn file(&self) -> &str {
        &self.file
    }
    /// One-based text line; zero denotes a structural finding.
    pub fn line(&self) -> usize {
        self.line
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanReport {
    scanner_version: &'static str,
    package_digest: String,
    skill_name: String,
    trust_level: TrustLevel,
    verdict: Verdict,
    findings: Vec<Finding>,
}
impl ScanReport {
    pub fn package_digest(&self) -> &str {
        &self.package_digest
    }
    pub fn trust_level(&self) -> TrustLevel {
        self.trust_level
    }
    pub fn verdict(&self) -> Verdict {
        self.verdict
    }
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }
    pub fn decision(&self, force: bool) -> Decision {
        use {Decision::*, TrustLevel::*, Verdict::*};
        match (self.trust_level, self.verdict, force) {
            (Builtin, _, _) | (_, Safe, _) | (Trusted | AgentCreated, Caution, _) => Allow,
            (Community, Caution, true) | (AgentCreated, Dangerous, true) => Allow,
            (AgentCreated, Dangerous, false) => Ask,
            _ => Block,
        }
    }
}

struct Rule {
    expression: fancy_regex::Regex,
    id: String,
    severity: Severity,
    category: String,
    description: String,
}
struct Rules {
    patterns: Vec<Rule>,
    context: context::Context,
}
impl Rules {
    fn try_new() -> std::result::Result<Self, String> {
        let raw: Vec<(String, String, Severity, String, String)> =
            serde_json::from_str(include_str!("patterns.json"))
                .map_err(|_| "skill scan rules encoding")?;
        if raw.len() != 134 {
            return Err("skill scan rules count".into());
        }
        let patterns = raw
            .into_iter()
            .map(|(pattern, id, severity, category, description)| {
                if id.is_empty() || category.is_empty() || description.is_empty() {
                    return Err("skill scan rules metadata".into());
                }
                let expression = RegexBuilder::new(&pattern)
                    .case_insensitive(true)
                    .backtrack_limit(100_000)
                    .build()
                    .map_err(|e| format!("skill scan rule {id}: {e}"))?;
                Ok(Rule {
                    expression,
                    id,
                    severity,
                    category,
                    description,
                })
            })
            .collect::<std::result::Result<_, String>>()?;
        Ok(Self {
            patterns,
            context: context::Context::try_new()?,
        })
    }
}
/// An immutable validated ruleset. Construction validates every embedded rule.
pub struct SkillGuard {
    trust: TrustLevel,
    rules: Arc<Rules>,
}
impl SkillGuard {
    pub fn try_new(trust: TrustLevel) -> Result<Self> {
        static RULES: OnceLock<std::result::Result<Arc<Rules>, String>> = OnceLock::new();
        let rules = RULES
            .get_or_init(|| Rules::try_new().map(Arc::new))
            .as_ref()
            .map_err(|e| Error::Invalid(e.clone()))?
            .clone();
        Ok(Self { trust, rules })
    }
    /// No files are executed, ignored, or fetched. Limits/errors reject the scan.
    pub fn scan(&self, package: &SkillPackage) -> Result<ScanReport> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut findings = Vec::new();
        let mut checks = 0;
        let mut total_lines = 0;
        if package.files().len() > 50 {
            push(
                &mut findings,
                Finding {
                    pattern_id: "too_many_files".into(),
                    severity: Severity::Medium,
                    category: "structural".into(),
                    file: "(directory)".into(),
                    line: 0,
                    matched: format!("{} files", package.files().len()),
                    description: "skill has more than 50 files".into(),
                },
            )?;
        }
        for (path, bytes) in package.files() {
            let suffix = Path::new(path)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let binary = matches!(
                suffix.as_str(),
                "exe"
                    | "dll"
                    | "so"
                    | "dylib"
                    | "bin"
                    | "dat"
                    | "com"
                    | "msi"
                    | "dmg"
                    | "app"
                    | "deb"
                    | "rpm"
            );
            for (condition, id, severity, description) in [
                (
                    bytes.len() > 256 * 1024,
                    "oversized_file",
                    Severity::Medium,
                    "file exceeds 256KB",
                ),
                (
                    binary,
                    "binary_file",
                    Severity::Critical,
                    "binary/executable file should not be in a skill",
                ),
            ] {
                if condition {
                    push(
                        &mut findings,
                        Finding {
                            pattern_id: id.into(),
                            severity,
                            category: "structural".into(),
                            file: path.clone(),
                            line: 0,
                            matched: format!("{} bytes", bytes.len()),
                            description: description.into(),
                        },
                    )?;
                }
            }
            let text = match std::str::from_utf8(bytes) {
                Ok(text) => text.strip_prefix('\u{feff}').unwrap_or(text),
                Err(_) if scannable(&suffix) || path.ends_with("SKILL.md") => {
                    return Err(Error::Invalid("skill scan text encoding".into()));
                }
                Err(_) => {
                    if !binary {
                        push(
                            &mut findings,
                            Finding {
                                pattern_id: "unscanned_binary".into(),
                                severity: Severity::High,
                                category: "structural".into(),
                                file: path.clone(),
                                line: 0,
                                matched: "non-UTF-8 bytes".into(),
                                description: "opaque content requires review".into(),
                            },
                        )?;
                    }
                    continue;
                }
            };
            let lines = text_lines(text);
            total_lines += lines.len();
            if total_lines > MAX_LINES || lines.iter().any(|l| l.len() > MAX_LINE_BYTES) {
                return Err(limit());
            }
            let ctx = self.rules.context.lines(&lines, &suffix);
            for (index, line) in lines.iter().enumerate() {
                if Instant::now() >= deadline {
                    return Err(limit());
                }
                for rule in &self.rules.patterns {
                    checks += 1;
                    if checks > MAX_CHECKS {
                        return Err(limit());
                    }
                    if ctx.docstrings[index] {
                        continue;
                    }
                    let scan_line: &str =
                        if matches!(rule.id.as_str(), "path_traversal" | "path_traversal_deep") {
                            &ctx.traversal[index]
                        } else {
                            line
                        };
                    let matched = rule
                        .expression
                        .is_match(scan_line)
                        .map_err(|_| Error::Invalid("skill scan regex resource limit".into()))?;
                    if !matched {
                        continue;
                    }
                    let (mut severity, mut description) = self.rules.context.demote(
                        &rule.id,
                        rule.severity,
                        &rule.description,
                        line,
                        lines[ctx.owners[index]],
                        &suffix,
                    );
                    if self.trust == TrustLevel::Community
                        && suffix == "md"
                        && matches!(rule.id.as_str(), "sudo_usage" | "bind_all_interfaces")
                        && matches!(severity, Severity::Critical | Severity::High)
                    {
                        severity = Severity::Medium;
                        description.push_str(" (not executed on install; informational)");
                    }
                    let trimmed = line.trim();
                    let preview = if trimmed.chars().count() > 120 {
                        trimmed.chars().take(117).collect::<String>() + "..."
                    } else {
                        trimmed.into()
                    };
                    push(
                        &mut findings,
                        Finding {
                            pattern_id: rule.id.clone(),
                            severity,
                            category: rule.category.clone(),
                            file: path.clone(),
                            line: index + 1,
                            matched: preview,
                            description,
                        },
                    )?;
                }
                if let Some(c) = line.chars().find(|c| invisible(*c)) {
                    push(
                        &mut findings,
                        Finding {
                            pattern_id: "invisible_unicode".into(),
                            severity: Severity::High,
                            category: "injection".into(),
                            file: path.clone(),
                            line: index + 1,
                            matched: format!("U+{:04X}", c as u32),
                            description:
                                "invisible unicode character (possible text hiding/injection)"
                                    .into(),
                        },
                    )?;
                }
            }
        }
        if Instant::now() >= deadline {
            return Err(limit());
        }
        let verdict = if findings.iter().any(|f| f.severity == Severity::Critical) {
            Verdict::Dangerous
        } else if findings.iter().any(|f| f.severity == Severity::High) {
            Verdict::Caution
        } else {
            Verdict::Safe
        };
        Ok(ScanReport {
            scanner_version: SCANNER_VERSION,
            package_digest: package.digest(),
            skill_name: package.name().into(),
            trust_level: self.trust,
            verdict,
            findings,
        })
    }
    /// Verify the host's approval and rescan these exact bytes. No report/cache input
    /// can substitute for a fresh scan, and rejection never opens the store.
    pub fn review(
        &self,
        package: SkillPackage,
        approved_digest: &str,
        force: bool,
    ) -> Result<ReviewedPackage> {
        let reviewed = ReviewedPackage::try_new(package, approved_digest)?;
        let report = self.scan(reviewed.package())?;
        if report.decision(force) != Decision::Allow {
            return Err(Error::Invalid(format!(
                "skill scan {:?}: installation blocked; inspect with skills scan{}",
                report.verdict,
                if report.verdict == Verdict::Dangerous && self.trust != TrustLevel::AgentCreated {
                    "; --force cannot override dangerous content"
                } else {
                    "; --force permits an explicit override after review"
                }
            )));
        }
        Ok(reviewed)
    }
}
fn limit() -> Error {
    Error::Invalid("skill scan resource limit".into())
}
// Recognize CRLF as a single boundary and conservatively split Unicode separators.
// Otherwise a preceding comment can hide the following command on CR/Unicode lines.
fn text_lines(text: &str) -> Vec<&str> {
    let boundary = |c| {
        matches!(
            c,
            '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'
                ..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        )
    };
    let mut previous_cr = false;
    text.split_inclusive(boundary)
        .filter_map(|part| {
            let skip = previous_cr && part == "\n";
            previous_cr = part.ends_with('\r');
            let end = part
                .char_indices()
                .next_back()
                .filter(|(_, c)| boundary(*c))
                .map_or(part.len(), |(offset, _)| offset);
            (!skip).then_some(&part[..end])
        })
        .collect()
}
fn push(findings: &mut Vec<Finding>, finding: Finding) -> Result<()> {
    if findings.len() >= MAX_FINDINGS {
        return Err(limit());
    }
    findings.push(finding);
    Ok(())
}
fn scannable(suffix: &str) -> bool {
    matches!(
        suffix,
        "md" | "txt"
            | "py"
            | "sh"
            | "bash"
            | "js"
            | "ts"
            | "rb"
            | "yaml"
            | "yml"
            | "json"
            | "toml"
            | "cfg"
            | "ini"
            | "conf"
            | "html"
            | "css"
            | "xml"
            | "tex"
            | "r"
            | "jl"
            | "pl"
            | "php"
    )
}
fn invisible(c: char) -> bool {
    matches!(
        c,
        '\u{200b}'
            | '\u{200c}'
            | '\u{200d}'
            | '\u{2060}'
            | '\u{2062}'
            | '\u{2063}'
            | '\u{2064}'
            | '\u{feff}'
            | '\u{202a}'
            | '\u{202b}'
            | '\u{202c}'
            | '\u{202d}'
            | '\u{202e}'
            | '\u{2066}'
            | '\u{2067}'
            | '\u{2068}'
            | '\u{2069}'
    )
}
