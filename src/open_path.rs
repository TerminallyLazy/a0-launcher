//! Rune's open_path queues work. The installer must be accepted by the OS
//! before the worker may quit Launcher or report that Docker setup started.
use serde_json::Value;
use std::path::Path;

pub fn handle(payload: &Value) -> Result<Value, String> {
    handoff(payload, open)
}

fn handoff(payload: &Value, open: impl FnOnce(&Path) -> bool) -> Result<Value, String> {
    let target = payload["path"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or("Missing or invalid file or folder.")?;

    let installer = target.extension().is_some_and(|ext| {
        (cfg!(windows) && ext.eq_ignore_ascii_case("exe"))
            || (cfg!(target_os = "macos") && ext.eq_ignore_ascii_case("dmg"))
    }) && target.symlink_metadata().is_ok_and(|m| m.is_file());
    if !installer && !target.is_dir() {
        return Err("The requested installer or folder is unavailable.".into());
    }
    if !open(target) {
        return Err("The system could not open the installer or folder.".into());
    }
    Ok(Value::Bool(true))
}

#[cfg(unix)]
fn open(path: &Path) -> bool {
    use std::process::{Command, Stdio};

    #[cfg(target_os = "macos")]
    let mut command = Command::new("/usr/bin/open");
    #[cfg(target_os = "linux")]
    let mut command = {
        let Some(binary) = rune_update::linux::resolve_trusted_binary("xdg-open") else {
            return false;
        };
        let mut command = Command::new(binary);
        crate::worker::prepare_linux_environment(&mut command);
        command.env_remove("RUNE_RELAUNCH_AFTER");
        command
    };
    command
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "macos")]
    {
        command.status().is_ok_and(|status| status.success())
    }
    #[cfg(target_os = "linux")]
    {
        // Some xdg-open implementations stay attached to the file manager.
        // A timeout leaves the worker usable and the file manager running.
        bounded_handoff(std::time::Duration::from_secs(15), move || {
            command.status().is_ok_and(|status| status.success())
        })
    }
}

#[cfg(any(target_os = "linux", test))]
fn bounded_handoff(
    timeout: std::time::Duration,
    run: impl FnOnce() -> bool + Send + 'static,
) -> bool {
    let (done, status) = std::sync::mpsc::channel();
    // Keep a waiter to reap the child even if Launcher has stopped waiting.
    std::thread::Builder::new()
        .spawn(move || {
            let _ = done.send(run());
        })
        .is_ok()
        && status.recv_timeout(timeout).unwrap_or(false)
}

#[cfg(windows)]
fn open(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        System::Com::{
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
        },
        UI::{
            Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };

    let verb: Vec<_> = "open\0".encode_utf16().collect();
    let file: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut request = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // The worker thread exits after replying. Finish the Shell handoff
        // on this thread without waiting for the installer itself to exit.
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // SAFETY: Both UTF-16 strings are NUL terminated and live through the call.
    // Every successful COM initialization is balanced on this same thread.
    unsafe {
        let flags = (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32;
        if CoInitializeEx(std::ptr::null(), flags) < 0 {
            return false;
        }
        let accepted = ShellExecuteExW(&mut request) != 0;
        CoUninitialize();
        accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reports_success_only_after_the_system_accepts_the_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let payload = json!({"path": dir.path()});
        assert_eq!(
            handoff(&payload, |p| p == dir.path()),
            Ok(Value::Bool(true))
        );
        let error = handoff(&payload, |_| false).unwrap_err();
        assert!(!error.contains(dir.path().to_str().unwrap()));
    }

    #[test]
    fn a_foreground_file_manager_cannot_hold_the_worker_reply() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        assert!(!bounded_handoff(std::time::Duration::ZERO, move || wait
            .recv()
            .is_ok()));
        release.send(()).unwrap();
    }

    #[test]
    fn invalid_targets_do_not_reach_the_system() {
        let file = tempfile::NamedTempFile::new().unwrap();
        for payload in [
            Value::Null,
            json!({"path": "relative"}),
            json!({"path": file.path()}),
            json!({"path": file.path().join("missing")}),
        ] {
            assert!(handoff(&payload, |_| panic!("unexpected dispatch")).is_err());
        }
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn accepts_the_platform_installer_without_running_it() {
        let extension = if cfg!(windows) { ".exe" } else { ".dmg" };
        let file = tempfile::Builder::new()
            .suffix(extension)
            .tempfile()
            .unwrap();
        let payload = json!({"path": file.path()});
        assert_eq!(
            handoff(&payload, |p| p == file.path()),
            Ok(Value::Bool(true))
        );
        assert!(handoff(&payload, |_| false).is_err());
    }
}
