use super::{Service, auth, error, missing, store, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

fn load_error() -> anyhow::Error {
    error(
        "UI_UNAVAILABLE",
        "Could not load the Instance. Check its address and certificate.",
    )
}
fn nonce() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

impl Service {
    fn watch_load(&self, id: &str) {
        let cancel = CancellationToken::new();
        {
            let mut tabs = self.tabs.borrow_mut();
            let Some(tab) = tabs.get_mut(id) else { return };
            if tab.timer.is_some() {
                return;
            }
            tab.timer = Some(cancel.clone());
        }
        let app = self.clone();
        let id = id.to_string();
        self.spawn(async move {
            tokio::select! {
                biased;
                _=cancel.cancelled()=>{},
                _=tokio::time::sleep(Duration::from_secs(30))=>app.loaded(&id,false)
            }
        });
    }
    fn loaded(&self, id: &str, success: bool) {
        {
            let mut tabs = self.tabs.borrow_mut();
            let Some(tab) = tabs.get_mut(id) else { return };
            if let Some(timer) = tab.timer.take() {
                timer.cancel();
            }
            if let Some(reply) = tab.loading_reply.take() {
                let _ = reply.send(success);
            }
            tab.ready = true;
            tab.loading = false;
            tab.shortcut_limit = None;
        }
        self.layout();
        self.tabs_changed();
    }
    pub(super) async fn navigate(&self, id: &str, target: &Value, create: bool) -> Result<()> {
        let url = text(&target["url"]);
        let (previous, life, generation) = {
            let tabs = self.tabs.borrow();
            let tab = tabs.get(id).ok_or_else(missing)?;
            ensure!(auth::same(text(&tab.target["url"]), url), load_error());
            (tab.url.clone(), tab.lifetime.clone(), tab.navigation)
        };
        if !create {
            if previous == url && auth::http(url).is_some_and(|u| u.path() != "/login") {
                return Ok(());
            }
            if previous != url && previous.split('#').next() == url.split('#').next() {
                self.native(
                    "instance.command",
                    json!({"id":id,"action":"navigate","url":url}),
                )
                .await?;
                self.tabs.borrow_mut().get_mut(id).ok_or_else(missing)?.url = url.to_owned();
                return Ok(());
            }
        }
        let (attempted, cookies) = tokio::select! {
            biased;
            _=life.cancelled()=>return Err(missing()),
            result=self.sign_in(target, None)=>result,
        };
        let (sender, mut ready) = oneshot::channel();
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.get_mut(id).ok_or_else(missing)?;
            ensure!(
                generation == tab.navigation && tab.loading_reply.is_none(),
                load_error()
            );
            tab.login_attempted = attempted;
            tab.loading = true;
            tab.loading_reply = Some(sender);
        }
        if !create {
            self.watch_load(id);
        }
        let (action, payload) = if create {
            (
                "instance.create",
                json!({"id":id,"url":url,"cookies":cookies,"version":self.version,"eventKey":nonce()}),
            )
        } else {
            (
                "instance.command",
                json!({"id":id,"action":"navigate","url":url,"cookies":cookies}),
            )
        };
        // A covered Rune window can take arbitrarily long to perform its
        // first mount. Start one timer at the earlier of ack and loading.
        let success = tokio::select! {
            result=&mut ready=>result?,
            result=self.native(action,payload)=>{
                if result.is_err(){self.loaded(id,false);}
                else if create && self.tabs.borrow().get(id).is_some_and(|t|t.loading_reply.is_some()){self.watch_load(id);}
                ready.await?
            },
        };
        ensure!(success, load_error());
        Ok(())
    }
    pub(in crate::service) fn active_login(&self, id: &str, generation: u64) -> bool {
        let tabs = self.tabs.borrow();
        tabs.active == id
            && tabs.get(id).is_some_and(|tab| {
                tab.ready
                    && !tab.detached
                    && tab.detaching.is_none()
                    && !tab.returning
                    && tab.navigation == generation
                    && auth::same(&tab.url, text(&tab.target["url"]))
                    && auth::http(&tab.url).is_some_and(|u| {
                        u.path() == "/login" && (u.scheme() == "https" || auth::local(&u))
                    })
            })
    }

    pub(in crate::service) fn check_login_tab(
        &self,
        binding: &Value,
        remote: bool,
        instance: &str,
        address: &str,
    ) -> Result<(String, u64)> {
        let changed = || {
            error(
                "INSTANCE_CHANGED",
                "The login page changed. Reopen the login form.",
            )
        };
        let id = text(&binding["id"]);
        let generation = binding["navigation"].as_u64().ok_or_else(changed)?;
        let tabs = self.tabs.borrow();
        let tab = tabs.get(id).ok_or_else(changed)?;
        let (kind, key) = if remote {
            ("remote", "instanceId")
        } else {
            ("local", "containerId")
        };
        ensure!(
            self.active_login(id, generation)
                && !tab.loading
                && tab.target["kind"] == kind
                && tab.target[key] == instance
                && auth::same(&tab.url, address)
                && (!remote || auth::http(text(&tab.target["url"])) == auth::http(address)),
            changed()
        );
        Ok((id.to_owned(), generation))
    }

    // Explicitly saving from an attached key permits one fresh attempt, even
    // if automatic recovery already ran. Never open a replacement tab.
    pub(in crate::service) fn retry_saved_login(&self, id: &str, generation: u64) {
        if !self.active_login(id, generation) {
            return;
        }
        let (target, life) = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(tab) = tabs.get_mut(id).filter(|tab| !tab.loading) else {
                return;
            };
            tab.loading = true;
            tab.login_attempted = true;
            (tab.target.clone(), tab.lifetime.clone())
        };
        self.tabs_changed();
        self.recover_login(id, target, generation, life, true);
    }

    fn complete_navigation(&self, id: &str, url: &str) {
        let recovery = {
            let mut tabs = self.tabs.borrow_mut();
            let Some(tab) = tabs.get_mut(id) else { return };
            let previous = std::mem::replace(&mut tab.url, url.into());
            let login = auth::http(url).is_some_and(|u| u.path() == "/login");
            if !login {
                tab.login_attempted = false;
            }
            if login && !tab.login_attempted {
                tab.login_attempted = true;
                let mut target = tab.target.clone();
                let previous = auth::http(&previous).and_then(|u| {
                    if u.path() == "/login" {
                        u.join("/").ok()
                    } else {
                        Some(u)
                    }
                });
                if let Some(previous) = previous {
                    target["url"] = previous.as_str().into();
                }
                Some((target, tab.navigation, tab.lifetime.clone()))
            } else {
                None
            }
        };
        let Some((target, generation, life)) = recovery else {
            self.loaded(id, true);
            return;
        };
        self.recover_login(id, target, generation, life, false);
    }

    fn recover_login(
        &self,
        id: &str,
        target: Value,
        generation: u64,
        life: CancellationToken,
        attached: bool,
    ) {
        let id = id.to_owned();
        let app = self.clone();
        self.spawn(async move {
            let owner = attached.then_some((id.as_str(), generation));
            let (_, cookies) = tokio::select! {
                biased;
                _=life.cancelled()=>return,
                result=app.sign_in(&target, owner)=>result,
            };
            if !app
                .tabs
                .borrow()
                .get(&id)
                .is_some_and(|tab| tab.navigation == generation)
            {
                return;
            }
            if cookies.is_empty() || (attached && !app.active_login(&id, generation)) {
                app.loaded(&id, true);
                return;
            }
            // Start the navigation deadline after any OS credential prompt.
            if attached {
                app.watch_load(&id);
            }
            if app
                .native(
                    "instance.command",
                    json!({"id":id,"action":"navigate","url":target["url"],"cookies":cookies}),
                )
                .await
                .is_err()
            {
                app.loaded(&id, false);
            }
        });
    }

    pub(in crate::service) fn instance_event(&self, event: Value) {
        let id = text(&event["id"]);
        let kind = text(&event["type"]);
        let url = text(&event["url"]);
        let same = {
            let tabs = self.tabs.borrow();
            let Some(tab) = tabs.get(id) else { return };
            auth::same(text(&tab.target["url"]), url)
        };
        match kind {
            "loading" if same => {
                {
                    let mut tabs = self.tabs.borrow_mut();
                    let Some(tab) = tabs.get_mut(id) else { return };
                    tab.navigation = tab.navigation.wrapping_add(1);
                    tab.tasks.clear();
                    tab.loading = true;
                    tab.favicon.clear();
                    if tab.loading_reply.is_none()
                        && let Some(old) = tab.timer.take()
                    {
                        old.cancel();
                    }
                }
                self.watch_load(id);
                self.tabs_changed();
            }
            "loaded" if same => self.complete_navigation(id, url),
            "failed" => self.loaded(id, false),
            "destroyed" => {
                let _ = self.close_tab(id);
            }
            "navigate" if same => self.post(
                "instance.command",
                json!({"id":id,"action":"navigate","url":url}),
            ),
            "external" if !same => self.safe_external(url),
            "shortcut" if same => self.shortcut(id, &event["input"]),
            "favicon" if same => {
                {
                    let mut tabs = self.tabs.borrow_mut();
                    let Some(tab) = tabs.get_mut(id) else { return };
                    let icon = store::normalize_instance_favicon(text(&event["favicon"]));
                    if url != tab.url || tab.favicon == icon {
                        return;
                    }
                    tab.favicon = icon;
                }
                self.tabs_changed();
            }
            "result" if same => {
                if let Some(sender) = self
                    .tabs
                    .borrow_mut()
                    .get_mut(id)
                    .and_then(|tab| tab.tasks.remove(text(&event["requestId"])))
                    && event["failed"] != true
                {
                    let _ = sender.send(event["value"].clone());
                }
            }
            _ => {}
        }
    }
    pub(in crate::service) fn safe_external(&self, url: &str) {
        if !self.smoke
            && let Some(dest) = auth::http(url).filter(|u| !auth::local(u))
        {
            self.post("openExternal", json!({"url":dest.as_str()}));
        }
    }

    /// Only constant Launcher-owned operations reach the untrusted document.
    /// Correlate with an unpredictable ID and cancel on any navigation.
    pub(in crate::service) async fn page_task(&self, id: &str, script: &str) -> Result<Value> {
        let request = nonce();
        let (tx, rx) = oneshot::channel();
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.get_mut(id).ok_or_else(missing)?;
            tab.tasks.retain(|_, t| !t.is_closed());
            ensure!(
                tab.tasks.len() < 8,
                error("INSTANCE_BUSY", "The Instance is busy.")
            );
            tab.tasks.insert(request.clone(), tx);
        }
        let task = async {
            self.native(
                "instance.command",
                json!({"id":id,"action":"page-task","requestId":request,"script":script}),
            )
            .await?;
            Ok::<_, anyhow::Error>(rx.await?)
        };
        let result = tokio::time::timeout(Duration::from_secs(315), task).await;
        if let Some(tab) = self.tabs.borrow_mut().get_mut(id) {
            tab.tasks.remove(&request);
        }
        result?
    }
    pub(super) fn open_section(&self, id: &str, target: &Value) {
        if target["section"] != "self-update" {
            return;
        }
        let svc = self.clone();
        let id = id.to_owned();
        self.spawn(async move {
            let _ = svc.page_task(&id, include_str!("self_update.js")).await;
        });
    }
}
