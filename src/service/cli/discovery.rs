//! Dashboard installation state is based only on a system command. A
//! development checkout or explicit override can still serve a gateway.
use super::{PROBE_WAIT, Service, probe_cli};
#[cfg(not(windows))]
use super::{command, run};
use std::{
    env,
    path::{Path, PathBuf},
};

const BINARY: &str = if cfg!(windows) { "a0.exe" } else { "a0" };

pub(super) async fn executable(path: &Path) -> bool {
    let Ok(Ok(meta)) = tokio::time::timeout(PROBE_WAIT, tokio::fs::metadata(path)).await else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

pub(super) async fn compatible(path: &Path) -> bool {
    probe_cli(path, &["gateway", "--help"])
        .await
        .is_some_and(|help| {
            ["--gateway-id", "--scopes", "file_read", "file_write"]
                .iter()
                .all(|flag| help.contains(flag))
        })
}

async fn system_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    if let Some(path) = env::var_os("PATH") {
        // Skip relative entries and the process working directory. Avoid
        // interpreting where.exe's console codepage as a Unicode path.
        candidates.extend(
            env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join(BINARY)),
        );
    }
    #[cfg(not(windows))]
    if let Ok(output) = run(
        command("/bin/sh").args(["-lc", "command -v a0"]),
        PROBE_WAIT,
        16384,
    )
    .await
        && output.status.success()
        && let Ok(stdout) = std::str::from_utf8(&output.stdout)
        && let Some(path) = stdout
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| Path::new(line).is_absolute())
    {
        candidates.push(PathBuf::from(path));
    }
    if let Some(home) = dirs::home_dir() {
        candidates.push(home.join(".local/bin").join(BINARY));
    }
    #[cfg(not(windows))]
    candidates
        .extend(["/opt/homebrew/bin/a0", "/usr/local/bin/a0", "/usr/bin/a0"].map(PathBuf::from));
    candidates
}

async fn first(candidates: &[PathBuf], require_gateway: bool) -> Option<PathBuf> {
    for (i, path) in candidates.iter().enumerate() {
        if !candidates[..i].contains(path)
            && executable(path).await
            && (!require_gateway || compatible(path).await)
        {
            return Some(path.clone());
        }
    }
    None
}

fn candidates(
    system: Vec<PathBuf>,
    repo: &Path,
    packaged: bool,
    preferred: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut paths = preferred.into_iter().collect::<Vec<_>>();
    let sibling = repo.parent().map(|root| {
        root.join("a0-connector/.venv")
            .join(if cfg!(windows) { "Scripts" } else { "bin" })
            .join(BINARY)
    });
    if packaged {
        paths.extend(system);
        paths.extend(sibling);
    } else {
        paths.extend(sibling);
        paths.extend(system);
    }
    paths
}

impl Service {
    async fn refresh_command(&self) -> (Option<PathBuf>, Vec<PathBuf>) {
        let paths = system_candidates().await;
        let installed = tokio::time::timeout(PROBE_WAIT, first(&paths, false))
            .await
            .ok()
            .flatten();
        if self.cli.installed.replace(installed.is_some()) != installed.is_some() {
            self.emit_cached();
        }
        (installed, paths)
    }

    pub(super) async fn system_cli(&self) -> Option<PathBuf> {
        self.refresh_command().await.0
    }

    pub(super) async fn locate_cli(&self, require_gateway: bool) -> Option<PathBuf> {
        let (_, system) = self.refresh_command().await;
        let preferred = env::var_os("A0_CLI_PATH")
            .filter(|path| !path.is_empty())
            .and_then(|path| std::path::absolute(path).ok());
        // Installed builds must never pick up a development checkout relative
        // to an arbitrary launch directory.
        let repo = if self.packaged {
            self.root.clone()
        } else {
            std::path::absolute(self.local_root()).unwrap_or_else(|_| self.root.clone())
        };
        let paths = candidates(system, &repo, self.packaged, preferred);
        // Bound the whole PATH search even with disconnected network mounts.
        tokio::time::timeout(PROBE_WAIT * 6, first(&paths, require_gateway))
            .await
            .ok()
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_cli_precedes_development_and_system_command() {
        let repo = Path::new("fixture/launcher");
        let explicit = PathBuf::from("override");
        let system = vec![PathBuf::from("system")];
        let dev = candidates(system.clone(), repo, false, Some(explicit.clone()));
        assert_eq!(dev[0], explicit);
        assert!(dev[1].starts_with("fixture/a0-connector/.venv"));
        assert_eq!(dev[2], system[0]);
        assert_eq!(
            candidates(system.clone(), repo, true, None),
            [system[0].clone(), dev[1].clone()]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn eligible_sibling_follows_an_older_installation() {
        let directory = tempfile::tempdir().unwrap();
        let fixture = |name, script| super::super::tests::script(directory.path(), name, script);
        let older = fixture("old", "echo '--gateway-id --scopes files'");
        let failed = fixture(
            "failed",
            "echo '--gateway-id --scopes file_read file_write'; exit 2",
        );
        let sibling = fixture(
            "a0 dev",
            r#"
            [ "$TERM:$NO_COLOR" = "dumb:1" ] && [ "$*" = "gateway --help" ] || exit 1
            echo '--gateway-id --scopes file_read file_write' >&2"#,
        );
        let paths = vec![older.clone(), failed, sibling.clone()];
        assert_eq!(first(&paths, false).await, Some(older));
        assert_eq!(first(&paths, true).await, Some(sibling));
        assert_eq!(first(&paths[..2], true).await, None);
    }
}
