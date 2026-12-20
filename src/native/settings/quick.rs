//! One-off custom images and the starter for a new Compose project share
//! the same form. Arbitrary images and mounts only go to runCustomImage.
use super::*;
use crate::service::{default_name, sanitize_name};

const IMAGE: &str = "agent0ai/agent-zero";
const PORTS: &str = "0:80";

pub(super) struct QuickRun {
    expanded: bool,
    image: String,
    tag: String,
    tag_dirty: bool,
    name: String,
    ports: String,
    env: String,
    mounts: String,
    pull: bool,
}

impl Default for QuickRun {
    fn default() -> Self {
        Self {
            expanded: false,
            image: IMAGE.into(),
            tag: "latest".into(),
            tag_dirty: false,
            name: default_name(),
            ports: PORTS.into(),
            env: String::new(),
            mounts: String::new(),
            pull: true,
        }
    }
}

fn entries(raw: &str) -> impl Iterator<Item = &str> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

fn yaml_sequence(out: &mut String, key: &str, items: impl Iterator<Item = impl AsRef<str>>) {
    for (n, item) in items.enumerate() {
        if n == 0 {
            out.push_str(&format!("    {key}:\n"));
        }
        // JSON quoted scalars are valid YAML, including Windows paths.
        out.push_str(&format!("      - {}\n", json!(item.as_ref())));
    }
}

impl QuickRun {
    fn image_pair(&self) -> (&str, String) {
        let raw = self.image.trim();
        let (base, embedded) = raw
            .rsplit_once(':')
            .filter(|(_, tail)| !tail.contains('/'))
            .unwrap_or((raw, ""));
        let image = if base.trim().is_empty() {
            IMAGE
        } else {
            base.trim()
        };
        let explicit = self.tag.trim();
        let tag = if !embedded.trim().is_empty() && (!self.tag_dirty || explicit.is_empty()) {
            embedded.trim()
        } else if explicit.is_empty() {
            "latest"
        } else {
            explicit
        };
        let numeric = (2..=3).contains(&tag.split('.').count())
            && tag
                .split('.')
                .all(|part| !part.is_empty() && part.bytes().all(|ch| ch.is_ascii_digit()));
        let tag = if image.eq_ignore_ascii_case(IMAGE) && numeric {
            format!("v{tag}")
        } else {
            tag.into()
        };
        (image, tag)
    }

    fn ports(&self) -> &str {
        if self.ports.is_empty() {
            PORTS
        } else {
            &self.ports
        }
    }

    fn name(&self) -> String {
        sanitize_name(&self.name, "agent-zero-dev")
    }

    fn request(&self) -> Value {
        let (image, tag) = self.image_pair();
        json!({"image": image, "tag": tag, "instanceName": self.name(), "pull": self.pull,
            "portMappings": self.ports(), "envText": self.env, "mountsText": self.mounts})
    }

    pub(super) fn compose(&self) -> String {
        let (image, tag) = self.image_pair();
        let name = self.name();
        let service = sanitize_name(
            &name.to_ascii_lowercase().replace('.', " "),
            "agent-zero-dev",
        );
        let service = &service[..service.len().min(48)];
        let mut out = format!(
            "name: a0-developer\nservices:\n  {service}:\n    image: {}\n    container_name: {}\n",
            json!(format!("{image}:{tag}")),
            json!(name)
        );
        if self.pull {
            out.push_str("    pull_policy: always\n");
        }
        let ports = self
            .ports()
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|p| !p.is_empty());
        yaml_sequence(&mut out, "ports", ports);
        yaml_sequence(&mut out, "environment", entries(&self.env));
        yaml_sequence(&mut out, "volumes", entries(&self.mounts));
        out
    }
}

pub(super) fn view(s: &State, width: f32, enabled: bool) -> El {
    let q = &s.ui.settings.quick;
    let (image, tag) = q.image_pair();
    let heading = row()
        .w_full()
        .center_y()
        .gap(10.)
        .child(label("Quick run", 16., 620., WHITE).role("heading"))
        .child(
            label(format!("{image}:{tag}"), 12., 460., GRAY)
                .shrink()
                .truncate(),
        )
        .child(spacer())
        .child(button(
            "quick-expand",
            if q.expanded { "Collapse" } else { "Configure" },
            Style::Normal,
            true,
            |s| {
                let q = &mut s.ui.settings.quick;
                q.expanded = !q.expanded;
            },
        ));
    let content = panel().child(heading);
    if !q.expanded {
        return content;
    }
    let right = ((width - 44.) * 0.34).max(130.);
    let left = (width - 44. - right).max(1.);
    let pair = |a: El, b: El| row().w_full().gap(12.).child(a.w(left)).child(b.w(right));
    content
        .child(note("Run a trusted image directly or use these values to start a new Compose file. Mounts grant the image access to host files."))
        .child(pair(
            text_row("Image", field(s, "quick-image", &q.image, IMAGE, false, |s, v| s.ui.settings.quick.image = v)),
            text_row("Tag", field(s, "quick-tag", if q.tag_dirty { &q.tag } else { &tag }, "latest", false, |s, v| {
                let q = &mut s.ui.settings.quick;
                q.tag = v;
                q.tag_dirty = !q.tag.trim().is_empty();
            }))
        ))
        .child(pair(
            text_row("Instance name", field(s, "quick-name", &q.name, "agent-zero-dev", false, |s, v| s.ui.settings.quick.name = v)),
            text_row("Ports", field(s, "quick-ports", &q.ports, "0:80, 8081:81", false, |s, v| s.ui.settings.quick.ports = v)),
        ))
        .child(text_row("Environment variables · one per line",
            editor(s, "quick-env", &q.env, "KEY=value", |s, v| s.ui.settings.quick.env = v).h(86.)))
        .child(text_row("Mounts · one per line",
            editor(s, "quick-mounts", &q.mounts, "/host/path:/container/path:ro", |s, v| s.ui.settings.quick.mounts = v).h(86.)))
        .child(row().w_full().gap(12.).center_y()
            .child(toggle("quick-pull", "Pull before running", q.pull, true, |s, pull| s.ui.settings.quick.pull = pull).w(194.))
            .child(spacer()).child(button("quick-run", "Run image", Style::Primary, enabled,
                |s| fire(s, "runCustomImage", s.ui.settings.quick.request()))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_run_and_new_compose_use_the_same_image_ports_and_quoted_mounts() {
        let mut form = QuickRun {
            image: "localhost:5000/foo:2.3".into(),
            name: "Dev.app Name".into(),
            env: "# skip\nTEST=one \"two\"\n\n".into(),
            mounts: "C:\\dir:/app:ro".into(),
            ports: "0:80, 8080:443".into(),
            ..Default::default()
        };
        let request = form.request();
        assert_eq!(request["image"], "localhost:5000/foo");
        assert_eq!(request["tag"], "2.3");
        assert_eq!(request["instanceName"], "Dev.app-Name");
        let yaml = form.compose();
        assert!(yaml.contains("  dev-app-name:\n    image: \"localhost:5000/foo:2.3\""));
        assert!(yaml.contains("      - \"0:80\"\n      - \"8080:443\"\n"));
        assert!(yaml.contains("      - \"TEST=one \\\"two\\\"\"\n"));
        assert!(yaml.contains("      - \"C:\\\\dir:/app:ro\"\n"));
        assert!(!yaml.contains("skip"));
        form.image = format!("{IMAGE}:1.2.3");
        assert_eq!(form.request()["tag"], "v1.2.3");
        form.tag_dirty = true;
        assert_eq!(form.request()["tag"], "latest");
    }
}
