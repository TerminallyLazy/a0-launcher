use super::*;
use crate::service::code;

#[test]
fn activation_keeps_explicit_local_tags_and_custom_numbers_are_repo_specific() {
    let local = activation_image(DEFAULT_REPO, "latest", "agent0ai/agent-zero:2.0").unwrap();
    assert_eq!(local["imageRef"], "agent0ai/agent-zero:2.0");
    let custom_backend = custom(&json!({"image":"agent0ai/agent-zero:2.0"})).unwrap();
    assert_eq!(custom_backend["imageRef"], "agent0ai/agent-zero:v2.0");
    let registry = custom(&json!({"image":"LOCALHOST:5000/org/app:2.0","pull":false})).unwrap();
    assert_eq!(registry["imageRepo"], "localhost:5000/org/app");
    assert_eq!(registry["tag"], "2.0");
    assert_eq!(registry["pull"], false);
    assert_eq!(registry["portMappings"][0]["key"], "80/tcp");
    let explicit = custom(&json!({"image":"org/app:embedded","tag":"explicit"})).unwrap();
    assert_eq!(explicit["imageRef"], "org/app:explicit");
}

#[test]
fn activation_does_not_grant_host_access_or_store_credentials_by_default() {
    let input = json!({"instanceName":" 🥨 Agent Zero!","rememberCredentials":true,
       "credentials":{"username":"  local  user \t","password":"  a\nb   "},
       "mountsText":"vol:/a0/usr:rw","HostConfig":{"Privileged":true}});
    let options = activation(&input).unwrap();
    assert_eq!(options["instanceName"], "Agent-Zero");
    assert!(options["hostAccess"].is_null() && options["portMappings"].is_null());
    assert!(options.get("binds").is_none() && options.get("HostConfig").is_none());
    assert_eq!(
        options["credentials"],
        json!({"username":"local user","password":"  a b   ","remember":false})
    );
    let options = activation(
        &json!({"hostAccess":{"configured":true,"masterEnabled":false,
        "scopes":{"files":false,"code_execution":true}},"credentials":{"remember":true}}),
    )
    .unwrap();
    assert_eq!(options["hostAccess"]["masterEnabled"], false);
    assert_eq!(options["hostAccess"]["scopes"]["code_execution"], false);
    assert_eq!(options["credentials"]["remember"], true);
    let (a, b) = options["instanceName"]
        .as_str()
        .unwrap()
        .split_once('-')
        .unwrap();
    assert!(ADJECTIVES.contains(&a) && NAMES.contains(&b));
}

#[test]
fn developer_options_are_parsed_and_invalid_input_is_never_echoed() {
    let input = json!({"image":"dev/run","envText":"# ignored\n K =x=y\n_EMPTY=",
        "mountsText":"dev.data:/data\n /tmp/test:/input:ro"});
    let opts = custom(&input).unwrap();
    assert_eq!(opts["env"], json!(["K=x=y", "_EMPTY="]));
    assert_eq!(
        opts["binds"],
        json!(["dev.data:/data:rw", "/tmp/test:/input:ro"])
    );
    for (field, bad, expected) in [
        ("envText", "private", "INVALID_ENV_VARS"),
        ("envText", "NAME=private\nNAME=private", "INVALID_ENV_VARS"),
        ("envText", "NAME=private\0x", "INVALID_ENV_VARS"),
        ("mountsText", "private:/data:w", "INVALID_MOUNTS"),
        ("mountsText", "/tmp/../private:/data", "INVALID_MOUNTS"),
        ("image", "https://example/private", "INVALID_IMAGE"),
        ("image", "localhost:65536/private", "INVALID_IMAGE"),
        ("image", "private@sha256:123", "INVALID_IMAGE"),
        ("tag", "private 1", "INVALID_TAG"),
    ] {
        let mut data = input.clone();
        data[field] = bad.into();
        let err = custom(&data).unwrap_err();
        assert_eq!(code(&err), expected);
        assert!(!err.to_string().contains("private"));
    }
    assert!(env_vars(&"A=😀".repeat(1100)).is_err());
    assert!(mounts(&"vol:/data\n".repeat(33)).is_err());
}

#[tokio::test]
async fn dynamic_ports_are_distinct_and_explicit_before_creation() {
    let parsed = parse_ports("0:3000,55022:22 0:80/TCP").unwrap();
    assert_eq!(parse_ports("0x1f90:80").unwrap()[0]["hostPort"], 8080);
    let result = settle(
        &parsed,
        &json!({"hostIp":"0.0.0.0","reservedHostPorts":[8880]}),
    )
    .await
    .unwrap();
    let config = exposure(&result);
    let ports = &config["portBindings"];
    let a = first_port(ports, "80/tcp");
    let b = first_port(ports, "3000/tcp");
    assert_ne!(a, b);
    assert!(![0, 8880, 55022].contains(&a) && ![0, 8880, 55022].contains(&b));
    assert_eq!(first_port(ports, "22/tcp"), 55022);
    assert_eq!(ports["80/tcp"][0]["HostIp"], "0.0.0.0");
    assert_eq!(preferred_ui(&result)["hostPort"], a);
    assert_eq!(config["exposedPorts"]["22/tcp"], json!({}));
    let local = settle(&parsed, &Value::Null).await.unwrap();
    assert_eq!(local[0]["hostIp"], "127.0.0.1");
    for invalid in ["-1:80", "70000:21", "0:0", "0:80/udp", "1:80,2:80", "1:1:1"] {
        assert_eq!(
            code(&parse_ports(invalid).unwrap_err()),
            "INVALID_PORT_MAPPINGS"
        );
    }
}

#[tokio::test]
async fn replacement_uses_live_ports_or_falls_back_to_host_bindings() {
    let mut inspect = json!({"HostConfig":{"PortBindings":{
            "80/tcp":[{"HostIp":"127.0.0.1","HostPort":"32080"}],"53/udp":[],
            "22/tcp":[{"HostIp":"::1","HostPort":"2222"}],"443/other":[]}},
        "NetworkSettings":{"Ports":{"80/tcp":[{"HostPort":"32769"}],"22/tcp":null}}});
    let running = replacement_mappings(&inspect);
    assert_eq!(
        running,
        json!([{"key":"80/tcp","hostPort":32769,"hostIp":"127.0.0.1","containerPort":80}])
    );
    inspect["NetworkSettings"] = Value::Null;
    let requested = bindings(&replacement_mappings(&inspect));
    let ports = settle_bindings(&requested, &json!({})).await.unwrap();
    assert_eq!(first_port(&ports, "80/tcp"), 32080);
    assert_eq!(ports["22/tcp"][0]["HostIp"], "::1");
    assert!(first_port(&ports, "53/udp") > 0);
    assert!(ports.get("443/other").is_none());
}
