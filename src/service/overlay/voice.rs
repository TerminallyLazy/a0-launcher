//! Recording and transcription belong to the selected Instance. These fixed
//! expressions exchange bounded status and transcript fields only.
use super::{Composer, MAX_QUERY, Service, Surface, bounded, text};
use crate::service::{error, public_error};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{cell::Cell, rc::Rc};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const STATUS: &str = include_str!("voice_status.js");
const START: &str = include_str!("voice_start.js");
const CANCEL: &str = include_str!("voice_cancel.js");

pub(super) struct Session {
    id: Uuid,
    cancel: CancellationToken,
    started: Cell<bool>,
    tab: String,
}

impl Session {
    fn script(&self, template: &'static str) -> String {
        // Only the locally generated identifier varies. A delayed stop for a
        // previous request must never cancel a new recording in the same tab.
        template.replace("__SESSION__", &self.id.simple().to_string())
    }
    fn stop(&self, app: &Service) {
        self.cancel.cancel();
        if !self.started.replace(false) {
            return;
        }
        let tab = self.tab.clone();
        let script = self.script(CANCEL);
        let svc = app.clone();
        app.spawn(async move {
            // A revoked lease must still be able to stop its own recording.
            // Tab IDs are unique even if the same Instance is reopened.
            let _ = svc.page_task(&tab, &script).await;
        });
    }
    fn check(&self, app: &Service, lease: &Value) -> Result<()> {
        let tab = app.check_tag_lease(lease)?;
        ensure!(
            !self.cancel.is_cancelled() && tab["id"] == self.tab,
            error(
                "A0_TAG_LEASE_CHANGED",
                "The selected Instance connection changed."
            )
        );
        if cfg!(target_os = "linux") && tab["visible"] != true {
            return Err(error(
                "A0_TAG_MICROPHONE_TAB_HIDDEN",
                "Select the A0 Tag Instance tab or show its detached page before using the microphone.",
            ));
        }
        Ok(())
    }
    async fn record(&self, app: &Service, surface: &Surface, lease: &Value) -> Result<Value> {
        self.check(app, lease)?;
        let status = app
            .page_task(&self.tab, STATUS)
            .await
            .map_err(|_| unavailable())?;
        self.check(app, lease)?;
        let notice = notice(&status)?;
        surface.render(app, "microphoneStatus", json!({"message":notice}));
        app.ensure_tag_microphone().await?;
        self.check(app, lease)?;
        self.started.set(true);
        let recorded = app
            .page_task(&self.tab, &self.script(START))
            .await
            .map_err(|_| unavailable())?;
        self.started.set(false);
        app.check_tag_lease(lease)?;
        Ok(transcript(&recorded))
    }
}

fn unavailable() -> anyhow::Error {
    error(
        "A0_TAG_MICROPHONE_UNAVAILABLE",
        "Whisper STT could not transcribe the recording. Check the selected Instance.",
    )
}
fn notice(status: &Value) -> Result<String> {
    ensure!(
        status["enabled"] == true,
        error(
            "A0_TAG_MICROPHONE_DISABLED",
            "Whisper STT is disabled in the selected Agent Zero Instance."
        )
    );
    let model = bounded(text(&status["config"]["model_size"]), 32);
    let model = if model.trim().is_empty() {
        "base"
    } else {
        model.trim()
    };
    Ok(if text(&status["package"]["version"]).trim().is_empty() {
        format!(
            "Agent Zero will prepare Whisper and load the {model} model after recording. First use may take a few minutes."
        )
    } else if status["model"]["loading"] == true {
        format!("Agent Zero is loading the Whisper {model} model…")
    } else if status["model"]["ready"] != true {
        format!(
            "Agent Zero will download and load the Whisper {model} model after recording. First use may take a few minutes."
        )
    } else {
        String::new()
    })
}
fn transcript(input: &Value) -> Value {
    if input["cancelled"] == true {
        return json!({"cancelled":true});
    }
    let failure = bounded(text(&input["error"]), 512);
    if !failure.trim().is_empty() {
        return json!({"error":failure.trim()});
    }
    let words = bounded(text(&input["text"]).trim(), MAX_QUERY);
    if words.is_empty() {
        return json!({"error":"Whisper STT did not return a transcription."});
    }
    json!({"text":words,"sendImmediately":input["sendImmediately"]==true})
}

impl Composer {
    pub(super) fn stop_voice(&self, app: &Service) {
        if let Some(session) = self.voice.take() {
            session.stop(app);
        }
    }
}

impl Surface {
    pub(super) fn start_voice(self: &Rc<Self>, app: &Service) {
        let Some(composer) = &self.composer else {
            return;
        };
        if composer.voice.borrow().is_some() {
            return;
        }
        let session = Rc::new(Session {
            id: Uuid::new_v4(),
            cancel: self.closed.child_token(),
            started: Cell::new(false),
            tab: text(&composer.lease["tab"]["id"]).to_owned(),
        });
        composer.voice.replace(Some(session.clone()));
        let svc = app.clone();
        let surface = self.clone();
        app.spawn(async move {
            let Some(composer) = &surface.composer else {
                return;
            };
            let result = tokio::select! {
                biased;
                _=session.cancel.cancelled()=>return,
                value=session.record(&svc,&surface,&composer.lease)=>value
            };
            if session.cancel.is_cancelled() {
                return;
            }
            composer.voice.take();
            if svc.check_tag_lease(&composer.lease).is_err() {
                session.stop(&svc);
                svc.dismiss_overlay();
                return;
            }
            let data = result.unwrap_or_else(|e| {
                session.stop(&svc);
                json!({"error":bounded(text(&public_error(&e)["message"]),512)})
            });
            surface.render(&svc, "microphone", data);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn voice_feedback_is_bounded_and_only_the_plugin_controls_submission() {
        assert!(notice(&json!({"enabled":false})).is_err());
        assert!(
            notice(&json!({"enabled":true}))
                .unwrap()
                .contains("prepare Whisper")
        );
        let mut status = json!({"enabled":true,"package":{"version":"1"},"model":{"loading":true},"config":{"model_size":"small"}});
        assert!(
            notice(&status)
                .unwrap()
                .contains("loading the Whisper small")
        );
        status["model"]["loading"] = false.into();
        assert!(notice(&status).unwrap().contains("download and load"));
        status["model"]["ready"] = true.into();
        assert!(notice(&status).unwrap().is_empty());
        let result =
            transcript(&json!({"text":"中".repeat(2049),"sendImmediately":true,"raw":"ignored"}));
        assert_eq!(
            result,
            json!({"text":"中".repeat(2048),"sendImmediately":true})
        );
        assert_eq!(
            transcript(&json!({"text":"ignored","cancelled":true,"sendImmediately":true})),
            json!({"cancelled":true})
        );
        assert_eq!(
            transcript(&json!({"text":"ignored","error":"failed","sendImmediately":true})),
            json!({"error":"failed"})
        );
    }
}
