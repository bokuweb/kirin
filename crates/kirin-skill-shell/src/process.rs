use crate::InlineShellOptions;
use kirin_core::{Error, Result};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio_util::sync::CancellationToken;

// Drain both pipes concurrently while retaining bounded memory, including when
// a helper emits indefinitely. Retain enough bytes for max_output_chars UTF-8.
async fn capture(mut reader: impl AsyncRead + Unpin, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    let mut total = 0usize;
    let mut meaningful = 0usize;
    loop {
        let n = reader.read(&mut buffer).await?;
        if n == 0 {
            output.truncate(meaningful);
            return Ok(output);
        }
        if let Some(index) = buffer[..n].iter().rposition(|&b| b != b'\n') {
            meaningful = total.saturating_add(index + 1);
        }
        total = total.saturating_add(n);
        let keep = n.min(limit.saturating_sub(output.len()));
        output.extend_from_slice(&buffer[..keep]);
    }
}

#[cfg(unix)]
struct Group(Option<rustix::process::Pid>);
#[cfg(unix)]
impl Group {
    fn terminate(&mut self) {
        if let Some(pid) = self.0.take() {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }
}
#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        // Also runs when the caller drops the future or the engine deadline wins.
        self.terminate();
    }
}

pub(crate) async fn run(
    command: &str,
    directory: &Path,
    options: &InlineShellOptions,
    cancel: &CancellationToken,
) -> Result<String> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut cmd = tokio::process::Command::new("bash");
    cmd.args(["-c", command])
        .current_dir(directory)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok("[inline-shell error: bash not found]".into());
        }
        Err(e) => return Err(e.into()),
    };
    #[cfg(unix)]
    let mut group = Group(Some(
        child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw)
            .ok_or(Error::Integrity)?,
    ));
    let stdout = child.stdout.take().ok_or(Error::Integrity)?;
    let stderr = child.stderr.take().ok_or(Error::Integrity)?;
    let limits = options.limits();
    let bytes = limits.max_output_chars * 4 + 8;
    let operation = async {
        let wait = async {
            let status = child.wait().await;
            // A successful shell may have left background children holding pipes.
            #[cfg(unix)]
            group.terminate();
            status
        };
        tokio::try_join!(wait, capture(stdout, bytes), capture(stderr, bytes))
    };
    let (status, stdout, stderr) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        result = tokio::time::timeout(Duration::from_millis(limits.timeout_ms), operation) => match result {
            Ok(result) => result?,
            Err(_) => return Ok(format!("[inline-shell timeout after {}ms: {command}]", limits.timeout_ms)),
        }
    };
    let output = if stdout.is_empty() { stderr } else { stdout };
    let decoded = String::from_utf8_lossy(&output);
    if decoded.is_empty() && !status.success() {
        return Ok(format!(
            "[inline-shell exit {} with no output: {command}]",
            status
                .code()
                .map_or_else(|| "signal".into(), |code| code.to_string())
        ));
    }
    let mut chars = decoded.chars();
    let mut text: String = chars.by_ref().take(limits.max_output_chars).collect();
    if chars.next().is_some() {
        text.push_str("\n[inline-shell output truncated]");
    }
    Ok(text)
}
