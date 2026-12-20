//! The service holds the project directory. The editor only knows the
//! current opaque token and the names and contents that it returned.
use super::*;

mod lines;
mod search;
mod view;
use crate::service::PROJECT_FILE_LIMIT;
pub(super) use search::find;
pub(super) use view::{new_file_menu, view};

struct File {
    name: String,
    kind: String,
    saved: Option<String>,
    edit: TextEdit,
    spans: syntax::Highlight,
}

impl File {
    fn new(name: &str, kind: &str, text: &str, saved: bool) -> Self {
        let mut edit = TextEdit::new(text).with_line_home_end(true);
        edit.set_selection(0, 0);
        let spans = syntax::decorate(kind, &mut edit);
        Self {
            name: name.into(),
            kind: kind.into(),
            saved: saved.then(|| text.into()),
            edit,
            spans,
        }
    }

    fn dirty(&self) -> bool {
        self.saved.as_deref() != Some(&self.edit.text)
    }
}

#[derive(Default)]
pub(super) struct Project {
    token: String,
    name: String,
    files: Vec<File>,
    active: usize,
    tag: String,
    output: String,
    failed: bool,
    busy: bool,
    saving_active: bool,
    op_id: Option<String>,
    reported_dirty: bool,
    pub(super) finding: bool,
    search: search::Config,
    query: String,
    replacement: String,
    replacing: bool,
}

impl Project {
    fn load(value: &Value) -> Self {
        let files: Vec<File> = list(&value["files"])
            .iter()
            .filter_map(|file| {
                Some(File::new(
                    file["name"].as_str()?,
                    file["kind"].as_str()?,
                    file["content"].as_str()?,
                    true,
                ))
            })
            .collect();
        let active = files
            .iter()
            .position(|file| file.name == txt(&value["selectedFile"]))
            .unwrap_or(0);
        let warnings = list(&value["warnings"])
            .iter()
            .map(txt)
            .collect::<Vec<_>>()
            .join("\n");
        let name = txt(&value["name"]);
        let slug = crate::service::sanitize_name(&name.to_ascii_lowercase(), "")
            .trim_matches(['.', '-', '_'])
            .to_owned();
        let tag = if slug.is_empty() {
            "a0-developer:latest".into()
        } else {
            format!("{slug}:latest")
        };
        Self {
            token: txt(&value["token"]).into(),
            name: name.into(),
            files,
            active,
            tag,
            failed: !warnings.is_empty(),
            output: warnings,
            ..Default::default()
        }
    }

    pub(super) fn dirty(&self) -> bool {
        self.files.iter().any(File::dirty)
    }

    fn current(&self) -> Option<&File> {
        self.files.get(self.active)
    }

    fn target(&self, action: Action) -> Option<&File> {
        match action {
            Action::Validate | Action::Build => self
                .current()
                .filter(|f| matches!(f.kind.as_str(), "compose" | "dockerfile")),
            _ => self
                .current()
                .filter(|f| f.kind == "compose")
                .or_else(|| self.files.iter().find(|f| f.kind == "compose")),
        }
    }

    fn add(&mut self, kind: &str, quick: &quick::QuickRun) {
        self.close_search();
        let name = if kind == "compose" {
            "compose.yaml"
        } else {
            "Dockerfile"
        };
        if let Some(i) = self.files.iter().position(|file| file.name == name) {
            self.active = i;
            return;
        }
        let content = if kind == "compose" {
            quick.compose()
        } else {
            "FROM agent0ai/agent-zero:latest\n\n# Add image customizations here.\n".into()
        };
        self.active = self.files.len();
        self.files.push(File::new(name, kind, &content, false));
    }

    fn status(&mut self, msg: impl Into<String>, failed: bool) {
        self.output = msg.into();
        self.failed = failed;
    }

