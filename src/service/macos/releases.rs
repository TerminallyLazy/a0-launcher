//! Resolve stable releases once, then download immutable versioned names
//! from the expected upstream with a checksum for each component.
use super::super::{read_bounded, runtime::download};
use super::{
    Operation,
    archive::{self, ComponentSet},
    error,
};
use anyhow::{Result, ensure};
use regex::Regex;
use reqwest::{Client, redirect::Policy};
use serde::Deserialize;
use std::{path::Path, time::Duration};
use tempfile::TempDir;

const COLIMA: &str = "abiosoft/colima";
const LIMA: &str = "lima-vm/lima";
const DOCKER: &str = "https://download.docker.com/mac/static/stable";
const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x86_64"
};
const DOCKER_ARCH: &str = if cfg!(target_arch = "aarch64") {
    "aarch64"
} else {
    "x86_64"
};
const MIB: u64 = 1024 * 1024;

fn missing() -> anyhow::Error {
    error(
        "RUNTIME_PROVISION_FAILED",
        "Could not find the required runtime release assets.",
    )
}
fn unverifiable() -> anyhow::Error {
    error(
        "RUNTIME_PROVISION_FAILED",
        "Could not verify runtime component checksums.",
    )
}

fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent("A0-Launcher")
        .https_only(true)
        .timeout(Duration::from_secs(30))
        .redirect(Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() == 1
                && attempt.previous()[0].host_str() == Some("github.com")
                && url.scheme() == "https"
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none()
                && matches!(
                    url.host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?)
}

async fn metadata(client: &Client, url: &str) -> Result<String> {
    let response = client.get(url).send().await.map_err(|_| missing())?;
    ensure!(response.status() == 200, missing());
    Ok(String::from_utf8(
        read_bounded(response, 2 * 1024 * 1024).await?,
    )?)
}

fn checksum<'a>(sums: &'a str, filename: &str) -> Result<&'a str> {
    let mut matching = sums.lines().filter_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        let sha = fields.next()?;
        let file = fields.next()?;
        (file.strip_prefix('*').unwrap_or(file) == filename && fields.next().is_none())
            .then_some(sha)
    });
    let sha = matching.next().ok_or_else(unverifiable)?;
    ensure!(
        sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()) && matching.next().is_none(),
        unverifiable()
    );
    Ok(sha)
}

fn docker_asset(index: &str) -> Result<&str> {
    // The newer CLI-only tarballs and older docker-*.tgz archives have
    // different paths. Never follow an arbitrary link from the listing.
    let pattern = Regex::new(
        r#"href="((docker-cli_|docker-)([0-9]+)\.([0-9]+)\.([0-9]+)(?:-([0-9]+))?\.tgz)""#,
    )?;
    pattern
        .captures_iter(index)
        .filter_map(|capture| {
            let number = |i| capture.get(i)?.as_str().parse::<u32>().ok();
            let revision = if capture.get(6).is_some() {
                number(6)?
            } else {
                0
            };
            let key = (
                number(3)?,
                number(4)?,
                number(5)?,
                revision,
                &capture[2] == "docker-cli_",
            );
            Some((key, capture.get(1)?.as_str()))
        })
        .max()
        .map(|(_, name)| name)
        .ok_or_else(missing)
}

