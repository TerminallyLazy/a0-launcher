//! Adding or reconfiguring a remote Instance is a series of authenticated
//! service operations. A password never comes back to the native form.

use super::*;
use crate::service::{normalize_host_access_instance, normalize_remote_instance_url};
use url::Url;

pub(super) fn credential_title(meta: &Value) -> &'static str {
    if meta["saved"] == true && meta["needsReentry"] == true {
        "Re-enter credentials"
    } else {
        "Save credentials"
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Mode {
    #[default]
    Keep,
    Change,
    Remove,
}

#[derive(Default)]
pub(super) struct Login {
    saved: bool,
    needs_reentry: bool,
    mode: Mode,
    username: String,
    password: String,
    attached: Option<(String, u64)>,
}

impl Login {
    fn from_public(meta: &Value) -> Self {
        let saved = meta["saved"] == true;
        let needs_reentry = saved && meta["needsReentry"] == true;
        Self {
            saved,
            needs_reentry,
            mode: if saved { Mode::Keep } else { Mode::Change },
            username: if needs_reentry {
                String::new()
            } else {
                txt(&meta["username"]).to_owned()
            },
            password: String::new(),
            attached: None,
        }
    }

    fn needed(&self, mandatory: bool) -> bool {
        self.mode == Mode::Change
            && (mandatory || self.saved || !self.username.is_empty() || !self.password.is_empty())
    }

    fn valid(&self, mandatory: bool) -> bool {
        !self.needed(mandatory)
            || ((1..=256).contains(&self.username.trim().encode_utf16().count())
                && (1..=4096).contains(&self.password.encode_utf16().count()))
    }

    fn write(&self, mut body: Value) -> Value {
        body["username"] = self.username.trim().into();
        body["password"] = self.password.clone().into();
        if let Some((id, navigation)) = &self.attached {
            body["loginTab"] = json!({"id":id,"navigation":navigation});
        }
        body
    }
}

fn reset_login(s: &mut State, login: Login) {
    s.ui.inventory.form.login = login;
    let edits = s.ui.edits.get_mut();
    edits.remove("inventory-password");
    edits.remove("inventory-username");
}

fn fields(s: &State, w: f32) -> El {
    let login = &s.ui.inventory.form.login;
    let side = if w < 380. { w } else { (w - 10.) / 2. };
    let fields = if w < 380. { col() } else { row() };
    fields
        .w(w)
        .gap(10.)
        .child(
            field(
                s,
                "inventory-username",
                &login.username,
                "Username",
                false,
                |s, value| s.ui.inventory.form.login.username = value,
            )
            .w(side),
        )
        .child(
            field(
                s,
                "inventory-password",
                &login.password,
                "Password",
                true,
                |s, value| s.ui.inventory.form.login.password = value,
            )
            .w(side),
        )
}

// The native tab strip can open the same password sheet as the Instance
// menu. A page never supplies a credential ID, username or password.
pub(in crate::native) fn login_shortcut(s: &State, tab: &Value) -> Option<&'static str> {
    if tab["id"] != active(s)
        || tab["detached"] == true
        || tab["canReload"] != true
        || tab["loading"] == true
    {
        return None;
    }
    let key = match txt(&tab["kind"]) {
        "remote" => "instanceId",
        "local" => "containerId",
        _ => return None,
    };
    let target = Target::from_body(tab)?;
    if target.id != txt(&tab[key]) || target.remote != (key == "instanceId") {
        return None;
    }
    let page = Url::parse(txt(&tab["url"])).ok()?;
    if page.path() != "/login" || !page.username().is_empty() || page.password().is_some() {
        return None;
    }
    let item = target.resolve(&s.ui.data)?;
    if item.deleting || !supports_login(item.url) || address(item.url)?.origin() != page.origin() {
        return None;
    }
    Some(credential_title(&item.row["launcherCredentials"]))
}

