//! Start Docker Desktop or the Launcher's dedicated Colima profile. Detection
//! never downloads software, changes Docker contexts, or starts a daemon.
mod archive;
mod releases;

use super::{Operation, Service, command, discovery, error, run, text};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    time::{sleep, timeout},
};

const PROFILE: &str = "a0";
const CLI_DIRS: [&str; 2] = ["/opt/homebrew/bin", "/usr/local/bin"];

fn profile_status(bytes: &[u8]) -> Option<bool> {
    fn status(row: &Value) -> Option<bool> {
        (row["name"] == PROFILE).then(|| text(&row["status"]).eq_ignore_ascii_case("running"))
    }
    // Depending on the Colima version this is a single object, array, or
    // newline-delimited JSON interleaved with warnings.
    match serde_json::from_slice::<Value>(bytes) {
        Ok(Value::Array(rows)) => rows.iter().find_map(status),
        Ok(row) => status(&row),
        Err(_) => bytes
            .split(|b| *b == b'\n')
            .find_map(|line| status(&serde_json::from_slice(line).ok()?)),
    }
}

fn assessment(desktop_only: bool, desktop: bool, colima: bool, profile: Option<bool>) -> Value {
    if !desktop_only && let Some(running) = profile {
        return if running {
            json!({"state":"ready","detail":"Runtime is running."})
        } else {
            json!({"state":"engine_stopped","mode":"colima","detail":"The Agent Zero runtime is installed but not running."})
        };
    }
    if desktop {
        return json!({"state":"engine_stopped","mode":"docker_desktop","detail":"Docker Desktop is installed but not running. Start Docker Desktop, wait until it finishes starting, then return here."});
    }
    if desktop_only {
        return Value::Null;
    }
    let detail = if colima {
        "Colima is installed. Continue to prepare Agent Zero."
    } else {
        "Finish local Agent Zero runtime Setup."
    };
    json!({"state":"not_provisioned","mode":"colima","detail":detail})
}

struct Tools {
    root: PathBuf,
    bin: PathBuf,
    path: OsString,
}

impl Tools {
    fn new(data: &Path) -> Result<Self> {
        let root = data.join("runtime");
        let bin = root.join("bin");
        // Finder often launches apps with a minimal PATH. Include both
        // Homebrew prefixes so Colima can locate limactl and the Docker CLI.
        let inherited = env::var_os("PATH").unwrap_or_default();
        let path = env::join_paths(
            std::iter::once(bin.clone())
                .chain(CLI_DIRS.map(PathBuf::from))
                .chain(env::split_paths(&inherited).filter(|dir| dir.is_absolute())),
        )?;
        Ok(Self { root, bin, path })
    }

    async fn find(&self, name: &str) -> Option<PathBuf> {
        let version = if name == "docker" {
            "--version"
        } else {
            "version"
        };
        for candidate in CLI_DIRS
            .map(|dir| Path::new(dir).join(name))
            .into_iter()
            .chain([self.bin.join(name), PathBuf::from(name)])
        {
            if run(
                command(&candidate).arg(version).env("PATH", &self.path),
                Duration::from_secs(8),
                8192,
            )
            .await
            .is_ok_and(|output| output.status.success())
            {
                return Some(candidate);
            }
        }
        None
    }

    async fn status(&self, colima: &Path) -> Option<bool> {
        let result = run(
            command(colima)
                .args(["list", "--json"])
                .env("PATH", &self.path),
            Duration::from_secs(15),
            1024 * 1024,
        )
        .await
        .ok()?;
        if !result.status.success() {
            return None;
        }
        profile_status(&result.stdout)
    }

    async fn prepare(&self, op: &Operation) -> Result<PathBuf> {
        op.runtime_progress("Finding runtime components", None, "find_components");
        archive::prepare_directory(&self.root)?;
        archive::prepare_directory(&self.bin)?;
        if self.find("docker").await.is_none() {
            releases::docker(&self.root, op).await?;
        }
        if let Some(colima) = self.find("colima").await
            && (colima != self.bin.join("colima") || self.bin.join("limactl").is_file())
        {
            return Ok(colima);
        }
        releases::colima(&self.root, op).await?;
        Ok(self.bin.join("colima"))
    }

    async fn start(&self, colima: &Path, op: &Operation) -> Result<()> {
        op.runtime_progress("Starting the runtime", None, "start_runtime");
        let mut child = command(colima)
            .args(["start", PROFILE, "--runtime", "docker"])
            .env("PATH", &self.path)
            .spawn()?;
        let stdout = child.stdout.take().context("Missing Colima stdout")?;
        let stderr = child.stderr.take().context("Missing Colima stderr")?;
        let (status, (), ()) = timeout(Duration::from_secs(20 * 60), async {
            tokio::try_join!(
                child.wait(),
                progress_lines(stdout, op),
                progress_lines(stderr, op)
            )
        })
        .await??;
        ensure!(status.success());
        Ok(())
    }
}

fn progress_message(line: &[u8]) -> Option<&'static str> {
    let s = String::from_utf8_lossy(line).to_ascii_lowercase();
    if s.contains("download") {
        Some("Downloading runtime components")
    } else if s.contains("provision") || s.contains("prepar") {
        Some("Preparing the runtime")
    } else if s.contains("creating") || s.contains("starting") || s.contains("boot") {
        Some("Starting the runtime")
    } else if s
        .split_once("runtime:")
        .is_some_and(|(_, runtime)| runtime.trim_start().starts_with("docker"))
    {
        Some("Starting Docker Engine")
    } else {
        None
    }
}

