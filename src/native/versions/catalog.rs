use super::*;
use std::collections::{BTreeMap, HashSet};

const CHANNELS: [&str; 3] = ["latest", "ready", "v3"];

pub(super) fn channel(tag: &str) -> bool {
    CHANNELS.contains(&tag)
}

fn version(tag: &str) -> Option<(u64, u64, u64)> {
    let mut parts = tag.strip_prefix('v').unwrap_or(tag).split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    parts.next().is_none().then_some((major, minor, patch))
}

fn visible(entry: &Value) -> bool {
    !matches!(txt(&entry["id"]), "" | "testing") && entry["isBackendImage"] != false
}

pub(super) fn installed(entry: &Value) -> bool {
    entry["isActive"] == true
        || entry["differsFromPublished"] == true
        || matches!(
            txt(&entry["availability"]),
            "installed" | "update_available"
        )
}

fn working(entry: &Value) -> bool {
    entry["availability"] == "installing"
}

pub(super) fn usable(entry: &Value, mode: Mode) -> bool {
    visible(entry)
        && !working(entry)
        && (installed(entry)
            || (mode != Mode::Run
                && entry["installability"] != "not_yet_available"
                && (channel(txt(&entry["id"]))
                    || (mode == Mode::First
                        && entry["category"] == "official_release"
                        && version(txt(&entry["id"])).is_some()))))
}

pub(super) fn find<'a>(data: &'a Value, tag: &str) -> Option<&'a Value> {
    list(&data["versions"])
        .iter()
        .find(|row| visible(row) && row["id"] == tag)
}

pub(super) fn available(data: &Value) -> bool {
    list(&data["versions"])
        .iter()
        .any(|v| usable(v, Mode::Create))
}

pub(super) fn choices(data: &Value, mode: Mode) -> Vec<(String, String)> {
    ordered(data)
        .into_iter()
        .filter(|entry| usable(entry, mode))
        .map(|entry| {
            let tag = txt(&entry["id"]).to_owned();
            let mut title = title(entry).to_owned();
            if entry["category"] == "local_build" {
                title.push_str(" · local");
            }
            (tag, title)
        })
        .collect()
}

fn title(row: &Value) -> &str {
    match txt(&row["displayVersion"]) {
        "" => txt(&row["id"]),
        name => name,
    }
}

fn ordered(data: &Value) -> Vec<&Value> {
    // All entries must come from the worker’s backend-scoped catalog. In
    // particular, never append the daemon’s general-purpose images list.
    let mut seen = HashSet::new();
    let mut entries: Vec<_> = list(&data["versions"])
        .iter()
        .filter(|v| visible(v) && seen.insert(txt(&v["id"])))
        .collect();
    entries.sort_by_cached_key(|entry| {
        let tag = txt(&entry["id"]);
        let date = entry["publishedAt"]
            .as_str()
            .or_else(|| entry["updatedAt"].as_str())
            .unwrap_or("");
        (
            CHANNELS
                .iter()
                .position(|t| *t == tag)
                .unwrap_or(CHANNELS.len()),
            std::cmp::Reverse(version(tag)),
            std::cmp::Reverse(date),
            tag.to_ascii_lowercase(),
        )
    });
    entries
}

pub(super) fn date(iso: &str) -> Option<String> {
    chrono::DateTime::parse_from_rfc3339(iso)
        .ok()
        .map(|value| value.format("%b %-d, %Y").to_string())
}

fn bytes(size: u64) -> String {
    let mut value = size as f64;
    let mut units = ["B", "KB", "MB", "GB"].into_iter();
    let mut unit = units.next().unwrap();
    while value >= 1024. {
        let Some(next) = units.next() else { break };
        unit = next;
        value /= 1024.;
    }
    if matches!(unit, "B" | "KB") {
        format!("{value:.0} {unit}")
    } else {
        format!("{value:.1} {unit}")
    }
}

