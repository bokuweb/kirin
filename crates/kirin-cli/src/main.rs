mod command_runtime;
mod mcp_watch;
mod session;
mod skill_host;
mod skills;
use clap::{Parser, Subcommand};
use command_runtime::{CommandRuntime, SignalHandler};
use kirin_cli::{HostData, InvocationData};
use kirin_core::*;
use kirin_mcp::{Connection, McpProtocol, McpRequestTimeout, McpStartup, ReconnectPolicy};
use kirin_model::ModelConfig;
use serde::Deserialize;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio_util::sync::CancellationToken;
#[derive(Parser)]
#[command(version, about = "Document-independent Rust agent harness")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Acquire, inspect and explicitly approve managed skill packages.
    Skills {
        #[command(subcommand)]
        command: skills::SkillsCommand,
    },
    /// Inspect committed checkpoints without loading a model, MCP or skills.
    Session {
        #[command(subcommand)]
        command: session::SessionCommand,
    },
    /// Run one task; generate a new session or strictly adopt a saved session.
    Task {
        #[arg(long)]
        config: PathBuf,
        /// Read task text from stdin when omitted or '-'; positional text is literal.
        task: Option<String>,
        /// Require this exact saved task session, cwd and system profile.
        #[arg(long)]
        session_id: Option<String>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        watch_mcp: bool,
        #[arg(long)]
        watch_skills: bool,
    },
    /// Invoke or resume; request is InvocationData JSON (use '-' for stdin).
    Run {
        #[arg(long)]
        config: PathBuf,
        /// Flush live events and one terminal result/error as JSON Lines.
        #[arg(long)]
        stream: bool,
        /// Flush committed message records and one final answer; unfinished tasks exit nonzero.
        #[arg(long, conflicts_with = "stream")]
        json: bool,
        /// Observe MCP connection settings every 500 ms; other settings require restart.
        #[arg(long)]
        watch_mcp: bool,
        /// Observe skill files natively, with 500 ms reconciliation and per-step validation.
        #[arg(long)]
        watch_skills: bool,
        #[arg(long, conflicts_with = "skill_command")]
        input: Option<PathBuf>,
        /// Session for a direct skill command.
        #[arg(long, requires = "skill_command")]
        session: Option<String>,
        /// Invoke up to five leading /name commands with literal instructions.
        #[arg(long, requires = "session")]
        skill_command: Option<String>,
    },
    /// Serve authenticated /invocations, /cancel and /ping endpoints.
    Serve {
        #[arg(long)]
        config: PathBuf,
        /// Observe MCP connection settings every 500 ms; other settings require restart.
        #[arg(long)]
        watch_mcp: bool,
        /// Observe skill files natively, with 500 ms reconciliation and per-step validation.
        #[arg(long)]
        watch_skills: bool,
        #[arg(long, default_value = "127.0.0.1:8080")]
        bind: std::net::SocketAddr,
        #[arg(long, default_value = "KIRIN_HTTP_TOKEN")]
        token_env: String,
    },
    /// Expose the configured agent as an MCP stdio service.
    Mcp {
        #[arg(long)]
        config: PathBuf,
        /// Observe MCP connection settings every 500 ms; other settings require restart.
        #[arg(long)]
        watch_mcp: bool,
        /// Observe skill files natively, with 500 ms reconciliation and per-step validation.
        #[arg(long)]
        watch_skills: bool,
    },
    /// Run an offline approval, mutation, verification and persistence smoke workflow.
    Demo {
        #[arg(long, default_value = ".kirin/demo")]
        state_dir: PathBuf,
    },
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigData {
    host: HostData,
    model: ModelConfig,
    #[serde(default)]
    mcp: Vec<Connection>,
    #[serde(default)]
    mcp_reconnect: BTreeMap<String, ReconnectPolicy>,
    #[serde(default)]
    mcp_startup: BTreeMap<String, McpStartup>,
    #[serde(default)]
    mcp_request_timeout_ms: BTreeMap<String, McpRequestTimeout>,
    #[serde(default)]
    mcp_protocols: BTreeMap<String, McpProtocol>,
    #[serde(default)]
    skill_roots: Vec<PathBuf>,
    #[serde(default)]
    optional_skill_roots: Vec<PathBuf>,
    #[serde(default = "default_skill_roots")]
    include_default_skill_roots: bool,
    #[serde(default)]
    kirin_home: Option<PathBuf>,
    #[serde(default)]
    agents_home: Option<PathBuf>,
    #[serde(default)]
    bundled_skill_root: Option<PathBuf>,
    #[serde(default)]
    managed_skill_store: Option<PathBuf>,
    #[serde(default)]
    skill_inline_shell: Option<kirin_skill_shell::InlineShellOptions>,
    state_dir: PathBuf,
    #[serde(default)]
    session_search_cache: Option<PathBuf>,
    #[serde(default)]
    spill: Option<kirin_spill::LocalSpillOptions>,
}
fn default_skill_roots() -> bool {
    true
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    use std::process::ExitCode;
    let args = match Args::try_parse() {
        Ok(args) => args,
        Err(error) => {
            if !error.use_stderr() {
                error.exit();
            }
            let json = std::env::args_os()
                .skip(1)
                .take_while(|arg| arg != "--")
                .any(|arg| arg == "--json");
            if json {
                let _ = kirin_cli::write_headless_error(
                    &Error::Invalid("command arguments".into()),
                    tokio::io::stdout(),
                )
                .await;
            }
            let _ = error.print();
            return ExitCode::from(error.exit_code() as u8);
        }
    };
    let json = matches!(
        &args.command,
        Command::Run { json: true, .. } | Command::Task { json: true, .. }
    );
    match execute(args).await {
        Ok(status) => status,
        Err(error) => {
            eprintln!("kirin: {error}");
            if json {
                let _ = kirin_cli::write_headless_error(&error, tokio::io::stdout()).await;
            }
            ExitCode::FAILURE
        }
    }
}
async fn execute(args: Args) -> Result<std::process::ExitCode> {
    match args.command {
        Command::Skills { command } => command.execute().await?,
        Command::Session { command } => command.execute().await?,
        Command::Task {
            config,
            task,
            session_id,
            json,
            watch_mcp,
            watch_skills,
        } => {
            let task = match task {
                Some(task) if task != "-" => task,
                _ => {
                    use std::io::IsTerminal;
                    use tokio::io::AsyncReadExt;
                    if std::io::stdin().is_terminal() {
                        return Err(Error::Invalid("task is required".into()));
                    }
                    let mut bytes = vec![];
                    tokio::io::stdin()
                        .take(1_000_001)
                        .read_to_end(&mut bytes)
                        .await?;
                    String::from_utf8(bytes).map_err(|_| Error::Invalid("task UTF-8".into()))?
                }
            };
            if task.trim().is_empty() || task.len() > 1_000_000 {
                return Err(Error::Invalid("task".into()));
            }
            let cwd = std::env::current_dir()?;
            let cwd = cwd
                .to_str()
                .ok_or_else(|| Error::Invalid("working directory UTF-8".into()))?
                .to_owned();
            let host = CommandRuntime::try_new(config, watch_mcp, watch_skills).await?;
            return host
                .execute(move |runtime| async move {
                    let data = kirin_cli::TaskData {
                        task,
                        session_id,
                        cwd,
                    };
                    let cancel = CancellationToken::new();
                    let handler = SignalHandler::try_new(cancel.clone())?;
                    let outcome = if json {
                        runtime
                            .invoke_task_json(data, cancel, tokio::io::stdout())
                            .await
                    } else {
                        runtime.write_task(data, cancel, tokio::io::stdout()).await
                    };
                    drop(handler);
                    Ok(match outcome {
                        Ok(Termination::FinalResponse | Termination::ToolConcluded) => {
                            std::process::ExitCode::SUCCESS
                        }
                        Ok(_) => std::process::ExitCode::FAILURE,
                        Err(error) => {
                            // The JSON runtime already owns terminal error delivery.
                            eprintln!("kirin: {error}");
                            std::process::ExitCode::FAILURE
                        }
                    })
                })
                .await;
        }
        Command::Demo { state_dir } => println!(
            "{}",
            serde_json::to_string_pretty(&kirin_cli::demo(&state_dir).await?)?
        ),
        Command::Run {
            config,
            stream,
            json,
            watch_mcp,
            watch_skills,
            input,
            session,
            skill_command,
        } => {
            let host = CommandRuntime::try_new(config, watch_mcp, watch_skills).await?;
            return host
                .execute(move |runtime| async move {
                    let input = if let Some(skill_command) = skill_command {
                        InvocationData {
                            session: session
                                .ok_or_else(|| Error::Invalid("skill command session".into()))?,
                            skill_command: Some(skill_command),
                            ..Default::default()
                        }
                    } else {
                        let input = input.unwrap_or_else(|| PathBuf::from("-"));
                        let bytes = if input.as_os_str() == "-" {
                            use tokio::io::AsyncReadExt;
                            let mut bytes = vec![];
                            tokio::io::stdin()
                                .take(1_000_001)
                                .read_to_end(&mut bytes)
                                .await?;
                            bytes
                        } else {
                            tokio::fs::read(input).await?
                        };
                        if bytes.len() > 1_000_000 {
                            return Err(Error::Invalid("request too large".into()));
                        }
                        serde_json::from_slice(&bytes)?
                    };
                    let cancel = CancellationToken::new();
                    let handler = SignalHandler::try_new(cancel.clone())?;
                    if json {
                        let outcome = runtime
                            .invoke_headless_json(input, cancel, tokio::io::stdout())
                            .await;
                        drop(handler);
                        return Ok(match outcome {
                            Ok(Termination::FinalResponse | Termination::ToolConcluded) => {
                                std::process::ExitCode::SUCCESS
                            }
                            Ok(_) => std::process::ExitCode::FAILURE,
                            Err(error) => {
                                // The runtime owns JSON error delivery; never duplicate records here.
                                eprintln!("kirin: {error}");
                                std::process::ExitCode::FAILURE
                            }
                        });
                    }
                    let result = if stream {
                        runtime
                            .invoke_json_lines(input, cancel, tokio::io::stdout())
                            .await
                    } else {
                        match runtime.invoke(input, cancel).await {
                            Ok(result) => {
                                println!("{}", serde_json::to_string_pretty(&result)?);
                                Ok(())
                            }
                            Err(error) => Err(error),
                        }
                    };
                    drop(handler);
                    result?;
                    Ok(std::process::ExitCode::SUCCESS)
                })
                .await;
        }
        Command::Serve {
            config,
            watch_mcp,
            watch_skills,
            bind,
            token_env,
        } => {
            let bearer = std::env::var(token_env)
                .map_err(|_| Error::Invalid("HTTP token environment variable is missing".into()))?;
            let host = CommandRuntime::try_new(config, watch_mcp, watch_skills).await?;
            return host
                .execute(move |runtime| async move {
                    let app = runtime.clone().router(bearer)?;
                    let listener = tokio::net::TcpListener::bind(bind).await?;
                    eprintln!("kirin listening on {}", listener.local_addr()?);
                    axum::serve(listener, app)
                        .with_graceful_shutdown(async move {
                            let _ = tokio::signal::ctrl_c().await;
                            if let Err(error) = runtime.shutdown().await {
                                eprintln!("kirin: HTTP shutdown failed: {error}");
                            }
                        })
                        .await?;
                    Ok(std::process::ExitCode::SUCCESS)
                })
                .await;
        }
        Command::Mcp {
            config,
            watch_mcp,
            watch_skills,
        } => {
            let host = CommandRuntime::try_new(config, watch_mcp, watch_skills).await?;
            let sessions = Arc::new(host.session_reader()?);
            return host
                .execute(move |runtime| async move {
                    kirin_cli::serve_mcp_with_sessions(runtime, sessions).await?;
                    Ok(std::process::ExitCode::SUCCESS)
                })
                .await;
        }
    }
    Ok(std::process::ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kirin_model::ConfiguredModel;
    use kirin_skills::SkillRegistry;

    #[test]
    fn configured_commands_accept_native_skill_observation() {
        for command in ["run", "serve", "mcp"] {
            Args::try_parse_from([
                "kirin",
                command,
                "--config",
                "config.json",
                "--watch-skills",
                "--watch-mcp",
            ])
            .unwrap();
        }
    }

    #[test]
    fn reconnect_configuration_validates_policies_and_keeps_legacy_defaults() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut value: serde_json::Value =
            serde_json::from_slice(&std::fs::read(root.join("examples/config.json")).unwrap())
                .unwrap();
        let config: ConfigData = serde_json::from_value(value.clone()).unwrap();
        assert!(config.mcp_reconnect.is_empty());
        value["mcp_reconnect"] = serde_json::json!({"server":{"enabled":false}});
        let config: ConfigData = serde_json::from_value(value.clone()).unwrap();
        assert!(!config.mcp_reconnect["server"].enabled());
        for policy in [
            serde_json::json!({"initial_delay_ms":0}),
            serde_json::json!({"max_attempts":0}),
            serde_json::json!({"max_delay_ms":499}),
            serde_json::json!({"unexpected":true}),
        ] {
            value["mcp_reconnect"]["server"] = policy;
            assert!(serde_json::from_value::<ConfigData>(value.clone()).is_err());
        }
    }

    #[test]
    fn shipped_examples_validate_and_activate_the_document_independent_skill() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let config: ConfigData =
            serde_json::from_slice(&std::fs::read(root.join("examples/config.json")).unwrap())
                .unwrap();
        config.host.validate().unwrap();
        ConfiguredModel::try_new(config.model).unwrap();
        assert!(config.mcp.is_empty());
        let roots = config
            .skill_roots
            .iter()
            .map(|path| root.join(path))
            .collect::<Vec<_>>();
        let skills = SkillRegistry::discover(&roots).unwrap();
        let invocation: InvocationData =
            serde_json::from_slice(&std::fs::read(root.join("examples/invocation.json")).unwrap())
                .unwrap();
        let scope = Scope::try_new(ScopeData {
            principal: config.host.principal,
            tenant: config.host.tenant,
            session: invocation.session,
        })
        .unwrap();
        RunInput::try_prompt(scope, invocation.prompt.unwrap()).unwrap();
        for name in invocation.skills {
            let active = skills.activate(&name).unwrap();
            assert!(!active.instructions.is_empty());
            assert!(
                !skills
                    .reference(&name, "references/evidence.md")
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
