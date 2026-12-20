use super::{FileKind, Operation, Service, Target, canceled, command, error, specs, text};
use anyhow::{Result, ensure};
use std::{
    env,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, task::spawn_blocking};

pub(super) const NOT_FOUND: &str = "Docker CLI was not found. Finish Docker Setup, then try again.";

fn on_path(name: &str) -> Option<PathBuf> {
    let bin = format!("{name}{}", env::consts::EXE_SUFFIX);
    env::split_paths(&env::var_os("PATH")?)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&bin))
        .find(|p| p.is_file())
}

#[cfg(target_os = "macos")]
fn candidates() -> Vec<PathBuf> {
    let mut paths = vec![
        "/opt/homebrew/bin/docker".into(),
        "/usr/local/bin/docker".into(),
        "/usr/bin/docker".into(),
        "/Applications/Docker.app/Contents/Resources/bin/docker".into(),
    ];
    if let Some(home) = dirs::home_dir() {
        paths.push(home.join("Applications/Docker.app/Contents/Resources/bin/docker"));
    }
    paths
}

#[cfg(windows)]
fn candidates() -> Vec<PathBuf> {
    let mut paths: Vec<_> = ["ProgramFiles", "ProgramW6432"]
        .map(|name| {
            env::var_os(name)
                .map(PathBuf::from)
                .unwrap_or_else(|| r"C:\Program Files".into())
                .join(r"Docker\Docker\resources\bin\docker.exe")
        })
        .into();
    if let Some(dir) = dirs::data_local_dir() {
        paths.push(dir.join(r"Programs\DockerDesktop\resources\bin\docker.exe"));
        paths.push(dir.join(r"Docker\resources\bin\docker.exe"));
    }
    paths.push(r"C:\ProgramData\DockerDesktop\version-bin\docker.exe".into());
    paths
}

#[cfg(not(any(windows, target_os = "macos")))]
fn candidates() -> Vec<PathBuf> {
    [
        "/usr/bin/docker",
        "/usr/local/bin/docker",
        "/snap/bin/docker",
    ]
    .map(PathBuf::from)
    .into()
}

// GUI launches often omit Homebrew and Docker Desktop from PATH. Only
// search absolute PATH entries and the standard Docker install locations.
pub(in crate::service) async fn credential_helper(name: &str) -> Option<PathBuf> {
    let bin = format!("docker-credential-{name}");
    spawn_blocking(move || {
        on_path(&bin).or_else(|| {
            let file = format!("{bin}{}", env::consts::EXE_SUFFIX);
            candidates()
                .into_iter()
                .map(|p| p.with_file_name(&file))
                .find(|p| p.is_absolute() && p.is_file())
        })
    })
    .await
    .ok()
    .flatten()
}

#[cfg(target_os = "macos")]
fn managed_docker(data: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = data.join("runtime/bin");
    let path = dir.join("docker");
    let file = path.symlink_metadata().ok()?;
    (data.is_absolute()
        && file.is_file()
        && file.permissions().mode() & 0o111 != 0
        && dir.symlink_metadata().ok()?.is_dir()
        && data.join("runtime").symlink_metadata().ok()?.is_dir())
    .then_some(path)
}

impl Service {
    pub(in crate::service) async fn docker_cli(&self) -> Result<PathBuf> {
        #[cfg(target_os = "macos")]
        let data = self.data.clone();
        spawn_blocking(move || {
            let installed = ["A0_DOCKER_CLI_PATH", "DOCKER_CLI_PATH"]
                .into_iter()
                .filter_map(env::var_os)
                .map(PathBuf::from)
                .find(|path| path.is_absolute() && path.is_file())
                .or_else(|| on_path("docker"))
                .or_else(|| {
                    candidates()
                        .into_iter()
                        .find(|p| p.is_absolute() && p.is_file())
                });
            #[cfg(target_os = "macos")]
            let installed = installed.or_else(|| managed_docker(&data));
            installed.ok_or_else(|| error("TERMINAL_UNAVAILABLE", NOT_FOUND))
        })
        .await?
    }

    pub(super) async fn execute_project(
        &self,
        request: &Request,
        op: Option<&Operation>,
    ) -> Result<String> {
        let runtime = async {
            let env = self.discover(false).await?;
            let cli = self
                .docker_cli()
                .await
                .map_err(|_| error("DOCKER_CLI_NOT_FOUND", NOT_FOUND))?;
            Ok((cli, text(&env["dockerHost"]["raw"]).to_owned()))
        };
        request.run(runtime, op, &self.closing).await
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Validate,
    Logs,
    Build,
    Up,
    Stop,
    Down,
}

impl Action {
    pub fn parse(name: &str, inspection: bool) -> Result<Self> {
        match (name, inspection) {
            ("validate", true) => Ok(Self::Validate),
            ("logs", true) => Ok(Self::Logs),
            ("build", false) => Ok(Self::Build),
            ("up", false) => Ok(Self::Up),
            ("stop", false) => Ok(Self::Stop),
            ("down", false) => Ok(Self::Down),
            _ => Err(error("INVALID_INPUT", "Invalid developer project action")),
        }
    }

    pub fn labels(self) -> (&'static str, &'static str) {
        match self {
            Self::Build => ("Building project", "Build complete"),
            Self::Up => ("Starting project", "Project started"),
            Self::Stop => ("Stopping project", "Project stopped"),
            Self::Down => ("Taking project down", "Project removed"),
            Self::Validate | Self::Logs => ("", ""),
        }
    }

