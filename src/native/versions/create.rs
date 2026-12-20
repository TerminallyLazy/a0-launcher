//! The first local Instance and subsequent Instances use the same form.
//! A download started by this form carries one activation, consumed once.
use super::*;
use crate::service::{default_name, sanitize_name, validate_activation};
use std::collections::HashSet;

mod form;
pub(super) use form::dialog;

#[derive(Default, PartialEq, Eq)]
enum Storage {
    #[default]
    PerInstance,
    Folder,
    Volume,
}

#[derive(Default)]
pub(super) struct Form {
    tag: String,
    mode: Mode,
    update: bool,
    name: String,
    named: bool,
    username: String,
    password: String,
    remember: bool,
    host: bool,
    scopes: Value,
    browser: String,
    fallback: String,
    storage: Storage,
    root: String,
    folder: Option<String>,
    use_saved_folder: bool,
    volume: String,
    advanced: bool,
    models: Value,
    initial_models: Value,
    ports: String,
    environment: String,
    pub(super) saving: bool,
}

fn unused_name(data: &Value) -> String {
    let used: HashSet<_> = list(&data["containers"])
        .iter()
        .flat_map(|v| [&v["instanceName"], &v["containerName"]])
        .filter_map(Value::as_str)
        .map(str::to_ascii_lowercase)
        .collect();
    let mut name = default_name();
    for _ in 0..24 {
        if !used.contains(&name) {
            return name;
        }
        name = default_name();
    }
    let mut index = 2;
    loop {
        let candidate = format!("{name}-{index}");
        if !used.contains(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

impl Form {
    fn new(data: &Value, tag: &str, mode: Mode) -> Self {
        let prefs = &data["hostAccess"]["defaults"];
        let host = prefs["configured"] != false && prefs["masterEnabled"] != false;
        let scopes = if prefs["scopes"].is_object() {
            prefs["scopes"].clone()
        } else {
            json!({"files":true,"file_write":true,"code_execution":true,"browser":false,
                "computer_use":!prefs.is_object()})
        };
        let location = &data["storagePreferences"];
        let storage = if location["mode"] == "named_volume" {
            Storage::Volume
        } else if location["hostPathMode"] == "exact" {
            Storage::Folder
        } else {
            Storage::PerInstance
        };
        let root = match txt(&location["hostRoot"]).trim() {
            "" => "~/agent-zero",
            value => value,
        };
        let models = models::normalized(&data["instanceDefaults"]);
        Self {
            tag: tag.to_owned(),
            mode,
            update: mode != Mode::Run && catalog::channel(tag),
            name: unused_name(data),
            host,
            scopes,
            browser: txt(&prefs["browserSelection"]).to_owned(),
            fallback: txt(&prefs["folder"]).to_owned(),
            folder: (storage == Storage::Folder).then(|| root.to_owned()),
            storage,
            root: root.to_owned(),
            initial_models: models.clone(),
            models,
            ports: "0:80".into(),
            ..Self::default()
        }
    }

    fn saved_workspace(&self) -> bool {
        self.storage == Storage::Folder && self.folder.as_ref() == Some(&self.root)
    }

    fn folder(&self) -> String {
        match self.storage {
            Storage::Volume => return self.fallback.clone(),
            Storage::Folder if self.folder.is_some() => {
                return self.folder.clone().unwrap_or_default();
            }
            _ => {}
        }
        let name = sanitize_name(&self.name, "agent-zero");
        let name = if matches!(name.as_str(), "." | "..") {
            "agent-zero"
        } else {
            &name
        };
        let base = self.root.trim_end_matches(['/', '\\']);
        let separator = if self.root.contains('\\') { "\\" } else { "/" };
        format!("{base}{separator}{name}")
    }

    fn pull(&self, entry: &Value) -> Option<&'static str> {
        if self.mode != Mode::Run {
            if !catalog::installed(entry) {
                return Some("install");
            }
            if self.update
                && catalog::channel(&self.tag)
                && entry["installability"] != "not_yet_available"
            {
                return Some("update");
            }
        }
        None
    }

    fn login(&self) -> Result<Option<(String, &str)>, String> {
        let username = self.username.trim();
        let password = self.password.as_str();
        if username.is_empty() && password.is_empty() && !self.remember {
            return Ok(None);
        }
        if username.is_empty() || password.is_empty() {
            return Err(
                "Enter both username and password, or leave both blank to set up login later."
                    .into(),
            );
        }
        if username.encode_utf16().count() > 256
            || username.split_whitespace().collect::<Vec<_>>().join(" ") != username
            || username.chars().any(|c| c.is_ascii_control())
        {
            return Err(
                "Use a username of up to 256 characters with single spaces between words.".into(),
            );
        }
        // Environment lines are trimmed by the worker. Never save a different
        // password for automatic sign-in than the one passed to Agent Zero.
        if password.trim_end() != password || password.chars().any(|c| c.is_ascii_control()) {
            return Err(
                "Remove trailing spaces and control characters from the Instance password.".into(),
            );
        }
        Ok(Some((username.to_owned(), password)))
    }

    fn body(&self) -> Result<Value, String> {
        let name = sanitize_name(&self.name, "");
        if matches!(name.as_str(), "" | "." | "..") || self.name.encode_utf16().count() > 64 {
            return Err("Enter an Instance name of up to 64 characters using letters, numbers, dots, dashes or underscores.".into());
        }
        let folder = self.folder();
        let mut body = json!({
            "tag":self.tag,"instanceName":name,
            "portMappings":if self.ports.trim().is_empty() {"0:80"} else {&self.ports},
            "storageMode":"host_directory","hostPathMode":"per_instance",
            "hostRoot":"","volumeName":"",
            "hostAccess":{"configured":self.host,"masterEnabled":self.host,"folder":folder,
                "scopes":self.scopes,"browserSelection":self.browser}
        });
        match self.storage {
            Storage::PerInstance => {}
            Storage::Folder => {
                if folder.trim().is_empty()
                    || folder.trim() != folder
                    || folder.chars().count() > 512
                    || folder.chars().any(char::is_control)
                {
                    return Err("Choose a valid custom workspace folder.".into());
                }
                if self.saved_workspace() && !self.use_saved_folder {
                    return Err(
                        "Confirm the saved workspace folder or choose another location.".into(),
                    );
                }
                body["hostPathMode"] = "exact".into();
                body["hostRoot"] = folder.into();
            }
            Storage::Volume => {
                if self.host && folder.trim().is_empty() {
                    return Err("Choose a local folder for files and commands.".into());
                }
                let volume = self.volume.trim();
                if !volume.is_empty()
                    && (volume.len() > 128
                        || !volume.as_bytes()[0].is_ascii_alphanumeric()
                        || !volume
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)))
                {
                    return Err("Use a Docker volume name of up to 128 characters, starting with a letter or number.".into());
                }
                body["storageMode"] = "named_volume".into();
                body["volumeName"] = volume.into();
            }
        }
        let mut generated = models::environment(&self.models)?;
        let overrides: HashSet<_> = self
            .environment
            .lines()
            .map(str::trim)
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.split_once('='))
            .map(|(key, _)| key.trim())
            .collect();
        if let Some((username, password)) = self.login()? {
            if self.remember {
                if overrides.contains("AUTH_LOGIN") || overrides.contains("AUTH_PASSWORD") {
                    return Err("Remove the login overrides in Environment variables before remembering a login.".into());
                }
                body["credentials"] =
                    json!({"username":username,"password":password,"remember":true});
            }
            generated.push(("AUTH_LOGIN".into(), username));
            generated.push(("AUTH_PASSWORD".into(), password.to_owned()));
        }
        let mut lines: Vec<_> = generated
            .into_iter()
            .filter(|(key, _)| !overrides.contains(key.as_str()))
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        lines.push(self.environment.trim().to_owned());
        body["envText"] = lines.join("\n").trim_end().into();
        validate_activation(&body).map_err(|e| e.to_string())?;
        Ok(body)
    }
}

