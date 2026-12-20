//! Translate regular files only. Entry names are container paths, never
//! host paths. Metadata can add a source prefix but cannot change the target.
use super::super::{code, now};
use super::{Destination, ROOT, TARGET, error, text};
use anyhow::{Result, ensure};
use chrono::{DateTime, Datelike, Local, SecondsFormat, TimeZone, Timelike, Utc};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

const METADATA_LIMIT: usize = 10 << 20;
const ENTRY_LIMIT: u64 = u32::MAX as u64;

fn clean(path: &str) -> Option<String> {
    if path.contains(['\0', '\r', '\n']) {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => continue,
            ".." => return None,
            _ => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn relative(name: &str, extra: Option<&str>) -> Option<String> {
    if name.ends_with(['/', '\\']) {
        return None;
    }
    let name = clean(name)?;
    let value = name
        .strip_prefix("usr/")
        .or_else(|| name.strip_prefix("a0/usr/"))
        .or_else(|| name.strip_prefix(extra?))?;
    (!value.is_empty()).then(|| value.to_owned())
}

fn too_large() -> anyhow::Error {
    error(
        "BACKUP_TOO_LARGE",
        "This backup is too large for ZIP export or restore.",
    )
}
fn invalid() -> anyhow::Error {
    error(
        "INVALID_BACKUP_ARCHIVE",
        "The backup ZIP is damaged or unsupported.",
    )
}
fn canceled() -> anyhow::Error {
    error("OP_CANCELED", "Workspace transfer canceled.")
}

fn options(time: DateTime<Utc>) -> SimpleFileOptions {
    // ZIP DOS timestamps are local time, while Agent Zero metadata is ISO UTC.
    let time = time.with_timezone(&Local);
    let date = zip::DateTime::from_date_and_time(
        time.year().clamp(1980, 2107) as u16,
        time.month() as u8,
        time.day() as u8,
        time.hour() as u8,
        time.minute() as u8,
        time.second() as u8,
    )
    .unwrap_or_default();
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6))
        .last_modified_time(date)
}

fn metadata(path: &Path, source: &str, files: Vec<Value>) -> Result<Vec<u8>> {
    let stem: String = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .chars()
        .filter(|c| (' '..='~').contains(c))
        .collect();
    let stem: String = stem.trim().chars().take(120).collect();
    let mut dirs = HashSet::new();
    let mut bytes = 0u64;
    for file in &files {
        bytes += file["size"].as_u64().unwrap_or_default();
        let mut path = text(&file["path"]);
        while let Some((parent, _)) = path.rsplit_once('/') {
            if parent.is_empty() || !dirs.insert(parent) {
                break;
            }
            path = parent;
        }
    }
    let patterns = [format!("{TARGET}/**")];
    let mut data = json!({
        "agent_zero_version":"unknown",
        "timestamp":now(),
        "backup_name":if stem.is_empty() {"agent-zero-backup"} else {&stem},
        "include_hidden":true, "include_patterns":patterns, "exclude_patterns":[],
        "system_info":{"source":"Agent Zero Launcher", "source_instance":source.chars().take(160).collect::<String>()},
        "environment_info":{"agent_zero_root":ROOT, "working_directory":ROOT, "runtime_mode":"container","source":"a0-launcher"},
        "backup_author":"Agent Zero Launcher",
        "backup_config":{"include_patterns":patterns, "exclude_patterns":[],
            "include_hidden":true, "compression_level":6, "integrity_check":false},
        "files":null, "total_files":files.len(), "backup_size":bytes, "directory_count":dirs.len()
    });
    data["files"] = Value::Array(files);
    let mut bytes = serde_json::to_vec_pretty(&data)?;
    bytes.push(b'\n');
    if bytes.len() > METADATA_LIMIT {
        bytes = serde_json::to_vec(&data)?;
        ensure!(bytes.len() <= METADATA_LIMIT, too_large());
    }
    Ok(bytes)
}

