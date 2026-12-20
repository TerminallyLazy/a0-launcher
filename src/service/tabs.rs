//! Instance identity, order, keyboard focus and live window handoffs.
//! The webview stays owned by Rune and never receives a Launcher API.
mod browser;
mod shortcuts;

use super::{Service, auth, error, store, text};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use tokio::sync::{Notify, oneshot};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct Tabs {
    order: Vec<Tab>,
    next: u64,
    active: String,
    bounds: Value,
}
struct Tab {
    id: String,
    key: String,
    target: Value,
    url: String,
    favicon: String,
    loading: bool,
    ready: bool,
    detached: bool,
    detaching: Option<Arc<Notify>>,
    returning: bool,
    visible: bool,
    host: Value,
    zoom: f64,
    shortcut_limit: Option<usize>,
    navigation: u64,
    login_attempted: bool,
    lifetime: CancellationToken,
    timer: Option<CancellationToken>,
    loading_reply: Option<oneshot::Sender<bool>>,
    tasks: HashMap<String, oneshot::Sender<Value>>,
}
impl Drop for Tab {
    fn drop(&mut self) {
        self.lifetime.cancel();
        if let Some(notify) = self.detaching.take() {
            notify.notify_waiters();
        }
        if let Some(timer) = self.timer.take() {
            timer.cancel();
        }
    }
}
impl Tab {
    fn snapshot(&self, active: &str) -> Value {
        let mut public = json!({
            "id":self.id,"kind":self.target["kind"],"title":self.target["title"],
            "url":self.url,"containerId":self.target["containerId"],"instanceId":self.target["instanceId"],
            "active":self.id==active,"loading":self.loading,"canReload":self.ready,"navigation":self.navigation,
            "color":self.target["color"],"icon":self.target["icon"],"hostAccess":self.host
        });
        if self.detached {
            public["detached"] = true.into();
        }
        if !self.favicon.is_empty() {
            public["favicon"] = self.favicon.clone().into();
        }
        public
    }
}
fn missing() -> anyhow::Error {
    error("INSTANCE_NOT_FOUND", "Instance tab not found.")
}
fn invalid() -> anyhow::Error {
    error("INVALID_INPUT", "Invalid request.")
}
fn not_ready() -> anyhow::Error {
    error("UI_UNAVAILABLE", "The Instance is still loading.")
}
pub(super) fn id_of(body: &Value) -> &str {
    body["tabId"]
        .as_str()
        .or_else(|| body["id"].as_str())
        .unwrap_or_default()
}
fn bounded_title(value: &str) -> String {
    let value = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if value.is_empty() {
        "Agent Zero".into()
    } else {
        value.chars().take(80).collect()
    }
}

impl Tabs {
    fn get(&self, id: &str) -> Option<&Tab> {
        self.order.iter().find(|tab| tab.id == id)
    }
    fn get_mut(&mut self, id: &str) -> Option<&mut Tab> {
        self.order.iter_mut().find(|tab| tab.id == id)
    }
    fn first(&self) -> String {
        self.order
            .iter()
            .find(|tab| !tab.detached)
            .map(|tab| tab.id.clone())
            .unwrap_or_default()
    }
    fn snapshot(&self) -> Value {
        json!({"tabs":self.order.iter().map(|t|t.snapshot(&self.active)).collect::<Vec<_>>(),"activeTabId":self.active})
    }
    fn reorder(&mut self, ids: &Value) -> Result<()> {
        let ids = ids.as_array().ok_or_else(invalid)?;
        let slots: Vec<_> = self
            .order
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.detached)
            .map(|(i, _)| i)
            .collect();
        let mut expected: Vec<_> = slots.iter().map(|&i| self.order[i].id.as_str()).collect();
        let mut incoming: Vec<_> = ids.iter().map(text).collect();
        expected.sort_unstable();
        incoming.sort_unstable();
        if expected != incoming {
            return Err(error("INVALID_INPUT", "Invalid Instance tab order."));
        }
        for (slot, id) in slots.into_iter().zip(ids) {
            let item = self
                .order
                .iter()
                .position(|t| id == &t.id)
                .ok_or_else(invalid)?;
            self.order.swap(item, slot);
        }
        Ok(())
    }
    pub(super) fn authorized(
        &self,
        surface: &str,
        action: &str,
        body: &Value,
        smoke: bool,
    ) -> bool {
        let Some(tab) = self
            .get(surface)
            .filter(|tab| tab.detached || tab.detaching.is_some())
        else {
            return false;
        };
        match action {
            "launcher-shortcut"
            | "docker-manager:getInstanceTabs"
            | "docker-manager:chooseInstanceIcon"
            | "docker-manager:chooseHostAccessFolder" => true,
            "docker-manager:retryHostGateway"
            | "docker-manager:hostGatewayCommand"
            | "docker-manager:setInstanceHostAccess" => body["tabId"] == surface,
            "docker-manager:reattachInstanceTab"
            | "docker-manager:reloadInstanceTab"
            | "docker-manager:setDetachedInstanceContentVisible" => id_of(body) == surface,
            "docker-manager:setRemoteInstanceAppearance" => {
                tab.target["kind"] == "remote" && body["id"] == tab.target["instanceId"]
            }
            "docker-manager:setLocalInstanceAppearance" => {
                tab.target["kind"] == "local"
                    && !text(&tab.target["containerId"]).is_empty()
                    && body["containerId"] == tab.target["containerId"]
            }
            "smoke.report" => smoke,
            _ => false,
        }
    }
}