pub(super) fn attached_credentials(s: &mut State, target: Target, tab: &Value) {
    let Some(navigation) = tab["navigation"].as_u64() else {
        return;
    };
    if tab["id"] != tab["tabId"] || login_shortcut(s, tab).is_none() {
        return;
    }
    credentials(s, target);
    s.ui.inventory.form.login.attached = Some((txt(&tab["id"]).to_owned(), navigation));
}

pub(super) fn credentials(s: &mut State, target: Target) {
    let Some(item) = target.resolve(&s.ui.data) else {
        return unavailable(s);
    };
    let meta = &item.row["launcherCredentials"];
    let mut login = Login::from_public(meta);
    let source = target
        .remote
        .then(|| address(item.url))
        .flatten()
        .map(|u| u.origin());
    login.mode = Mode::Change;
    begin(
        s,
        "inventory.credentials",
        credential_title(meta),
        500.,
        target,
    );
    s.ui.inventory.form.connection.saved_origin = source;
    reset_login(s, login);
}

pub(super) fn credentials_dialog(s: &State, w: f32) -> El {
    let form = &s.ui.inventory.form;
    let Some(item) = form.target.resolve(&s.ui.data) else {
        return col()
            .gap(16.)
            .child(note("This Instance is no longer available."))
            .child(cancel(s));
    };
    if item.target.remote && form.connection.saved_origin != address(item.url).map(|u| u.origin()) {
        return col()
            .gap(16.)
            .child(note(
                "The Instance address changed. Reopen the login form before saving.",
            ))
            .child(cancel(s));
    }
    let login = &form.login;
    if let Some((id, generation)) = &login.attached
        && !list(&s.ui.tabs["tabs"]).iter().any(|tab| {
            tab["id"] == *id
                && tab["navigation"] == *generation
                && tab[if form.target.remote {
                    "instanceId"
                } else {
                    "containerId"
                }] == form.target.id
                && login_shortcut(s, tab).is_some()
        })
    {
        return col()
            .gap(16.)
            .child(note(
                "The login page changed. Close this form and open it again from the login page.",
            ))
            .child(cancel(s));
    }
    let hint = if login.needs_reentry {
        "Re-enter your username and password to restore automatic sign-in for this Instance."
    } else if login.saved {
        "Enter a password to replace the saved login. Leave the password blank and cancel to keep it."
    } else {
        "Launcher saves these credentials in your operating system’s secure storage for automatic sign-in."
    };
    let mut controls = row().w(w).gap(8.);
    if login.saved {
        controls = controls.child(button(
            "inventory-clear-credentials",
            "Clear saved",
            Style::Danger,
            !form.saving,
            |s| {
                ask(
                    s,
                    "Remove saved credentials?",
                    "Launcher will forget the saved login for this Instance.",
                    "Remove",
                    true,
                    |s| {
                        let target = &s.ui.inventory.form.target;
                        let action = if target.remote {
                            "clearRemoteInstanceCredentials"
                        } else {
                            "clearLocalInstanceCredentials"
                        };
                        save(s, action, target.body());
                    },
                );
            },
        ));
    }
    controls = controls.child(spacer()).child(cancel(s)).child(button(
        "inventory-save",
        if login.attached.is_some() {
            "Save and sign in"
        } else {
            "Save"
        },
        Style::Primary,
        login.valid(true) && !form.saving && !item.deleting,
        |s| {
            let form = &s.ui.inventory.form;
            let action = if form.target.remote {
                "setRemoteInstanceCredentials"
            } else {
                "setLocalInstanceCredentials"
            };
            let body = form.login.write(form.target.body());
            save(s, action, body)
        },
    ));
    let mut page = col().w(w).gap(14.).child(subheading(item.name).wrap());
    if let Some(url) = address(item.url) {
        page = page.child(note(url.origin().ascii_serialization()).wrap_anywhere());
    }
    page = page.child(note(hint)).child(fields(s, w));
    if item.target.remote && !supports_login(item.url) {
        page = page.child(note(
            "Automatic sign-in requires HTTPS or a local loopback address.",
        ));
    }
    page.child(controls)
}

