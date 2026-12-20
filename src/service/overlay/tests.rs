use super::*;
use std::sync::mpsc::Receiver;
use tokio::{task::LocalSet, time::timeout};

#[test]
fn intents_are_bounded_and_surface_specific() {
    let parse = |url: &str| intent::parse(url, true);
    assert_eq!(
        parse("a0-tag-compose://submit?query=x+%E4%B8%AD&profile=agent0"),
        Some(Intent::Submit {
            query: "x 中".into(),
            profile: "agent0".into()
        })
    );
    for input in [
        "cancel?query=ignored",
        "microphone?extra=1",
        "attach-folder?path=/tmp",
        "submit?query=x&query=y&profile=agent0",
        "submit?query=x&profile=agent0&scope=window",
        "submit?query=x&profile=../agent0",
        "submit?query=%20&profile=agent0",
        "submit?query=x",
        "microphone:80",
        "ignored@microphone",
        "microphone/#fragment",
        "copy",
        "dismiss",
    ] {
        assert_eq!(parse(&format!("a0-tag-compose://{input}")), None, "{input}");
    }
    assert_eq!(
        parse(&format!(
            "a0-tag-compose://submit?query={}&profile=agent0",
            "中".repeat(2049)
        )),
        None
    );
    assert_eq!(
        intent::parse("a0-tag-overlay://copy?text=unknown", false),
        None
    );
    assert_eq!(
        intent::parse("a0-tag-overlay://copy", false),
        Some(Intent::Copy)
    );
    assert_eq!(intent::parse("a0-tag-overlay://dismiss", true), None);
}

