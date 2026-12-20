use super::super::{
    code,
    engine::tests::{fixture, reply},
};
use super::*;
use std::{
    fs,
    io::{Read, Write},
};
use tokio_util::sync::CancellationToken;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

fn chosen(path: &Path) -> Destination {
    selection(&json!({"filePath":path}), true).unwrap().unwrap()
}

#[test]
fn only_native_selection_authorizes_an_exact_destination() {
    let root = tempfile::tempdir().unwrap();
    let save = picker("main", root.path(), true);
    assert_eq!(save["owner"], "main");
    assert!(text(&save["defaultPath"]).ends_with(".zip"));
    assert_eq!(
        picker("main", root.path(), false)["properties"],
        json!(["openFile"])
    );
    assert!(
        selection(&json!({"canceled":true,"filePath":root.path()}), true)
            .unwrap()
            .is_none()
    );
    assert!(
        selection(
            &json!({"outputPath":root.path(),"inputPath":root.path()}),
            true
        )
        .unwrap()
        .is_none()
    );
    assert!(selection(&json!({"filePaths":["relative.zip"]}), false).is_err());
    assert!(selection(&json!({"filePaths":[root.path().join("wrong.tar")]}), false).is_err());
    assert!(chosen(&root.path().join("exact.ZIP")).overwrite);
    let added = chosen(&root.path().join("backup"));
    assert_eq!(added.path, root.path().join("backup.zip"));
    assert!(!added.overwrite);
}

fn workspace() -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (path, bytes) in [
        ("usr/settings.json", br#"{"ok":true}"#.as_slice()),
        ("a0/usr/plugins/custom/plugin.yaml", b"name: custom\n"),
        ("usr/.hidden", b""),
        ("tmp/outside", b"ignore"),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mtime(1_750_000_000);
        tar.append_data(&mut header, path, bytes).unwrap();
    }
    let mut link = tar::Header::new_gnu();
    link.set_size(0);
    link.set_entry_type(tar::EntryType::Symlink);
    tar.append_link(&mut link, "usr/link", "outside").unwrap();
    tar.into_inner().unwrap()
}

fn files(input: impl Read) -> Vec<(String, Vec<u8>)> {
    tar::Archive::new(input)
        .entries()
        .unwrap()
        .map(|entry| {
            let mut entry = entry.unwrap();
            assert!(entry.header().entry_type().is_file());
            assert_eq!(entry.header().mode().unwrap(), 0o644);
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            (
                entry.path().unwrap().to_string_lossy().replace('\\', "/"),
                bytes,
            )
        })
        .collect()
}

#[tokio::test]
async fn docker_archive_round_trip_preserves_core_metadata_and_only_usr_files() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("main.ZIP");
    let op = Operation::fixture(&Service::fixture(root.path()));
    let (engine, server) = fixture().await;
    let data = workspace();
    let (saved, _) = tokio::join!(
        backup(&engine, "a", chosen(&path), "Main", &op),
        reply(
            &server,
            "GET /containers/a/archive?path=%2Fa0%2Fusr",
            200,
            &data
        )
    );
    assert_eq!(saved.unwrap(), 3);
    let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
    assert_eq!(zip.len(), 4);
    assert_eq!(
        zip.by_name("a0/usr/settings.json").unwrap().compression(),
        CompressionMethod::Deflated
    );
    let meta: Value = serde_json::from_reader(zip.by_name("metadata.json").unwrap()).unwrap();
    assert_eq!(meta["backup_name"], "main");
    assert_eq!(meta["backup_size"], 24);
    assert_eq!(meta["total_files"], 3);
    assert_eq!(meta["directory_count"], 4);
    assert_eq!(
        meta["files"][0],
        json!({"path":"/a0/usr/settings.json","size":11,
        "modified":"2025-06-15T15:06:40.000Z","type":"file"})
    );
    assert_eq!(meta["system_info"]["source_instance"], "Main");
    assert_eq!(meta["environment_info"]["agent_zero_root"], "/a0");
    assert_eq!(
        meta["backup_config"]["include_patterns"],
        json!(["/a0/usr/**"])
    );
    let uploads = async {
        let (_, directory) = reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0&noOverwriteDirNonDir=true",
            200,
            b"",
        )
        .await;
        let mut archive = tar::Archive::new(directory.as_slice());
        let dir = archive.entries().unwrap().next().unwrap().unwrap();
        assert_eq!(dir.path().unwrap().to_str(), Some("usr"));
        assert!(dir.header().entry_type().is_dir());
        reply(
            &server,
            "PUT /containers/b/archive?path=%2Fa0&noOverwriteDirNonDir=true",
            200,
            b"",
        )
        .await
        .1
    };
    let (restored, tar) = tokio::join!(
        restore(&engine, "b", File::open(path).unwrap(), root.path(), &op),
        uploads
    );
    assert_eq!(restored.unwrap(), 3);
    assert_eq!(
        files(tar.as_slice()),
        vec![
            ("usr/settings.json".into(), br#"{"ok":true}"#.to_vec()),
            (
                "usr/plugins/custom/plugin.yaml".into(),
                b"name: custom\n".to_vec()
            ),
            ("usr/.hidden".into(), vec![])
        ]
    );
}