pub(super) async fn docker(root: &Path, op: &Operation) -> Result<()> {
    op.runtime_progress("Downloading Docker client", None, "prepare_client");
    let client = client()?;
    let base = format!("{DOCKER}/{DOCKER_ARCH}/");
    let index = metadata(&client, &base).await?;
    let name = docker_asset(&index)?;
    let url = format!("{base}{name}");
    let sums = metadata(&client, &format!("{url}.sha256")).await?;
    let sha = checksum(&sums, name)?;
    let temp = TempDir::new_in(root)?;
    download(&url, &temp.path().join("component.tgz"), sha, 128 * MIB, op).await?;
    op.runtime_progress("Installing Docker client", None, "prepare_client");
    archive::install(root, temp, ComponentSet::Docker, &op.cancel).await
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

impl Release {
    async fn fetch(client: &Client, repo: &str) -> Result<Self> {
        let url = format!("https://api.github.com/repos/{repo}/releases/latest");
        let release: Self =
            serde_json::from_str(&metadata(client, &url).await?).map_err(|_| missing())?;
        release.version()?;
        Ok(release)
    }

    fn version(&self) -> Result<&str> {
        let version = self.tag_name.strip_prefix('v').ok_or_else(missing)?;
        let parsed = semver::Version::parse(version).map_err(|_| missing())?;
        ensure!(
            !self.draft && !self.prerelease && parsed.pre.is_empty() && parsed.build.is_empty(),
            missing()
        );
        Ok(version)
    }

    fn asset(&self, repo: &str, name: &str) -> Result<&Asset> {
        let mut candidates = self.assets.iter().filter(|asset| asset.name == name);
        let asset = candidates.next().ok_or_else(missing)?;
        let expected = format!(
            "https://github.com/{repo}/releases/download/{}/{name}",
            self.tag_name
        );
        ensure!(
            candidates.next().is_none() && asset.browser_download_url == expected,
            missing()
        );
        Ok(asset)
    }
}

impl Asset {
    async fn save(&self, sums: &str, path: &Path, op: &Operation) -> Result<()> {
        let sha = checksum(sums, &self.name)?;
        if let Some(digest) = &self.digest {
            ensure!(
                digest.eq_ignore_ascii_case(&format!("sha256:{sha}")),
                unverifiable()
            );
        }
        download(&self.browser_download_url, path, sha, 256 * MIB, op).await
    }
}

pub(super) async fn colima(root: &Path, op: &Operation) -> Result<()> {
    op.runtime_progress(
        "Downloading runtime components",
        None,
        "download_components",
    );
    let client = client()?;
    let (colima, lima) = tokio::try_join!(
        Release::fetch(&client, COLIMA),
        Release::fetch(&client, LIMA)
    )?;
    let cli = colima.asset(COLIMA, &format!("colima-Darwin-{ARCH}"))?;
    let colima_sha = colima.asset(COLIMA, &format!("{}.sha256sum", cli.name))?;
    let suffix = format!("{}-Darwin-{ARCH}.tar.gz", lima.version()?);
    let core = lima.asset(LIMA, &format!("lima-{suffix}"))?;
    let guests = lima.asset(LIMA, &format!("lima-additional-guestagents-{suffix}"))?;
    let lima_sha = lima.asset(LIMA, "SHA256SUMS")?;
    let (colima_sums, lima_sums) = tokio::try_join!(
        metadata(&client, &colima_sha.browser_download_url),
        metadata(&client, &lima_sha.browser_download_url),
    )?;
    let temp = TempDir::new_in(root)?;
    cli.save(&colima_sums, &temp.path().join("colima"), op)
        .await?;
    core.save(&lima_sums, &temp.path().join("component.tgz"), op)
        .await?;
    guests
        .save(&lima_sums, &temp.path().join("guests.tgz"), op)
        .await?;
    op.runtime_progress("Installing runtime components", None, "install_components");
    archive::install(root, temp, ComponentSet::Colima, &op.cancel).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_version_and_revision_order_only_from_relative_links() {
        let index = r#"<a href="docker-29.4.2.tgz"><a href="docker-29.4.2-10.tgz">
        <a href="docker-29.4.2-2.tgz"><a href="docker-30.1.1.tgz.sha256">
        <a href="https://example.invalid/docker-99.0.0.tgz">"#;
        assert_eq!(docker_asset(index).unwrap(), "docker-29.4.2-10.tgz");
        let both =
            format!(r#"{index}<a href="docker-cli_29.10.2.tgz"><a href="docker-29.10.2.tgz">"#);
        assert_eq!(docker_asset(&both).unwrap(), "docker-cli_29.10.2.tgz");
    }

    #[test]
    fn checksum_is_unique_exact_and_required() {
        let sha = "a1".repeat(32);
        let sums = format!("{sha}  other.tar.gz\n{sha} *cli.tgz\n");
        assert_eq!(checksum(&sums, "cli.tgz").unwrap(), sha);
        assert!(checksum(&sums, "li.tgz").is_err());
        assert!(checksum(&sums.repeat(2), "cli.tgz").is_err());
        assert!(checksum("abc  cli.tgz", "cli.tgz").is_err());
    }

    #[test]
    fn github_asset_must_match_the_release_and_repository() {
        let mut release = Release {
            tag_name: "v1.2.3".into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: "test".into(),
                browser_download_url: format!(
                    "https://github.com/{LIMA}/releases/download/v1.2.3/test"
                ),
                digest: None,
            }],
        };
        assert!(release.asset(LIMA, "test").is_ok());
        assert!(release.asset(COLIMA, "test").is_err());
        release.tag_name = "v1.2.4".into();
        assert!(release.asset(LIMA, "test").is_err());
        release.tag_name = "v1.2.3-beta.1".into();
        assert!(release.version().is_err());
    }
}