impl Service {
    /// Service-only snapshot includes the address used for the leased gateway,
    /// even when the user has since followed an in-page link.
    pub(super) fn tab(&self, id: &str) -> Value {
        let tabs = self.tabs.borrow();
        let Some(tab) = tabs.get(id) else {
            return Value::Null;
        };
        let mut state = tab.snapshot(&tabs.active);
        state["key"] = tab.key.clone().into();
        state["gatewayHost"] = tab.target["url"].clone();
        state["hostAccessConfig"] = tab.host["config"].clone();
        state["visible"] = json!(if tab.detached {
            tab.visible
        } else {
            tabs.active == id && !tabs.bounds.is_null()
        });
        state
    }
    pub(super) fn open_tabs(&self) -> Vec<Value> {
        self.tabs
            .borrow()
            .order
            .iter()
            .map(|t| self.tab(&t.id))
            .collect()
    }
    pub(super) fn set_tab_host(&self, id: &str, host: Value) {
        {
            let mut tabs = self.tabs.borrow_mut();
            let Some(tab) = tabs.get_mut(id) else { return };
            tab.host = host;
        }
        self.tabs_changed();
    }
    pub(super) fn update_appearance(&self, kind: &str, identity: &str, patch: &Value) {
        let key = format!("{kind}:{identity}");
        {
            let mut tabs = self.tabs.borrow_mut();
            let Some(tab) = tabs.order.iter_mut().find(|t| t.key == key) else {
                return;
            };
            tab.target["color"] = store::normalize_instance_color(text(&patch["color"])).into();
            tab.target["icon"] = store::normalize_instance_icon(text(&patch["icon"])).into();
        }
        self.tabs_changed();
    }
    fn tabs_changed(&self) {
        let tabs = self.tabs.borrow();
        let snapshot = tabs.snapshot();
        self.publish("docker-manager:instanceTabs", snapshot.clone());
        for tab in tabs.order.iter().filter(|t| t.detached) {
            self.publish_to(&tab.id, "docker-manager:instanceTabs", snapshot.clone());
        }
        drop(tabs);
        if !self.smoke {
            self.refresh_tag();
        }
    }
    fn layout(&self) {
        let mut tabs = self.tabs.borrow_mut();
        let active = tabs.active.clone();
        let showing = tabs
            .get(&active)
            .is_some_and(|tab| tab.ready && !tab.detached)
            && !tabs.bounds.is_null();
        let bounds = if showing { &tabs.bounds } else { &Value::Null };
        self.post("instance.layout", json!({"id":active,"bounds":bounds}));
        let limit = (1 + tabs.order.iter().filter(|t| !t.detached).count()).min(9);
        for tab in &mut tabs.order {
            let id = &tab.id;
            let available = if tab.detached {
                let visible = tab.visible && tab.ready;
                self.post("instance.visibility", json!({"id":id,"visible":visible}));
                usize::from(visible)
            } else if showing && *id == active {
                limit
            } else {
                0
            };
            if tab.ready && tab.shortcut_limit != Some(available) {
                self.post(
                    "instance.command",
                    json!({"id":id,"action":"shortcuts","limit":available}),
                );
                tab.shortcut_limit = Some(available);
            }
        }
    }
    fn select(&self, id: &str) -> Result<Value> {
        {
            let mut tabs = self.tabs.borrow_mut();
            if !id.is_empty() && !tabs.get(id).is_some_and(|t| !t.detached) {
                return Err(missing());
            }
            tabs.active = id.into();
        }
        self.layout();
        self.tabs_changed();
        Ok(self.tabs.borrow().snapshot())
    }
    pub(super) fn close_instance(&self, kind: &str, id: &str) {
        let key = format!("{kind}:{id}");
        let tab_id = self
            .tabs
            .borrow()
            .order
            .iter()
            .find(|t| t.key == key)
            .map(|t| t.id.clone());
        if let Some(tab_id) = tab_id {
            let _ = self.close_tab(&tab_id);
        }
    }
    pub(super) fn close_tab(&self, id: &str) -> Result<Value> {
        let key = {
            let mut tabs = self.tabs.borrow_mut();
            let index = tabs
                .order
                .iter()
                .position(|t| t.id == id)
                .ok_or_else(missing)?;
            let tab = tabs.order.remove(index);
            if tabs.active == id {
                tabs.active = tabs.first();
            }
            tab.key.clone()
        };
        if !self.smoke {
            self.stop_gateway(&key, "tab_closed");
        }
        self.post("instance.close", json!({"id":id}));
        self.layout();
        self.tabs_changed();
        Ok(self.tabs.borrow().snapshot())
    }
    pub(super) fn window_closed(&self, id: &str) {
        if self
            .tabs
            .borrow()
            .get(id)
            .is_some_and(|t| t.detached || t.detaching.is_some())
        {
            let _ = self.close_tab(id);
        }
    }
    async fn wait_detached(&self, id: &str) -> Result<()> {
        let pending = self.tabs.borrow().get(id).and_then(|t| t.detaching.clone());
        if let Some(waiter) = pending {
            waiter.notified().await;
        }
        ensure!(
            self.tabs.borrow().get(id).is_some_and(|t| t.detached),
            missing()
        );
        Ok(())
    }
    async fn detach(&self, id: &str) -> Result<Value> {
        let title = {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs
                .get_mut(id)
                .filter(|t| t.detaching.is_none())
                .ok_or_else(missing)?;
            if tab.detached {
                self.post("window.focus", json!({"id":id}));
                return Ok(json!({"detached":true,"tabId":id}));
            }
            if !tab.ready {
                return Err(not_ready());
            }
            tab.detaching = Some(Arc::default());
            tab.target["title"].clone()
        };
        let result = self
            .native("instance.detach", json!({"id":id,"title":title}))
            .await;
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.get_mut(id).ok_or_else(missing)?;
            if let Some(waiter) = tab.detaching.take() {
                waiter.notify_waiters();
            }
            result?;
            tab.detached = true;
            tab.visible = true;
            if tabs.active == id {
                tabs.active = tabs.first();
            }
        }
        self.layout();
        self.tabs_changed();
        Ok(json!({"detached":true,"tabId":id}))
    }
    async fn reattach(&self, id: &str) -> Result<Value> {
        self.wait_detached(id).await?;
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs
                .get_mut(id)
                .filter(|t| !t.returning)
                .ok_or_else(missing)?;
            tab.returning = true;
        }
        if self.smoke {
            eprintln!("[smoke] worker received reattach request");
        }
        let result = self.native("instance.reattach", json!({"id":id})).await;
        {
            let mut tabs = self.tabs.borrow_mut();
            let tab = tabs.get_mut(id).ok_or_else(missing)?;
            tab.returning = false;
            result?;
            tab.detached = false;
            tab.visible = true;
        }
        if self.smoke {
            eprintln!("[smoke] native host confirmed reattachment");
        }
        self.select(id)?;
        Ok(json!({"detached":false,"tabId":id}))
    }
}

