//! Background service for the Rune host. The same executable runs a private
//! child over standard streams. The child has no window or listening port.
//! Service state lives on one event loop. Never hold a mutable borrow across
//! an await. Expensive filesystem and compression jobs use the blocking pool.
mod active;
mod backups;
mod catalog;
mod cli;
mod clone_data;
mod creation;
mod dashboard;
mod discovery;
mod dispatch;
mod engine;
mod health;
mod host_access;
pub(crate) use host_access::normalize_host_access_instance;
mod images;
mod inventory;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod live;
mod local;
#[cfg(target_os = "macos")]
mod macos;
mod operations;
mod projects;
mod protocol;
mod registry;
mod replacement;
mod runtime;
pub(crate) use runtime::{setup_target as runtime_target, step_patch as runtime_steps};
mod settings;
mod specs;
mod store;

// Both native forms and the worker validate against the same policy.
// The service still validates each request independently at dispatch.
pub(crate) use auth::same as same_origin;
pub(crate) use dashboard::instance as public_instance;
pub(crate) use projects::MAX_BYTES as PROJECT_FILE_LIMIT;
pub(crate) use releases::tag as launcher_tag;
pub(crate) use specs::{default_name, sanitize_name};
pub(crate) use store::{instance_defaults, normalize_remote_instance_url, pause_remote_access};
pub(crate) fn validate_activation(body: &Value) -> Result<()> {
    specs::activation(body).map(drop)
}
#[cfg(windows)]
mod windows;
mod workspace;
#[cfg(windows)]
mod wsl;
use operations::{Operation, ack, container_id};
mod auth;
mod gateway;
mod host;
mod overlay;
mod process;
mod releases;
mod smoke;
mod tabs;
mod tag;
mod tag_context;
mod tag_shortcut;
mod terminal;

use anyhow::{Context, Result, ensure};
use process::{command, run};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    env, fmt,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

// Docker stop can take ten seconds. Leave a recovery margin for
// deleting the replacement and restarting the original.
pub const ROLLBACK_GRACE: std::time::Duration = std::time::Duration::from_secs(20);

pub const MAX_FRAME: u64 = 64 * 1024 * 1024;

#[derive(Clone)]
struct Service(Rc<State>);

