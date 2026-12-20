use super::{Service, Surface, array, bounded, text};
use serde_json::{Value, json};
use std::{
    path::{Component, Path},
    rc::Rc,
};

const MAX_SELECTIONS: usize = 16;

pub(super) struct Selection {
    pub(super) path: String,
    label: String,
    kind: &'static str,
}

fn add(items: &mut Vec<Selection>, picked: &Value, folder: bool) -> &'static str {
    let marker = |value: &str| {
        if cfg!(windows) {
            value.to_lowercase()
        } else {
            value.to_owned()
        }
    };
    for value in array(picked) {
        if items.len() >= MAX_SELECTIONS {
            return "A0 Tag accepts up to 16 file or folder selections.";
        }
        let raw = text(value);
        let path = Path::new(raw);
        if !path.is_absolute()
            || raw.contains('\0')
            || path
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            continue;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let normalized = path.components().collect::<std::path::PathBuf>();
        let Some(resolved) = normalized.to_str() else {
            continue;
        };
        let key = marker(resolved);
        if items.iter().any(|entry| marker(&entry.path) == key) {
            continue;
        }
        items.push(Selection {
            path: resolved.to_owned(),
            label: bounded(name, 120),
            kind: if folder { "folder" } else { "file" },
        });
    }
    ""
}

impl Surface {
    pub(super) fn pick_attachments(self: &Rc<Self>, app: &Service, folder: bool) {
        let Some(composer) = &self.composer else {
            return;
        };
        self.close_menu(app);
        if composer.selecting.replace(true) {
            return;
        }
        let surface = self.clone();
        let svc = app.clone();
        app.spawn(async move{
            let Some(composer)=&surface.composer else{return};
            let request=json!({
                "owner":surface.id,
                "title":if folder{"Attach folder to Agent Zero"}else{"Attach files to Agent Zero"},
                "buttonLabel":if folder{"Attach folder"}else{"Attach"},
                "properties":if folder{json!(["openDirectory"])}else{json!(["openFile","multiSelections"])},
            });
            if svc.check_tag_lease(&composer.lease).is_err(){
                if !surface.closed.is_cancelled(){svc.dismiss_overlay();}
                return;
            }
            let result=tokio::select!{
                biased;
                _=surface.closed.cancelled()=>return,
                picked=svc.native("dialog",request)=>picked,
            };
            composer.selecting.set(false);
            if svc.check_tag_lease(&composer.lease).is_err(){svc.dismiss_overlay();return;}
            let mut attachments=composer.attachments.borrow_mut();
            let error=match result{
                Ok(data) if data["canceled"]==false=>add(&mut attachments,&data["filePaths"],folder),
                Ok(_)=>"",
                Err(_)=>"Could not select attachments.",
            };
            let items:Vec<_>=attachments.iter().map(|item|json!({"label":item.label,"kind":item.kind})).collect();
            surface.render(&svc,"attachments",json!({"items":items,"error":error}));
        });
    }
}