fn matched_release<'a>(entry: &'a Value, all: &[&'a Value]) -> Option<&'a Value> {
    let matched = txt(&entry["matchedReleaseTag"]);
    if !matched.is_empty() {
        return all.iter().copied().find(|v| v["id"] == matched);
    }
    if entry["id"] == "latest" {
        let mut numbered = all
            .iter()
            .copied()
            .filter(|v| version(txt(&v["id"])).is_some());
        return numbered
            .clone()
            .find(|r| list(&r["channelBadges"]).iter().any(|b| b == "latest"))
            .or_else(|| numbered.next());
    }
    None
}

fn metadata(entry: &Value, all: &[&Value]) -> String {
    let mut parts = Vec::new();
    let is_channel = channel(txt(&entry["id"]));
    let updated = if is_channel {
        date(txt(&entry["updatedAt"]))
            .map(|d| format!("Updated {d}"))
            .or_else(|| {
                matched_release(entry, all)
                    .and_then(|v| date(txt(&v["publishedAt"])))
                    .map(|d| format!("Released {d}"))
            })
    } else {
        None
    };
    if let Some(value) =
        updated.or_else(|| date(txt(&entry["publishedAt"])).map(|d| format!("Released {d}")))
    {
        parts.push(value);
    }
    if let Some(size) = entry["sizeBytes"].as_u64().filter(|size| *size > 0) {
        parts.push(bytes(size));
    }
    if !is_channel {
        for name in ["matchHint", "digestHint"] {
            let value = txt(&entry[name]);
            if !value.is_empty() {
                parts.push(value.to_owned());
            }
        }
    }
    parts.join(" · ")
}

fn status(entry: &Value) -> (&'static str, u32) {
    if working(entry) {
        return ("Working", BLUE);
    }
    if entry["isActive"] == true {
        return if entry["activeState"] == "running" {
            ("Running", GREEN)
        } else {
            ("Active", BLUE)
        };
    }
    if entry["differsFromPublished"] == true || entry["availability"] == "update_available" {
        return ("", AMBER);
    }
    if installed(entry) {
        return ("Installed", GREEN);
    }
    if entry["installability"] == "not_yet_available" {
        return ("Not ready", GRAY);
    }
    ("Available", GRAY)
}

fn badge(entry: &Value) -> String {
    let mut labels = Vec::new();
    if entry["category"] == "local_build" {
        labels.push("local");
    }
    for name in list(&entry["channelBadges"])
        .iter()
        .filter_map(Value::as_str)
    {
        if !labels.contains(&name) {
            labels.push(name);
        }
    }
    let matched = txt(&entry["matchedReleaseTag"]);
    if !matched.is_empty() && channel(txt(&entry["id"])) {
        labels.push(matched.trim_start_matches(['v', 'V']));
    }
    labels.join(" · ")
}

pub(super) fn install(s: &mut State, tag: &str) {
    if s.ui.busy || s.ui.versions.pending.is_some() {
        return;
    }
    if !runtime_ready(&s.ui.data) {
        return open_setup(s);
    }
    let Some(entry) = find(&s.ui.data, tag) else {
        return problem(
            s,
            "This Version is unavailable. Refresh the catalog and try again.",
        );
    };
    if working(entry) || installed(entry) || entry["installability"] == "not_yet_available" {
        return problem(
            s,
            "This Version cannot be installed right now. Refresh the catalog.",
        );
    }
    fire(s, "install", json!({"tag":tag,"operationType":"install"}));
}

fn remove(s: &mut State, tag: &str) {
    let Some(entry) = find(&s.ui.data, tag).filter(|e| installed(e) && !working(e)) else {
        return;
    };
    let display = title(entry);
    let id = tag.to_owned();
    ask(
        s,
        &format!("Remove {display} from Versions?"),
        "This removes the downloaded image. Docker will refuse to remove it if any Instance still uses it.",
        "Remove",
        true,
        move |s| {
            if !runtime_ready(&s.ui.data) {
                return open_setup(s);
            }
            if find(&s.ui.data, &id).is_some_and(|e| installed(e) && !working(e)) {
                fire(s, "removeInstalledImage", json!({"tag":id}));
            } else {
                problem(s, "The installed Version has changed. Refresh the catalog.");
            }
        },
    );
}

fn filter(model: &Model, all: usize, installed: usize) -> El {
    let mut group = row()
        .role("group")
        .label("Filter Versions")
        .h(36.)
        .padding(3.)
        .gap(2.)
        .radius(7.)
        .fill(Color::srgb(PANEL))
        .border(1., Color::srgb(LINE));
    for (name, count, local) in [("All", all, false), ("Installed", installed, true)] {
        let selected = model.installed_only == local;
        let mut item = row()
            .key(format!("versions-filter-{name}"))
            .role("button")
            .label(format!("{name} {count}"))
            .checked(selected)
            .h(30.)
            .px(11.)
            .gap(7.)
            .center()
            .radius(4.)
            .focusable(true)
            .focus_ring(2., 1., Color::srgb(BLUE))
            .on_press(move |s: &mut State, _: &mut Tx| s.ui.versions.installed_only = local)
            .child(label(name, 12.5, 530., if selected { WHITE } else { GRAY }).a11y_hidden())
            .child(label(count.to_string(), 12., 500., 0xadb6c8).a11y_hidden());
        if selected {
            item = item.fill(Color::srgb(0x383d47));
        }
        group = group.child(item.hover(Color::srgb(if selected { 0x414755 } else { 0x292d34 })));
    }
    group
}

fn action_row(s: &State, entry: &Value) -> El {
    let tag = txt(&entry["id"]).to_owned();
    let (state, ink) = status(entry);
    let enabled = !s.ui.busy && s.ui.versions.pending.is_none();
    let mut body = row().w_full().center_y().gap(8.).min_h(34.);
    if !state.is_empty() {
        body = body.child(label(state, 12.5, 510., ink).shrink().truncate());
    }
    body = body.child(spacer());
    if working(entry) {
        return body;
    }
    if !runtime_ready(&s.ui.data) {
        return body.child(button(
            format!("versions-setup-{tag}"),
            "Runtime Setup",
            Style::Normal,
            enabled,
            open_setup,
        ));
    }
    if installed(entry) {
        let id = tag.clone();
        let name = format!("Remove {tag}");
        let run = format!("Run {tag}");
        body.child(
            button(
                format!("versions-remove-{tag}"),
                "Remove",
                Style::Quiet,
                enabled,
                move |s| remove(s, &id),
            )
            .px(6.)
            .label(name),
        )
        .child(
            button(
                format!("versions-run-{tag}"),
                "Run",
                Style::Primary,
                enabled,
                move |s| create::show_form(s, &tag, Mode::Run),
            )
            .px(16.)
            .label(run),
        )
    } else if entry["installability"] == "not_yet_available" {
        body
    } else {
        let name = format!("Install {tag}");
        body.child(
            button(
                format!("versions-install-{tag}"),
                "Install",
                Style::Primary,
                enabled,
                move |s| install(s, &tag),
            )
            .label(name),
        )
    }
}

fn card(s: &State, entry: &Value, all: &[&Value], width: f32) -> El {
    let tag = txt(&entry["id"]);
    let (art, ink) = match tag {
        "latest" => (tag, 0x89baff),
        "ready" => (tag, 0x7dd8bb),
        "v3" => (tag, 0xc9a7f9),
        _ => (title(entry), 0xabc2e6),
    };
    let body_title = if tag == "v3" {
        "v3 - testing"
    } else {
        title(entry)
    };
    let badge = badge(entry);
    let w = width - 34.;
    let color = if channel(tag) {
        ink
    } else {
        inventory::tone(tag, "")
    };
    let visual = if version(tag).is_some() {
        art.trim_start_matches('v')
    } else {
        art
    };
    let mut hero = el()
        .size(width, 105.)
        .child(inventory::artwork(tag, color, width, 122.).absolute(0., 0.))
        .child(
            label(
                visual,
                if visual.chars().count() < 10 {
                    35.
                } else {
                    25.
                },
                680.,
                ink,
            )
            .absolute(16., 28.)
            .w(w)
            .truncate()
            .a11y_hidden(),
        );
    if entry["differsFromPublished"] == true || entry["availability"] == "update_available" {
        hero = hero.child(label("Local image differs", 12., 520., AMBER).absolute(17., 76.));
    }
    let mut name = row().w(w).gap(8.).center_y().child(
        label(body_title, 17.5, 610., WHITE)
            .shrink()
            .truncate()
            .selectable(true),
    );
    if !badge.is_empty() {
        name = name.child(
            row()
                .px(7.)
                .h(22.)
                .radius(5.)
                .center_y()
                .border(1., Color::srgb(0x3b4049))
                .child(label(badge, 11.7, 490., 0xbfc5cf).truncate()),
        );
    }
    let detail = metadata(entry, all);
    let meta = label(detail, 12.6, 430., GRAY)
        .w(w)
        .min_h(18.)
        .wrap_anywhere()
        .selectable(true);
    col()
        .key(format!("versions-card-{tag}"))
        .w(width)
        .radius(12.)
        .fill(Color::srgb(PANEL))
        .border(1., Color::srgb(LINE))
        .child(hero)
        .child(
            col()
                .w_full()
                .px(16.)
                .pb(15.)
                .gap(6.)
                .child(name)
                .child(meta)
                .child(el().h(5.))
                .child(action_row(s, entry)),
        )
}

fn grid(s: &State, entries: &[&Value], all: &[&Value], w: f32) -> El {
    let columns = ((w + 14.) / 261.).floor().clamp(1., 3.) as usize;
    let width = (w + 14.) / columns as f32 - 14.;
    let mut grid = col().w(w).gap(14.);
    for batch in entries.chunks(columns) {
        let mut line = row().w(w).gap(14.);
        for item in batch {
            line = line.child(card(s, item, all, width));
        }
        grid = grid.child(line);
    }
    grid
}

fn release_group(s: &State, major: u64, entries: &[&Value], all: &[&Value], w: f32) -> El {
    let open = s.ui.versions.expanded.contains(&major);
    let count = entries.len();
    let suffix = if count == 1 { "release" } else { "releases" };
    let header = row()
        .key(format!("versions-group-{major}"))
        .role("button")
        .label(format!("Version {major}, {count} {suffix}"))
        .checked(open)
        .w(w)
        .h(48.)
        .px(16.)
        .center_y()
        .gap(12.)
        .radius(9.)
        .fill(Color::srgb(PANEL))
        .border(1., Color::srgb(LINE))
        .focusable(true)
        .focus_ring(2., 1., Color::srgb(BLUE))
        .hover(Color::srgb(0x252930))
        .on_press(move |s: &mut State, _: &mut Tx| {
            let groups = &mut s.ui.versions.expanded;
            if !groups.remove(&major) {
                groups.insert(major);
            }
        })
        .child(label(format!("Version {major}"), 14., 570., WHITE))
        .child(label(format!("{count} {suffix}"), 12.5, 440., GRAY))
        .child(spacer())
        .child(label(if open { "−" } else { "+" }, 19., 450., GRAY).a11y_hidden());
    let mut block = col().w(w).gap(12.).child(header);
    if open {
        block = block.child(grid(s, entries, all, w));
    }
    block
}

pub(super) fn page(s: &State, w: f32, h: f32) -> El {
    let pad = if w < 762. { 16. } else { 24. };
    let width = (w - pad * 2.).max(1.);
    let data = &s.ui.data;
    let all = ordered(data);
    let present = all.iter().filter(|v| installed(v) || working(v)).count();
    let title = if width < 354. {
        col().gap(8.)
    } else {
        row().center_y().gap(12.)
    };
    let title = title
        .w(w)
        .h(80.)
        .px(pad)
        .child(heading("Versions"))
        .child(spacer())
        .child(filter(&s.ui.versions, all.len(), present));
    let mut body = col().w(w).px(pad).pb(28.).gap(14.);
    let mut pinned = Vec::new();
    let mut groups = BTreeMap::<u64, Vec<&Value>>::new();
    let mut local = Vec::new();
    for &item in &all {
        let tag = txt(&item["id"]);
        if s.ui.versions.installed_only && !installed(item) && !working(item) {
            continue;
        }
        if channel(tag) {
            pinned.push(item);
        } else if let Some((major, _, _)) = version(tag) {
            groups.entry(major).or_default().push(item);
        } else {
            local.push(item);
        }
    }
    if all.is_empty() {
        let waiting = data["stateLoaded"] != true || data["loading"] == true;
        let mut empty = panel().child(label(
            if waiting {
                "Checking Versions…"
            } else {
                "No Versions available"
            },
            16.,
            580.,
            WHITE,
        ));
        if !waiting {
            empty = empty
                .child(note("Check your connection and refresh the catalog."))
                .child(button(
                    "versions-refresh",
                    "Refresh",
                    Style::Normal,
                    !s.ui.busy,
                    |s| reload(s, true),
                ));
        }
        body = body.child(empty);
    } else if pinned.is_empty() && groups.is_empty() && local.is_empty() {
        body = body.child(
            panel()
                .child(label("No Versions installed", 16., 580., WHITE))
                .child(note(
                    "Choose a Version to download before running your first Instance.",
                ))
                .child(button(
                    "versions-all",
                    "Browse Versions",
                    Style::Normal,
                    true,
                    |s| s.ui.versions.installed_only = false,
                )),
        );
    }
    if !pinned.is_empty() {
        body = body.child(grid(s, &pinned, &all, width));
    }
    for (&major, entries) in groups.iter().rev() {
        body = body.child(release_group(s, major, entries, &all, width));
    }
    if !local.is_empty() {
        body = body
            .child(label("Local builds", 16., 590., WHITE))
            .child(grid(s, &local, &all, width));
    }
    if let Some(panel) = legacy::section(s, width) {
        body = body.child(panel);
    }
    let key = if s.ui.versions.installed_only {
        "installed-versions"
    } else {
        "all-versions"
    };
    col()
        .size(w, h)
        .child(title)
        .child(scroll(key, body, w, h - 80.))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_date_falls_back_to_release_and_omits_digest_details() {
        let mut data = json!({"versions":[
            {"id":"latest","matchedReleaseTag":"v2.0","sizeBytes":12348030976_u64,
                "matchHint":"different","digestHint":"image","differsFromPublished":true},
            {"id":"v2.0","publishedAt":"2026-06-24T12:00:00Z"}
        ]});
        let entries = ordered(&data);
        assert_eq!(badge(entries[0]), "2.0");
        assert_eq!(status(entries[0]).0, "");
        assert_eq!(
            metadata(entries[0], &entries),
            "Released Jun 24, 2026 · 11.5 GB"
        );
        data["versions"][0]["updatedAt"] = "2026-06-25T12:44:56.141Z".into();
        let entries = ordered(&data);
        assert_eq!(
            metadata(entries[0], &entries),
            "Updated Jun 25, 2026 · 11.5 GB"
        );
    }
}