fn address(raw: &str) -> Option<Url> {
    let url = normalize_remote_instance_url(raw).ok()?;
    Url::parse(&url).ok().filter(|v| v.port() != Some(0))
}

fn supports_login(raw: &str) -> bool {
    address(raw).is_some_and(|u| u.scheme() == "https" || data::loopback_port(u.as_str()).is_some())
}

#[derive(Default)]
struct Host {
    previous: Value,
    new: bool,
    connect: bool,
    folder: String,
    scopes: Value,
    browser: String,
}

impl Host {
    fn from_public(access: &Value, id: &str) -> Self {
        let defaults = &access["defaults"];
        let prior = &access["instances"][format!("remote:{id}")];
        let mut previous = normalize_host_access_instance(prior, "remote", defaults);
        let new = id.is_empty();
        // Prefilling a missing folder is a presentation default. Saving a
        // different name alone must not start an unrequested gateway lease.
        if txt(&previous["folder"]).is_empty() {
            previous["folder"] = txt(&defaults["folder"]).into();
        }
        let folder = txt(&previous["folder"]);
        let browser = if new {
            txt(&defaults["browserSelection"])
        } else {
            txt(&previous["browserSelection"])
        };
        let mut scopes = previous["scopes"].clone();
        // Never inherit a Computer Use grant from local defaults.
        if new || prior["scopes"]["computer_use"] != true {
            scopes["computer_use"] = false.into();
        }
        Self {
            connect: !new && previous["configured"] == true,
            folder: folder.to_owned(),
            browser: browser.to_owned(),
            previous,
            new,
            scopes,
        }
    }

    fn pause(&mut self) {
        self.previous["configured"] = false.into();
        self.previous["masterEnabled"] = false.into();
    }

    fn changes(&self) -> Option<Value> {
        let was = self.previous["configured"] == true;
        let enable = self.connect;
        // Writing an identical grant unnecessarily restarts the gateway.
        if !self.new
            && was == enable
            && (!enable
                || (self.previous["folder"] == self.folder
                    && self.previous["scopes"] == self.scopes))
        {
            return None;
        }
        Some(json!({
            "configured":enable,"masterEnabled":enable && (!was || self.previous["masterEnabled"]!=false),
            "folder":if enable{self.folder.as_str()}else{""},
            "scopes":self.scopes,"browserSelection":self.browser
        }))
    }
}

#[derive(Default)]
pub(super) struct Connection {
    url: String,
    saved_origin: Option<url::Origin>,
    consent_origin: Option<url::Origin>,
    name_edited: bool,
    trust: bool,
    host: Host,
    choosing: bool,
    pub(super) first_run: bool,
}

impl Connection {
    fn moved(&self) -> bool {
        self.saved_origin.is_some() && self.saved_origin != address(&self.url).map(|a| a.origin())
    }

    fn change_address(&mut self, value: String) -> bool {
        self.url = value;
        let origin = address(&self.url).map(|url| url.origin());
        if self.consent_origin != origin {
            self.consent_origin = origin;
            self.trust = false;
            self.host.connect = false;
            self.host.scopes["computer_use"] = false.into();
            return true;
        }
        false
    }
}

pub(super) fn open(s: &mut State, editing: Option<Target>, first_run: bool) {
    let editing = editing.unwrap_or_else(|| Target {
        remote: true,
        id: String::new(),
    });
    let new = editing.id.is_empty();
    let saved = editing.resolve(&s.ui.data);
    if !new && saved.is_none() {
        return unavailable(s);
    }
    let row = saved.as_ref().map_or(&Value::Null, |item| item.row);
    let login = Login::from_public(&row["launcherCredentials"]);
    let name = txt(&row["name"]).to_owned();
    let url = txt(&row["url"]);
    let connection = Connection {
        url: url.to_owned(),
        saved_origin: address(url).map(|u| u.origin()),
        consent_origin: address(url).map(|u| u.origin()),
        name_edited: !new,
        trust: row["allowUntrustedCertificate"] == true && url.starts_with("https:"),
        host: Host::from_public(&s.ui.data["hostAccess"], &editing.id),
        choosing: false,
        first_run,
    };
    let (route, title) = if new {
        ("inventory.remote", "Add remote Instance")
    } else {
        ("inventory.configure", "Configure Instance")
    };
    begin(s, route, title, 564., editing);
    let form = &mut s.ui.inventory.form;
    form.name = name;
    form.connection = connection;
    form.login = login;
}