async fn frame(frames: &Receiver<Value>, action: &str) -> Value {
    timeout(Duration::from_secs(2), async {
        loop {
            if let Ok(message) = frames.try_recv() {
                if message["action"] == action {
                    return message;
                }
                assert_ne!(message["action"], "tag.copy", "unexpected copy");
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing native {action}"))
}
fn reply(app: &Service, request: &Value, data: Value) {
    app.fixture_reply(request["id"].as_u64().unwrap(), data);
}
fn intent(app: &Service, id: &str, url: &str) {
    app.overlay_event("tag.intent", json!({"surface":id,"url":url}));
}

#[tokio::test(flavor = "current_thread")]
async fn result_ignores_outdated_windows_and_only_copies_the_private_value() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let mut app = Service::fixture(dir.path());
            let frames = app.fixture_frames();
            app.tag_result(json!({"message":"shown","copyText":"private"}));
            let open = frame(&frames, "tag.open").await;
            let id = text(&open["payload"]["id"]);
            intent(&app, id, "a0-tag-overlay://copy");
            assert!(frames.try_recv().is_err());
            reply(&app, &open, json!(true));
            app.overlay_event("document.ready", json!({"surface":id}));
            let render = frame(&frames, "tag.render").await;
            assert!(!render.to_string().contains("private"));
            intent(&app, "tag-unknown", "a0-tag-overlay://dismiss");
            intent(&app, id, "a0-tag-overlay://copy?text=foreign");
            assert!(frames.try_recv().is_err());
            intent(&app, id, "a0-tag-overlay://copy");
            assert_eq!(
                frame(&frames, "tag.copy").await["payload"]["text"],
                "private"
            );
            intent(&app, id, "a0-tag-overlay://dismiss");
            assert_eq!(frame(&frames, "tag.close").await["payload"]["id"], id);
            assert!(app.overlay.current.borrow().is_none());
        })
        .await;
}

async fn open_composer(
    app: &Service,
    frames: &Receiver<Value>,
) -> (String, tokio::task::JoinHandle<Result<Value>>) {
    let lease = app.tag_lease("remote:fixture");
    assert_eq!(lease["ready"], true);
    let service = app.clone();
    let result = tokio::task::spawn_local(async move {
        service
            .tag_composer(
                &lease,
                json!({"profiles":[{"key":"writer","label":"Writer"}],"profile":"missing"}),
            )
            .await
    });
    let open = frame(frames, "tag.open").await;
    let id = text(&open["payload"]["id"]).to_owned();
    assert_eq!(open["payload"]["interactive"], true);
    reply(app, &open, json!(true));
    app.overlay_event("document.ready", json!({"surface":id}));
    let render = frame(frames, "tag.render").await;
    assert_eq!(render["payload"]["data"]["selectedProfile"], "writer");
    assert_eq!(frame(frames, "window.focus").await["payload"]["id"], id);
    (id, result)
}
fn ready(path: &std::path::Path) -> (Service, Receiver<Value>) {
    let mut app = Service::fixture(path);
    let frames = app.fixture_frames();
    app.fixture_tab("tab", "remote:fixture");
    app.set_tab_host("tab",json!({
        "state":"connected",
        "config":{"configured":true,"masterEnabled":true,"scopes":{"computer_use":true}},
        "gateway":{"id":"demo","state":"connected","master_enabled":true,"scopes":{"computer_use":true},"features":["a0_tag_v1"]},
    }));
    (app, frames)
}
#[tokio::test(flavor = "current_thread")]
async fn composer_keeps_paths_private_and_waits_for_native_close() {
    LocalSet::new().run_until(async{
        let dir=tempfile::tempdir().unwrap();
        let (app,frames)=ready(dir.path());
        let (id,result)=open_composer(&app,&frames).await;
        intent(&app,&id,"a0-tag-compose://attachments-menu-open");
        assert_eq!(frame(&frames,"tag.resize").await["payload"]["expanded"],true);
        intent(&app,&id,"a0-tag-compose://attach-file");
        assert_eq!(frame(&frames,"tag.resize").await["payload"]["expanded"],false);
        let request=frame(&frames,"dialog").await;
        assert_eq!(request["payload"]["owner"],id);
        let selected=dir.path().join("example.pdf");
        reply(&app,&request,json!({"canceled":false,"filePaths":[selected,selected,"relative"]}));
        let render=frame(&frames,"tag.render").await;
        assert_eq!(render["payload"]["data"],json!({"items":[{"label":"example.pdf","kind":"file"}],"error":""}));
        intent(&app,&id,"a0-tag-compose://attach-folder");
        let request=frame(&frames,"dialog").await;
        reply(&app,&request,json!({"canceled":true,"filePaths":[dir.path()]}));
        assert_eq!(frame(&frames,"tag.render").await["payload"]["data"],render["payload"]["data"]);
        intent(&app,&id,"a0-tag-compose://submit?query=no&profile=another");
        assert!(frames.try_recv().is_err());
        intent(&app,&id,"a0-tag-compose://submit?query=Read+this&profile=writer");
        let close=frame(&frames,"tag.close").await;
        assert!(!result.is_finished());
        reply(&app,&close,json!(true));
        assert_eq!(result.await.unwrap().unwrap(),json!({"action":"submit","query":"Read this","profile":"writer","attachmentPaths":[selected]}));

        let (id,result)=open_composer(&app,&frames).await;
        intent(&app,&id,"a0-tag-compose://submit?query=Abort&profile=writer");
        reply(&app,&frame(&frames,"tag.close").await,json!(false));
        assert!(result.await.unwrap().unwrap().is_null());
    }).await;
}

#[tokio::test(flavor = "current_thread")]
async fn closing_during_whisper_setup_prevents_recording_after_a_late_reply() {
    LocalSet::new()
        .run_until(async {
            let dir = tempfile::tempdir().unwrap();
            let (app, frames) = ready(dir.path());
            let (id, result) = open_composer(&app, &frames).await;
            intent(&app, &id, "a0-tag-compose://microphone");
            let check = frame(&frames, "instance.command").await;
            assert_eq!(check["payload"]["id"], "tab");
            assert!(text(&check["payload"]["script"]).contains("/plugins/_whisper_stt/status"));
            let respond = || {
                reply(&app, &check, Value::Null);
                app.receive_event(
                    "instance.event",
                    json!({"id":"tab","type":"result","url":"http://127.0.0.1:12345/",
                "requestId":check["payload"]["requestId"],"failed":false,"value":{"enabled":true}}),
                );
            };
            #[cfg(target_os = "macos")]
            let prompt = {
                respond();
                let status = frame(&frames, "microphoneStatus").await;
                reply(&app, &status, json!("not-determined"));
                frame(&frames, "requestMicrophone").await
            };
            app.overlay_event("window.closed", json!(id));
            #[cfg(target_os = "macos")]
            reply(&app, &prompt, json!(true));
            #[cfg(not(target_os = "macos"))]
            respond();
            assert!(result.await.unwrap().unwrap().is_null());
            tokio::task::yield_now().await;
            assert!(frames.try_recv().is_err());
        })
        .await;
}