impl std::ops::Deref for Service {
    type Target = State;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

struct State {
    data: PathBuf,
    root: PathBuf,
    scratch: PathBuf,
    downloads: PathBuf,
    executable: PathBuf,
    smoke: bool,
    packaged: bool,
    version: String,
    repo: String,
    showing: Cell<bool>,
    dirty: Cell<bool>,
    closing: CancellationToken,
    bridge: protocol::Bridge,
    store_lock: Arc<Mutex<()>>,
    image_repo: String,
    github_repo: String,
    discovery: discovery::Discovery,
    registry: registry::Registry,
    catalog: catalog::Catalog,
    cli: cli::Cli,
    overlay: overlay::Overlay,
    tag: tag::Tag,
    host: host::Host,
    gateway: gateway::Supervisor,
    tag_shortcut: tag_shortcut::Shortcut,
    projects: projects::Projects,
    health: health::Health,
    #[cfg(windows)]
    wsl: wsl::Wsl,
    settings_gate: Mutex<()>,
    jobs: tokio_util::task::TaskTracker,
    operations: RefCell<operations::Operations>,
    refresh_sequence: Cell<u64>,
    cached: RefCell<Value>,
    tabs: RefCell<tabs::Tabs>,
    updates: releases::Updates,
    #[cfg(test)]
    secrets: RefCell<std::collections::HashMap<String, String>>,
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Only errors constructed explicitly for the dashboard may cross into it.
/// Unexpected errors (including provider responses) can contain secrets.
#[derive(Debug)]
struct UserError {
    code: String,
    message: String,
}
impl fmt::Display for UserError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for UserError {}
fn error(code: &str, message: impl Into<String>) -> anyhow::Error {
    UserError {
        code: code.to_owned(),
        message: message.into(),
    }
    .into()
}
fn code(e: &anyhow::Error) -> &str {
    e.downcast_ref::<UserError>()
        .map(|x| x.code.as_str())
        .unwrap_or("LAUNCHER_ERROR")
}
fn public_error(e: &anyhow::Error) -> Value {
    let message = e
        .downcast_ref::<UserError>()
        .map(|x| x.message.as_str())
        .unwrap_or("Launcher could not complete this request.");
    json!({"code":code(e),"message":message})
}

fn backend(key: &str, default: &str) -> String {
    let value = env::var(key).unwrap_or_default();
    let raw = value.trim();
    let valid = |s: &str| {
        !matches!(s, "" | "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    };
    if raw
        .split_once('/')
        .is_some_and(|(a, b)| valid(a) && valid(b))
    {
        raw.to_string()
    } else {
        default.into()
    }
}

fn absolute(key: &str) -> Result<PathBuf> {
    let path = PathBuf::from(env::var(key)?);
    ensure!(path.is_absolute(), "Expected an absolute Launcher path");
    Ok(path)
}

struct Config {
    data: PathBuf,
    root: PathBuf,
    scratch: PathBuf,
    downloads: PathBuf,
    executable: PathBuf,
    packaged: bool,
    smoke: bool,
    version: String,
    repo: String,
}

impl Config {
    fn from_host() -> Result<Self> {
        let root = absolute("A0_LAUNCHER_RESOURCES")?;
        let scratch = absolute("A0_LAUNCHER_SCRATCH_DIR")?;
        let executable = absolute("A0_LAUNCHER_EXECUTABLE")?;
        ensure!(env::current_exe()? == executable);
        let data = absolute("A0_LAUNCHER_DATA_DIR")?;
        let smoke = env::var("A0_LAUNCHER_SMOKE").as_deref() == Ok("1");
        let packaged = env::var("A0_LAUNCHER_PACKAGED").as_deref() == Ok("1");
        if smoke {
            ensure!(data == scratch.join("test-profile"));
        }
        let downloads = absolute("A0_LAUNCHER_DOWNLOADS").or_else(|_| {
            dirs::home_dir()
                .map(|d| d.join("Downloads"))
                .context("Downloads not found")
        })?;
        let meta: Value = serde_json::from_slice(&std::fs::read(root.join("package.json"))?)?;
        let version = meta["version"]
            .as_str()
            .context("Missing version")?
            .to_owned();
        let repo = releases::repository(&root, packaged);
        Ok(Self {
            data,
            root,
            scratch,
            executable,
            downloads,
            packaged,
            smoke,
            version,
            repo,
        })
    }
}

impl Service {
    fn new(cfg: Config, bridge: protocol::Bridge) -> Self {
        Self(Rc::new(State {
            data: cfg.data,
            root: cfg.root,
            scratch: cfg.scratch,
            downloads: cfg.downloads,
            executable: cfg.executable,
            smoke: cfg.smoke,
            packaged: cfg.packaged,
            version: cfg.version,
            repo: cfg.repo,
            showing: Cell::new(false),
            dirty: Cell::new(false),
            closing: CancellationToken::new(),
            image_repo: backend("A0_BACKEND_IMAGE_REPO", "agent0ai/agent-zero"),
            github_repo: backend("A0_BACKEND_GITHUB_REPO", "agent0ai/agent-zero"),
            #[cfg(windows)]
            wsl: Default::default(),
            settings_gate: Mutex::new(()),
            discovery: Default::default(),
            registry: Default::default(),
            catalog: Default::default(),
            cli: Default::default(),
            overlay: Default::default(),
            tag: Default::default(),
            host: Default::default(),
            gateway: Default::default(),
            tag_shortcut: Default::default(),
            projects: Default::default(),
            health: Default::default(),
            jobs: tokio_util::task::TaskTracker::new(),
            operations: Default::default(),
            refresh_sequence: Cell::new(0),
            cached: Default::default(),
            bridge,
            store_lock: Arc::default(),
            tabs: RefCell::default(),
            updates: Default::default(),
            #[cfg(test)]
            secrets: Default::default(),
        }))
    }

    #[cfg(test)]
    fn fixture(data: &std::path::Path) -> Self {
        Self::new(
            Config {
                root: data.to_owned(),
                data: data.to_owned(),
                scratch: data.to_owned(),
                downloads: data.to_owned(),
                executable: data.join("launcher"),
                packaged: false,
                smoke: false,
                version: "1.11".into(),
                repo: "tests/fixture".into(),
            },
            protocol::Bridge::fixture(),
        )
    }

    fn spawn<F: std::future::Future<Output = ()> + 'static>(&self, future: F) {
        let stop = self.closing.clone();
        tokio::task::spawn_local(async move {
            tokio::select! { biased; _=stop.cancelled()=>{}, _=future=>{} }
        });
    }
}

pub fn run_service() -> Result<()> {
    let cfg = Config::from_host()?;
    let event_loop = std::thread::Builder::new()
        .name("launcher-service".into())
        .stack_size(16 * 1024 * 1024)
        .spawn(move || -> Result<()> {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let result = tokio::task::LocalSet::new().block_on(&rt, protocol::serve(cfg));
            rt.shutdown_timeout(std::time::Duration::from_millis(300));
            result
        })?;
    event_loop
        .join()
        .map_err(|_| anyhow::anyhow!("Service interrupted"))?
}

async fn read_bounded(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response.content_length().is_none_or(|n| n <= limit as u64),
        "Response exceeded size limit"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= limit.saturating_sub(bytes.len()),
            "Response exceeded size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
