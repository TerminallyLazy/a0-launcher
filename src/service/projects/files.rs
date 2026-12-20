use super::{error, expired, public_error, spawn_blocking};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

pub(crate) const MAX_BYTES: usize = 1024 * 1024;
const MAX_FILES: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum FileKind {
    Compose,
    Dockerfile,
    DockerIgnore,
    EnvExample,
}

impl FileKind {
    pub fn parse(name: &str) -> Option<Self> {
        if name.trim() != name
            || name.encode_utf16().count() > 180
            || name.contains(['/', '\\', ':'])
            || name.chars().any(char::is_control)
        {
            return None;
        }
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".yaml") || lower.ends_with(".yml") {
            return Some(Self::Compose);
        }
        if let Some(tail) = lower
            .strip_prefix("dockerfile")
            .or_else(|| lower.strip_prefix("containerfile"))
            && (tail.is_empty()
                || (tail.starts_with(['.', '_', '-'])
                    && tail[1..].split('.').all(|part| {
                        !part.is_empty()
                            && part
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                    })))
        {
            return Some(Self::Dockerfile);
        }
        match name {
            ".dockerignore" => Some(Self::DockerIgnore),
            ".env.example" => Some(Self::EnvExample),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Compose => "compose",
            Self::Dockerfile => "dockerfile",
            Self::DockerIgnore => "dockerignore",
            Self::EnvExample => "env_example",
        }
    }
}

pub(super) struct Project {
    pub token: String,
    pub files: HashSet<String>,
    pub cancel: CancellationToken,
    root: PathBuf,
}

#[derive(Clone)]
pub(super) struct Target {
    pub root: PathBuf,
    pub name: String,
    pub kind: FileKind,
    pub cancel: CancellationToken,
    saved: bool,
}

impl Project {
    pub fn target(&self, name: &str, save: bool) -> Result<Target> {
        ensure!(!self.cancel.is_cancelled(), expired());
        let name = name.trim();
        let saved = self.files.contains(name);
        if !save && !saved {
            return Err(error(
                "FILE_NOT_SAVED",
                "Save the selected developer file first.",
            ));
        }
        let kind = FileKind::parse(name).ok_or_else(|| {
            error(
                "UNSUPPORTED_FILE",
                "Use a Dockerfile, Compose YAML, .dockerignore, or .env.example filename.",
            )
        })?;
        Ok(Target {
            root: self.root.clone(),
            name: name.to_owned(),
            kind,
            cancel: self.cancel.clone(),
            saved,
        })
    }
}

fn too_large() -> anyhow::Error {
    error("FILE_TOO_LARGE", "Developer files must be 1 MB or smaller.")
}

fn validate(value: &str) -> Result<()> {
    ensure!(value.len() <= MAX_BYTES, too_large());
    ensure!(
        !value.contains('\0'),
        error("INVALID_INPUT", "Developer files cannot contain NUL bytes.")
    );
    Ok(())
}

pub(super) fn content(body: &Value) -> Result<String> {
    let value = body["content"]
        .as_str()
        .ok_or_else(|| error("INVALID_INPUT", "Invalid file contents."))?;
    validate(value)?;
    Ok(value.to_owned())
}

fn basename(path: &Path) -> Result<&str> {
    path.file_name().and_then(|f| f.to_str()).ok_or_else(|| {
        error(
            "INVALID_INPUT",
            "Choose a file or folder with a Unicode name.",
        )
    })
}

fn project_root(path: &Path) -> Result<PathBuf> {
    let invalid = || error("INVALID_INPUT", "Choose a project folder.");
    ensure!(path.is_absolute(), invalid());
    let root = path.canonicalize().map_err(|_| invalid())?;
    let home = dirs::home_dir().and_then(|p| p.canonicalize().ok());
    ensure!(
        root.parent().is_some() && home.as_deref() != Some(&root),
        error(
            "PROJECT_TOO_BROAD",
            "Choose a dedicated project folder, not a filesystem or home root."
        )
    );
    ensure!(root.is_dir() && root.to_str().is_some(), invalid());
    Ok(root)
}

fn regular(path: &Path) -> Result<fs::Metadata> {
    let invalid = || {
        error(
            "INVALID_INPUT",
            "Developer project entries must be regular files.",
        )
    };
    let meta = path.symlink_metadata().map_err(|_| invalid())?;
    ensure!(meta.is_file(), invalid());
    ensure!(meta.len() <= MAX_BYTES as u64, too_large());
    Ok(meta)
}

fn read(path: &Path) -> Result<String> {
    let meta = regular(path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let current = file.metadata()?;
    ensure!(current.is_file() && current.len() == meta.len(), expired());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            meta.dev() == current.dev() && meta.ino() == current.ino(),
            expired()
        );
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_BYTES, too_large());
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| error("INVALID_ENCODING", "Developer files must use UTF-8."))?
        .trim_start_matches('\u{feff}');
    validate(text)?;
    Ok(text.to_owned())
}

