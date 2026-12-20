//! Native services invoked only by the supervised manager.
use crate::{State, worker::Pipe};
use anyhow::Result;
use rune::{FileDialogOptions, MessageButton, MessageDialog, Tx};
use serde_json::{Value, json};
use std::path::PathBuf;

// A transparent Rune surface is needed for the sidebar material. AppKit
// also clears the standard title bar outside that surface. Restore the
// window backing color while retaining the material and native controls.
#[cfg(target_os = "macos")]
pub fn style_main_window(window: &rune::WindowHandle) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSColor};
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let Some(number) = window.window_number() else {
        return;
    };
    if let Some(host) =
        NSApplication::sharedApplication(main).windowWithWindowNumber(number as isize)
    {
        let color =
            NSColor::colorWithSRGBRed_green_blue_alpha(24. / 255., 24. / 255., 26. / 255., 1.);
        host.setTitlebarAppearsTransparent(false);
        host.setBackgroundColor(Some(&color));
    }
}

#[cfg(target_os = "linux")]
const BACKEND_KEYS: [&str; 2] = ["RUNE_UNIX_BACKEND", "GDK_BACKEND"];

#[cfg(target_os = "linux")]
static SESSION_BACKENDS: std::sync::OnceLock<[Option<std::ffi::OsString>; 2]> =
    std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
pub fn init_linux() {
    // WebKitGTK opens its own Wayland connection. Rune's native view needs
    // an X11 child in the same display, including on an XWayland desktop.
    SESSION_BACKENDS.get_or_init(|| BACKEND_KEYS.map(std::env::var_os));
    // SAFETY: first call in main(), before any threads or toolkit initialization.
    unsafe {
        std::env::set_var("RUNE_UNIX_BACKEND", "x11");
        std::env::set_var("GDK_BACKEND", "x11");
    }
    if gtk::init().is_err() {
        eprintln!("Agent Zero Launcher requires GTK 3 and an X11 or XWayland display.");
        std::process::exit(1);
    }
}

// The X11 constraint is private to the native host. The worker, A0 CLI
// and user-selected applications must see the original desktop session.
#[cfg(target_os = "linux")]
pub fn restore_session_backends(cmd: &mut std::process::Command) {
    if let Some(values) = SESSION_BACKENDS.get() {
        for (key, value) in BACKEND_KEYS.into_iter().zip(values) {
            match value {
                Some(value) => cmd.env(key, value),
                None => cmd.env_remove(key),
            };
        }
    }
}

fn picker_options(p: &Value) -> FileDialogOptions {
    let mut options = FileDialogOptions::new().add_to_recent(false);
    options.title = p["title"].as_str().unwrap_or_default().to_owned();
    options.confirm_label = p["buttonLabel"].as_str().map(str::to_owned);
    if let Some(default) = p["defaultPath"].as_str().filter(|s| !s.is_empty()) {
        let path = PathBuf::from(default);
        if p["save"] == true {
            options.directory = path.parent().map(PathBuf::from);
            options.file_name = path.file_name().and_then(|x| x.to_str()).map(str::to_owned);
        } else {
            options.directory = Some(path);
        }
    }
    for filter in p["filters"].as_array().into_iter().flatten() {
        let Some(name) = filter["name"].as_str() else {
            continue;
        };
        let extensions: Vec<_> = filter["extensions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !extensions.is_empty() {
            options = options.filter(name, &extensions);
        }
    }
    options
}

fn picker_result(result: rune::FileDialogFilesResult) -> Result<Value, String> {
    let paths = result
        .map_err(|_| "The system file chooser could not open.")?
        .unwrap_or_default();
    // The desktop portal can return arbitrary Unix filename bytes. The worker
    // needs the exact path, and JSON cannot carry an invalid Unicode string.
    let names: Vec<&str> = paths
        .iter()
        .map(|path| path.to_str())
        .collect::<Option<_>>()
        .ok_or("Choose a file or folder with a Unicode name.")?;
    Ok(json!({"canceled":names.is_empty(), "filePath":names.first(), "filePaths":names}))
}