    fn compose_args(self) -> &'static [&'static str] {
        match self {
            Self::Validate => &["config", "--quiet"],
            Self::Logs => &["logs", "--no-color", "--tail", "200"],
            Self::Build => &["build"],
            Self::Up => &["up", "--detach"],
            Self::Stop => &["stop"],
            Self::Down => &["down"],
        }
    }
}

pub(super) struct Request {
    pub target: Target,
    action: Action,
    tag: String,
}

fn docker(binary: &Path, host: &str) -> Command {
    let mut cmd = command(binary);
    if !host.is_empty() {
        // An inherited context would otherwise take precedence over the
        // endpoint selected in the Launcher.
        cmd.env_remove("DOCKER_CONTEXT").env("DOCKER_HOST", host);
    }
    cmd
}

impl Request {
    pub fn new(target: Target, action: Action, tag: &str) -> Result<Self> {
        ensure!(
            matches!(target.kind, FileKind::Dockerfile | FileKind::Compose),
            error("INVALID_INPUT", "Choose a Dockerfile or Compose YAML file.")
        );
        ensure!(
            target.kind == FileKind::Compose || matches!(action, Action::Validate | Action::Build),
            error("INVALID_ACTION", "This action requires a Compose file.")
        );
        let tag = if target.kind == FileKind::Dockerfile && action == Action::Build {
            ensure!(
                !tag.trim().is_empty(),
                error("INVALID_IMAGE", "Invalid image name.")
            );
            let spec = specs::activation_image("", "", tag)?;
            text(&spec["imageRef"]).to_owned()
        } else {
            String::new()
        };
        Ok(Self {
            target,
            action,
            tag,
        })
    }

    pub(super) fn build_command(&self, binary: &Path, host: &str, legacy: bool) -> Command {
        let root = &self.target.root;
        let file = root.join(&self.target.name);
        let mut cmd = docker(binary, host);
        cmd.current_dir(root);
        if self.target.kind == FileKind::Dockerfile {
            cmd.arg("build");
            if self.action == Action::Validate {
                cmd.arg("--check");
            }
            cmd.arg("--file").arg(file);
            if self.action == Action::Build {
                cmd.arg("--tag").arg(&self.tag);
            }
            cmd.arg(root);
        } else {
            if legacy {
                cmd.arg("--no-ansi");
            } else {
                cmd.args(["compose", "--ansi", "never"]);
            }
            cmd.arg("--project-directory")
                .arg(root)
                .arg("--file")
                .arg(file)
                .args(self.action.compose_args());
        }
        cmd
    }

    pub(super) async fn run(
        &self,
        runtime: impl Future<Output = Result<(PathBuf, String)>>,
        op: Option<&Operation>,
        closing: &tokio_util::sync::CancellationToken,
    ) -> Result<String> {
        let cancel = op.map_or(closing, |op| &op.cancel);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(canceled()),
            _ = self.target.cancel.cancelled() => Err(canceled()),
            result = async {
                let (binary,host) = runtime.await?;
                self.execute(&binary,&host,op).await
            } => result
        }
    }

    async fn execute(&self, binary: &Path, host: &str, op: Option<&Operation>) -> Result<String> {
        let mut legacy = None;
        let mut check = docker(binary, host);
        let probe = Duration::from_secs(5);
        if self.target.kind == FileKind::Compose {
            check.args(["compose", "version"]);
            if super::output::run(check, probe, None).await.is_err() {
                legacy = spawn_blocking(|| on_path("docker-compose")).await?;
                ensure!(
                    legacy.is_some(),
                    error(
                        "COMPOSE_UNAVAILABLE",
                        "Docker Compose is not installed. Install the Docker Compose plugin, then try again."
                    )
                );
            }
        } else if self.action == Action::Validate {
            check.args(["build", "--help"]);
            let help = super::output::run(check, probe, None).await?;
            ensure!(
                help.split_whitespace().any(|s| s == "--check"),
                error(
                    "DOCKERFILE_CHECK_UNAVAILABLE",
                    "Dockerfile checks require Docker Buildx. Use Build to validate this Dockerfile with the selected runtime."
                )
            );
        }
        // Revalidate again after discovery and CLI probes in case the project
        // or selected file changed while the operation was queued.
        self.target.check().await?;
        let cmd = self.build_command(legacy.as_deref().unwrap_or(binary), host, legacy.is_some());
        let seconds = match self.action {
            Action::Logs => 30,
            Action::Validate => 60,
            _ => 30 * 60,
        };
        super::output::run(cmd, Duration::from_secs(seconds), op).await
    }
}

pub(super) fn last_line(output: &str, limit: usize) -> String {
    output
        .lines()
        .rev()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or_default()
        .chars()
        .take(limit)
        .collect()
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn managed_docker_requires_a_regular_executable() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("runtime/bin/docker");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"fixture").unwrap();
    assert_eq!(managed_docker(dir.path()), None);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(managed_docker(dir.path()).as_ref(), Some(&path));
    std::fs::rename(&path, path.with_file_name("other")).unwrap();
    symlink("other", &path).unwrap();
    assert_eq!(managed_docker(dir.path()), None);
}
