//! Derive display and action state from the last *public* service snapshot.
//! Buttons capture a stable id, never a position in a filtered or refreshed list.

use super::*;
use url::Url;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Scope {
    #[default]
    All,
    Local,
    Remote,
}

impl Scope {
    pub(super) fn includes(self, remote: bool) -> bool {
        self == Self::All || remote == (self == Self::Remote)
    }
}

#[derive(Clone, Default)]
pub(super) struct Target {
    pub(super) remote: bool,
    pub(super) id: String,
}

impl Target {
    pub(super) fn from_body(body: &Value) -> Option<Self> {
        let remote = txt(&body["kind"]) != "local" && txt(&body["containerId"]).is_empty();
        let id = first(&[
            txt(&body[if remote { "instanceId" } else { "containerId" }]),
            txt(&body["id"]),
        ]);
        (!id.is_empty()).then(|| Self {
            remote,
            id: id.into(),
        })
    }

    pub(super) fn body(&self) -> Value {
        if self.remote {
            json!({"id": self.id})
        } else {
            json!({"containerId": self.id})
        }
    }

    pub(super) fn kind(&self) -> &'static str {
        if self.remote { "Remote" } else { "Local" }
    }

    pub(super) fn resolve<'a>(&self, data: &'a Value) -> Option<Instance<'a>> {
        let (group, key) = if self.remote {
            ("remoteInstances", "id")
        } else {
            ("containers", "containerId")
        };
        let row = list(&data[group]).iter().find(|row| row[key] == self.id)?;
        Instance::new(data, row, self.remote)
    }

    pub(super) fn favicon<'a>(&self, tabs: &'a Value) -> &'a str {
        let id_key = if self.remote {
            "instanceId"
        } else {
            "containerId"
        };
        list(&tabs["tabs"])
            .iter()
            .find(|tab| tab[id_key] == self.id)
            .map(|tab| txt(&tab["favicon"]))
            .unwrap_or_default()
    }
}

fn first<'a>(fields: &[&'a str]) -> &'a str {
    fields
        .iter()
        .copied()
        .find(|field| !field.is_empty())
        .unwrap_or_default()
}

fn version_label(tag: &str) -> &str {
    let tag = tag.trim();
    tag.strip_prefix(['v', 'V'])
        .filter(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        .unwrap_or(tag)
}

pub(super) fn release(tag: &str) -> Option<[u32; 3]> {
    let mut components = tag.trim().strip_prefix(['v', 'V'])?.split('.');
    let parse = |s: &str| {
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())
            .flatten()
    };
    let major = parse(components.next()?)?;
    let minor = parse(components.next()?)?;
    let patch = parse(components.next().unwrap_or("0"))?;
    components.next().is_none().then_some([major, minor, patch])
}

pub(super) fn latest(data: &Value) -> Option<[u32; 3]> {
    list(&data["versions"])
        .iter()
        .filter_map(|version| release(txt(&version["id"])))
        .max()
}

fn image_tag(row: &Value) -> &str {
    let image = txt(&row["imageRef"]).rsplit('/').next().unwrap_or_default();
    first(&[
        txt(&row["versionTag"]),
        txt(&row["labels"]["a0.launcher.versionTag"]),
        txt(&row["tag"]),
        image
            .rsplit_once(':')
            .map(|(_, tag)| tag)
            .unwrap_or_default(),
    ])
}

fn runtime<'a>(row: &'a Value, field: &str, source_field: &str) -> &'a str {
    first(&[txt(&row[field]), txt(&row["runtimeSource"][source_field])])
}

fn matching_tag(row: &Value) -> &str {
    if row["isBackendImage"] != false && matches!(image_tag(row), "latest" | "ready" | "v3") {
        txt(&row["matchedReleaseTag"])
    } else {
        ""
    }
}

