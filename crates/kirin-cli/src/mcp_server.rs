use crate::{InvocationData, Runtime};
use kirin_core::{Error, Result};
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::json;
mod progress;
mod sessions;
pub use sessions::McpSessionQueries;
use std::sync::Arc;
#[cfg(test)]
mod tests;
#[derive(Clone)]
struct AgentServer {
    runtime: Runtime,
    sessions: Option<Arc<dyn McpSessionQueries>>,
}
impl ServerHandler for AgentServer {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        let schema = json!({"type":"object","properties":{"session":{"type":"string"},"prompt":{"type":["string","null"]},"invoke_skill_gestures":{"type":"boolean","description":"Recognize whitespace-delimited /canonical-name skills in the direct prompt; defaults to false and requires prompt."},"skill_command":{"type":["string","null"],"description":"Up to five leading skill commands with case/underscore aliases and literal instructions; mutually exclusive with prompt."},"approved":{"type":"array","items":{"type":"string"}},"rejected":{"type":"array","items":{"type":"string"}},"skills":{"type":"array","items":{"type":"string"}},"deactivate_skills":{"type":"array","items":{"type":"string"}},"local_result":{"type":["object","null"]}},"required":["session"],"additionalProperties":false});
        let mut tools = vec![Tool::new(
            "kirin_run",
            "Run or resume the host-bound agent. Inspect approval_pending results and obtain approval before resuming with their intent hashes.",
            schema.as_object().expect("object schema").clone(),
        )];
        if self.sessions.is_some() {
            tools.extend(sessions::tools());
        }
        Ok(ListToolsResult {
            tools,
            ..Default::default()
        })
    }
    async fn call_tool(
        &self,
        r: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, ErrorData> {
        if r.name != "kirin_run" {
            if let Some(reader) = &self.sessions {
                // Query futures own no mutation/read-back obligation. Drop them
                // on request cancellation or disconnect; adapters can release
                // their read handles and cancel outstanding blocking work.
                return tokio::select! {
                    biased;
                    _ = context.ct.cancelled() => Err(ErrorData::internal_error("session query cancelled", None)),
                    result = sessions::call(
                        &self.runtime,
                        reader.as_ref(),
                        &r.name,
                        serde_json::Value::Object(r.arguments.unwrap_or_default()),
                    ) => result,
                };
            }
            return Err(ErrorData::invalid_params("unknown tool", None));
        }
        let input: InvocationData =
            serde_json::from_value(serde_json::Value::Object(r.arguments.unwrap_or_default()))
                .map_err(|_| ErrorData::invalid_params("invalid invocation", None))?;
        let result = progress::invoke(&self.runtime, input, context)
            .await
            .map_err(|e| match e {
                Error::Invalid(_) | Error::Json(_) => {
                    ErrorData::invalid_params("invalid invocation", None)
                }
                Error::Conflict => ErrorData::invalid_params("session busy", None),
                _ => ErrorData::internal_error("agent execution failed", None),
            })?;
        let data = serde_json::to_value(result)
            .map_err(|_| ErrorData::internal_error("result encoding failed", None))?;
        Ok(CallToolResult::structured(data).into())
    }
}
pub async fn serve_mcp(runtime: Runtime) -> Result<()> {
    serve(AgentServer {
        runtime,
        sessions: None,
    })
    .await
}
/// Serve the agent and explicit host-bound committed-session query capability.
pub async fn serve_mcp_with_sessions(
    runtime: Runtime,
    sessions: Arc<dyn McpSessionQueries>,
) -> Result<()> {
    serve(AgentServer {
        runtime,
        sessions: Some(sessions),
    })
    .await
}
async fn serve(server: AgentServer) -> Result<()> {
    let service = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|_| Error::Adapter("MCP server initialize failed".into()))?;
    service
        .waiting()
        .await
        .map_err(|_| Error::Adapter("MCP server failed".into()))?;
    Ok(())
}
