//! Unpack verified downloads in a private directory on the same filesystem.
//! Only install selected regular files, preserving other managed tools.
use super::error;
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use std::{
    fs::{self, File, Permissions},
    io::{self, Read},
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

pub(super) fn prepare_directory(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            ensure!(
                path.symlink_metadata()?.is_dir(),
                "Invalid managed directory"
            );
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(Clone, Copy)]
pub(super) enum ComponentSet {
    Docker,
    Colima,
}

fn destination(path: &Path, kind: ComponentSet) -> Result<Option<PathBuf>> {
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::CurDir | Component::Normal(_)))
    );
    let path = path.strip_prefix(".").unwrap_or(path);
    Ok(match kind {
        ComponentSet::Docker
            if path == Path::new("docker/docker") || path == Path::new("bin/docker") =>
        {
            Some("bin/docker".into())
        }
        ComponentSet::Colima
            if path == Path::new("bin/lima")
                || path == Path::new("bin/limactl")
                || (path.parent() == Some(Path::new("bin"))
                    && path.extension().is_some_and(|ext| ext == "lima"))
                || path.starts_with("libexec")
                || path.starts_with("share/lima") =>
        {
            Some(path.into())
        }
        _ => None,
    })
}

fn unpack(
    archive: &Path,
    stage: &Path,
    kind: ComponentSet,
    cancel: &CancellationToken,
) -> Result<Vec<PathBuf>> {
    let stream = GzDecoder::new(File::open(archive)?).take(1024 * 1024 * 1024);
    let mut tar = tar::Archive::new(stream);
    let mut files = Vec::new();
    for (index, entry) in tar.entries()?.enumerate() {
        ensure!(index < 16_384 && !cancel.is_cancelled());
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let Some(relative) = destination(&entry.path()?, kind)? else {
            continue;
        };
        let output = stage.join(&relative);
        fs::create_dir_all(output.parent().context("Missing output directory")?)?;
        let mut file = File::create_new(&output)?;
        let len = io::copy(&mut entry, &mut file)?;
        ensure!(len == entry.size());
        let executable = relative.starts_with("bin") || entry.header().mode()? & 0o111 != 0;
        if executable {
            ensure!(len > 0);
        }
        file.set_permissions(Permissions::from_mode(if executable {
            0o755
        } else {
            0o644
        }))?;
        files.push(relative);
    }
    ensure!(!files.is_empty(), "Missing runtime files");
    Ok(files)
}

fn install_staged(
    root: &Path,
    temp: TempDir,
    kind: ComponentSet,
    cancel: &CancellationToken,
) -> Result<()> {
    let stage = temp.path();
    let mut files = unpack(&stage.join("component.tgz"), stage, kind, cancel)?;
    if matches!(kind, ComponentSet::Colima) {
        ensure!(files.iter().any(|p| p == Path::new("bin/limactl")));
        files.extend(unpack(&stage.join("guests.tgz"), stage, kind, cancel)?);
        let colima = PathBuf::from("bin/colima");
        fs::rename(stage.join("colima"), stage.join(&colima))?;
        fs::set_permissions(stage.join(&colima), Permissions::from_mode(0o755))?;
        // Publish Colima last. An interrupted first installation will retry.
        files.push(colima);
    }
    // Validate all parents before moving any files. Do not follow an existing
    // symlink into a location outside the launcher's managed runtime.
    ensure!(!cancel.is_cancelled());
    for file in &files {
        let mut dir = root.to_owned();
        for part in file
            .parent()
            .context("Missing managed directory")?
            .components()
        {
            dir.push(part);
            prepare_directory(&dir)?;
        }
    }
    ensure!(!cancel.is_cancelled());
    for file in files {
        fs::rename(stage.join(&file), root.join(&file))?;
    }
    Ok(())
}

pub(super) async fn install(
    root: &Path,
    temp: TempDir,
    kind: ComponentSet,
    cancel: &CancellationToken,
) -> Result<()> {
    let root = root.to_owned();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || install_staged(&root, temp, kind, &cancel))
        .await?
        .map_err(|_| {
            error(
                "RUNTIME_PROVISION_FAILED",
                "Could not install runtime components.",
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};

    fn fixture(path: &Path, names: &[&str]) {
        let mut tar = tar::Builder::new(GzEncoder::new(
            File::create(path).unwrap(),
            Compression::fast(),
        ));
        for name in names {
            let mut header = tar::Header::new_gnu();
            header.set_size(3);
            header.set_mode(0o6755);
            header.set_cksum();
            tar.append_data(&mut header, name, &b"abc"[..]).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn installs_only_docker_and_rejects_unsafe_destinations() {
        for path in ["docker/docker", "./bin/docker"] {
            let root = tempfile::tempdir().unwrap();
            let temp = TempDir::new_in(root.path()).unwrap();
            fixture(&temp.path().join("component.tgz"), &[path, "bin/other"]);
            install_staged(
                root.path(),
                temp,
                ComponentSet::Docker,
                &CancellationToken::new(),
            )
            .unwrap();
            let target = root.path().join("bin/docker");
            assert_eq!(fs::read(&target).unwrap(), b"abc");
            assert_eq!(
                fs::metadata(target).unwrap().permissions().mode() & 0o7777,
                0o755
            );
            assert!(!root.path().join("bin/other").exists());
        }
        for path in ["/bin/limactl", "share/lima/../../escape"] {
            assert!(destination(Path::new(path), ComponentSet::Colima).is_err());
        }
    }

    #[test]
    fn colima_merges_core_and_guest_files_without_replacing_existing_tools() {
        let root = tempfile::tempdir().unwrap();
        prepare_directory(&root.path().join("bin")).unwrap();
        fs::write(root.path().join("bin/docker"), "existing").unwrap();
        let temp = TempDir::new_in(root.path()).unwrap();
        fixture(
            &temp.path().join("component.tgz"),
            &[
                "./bin/limactl",
                "./bin/docker",
                "./libexec/lima/helper",
                "./share/lima/templates/default.yaml",
            ],
        );
        fixture(
            &temp.path().join("guests.tgz"),
            &["./share/lima/lima-guestagent.Linux-x86_64.gz"],
        );
        fs::write(temp.path().join("colima"), "cli").unwrap();
        install_staged(
            root.path(),
            temp,
            ComponentSet::Colima,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            fs::read(root.path().join("bin/docker")).unwrap(),
            b"existing"
        );
        assert_eq!(fs::read(root.path().join("bin/colima")).unwrap(), b"cli");
        for name in [
            "bin/limactl",
            "libexec/lima/helper",
            "share/lima/templates/default.yaml",
            "share/lima/lima-guestagent.Linux-x86_64.gz",
        ] {
            assert_eq!(fs::read(root.path().join(name)).unwrap(), b"abc");
        }
    }

    #[test]
    fn lima_never_follows_external_directories() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("share")).unwrap();
        let temp = TempDir::new_in(root.path()).unwrap();
        fixture(&temp.path().join("component.tgz"), &["bin/limactl"]);
        fixture(&temp.path().join("guests.tgz"), &["share/lima/guestagent"]);
        fs::write(temp.path().join("colima"), "cli").unwrap();
        assert!(
            install_staged(
                root.path(),
                temp,
                ComponentSet::Colima,
                &CancellationToken::new()
            )
            .is_err()
        );
        assert!(!outside.path().join("lima").exists());
        assert!(!root.path().join("bin/limactl").exists());
        assert!(!root.path().join("bin/colima").exists());
    }
}