pub(super) fn show_form(s: &mut State, requested: &str, mode: Mode) {
    if s.ui.busy || s.ui.versions.pending.is_some() {
        return;
    }
    if !runtime_ready(&s.ui.data) {
        return open_setup(s);
    }
    let tag = if requested.is_empty() && mode != Mode::Run {
        catalog::choices(&s.ui.data, mode)
            .into_iter()
            .next()
            .map(|v| v.0)
            .unwrap_or_default()
    } else {
        requested.to_owned()
    };
    if !catalog::find(&s.ui.data, &tag).is_some_and(|v| catalog::usable(v, mode)) {
        return problem(
            s,
            "Choose an available Version before creating an Instance.",
        );
    }
    let (route, title) = if mode != Mode::Run {
        ("versions.create", "Create local Instance".to_owned())
    } else {
        ("versions.run", format!("Run {tag}"))
    };
    show(s, route, &title, 640.);
    close(s);
    s.ui.versions.form = Form::new(&s.ui.data, &tag, mode);
}

fn pick_folder(s: &mut State) {
    let form = &s.ui.versions.form;
    let volume = form.storage == Storage::Volume;
    let epoch = s.ui.versions.epoch;
    call(
        s,
        "chooseHostAccessFolder",
        json!({"defaultPath":form.folder()}),
        move |s, result| {
            if s.ui.versions.epoch != epoch || saving(s) {
                return;
            }
            let path = match result {
                Err(e) => return problem(s, e),
                Ok(value) if value["canceled"] != true && !txt(&value["path"]).is_empty() => {
                    txt(&value["path"]).to_owned()
                }
                _ => return,
            };
            let form = &mut s.ui.versions.form;
            if volume {
                form.fallback = path;
            } else {
                form.use_saved_folder = false;
                form.folder = Some(path);
                form.storage = Storage::Folder;
            }
        },
    );
}

