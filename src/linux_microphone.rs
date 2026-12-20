//! WebKitGTK denies unhandled getUserMedia requests and does not identify
//! the requesting frame. Offer only an explicit, whole-tab microphone grant.
//! WebKit may reuse a grant until the private WebView is destroyed.
use gtk::{ResponseType, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use url::Url;
use webkit2gtk::{
    LoadEvent, PermissionRequest, PermissionRequestExt, SettingsExt, UserMediaPermissionRequest,
    UserMediaPermissionRequestExt, WebView, WebViewExt,
};

#[derive(Default)]
pub struct Microphone(Rc<Gate>);

#[derive(Default)]
struct Gate {
    visible: Cell<bool>,
    prompt: RefCell<Option<(gtk::MessageDialog, PermissionRequest)>>,
}

impl Gate {
    fn cancel(&self) {
        let pending = self.prompt.take();
        if let Some((dialog, request)) = pending {
            request.deny();
            dialog.close();
        }
    }
}

fn eligible(instance: &Url, location: &str) -> bool {
    (instance.scheme() == "https"
        || matches!(
            instance.host_str(),
            Some("127.0.0.1" | "localhost" | "[::1]")
        ))
        && crate::instance::same_origin(instance, location)
}

impl Microphone {
    pub fn visible(&self, visible: bool) {
        self.0.visible.set(visible);
        if !visible {
            self.0.cancel();
        }
    }

    pub fn install(&self, web: &WebView, instance: &Url) {
        let gate = self.0.clone();
        web.connect_load_changed(move |_, event| {
            if event == LoadEvent::Started {
                gate.cancel();
            }
        });
        let gate = self.0.clone();
        web.connect_destroy(move |_| gate.cancel());
        let gate = self.0.clone();
        let origin = instance.clone();
        web.connect_permission_request(move |web, request| {
            let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
                return false;
            };
            // SAFETY: GLib checked this exact request type above. The typed
            // Rust wrapper lacks the display-device query present since 2.34.
            let display = unsafe {
                webkit2gtk::ffi::webkit_user_media_permission_is_for_display_device(media.as_ptr()) != 0
            };
            if display || !media.is_for_audio_device() || media.is_for_video_device()
                || !gate.visible.get() || gate.prompt.borrow().is_some()
                || !web.uri().is_some_and(|uri| eligible(&origin, &uri))
            {
                request.deny();
                return true;
            }
            let dialog = gtk::MessageDialog::new(
                None::<&gtk::Window>,
                gtk::DialogFlags::MODAL,
                gtk::MessageType::Question,
                gtk::ButtonsType::None,
                "Allow microphone access for this Instance tab?",
            );
            dialog.set_title(crate::TITLE);
            dialog.set_secondary_text(Some(&format!(
                "{} and any content embedded in this tab could use your microphone, even in the background. Close the tab to end access.",
                origin.origin().ascii_serialization()
            )));
            dialog.add_button("Deny", ResponseType::Cancel);
            dialog.add_button("Allow for this tab", ResponseType::Accept);
            dialog.set_default_response(ResponseType::Cancel);
            dialog.set_keep_above(true);
            // Retain the permission on GTK's UI thread. Never block the Rune
            // event loop or open a nested GTK loop while awaiting a decision.
            gate.prompt.replace(Some((dialog.clone(), request.clone())));
            let current = Rc::downgrade(&gate);
            let view = web.downgrade();
            let origin = origin.clone();
            dialog.connect_response(move |dialog, response| {
                let Some(gate) = current.upgrade() else { return };
                if !gate.prompt.borrow().as_ref().is_some_and(|(p, _)| p == dialog) {
                    return;
                }
                let Some((_, request)) = gate.prompt.take() else { return };
                if response == ResponseType::Accept && gate.visible.get()
                    && view.upgrade().and_then(|web| web.uri()).is_some_and(|uri| eligible(&origin, &uri))
                {
                    request.allow();
                } else {
                    request.deny();
                }
                dialog.close();
            });
            dialog.show_all();
            let pending = dialog.downgrade();
            glib::timeout_add_local_once(Duration::from_secs(30), move || {
                if let Some(dialog) = pending.upgrade() {
                    dialog.response(ResponseType::Cancel);
                }
            });
            true
        });
        if let Some(settings) = WebViewExt::settings(web) {
            settings.set_enable_media_stream(true);
        }
    }
}

impl Drop for Microphone {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_secure_or_loopback_tabs_at_their_original_origin_can_prompt() {
        for (initial, current, allowed) in [
            ("https://instance.test/app", "https://instance.test/", true),
            ("http://localhost:8080/", "http://localhost:8080/chat", true),
            ("https://instance.test/", "https://frame.test/", false),
            ("http://127.0.0.1:9100/", "http://127.0.0.1:9101/", false),
            ("http://instance.test/", "http://instance.test/", false),
        ] {
            assert_eq!(eligible(&Url::parse(initial).unwrap(), current), allowed);
        }
    }
}
