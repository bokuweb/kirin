//! Committed headless projection. Historical snapshots, never attempt fragments,
//! are the source of message content. Replacements (pruning/compaction) are history.
use super::{InvocationStreamError, InvocationStreamItem, Runtime};
use crate::InvocationData;
use kirin_core::{Checkpoint, Error, Message, MessageData, Result, SessionAdmission, Termination};
use serde_json::{Value, json};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

const STRING_BYTES: usize = 8 * 1024;
const LINE_BYTES: usize = 32 * 1024;

// Track the output boundary, not Error::Io: checkpoint reads can also fail
// with I/O errors and must still produce a terminal error on a healthy writer.
struct DeliveryWriter<W> {
    inner: W,
    failed: bool,
}
impl<W: AsyncWrite + Unpin> AsyncWrite for DeliveryWriter<W> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let result = std::pin::Pin::new(&mut self.inner).poll_write(cx, bytes);
        if matches!(&result, std::task::Poll::Ready(Err(_)))
            || (!bytes.is_empty() && matches!(&result, std::task::Poll::Ready(Ok(0))))
        {
            self.failed = true;
        }
        result
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let result = std::pin::Pin::new(&mut self.inner).poll_flush(cx);
        if matches!(&result, std::task::Poll::Ready(Err(_))) {
            self.failed = true;
        }
        result
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let result = std::pin::Pin::new(&mut self.inner).poll_shutdown(cx);
        if matches!(&result, std::task::Poll::Ready(Err(_))) {
            self.failed = true;
        }
        result
    }
}