pub(super) fn write_zip(
    reader: impl Read,
    target: Destination,
    name: &str,
    stop: &CancellationToken,
) -> Result<usize> {
    let write_error = || {
        error(
            "BACKUP_WRITE_FAILED",
            "Could not save the backup. Check the destination and free space.",
        )
    };
    let folder = target.path.parent().ok_or_else(write_error)?;
    fs::create_dir_all(folder).map_err(|_| write_error())?;
    let mut output = NamedTempFile::new_in(folder).map_err(|_| write_error())?;
    let count = export(reader, output.as_file_mut(), &target.path, name, stop).map_err(|e| {
        if stop.is_cancelled() {
            canceled()
        } else if code(&e) == "LAUNCHER_ERROR" {
            write_error()
        } else {
            e
        }
    })?;
    output.as_file().sync_all().map_err(|_| write_error())?;
    ensure!(!stop.is_cancelled(), canceled());
    if target.overwrite {
        output.persist(target.path).map_err(|_| write_error())?;
    } else {
        output.persist_noclobber(target.path).map_err(|e| {
            if e.error.kind() == io::ErrorKind::AlreadyExists {
                error(
                    "BACKUP_WRITE_FAILED",
                    "That ZIP already exists. Choose its full name to confirm replacement.",
                )
            } else {
                write_error()
            }
        })?;
    }
    Ok(count)
}

fn export(
    reader: impl Read,
    output: &mut File,
    path: &Path,
    source: &str,
    stop: &CancellationToken,
) -> Result<usize> {
    let mut tar = tar::Archive::new(BufReader::new(reader));
    let mut zip = ZipWriter::new(output);
    let mut files = Vec::new();
    let mut names = 0usize;
    for entry in tar.entries()? {
        let mut entry = entry?;
        ensure!(!stop.is_cancelled(), canceled());
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let Some(rel) = relative(std::str::from_utf8(&entry.path_bytes())?, None) else {
            continue;
        };
        let name = format!("a0/usr/{rel}");
        let size = entry.size();
        names += name.len();
        ensure!(
            size <= ENTRY_LIMIT
                && files.len() < u16::MAX as usize - 1
                && name.len() <= u16::MAX as usize
                && names <= METADATA_LIMIT,
            too_large()
        );
        let time = entry
            .header()
            .mtime()
            .ok()
            .and_then(|s| DateTime::from_timestamp(s.try_into().ok()?, 0))
            .unwrap_or_else(Utc::now);
        zip.start_file(&name, options(time))?;
        ensure!(
            io::copy(&mut entry, &mut zip)? == size,
            "Incomplete Docker archive entry"
        );
        files.push(json!({"path":format!("/{name}"),"size":size,
            "modified":time.to_rfc3339_opts(SecondsFormat::Millis,true),"type":"file"}));
    }
    ensure!(
        !files.is_empty(),
        error("BACKUP_EMPTY", "No /a0/usr files were found to back up.")
    );
    // tar::Archive stops after the first zero block. Require the second and
    // drain the HTTP response so truncation never replaces a sound backup.
    let mut tail = tar.into_inner();
    let mut block = [0u8; 512];
    tail.read_exact(&mut block)?;
    ensure!(block == [0; 512], "Invalid Docker archive terminator");
    io::copy(&mut tail, &mut io::sink())?;
    let count = files.len();
    zip.start_file("metadata.json", options(Utc::now()))?;
    zip.write_all(&metadata(path, source, files)?)?;
    zip.finish()?;
    Ok(count)
}

fn source_prefix<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Option<String>> {
    let Some(index) = zip.index_for_name("metadata.json") else {
        return Ok(None);
    };
    let mut entry = zip.by_index(index)?;
    ensure!(entry.is_file(), invalid());
    ensure!(entry.size() <= METADATA_LIMIT as u64, too_large());
    let mut bytes = Vec::new();
    entry
        .by_ref()
        .take(METADATA_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == entry.size(), invalid());
    let data: Value = serde_json::from_slice(&bytes).map_err(|_| {
        error(
            "INVALID_BACKUP_ARCHIVE",
            "Backup metadata is not valid JSON.",
        )
    })?;
    Ok(
        clean(text(&data["environment_info"]["agent_zero_root"]))
            .map(|root| format!("{root}/usr/")),
    )
}

