use super::RunState;
use crate::{
    MAX_TOOL_ARGUMENT_BYTES, Message, MessageData, PendingVerification, ToolCall, ToolResult,
    ToolSpec, bind_with_reference_budget, check_bound_value, validate_arguments, visit_bindings,
};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum VerificationIssue {
    MissingValue,
    InvalidRead,
    Unavailable,
    InvalidExpectation,
    Mismatch,
}

impl RunState {
    // Importing a checkpoint can reset the store revision while retaining
    // earlier reads. Keep the usual ID unless a call already owns it.
    pub(super) fn available_verification_id(&self, base: String) -> String {
        let used: BTreeSet<_> = self
            .reserved_call_ids()
            .filter_map(|id| id.strip_prefix(&base))
            .collect();
        // Try the base and at most one numbered alternative per collision.
        let mut suffix = String::new();
        for n in 1..=used.len() {
            if !used.contains(suffix.as_str()) {
                break;
            }
            suffix = format!("-{n}");
        }
        base + &suffix
    }

    // Only report observations from this run. Collapse duplicate causes without
    // exposing call IDs, pointer paths, receipts or tool-generated error text.
    pub(super) fn append_verification_status(
        &self,
        messages: &mut Vec<Message>,
    ) -> crate::Result<()> {
        if self.verification_issues.is_empty() {
            return Ok(());
        }
        let mut text = String::from("Verification status: ");
        for issue in self.verification_issues.values().collect::<BTreeSet<_>>() {
            text.push_str(match issue {
                VerificationIssue::MissingValue => "Missing saved value required for a check. ",
                VerificationIssue::InvalidRead => {
                    "A required read could not be constructed within the schema or limits. "
                }
                VerificationIssue::Unavailable => "No usable read result for a check. ",
                VerificationIssue::InvalidExpectation => {
                    "An expected value could not be resolved within limits. "
                }
                VerificationIssue::Mismatch => "A read result did not match the expected state. ",
            });
        }
        text.push_str(
            "The change may have taken effect. Do not repeat it or claim verified success.",
        );
        messages.push(Message::try_new(MessageData::User { text })?);
        Ok(())
    }
}

// Check borrowed targets without constructing all expected values at once.
// Each assertion has the same independent reference budget as in compare().
fn check_references(
    pending: &PendingVerification,
    template: &serde_json::Value,
    bytes: usize,
    limit_issue: VerificationIssue,
) -> Result<(), VerificationIssue> {
    let mut remaining = Some(bytes);
    visit_bindings(template, 0, &mut |key, pointer, depth| {
        let source = match key {
            "$args" => Some(&pending.arguments),
            "$result" => pending.result.as_ref(),
            _ => None,
        };
        let bound = source
            .and_then(|v| v.pointer(pointer.as_str()?))
            .ok_or(VerificationIssue::MissingValue)?;
        check_bound_value(bound, depth, &mut remaining).map_err(|_| limit_issue)
    })
}

pub(super) fn prepare(
    pending: &PendingVerification,
    spec: &ToolSpec,
    allocate_id: impl FnOnce() -> String,
    bytes: usize,
) -> Result<ToolCall, VerificationIssue> {
    // A read cannot recover missing fields in the saved write. Leave the
    // obligation pending and let other checks use the budget.
    let rule = &pending.verification;
    for template in rule.expected.values() {
        check_references(
            pending,
            template,
            bytes,
            VerificationIssue::InvalidExpectation,
        )?;
    }
    let Ok(arguments) = bind_with_reference_budget(
        &rule.arguments,
        &pending.arguments,
        pending.result.as_ref(),
        MAX_TOOL_ARGUMENT_BYTES,
    ) else {
        // Distinguish missing input from an invalid read only on failure.
        check_references(
            pending,
            &rule.arguments,
            MAX_TOOL_ARGUMENT_BYTES,
            VerificationIssue::InvalidRead,
        )?;
        return Err(VerificationIssue::InvalidRead);
    };
    let call = ToolCall::try_call(&allocate_id(), &spec.name, arguments)
        .map_err(|_| VerificationIssue::InvalidRead)?;
    validate_arguments(spec, &call.arguments).map_err(|_| VerificationIssue::InvalidRead)?;
    Ok(call)
}

pub(super) fn compare(
    pending: &PendingVerification,
    result: &ToolResult,
    bytes: usize,
) -> Result<(), VerificationIssue> {
    let data = result
        .verification_data(bytes)
        .ok_or(VerificationIssue::Unavailable)?;
    for (pointer, template) in &pending.verification.expected {
        let expected = bind_with_reference_budget(
            template,
            &pending.arguments,
            pending.result.as_ref(),
            bytes,
        )
        .map_err(|_| VerificationIssue::InvalidExpectation)?;
        if data.pointer(pointer) != Some(&expected) {
            return Err(VerificationIssue::Mismatch);
        }
    }
    Ok(())
}