// Never forward subprocess logs. A "done" line can precede engine readiness.
async fn progress_lines(mut pipe: impl AsyncRead + Unpin, op: &Operation) -> std::io::Result<()> {
    let mut last = None;
    let mut buffer = [0; 8192];
    let mut line = Vec::new();
    loop {
        let n = pipe.read(&mut buffer).await?;
        // Flush a final partial line when a tool exits without a trailing newline.
        for byte in buffer[..n].iter().copied().chain((n == 0).then_some(b'\n')) {
            if matches!(byte, b'\n' | b'\r') {
                if let Some(message) = progress_message(&line)
                    && last != Some(message)
                {
                    op.runtime_progress(message, None, "start_runtime");
                    last = Some(message);
                }
                line.clear();
            } else if line.len() < 8192 {
                line.push(byte);
            }
        }
        if n == 0 {
            return Ok(());
        }
    }
}

async fn wait_for_engine(socket: &Path, seconds: u64, failure: &str) -> Result<Value> {
    let raw = format!(
        "unix://{}",
        socket.to_str().context("Invalid Docker socket")?
    );
    timeout(Duration::from_secs(seconds), async {
        while !discovery::probe(&raw, Duration::from_millis(1200)).await {
            sleep(Duration::from_millis(700)).await;
        }
    })
    .await
    .map_err(|_| error("RUNTIME_START_FAILED", failure))?;
    Ok(json!({"endpoint":{"dockerHost":raw,"kind":"unix","socketPath":socket}}))
}

impl Service {
    pub(super) async fn platform_assessment(&self, desktop_only: bool) -> Result<Value> {
        let desktop = Path::new("/Applications/Docker.app").is_dir()
            || dirs::home_dir().is_some_and(|home| home.join("Applications/Docker.app").is_dir());
        if desktop_only {
            return Ok(assessment(true, desktop, false, None));
        }
        let tools = Tools::new(&self.data)?;
        let colima = tools.find("colima").await;
        let profile = match &colima {
            Some(path) => tools.status(path).await,
            None => None,
        };
        Ok(assessment(false, desktop, colima.is_some(), profile))
    }

    pub(super) async fn platform_provision(
        &self,
        options: &Value,
        op: &Operation,
    ) -> Result<Value> {
        let home = dirs::home_dir().context("Missing home directory")?;
        let setup = async {
            match text(&options["mode"]) {
                "docker_desktop" => {
                    op.runtime_progress("Starting Docker Desktop", None, "start_desktop");
                    let opened = run(
                        command("/usr/bin/open").args(["-a", "Docker"]),
                        Duration::from_secs(30),
                        8192,
                    )
                    .await;
                    ensure!(
                        opened.is_ok_and(|output| output.status.success()),
                        error(
                            "RUNTIME_START_FAILED",
                            "Docker Desktop could not be started."
                        )
                    );
                    op.runtime_progress("Waiting for Docker Desktop", None, "wait_desktop");
                    wait_for_engine(
                        &home.join(".docker/run/docker.sock"),
                        120,
                        "Docker Desktop started, but Docker did not become reachable.",
                    )
                    .await
                }
                "colima" => {
                    let tools = Tools::new(&self.data)?;
                    let colima = tools.prepare(op).await?;
                    tools.start(&colima, op).await.map_err(|_| {
                        error("RUNTIME_START_FAILED", "The runtime could not be started.")
                    })?;
                    op.runtime_progress("Checking Docker Engine", None, "verify_runtime");
                    wait_for_engine(
                        &home.join(".colima").join(PROFILE).join("docker.sock"),
                        60,
                        "The runtime started, but Docker did not become reachable.",
                    )
                    .await
                }
                _ => Err(error(
                    "RUNTIME_UNSUPPORTED",
                    "Automatic Runtime Setup is unavailable.",
                )),
            }
        };
        tokio::select! {
            biased;
            _=op.cancel.cancelled()=>Err(error("OP_CANCELED","Canceled")),
            result=setup=>result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a0_profile_can_override_desktop() {
        let rows = br#"[{"name":"default","status":"Running"},{"name":"a0","status":"Stopped"}]"#;
        let state = profile_status(rows);
        assert_eq!(state, Some(false));
        assert_eq!(assessment(false, true, true, state)["mode"], "colima");
        assert_eq!(
            assessment(true, true, true, state)["mode"],
            "docker_desktop"
        );
        assert!(assessment(true, false, true, state).is_null());
        let noise = b"WARNING\n{\"name\":\"a0\",\"status\":\"RuNNing\"}\r\n";
        assert_eq!(
            assessment(false, true, true, profile_status(noise))["state"],
            "ready"
        );
        let missing = profile_status(br#"{"name":"default","status":"Running"}"#);
        assert_eq!(missing, None);
        assert_eq!(
            assessment(false, true, true, missing)["mode"],
            "docker_desktop"
        );
        assert_eq!(
            assessment(false, false, false, missing)["state"],
            "not_provisioned"
        );
    }

    #[test]
    fn colima_logs_never_signal_ready_or_leak_details() {
        assert_eq!(
            progress_message(b"Downloading https://example.invalid/secret"),
            Some("Downloading runtime components")
        );
        assert_eq!(
            progress_message(b"runtime:   docker"),
            Some("Starting Docker Engine")
        );
        assert_eq!(progress_message(b"done, ready"), None);
    }
}