fn edit_url(s: &mut State, value: String) {
    let form = &mut s.ui.inventory.form;
    let connection = &mut form.connection;
    let changed = connection.change_address(value);
    if !connection.name_edited {
        form.name = address(&connection.url)
            .and_then(|url| url.host_str().map(|h| h.chars().take(80).collect()))
            .unwrap_or_default();
    }
    if changed {
        // The login being typed, certificate exception and grants belonged to
        // the old origin. Path-only edits keep them.
        let saved = form.login.saved;
        let needs_reentry = saved && (form.login.needs_reentry || connection.moved());
        reset_login(
            s,
            Login {
                saved,
                needs_reentry,
                mode: if saved { Mode::Keep } else { Mode::Change },
                ..Login::default()
            },
        );
    }
}

fn switch_login(s: &mut State, mode: Mode) {
    let form = &mut s.ui.inventory.form;
    let item = form.target.resolve(&s.ui.data);
    let mut login = Login::from_public(
        item.as_ref()
            .map_or(&Value::Null, |item| &item.row["launcherCredentials"]),
    );
    login.mode = mode;
    login.saved = true;
    if form.connection.moved() || form.login.needs_reentry {
        login.needs_reentry = true;
        login.username.clear();
    }
    reset_login(s, login);
}

fn login_block(s: &State, w: f32) -> El {
    let login = &s.ui.inventory.form.login;
    let mut block = col().w(w).gap(8.);
    match login.mode {
        Mode::Keep => {
            let caption = if login.needs_reentry {
                "Sign-in paused".into()
            } else if login.username.is_empty() {
                "Saved login".into()
            } else {
                format!("Saved login for {}", login.username)
            };
            block = block
                .child(
                    row()
                        .w(w)
                        .center_y()
                        .gap(8.)
                        .child(
                            label(caption, 13., 550., WHITE)
                                .grow(1.)
                                .shrink()
                                .truncate(),
                        )
                        .child(button(
                            "inventory-change-login",
                            if login.needs_reentry {
                                "Re-enter"
                            } else {
                                "Change"
                            },
                            Style::Normal,
                            true,
                            |s| switch_login(s, Mode::Change),
                        ))
                        .child(button(
                            "inventory-remove-login",
                            "Remove",
                            Style::Danger,
                            true,
                            |s| switch_login(s, Mode::Remove),
                        )),
                )
                .child(note(if login.needs_reentry {
                    "Re-enter your username and password to restore automatic sign-in."
                } else {
                    "Changing the protocol, hostname or port pauses automatic sign-in."
                }));
        }
        Mode::Change => {
            let mut title = row().w(w).center_y().child(subheading(if login.saved {
                "Replace login"
            } else {
                "Instance login (optional)"
            }));
            if login.saved {
                title = title.child(spacer()).child(button(
                    "inventory-keep-login",
                    "Keep saved",
                    Style::Quiet,
                    true,
                    |s| switch_login(s, Mode::Keep),
                ));
            }
            block = block.child(title).child(fields(s, w));
            block=block.child(note(if !login.valid(false) {
                "Enter both username and password to save credentials. The limits are 256 and 4,096 characters."
            } else if login.saved {
                "Launcher will replace the saved login when you save this Instance."
            } else {
                "Launcher stores the login on this computer for automatic sign-in. Leave both fields blank to sign in later."
            }));
        }
        Mode::Remove => {
            block = block.child(
                row()
                    .w(w)
                    .gap(8.)
                    .center_y()
                    .child(
                        note("Saving this Instance will remove its saved login.")
                            .grow(1.)
                            .shrink(),
                    )
                    .child(button(
                        "inventory-undo-remove",
                        "Undo",
                        Style::Normal,
                        true,
                        |s| switch_login(s, Mode::Keep),
                    )),
            );
        }
    }
    block
}

