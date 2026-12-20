//! Docker CLI and Compose can emit arbitrary amounts of progress on either
//! pipe. Drain both before waiting, and never keep unbounded lines or escapes.
use super::{Operation, cli::last_line, error};
use anyhow::{Context, Result};
use serde_json::json;
use std::time::Duration;
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
};

const MAX_OUTPUT: usize = 12_000;

#[derive(Default)]
pub(super) enum Filter {
    #[default]
    Text,
    Escape,
    Csi,
    Osc,
    OscEnd,
}

impl Filter {
    pub(super) fn append(&mut self, bytes: &[u8], tail: &mut Vec<u8>) {
        use Filter::*;
        for &b in bytes {
            *self = match (&*self, b) {
                (Osc | OscEnd, 7) | (OscEnd, b'\\') => Text,
                (Osc | OscEnd, 27) => OscEnd,
                (Osc | OscEnd, _) => Osc,
                (_, 27) => Escape,
                (Escape, b'[') => Csi,
                (Escape, b']' | b'P' | b'^' | b'_') => Osc,
                (Escape, _) => Text,
                (Csi, 0x40..=0x7e) => Text,
                (Csi, _) => Csi,
                (Text, _) => {
                    if b == b'\n' || b == b'\t' || !b.is_ascii_control() {
                        tail.push(b);
                    }
                    Text
                }
            };
        }
        let mut discard = tail.len().saturating_sub(MAX_OUTPUT);
        if discard > 0 {
            while tail.get(discard).is_some_and(|b| b & 0xc0 == 0x80) {
                discard += 1;
            }
            tail.drain(..discard);
        }
    }
}

fn render(tail: &[u8]) -> String {
    let s = String::from_utf8_lossy(tail);
    s[s.ceil_char_boundary(s.len().saturating_sub(MAX_OUTPUT))..].to_owned()
}

// On cancellation, a CLI plugin can outlive its parent with both pipes open.
// Only send signals to the group created for this exact invocation.
#[cfg(unix)]
struct ProcessGroup(Option<i32>);

#[cfg(unix)]
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0.take() {
            // SAFETY: this is a live positive child id, set as its own group
            // before exec. The guard is disarmed immediately after wait().
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
        }
    }
}

// A restrictive parent job can prohibit nesting. In that case Tokio still
// owns and kills the direct child when the operation is dropped.
#[cfg(windows)]
fn child_job(child: &Child) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    let process = child.raw_handle()?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: The child retains ownership of its process handle. A successful
    // Create returns a unique, non-inherited handle. Keep it live across both
    // calls; OwnedHandle closes it on every failure and when collect ends.
    unsafe {
        let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if raw.is_null() {
            return None;
        }
        let job = OwnedHandle::from_raw_handle(raw);
        if SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) == 0
            || AssignProcessToJobObject(raw, process) == 0
        {
            return None;
        }
        Some(job)
    }
}

async fn collect(mut child: Child, op: Option<&Operation>) -> Result<String> {
    #[cfg(unix)]
    let mut group = ProcessGroup(
        child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 0),
    );
    #[cfg(windows)]
    let _job = child_job(&child);
    let mut out = child.stdout.take().context("Missing project output")?;
    let mut err = child.stderr.take().context("Missing project diagnostics")?;
    let mut stdout = Filter::default();
    let mut stderr = Filter::default();
    let mut tail = Vec::with_capacity(MAX_OUTPUT + 8192);
    let (mut a, mut b) = ([0u8; 8192], [0u8; 8192]);
    let (mut out_open, mut err_open) = (true, true);
    while out_open || err_open {
        tokio::select! {
            n = out.read(&mut a), if out_open => {
                let n = n?;
                out_open = n > 0;
                stdout.append(&a[..n],&mut tail);
            }
            n = err.read(&mut b), if err_open => {
                let n = n?;
                err_open = n > 0;
                stderr.append(&b[..n],&mut tail);
            }
        }
        if let Some(op) = op
            && !tail.is_empty()
        {
            let output = render(&tail);
            op.progress(
                json!({"progress":null,"detail":last_line(&output,240),"developerOutput":output}),
            );
        }
    }
    let status = child.wait().await?;
    #[cfg(unix)]
    {
        group.0 = None;
    }
    let output = render(&tail).trim().to_owned();
    if !status.success() {
        let mut line = last_line(&output, 500);
        if line.is_empty() {
            line = format!("Docker exited with {status}.");
        }
        return Err(error("DEVELOPER_PROJECT_FAILED", line));
    }
    Ok(output)
}

pub(super) async fn run(
    mut cmd: Command,
    limit: Duration,
    op: Option<&Operation>,
) -> Result<String> {
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd.kill_on_drop(true).spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            error("DOCKER_CLI_NOT_FOUND", super::cli::NOT_FOUND)
        } else {
            error("DOCKER_CLI_FAILED", "Docker CLI could not start.")
        }
    })?;
    tokio::time::timeout(limit, collect(child, op))
        .await
        .map_err(|_| error("DEVELOPER_PROJECT_FAILED", "Docker did not finish in time."))?
}