pub fn choose(tx: &mut Tx, pipe: Pipe, id: Option<u64>, payload: &Value) {
    let options = picker_options(payload);
    let properties = payload["properties"]
        .as_array()
        .map(|v| v.as_slice())
        .unwrap_or_default();
    let done = move |paths| pipe.reply(id, picker_result(paths));
    if properties.iter().any(|v| v == "multiSelections") {
        tx.open_files(options, move |_: &mut State, paths, _| done(paths));
    } else {
        let picked = move |_: &mut State, path: rune::FileDialogResult, _: &mut Tx| {
            done(path.map(|p| p.map(|p| vec![p])))
        };
        if payload["save"] == true {
            tx.save_file(options, picked);
        } else if properties.iter().any(|v| v == "openDirectory") {
            tx.open_folder(options, picked);
        } else {
            tx.open_file(options, picked);
        }
    }
}

pub fn confirm_discard() -> bool {
    MessageDialog::warning("Discard unsaved Docker project changes?")
        .title("Agent Zero Launcher")
        .detail("Quit without saving the files you edited in Advanced?")
        .button(MessageButton::cancel("Keep editing"))
        .button(MessageButton::destructive("Discard and quit"))
        .show()
        == Some(1)
}

pub fn confirm_update(p: &Value) -> bool {
    let Some(version) = p["version"].as_str() else {
        return false;
    };
    let Some(repo) = p["repo"].as_str() else {
        return false;
    };
    let prompt = p["message"]
        .as_str()
        .unwrap_or("Continue with this update?");
    MessageDialog::info(format!("Update Agent Zero Launcher to {version}?"))
        .title("Agent Zero Launcher")
        .detail(format!("{prompt}\n\nSource: github.com/{repo}"))
        .button(MessageButton::new(
            p["button"].as_str().unwrap_or("Install"),
        ))
        .button(MessageButton::cancel("Cancel"))
        .show()
        == Some(0)
}

pub fn shortcut(s: &mut State, enabled: bool) -> Result<Value> {
    let app = s.app.as_ref().unwrap();
    if !enabled {
        if let Some(id) = s.shortcut.take() {
            app.unregister_shortcut(id)?;
        }
    } else if s.shortcut.is_none() {
        let binding = if cfg!(target_os = "macos") {
            "Cmd+Shift+Enter"
        } else {
            "Ctrl+Shift+Enter"
        };
        let id =
            app.register_shortcut_named(binding.parse()?, "a0-tag", "A0 Tag", |state, _| {
                if !state.closing && state.shortcut.is_some() {
                    state.pipe().event("tag.invoke", Value::Null);
                }
            })?;
        s.shortcut = Some(id);
    }
    Ok(Value::Bool(s.shortcut.is_some() == enabled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_preserves_unicode_paths_and_cancellation() {
        let paths = vec![PathBuf::from("résumé.txt"), PathBuf::from("猫.png")];
        assert_eq!(
            picker_result(Ok(Some(paths))).unwrap(),
            json!({"canceled":false, "filePath":"résumé.txt", "filePaths":["résumé.txt","猫.png"]})
        );
        assert_eq!(
            picker_result(Ok(None)).unwrap(),
            json!({"canceled":true, "filePath":null, "filePaths":[]})
        );
    }

    #[cfg(unix)]
    #[test]
    fn picker_rejects_an_unrepresentable_path_without_altering_the_selection() {
        use std::os::unix::ffi::OsStringExt;
        let invalid = std::ffi::OsString::from_vec(b"/tmp/\xff".to_vec());
        let paths = vec![PathBuf::from("ok.txt"), PathBuf::from(invalid)];
        assert!(picker_result(Ok(Some(paths))).is_err());
    }

    #[test]
    fn save_dialog_separates_suggested_name_from_directory() {
        let dir = std::env::temp_dir();
        let opts = picker_options(&json!({
            "save":true, "defaultPath":dir.join("backup.zip"),
            "filters":[{"name":"Archive", "extensions":["zip"]}]
        }));
        assert_eq!(opts.file_name.as_deref(), Some("backup.zip"));
        assert_eq!(opts.directory, Some(dir));
        assert_eq!(opts.filters[0].1, ["zip"]);
    }
}
