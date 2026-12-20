//! Windows Runtime Setup. Only explicit setup may request UAC, import a
//! distribution or install packages. Automatic bridge reuse lives in wsl.
mod elevation;
mod ubuntu;

use super::{Operation, Service, command, discovery, error, run, text, wsl};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{env, path::PathBuf, time::Duration};
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

const DESKTOP: &str = "npipe:////./pipe/docker_engine";
const BRIDGE: &str = "tcp://127.0.0.1:23750";
const WSL_GUIDE: &str = "https://learn.microsoft.com/windows/wsl/install";
const SERVER_GUIDE: &str = "https://learn.microsoft.com/windows/wsl/install-on-server";
const ENGINE_GUIDE: &str = "https://docs.docker.com/engine/install/ubuntu/";
const INSTALL_FEATURES: &str = "wsl.exe --install --no-distribution";
const CHECK: Duration = Duration::from_secs(15);

fn powershell(script: &str) -> Command {
    let mut cmd = command("powershell.exe");
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        script,
    ]);
    cmd
}

pub(super) fn decode(bytes: &[u8]) -> String {
    // wsl.exe can emit UTF-16LE with or without a BOM on redirected pipes.
    let (units, _) = bytes.as_chunks::<2>();
    let utf16 = bytes.starts_with(&[0xff, 0xfe]) || units.iter().take(32).any(|unit| unit[1] == 0);
    let value = if utf16 {
        String::from_utf16_lossy(
            &units
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    value.trim_start_matches('\u{feff}').replace('\0', "")
}

async fn ps_query(script: &str) -> Result<String> {
    let result = run(&mut powershell(script), CHECK, 4096).await?;
    ensure!(result.status.success());
    Ok(decode(&result.stdout).trim().to_string())
}

async fn is_client() -> Result<bool> {
    // The registry fallback also works with CIM disabled. Never propose
    // Desktop or an elevated client installation on an unidentified host.
    let result = ps_query(r#"
try { (Get-CimInstance Win32_OperatingSystem -ErrorAction Stop).ProductType }
catch { (Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\ProductOptions' -ErrorAction Stop).ProductType }
"#).await.unwrap_or_default();
    match result.as_str() {
        "1" | "WinNT" => Ok(true),
        "2" | "3" | "ServerNT" | "LanmanNT" => Ok(false),
        _ => Err(error(
            "RUNTIME_UNSUPPORTED",
            "Could not determine the Windows edition. Check Windows PowerShell and try again.",
        )),
    }
}

fn local_app_data() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(dirs::data_local_dir)
}

async fn find_desktop(roots: [Option<PathBuf>; 3]) -> Option<PathBuf> {
    for (index, root) in roots.into_iter().enumerate() {
        let Some(root) = root.filter(|p| p.is_absolute()) else {
            continue;
        };
        let dir = if index == 2 {
            root.join("Programs").join("DockerDesktop")
        } else {
            root.join("Docker").join("Docker")
        };
        let path = dir.join("Docker Desktop.exe");
        if tokio::fs::metadata(&path)
            .await
            .is_ok_and(|meta| meta.is_file())
        {
            return Some(path);
        }
    }
    None
}

async fn desktop_path() -> Option<PathBuf> {
    find_desktop([
        env::var_os("ProgramFiles").map(PathBuf::from),
        env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        local_app_data(),
    ])
    .await
}

fn desktop_stopped() -> Value {
    json!({"state":"engine_stopped","mode":"docker_desktop",
        "detail":"Docker Desktop is installed but not running. Start Docker Desktop, wait until it finishes starting, then return here."})
}

async fn wait_for_endpoint(host: &str, seconds: u64) -> bool {
    timeout(Duration::from_secs(seconds), async {
        while !discovery::probe(host, Duration::from_millis(1500)).await {
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await
    .is_ok()
}

async fn start_desktop(op: &Operation) -> Result<Value> {
    op.runtime_progress("Starting Docker Desktop", None, "start_desktop");
    let mut cmd = powershell(
        "Start-Process -FilePath $env:A0_DESKTOP_PATH -WindowStyle Hidden -ErrorAction Stop",
    );
    // Paths are data, even when the user's directory contains quotes.
    cmd.env(
        "A0_DESKTOP_PATH",
        desktop_path()
            .await
            .unwrap_or_else(|| PathBuf::from("docker-desktop:")),
    );
    ensure!(
        run(&mut cmd, CHECK, 4096)
            .await
            .is_ok_and(|out| out.status.success()),
        error("RUNTIME_START_FAILED", "Could not start Docker Desktop.")
    );
    op.runtime_progress("Waiting for Docker Desktop", None, "wait_desktop");
    ensure!(
        wait_for_endpoint(DESKTOP, 120).await,
        error(
            "RUNTIME_START_FAILED",
            "Docker Desktop started, but Docker did not become reachable."
        )
    );
    Ok(json!({"endpoint":{"kind":"npipe","dockerHost":DESKTOP}}))
}

async fn wsl_list() -> Option<String> {
    let output = run(command("wsl.exe").args(["-l", "-v"]), CHECK, 64 * 1024)
        .await
        .ok()?;
    // An empty WSL installation can report a nonzero exit and still provide
    // the information needed to resume setup without a second UAC prompt.
    Some(format!(
        "{}\n{}",
        decode(&output.stdout),
        decode(&output.stderr)
    ))
}

fn no_distributions(listing: &str) -> bool {
    let lower = listing.to_ascii_lowercase();
    [
        "wsl_e_default_distro_not_found",
        "no installed distributions",
        "non ha distribuzioni installate",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn features_visible(listing: &str) -> bool {
    if listing
        .to_ascii_uppercase()
        .contains("WSL_E_WSL_OPTIONAL_COMPONENT_REQUIRED")
    {
        return false;
    }
    no_distributions(listing)
        || listing.lines().any(|line| {
            let mut fields = line.trim_start().trim_start_matches('*').split_whitespace();
            ["NAME", "STATE", "VERSION"]
                .into_iter()
                .all(|key| fields.next().is_some_and(|s| s.eq_ignore_ascii_case(key)))
        })
}

async fn features_enabled(listing: &str) -> bool {
    if features_visible(listing) {
        return true;
    }
    ps_query(r#"
try {
    $wsl = Get-WindowsOptionalFeature -Online -FeatureName Microsoft-Windows-Subsystem-Linux -ErrorAction Stop
    $vm = Get-WindowsOptionalFeature -Online -FeatureName VirtualMachinePlatform -ErrorAction Stop
    if ($wsl.State -eq 'Enabled' -and $vm.State -eq 'Enabled') { 'Enabled' }
} catch { 'Unknown' }
"#).await.is_ok_and(|state|state=="Enabled")
}

fn server_assessment(listing: Option<&str>, enabled: bool) -> Value {
    let detail = match listing {
        None => {
            "Docker Desktop is not supported on Windows Server. Install WSL2 with nested virtualization support, then provide a Linux-container Docker Engine endpoint."
        }
        Some(_) if !enabled => {
            "Docker Desktop is not supported on Windows Server. Enable WSL2 with wsl.exe --install --no-distribution, restart Windows, then provide a Linux-container Docker Engine endpoint."
        }
        Some(listing) if no_distributions(listing) => {
            "WSL2 is enabled, but no Linux Docker Engine is available yet. Install a WSL distro with Docker Engine. If WSL2 cannot start, this VM needs nested virtualization or Hyper-V support from the host provider."
        }
        Some(_) => {
            "A WSL distro is installed, but no Windows Docker endpoint is reachable yet. Start Docker Engine in WSL and expose it through a local Docker endpoint, then refresh."
        }
    };
    let mut assessment = json!({"state":"manual_install","detail":detail,"manualUrl":SERVER_GUIDE});
    if listing.is_some() && !enabled {
        assessment["manualCommand"] = INSTALL_FEATURES.into();
    }
    assessment
}

fn client_setup(enabled: bool) -> Value {
    if enabled {
        json!({"state":"not_provisioned","mode":"wsl_distribution","setupActionLabel":"Setup Agent Zero",
            "detail":"Install Ubuntu 24.04 with Docker Engine in WSL for local Instances.","manualUrl":WSL_GUIDE,
            "manualCommand":"wsl.exe --install -d Ubuntu --no-launch"})
    } else {
        json!({"state":"not_provisioned","mode":"wsl_feature","setupActionLabel":"Setup Agent Zero",
            "detail":"Enable WSL for local Instances. After a restart, Launcher can install a new Ubuntu 24.04 distribution with Docker Engine.",
            "requiresAdmin":true,"requiresRestart":true,"manualCommand":INSTALL_FEATURES,"manualUrl":WSL_GUIDE})
    }
}

fn wsl_cmd(distro: &str, root: bool, script: &str) -> Result<Command> {
    // No implicit default distribution and no option-like values.
    ensure!(
        wsl::valid_distro(distro),
        error(
            "RUNTIME_UNSUPPORTED",
            "Select a registered WSL2 Linux distribution."
        )
    );
    let mut cmd = command("wsl.exe");
    cmd.args(["-d", distro]);
    if root {
        cmd.args(["-u", "root"]);
    }
    cmd.args(["--exec", "sh", "-lc", script]);
    Ok(cmd)
}

async fn wsl_check(distro: &str, root: bool, script: &str) -> bool {
    let Ok(mut cmd) = wsl_cmd(distro, root, script) else {
        return false;
    };
    run(&mut cmd, CHECK, 4096)
        .await
        .is_ok_and(|out| out.status.success())
}

async fn assess_distro(distro: &str, desktop: bool) -> Value {
    let engine = wsl_check(
        distro,
        false,
        "command -v docker >/dev/null && command -v dockerd >/dev/null",
    )
    .await;
    if !engine {
        if desktop {
            return desktop_stopped();
        }
        return json!({"state":"not_provisioned","mode":"wsl_engine","distro":distro,
            "detail":format!("Install Docker Engine and Python 3 in {distro}. Setup replaces conflicting Docker, containerd and runc packages. Automatic installation requires Ubuntu or a compatible distribution."),"manualUrl":ENGINE_GUIDE,"setupActionLabel":"Setup Agent Zero"});
    }
    if !wsl_check(distro, false, "command -v python3 >/dev/null").await {
        return json!({"state":"not_provisioned","mode":"wsl_bridge_dependency","distro":distro,
            "detail":format!("Install Python 3 in {distro} so Launcher can connect to Docker Engine."),"manualUrl":ENGINE_GUIDE,"setupActionLabel":"Setup Agent Zero",
            "manualCommand":"sudo apt-get update && sudo apt-get install -y python3"});
    }
    let detail = if wsl_check(
        distro,
        true,
        "docker -H unix:///var/run/docker.sock info >/dev/null 2>&1",
    )
    .await
    {
        format!("Connect to the Agent Zero runtime in {distro}.")
    } else {
        format!("Start the Agent Zero runtime in {distro}.")
    };
    json!({"state":"engine_stopped","mode":"wsl_engine","distro":distro,"detail":detail})
}

impl Service {
    pub(super) async fn platform_assessment(&self, desktop_only: bool) -> Result<Value> {
        if self.smoke {
            return Ok(Value::Null);
        }
        let client = is_client().await?;
        let desktop = client && desktop_path().await.is_some();
        if desktop_only {
            // Checking the optional stopped Desktop picker entry must not
            // wake a dormant WSL distro beside a working alternative.
            return Ok(if desktop {
                desktop_stopped()
            } else {
                Value::Null
            });
        }
        let listing = wsl_list().await;
        if client {
            let preferred = env::var_os("A0_WSL_DOCKER_DISTRO").unwrap_or_default();
            let preferred = preferred
                .to_str()
                .ok_or_else(|| {
                    error(
                        "RUNTIME_UNSUPPORTED",
                        "Invalid A0_WSL_DOCKER_DISTRO setting.",
                    )
                })?
                .trim();
            if let Some(distro) = listing
                .as_deref()
                .and_then(|list| wsl::select_distro(list, preferred, false))
            {
                return Ok(assess_distro(&distro, desktop).await);
            }
            if desktop {
                return Ok(desktop_stopped());
            }
            if !preferred.is_empty() {
                return Ok(json!({"state":"manual_install","manualUrl":WSL_GUIDE,
                    "detail":"The selected WSL2 distribution is unavailable. Check A0_WSL_DOCKER_DISTRO and refresh."}));
            }
        }
        let enabled = match listing.as_deref() {
            Some(list) => features_enabled(list).await,
            None => false,
        };
        Ok(if client {
            client_setup(enabled)
        } else {
            server_assessment(listing.as_deref(), enabled)
        })
    }

    pub(super) async fn platform_provision(
        &self,
        assessment: &Value,
        op: &Operation,
    ) -> Result<Value> {
        ensure!(
            !self.smoke,
            error(
                "RUNTIME_UNSUPPORTED",
                "Runtime Setup is disabled during smoke testing."
            )
        );
        tokio::select! {
            biased;
            _=op.cancel.cancelled()=>Err(error("OP_CANCELED","Canceled")),
            result=self.provision_windows(assessment,op)=>result
        }
    }

    async fn provision_windows(&self, assessment: &Value, op: &Operation) -> Result<Value> {
        let distro = text(&assessment["distro"]);
        let mode = text(&assessment["mode"]);
        let state = text(&assessment["state"]);
        let distro = match (mode, state) {
            ("docker_desktop", "engine_stopped") => return start_desktop(op).await,
            ("wsl_feature", "not_provisioned") => return elevation::install(op).await,
            ("wsl_distribution", "not_provisioned") => {
                ubuntu::import(&self.data.join("runtime"), op).await?;
                ubuntu::install_engine("Ubuntu", true, op).await?;
                "Ubuntu"
            }
            ("wsl_engine", "not_provisioned" | "engine_stopped")
            | ("wsl_bridge_dependency", "not_provisioned") => {
                // Recheck an exact match before mutating a user distribution.
                ensure!(
                    !distro.is_empty()
                        && wsl_list()
                            .await
                            .and_then(|list| wsl::select_distro(&list, distro, false))
                            .as_deref()
                            == Some(distro),
                    error(
                        "RUNTIME_UNSUPPORTED",
                        "The selected WSL2 distribution is no longer available."
                    )
                );
                if mode == "wsl_bridge_dependency" {
                    ubuntu::install_python(distro, op).await?;
                } else if state == "not_provisioned" {
                    ubuntu::install_engine(distro, false, op).await?;
                }
                distro
            }
            _ => return Err(error("RUNTIME_UNSUPPORTED", text(&assessment["detail"]))),
        };
        op.runtime_progress("Starting WSL Docker Engine", None, "start_wsl_engine");
        ubuntu::start(distro).await?;
        op.runtime_progress("Starting local Docker bridge", None, "start_bridge");
        self.ensure_wsl_proxy(distro).await?;
        ensure!(
            wait_for_endpoint(BRIDGE, 15).await,
            error(
                "RUNTIME_START_FAILED",
                "The local WSL Docker bridge did not become reachable."
            )
        );
        Ok(json!({"endpoint":{"kind":"tcp","host":"127.0.0.1","port":23750,"dockerHost":BRIDGE}}))
    }
}

#[cfg(test)]
mod tests;