    pub(super) fn progress(&mut self, payload: &Value) {
        let Some(id) = payload["opId"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        // The first event is published before the action reply. Some("") is
        // the narrow interval between submitting runDeveloperProject and
        // receiving its operation ID. Ignore events for any older project.
        let Some(expected) = &self.op_id else { return };
        if !expected.is_empty() && id != expected {
            return;
        }
        self.op_id = Some(id.into());
        let status = txt(&payload["status"]);
        let failed = status == "failed";
        if let Some(out) = ["developerOutput", "error", "detail", "message"]
            .iter()
            .map(|key| txt(&payload[*key]))
            .find(|line| !line.is_empty())
        {
            self.status(out, failed);
        }
        if !matches!(status, "running" | "queued") {
            self.op_id = None;
        }
    }
}

fn sync_dirty(s: &mut State) {
    let p = &mut s.ui.settings.project;
    let dirty = p.dirty();
    if p.reported_dirty == dirty {
        return;
    }
    p.reported_dirty = dirty;
    raw(s, "developer-project-dirty", json!(dirty), move |s, r| {
        if let Err(e) = r {
            let p = &mut s.ui.settings.project;
            if p.reported_dirty == dirty {
                p.reported_dirty = !dirty;
            }
            problem(s, e);
        }
    });
}

fn fail(s: &mut State, error: impl Into<String>) {
    let p = &mut s.ui.settings.project;
    p.busy = false;
    p.op_id = None;
    p.status(error, true);
    let detail = p.output.clone();
    problem(s, detail);
}

fn can_act(s: &State) -> bool {
    let p = &s.ui.settings.project;
    !s.ui.busy
        && !p.busy
        && !p.saving_active
        && p.op_id.is_none()
        && !s.applying_update
        && s.splash.update["state"] != "installing"
}

fn open(s: &mut State, mode: &'static str, new_kind: Option<&'static str>) {
    if !can_act(s) {
        return;
    }
    let choose = move |s: &mut State| {
        if !can_act(s) {
            return;
        }
        s.ui.settings.project.busy = true;
        call(
            s,
            "openDeveloperProject",
            json!({"mode":mode}),
            move |s, result| {
                s.ui.settings.project.busy = false;
                match result {
                    Err(e) => fail(s, e),
                    Ok(v) if v["canceled"] == true => (),
                    Ok(v) if txt(&v["token"]).is_empty() => {
                        fail(s, "The project did not open. Please try again.")
                    }
                    Ok(v) => {
                        let reported_dirty = s.ui.settings.project.reported_dirty;
                        let mut next = Project::load(&v);
                        next.reported_dirty = reported_dirty;
                        if let Some(kind) = new_kind {
                            next.add(kind, &s.ui.settings.quick);
                        }
                        s.ui.settings.project = next;
                        sync_dirty(s);
                    }
                }
            },
        );
    };
    if dirty(s) {
        ask(
            s,
            "Discard unsaved Docker project changes?",
            "Opening another project discards all unsaved edits in this workspace.",
            "Discard",
            true,
            choose,
        );
    } else {
        choose(s);
    }
}

fn create(s: &mut State, kind: &'static str) {
    dismiss(s);
    if !can_act(s) {
        return;
    }
    if s.ui.settings.project.token.is_empty() {
        return open(s, "folder", Some(kind));
    }
    let settings = &mut s.ui.settings;
    settings.project.add(kind, &settings.quick);
    sync_dirty(s);
}

fn export(s: &mut State) {
    if !can_act(s) {
        return;
    }
    let p = &mut s.ui.settings.project;
    let Some(file) = p.current() else { return };
    if file.edit.text.len() > PROJECT_FILE_LIMIT {
        return problem(s, "Reduce this file to 1 MiB or less before exporting.");
    }
    let body = json!({"fileName":file.name, "content":file.edit.text});
    p.busy = true;
    call(s, "exportDeveloperFile", body, |s, result| {
        s.ui.settings.project.busy = false;
        match result {
            Err(e) => fail(s, e),
            Ok(v) if v["canceled"] == true => (),
            Ok(v) => message(s, format!("{} exported.", txt(&v["name"]))),
        }
    });
}

pub(super) fn save_active(s: &mut State) {
    if !can_act(s) {
        return;
    }
    let p = &s.ui.settings.project;
    if p.current().is_some_and(File::dirty) {
        save(s, p.active, None);
    }
}

fn save(s: &mut State, index: usize, then: Option<Action>) {
    let p = &mut s.ui.settings.project;
    let file = &p.files[index];
    if file.edit.text.len() > PROJECT_FILE_LIMIT {
        return problem(s, "Reduce this file to 1 MiB or less before saving.");
    }
    let body = json!({"projectToken":p.token, "fileName":file.name, "content":file.edit.text});
    // Users may keep typing during a manual save. A save made on behalf
    // of a Docker command must keep the entire input snapshot unchanged.
    p.busy = then.is_some();
    p.saving_active = then.is_none();
    call(s, "saveDeveloperProjectFile", body, move |s, result| {
        let p = &mut s.ui.settings.project;
        p.busy = false;
        p.saving_active = false;
        let v = match result {
            Ok(v) => v,
            Err(e) => return fail(s, e),
        };
        let file = &mut p.files[index];
        if v["name"] != file.name || !v["content"].is_string() {
            return fail(
                s,
                "The file save could not be confirmed. Check the project folder.",
            );
        }
        // Keep the exact saved revision as the baseline. A late edit must
        // never be lost or silently included in a pending Docker command.
        file.saved = Some(txt(&v["content"]).into());
        let changed = file.dirty();
        let name = file.name.clone();
        sync_dirty(s);
        if changed && then.is_none() {
            message(s, format!("{name} saved. Later edits are still unsaved."));
        } else if changed {
            fail(
                s,
                "The file changed while saving. Save your latest edits and try again.",
            );
        } else if let Some(action) = then {
            save_then_run(s, action);
        } else {
            message(s, format!("{name} saved."));
        }
    });
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Action {
    Validate,
    Build,
    Up,
    Stop,
    Logs,
    Down,
}

impl Action {
    fn id(self) -> &'static str {
        match self {
            Self::Validate => "validate",
            Self::Build => "build",
            Self::Up => "up",
            Self::Stop => "stop",
            Self::Logs => "logs",
            Self::Down => "down",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Validate => "Validate",
            Self::Build => "Build",
            Self::Up => "Start",
            Self::Stop => "Stop",
            Self::Logs => "Logs",
            Self::Down => "Take down",
        }
    }

    fn start(self, s: &mut State) {
        if !can_act(s) {
            return;
        }
        let p = &s.ui.settings.project;
        if p.target(self).is_none() {
            return;
        }
        let (title, detail) = match self {
            Self::Build => (
                format!("Build {}?", p.name),
                "Dockerfiles can run commands and send this project folder to the selected Docker runtime.",
            ),
            Self::Up => (
                format!("Start {}?", p.name),
                "Compose can access host paths and use the permissions declared in this project.",
            ),
            Self::Down => (
                format!("Take {} down?", p.name),
                "Docker will remove project containers and networks and keep storage volumes.",
            ),
            _ => return save_then_run(s, self),
        };
        ask(
            s,
            &title,
            detail,
            self.label(),
            self == Self::Down,
            move |s| save_then_run(s, self),
        );
    }
}

// Save every edited file in order. Opening another project, editing, and
// changing the target are disabled until this chain completes or fails.
fn save_then_run(s: &mut State, action: Action) {
    if !can_act(s) {
        return problem(s, "Another Docker operation is in progress.");
    }
    let p = &mut s.ui.settings.project;
    if let Some(index) = p.files.iter().position(File::dirty) {
        return save(s, index, Some(action));
    }
    let Some(file) = p.target(action) else { return };
    let mut body = json!({"projectToken":p.token, "fileName":file.name, "action":action.id()});
    let inspect = matches!(action, Action::Validate | Action::Logs);
    let method = if inspect {
        "inspectDeveloperProject"
    } else {
        body["imageTag"] = p.tag.clone().into();
        p.op_id = Some(String::new());
        "runDeveloperProject"
    };
    p.busy = true;
    p.status(format!("{} requested…", action.label()), false);
    call(s, method, body, move |s, result| {
        let p = &mut s.ui.settings.project;
        p.busy = false;
        match result {
            Err(e) => fail(s, e),
            Ok(v) if inspect => p.status(txt(&v["output"]), false),
            Ok(v) if txt(&v["opId"]).is_empty() => {
                fail(s, "The Docker project action did not start.")
            }
            Ok(v) => {
                if p.op_id.is_some() {
                    p.op_id = Some(txt(&v["opId"]).into());
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_actions_use_the_selected_file_and_a_separate_compose_target() {
        let mut p = Project::load(&json!({
            "token":"selected", "name":"Demo Project", "selectedFile":"Dockerfile",
            "files":[
                {"name":"compose.yml", "kind":"compose", "content":"services: {}"},
                {"name":"Dockerfile", "kind":"dockerfile", "content":"FROM scratch"},
                {"name":".dockerignore", "kind":"dockerignore", "content":"private"}
            ]
        }));
        assert_eq!(p.tag, "demo-project:latest");
        assert_eq!(p.target(Action::Build).unwrap().name, "Dockerfile");
        assert_eq!(p.target(Action::Logs).unwrap().name, "compose.yml");
        p.active = 2;
        assert!(p.target(Action::Validate).is_none());
        assert_eq!(p.target(Action::Up).unwrap().name, "compose.yml");

        let q = quick::QuickRun::default();
        p.add("dockerfile", &q);
        assert!(!p.dirty());
        assert_eq!(p.current().unwrap().edit.text, "FROM scratch");
        p.add("compose", &q);
        assert!(p.dirty());
        assert_eq!(p.target(Action::Up).unwrap().name, "compose.yaml");
    }

    #[test]
    fn dirty_baseline_tracks_the_saved_revision_and_other_files() {
        let mut p = Project::load(&json!({
            "token":"open", "files":[
                {"name":"Dockerfile", "kind":"dockerfile", "content":"initial"},
                {"name":"compose.yml", "kind":"compose", "content":"existing"}
            ]
        }));
        p.files[0].edit = TextEdit::new("first change");
        let saved = p.files[0].edit.text.clone();
        p.files[0].edit = TextEdit::new("later change");
        p.files[0].saved = Some(saved);
        assert!(p.dirty());
        p.files[0].edit = TextEdit::new("first change");
        assert!(!p.dirty());
        p.files[1].edit = TextEdit::new("second file");
        assert!(p.dirty());
        assert!(!p.current().unwrap().dirty());
    }

    #[test]
    fn operation_output_is_bound_to_the_current_developer_request() {
        let mut p = Project {
            op_id: Some(String::new()),
            ..Default::default()
        };
        p.progress(&json!({"opId":"new","status":"running","detail":"Building"}));
        p.progress(&json!({"opId":"old","status":"failed","developerOutput":"Stale"}));
        assert_eq!(p.output, "Building");
        p.progress(&json!({"opId":"new","status":"failed","developerOutput":"Build failed"}));
        assert!(p.failed);
        assert_eq!(p.output, "Build failed");
        assert!(p.op_id.is_none());
    }
}