impl Service {
    async fn resolve_target(&self, body: &Value) -> Result<Value> {
        let requested = text(&body["kind"]).trim();
        let remote = requested == "remote";
        let (source, mut url, identity) = if remote {
            let mut id = text(&body["instanceId"]).trim();
            if id.is_empty() {
                id = text(&body["id"]).trim();
            }
            let remote = self.remote_instance(id).await?;
            let url = auth::http(text(&remote["url"])).ok_or_else(invalid)?;
            (remote, url, id)
        } else {
            ensure!(matches!(requested, "local" | ""), invalid());
            let id = text(&body["containerId"]).trim();
            let address = if id.is_empty() {
                let state = self.refresh_state(false).await?;
                text(&state["uiUrl"]).to_owned()
            } else {
                self.container_ui_url(id, 20_000, 450).await?
            };
            let url = auth::http(&address).filter(auth::local).ok_or_else(|| {
                error(
                    "UI_UNAVAILABLE",
                    "Agent Zero is still starting. Try Open UI again in a moment.",
                )
            })?;
            (body.clone(), url, id)
        };
        let section = if !remote && text(&body["section"]).trim() == "self-update" {
            url.set_fragment(Some("section-self-update"));
            "self-update"
        } else {
            ""
        };
        let kind = if remote { "remote" } else { "local" };
        let key = format!(
            "{kind}:{}",
            if identity.is_empty() {
                url.as_str()
            } else {
                identity
            }
        );
        Ok(json!({
            "key":key,"kind":kind,"url":url.as_str(),"section":section,
            "title":bounded_title(text(&source[if remote{"name"}else{"title"}])),
            "instanceId":if remote{identity}else{""},"containerId":if remote{""}else{identity},
            "color":store::normalize_instance_color(text(&source["color"])),
            "icon":store::normalize_instance_icon(text(&source["icon"]))
        }))
    }
    fn new_tab(&self, id: &str, target: Value) -> Tab {
        Tab {
            id: id.to_owned(),
            key: text(&target["key"]).to_owned(),
            url: text(&target["url"]).to_owned(),
            target,
            favicon: String::new(),
            loading: true,
            ready: false,
            detached: false,
            detaching: None,
            returning: false,
            visible: true,
            zoom: 0.,
            shortcut_limit: None,
            navigation: 0,
            host: if self.smoke {
                json!({"state":"disconnected","connected":false})
            } else {
                json!({"state":"connecting","connected":false,"message":"Preparing Launcher Host access…"})
            },
            login_attempted: false,
            lifetime: self.closing.child_token(),
            timer: None,
            loading_reply: None,
            tasks: HashMap::new(),
        }
    }
    #[cfg(test)]
    pub(super) fn fixture_tab(&self, id: &str, key: &str) {
        let (kind, identity) = key.split_once(':').unwrap();
        let mut tab = self.new_tab(
            id,
            json!({
                "kind":kind,"key":key,"title":"Fixture","url":"http://127.0.0.1:12345/",
                "instanceId":if kind=="remote"{identity}else{""},
                "containerId":if kind=="local"{identity}else{""}
            }),
        );
        tab.ready = true;
        tab.loading = false;
        tab.host = json!({"state":"disconnected","connected":false});
        let mut tabs = self.tabs.borrow_mut();
        tabs.active = id.to_owned();
        tabs.order.push(tab);
        tabs.bounds = json!({"x":0,"y":48,"width":800,"height":600});
    }
    pub(super) async fn open_instance(&self, body: &Value) -> Result<Value> {
        let target = self.resolve_target(body).await?;
        ensure!(self.showing.get() && !self.closing.is_cancelled());
        let key = text(&target["key"]);
        let existing = {
            let mut tabs = self.tabs.borrow_mut();
            if let Some(tab) = tabs.order.iter_mut().find(|t| t.key == key) {
                ensure!(
                    auth::same(text(&tab.target["url"]), text(&target["url"])),
                    error(
                        "INSTANCE_CHANGED",
                        "The address changed. Reopen this Instance."
                    )
                );
                tab.target = target.clone();
                Some((tab.id.clone(), tab.detached, tab.loading))
            } else {
                None
            }
        };
        if let Some((id, detached, loading)) = existing {
            if detached {
                // A rename may have changed both the strip and OS window title.
                self.tabs_changed();
                self.post("window.focus", json!({"id":id,"title":target["title"]}));
            } else {
                if !loading {
                    self.navigate(&id, &target, false).await?;
                }
                self.select(&id)?;
            }
            self.open_section(&id, &target);
            return Ok(
                json!({"opened":true,"tabId":id,"focusedExisting":true,"detached":detached}),
            );
        }
        let (id, previous) = {
            let mut tabs = self.tabs.borrow_mut();
            tabs.next += 1;
            let id = format!("instance-tab-{}", tabs.next);
            let previous = std::mem::replace(&mut tabs.active, id.clone());
            tabs.order.push(self.new_tab(&id, target.clone()));
            (id, previous)
        };
        self.layout();
        self.tabs_changed();
        if let Err(e) = self.navigate(&id, &target, true).await {
            {
                let mut tabs = self.tabs.borrow_mut();
                if tabs.active == id
                    && (previous.is_empty() || tabs.get(&previous).is_some_and(|t| !t.detached))
                {
                    tabs.active = previous;
                }
            }
            let _ = self.close_tab(&id);
            return Err(e);
        }
        ensure!(self.tabs.borrow().get(&id).is_some(), missing());
        self.open_section(&id, &target);
        if !self.smoke {
            self.start_gateway(&id, false);
        }
        Ok(json!({"opened":true,"tabId":id,"focusedExisting":false}))
    }

