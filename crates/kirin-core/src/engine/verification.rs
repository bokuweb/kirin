use super::RunState;
use crate::{
    MAX_TOOL_ARGUMENT_BYTES, Message, MessageData, PendingVerification, ToolCall, ToolResult,
    ToolSpec, bind_with_reference_budget, validate_arguments,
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

pub(super) fn prepare(
    pending: &PendingVerification,
    spec: &ToolSpec,
    id: &str,
) -> Result<ToolCall, VerificationIssue> {
    // A read cannot recover missing fields in the saved write. Leave the
    // obligation pending and let other checks use the budget.
    let rule = &pending.verification;
    if !rule
        .expected
        .values()
        .all(|v| pending.bindings_available(v))
    {
        return Err(VerificationIssue::MissingValue);
    }
    let arguments = bind_with_reference_budget(
        &rule.arguments,
        &pending.arguments,
        pending.result.as_ref(),
        MAX_TOOL_ARGUMENT_BYTES,
    )
    .map_err(|_| {
        if pending.bindings_available(&rule.arguments) {
            VerificationIssue::InvalidRead
        } else {
            VerificationIssue::MissingValue
        }
    })?;
    let call = ToolCall::try_call(id, &spec.name, arguments)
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
