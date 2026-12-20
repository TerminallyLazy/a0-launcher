use super::*;

#[test]
fn catalog_only_offers_backend_channels_and_downloaded_releases() {
    let data = json!({"versions":[
        {"id":"ready","availability":"available"},
        {"id":"latest","availability":"installed"},
        {"id":"v3","availability":"available"},
        {"id":"v2.0","availability":"available"},
        {"id":"v1.19","availability":"installing"},
        {"id":"v1.2","availability":"installed"},
        {"id":"v1.20","availability":"available","differsFromPublished":true},
        {"id":"testing","availability":"installed"},
        {"id":"other","availability":"installed","isBackendImage":false},
        {"id":"local","availability":"installed","category":"local_build"},
        {"id":"latest","availability":"installed"}
    ],"images":[{"tag":"unrelated","isBackendImage":false}]});
    let choices = catalog::choices(&data, Mode::Create);
    assert_eq!(
        choices
            .iter()
            .map(|(tag, _)| tag.as_str())
            .collect::<Vec<_>>(),
        ["latest", "ready", "v3", "v1.20", "v1.2", "local"]
    );
    let unavailable = json!({"versions":[{"id":"v3","availability":"available","installability":"not_yet_available"}]});
    assert!(!catalog::available(&unavailable));
}

#[test]
fn only_ready_completed_activations_navigate_once() {
    let mut event = json!({"type":"activate","status":"completed","opId":"new","uiReady":false});
    assert_eq!(ready_activation(&event, ""), None);
    event["uiReady"] = true.into();
    assert_eq!(ready_activation(&event, ""), Some("new"));
    assert_eq!(ready_activation(&event, "new"), None);
    event["type"] = "update".into();
    assert_eq!(ready_activation(&event, ""), None);
}

#[test]
fn shared_model_defaults_emit_one_key_per_provider_and_never_echo_conflicts() {
    assert!(models::environment(&Value::Null).unwrap().is_empty());
    let mut prefs = json!({"models":{
        "Main":{"provider":"openrouter","model":"m","apiKey":"first-fixture"},
        "Utility":{"apiKey":"first-fixture"},"Embedding":{"provider":"lm_studio","model":"e"}
    }});
    let env = models::environment(&prefs).unwrap();
    assert_eq!(
        env.iter()
            .filter(|(k, _)| k == "API_KEY_OPENROUTER")
            .count(),
        1
    );
    assert!(
        env.iter().any(
            |(k, v)| k == "A0_SET__model_config__embedding_model__provider" && v == "lm_studio"
        )
    );
    prefs["models"]["Utility"]["apiKey"] = "second-fixture".into();
    let error = models::validate(&prefs).unwrap_err();
    assert!(!error.contains("fixture"));
}