    pub(super) async fn tab_action(
        &self,
        surface: &str,
        action: &str,
        body: &Value,
    ) -> Result<Value> {
        let id = id_of(body);
        match action {
            "getInstanceTabs" => {
                if surface != "main" {
                    self.wait_detached(surface).await?;
                }
                Ok(self.tabs.borrow().snapshot())
            }
            "setInstanceTabBounds" => {
                let bounds = if body["bounds"].is_object() {
                    &body["bounds"]
                } else {
                    body
                };
                let valid = ["x", "y", "width", "height"].into_iter().all(|key| {
                    let min = if matches!(key, "width" | "height") {
                        80.
                    } else {
                        0.
                    };
                    bounds[key]
                        .as_f64()
                        .is_some_and(|value| (min..=1_000_000.).contains(&value))
                });
                // Viewport updates must not publish a tab event. The renderer
                // remeasures after each snapshot and would otherwise loop.
                self.tabs.borrow_mut().bounds = if valid {
                    json!({"x":bounds["x"],"y":bounds["y"],"width":bounds["width"],"height":bounds["height"]})
                } else {
                    Value::Null
                };
                self.layout();
                Ok(json!({"updated":valid}))
            }
            "openInstanceUi" => self.open_instance(body).await,
            "openContainerUi" => {
                self.open_instance(&json!({"containerId":body["containerId"]}))
                    .await
            }
            "openRemoteInstance" => {
                self.open_instance(&json!({"kind":"remote","instanceId":body["id"]}))
                    .await
            }
            "openUi" => self.open_instance(&json!({})).await,
            "selectInstanceTab" if !id.is_empty() => self.select(id),
            "selectInstanceHome" => self.select(""),
            "reorderInstanceTabs" => {
                self.tabs.borrow_mut().reorder(&body["ids"])?;
                self.tabs_changed();
                Ok(self.tabs.borrow().snapshot())
            }
            "closeInstanceTab" => self.close_tab(id),
            "reloadInstanceTab" => {
                if !self.tabs.borrow().get(id).ok_or_else(missing)?.ready {
                    return Err(not_ready());
                }
                self.post("instance.command", json!({"id":id,"action":"reload"}));
                Ok(json!({"reloaded":true,"tabId":id}))
            }
            "detachInstanceTab" => self.detach(id).await,
            "reattachInstanceTab" if surface == id => self.reattach(id).await,
            "setDetachedInstanceContentVisible" if surface == id => {
                self.wait_detached(id).await?;
                let visible = body["visible"] != false;
                self.tabs
                    .borrow_mut()
                    .get_mut(id)
                    .ok_or_else(missing)?
                    .visible = visible;
                self.layout();
                Ok(json!({"visible":visible}))
            }
            _ => Err(invalid()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refocusing_a_renamed_detached_instance_updates_both_titles_in_place() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut app = Service::fixture(dir.path());
        let frames = app.fixture_frames();
        app.showing.set(true);
        let saved = app
            .store(
                "writeRemoteInstance",
                json!([{"url":"http://127.0.0.1:12345/","name":"Renamed"}]),
            )
            .await?;
        let id = text(&saved["id"]);
        let owner = "instance-tab-1";
        app.fixture_tab(owner, &format!("remote:{id}"));
        app.tabs.borrow_mut().get_mut(owner).unwrap().detached = true;
        app.fixture_tab("instance-tab-2", "local:abcd");
        let reply = app
            .open_instance(&json!({"kind":"remote","instanceId":id}))
            .await?;
        assert_eq!(reply["tabId"], owner);
        assert_eq!(reply["detached"], true);
        let frames: Vec<_> = frames.try_iter().collect();
        let tabs = &frames
            .iter()
            .find(|m| m["action"] == "docker-manager:instanceTabs" && m["surface"] == "main")
            .unwrap()["payload"];
        assert_eq!(tabs["activeTabId"], "instance-tab-2");
        assert_eq!(tabs["tabs"][0]["title"], "Renamed");
        let focus = frames
            .iter()
            .find(|m| m["action"] == "window.focus")
            .unwrap();
        assert_eq!(focus["payload"], json!({"id":owner,"title":"Renamed"}));
        Ok(())
    }

    #[tokio::test]
    async fn saving_from_the_login_key_retries_only_the_original_attached_page() -> Result<()> {
        use tokio::{
            io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
            net::TcpListener,
            task::LocalSet,
            time::{Duration, timeout},
        };
        let test = async {
            let dir = tempfile::tempdir()?;
            let mut app = Service::fixture(dir.path());
            let frames = app.fixture_frames();
            let server = TcpListener::bind("127.0.0.1:0").await?;
            let origin = format!("http://{}", server.local_addr()?);
            let url = format!("{origin}/work");
            let saved = app
                .store("writeRemoteInstance", json!([{"url":url}]))
                .await?;
            let instance = text(&saved["id"]);
            let owner = "instance-tab-1";
            app.fixture_tab(owner, &format!("remote:{instance}"));
            {
                let mut tabs = app.tabs.borrow_mut();
                let tab = tabs.get_mut(owner).unwrap();
                tab.target["url"] = url.clone().into();
                tab.url = format!("{origin}/login?next=/");
                tab.navigation = 3;
                tab.login_attempted = true;
            }
            let mut body = json!({"id":instance,"username":"fixture","password":"synthetic",
                "loginTab":{"id":owner,"navigation":2}});
            let action = "setRemoteInstanceCredentials";
            assert!(app.settings_action(action, &body).await.is_err());
            body["loginTab"]["navigation"] = 3.into();
            let binding = &body["loginTab"];
            assert!(
                app.check_login_tab(binding, true, instance, "https://elsewhere.invalid/")
                    .is_err()
            );
            assert!(app.check_login_tab(binding, true, "other", &url).is_err());
            assert!(
                app.check_login_tab(binding, true, instance, &origin)
                    .is_err()
            );
            app.tabs.borrow_mut().get_mut(owner).unwrap().detached = true;
            assert!(app.settings_action(action, &body).await.is_err());
            assert!(app.secrets.borrow().is_empty());
            app.tabs.borrow_mut().get_mut(owner).unwrap().detached = false;
            // Saving from the Instance menu is storage-only, even on /login.
            let menu = json!({"id":instance,"username":"fixture","password":"first"});
            app.settings_action(action, &menu).await?;
            assert!(!app.tabs.borrow().get(owner).unwrap().loading);
            let meta = app.settings_action(action, &body).await?;
            assert!(meta["saved"] == true && !meta.to_string().contains("synthetic"));

            let mut socket = BufReader::new(server.accept().await?.0);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                ensure!(socket.read_line(&mut headers).await? > 0 && headers.len() < 8192);
            }
            assert!(headers.starts_with("POST /login HTTP/1.1\r\n"));
            let expected = b"username=fixture&password=synthetic&next=%2Fwork";
            let mut payload = vec![0; expected.len()];
            socket.read_exact(&mut payload).await?;
            assert!(payload == expected);
            socket.write_all(b"HTTP/1.1 302 Found\r\nLocation: /work\r\nSet-Cookie: session=fixture; Path=/; HttpOnly\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
            loop {
                if let Some(frame) = frames.try_iter().find(|m| {
                    m["action"] == "instance.command" && m["payload"]["action"] == "navigate"
                }) {
                    assert_eq!(frame["payload"]["id"], owner);
                    assert_eq!(frame["payload"]["url"], url);
                    assert!(frame["payload"]["cookies"][0] == "session=fixture; Path=/; HttpOnly");
                    assert!(!frame.to_string().contains("synthetic"));
                    app.fixture_reply(frame["id"].as_u64().unwrap(), true.into());
                    break;
                }
                tokio::task::yield_now().await;
            }
            Ok(())
        };
        timeout(Duration::from_secs(10), LocalSet::new().run_until(test)).await?
    }
}
