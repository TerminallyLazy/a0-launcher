use crate::{MAIN, State, TITLE, dashboard};
use rune::{Color, Cx, El, Image, ImageCache, Tx, Waker, col, el, row, text};
use serde_json::Value;

#[derive(Default)]
pub struct Splash {
    pub error: Option<String>,
    pub status: String,
    pub update: Value,
    logo: Option<Image>,
    wordmark: Option<Image>,
    images: Option<ImageCache>,
}

pub fn setup(s: &mut State, waker: Waker) {
    let images = s.splash.images.insert(ImageCache::new(waker));
    // Use the same artwork as the HTML header, including its two lines of lettering.
    // Cache a high-resolution raster once. Rune uses mips for narrower rails.
    s.splash.wordmark = Some(images.svg(
        &include_bytes!("../app/assets/a0-fullDark.svg")[..],
        236.,
        3.,
    ));
    s.splash.logo = Some(images.load(&include_bytes!("../shell/assets/icon.png")[..]));
}

fn button(label: &str, action: &'static str, primary: bool) -> El {
    let base = if primary { 0xebebeb } else { 0x2c2c2c };
    let hover = if primary { 0xffffff } else { 0x393939 };
    let color = if primary { 0x161616 } else { 0xeeeeee };
    row()
        .key(action)
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .h(36.)
        .px(18.)
        .center()
        .radius(6.)
        .fill(Color::srgb(base))
        .hover(Color::srgb(hover))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            if action == "quit" {
                tx.request_quit();
            } else {
                s.invoke_startup(action);
            }
        })
        .child(
            text(label.to_owned())
                .font(rune::tok::type_::BODY)
                .color(Color::srgb(color))
                .a11y_hidden(),
        )
}

fn splash(s: &Splash) -> El {
    let mut body = col()
        .key("startup")
        .w_full()
        .h_full()
        .center()
        .gap(16.)
        .fill(Color::srgb(0x131313));
    if let Some(logo) = &s.logo {
        body = body.child(el().size(78., 78.).pixels(logo.pixels()));
    }
    body = body.child(
        text(TITLE)
            .font(rune::tok::type_::TITLE)
            .color(Color::WHITE),
    );
    if let Some(message) = &s.error {
        return body
            .child(
                text(message.clone())
                    .font(rune::tok::type_::BODY)
                    .color(Color::srgb(0xffc5bd)),
            )
            .child(button("Close", "quit", true));
    }
    let status = s.update["state"].as_str().unwrap_or("");
    let message = match status {
        "checking" | "up-to-date" | "update-available" | "downloading" | "downloaded"
        | "installing" | "error" => s.update["message"].as_str().unwrap_or_default(),
        _ => &s.status,
    };
    if !message.is_empty() {
        body = body.child(
            text(message.to_owned())
                .font(rune::tok::type_::BODY)
                .color(Color::srgb(0xc8c8c8)),
        );
    }
    if status == "downloading"
        && let Some(value) = s.update["progress"].as_f64()
    {
        body = body.child(
            el().size(260., 4.)
                .radius(2.)
                .fill(Color::srgb(0x363636))
                .child(
                    el().size(260. * value.clamp(0., 1.) as f32, 4.)
                        .radius(2.)
                        .fill(Color::WHITE),
                ),
        );
    }
    if s.update["readyToContinue"] == true && status != "installing" {
        let mut actions = row().gap(10.).center().child(button(
            "Continue",
            "continue-after-launcher-update",
            false,
        ));
        if status == "update-available" {
            actions = actions.child(button("Download", "download-launcher-update", true));
        } else if status == "downloaded" {
            actions = actions.child(button(
                s.update["button"].as_str().unwrap_or("Install"),
                "install-launcher-update",
                true,
            ));
        } else if status == "error" {
            actions = actions.child(button("Try again", "check-launcher-update", true));
        }
        body = body.child(actions);
    }
    body
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let key = match cx.window_key() {
        None | Some(MAIN) => MAIN,
        // During reattachment the previous parent can render a final frame.
        // Never move the main document into this retiring secondary window.
        Some(window) => match s.document_key(window) {
            Some(key) => key,
            None => return el(),
        },
    }
    .to_string();
    let (w, h) = cx.window_size();
    let Some(doc) = s.documents.get(&key).filter(|_| s.root.is_some()) else {
        return splash(&s.splash);
    };
    let mut root = col()
        .key("shell")
        .w_full()
        .h_full()
        .fill(Color::srgb(0x131313));
    let rail_width = dashboard::width(s, &key, w);
    let mut header = 0.;
    if rail_width > 0.
        && let Some(snapshot) = &s.dashboard
    {
        root = root.child(dashboard::rail(
            snapshot,
            s.splash.wordmark.as_ref(),
            rail_width,
            h,
            cfg!(target_os = "macos")
                && !cx.system_reduced_transparency()
                && !cx.system_increased_contrast(),
        ));
        if let Some((bar, height)) =
            dashboard::toolbar(snapshot, rail_width, (w - rail_width).max(1.))
        {
            root = root.child(bar);
            header = height;
        }
    }
    root = root.child(
        doc.surface.element(
            el().key("launcher")
                .absolute(rail_width, header)
                .size((w - rail_width).max(1.), (h - header).max(1.)),
        ),
    );
    for (id, tab) in &s.instances {
        let origin = if tab.detached && key == *id && tab.visible {
            Some((0., 47.))
        } else if key == MAIN && !tab.detached {
            s.active
                .as_ref()
                .filter(|(k, _, _)| k == id)
                .map(|(_, x, y)| (*x, *y))
        } else {
            None
        };
        if let Some((x, y)) = origin.filter(|(x, y)| *x < w && *y < h) {
            root = root.child(
                tab.surface
                    .element(el().key(id.clone()).absolute(x, y).size(w - x, h - y)),
            );
        } else if (tab.pending.is_some() || tab.returning.is_some()) && key == MAIN {
            // Keep a mounted main-window slot while loading or returning
            // from another window, before the renderer sends tab bounds.
            root = root.child(
                tab.surface.element(
                    el().key(id.clone())
                        .absolute(0., h - 1.)
                        .size(1., 1.)
                        .inert(),
                ),
            );
        }
    }
    root
}