fn choose_folder(s: &mut State) {
    let model = &mut s.ui.inventory;
    let connection = &mut model.form.connection;
    if connection.choosing || model.form.saving {
        return;
    }
    connection.choosing = true;
    let epoch = model.epoch;
    let body = json!({"defaultPath":connection.host.folder});
    call(s, "chooseHostAccessFolder", body, move |s, result| {
        if epoch != s.ui.inventory.epoch {
            return;
        }
        let connection = &mut s.ui.inventory.form.connection;
        connection.choosing = false;
        match result {
            Ok(reply) if reply["canceled"] != true && !txt(&reply["path"]).is_empty() => {
                connection.host.folder = txt(&reply["path"]).to_owned();
            }
            Ok(_) => {}
            Err(error) => problem(s, error),
        }
    })
}

fn host_controls(s: &State, w: f32) -> El {
    let connection = &s.ui.inventory.form.connection;
    let host = &connection.host;
    let mut block = col()
        .w(w)
        .gap(7.)
        .child(toggle(
            "inventory-host-access",
            "Allow this remote Instance to use this computer",
            host.connect,
            true,
            |s, v| {
                s.ui.inventory.form.connection.host.connect = v;
            },
        ))
        .child(note(
            "Connects the remote agent to this computer while the Instance is open in Launcher.",
        ));
    if host.connect {
        block=block.child(label("Local folder for files and commands",13.,580.,WHITE))
            .child(row().w(w).gap(8.).center_y()
            .child(label(if host.folder.is_empty(){"Choose a local folder"}else{&host.folder},13.,490.,WHITE).grow(1.).shrink().wrap_anywhere().selectable(true))
            .child(button("inventory-host-folder","Choose folder…",Style::Normal,!connection.choosing,choose_folder)))
            .child(note("Files and commands use this local folder. Commands can also reach other locations available to you."))
            .child(access::scopes(s,"inventory-host",&host.scopes,|s,v|s.ui.inventory.form.connection.host.scopes=v));
        if host.previous["configured"] == true
            && host.previous["masterEnabled"] == false
            && !connection.moved()
        {
            block = block.child(note(
                "Host access remains paused. Resume it in the Instance’s Host access settings.",
            ));
        }
    }
    block
}

