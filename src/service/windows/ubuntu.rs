//! Keep downloaded archives in Launcher data. Registered WSL disks belong
//! to the user and must survive an uninstall or profile reset.
use super::super::{read_bounded, runtime};
use super::{Operation, error, local_app_data, run, wsl_cmd};
use anyhow::{Context, Result, ensure};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{fs, process::Command};

const BASE: &str = "https://cloud-images.ubuntu.com/wsl/releases/24.04/current/";
const MAX_ROOTFS: u64 = 2 * 1024 * 1024 * 1024;
const SETUP_ERROR: &str = "RUNTIME_PROVISION_FAILED";
const FOLDER_EXISTS: &str =
    "The Ubuntu runtime folder already exists. Preserve or move that folder before retrying.";

fn checksum<'a>(sums: &'a str, filename: &str) -> Option<&'a str> {
    sums.lines().find_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let digest = fields.next()?;
        let name = fields.next()?;
        let name = name.strip_prefix('*').unwrap_or(name);
        (digest.len() == 64
            && digest.bytes().all(|b| b.is_ascii_hexdigit())
            && fields.next().is_none()
            && name == filename)
            .then_some(digest)
    })
}

async fn download_rootfs(cache: &Path, op: &Operation) -> Result<PathBuf> {
    let arch = match crate::updater::update_arch()? {
        "x64" => "amd64",
        "arm64" => "arm64",
        _ => {
            return Err(error(
                "RUNTIME_UNSUPPORTED",
                "Unsupported Windows architecture.",
            ));
        }
    };
    let filename = format!("ubuntu-noble-wsl-{arch}-wsl.rootfs.tar.gz");
    let response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?
        .get(format!("{BASE}SHA256SUMS"))
        .send()
        .await?;
    ensure!(
        response.status() == 200,
        error("DOWNLOAD_FAILED", "Ubuntu image checksum is unavailable.")
    );
    let sums = read_bounded(response, 1024 * 1024).await?;
    let digest = checksum(std::str::from_utf8(&sums)?, &filename)
        .ok_or_else(|| error("DOWNLOAD_FAILED", "Ubuntu image checksum is unavailable."))?;
    let rootfs = cache.join(&filename);
    runtime::download(
        &format!("{BASE}{filename}"),
        &rootfs,
        digest,
        MAX_ROOTFS,
        op,
    )
    .await?;
    Ok(rootfs)
}

fn location(local: &Path) -> PathBuf {
    local.join("agent-zero").join("wsl").join("Ubuntu")
}