fn identity(row: &Value) -> (String, String) {
    let source = version_label(runtime(row, "runtimeVersion", "version"));
    let source_tag = version_label(runtime(row, "runtimeTag", "tag"));
    let branch = runtime(row, "runtimeBranch", "branch");
    let short = runtime(row, "runtimeShortCommit", "shortCommit");
    let commit = if short.is_empty() {
        runtime(row, "runtimeCommit", "commit")
            .chars()
            .take(12)
            .collect::<String>()
    } else {
        short.to_owned()
    };
    let image = image_tag(row);
    let matched = version_label(matching_tag(row));
    let image_version = if release(image).is_some() {
        version_label(image)
    } else {
        ""
    };
    let badge = if !source.is_empty() {
        if branch.is_empty() {
            source.into()
        } else {
            format!("{branch} · {source}")
        }
    } else if !source_tag.is_empty() {
        source_tag.into()
    } else if row["isBackendImage"] == false {
        image.into()
    } else {
        first(&[matched, image_version, branch, image]).into()
    };
    let branch = first(&[branch, source_tag]);
    let summary = if !branch.is_empty() && !commit.is_empty() {
        format!("{branch} @ {commit}")
    } else {
        let image_ref = if row["isBackendImage"] == false {
            txt(&row["imageRef"])
        } else {
            ""
        };
        first(&[branch, &commit, image_ref, image_version]).into()
    };
    (badge, summary)
}

pub(super) fn loopback_port(raw: &str) -> Option<u16> {
    let url = Url::parse(raw).ok()?;
    if matches!(url.scheme(), "http" | "https")
        && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))
        && url.username().is_empty()
        && url.password().is_none()
    {
        url.port_or_known_default()
    } else {
        None
    }
}

pub(super) struct Instance<'a> {
    pub(super) target: Target,
    pub(super) row: &'a Value,
    pub(super) name: &'a str,
    pub(super) badge: String,
    pub(super) summary: String,
    pub(super) url: &'a str,
    pub(super) color: &'a str,
    pub(super) icon: &'a str,
    pub(super) status: &'a str,
    pub(super) status_color: u32,
    pub(super) running: bool,
    pub(super) pending: bool,
    pub(super) stopping_allowed: bool,
    pub(super) deleting: bool,
}

impl<'a> Instance<'a> {
    pub(super) fn new(data: &'a Value, row: &'a Value, remote: bool) -> Option<Self> {
        let id = txt(&row[if remote { "id" } else { "containerId" }]);
        if id.is_empty() {
            return None;
        }
        let target = Target {
            remote,
            id: id.into(),
        };
        let name = if remote {
            first(&[txt(&row["name"]), "Remote Instance"])
        } else {
            first(&[txt(&row["instanceName"]), txt(&row["containerName"]), id])
        };
        let (badge, mut summary) = identity(row);
        let (url, color, icon) = if remote {
            ("url", "color", "icon")
        } else {
            if summary.is_empty() {
                summary = txt(&row["status"]).to_owned();
            }
            ("uiUrl", "instanceColor", "instanceIcon")
        };
        let state = txt(&row["state"]).trim();
        let running = state.eq_ignore_ascii_case("running");
        let operation = list(&data["backgroundOperations"]).iter().find(|op| {
            !remote && op["containerId"] == id && matches!(txt(&op["status"]), "queued" | "running")
        });
        let kind = operation.map(|op| txt(&op["type"])).unwrap_or_default();
        let queued = operation.is_some_and(|op| op["status"] == "queued");
        let (status, status_color) = if let Some(op) = operation {
            let label = match (queued, kind) {
                (true, "start") => "Queued start",
                (true, "restart") => "Queued restart",
                (true, "stop") => "Queued stop",
                (true, "delete_instance") => "Queued delete",
                (true, _) => "Queued",
                (false, "start") => "Starting",
                (false, "restart") => "Restarting",
                (false, "stop") => "Stopping",
                (false, "delete_instance") => "Deleting",
                _ => "Working",
            };
            (
                if queued {
                    label
                } else {
                    first(&[txt(&op["message"]).trim(), label])
                },
                BLUE,
            )
        } else if remote {
            match txt(&row["health"]["status"]).trim() {
                status if status.eq_ignore_ascii_case("online") => ("Online", GREEN),
                status if status.eq_ignore_ascii_case("offline") => ("Offline", RED),
                _ => ("Checking", AMBER),
            }
        } else if running {
            ("Running", GREEN)
        } else if state.eq_ignore_ascii_case("exited") || state.eq_ignore_ascii_case("stopped") {
            ("Stopped", GRAY)
        } else {
            (first(&[state, "Unknown"]), GRAY)
        };
        Some(Self {
            target,
            row,
            name,
            badge,
            summary,
            url: txt(&row[url]),
            color: txt(&row[color]),
            icon: txt(&row[icon]),
            status,
            status_color,
            running,
            pending: operation.is_some(),
            stopping_allowed: !queued && matches!(kind, "start" | "restart"),
            deleting: kind == "delete_instance",
        })
    }

