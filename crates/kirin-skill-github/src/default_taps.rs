//! Discovery directories from Hermes dc0fe3e476a06cfa9c0cb289f3604b0f80bc2734.
//! Inclusion conveys no trust and does not bypass package review/admission.
use super::*;

impl GitHubTap {
    /// Construct the 24 bundled default-branch taps, validating every address and label.
    /// Order is stable within this release; all revisions resolve during each search.
    pub fn try_defaults() -> Result<Vec<Self>> {
        let base = [
            ("openai/skills", "skills/.curated", None),
            ("openai/skills", "skills/.system", None),
            ("anthropics/skills", "skills", None),
            ("huggingface/skills", "skills", None),
            ("nvidia/skills", "skills", None),
            ("garrytan/gstack", "", None),
            (
                "k-dense-ai/scientific-agent-skills",
                "skills",
                Some("science"),
            ),
        ];
        let mut taps = base
            .into_iter()
            .map(|(repository, path, bucket)| {
                Self::try_new_ref(
                    GitHubSkillRef::try_new(repository, path, None)?,
                    bucket.map(str::to_owned),
                )
            })
            .collect::<Result<Vec<_>>>()?;
        for category in [
            "biology",
            "chemistry",
            "cloud-compute",
            "coding",
            "data-engineering",
            "databases",
            "document-parsing",
            "llm-tools",
            "ml-inference",
            "ml-training",
            "other",
            "physics",
            "quantum",
            "research",
            "scholar-evaluation",
            "visualization",
            "writing",
        ] {
            taps.push(Self::try_new_ref(
                GitHubSkillRef::try_new(
                    "synthetic-sciences/openscience",
                    format!("backend/cli/skills/{category}"),
                    None,
                )?,
                Some("science".into()),
            )?);
        }
        Ok(taps)
    }
}

impl GitHubSearch {
    /// Search bundled defaults followed by up to eight extra taps, preserving order.
    /// The existing total limit of 32 taps applies before provider filtering or I/O.
    pub fn try_with_defaults(
        extra_taps: Vec<GitHubTap>,
        query: SkillQuery,
        provider: Option<String>,
    ) -> Result<Self> {
        if extra_taps.len() > 8 {
            return Err(Error::Invalid("GitHub tap search configuration".into()));
        }
        let mut taps = GitHubTap::try_defaults()?;
        taps.extend(extra_taps);
        Self::try_new(taps, query, provider)
    }
}