fn submit(s: &mut State) {
    let form = &s.ui.versions.form;
    if form.saving || s.ui.busy || s.ui.versions.pending.is_some() {
        return;
    }
    if !runtime_ready(&s.ui.data) {
        return problem(s, "The local runtime disconnected. Start it and try again.");
    }
    let Some(entry) =
        catalog::find(&s.ui.data, &form.tag).filter(|v| catalog::usable(v, form.mode))
    else {
        return problem(
            s,
            "The selected Version changed. Choose another or refresh Versions.",
        );
    };
    let body = match form.body() {
        Ok(body) => body,
        Err(e) => return problem(s, e),
    };
    let pull = form.pull(entry);
    let models = models::normalized(&form.models);
    if form.initial_models == models {
        dismiss(s);
        return begin(s, body, pull);
    }
    let epoch = s.ui.versions.epoch;
    s.ui.versions.form.saving = true;
    call(s, "setInstanceDefaults", models, move |s, result| {
        if epoch != s.ui.versions.epoch {
            return;
        }
        s.ui.versions.form.saving = false;
        match result {
            Err(e) => problem(s, e),
            Ok(saved) => {
                s.ui.data["instanceDefaults"] = saved;
                dismiss(s);
                begin(s, body, pull);
            }
        }
    });
}

pub(super) struct Pending {
    body: Value,
    kind: &'static str,
    id: String,
    early: Option<(String, bool)>,
    started: Instant,
}

impl Pending {
    fn new(body: Value, kind: &'static str) -> Self {
        Self {
            body,
            kind,
            id: String::new(),
            early: None,
            started: Instant::now(),
        }
    }

    fn reply(&mut self, id: &str) -> Option<bool> {
        if id.is_empty() {
            return Some(false);
        }
        self.id = id.to_owned();
        self.early
            .take()
            .filter(|(key, _)| key == id)
            .map(|(_, success)| success)
    }

    fn event(&mut self, event: &Value) -> Option<bool> {
        if self.started.elapsed() > Duration::from_secs(86400) {
            return Some(false);
        }
        let id = txt(&event["opId"]);
        if id.is_empty() || event["type"] != self.kind || event["targetTag"] != self.body["tag"] {
            return None;
        }
        let success = match txt(&event["status"]) {
            "completed" => true,
            "failed" | "canceled" => false,
            _ => return None,
        };
        // The worker can finish a cached image pull before the invoke reply.
        // Correlate even that case by operation ID before sending credentials.
        if self.id.is_empty() {
            self.early = Some((id.to_owned(), success));
            return None;
        }
        (self.id == id).then_some(success)
    }
}

fn finish_pull(s: &mut State, result: Option<bool>) {
    if let Some(complete) = result
        && let Some(pending) = s.ui.versions.pending.take()
        && complete
    {
        fire(s, "activate", pending.body);
    }
}