// Keep the chosen file even when the folder contains more than MAX_FILES.
// Ignore subdirectories, links, unrepresentable names, and private .env files.
pub(super) fn load(path: &Path, file: bool, cancel: CancellationToken) -> Result<(Project, Value)> {
    let (root, selected) = if file {
        let name = basename(path)?;
        ensure!(
            FileKind::parse(name).is_some(),
            error(
                "UNSUPPORTED_FILE",
                "Choose a Dockerfile, Compose YAML, .dockerignore, or .env.example file."
            )
        );
        (project_root(path.parent().ok_or_else(expired)?)?, name)
    } else {
        (project_root(path)?, "")
    };

    let mut names = BTreeSet::new();
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string()
            && let Some(kind) = FileKind::parse(&name)
            && entry.file_type()?.is_file()
        {
            names.insert((kind, name.to_lowercase(), name));
            if names.len() > MAX_FILES {
                names.pop_last();
            }
        }
    }

    let mut names: Vec<_> = names
        .into_iter()
        .map(|(kind, _, name)| (kind, name))
        .collect();
    if let Some(kind) = FileKind::parse(selected)
        && !names.iter().any(|(_, name)| name == selected)
    {
        names.insert(0, (kind, selected.to_owned()));
    }
    let mut project = Project {
        token: uuid::Uuid::new_v4().to_string(),
        files: HashSet::new(),
        root,
        cancel,
    };
    let mut files = Vec::new();
    let mut warnings = Vec::new();
    // JSON escaping can expand 32 MiB of controls beyond the IPC frame limit.
    // Charge the actual encoded size, reserving room for metadata and warnings.
    let mut budget = super::super::MAX_FRAME as usize - 128 * 1024;
    // A directly selected file must fit even if it is last in display order.
    let reserve = if selected.is_empty() {
        0
    } else {
        MAX_BYTES * 6 + 2
    };
    budget -= reserve;
    for (kind, name) in names.into_iter().take(MAX_FILES) {
        ensure!(!project.cancel.is_cancelled(), expired());
        match read(&project.root.join(&name)) {
            Ok(content) => {
                let bytes = serde_json::to_vec(&content)?.len();
                if name == selected {
                    budget += reserve;
                }
                if bytes > budget {
                    warnings.push(format!("{name}: Project files exceed the display limit."));
                    continue;
                }
                budget = budget.saturating_sub(bytes);
                project.files.insert(name.clone());
                files.push(json!({"name":name,"kind":kind.label(),"content":content}));
            }
            Err(e) if name == selected => return Err(e),
            Err(e) => warnings.push(format!(
                "{name}: {}",
                super::text(&public_error(&e)["message"])
            )),
        }
    }
    let reply = json!({"token":project.token,"name":basename(&project.root)?,
        "selectedFile":selected, "files":files, "warnings":warnings});
    Ok((project, reply))
}

impl Target {
    pub async fn check(&self) -> Result<()> {
        let root = self.root.clone();
        let file = root.join(&self.name);
        spawn_blocking(move || {
            ensure!(root.canonicalize()? == root, expired());
            regular(&file)?;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        ensure!(!self.cancel.is_cancelled(), expired());
        Ok(())
    }

    pub fn save(&self, content: String) -> Result<Value> {
        let path = self.root.join(&self.name);
        ensure!(
            !self.cancel.is_cancelled() && self.root.canonicalize()? == self.root,
            expired()
        );
        if self.saved && path.try_exists()? {
            regular(&path)?;
        }
        write(&path, &content, self.saved, &self.cancel)?;
        Ok(json!({"name":self.name, "kind":self.kind.label(), "content":content}))
    }
}

fn write(path: &Path, content: &str, overwrite: bool, cancel: &CancellationToken) -> Result<()> {
    let root = path.parent().ok_or_else(expired)?;
    let mut tmp = tempfile::NamedTempFile::new_in(root)?;
    tmp.write_all(content.as_bytes())?;
    tmp.flush()?;
    ensure!(
        !cancel.is_cancelled() && root.canonicalize()? == root,
        expired()
    );
    if overwrite {
        tmp.persist(path)?;
    } else if let Err(e) = tmp.persist_noclobber(path) {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            return Err(error(
                "FILE_EXISTS",
                format!("{} already exists in this project.", basename(path)?),
            ));
        }
        return Err(e.into());
    }
    Ok(())
}

pub(super) fn export(path: &Path, content: &str, cancel: &CancellationToken) -> Result<Value> {
    let name = basename(path)?;
    ensure!(
        path.is_absolute() && FileKind::parse(name).is_some(),
        error(
            "UNSUPPORTED_FILE",
            "Export as a Dockerfile, Compose YAML, .dockerignore, or .env.example file."
        )
    );
    let root = path.parent().ok_or_else(expired)?.canonicalize()?;
    write(&root.join(name), content, true, cancel)?;
    Ok(json!({"exported":true,"name":name}))
}
