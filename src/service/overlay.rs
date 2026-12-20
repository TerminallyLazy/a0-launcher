//! A0 Tag's sandboxed palette and results. Every asynchronous operation belongs
//! to a single native window. Replacing that window cancels all pending work.
mod attachments;
mod intent;
#[cfg(test)]
mod tests;
mod voice;

use super::{
    Service,
    dashboard::array,
    tag::normalize_profiles,
    tag_context::{bounded, valid_profile},
    text,
};
use anyhow::Result;
use intent::Intent;
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};
use tokio::{
    sync::oneshot,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

const MAX_QUERY: usize = 2048;
const MAX_RESULT: usize = 16_384;
const OPEN_WAIT: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(super) struct Overlay {
    sequence: Cell<u64>,
    current: RefCell<Option<Rc<Surface>>>,
}

struct Surface {
    id: String,
    data: Value,
    ready: Cell<bool>,
    closed: CancellationToken,
    auto_hide: bool,
    copy_text: String,
    composer: Option<Composer>,
}

struct Composer {
    lease: Value,
    reply: RefCell<Option<oneshot::Sender<Value>>>,
    attachments: RefCell<Vec<attachments::Selection>>,
    selecting: Cell<bool>,
    expanded: Cell<bool>,
    voice: RefCell<Option<Rc<voice::Session>>>,
}

impl Surface {
    fn render(&self, app: &Service, view: &str, data: Value) {
        if self.ready.get() && !self.closed.is_cancelled() {
            app.post("tag.render", json!({"id":self.id,"view":view,"data":data}));
        }
    }
    fn menu(&self, app: &Service, expanded: bool) {
        if let Some(composer) = &self.composer
            && composer.expanded.replace(expanded) != expanded
        {
            app.post("tag.resize", json!({"id":self.id,"expanded":expanded}));
        }
    }
    fn close_menu(&self, app: &Service) {
        self.menu(app, false);
        self.render(app, "closeMenu", json!({}));
    }
    fn interactive(&self) -> bool {
        self.composer.is_some() || self.data["interactive"] == true
    }
}

impl Service {
    pub(super) fn tag_status(&self, message: &str) {
        self.dismiss_overlay();
        #[cfg(target_os = "linux")]
        if std::env::var("XDG_SESSION_TYPE").as_deref() == Ok("wayland") {
            // Even an inactive Wayland progress window can steal focus from
            // the captured text field. A notification is best effort.
            let summary =
                bounded(message, 240).replace(|c: char| c.is_control() || "<>&".contains(c), " ");
            self.spawn(async move {
                let _ = super::run(
                    super::command("notify-send").args([
                        "--urgency=low",
                        "--expire-time=1800",
                        "--",
                        "A0 Tag",
                        &summary,
                    ]),
                    Duration::from_secs(3),
                    4096,
                )
                .await;
            });
            return;
        }
        self.open_overlay(json!({"kind":"working","title":"Agent Zero","message":bounded(message,240),"copyable":false,"interactive":false}),None,String::new(),false);
    }
    pub(super) fn tag_completion(&self, message: &str) {
        self.dismiss_overlay();
        self.open_overlay(json!({"kind":"success","title":"A0 Tag","message":bounded(message,240),"copyable":false,"interactive":false}),None,String::new(),true);
    }
    pub(super) fn tag_result(&self, options: Value) {
        self.dismiss_overlay();
        let copy = bounded(text(&options["copyText"]), MAX_RESULT);
        let kind = match text(&options["kind"]) {
            k @ ("error" | "warning") => k,
            _ => "success",
        };
        let title = options["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("A0 Tag");
        self.open_overlay(json!({"kind":kind,"title":bounded(title,80),"message":bounded(text(&options["message"]),MAX_RESULT),"copyable":!copy.is_empty(),"interactive":true}),None,copy,false);
    }
    pub(super) fn focus_composer(&self) -> bool {
        let Some(surface) = self
            .overlay
            .current
            .borrow()
            .clone()
            .filter(|s| s.composer.is_some())
        else {
            return false;
        };
        if surface.ready.get() {
            self.post("window.focus", json!({"id":surface.id}));
        }
        true
    }
    pub(super) async fn tag_composer(&self, lease: &Value, options: Value) -> Result<Value> {
        self.check_tag_lease(lease)?;
        if self.focus_composer() {
            return Ok(Value::Null);
        }
        self.dismiss_overlay();
        let profiles = normalize_profiles(&options["profiles"]);
        let available = array(&profiles);
        let Some(first) = available.first() else {
            return Ok(Value::Null);
        };
        let preferred = text(&options["profile"]).trim();
        let selected = if available.iter().any(|p| p["key"] == preferred) {
            preferred
        } else {
            text(&first["key"])
        };
        let (reply, submitted) = oneshot::channel();
        let composer = Composer {
            lease: lease.clone(),
            reply: RefCell::new(Some(reply)),
            attachments: RefCell::default(),
            selecting: Cell::new(false),
            expanded: Cell::new(false),
            voice: RefCell::default(),
        };
        self.open_overlay(
            json!({"profiles":profiles,"selectedProfile":selected}),
            Some(composer),
            String::new(),
            false,
        );
        let submission = submitted.await.unwrap_or_default();
        if !submission.is_null() {
            self.check_tag_lease(lease)?;
        }
        Ok(submission)
    }

    fn open_overlay(
        &self,
        data: Value,
        composer: Option<Composer>,
        copy_text: String,
        auto_hide: bool,
    ) {
        let next = self.overlay.sequence.get().wrapping_add(1);
        self.overlay.sequence.set(next);
        let surface = Rc::new(Surface {
            id: format!("tag-{next}"),
            data,
            composer,
            copy_text,
            auto_hide,
            closed: CancellationToken::new(),
            ready: Cell::new(false),
        });
        self.overlay.current.replace(Some(surface.clone()));
        let app = self.clone();
        self.spawn(async move{
            let options=json!({"id":surface.id,"composer":surface.composer.is_some(),"interactive":surface.interactive()});
            tokio::select!{
                biased;
                _=surface.closed.cancelled()=>{},
                result=timeout(OPEN_WAIT,app.native("tag.open",options))=>{
                    if !matches!(result,Ok(Ok(Value::Bool(true)))){app.dismiss_overlay();}
                }
            }
        });
    }
    pub(super) fn dismiss_overlay(&self) {
        self.finish_overlay(true, None);
    }
    fn finish_overlay(&self, close: bool, submission: Option<Value>) {
        let Some(surface) = self.overlay.current.take() else {
            return;
        };
        surface.closed.cancel();
        if let Some(composer) = &surface.composer {
            composer.stop_voice(self);
            if let Some(reply) = composer.reply.take() {
                if let Some(request) = submission {
                    // Only after the host accepts the close may the previous
                    // application regain focus and the tagged chat begin.
                    let app = self.clone();
                    self.spawn(async move {
                        let result =
                            timeout(OPEN_WAIT, app.native("tag.close", json!({"id":surface.id})))
                                .await;
                        let _ = reply.send(if matches!(result, Ok(Ok(Value::Bool(true)))) {
                            request
                        } else {
                            Value::Null
                        });
                    });
                    return;
                }
                let _ = reply.send(Value::Null);
            }
        }
        if close {
            self.post("tag.close", json!({"id":surface.id}));
        }
    }

    pub(super) fn overlay_event(&self, action: &str, payload: Value) {
        let Some(surface) = self.overlay.current.borrow().clone() else {
            return;
        };
        let id = match action {
            "window.closed" | "tag.blur" => text(&payload),
            _ => text(&payload["surface"]),
        };
        if id != surface.id {
            return;
        }
        match action {
            "document.ready" if !surface.ready.replace(true) => {
                let composer = surface.composer.is_some();
                surface.render(
                    self,
                    if composer { "composer" } else { "overlay" },
                    surface.data.clone(),
                );
                if composer {
                    self.focus_composer();
                }
                if surface.auto_hide {
                    let app = self.clone();
                    self.spawn(async move {
                        tokio::select! {
                            biased;
                            _=surface.closed.cancelled()=>{},
                            _=sleep(Duration::from_millis(1800))=>app.dismiss_overlay(),
                        }
                    });
                }
            }
            "window.closed" => self.finish_overlay(false, None),
            "tag.blur" if surface.ready.get() && surface.composer.is_some() => {
                surface.close_menu(self)
            }
            "tag.intent" if surface.ready.get() && surface.interactive() => {
                let Some(intent) = intent::parse(text(&payload["url"]), surface.composer.is_some())
                else {
                    return;
                };
                self.overlay_intent(&surface, intent);
            }
            _ => {}
        }
    }
    fn overlay_intent(&self, surface: &Rc<Surface>, intent: Intent) {
        let Some(composer) = &surface.composer else {
            match intent {
                Intent::Copy if !surface.copy_text.is_empty() => {
                    self.post("tag.copy", json!({"text":surface.copy_text}))
                }
                Intent::Dismiss => self.dismiss_overlay(),
                _ => {}
            }
            return;
        };
        if self.check_tag_lease(&composer.lease).is_err() {
            self.dismiss_overlay();
            return;
        }
        match intent {
            Intent::Submit { query, profile } => {
                if !array(&surface.data["profiles"])
                    .iter()
                    .any(|p| p["key"] == profile)
                {
                    return;
                }
                let paths: Vec<_> = composer
                    .attachments
                    .borrow()
                    .iter()
                    .map(|item| item.path.clone())
                    .collect();
                self.finish_overlay(true,Some(json!({"action":"submit","query":query,"profile":profile,"attachmentPaths":paths})));
            }
            Intent::Cancel => self.dismiss_overlay(),
            Intent::Menu(open) => surface.menu(self, open),
            Intent::Attach { folder } => surface.pick_attachments(self, folder),
            Intent::Clear => {
                composer.attachments.borrow_mut().clear();
                surface.render(self, "attachments", json!({"items":[],"error":""}));
            }
            Intent::Microphone(true) => surface.start_voice(self),
            Intent::Microphone(false) => composer.stop_voice(self),
            Intent::Copy | Intent::Dismiss => {}
        }
    }
}