struct ProjectedLine(Vec<u8>);
impl ProjectedLine {
    fn try_new(event: Value) -> Result<Self> {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::Invalid("headless record type".into()))?;
        if !matches!(
            kind,
            "session"
                | "status"
                | "text"
                | "thinking"
                | "tool_call"
                | "tool_result"
                | "final"
                | "error"
        ) {
            return Err(Error::Invalid("headless record type".into()));
        }
        let mut bytes = if kind == "final" {
            serde_json::to_vec(&event)?
        } else {
            let mut truncated = false;
            let mut bounded = bound_value(&event, 0, &mut truncated);
            if truncated {
                bounded["truncated"] = true.into();
            }
            let mut bytes = serde_json::to_vec(&bounded)?;
            if bytes.len() >= LINE_BYTES {
                bounded
                    .as_object_mut()
                    .ok_or(Error::Integrity)?
                    .retain(|_, v| !v.is_array() && !v.is_object());
                bounded["truncated"] = true.into();
                bytes = serde_json::to_vec(&bounded)?;
                if bytes.len() >= LINE_BYTES {
                    bytes = serde_json::to_vec(&json!({"type":kind,"truncated":true}))?;
                }
            }
            bytes
        };
        bytes.push(b'\n');
        Ok(Self(bytes))
    }
    async fn write(self, writer: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
        writer.write_all(&self.0).await?;
        writer.flush().await?;
        Ok(())
    }
}
fn bound_string(s: &str, truncated: &mut bool) -> String {
    if s.len() <= STRING_BYTES {
        return s.to_owned();
    }
    *truncated = true;
    let mut end = STRING_BYTES;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_owned()
}
fn bound_value(value: &Value, depth: usize, truncated: &mut bool) -> Value {
    match value {
        Value::String(s) => bound_string(s, truncated).into(),
        Value::Array(_) | Value::Object(_) if depth >= 64 => {
            *truncated = true;
            "[truncated: depth]".into()
        }
        Value::Array(a) => Value::Array(
            a.iter()
                .map(|v| bound_value(v, depth + 1, truncated))
                .collect(),
        ),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| {
                    (
                        bound_string(k, truncated),
                        bound_value(v, depth + 1, truncated),
                    )
                })
                .collect(),
        ),
        v => v.clone(),
    }
}
async fn write(event: Value, writer: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
    ProjectedLine::try_new(event)?.write(writer).await
}
/// Write one bounded, redacted error record. Useful for failures before runtime admission.
pub async fn write_headless_error(
    error: &Error,
    mut writer: impl AsyncWrite + Unpin,
) -> Result<()> {
    let code = match error {
        Error::Invalid(_) | Error::Json(_) => "invalid_request",
        Error::Conflict => "conflict",
        Error::Cancelled => "cancelled",
        Error::Io(_) => "io_error",
        _ => "runtime_error",
    };
    write(json!({"type":"error","code":code}), &mut writer).await
}
impl Runtime {
    /// Flush bounded session/status/committed-message JSON Lines and one lossless
    /// final answer. A final response or explicit tool conclusion is a successful
    /// headless turn; callers should map other terminations to a nonzero exit.
    /// Turn completion does not itself complete an independently tracked task.
    /// Runtime failures write a redacted error instead of final. An I/O failure
    /// may leave a partial line; no further output is attempted. Delivery failure retains
    /// the run owner until settlement, as with `invoke_json_lines`.
    pub async fn invoke_headless_json(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        writer: impl AsyncWrite + Unpin,
    ) -> Result<Termination> {
        self.invoke_headless_admitted(data, cancel, writer, None)
            .await
    }
    pub(crate) async fn invoke_headless_admitted(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        writer: impl AsyncWrite + Unpin,
        admission: Option<SessionAdmission>,
    ) -> Result<Termination> {
        let mut writer = DeliveryWriter {
            inner: writer,
            failed: false,
        };
        let outcome = self.headless(data, cancel, &mut writer, admission).await;
        if let Err(error) = &outcome
            && !writer.failed
        {
            let _ = write_headless_error(error, &mut writer).await;
        }
        outcome
    }
    async fn headless(
        &self,
        data: InvocationData,
        cancel: CancellationToken,
        writer: &mut (impl AsyncWrite + Unpin),
        admission: Option<SessionAdmission>,
    ) -> Result<Termination> {
        let session = data.session.clone();
        let key = self.scope(session.clone())?.key()?;
        let cwd = match &admission {
            Some(admission) => admission.binding.cwd.clone(),
            None => std::env::current_dir()?.to_string_lossy().into_owned(),
        };
        let defer_session = admission.is_some();
        let mut stream = self.try_stream_admitted(data, cancel, true, admission, None)?;
        let mut settled = false;
        let delivery = async {
            let mut session_record = Some(json!({"type":"session","sessionId":session,"cwd":cwd}));
            if !defer_session {
                write(session_record.take().ok_or(Error::Integrity)?, writer).await?;
            }
            while let Some(item) = stream.recv().await {
                match item {
                    InvocationStreamItem::Event { event } => {
                        if let Some(record) = session_record.take() {
                            write(record, writer).await?;
                        }
                        if let Some(lifecycle) = &event.lifecycle {
                            let mut record = serde_json::to_value(lifecycle)?;
                            record["type"] = json!("status");
                            write(record, writer).await?;
                        } else {
                            self.project_revision(&key, event.revision, writer).await?;
                        }
                    }
                    InvocationStreamItem::Result { result } => {
                        settled = true;
                        write(json!({"type":"final","text":result.output}), writer).await?;
                        return Ok(result.termination);
                    }
                    InvocationStreamItem::Error { code } => {
                        settled = code != InvocationStreamError::EventLagged;
                        return Err(match code {
                            InvocationStreamError::Cancelled => Error::Cancelled,
                            InvocationStreamError::EventLagged => Error::Adapter(
                                "headless delivery lagged; inspect saved state".into(),
                            ),
                            InvocationStreamError::RuntimeError => {
                                Error::Adapter("runtime invocation failed".into())
                            }
                        });
                    }
                }
            }
            Err(Error::Integrity)
        }
        .await;
        if !settled {
            stream.rx.close();
            while let Ok(queued) = stream.rx.try_recv() {
                stream
                    .state
                    .bytes
                    .fetch_sub(queued.bytes, std::sync::atomic::Ordering::AcqRel);
            }
            let _ = stream.task.await;
        }
        delivery
    }
    async fn project_revision(
        &self,
        key: &str,
        revision: u64,
        writer: &mut (impl AsyncWrite + Unpin),
    ) -> Result<()> {
        let previous_revision = revision.checked_sub(1).ok_or(Error::Integrity)?;
        let current = self.inner.store.load_revision(key, revision).await?;
        let previous = if previous_revision == 0 {
            Checkpoint::default()
        } else {
            self.inner
                .store
                .load_revision(key, previous_revision)
                .await?
        };
        if current.revision != revision || previous.revision != previous_revision {
            return Err(Error::Integrity);
        }
        write(
            json!({"type":"status","phase":"checkpoint_committed","revision":revision}),
            writer,
        )
        .await?;
        // Every engine append is committed separately from history replacement.
        // A rewritten prefix (pruning or compaction) is never a new message.
        if current.messages.starts_with(&previous.messages) {
            for message in &current.messages[previous.messages.len()..] {
                project_message(message, writer).await?;
            }
        }
        Ok(())
    }
}
async fn project_message(message: &Message, writer: &mut (impl AsyncWrite + Unpin)) -> Result<()> {
    match message.as_ref() {
        MessageData::Assistant {
            text,
            reasoning,
            calls,
            ..
        } => {
            if let Some(reasoning) = reasoning {
                write(json!({"type":"thinking","text":reasoning.text}), writer).await?;
            }
            if !text.is_empty() {
                write(json!({"type":"text","text":text}), writer).await?;
            }
            for call in calls {
                write(json!({"type":"tool_call","callId":call.id,"tool":call.name,"input":call.arguments}),writer).await?;
            }
        }
        MessageData::Tool {
            call_id, result, ..
        } => {
            let text = result
                .content
                .iter()
                .filter(|v| v.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|v| v.get("text").and_then(Value::as_str))
                .collect::<String>();
            write(json!({"type":"tool_result","callId":call_id,"status":if result.is_error {"error"} else {"completed"},"result":text}),writer).await?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirin_core::{ModelReasoning, ModelReasoningData, ToolCall, ToolResult, ToolResultData};
    use proptest::prelude::*;

    #[test]
    fn pinned_deepseek_bounds_fixtures() {
        let cases: Vec<Value> = serde_json::from_str(include_str!(
            "../../tests/fixtures/deepseek_headless_bounds.json"
        ))
        .unwrap();
        for case in cases {
            let line = ProjectedLine::try_new(case["event"].clone()).unwrap();
            assert!(line.0.len() <= LINE_BYTES, "{}", case["name"]);
            assert_eq!(
                serde_json::from_slice::<Value>(&line.0).unwrap(),
                case["expected"],
                "{}",
                case["name"]
            );
        }
    }
    #[tokio::test]
    async fn committed_blocks_preserve_order_and_canonical_tool_text() {
        let mut bytes = vec![];
        project_message(
            &Message::try_new(MessageData::Assistant {
                replay: None,
                text: "answer".into(),
                reasoning: Some(
                    ModelReasoning::try_new(ModelReasoningData {
                        text: "reason".into(),
                    })
                    .unwrap(),
                ),
                calls: vec![ToolCall::try_call("c", "lookup", json!({"q":"query"})).unwrap()],
            })
            .expect("valid message"),
            &mut bytes,
        )
        .await
        .unwrap();
        for error in [false, true] {
            project_message(&Message::try_new(MessageData::Tool {
                call_id:"c".into(),
                read_only:true,
                result: ToolResult::try_new(ToolResultData {
                    content:vec![json!({"type":"text","text":"first"}),json!({"type":"resource_link","uri":"https://example.test","name":"resource"}),json!({"type":"text","text":"second"})],
                    structured_content:Some(json!({"secret":"structured"})),
                    value:None,
                    meta:None,
                    model_text:Some("alternative".into()),
                    additional_contexts:vec![],concludes_turn:false,
                    is_error:error,
                }).unwrap(),
            }).expect("valid message"), &mut bytes).await.unwrap();
        }
        let lines: Vec<Value> = bytes
            .split(|b| *b == b'\n')
            .filter(|v| !v.is_empty())
            .map(|v| serde_json::from_slice(v).unwrap())
            .collect();
        assert_eq!(
            lines,
            vec![
                json!({"type":"thinking","text":"reason"}),
                json!({"type":"text","text":"answer"}),
                json!({"type":"tool_call","callId":"c","tool":"lookup","input":{"q":"query"}}),
                json!({"type":"tool_result","callId":"c","status":"completed","result":"firstsecond"}),
                json!({"type":"tool_result","callId":"c","status":"error","result":"firstsecond"}),
            ]
        );
    }
    #[test]
    fn final_is_lossless_and_real_replacement_character_is_preserved() {
        let text = "😺\n\0".repeat(12_000);
        let line = ProjectedLine::try_new(json!({"type":"final","text":text})).unwrap();
        assert!(line.0.len() > LINE_BYTES);
        assert_eq!(
            serde_json::from_slice::<Value>(&line.0).unwrap()["text"],
            text
        );
        let text = format!("{}�tail", "x".repeat(8189));
        let line = ProjectedLine::try_new(json!({"type":"text","text":text})).unwrap();
        assert!(
            serde_json::from_slice::<Value>(&line.0).unwrap()["text"]
                .as_str()
                .unwrap()
                .ends_with('�')
        );
    }
    proptest! {
        #![proptest_config(ProptestConfig {cases:128,..ProptestConfig::default()})]
        #[test]
        fn bounded_unicode_records_remain_one_valid_json_line(text in ".{0,12000}") {
            let line=ProjectedLine::try_new(json!({"type":"text","text":text})).unwrap();
            prop_assert!(line.0.len()<=LINE_BYTES);
            prop_assert_eq!(line.0.iter().filter(|b|**b==b'\n').count(),1);
            let record:Value=serde_json::from_slice(&line.0).unwrap();
            if let Some(actual)=record.get("text").and_then(Value::as_str) {
                prop_assert!(text.starts_with(actual));
                prop_assert!(actual.len()<=STRING_BYTES);
            }
            if text.len()>STRING_BYTES {prop_assert_eq!(&record["truncated"],&Value::Bool(true));}
        }
    }
}