pub(super) fn dialog(s: &State, w: f32) -> El {
    let form = &s.ui.inventory.form;
    let connection = &form.connection;
    let new = form.target.id.is_empty();
    let url = address(&connection.url);
    let https = url.as_ref().is_some_and(|u| u.scheme() == "https");
    let valid = url.is_some()
        && form.name.encode_utf16().count() <= 80
        && form.login.valid(false)
        && (!connection.host.connect || !connection.host.folder.trim().is_empty());
    let mut page = col().w(w).gap(12.);
    if connection.first_run {
        page=page.child(note("Connect to Agent Zero running on a server or another computer. You can set up a local Instance later."));
    }
    page = page.child(
        col()
            .w(w)
            .gap(6.)
            .child(subheading("Instance URL"))
            .child(field(
                s,
                "inventory-url",
                &connection.url,
                "https://agent-zero.example.com",
                false,
                edit_url,
            ))
            .child(note(if url.is_none() && !connection.url.is_empty() {
                "Enter a valid HTTP or HTTPS address without login details."
            } else {
                "Addresses without a protocol use HTTP."
            })),
    );
    if https {
        page = page.child(toggle(
            "inventory-allow-certificate",
            "Allow a private or self-signed certificate for health checks",
            connection.trust,
            true,
            |s, value| s.ui.inventory.form.connection.trust = value,
        ));
        page=page.child(note("The certificate must match this address and be within its validity dates. Your operating system must trust it to open this Instance or sign in."));
    } else if url.is_some() && !supports_login(&connection.url) {
        page = page.child(
            label(
                "Automatic sign-in requires HTTPS or a local loopback address.",
                13.,
                470.,
                AMBER,
            )
            .w(w)
            .wrap(),
        );
    }
    if connection.moved() {
        page=page.child(label("This address has a different origin. Review automatic sign-in, certificate trust and Host access before saving.",13.,480.,AMBER).w(w).wrap());
    }
    page = page.child(
        col()
            .w(w)
            .gap(6.)
            .child(subheading("Instance name"))
            .child(field(
                s,
                "inventory-name",
                &form.name,
                "Remote Instance",
                false,
                |s, value| {
                    s.ui.inventory.form.name = value;
                    s.ui.inventory.form.connection.name_edited = true;
                },
            )),
    );
    if form.name.encode_utf16().count() > 80 {
        page = page.child(note("Use a name of 80 characters or fewer."));
    }
    page.child(login_block(s, w))
        .child(el().w(w).h(1.).fill(Color::srgb(LINE)))
        .child(host_controls(s, w))
        .child(
            row()
                .w(w)
                .gap(8.)
                .child(spacer())
                .child(cancel(s))
                .child(button(
                    "inventory-save",
                    if new { "Add Instance" } else { "Save" },
                    Style::Primary,
                    valid && !connection.choosing,
                    submit,
                )),
        )
}

fn submit(s: &mut State) {
    let form = &mut s.ui.inventory.form;
    let connection = &form.connection;
    if form.saving || connection.choosing {
        return;
    }
    let Some(url) = address(&connection.url) else {
        return problem(s, "Enter a valid Instance URL.");
    };
    // Recheck the normalized destination at submission, including when
    // pasting, autofill or a stale focus callback changed the address.
    if connection.consent_origin != Some(url.origin()) {
        let current = connection.url.clone();
        edit_url(s, current);
        return problem(
            s,
            "The address changed. Check your login, certificate and Host access choices again.",
        );
    }
    if !form.target.id.is_empty()
        && form
            .target
            .resolve(&s.ui.data)
            .is_none_or(|item| connection.saved_origin != address(item.url).map(|u| u.origin()))
    {
        return problem(
            s,
            "The saved Instance address changed. Reopen Configure before saving.",
        );
    }
    if !form.login.valid(false) {
        return problem(s, "Enter both a username and a password.");
    }
    if connection.host.connect && connection.host.folder.trim().is_empty() {
        return problem(s, "Choose a local folder for files and commands.");
    }
    let adding = form.target.id.is_empty();
    let mut body = json!({"url":url.as_str(),"name":form.name.trim(),
        "allowUntrustedCertificate":url.scheme()=="https" && connection.trust});
    if !adding {
        body["id"] = form.target.id.clone().into();
    }
    let method = if adding {
        "addRemoteInstance"
    } else {
        "updateRemoteInstance"
    };
    form.saving = true;
    let epoch = s.ui.inventory.epoch;
    call(s, method, body, move |s, result| {
        if s.ui.inventory.epoch != epoch {
            return;
        }
        match result {
            Ok(saved) if !txt(&saved["id"]).is_empty() &&
                (s.ui.inventory.form.target.id.is_empty() || saved["id"]==s.ui.inventory.form.target.id) &&
                address(txt(&saved["url"])).is_some_and(|v|v.origin()==url.origin()) => {
                let form = &mut s.ui.inventory.form;
                // Record the new persistent id before subsequent writes. A
                // retry after a credential-store error must update this record.
                form.target.id = txt(&saved["id"]).into();
                if form.connection.moved() {
                    form.connection.host.pause();
                }
                form.connection.saved_origin = Some(url.origin());
                s.ui.modal = "inventory.configure".into();
                s.ui.modal_title = "Configure Instance".into();
                save_login(s);
            }
            Ok(_) => failed(s, "Launcher did not confirm this Instance and address. Review Configure before saving.".into()),
            Err(error) => failed(s, error),
        }
    });
}