fn begin(s: &mut State, body: Value, pull: Option<&'static str>) {
    let Some(kind) = pull else {
        return fire(s, "activate", body);
    };
    let request = json!({"tag":body["tag"],"operationType":kind});
    s.ui.versions.pending = Some(Pending::new(body, kind));
    call(s, "install", request, |s, result| {
        let status = match result {
            Err(e) => {
                problem(s, e);
                Some(false)
            }
            Ok(data) => {
                let id = txt(&data["opId"]);
                if id.is_empty() {
                    problem(s, "The download did not return an operation ID.");
                }
                s.ui.versions
                    .pending
                    .as_mut()
                    .and_then(|pending| pending.reply(id))
            }
        };
        finish_pull(s, status);
    });
}

pub(super) fn progress(s: &mut State, event: &Value) {
    let result =
        s.ui.versions
            .pending
            .as_mut()
            .and_then(|pending| pending.event(event));
    finish_pull(s, result);
}

pub(super) fn smoke_check(s: &State) -> bool {
    let f = &s.ui.versions.form;
    let Some(entry) = catalog::find(&s.ui.data, &f.tag) else {
        return false;
    };
    let Ok(body) = f.body() else { return false };
    let expected = if catalog::installed(entry) {
        "update"
    } else {
        "install"
    };
    s.ui.modal == "versions.create"
        && f.tag == "latest"
        && f.mode == Mode::Create
        && f.pull(entry) == Some(expected)
        && !txt(&body["instanceName"]).is_empty()
        && body["storageMode"] == "host_directory"
        && body["hostPathMode"] == "per_instance"
        && body["credentials"].is_null()
        && body["dataLossAck"].is_null()
        && body["portMappings"] == "0:80"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_write_protects_the_submitted_draft_and_unlocks_on_failure() {
        let mut s = State::default();
        s.ui.data = json!({"dockerAvailable":true,
            "versions":[{"id":"latest","availability":"installed"}]});
        for mode in [Mode::First, Mode::Create, Mode::Run] {
            show_form(&mut s, "latest", mode);
            assert!(!s.ui.modal.is_empty());
            let epoch = s.ui.versions.epoch;
            let form = &mut s.ui.versions.form;
            form.models["models"]["Main"]["model"] = "fixture-model".into();
            form.saving = true;
            layers::back(&mut s);
            assert_eq!(s.ui.versions.epoch, epoch);
            assert!(saving(&s));
            // A missing worker fails the actual defaults request synchronously.
            s.ui.versions.form.saving = false;
            submit(&mut s);
            assert!(!saving(&s) && !s.ui.modal.is_empty());
            assert!(
                s.ui.notice
                    .as_ref()
                    .is_some_and(|n| n.text.contains("service"))
            );
            layers::back(&mut s);
            assert!(s.ui.modal.is_empty());
        }
    }

    #[test]
    fn ordinary_run_does_not_switch_or_pull_but_create_pulls_channels() {
        let entry = json!({"id":"latest","availability":"installed","isActive":true});
        let run = Form::new(&Value::Null, "latest", Mode::Run);
        let body = run.body().unwrap();
        assert_eq!(run.pull(&entry), None);
        assert!(body.get("dataLossAck").is_none() && body.get("credentials").is_none());
        assert_eq!(body["envText"], "");
        assert_eq!(body["portMappings"], "0:80");
        let mut create = Form::new(&Value::Null, "latest", Mode::Create);
        assert_eq!(create.pull(&entry), Some("update"));
        create.update = false;
        assert_eq!(create.pull(&entry), None);
        assert_eq!(
            create.pull(&json!({"id":"latest","availability":"available"})),
            Some("install")
        );
    }

    #[test]
    fn explicit_overrides_win_without_remembering_a_different_login() {
        let mut form = Form::new(&Value::Null, "ready", Mode::Create);
        form.username = "user".into();
        assert!(form.body().is_err());
        form.password = " fixture".into();
        form.models["models"]["Main"]["apiKey"] = "helper".into();
        form.environment = "AUTH_LOGIN=manual\nAPI_KEY_OPENROUTER=override".into();
        let body = form.body().unwrap();
        let env = txt(&body["envText"]);
        assert!(env.contains("AUTH_LOGIN=manual") && env.contains("API_KEY_OPENROUTER=override"));
        assert!(!env.contains("helper") && !env.contains("AUTH_LOGIN=user"));
        assert!(body.get("credentials").is_none());
        form.remember = true;
        assert!(form.body().is_err());
        form.environment.clear();
        let body = form.body().unwrap();
        assert_eq!(body["credentials"]["password"], " fixture");
        assert!(txt(&body["envText"]).contains("AUTH_PASSWORD= fixture"));
        form.ports = "bad mapping".into();
        assert!(form.body().is_err());
    }

    #[test]
    fn using_a_saved_exact_workspace_requires_a_visible_choice() {
        let mut state = State::default();
        state.ui.data = json!({
            "storagePreferences":{"hostRoot":"/project/Work","mode":"host_directory","hostPathMode":"exact"},
            "versions":[{"id":"latest","availability":"installed","category":"official_release"}]
        });
        state.ui.versions.form = Form::new(&state.ui.data, "latest", Mode::Create);
        let mut ui = rune::Runtime::new(
            state,
            |s, _| dialog(s, 570.),
            (570., 800.),
            rune::Env::new(true, 1.),
        );
        ui.frame(0.);
        let f = &ui.state.ui.versions.form;
        assert!(!f.advanced);
        assert_eq!(f.folder(), "/project/Work");
        assert!(f.body().unwrap_err().contains("Confirm"));
        assert!(ui.find("create-use-saved-folder").is_some());
        ui.click("create-use-saved-folder");
        ui.frame(0.1);
        let body = ui.state.ui.versions.form.body().unwrap();
        assert_eq!(body["hostPathMode"], "exact");
        assert_eq!(body["hostRoot"], "/project/Work");
        assert_eq!(body["hostAccess"]["folder"], body["hostRoot"]);
        assert!(!Form::new(&ui.state.ui.data, "latest", Mode::Run).use_saved_folder);
    }

    #[test]
    fn storage_and_permissions_follow_the_selected_workspace() {
        let data = json!({
            "storagePreferences":{"hostRoot":"/project/","mode":"named_volume"},
            "hostAccess":{"defaults":{"configured":true,"masterEnabled":false,
                "scopes":{"files":false,"computer_use":false},"browserSelection":"safari:default"}}
        });
        let mut f = Form::new(&data, "latest", Mode::Create);
        f.name = "Test folder".into();
        let saved = f.body().unwrap();
        assert_eq!(saved["storageMode"], "named_volume");
        assert_eq!(saved["volumeName"], "");
        assert_eq!(saved["hostAccess"]["folder"], "");
        f.storage = Storage::PerInstance;
        let body = f.body().unwrap();
        assert_eq!(body["hostAccess"]["folder"], "/project/Test-folder");
        assert_eq!(body["hostAccess"]["masterEnabled"], false);
        assert_eq!(body["hostAccess"]["browserSelection"], "safari:default");
        assert_eq!(body["hostAccess"]["scopes"]["computer_use"], false);
        f.storage = Storage::Folder;
        f.folder = Some("/custom".into());
        assert_eq!(f.body().unwrap()["hostRoot"], "/custom");
        f.storage = Storage::Volume;
        f.host = true;
        assert!(f.body().is_err());
        f.fallback = "/chosen".into();
        let body = f.body().unwrap();
        assert_eq!(body["hostRoot"], "");
        assert_eq!(body["hostAccess"]["folder"], "/chosen");
        assert_eq!(body["storageMode"], "named_volume");
    }

    #[test]
    fn activation_requires_matching_pull_reply_and_success_in_either_order() {
        let event =
            json!({"opId":"pull","targetTag":"ready","type":"install","status":"completed"});
        let pending = || Pending::new(json!({"tag":"ready"}), "install");
        let mut p = pending();
        assert_eq!(p.event(&event), None);
        assert_eq!(p.reply("pull"), Some(true));
        let mut p = pending();
        assert_eq!(p.reply("pull"), None);
        for (key, value) in [
            ("opId", "other"),
            ("targetTag", "latest"),
            ("type", "update"),
            ("status", "running"),
        ] {
            let mut wrong = event.clone();
            wrong[key] = value.into();
            assert_eq!(p.event(&wrong), None);
        }
        assert_eq!(p.event(&event), Some(true));
        for status in ["canceled", "failed"] {
            let mut p = pending();
            let mut failure = event.clone();
            failure["status"] = status.into();
            assert_eq!(p.event(&failure), None);
            assert_eq!(p.reply("pull"), Some(false));
        }
    }
}