// tar::Builder copies to EOF without comparing the header length. Check it
// while streaming and always read through EOF to trigger ZIP CRC validation.
struct Payload<'a, R> {
    input: R,
    left: u64,
    stop: &'a CancellationToken,
}
impl<R: Read> Read for Payload<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.is_cancelled() {
            return Err(io::Error::other("Canceled"));
        }
        let n = self.input.read(buf)?;
        if (n == 0 && !buf.is_empty() && self.left != 0) || n as u64 > self.left {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid ZIP entry size",
            ));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

pub(super) fn read_zip(
    file: File,
    scratch: &Path,
    stop: &CancellationToken,
    updates: watch::Sender<usize>,
) -> Result<(File, usize)> {
    let out = tempfile::tempfile_in(scratch).map_err(|_| {
        error(
            "RESTORE_FAILED",
            "Cannot prepare temporary restore storage.",
        )
    })?;
    let available = fs2::available_space(scratch).unwrap_or(u64::MAX);
    import(file, out, available, stop, updates).map_err(|e| {
        if stop.is_cancelled() {
            canceled()
        } else if code(&e) == "LAUNCHER_ERROR" {
            invalid()
        } else {
            e
        }
    })
}

fn import(
    file: File,
    out: File,
    mut available: u64,
    stop: &CancellationToken,
    updates: watch::Sender<usize>,
) -> Result<(File, usize)> {
    let mut zip = ZipArchive::new(BufReader::new(file))?;
    ensure!(!zip.has_overlapping_entries()?, invalid());
    let extra = source_prefix(&mut zip)?;
    let mut tar = tar::Builder::new(BufWriter::new(out));
    let mut paths = HashSet::new();
    for i in 0..zip.len() {
        ensure!(!stop.is_cancelled(), canceled());
        let info = zip.by_index_data(i)?;
        if !info.is_file()
            || !matches!(
                info.unix_mode().unwrap_or_default() & 0o170000,
                0 | 0o100000
            )
        {
            continue;
        }
        let Some(rel) = relative(&info.name()?, extra.as_deref()) else {
            continue;
        };
        let name = format!("usr/{rel}");
        ensure!(paths.insert(name.clone()), invalid());
        let size = info.size();
        ensure!(size <= ENTRY_LIMIT, too_large());
        // Include TAR headers, padding, long names and the end marker.
        available = available
            .checked_sub(size + name.len() as u64 + 2048)
            .ok_or_else(|| {
                error(
                    "BACKUP_TOO_LARGE",
                    "There is not enough free space to prepare this restore.",
                )
            })?;
        let time = info
            .last_modified()
            .and_then(|d| {
                Local
                    .with_ymd_and_hms(
                        d.year().into(),
                        d.month().into(),
                        d.day().into(),
                        d.hour().into(),
                        d.minute().into(),
                        d.second().into(),
                    )
                    .earliest()
            })
            .unwrap_or_else(Local::now);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_mode(0o644);
        header.set_size(size);
        header.set_mtime(time.timestamp().max(0) as u64);
        tar.append_data(
            &mut header,
            name,
            Payload {
                input: zip.by_index(i)?,
                left: size,
                stop,
            },
        )?;
        if paths.len().is_multiple_of(25) {
            updates.send_replace(paths.len());
        }
    }
    ensure!(
        !paths.is_empty(),
        error(
            "INVALID_BACKUP_ARCHIVE",
            "No /a0/usr files were found in this backup."
        )
    );
    let mut file = tar.into_inner()?.into_inner()?;
    file.rewind()?;
    Ok((file, paths.len()))
}