fn failed(s: &mut State, error: String) {
    s.ui.inventory.form.saving = false;
    problem(s, error);
}

fn save_login(s: &mut State) {
    let form = &s.ui.inventory.form;
    let login = &form.login;
    let (action, body) = if login.mode == Mode::Remove {
        ("clearRemoteInstanceCredentials", form.target.body())
    } else if login.needed(false) {
        (
            "setRemoteInstanceCredentials",
            login.write(form.target.body()),
        )
    } else {
        return save_host(s);
    };
    let epoch = s.ui.inventory.epoch;
    call(s, action, body, move |s, result| {
        if s.ui.inventory.epoch != epoch {
            return;
        }
        match result {
            Ok(meta) => {
                reset_login(s, Login::from_public(&meta));
                save_host(s);
            }
            Err(error) => failed(
                s,
                format!("The Instance was saved. Could not update its login. {error}"),
            ),
        }
    });
}

fn save_host(s: &mut State) {
    let form = &s.ui.inventory.form;
    let Some(changes) = form.connection.host.changes() else {
        return complete(s);
    };
    let body = json!({"kind":"remote","id":form.target.id,"config":changes});
    let epoch = s.ui.inventory.epoch;
    call(s, "setInstanceHostAccess", body, move |s, result| {
        if s.ui.inventory.epoch != epoch {
            return;
        }
        match result {
            Ok(_) => complete(s),
            Err(error) => failed(
                s,
                format!("The Instance was saved. Could not update Host access. {error}"),
            ),
        }
    });
}

fn complete(s: &mut State) {
    let form = &s.ui.inventory.form;
    let open = form
        .connection
        .first_run
        .then(|| json!({"kind":"remote","instanceId":form.target.id,"title":form.name}));
    dismiss(s);
    if let Some(body) = open {
        fire(s, "openInstanceUi", body);
    }
}

