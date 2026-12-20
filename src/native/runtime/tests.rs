use super::*;

#[test]
fn failed_local_setup_can_revisit_welcome_and_cancel_a_remote_draft() {
    let mut state = State {
        root: Some(Default::default()),
        ..State::default()
    };
    state.ui.data = json!({"stateLoaded":true,"onboarding":"local","runtime":{
        "state":"engine_stopped","mode":"wsl_engine","distro":"Work","platform":"win32",
        "action":"start","canProvision":true,"dockerFlavor":"docker_desktop",
        "detail":"Start the Agent Zero runtime in Work."
    }});
    assert_eq!(flow::kind(&state.ui.data["runtime"]), "windows_wsl");
    assert_eq!(
        flow::provision_label(&state.ui.data["runtime"]),
        Some("Continue")
    );
    changed(&mut state);
    let mut ui = rune::Runtime::new(
        state,
        |s, _| layers::overlay(s, MAIN, 800., 600.),
        (800., 600.),
        rune::Env::new(true, 1.),
    );
    ui.set_window_key(Some(MAIN));
    ui.frame(0.);
    ui.update(|s, _| {
        progress(
            s,
            &json!({"type":"runtime_setup","opId":"one","status":"running"}),
        );
        assert!(!can_choose(s));
    });
    ui.frame(0.1);
    assert!(ui.find("runtime-back").is_none());
    ui.update(|s, _| {
        progress(
            s,
            &json!({
                "type":"runtime_setup","opId":"one","status":"failed","error":"Setup failed"
            }),
        )
    });
    ui.frame(0.2);
    assert!(ui.find("runtime-back").is_some());
    assert!(
        ui.elements()
            .iter()
            .any(|item| item.text.as_deref() == Some("Start the Agent Zero runtime in Work."))
    );
    ui.click("runtime-details");
    ui.click("runtime-back");
    // Windows needs a successful deferral before leaving the setup sheet.
    // No worker is connected in this frame, so the first attempt must fail.
    assert!(ui.state.ui.notice.is_some());
    assert!(!ui.state.ui.runtime.pending);
    assert!(ui.find("runtime-back").is_some());
    assert!(ui.find("welcome-remote").is_none());
    ui.update(|s, _| s.smoke_pass = Some(Default::default()));
    ui.frame(0.3);
    ui.click("runtime-back");
    assert!(ui.find("welcome-remote").is_some());
    ui.click("welcome-remote");
    assert!(ui.find("inventory-url").is_some());
    ui.click("close-sheet");
    assert!(ui.find("welcome-local").is_some());
    ui.click("welcome-local");
    assert!(ui.find("runtime-provision").is_some());
    assert_eq!(ui.state.ui.data["onboarding"], "local");
}

#[test]
fn only_unfinished_empty_profiles_open_automatically() {
    let mut data = json!({"stateLoaded":true,"onboarding":"new"});
    let mut m = Model::default();
    assert!(automatic(&data, false));
    assert_eq!(stage(&data, &m), Stage::Welcome);
    data["onboarding"] = "local".into();
    assert!(automatic(&data, false));
    assert_eq!(stage(&data, &m), Stage::Setup);
    assert!(!automatic(&data, true));
    data["containers"] = json!([{"containerName":"a0-svc-retained__old"}]);
    assert!(automatic(&data, false));
    data["remoteInstances"] = json!([{"id":"fixture","url":"https://example.test"}]);
    assert!(!automatic(&data, false));
    data["remoteInstances"] = json!([]);
    data["containers"] = json!([{"containerId":"existing"}]);
    assert!(!automatic(&data, false));
    data["containers"] = json!([]);
    data["onboarding"] = "complete".into();
    assert!(!automatic(&data, false));
    data["onboarding"] = Value::Null;
    assert!(!automatic(&data, false));
    m.requested = true;
    data["dockerAvailable"] = true.into();
    assert_eq!(stage(&data, &m), Stage::Ready);
    assert!(!m.first(&data));
}

#[test]
fn aliases_and_unverified_endpoints_do_not_count_as_distinct_runtimes() {
    let mut data = json!({"runtime":{"runtimeCandidates":[
        {"id":"one","available":true,"daemonId":"same"},
        {"id":"alias","available":true,"daemonId":"same","isSelected":true},
        {"id":"unknown","available":true},
        {"id":"anything","available":false,"startable":true,"provider":"unknown","state":"engine_stopped"}
    ]}});
    assert!(endpoints(&data).is_empty());
    data["runtime"]["runtimeCandidates"][3]["provider"] = "docker_desktop".into();
    let choices = endpoints(&data);
    assert_eq!(choices.len(), 2);
    assert_eq!(selected(&choices, "").unwrap().id, "alias");
    assert!(selected(&choices, "anything").unwrap().startable);
}

#[test]
fn provisioning_uses_service_steps_and_never_supersedes_running_progress() {
    let mut data = json!({"stateLoaded":true,"onboarding":"local","runtime":{
        "platform":"darwin","mode":"colima","state":"not_provisioned",
        "action":"install","canProvision":true,"setupActionLabel":"Setup Agent Zero"
    }});
    let runtime = &data["runtime"];
    assert_eq!(flow::provision_label(runtime), Some("Continue"));
    let steps = flow::steps(runtime, &Value::Null);
    assert_eq!(steps[1]["id"], "prepare_client");
    let event = json!({"type":"runtime_setup","status":"running",
        "steps":[{"id":"download_components","label":"Downloading","status":"running"}]});
    assert_eq!(flow::steps(runtime, &event), event["steps"]);
    let mut m = Model {
        progress: event,
        ..Model::default()
    };
    data["dockerAvailable"] = true.into();
    assert_eq!(stage(&data, &m), Stage::Setup);
    m.progress["status"] = "completed".into();
    assert_eq!(stage(&data, &m), Stage::Ready);
}

#[test]
fn manual_recovery_never_provisions_or_opens_arbitrary_links() {
    let mut runtime = json!({"state":"manual_install","action":"install","canProvision":true,
        "manualUrl":"https://docs.docker.com.example.test/engine/install/ubuntu/"});
    assert!(flow::provision_label(&runtime).is_none());
    assert!(flow::guide(&runtime).is_none());
    runtime["manualUrl"] = "https://learn.microsoft.com/windows/wsl/install-on-server".into();
    assert!(flow::guide(&runtime).is_some());
    runtime["state"] = "needs_relogin".into();
    assert!(flow::provision_label(&runtime).is_none());
    runtime = json!({"state":"engine_stopped","mode":"docker_desktop","canProvision":true,"action":"start"});
    assert_eq!(
        flow::provision_label(&runtime),
        Some("Start Docker Desktop")
    );
}
