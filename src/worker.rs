//! A private, supervised adapter for the existing Docker Manager and A0 CLI.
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

pub const MAX_FRAME: u64 = 64 * 1024 * 1024;

pub struct Resources {
    pub root: PathBuf,
    node: PathBuf,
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

        let packaged = bundled.join("shell/main.js").is_file();
        let (root, node) = if packaged {
            let root = bundled.canonicalize()?;
            let node = root.join(if cfg!(windows) { "node.exe" } else { "node" });
            if !node.is_file() {
                bail!("The bundled Node runtime is missing. Reinstall Launcher.");
            }
            (root, node)
        } else {
            // Never run JavaScript from the launch directory of an installed build.
            let src = Path::new(env!("CARGO_MANIFEST_DIR"));
            if !cfg!(debug_assertions) && !dir.starts_with(src.join("target")) {
                bail!("Launcher resources are missing. Reinstall Launcher.");
            }
            (src.to_path_buf(), PathBuf::from("node"))
        };
        let scratch = tempfile::Builder::new().prefix("a0-launcher-").tempdir()?;
        let data = if smoke {
            scratch.path().join("test-profile")
        } else {
            paths::user_data_dir()?
        };
        fs::create_dir_all(&data)?;
        Ok(Self {
            root,
            node,
            packaged,
            data,
            smoke,
            scratch,
        })
    }

    fn command(&self) -> Result<Command> {
        let mut cmd = Command::new(&self.node);
        cmd.arg(self.root.join("shell/main.js"))
            .args(
                env::args_os()
                    .skip(1)
                    .filter(|arg| arg.to_string_lossy().starts_with("--a0-resume-")),
            )
            .env("A0_LAUNCHER_DATA_DIR", &self.data)
            .env("A0_LAUNCHER_SCRATCH_DIR", self.scratch.path())
            .env("A0_LAUNCHER_EXECUTABLE", env::current_exe()?)
            .env(
                "A0_LAUNCHER_PACKAGED",
                if self.packaged { "1" } else { "0" },
            )
            .env("A0_LAUNCHER_SMOKE", if self.smoke { "1" } else { "0" })
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(downloads) = dirs::download_dir() {
            cmd.env("A0_LAUNCHER_DOWNLOADS", downloads);
        }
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
        #[cfg(target_os = "linux")]
        crate::desktop::restore_session_backends(&mut cmd);
        Ok(cmd)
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
            .command()?
            .spawn()
            .context("Could not start the Launcher service")?;
        let mut input = child.stdin.take().context("Missing service input")?;
        let mut output = BufReader::new(child.stdout.take().context("Missing service output")?);
        let (write_tx, write_rx) = mpsc::channel::<Value>();
        let pipe = Pipe(write_tx);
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
                            | "applyUpdate"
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
                            "updateCapabilities" | "applyUpdate" => {
                                crate::updater::handle(action, payload)
                            }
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
            let until = Instant::now() + Duration::from_millis(9500);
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