pub(super) fn paused_login(s: &State) -> bool {
    let login = &s.ui.inventory.form.login;
    login.saved && login.needs_reentry && login.username.is_empty() && login.password.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sensitive_credentials_are_never_prefilled_and_keep_does_not_write() {
        let login = Login::from_public(
            &json!({"saved":true,"needsReentry":true,"username":"hidden","password":"hidden"}),
        );
        assert!(login.username.is_empty() && login.password.is_empty());
        assert!(!login.needed(false));
        let mut replacement = Login::from_public(&Value::Null);
        replacement.username = " user ".into();
        assert!(!replacement.valid(false));
        replacement.password = " two spaces ".into();
        assert!(replacement.valid(false));
        assert_eq!(
            replacement.write(json!({})),
            json!({"username":"user","password":" two spaces "})
        );
    }

    #[test]
    fn saving_keeps_the_remote_draft_through_escape_and_releases_it_on_error_or_success() {
        let mut state = State {
            root: Some(Default::default()),
            ..State::default()
        };
        state.ui.data = json!({"onboarding":"new"});
        open(&mut state, None, true);
        state.ui.inventory.form.login.password = "synthetic".into();
        state.ui.inventory.form.saving = true;
        let epoch = state.ui.inventory.epoch;
        let mut ui = rune::Runtime::new(
            state,
            |s, _| layers::overlay(s, MAIN, 800., 600.),
            (800., 600.),
            rune::Env::new(true, 1.),
        );
        ui.set_window_key(Some(MAIN));
        ui.frame(0.);
        assert!(ui.find("close-sheet").is_none());
        assert!(ui.find("inventory-password").is_none());
        ui.update(|s, tx| {
            assert!(on_key(s, &KeyEvent::from(Key::Escape), tx));
            layers::back(s);
            assert_eq!(s.ui.modal, "inventory.remote");
            assert_eq!(s.ui.inventory.epoch, epoch);
            assert_eq!(s.ui.inventory.form.login.password, "synthetic");
            failed(s, "Retry saving".into());
        });
        ui.frame(0.1);
        assert!(ui.find("close-sheet").is_some());
        assert!(ui.find("inventory-password").is_some());
        ui.update(|s, _| {
            s.ui.inventory.form.saving = true;
            s.ui.inventory.form.connection.first_run = false;
            complete(s);
            assert!(s.ui.modal.is_empty() && !saving(s));
            assert!(s.ui.inventory.form.login.password.is_empty());
            assert!(!s.ui.edits.get_mut().contains_key("inventory-password"));
        });
    }

    #[test]
    fn new_remote_access_is_opt_in_and_keeps_local_defaults_private() {
        let host = Host::from_public(
            &json!({"defaults":{"configured":true,"masterEnabled":true,"folder":"/work",
            "scopes":{"files":true,"computer_use":true}}}),
            "",
        );
        let changes = host.changes().unwrap();
        assert!(changes["configured"] == false && changes["masterEnabled"] == false);
        assert!(changes["folder"] == "" && changes["scopes"]["computer_use"] == false);
    }

    #[test]
    fn a_prefilled_folder_does_not_turn_an_unrelated_edit_into_a_host_grant() {
        let access = json!({"defaults":{"folder":"/workspace"},"instances":{"remote:x":{
            "folder":"","configured":true,"masterEnabled":true,"browserSelection":"safari"}}});
        let mut host = Host::from_public(&access, "x");
        assert_eq!(host.folder, "/workspace");
        assert!(host.changes().is_none());
        host.folder = "/other".into();
        let grant = host.changes().unwrap();
        assert_eq!(grant["folder"], "/other");
        assert_eq!(grant["browserSelection"], "safari");
    }

    #[test]
    fn submit_rechecks_the_origin_even_when_an_edit_callback_was_skipped() {
        let mut s = State::default();
        s.ui.data = json!({"remoteInstances":[{"id":"x","name":"Existing","url":"https://old.test/","allowUntrustedCertificate":true}],
            "hostAccess":{"instances":{"remote:x":{"configured":true,"masterEnabled":true,"folder":"/team"}}}});
        open(
            &mut s,
            Some(Target {
                remote: true,
                id: "x".into(),
            }),
            false,
        );
        let form = &mut s.ui.inventory.form;
        assert!(form.connection.trust && form.connection.host.connect);
        form.login.password = "fixture".into();
        form.connection.url = "https://other.test/path".into();
        submit(&mut s);
        let form = &s.ui.inventory.form;
        assert!(
            !form.connection.trust
                && !form.connection.host.connect
                && form.login.password.is_empty()
        );
        assert!(!form.saving && s.ui.notice.is_some());
    }

    #[test]
    fn new_origin_requires_fresh_grants_but_an_unchanged_config_does_not_restart_the_gateway() {
        let access = json!({"instances":{"remote:x":{"folder":"/work","configured":true,"masterEnabled":false,
            "browserSelection":"system","scopes":{"files":true,"computer_use":true}}}});
        let mut c = Connection {
            url: "https://example.com".into(),
            saved_origin: Some(address("https://example.com").unwrap().origin()),
            consent_origin: Some(address("https://example.com").unwrap().origin()),
            trust: true,
            host: Host::from_public(&access, "x"),
            ..Connection::default()
        };
        assert!(!c.change_address("https://example.com:443/path".into()));
        assert!(c.trust && c.host.connect && c.host.changes().is_none());
        c.host.folder = "/other".into();
        assert!(c.host.changes().unwrap()["masterEnabled"] == false);
        assert!(c.change_address("https://example.com:9443/path".into()));
        assert!(!c.trust && !c.host.connect && c.host.scopes["computer_use"] == false);
        c.host.pause();
        assert!(c.host.changes().is_none());
        c.host.connect = true;
        assert!(c.host.changes().unwrap()["masterEnabled"] == true);
    }
}
