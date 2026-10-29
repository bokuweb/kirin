use crate::*;

pub(crate) fn normalize_description(description: &str) -> String {
    let normalized = description
        .split(crate::skill_commands::ecmascript_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if normalized.encode_utf16().count() <= 500 {
        return normalized;
    }
    // JavaScript counts UTF-16 units. Preserve Unicode scalar validity even
    // when its slice boundary would split a surrogate pair.
    let mut units = 0;
    let mut result: String = normalized
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= 497
        })
        .collect();
    result.push_str("...");
    result
}

impl SkillCatalog {
    /// Model policy filtering and bounded description projection never load bodies.
    pub fn try_from_skills(skills: &[SkillInfo], update: bool) -> Result<Self> {
        let entries = skills
            .iter()
            .filter(|skill| skill.model_invocable)
            .map(|skill| {
                skill.validate()?;
                SkillCatalogEntry::try_new(SkillCatalogEntryData {
                    name: skill.name.clone(),
                    description: normalize_description(&skill.description),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Self::try_new(SkillCatalogData { entries, update })
    }

    pub fn render(&self) -> String {
        let mut lines = vec!["<system-reminder>".to_owned()];
        lines.push(if self.update {
            "The available skill catalog changed. This complete catalog replaces every earlier available-skills list in this session:"
        } else {
            "A skill is a reusable set of task-specific instructions. The following skills are available in this session:"
        }.into());
        lines.extend([String::new(), "<available_skills>".into()]);
        for entry in &self.entries {
            let escaped = entry
                .description
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            lines.push(format!("- `{}`: {escaped}", entry.name));
        }
        lines.extend(["</available_skills>".into(), String::new()]);
        if !self.update {
            lines.push("If the user names a skill, or the task clearly matches a skill's description, call the `activate_skill` tool with the exact skill name before taking task actions. Load all applicable skills, then follow their full instructions. This catalog contains summaries only; do not infer or follow a skill's instructions until it has been loaded.".into());
        } else if self.entries.is_empty() {
            lines.push("No skills are currently available through the `activate_skill` tool. Do not use names from earlier skill catalogs.".into());
        } else {
            lines.push("Use only names in this replacement catalog. If the user names a listed skill, or the task clearly matches its description, call the `activate_skill` tool with the exact name before acting.".into());
        }
        lines.push("A user may also invoke a skill directly; its active instructions then appear in this conversation's system context. Follow them, and do not call the `activate_skill` tool again for that skill.".into());
        lines.push("</system-reminder>".into());
        lines.join("\n")
    }
}

impl Engine<'_> {
    pub(crate) fn publish_skill_catalog(
        &self,
        checkpoint: &mut CheckpointData,
        loader_visible: bool,
    ) -> Result<bool> {
        let skills = self
            .skills
            .filter(|_| loader_visible)
            .map(|source| source.catalog_for(SkillOrigin::Model))
            .unwrap_or_default();
        if !checkpoint.skill_catalog_published && skills.is_empty() {
            return Ok(false);
        }
        let catalog = SkillCatalog::try_from_skills(&skills, checkpoint.skill_catalog_published)?;
        if checkpoint
            .messages
            .iter()
            .rev()
            .find_map(|m| match m.as_ref() {
                MessageData::SkillCatalog { catalog } => Some(catalog),
                _ => None,
            })
            .is_some_and(|visible| visible.entries == catalog.entries)
        {
            return Ok(false);
        }
        checkpoint
            .messages
            .push(Message::try_new(MessageData::SkillCatalog { catalog })?);
        checkpoint.skill_catalog_published = true;
        Ok(true)
    }
}
