//! One global shortcut per selected, eligible Instance. Prefer Rune, with a
//! leased GNOME Wayland binding only if the desktop lacks the GlobalShortcuts portal.
#[cfg(any(target_os = "linux", test))]
mod gnome;
use super::Service;
use serde_json::json;
use tokio::sync::Mutex;

#[derive(Default, PartialEq)]
enum Registration {
    #[default]
    Off,
    Rune,
    #[cfg(target_os = "linux")]
    Gnome,
}
#[derive(Default)]
pub(super) struct Shortcut {
    current: Mutex<Registration>,
    #[cfg(target_os = "linux")]
    fallback: std::cell::Cell<bool>,
}

impl Service {
    pub(super) fn init_tag_shortcut(&self) {
        #[cfg(target_os = "linux")]
        if gnome::supported()
            && let Ok(mut stream) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::user_defined2())
        {
            self.tag_shortcut.fallback.set(true);
            let app = self.clone();
            self.spawn(async move {
                {
                    let guard = app.tag_shortcut.current.lock().await;
                    if *guard == Registration::Off {
                        gnome::cleanup(None).await;
                    }
                }
                while stream.recv().await.is_some() {
                    if *app.tag_shortcut.current.lock().await == Registration::Gnome {
                        app.tag_event("tag.invoke", serde_json::Value::Null);
                    }
                }
            });
        }
    }
    pub(super) async fn set_tag_shortcut(&self, enable: bool) -> bool {
        if self.smoke {
            return false;
        }
        let mut state = self.tag_shortcut.current.lock().await;
        if !enable || self.closing.is_cancelled() {
            match std::mem::take(&mut *state) {
                Registration::Off => {}
                Registration::Rune => self.post("tag.shortcut", json!({"enabled":false})),
                #[cfg(target_os = "linux")]
                Registration::Gnome => gnome::cleanup(Some(std::process::id())).await,
            }
            return false;
        }
        if *state != Registration::Off {
            return true;
        }
        #[cfg(target_os = "linux")]
        if self.tag_shortcut.fallback.get() && gnome::missing_portal().await {
            if !self.closing.is_cancelled() && gnome::register().await {
                *state = Registration::Gnome;
                return true;
            }
            return false;
        }
        if self.closing.is_cancelled() {
            return false;
        }
        if self
            .native("tag.shortcut", json!({"enabled":true}))
            .await
            .ok()
            == Some(json!(true))
        {
            *state = Registration::Rune;
            return true;
        }
        false
    }

    pub(super) async fn end_tag_shortcut(&self) {
        // The GUI owns native shortcut teardown. A process-external GNOME
        // binding must also be cleaned up when an enable task was cancelled.
        #[cfg(target_os = "linux")]
        if self.tag_shortcut.fallback.get() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(4), async {
                let mut current = self.tag_shortcut.current.lock().await;
                gnome::cleanup(Some(std::process::id())).await;
                *current = Registration::Off;
            })
            .await;
        }
    }
}
