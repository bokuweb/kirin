//! Contextual demotions adapted from the pinned Hermes guard (see LICENSE.hermes).
use crate::Severity;
use regex::Regex;

pub(super) struct Context {
    quoted: Regex,
    deny: Regex,
    action: Regex,
    container: Regex,
    fence: Regex,
}
pub(super) struct Lines {
    pub docstrings: Vec<bool>,
    pub owners: Vec<usize>,
    pub traversal: Vec<String>,
}
impl Context {
    pub fn try_new() -> Result<Self, String> {
        let compile = |s| Regex::new(s).map_err(|_| "skill scan context regex".to_owned());
        Ok(Self {
            quoted: compile(r#"'[^'\n]*'|"[^"\n]*""#)?,
            deny: compile(
                r"(?i)^\s*(?:(?:const|let|var|export)\s+)?[\w.\-]*(?:deny|black|block|skip|exclu|ignor|forbid|refus|reject|never|unsafe|sensitive|secret_?file|redact)[\w.\-]*\s*(?::[^=]*?)?(?:=|:\s*(?:$|[\[({]))",
            )?,
            action: compile(
                r"(?i)\b(?:cat|less|more|head|tail|cp|mv|rm|scp|rsync|curl|wget|tee|chmod|chown|ssh|sudo|install|source|eval|exec|system|popen|run|check_output|copyfile|copy2|sendfile)\b|\.(?:read|write|open|unlink|copy|append)\w*\s*\(|\bopen\s*\(|readFileSync|writeFileSync|appendFileSync|>>",
            )?,
            container: compile(r"^(?: {0,3}(?:>|(?:[-*+]|\d{1,9}[.)]) {1,4}))+")?,
            fence: compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")?,
        })
    }
    pub fn lines(&self, lines: &[&str], suffix: &str) -> Lines {
        let mut docstrings = Vec::new();
        let mut owners = Vec::new();
        let mut traversal = Vec::new();
        let (mut inside, mut depth, mut owner, mut continued) = (false, 0isize, 0, false);
        let mut fence: Option<(u8, usize)> = None;
        for (index, line) in lines.iter().enumerate() {
            // Triple-quoted prose only exempts Python. In instruction documents
            // these delimiters do not stop text from reaching the model.
            let count = if suffix == "py" {
                line.matches("\"\"\"").count() + line.matches("'''").count()
            } else {
                0
            };
            let was_inside = inside;
            inside ^= count % 2 == 1;
            docstrings.push(was_inside || inside || count > 0);
            if depth <= 0 && !continued {
                owner = index;
            }
            owners.push(owner);
            let bare = self.quoted.replace_all(line, "");
            depth = (depth + bare.chars().filter(|c| "([{".contains(*c)).count() as isize
                - bare.chars().filter(|c| ")]}".contains(*c)).count() as isize)
                .max(0);
            continued = line.trim_end().ends_with('\\');
            if suffix != "md" {
                traversal.push((*line).into());
                continue;
            }
            let stripped = self.container.replace(line, "");
            let captures = self.fence.captures(&stripped);
            if let Some((marker, length)) = fence {
                if let Some(ref c) = captures
                    && c[1].as_bytes()[0] == marker
                    && c[1].len() >= length
                    && c[2].trim().is_empty()
                {
                    fence = None;
                }
                traversal.push((*line).into());
            } else if let Some(c) =
                captures.filter(|c| c[1].starts_with('~') || !c[2].contains('`'))
            {
                fence = Some((c[1].as_bytes()[0], c[1].len()));
                traversal.push((*line).into());
            } else if line.starts_with('\t') || line.starts_with("    ") {
                traversal.push((*line).into());
            } else {
                traversal.push(mask_links(line));
            }
        }
        Lines {
            docstrings,
            owners,
            traversal,
        }
    }
    pub fn demote(
        &self,
        id: &str,
        severity: Severity,
        description: &str,
        line: &str,
        owner: &str,
        suffix: &str,
    ) -> (Severity, String) {
        if !matches!(
            id,
            "ssh_dir_access"
                | "aws_dir_access"
                | "gpg_dir_access"
                | "kube_dir_access"
                | "docker_dir_access"
                | "ssh_backdoor"
                | "system_passwd_access"
        ) {
            return (severity, description.into());
        }
        let prefixes: &[&str] = match suffix {
            "py" | "sh" | "bash" | "rb" | "pl" | "r" | "jl" | "yaml" | "yml" | "toml" | "conf" => {
                &["#"]
            }
            "cfg" | "ini" => &["#", ";"],
            "js" | "ts" => &["//"],
            "php" => &["//", "#"],
            _ => &[],
        };
        if prefixes.iter().any(|p| line.trim_start().starts_with(p)) {
            return (
                Severity::Low,
                format!("{description} (in a comment; informational)"),
            );
        }
        if self.deny.is_match(owner) && !self.action.is_match(line) {
            return (
                Severity::High,
                format!("{description} (in a denylist literal; confirm before installing)"),
            );
        }
        (severity, description.into())
    }
}
fn mask_links(line: &str) -> String {
    let mut bytes = line.as_bytes().to_vec();
    let mut search = 0;
    while let Some(start) = line[search..].find("](").map(|s| search + s) {
        let (mut depth, mut escaped, mut end) = (1, false, None);
        for (offset, c) in line[start + 2..].char_indices() {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth -= 1;
                if depth == 0 {
                    end = Some(start + 2 + offset);
                    break;
                }
            }
        }
        let Some(end) = end else {
            break;
        };
        bytes[start + 2..end].fill(b' ');
        search = end + 1;
    }
    // Only whole UTF-8 characters inside balanced destinations were replaced.
    String::from_utf8(bytes).expect("mask preserves UTF-8")
}