async fn require_unused(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path).await {
        Ok(_) => Err(error(SETUP_ERROR, FOLDER_EXISTS)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn import_command(path: &Path, rootfs: &Path) -> Command {
    let mut cmd = super::command("wsl.exe");
    cmd.args(["--import", "Ubuntu"])
        .arg(path)
        .arg(rootfs)
        .args(["--version", "2"]);
    cmd
}

pub(super) async fn import(cache: &Path, op: &Operation) -> Result<()> {
    op.runtime_progress("Installing Ubuntu", None, "install_ubuntu");
    let path = location(&local_app_data().context("Windows local data directory unavailable")?);
    require_unused(&path).await?;
    let rootfs = download_rootfs(cache, op).await?;
    op.runtime_progress("Preparing Ubuntu", None, "prepare_ubuntu");
    fs::create_dir_all(path.parent().context("Missing WSL parent folder")?).await?;
    // Reserve the leaf atomically. Another setup may have completed during
    // the download. Never replace, merge or recursively remove a user VHDX.
    fs::create_dir(&path).await.map_err(|e| {
        if e.kind() == ErrorKind::AlreadyExists {
            error(SETUP_ERROR, FOLDER_EXISTS)
        } else {
            e.into()
        }
    })?;
    let result = run(
        &mut import_command(&path, &rootfs),
        Duration::from_secs(20 * 60),
        4096,
    )
    .await;
    if !result.is_ok_and(|output| output.status.success()) {
        // Only an empty reservation can be removed after a failed import.
        let _ = fs::remove_dir(&path).await;
        return Err(error(SETUP_ERROR, "Could not install Ubuntu for WSL."));
    }
    Ok(())
}

fn engine_script(fresh: bool) -> (String, Duration) {
    // Reject an unrelated distribution before making package changes. A
    // previously installed Engine can still be started on any WSL2 distro.
    let prepare = r#"set -eu
. /etc/os-release
[ "${ID:-}" = ubuntu ] || [ -n "${UBUNTU_CODENAME:-}" ] || exit 42
codename="${UBUNTU_CODENAME:-${VERSION_CODENAME:-}}"
[ -n "$codename" ] || exit 42
export DEBIAN_FRONTEND=noninteractive
apt-get update
"#;
    let upgrade = if fresh { "apt-get upgrade -y\n" } else { "" };
    let install = r#"apt-get install -y ca-certificates curl python3
for pkg in docker.io docker-compose docker-compose-v2 docker-doc podman-docker containerd runc; do
  apt-get remove -y "$pkg" >/dev/null 2>&1 || true
done
install -m 0755 -d /etc/apt/keyrings
curl -fsSL https://download.docker.com/linux/ubuntu/gpg -o /etc/apt/keyrings/docker.asc
chmod a+r /etc/apt/keyrings/docker.asc
arch="$(dpkg --print-architecture)"
cat > /etc/apt/sources.list.d/docker.sources <<EOF
Types: deb
URIs: https://download.docker.com/linux/ubuntu
Suites: $codename
Components: stable
Architectures: $arch
Signed-By: /etc/apt/keyrings/docker.asc
EOF
apt-get update
apt-get install -y docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
"#;
    let minutes = if fresh { 40 } else { 20 };
    (
        [prepare, upgrade, install].concat(),
        Duration::from_secs(minutes * 60),
    )
}

pub(super) async fn install_engine(distro: &str, fresh: bool, op: &Operation) -> Result<()> {
    op.runtime_progress("Installing Docker Engine", None, "install_engine");
    let (script, limit) = engine_script(fresh);
    let result = run(&mut wsl_cmd(distro, true, &script)?, limit, 4096).await?;
    ensure!(
        result.status.code() != Some(42),
        error(
            "RUNTIME_UNSUPPORTED",
            "Automatic Docker Engine installation requires Ubuntu. Install Docker Engine in the selected WSL2 distribution, then refresh."
        )
    );
    ensure!(
        result.status.success(),
        error(SETUP_ERROR, "Could not install Docker Engine inside WSL.")
    );
    Ok(())
}

pub(super) async fn install_python(distro: &str, op: &Operation) -> Result<()> {
    op.runtime_progress("Installing bridge dependency", None, "install_engine");
    let script = "set -eu\nexport DEBIAN_FRONTEND=noninteractive\napt-get update\napt-get install -y python3";
    let result = run(
        &mut wsl_cmd(distro, true, script)?,
        Duration::from_secs(10 * 60),
        4096,
    )
    .await?;
    ensure!(
        result.status.success(),
        error(SETUP_ERROR, "Could not install WSL bridge dependencies.")
    );
    Ok(())
}

const START: &str = r#"set -eu
ready() { docker -H unix:///var/run/docker.sock info >/dev/null 2>&1; }
if ready; then exit 0; fi
if command -v systemctl >/dev/null && [ "$(ps -p 1 -o comm= 2>/dev/null)" = systemd ]; then
  systemctl reset-failed docker || true
  systemctl start docker || systemctl restart docker
elif command -v service >/dev/null; then
  service docker start || service docker restart
else
  dockerd </dev/null >/var/log/a0-dockerd.log 2>&1 &
fi
tries=0
until ready; do
  tries=$((tries+1))
  [ "$tries" -lt 60 ] || exit 1
  sleep 1
done
"#;

pub(super) async fn start(distro: &str) -> Result<()> {
    let output = run(
        &mut wsl_cmd(distro, true, START)?,
        Duration::from_secs(120),
        4096,
    )
    .await?;
    ensure!(
        output.status.success(),
        error(
            "RUNTIME_START_FAILED",
            "Could not start Docker Engine inside WSL."
        )
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_exact_ubuntu_architecture_and_full_sha_are_accepted() {
        let file = "ubuntu-noble-wsl-arm64-wsl.rootfs.tar.gz";
        let digest = "a0".repeat(32);
        let sums = format!(
            "{} *{}\n{digest} *{file}\n",
            "f".repeat(64),
            file.replace("arm64", "amd64")
        );
        assert_eq!(checksum(&sums, file), Some(digest.as_str()));
        for invalid in [
            format!("{digest} *{file}.part"),
            format!("{digest} *{file} extra"),
            format!("{} *{file}", "g".repeat(64)),
            format!("abcd {file}"),
        ] {
            assert!(checksum(&invalid, file).is_none());
        }
    }

    #[tokio::test]
    async fn preserves_user_storage_and_passes_paths_as_separate_arguments() {
        let dir = tempfile::tempdir().unwrap();
        let local = dir.path().join("User's Local AppData");
        let path = location(&local);
        let archive = dir.path().join("profile/runtime/rootfs.tar.gz");
        assert!(path.starts_with(&local));
        require_unused(&path).await.unwrap();
        fs::create_dir_all(&path).await.unwrap();
        let data = path.join("ext4.vhdx");
        fs::write(&data, b"existing").await.unwrap();
        assert!(require_unused(&path).await.is_err());
        assert_eq!(fs::read(&data).await.unwrap(), b"existing");
        let cmd = import_command(&path, &archive);
        let args = cmd.as_std().get_args().collect::<Vec<_>>();
        assert_eq!(
            args,
            [
                "--import",
                "Ubuntu",
                path.to_str().unwrap(),
                archive.to_str().unwrap(),
                "--version",
                "2"
            ]
        );
    }

    #[test]
    fn upgrades_only_a_freshly_imported_ubuntu() {
        for fresh in [true, false] {
            let (script, limit) = engine_script(fresh);
            assert_eq!(script.contains("apt-get upgrade -y"), fresh);
            assert_eq!(limit.as_secs(), if fresh { 2400 } else { 1200 });
            assert!(script.contains("ca-certificates curl python3"));
            assert!(script.contains("https://download.docker.com/linux/ubuntu"));
            assert!(script.contains("docker-ce docker-ce-cli containerd.io"));
        }
        assert!(!START.contains("tcp://"));
        assert!(START.contains("unix:///var/run/docker.sock"));
    }
}