    pub(super) fn matches(&self, words: &[&str]) -> bool {
        if words.is_empty() {
            return true;
        }
        let value = [
            self.target.kind(),
            self.name,
            self.url,
            &self.badge,
            &self.summary,
            self.status,
        ]
        .join(" ")
        .to_lowercase();
        words.iter().all(|term| value.contains(term))
    }

    pub(super) fn can_open(&self) -> bool {
        self.target.remote || self.running && !self.pending
    }

    pub(super) fn has_update(&self, available: Option<[u32; 3]>) -> bool {
        let Some(latest) = available else {
            return false;
        };
        !self.target.remote
            && !self.stopping_allowed
            && [
                runtime(self.row, "runtimeTag", "tag"),
                matching_tag(self.row),
                image_tag(self.row),
            ]
            .into_iter()
            .find_map(release)
            .is_some_and(|installed| latest > installed)
    }

    pub(super) fn clone_target(&self, data: &Value) -> Option<Target> {
        if !self.target.remote {
            return Some(self.target.clone());
        }
        let port = loopback_port(self.url)?;
        list(&data["containers"])
            .iter()
            .find(|row| {
                !txt(&row["containerId"]).is_empty()
                    && loopback_port(txt(&row["uiUrl"])) == Some(port)
            })
            .and_then(Target::from_body)
    }

    pub(super) fn seed(&self) -> &str {
        if self.target.remote {
            self.url
        } else {
            &self.target.id
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_and_search_follow_displayed_fields() {
        let data = json!({"versions":[{"id":"v1.10"},{"id":"v1.8"},{"id":"ready"}]});
        let row = json!({"containerId":"c","instanceName":"Workspace","versionTag":"latest","matchedReleaseTag":"v1.8",
            "runtimeSource":{"version":"v1.8+3", "branch":"main", "commit":"77cc88aaffee00112233"},
            "uiUrl":"http://localhost:8888","state":"running","launcherCredentials":{"username":"private"}});
        let instance = Instance::new(&data, &row, false).unwrap();
        assert_eq!(instance.summary, "main @ 77cc88aaffee");
        assert_eq!(instance.badge, "main · 1.8+3");
        assert!(instance.matches(&["local", "workspace", "8888", "running", "1.8+3"]));
        assert!(!instance.matches(&["private"]));
        assert!(instance.has_update(latest(&data)));
        assert!(instance.can_open());
    }

    #[test]
    fn only_a_matching_uncredentialed_loopback_port_can_clone_a_remote() {
        let data = json!({"containers":[
            {"id":"invalid","uiUrl":"http://localhost:8899"},
            {"containerId":"local","uiUrl":"http://localhost:8899"}
        ]});
        for (url, ok) in [
            ("https://[::1]:8899/", true),
            ("http://127.0.0.1:8899", true),
            ("http://someone@localhost:8899", false),
            ("http://example.org:8899", false),
            ("http://localhost:8888", false),
        ] {
            let row = json!({"id":"remote","url":url});
            let instance = Instance::new(&data, &row, true).unwrap();
            let target = instance.clone_target(&data);
            assert_eq!(
                target.as_ref().map(|t| (t.remote, t.id.as_str())),
                ok.then_some((false, "local"))
            );
        }
    }

    #[test]
    fn stopping_an_inflight_start_is_still_available() {
        let row = json!({"containerId":"a","state":"running"});
        let data = json!({"backgroundOperations":[{"containerId":"b","status":"running","type":"delete_instance"},
            {"containerId":"a","status":"running","type":"restart"}]});
        let instance = Instance::new(&data, &row, false).unwrap();
        assert!(
            instance.pending
                && instance.stopping_allowed
                && !instance.can_open()
                && !instance.deleting
        );
    }
    #[test]
    fn status_and_release_matching_handle_mixed_case_and_whitespace() {
        let data = json!({"versions":[{"id":" V1.2 "}]});
        let row = json!({"containerId":"local","state":"Exited", "runtimeTag":" v1.1 "});
        let item = Instance::new(&data, &row, false).unwrap();
        assert_eq!(item.status, "Stopped");
        assert!(item.has_update(latest(&data)));
        let remote = json!({"id":"remote","health":{"status":" Offline "}});
        assert_eq!(
            Instance::new(&data, &remote, true).unwrap().status,
            "Offline"
        );
    }
}
