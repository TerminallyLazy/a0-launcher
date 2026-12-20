//! The Launcher runs a second copy of its Rust executable for background work.
//! No network listener, shell command interpreter or renderer-provided process
//! options. The worker can request native services, web content cannot.
use crate::{State, credentials, paths};
use anyhow::{Context, Result, bail};
use rune::AppHandle;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use crate::service::MAX_FRAME;

// Allow the service to drain Docker operations, close WSL, and flush IPC
// before falling back to a forced shutdown. Idle launches still quit at once.
pub const QUIT_GRACE: Duration =
    crate::service::ROLLBACK_GRACE.saturating_add(Duration::from_secs(4));

// Prepare the desktop environment before adding command-specific variables.
// Rune's AppImage scrub replaces the entire environment on the command.
#[cfg(target_os = "linux")]
pub(crate) fn prepare_linux_environment(cmd: &mut Command) {
    use rune_update::linux::env::{apply_scrubbed_env, exe_is_inside_appdir};

    if let Some(appdir) = env::var_os("APPDIR").map(PathBuf::from)
        && let Ok(exe) = env::current_exe()
        && exe_is_inside_appdir(&exe, Some(&appdir))
    {
        apply_scrubbed_env(cmd, Some(&appdir), None);
        // The Rune updater sets this for a relaunch. Desktop programs should
        // keep any user preference instead.
        match env::var_os("APPIMAGELAUNCHER_DISABLE") {
            Some(value) => cmd.env("APPIMAGELAUNCHER_DISABLE", value),
            None => cmd.env_remove("APPIMAGELAUNCHER_DISABLE"),
        };
        cmd.env_remove("APPIMAGE_EXTRACT_AND_RUN");
    }
    crate::desktop::restore_session_backends(cmd);
}

// The JSON boundary requires reversible Unicode paths. Never silently select
// a different profile or executable by replacing unrepresentable characters.
fn worker_path(path: &Path) -> bool {
    path.is_absolute() && path.to_str().is_some_and(|s| !s.contains('\0'))
}

fn set_downloads(cmd: &mut Command, downloads: Option<PathBuf>) {
    if let Some(dir) = downloads.filter(|p| worker_path(p)) {
        cmd.env("A0_LAUNCHER_DOWNLOADS", dir);
    } else {
        // Use the service's default instead of inheriting a stale override.
        cmd.env_remove("A0_LAUNCHER_DOWNLOADS");
    }
}

pub struct Resources {
    pub root: PathBuf,
    executable: PathBuf,
    pub packaged: bool,
    pub data: PathBuf,
    pub smoke: bool,
    scratch: tempfile::TempDir,
}

impl Resources {
    pub fn locate(smoke: bool) -> Result<Self> {
        let exe = env::current_exe()?;
        let dir = exe.parent().context("Application directory not found")?;
        #[cfg(target_os = "macos")]
        let bundled = dir.join("../Resources/launcher");
        #[cfg(target_os = "windows")]
        let bundled = dir.join("launcher");
        #[cfg(target_os = "linux")]
        let bundled = dir.join("../share/a0-launcher/launcher");

        let packaged = bundled.join("package.json").is_file();
        let root = if packaged {
            let root = bundled.canonicalize()?;
            if !root.join("app/assets/setup-showcase/slides.json").is_file()
                || !root.join("shell/build-info.json").is_file()
                || !root.join("shell/assets/icon.png").is_file()
                || crate::showcase::FILES
                    .iter()
                    .any(|name| !root.join("app/assets/setup-showcase").join(name).is_file())
            {
                bail!("The Launcher resources are incomplete. Reinstall Launcher.");
            }
            root
        } else {
            // Never use the launch directory as an installed build’s resource root.
            let src = Path::new(env!("CARGO_MANIFEST_DIR"));
            if !cfg!(debug_assertions) && !dir.starts_with(src.join("target")) {
                bail!("Launcher resources are missing. Reinstall Launcher.");
            }
            src.to_path_buf()
        };
        let scratch = tempfile::Builder::new().prefix("a0-launcher-").tempdir()?;
        let data = if smoke {
            scratch.path().join("test-profile")
        } else {
            paths::user_data_dir()?
        };
        for (kind, path) in [
            ("profile", data.as_path()),
            ("temporary directory", scratch.path()),
            ("resources", root.as_path()),
            ("executable", exe.as_path()),
        ] {
            if !worker_path(path) {
                bail!("The Launcher {kind} path must be absolute and use a Unicode name.");
            }
        }
        fs::create_dir_all(&data)?;
        Ok(Self {
            root,
            executable: exe,
            packaged,
            data,
            smoke,
            scratch,
        })
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.executable);
        // The private service needs the same AppImage loader as the UI. Strip
        // that environment only when the service launches external programs.
        #[cfg(target_os = "linux")]
        crate::desktop::restore_session_backends(&mut cmd);
        cmd.arg("--launcher-service")
            .env("A0_LAUNCHER_RESOURCES", &self.root)
            .args(
                env::args_os()
                    .skip(1)
                    .filter(|arg| arg.to_string_lossy().starts_with("--a0-resume-")),
            )
            .env("A0_LAUNCHER_DATA_DIR", &self.data)
            .env("A0_LAUNCHER_SCRATCH_DIR", self.scratch.path())
            .env("A0_LAUNCHER_EXECUTABLE", &self.executable)
            .env(
                "A0_LAUNCHER_PACKAGED",
                if self.packaged { "1" } else { "0" },
            )
            .env("A0_LAUNCHER_SMOKE", if self.smoke { "1" } else { "0" })
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        set_downloads(&mut cmd, dirs::download_dir());
        if self.smoke {
            cmd.env("A0_LAUNCHER_LOCAL_REPO", &self.root)
                .env_remove("A0_CLI_PATH")
                .env_remove("DOCKER_HOST");
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        cmd
    }
}