#[test]
fn failed_canceled_and_unconfirmed_writes_leave_existing_backup_untouched() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("main.zip");
    fs::write(&path, b"prior").unwrap();
    let stop = CancellationToken::new();
    let data = workspace();
    for (source, expected) in [
        (&[0u8; 1024][..], "BACKUP_EMPTY"),
        (&data[..data.len() - 512], "BACKUP_WRITE_FAILED"),
        (&data[..515], "BACKUP_WRITE_FAILED"),
    ] {
        let e = archive::write_zip(source, chosen(&path), "Main", &stop).unwrap_err();
        assert_eq!(code(&e), expected);
    }
    assert!(
        archive::write_zip(
            data.as_slice(),
            chosen(&root.path().join("main")),
            "Main",
            &stop
        )
        .is_err()
    );
    stop.cancel();
    let e = archive::write_zip(data.as_slice(), chosen(&path), "Main", &stop).unwrap_err();
    assert_eq!(code(&e), "OP_CANCELED");
    assert_eq!(fs::read(path).unwrap(), b"prior");
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}

fn external(entries: &[(&str, &str)]) -> Vec<u8> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, value) in entries {
        zip.start_file(name, options).unwrap();
        zip.write_all(value.as_bytes()).unwrap();
    }
    zip.add_symlink("a0/usr/link", "outside", options).unwrap();
    zip.finish().unwrap().into_inner()
}

fn prepare(bytes: Vec<u8>) -> Result<(File, usize)> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("input.zip");
    fs::write(&path, bytes)?;
    archive::read_zip(
        File::open(path)?,
        root.path(),
        &CancellationToken::new(),
        watch::channel(0).0,
    )
}

#[test]
fn external_roots_only_select_and_rebase_workspace_files() {
    let (tar, count) = prepare(external(&[
        ("home/ada/a0/usr/chats/avatar", "a"),
        ("/a0/usr/.settings", "b"),
        ("usr\\workdir\\test", "c"),
        ("home/ada/a0/private", "ignore"),
        ("a0/usr/../escape", "ignore"),
        ("../a0/usr/escape", "ignore"),
        ("checksums.json", "{}"),
        (
            "metadata.json",
            r#"{"environment_info":{"agent_zero_root":"/home/ada/a0/"}}"#,
        ),
    ]))
    .unwrap();
    assert_eq!(count, 3);
    assert_eq!(
        files(tar),
        vec![
            ("usr/chats/avatar".into(), b"a".to_vec()),
            ("usr/.settings".into(), b"b".to_vec()),
            ("usr/workdir/test".into(), b"c".to_vec())
        ]
    );
}

#[test]
fn reject_empty_ambiguous_or_corrupted_inputs_before_upload() {
    let mut corrupt = external(&[("usr/data", "sample payload")]);
    let pos = corrupt.windows(6).position(|w| w == b"sample").unwrap();
    corrupt[pos] ^= 1;
    for bytes in [
        corrupt,
        external(&[("a0/data/outside", "x")]),
        external(&[("usr/data", "x"), ("metadata.json", "{")]),
        external(&[("a0/usr/alias", "a"), ("usr/alias", "b")]),
    ] {
        assert_eq!(code(&prepare(bytes).unwrap_err()), "INVALID_BACKUP_ARCHIVE");
    }
}