#[derive(Clone)]
pub struct Pipe(mpsc::Sender<Value>);

impl Pipe {
    pub fn send(&self, message: Value) {
        let _ = self.0.send(message);
    }

    pub fn event(&self, action: &str, payload: Value) {
        self.send(json!({"type":"event", "action":action, "payload":payload}));
    }

    pub fn reply(&self, id: Option<u64>, result: Result<Value, String>) {
        if let Some(id) = id {
            self.send(match result {
                Ok(value) => json!({"type":"result", "id":id, "payload":value}),
                Err(error) => json!({"type":"result", "id":id, "error":error}),
            });
        }
    }
}

pub struct Worker {
    pub pipe: Pipe,
    child: Arc<Mutex<Child>>,
}

impl Worker {
    pub fn launch(resources: &Resources, app: AppHandle<State>) -> Result<Self> {
        let mut child = resources
            .command()
            .spawn()
            .context("Could not start the Launcher service")?;
        let mut input = child.stdin.take().context("Missing service input")?;
        let mut output = BufReader::new(child.stdout.take().context("Missing service output")?);
        let (write_tx, write_rx) = mpsc::channel::<Value>();
        let pipe = Pipe(write_tx);
        pipe.send(json!({"type":"start"}));
        thread::spawn(move || {
            for msg in write_rx {
                if serde_json::to_writer(&mut input, &msg).is_err()
                    || input.write_all(b"\n").is_err()
                {
                    break;
                }
                if msg["type"] == "shutdown" {
                    break;
                }
            }
        });
        let smoke = resources.smoke;
        let outbound = pipe.clone();
        thread::spawn(move || {
            let mut line = Vec::new();
            loop {
                line.clear();
                let Ok(count) = output
                    .by_ref()
                    .take(MAX_FRAME + 1)
                    .read_until(b'\n', &mut line)
                else {
                    break;
                };
                if count == 0 || count as u64 > MAX_FRAME {
                    break;
                }
                let Ok(message) = serde_json::from_slice::<Value>(&line) else {
                    break;
                };
                let action = message["action"].as_str().unwrap_or_default();
                if message["type"] == "native"
                    && matches!(
                        action,
                        "credentialRead"
                            | "credentialWrite"
                            | "credentialDelete"
                            | "accessibilityTrusted"
                            | "microphoneStatus"
                            | "requestMicrophone"
                            | "updateCapabilities"
                            | "openPath"
                    )
                {
                    let pipe = outbound.clone();
                    thread::spawn(move || {
                        let action = message["action"].as_str().unwrap();
                        let payload = &message["payload"];
                        let result = match action {
                            _ if smoke => {
                                Err("Native service disabled during smoke testing.".into())
                            }
                            "credentialRead" | "credentialWrite" | "credentialDelete" => {
                                credentials::handle(action, payload)
                            }
                            "openPath" => crate::open_path::handle(payload),
                            "updateCapabilities" => crate::updater::handle(action, payload),
                            _ => crate::permissions::handle(action, payload),
                        };
                        pipe.reply(message["id"].as_u64(), result);
                    });
                } else {
                    app.update_if(move |s, tx| s.receive(message, tx));
                }
            }
            outbound.send(json!({"type":"shutdown"}));
            app.update(|s, _| {
                if !s.closing && s.splash.error.is_none() {
                    s.fail("Launcher service stopped. Check the installation and reopen Launcher.");
                }
            });
        });
        Ok(Self {
            pipe,
            child: Arc::new(Mutex::new(child)),
        })
    }

    pub fn shutdown(&self, done: rune::QuitCleanup) {
        let child = self.child.clone();
        self.pipe.send(json!({"type":"shutdown"}));
        thread::spawn(move || {
            let until = Instant::now() + QUIT_GRACE - Duration::from_millis(500);
            loop {
                if let Ok(mut child) = child.lock() {
                    if !matches!(child.try_wait(), Ok(None)) {
                        break;
                    }
                    if Instant::now() >= until {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                } else {
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }
            done.finish();
        });
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // Covers forced window teardown when an OS session skips quit callbacks.
        self.pipe.send(json!({"type":"shutdown"}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn required_paths_round_trip_through_the_worker_command() {
        let resources = Resources::locate(true).unwrap();
        let command = resources.command();
        assert_eq!(
            command.get_args().next(),
            Some(std::ffi::OsStr::new("--launcher-service"))
        );
        assert_eq!(command.get_program(), resources.executable);
        for (key, path) in [
            ("A0_LAUNCHER_RESOURCES", resources.root.as_path()),
            ("A0_LAUNCHER_DATA_DIR", resources.data.as_path()),
            ("A0_LAUNCHER_SCRATCH_DIR", resources.scratch.path()),
            ("A0_LAUNCHER_EXECUTABLE", resources.executable.as_path()),
            ("A0_LAUNCHER_LOCAL_REPO", resources.root.as_path()),
        ] {
            assert!(
                command
                    .get_envs()
                    .any(|(name, value)| name == key && value == Some(path.as_os_str()))
            );
        }
    }

    #[test]
    fn optional_downloads_require_an_exact_path() {
        let mut command = Command::new("launcher");
        let valid = env::temp_dir().join("Téléchargements");
        set_downloads(&mut command, Some(valid.clone()));
        let key = "A0_LAUNCHER_DOWNLOADS";
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == key && value == Some(valid.as_os_str()))
        );
        set_downloads(&mut command, Some(PathBuf::from("relative")));
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == key && value.is_none())
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let invalid = std::ffi::OsString::from_vec(b"/tmp/\xff".to_vec());
            assert!(!worker_path(Path::new(&invalid)));
        }
    }
}
