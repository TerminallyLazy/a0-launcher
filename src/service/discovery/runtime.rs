use super::{Service, error, normalize_assessment, public_error, ready, text, valid_id};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

fn candidates(env: &Value) -> &[Value] {
    env["runtimeCandidates"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn stopped_desktop(env: &Value) -> Option<usize> {
    let entries = candidates(env);
    let available = |item: &Value| item["available"] == true;
    let desktop = |item: &Value| item["provider"] == "docker_desktop";
    if entries.iter().any(|e| desktop(e) && available(e)) || !entries.iter().any(available) {
        return None;
    }
    entries
        .iter()
        .position(|e| desktop(e) && e["source"] == "known_socket")
        .or_else(|| entries.iter().position(desktop))
}

fn started_candidate<'a>(env: &'a Value, host: &str) -> Option<&'a Value> {
    candidates(env)
        .iter()
        .find(|item| item["available"] == true && item["dockerHost"] == host)
}

impl Service {
    pub(in crate::service) async fn assess_runtime(&self, env: &Value) -> Value {
        if env["dockerAvailable"] != true {
            let assessment = self.platform_assessment(false).await.unwrap_or_else(
                |e| json!({"state":"unsupported","detail":public_error(&e)["message"]}),
            );
            return normalize_assessment(&assessment, env);
        }
        let mut runtime = ready(env);
        if let Some(index) = stopped_desktop(env)
            && let Ok(assessment) = self.platform_assessment(true).await
            && assessment["state"] == "engine_stopped"
            && assessment["mode"] == "docker_desktop"
        {
            let stopped = &mut runtime["runtimeCandidates"][index];
            stopped["startable"] = true.into();
            stopped["state"] = "engine_stopped".into();
        }
        runtime
    }

    async fn save_runtime(&self, candidate: &Value) -> Result<Value> {
        let preference = json!({
            "id":candidate["id"],"dockerHost":candidate["dockerHost"],
            "label":candidate["label"],"provider":candidate["provider"]
        });
        let saved = self
            .store("writeRuntimeEndpointPreference", json!([preference]))
            .await?;
        self.reset_discovery();
        Ok(saved)
    }

    pub(in crate::service) async fn select_runtime_endpoint(
        &self,
        endpoint: &str,
    ) -> Result<Value> {
        let id = endpoint.trim();
        ensure!(
            valid_id(id),
            error("INVALID_RUNTIME_ENDPOINT", "Invalid runtime endpoint.")
        );
        let env = self.discover(true).await?;
        if let Some(candidate) = candidates(&env).iter().find(|item| item["id"] == id) {
            if candidate["available"] == true {
                let saved = self.save_runtime(candidate).await?;
                let _ = Box::pin(self.refresh_state(true)).await;
                return Ok(saved);
            }
            if candidate["provider"] == "docker_desktop" {
                // Runtime Setup rechecks Desktop installation and the actual
                // Desktop endpoint before committing a new preference.
                let options = json!({"targetRuntimeEndpointId":id,"mode":"docker_desktop"});
                return Box::pin(self.provision_runtime(&options)).await;
            }
        }
        Err(error(
            "RUNTIME_ENDPOINT_UNAVAILABLE",
            "Selected runtime is not available.",
        ))
    }

    pub(in crate::service) async fn remember_started_runtime(
        &self,
        endpoint: &Value,
        required: bool,
    ) -> Result<bool> {
        let result = async {
            let raw = text(&endpoint["dockerHost"]).trim();
            ensure!(
                !raw.is_empty(),
                error(
                    "RUNTIME_START_FAILED",
                    "The started runtime did not report an endpoint."
                )
            );
            let env = self.discover(true).await?;
            let candidate = started_candidate(&env, raw).ok_or_else(|| {
                error(
                    "RUNTIME_START_FAILED",
                    "The started runtime did not become reachable.",
                )
            })?;
            self.save_runtime(candidate).await?;
            Ok(true)
        }
        .await;
        if result.is_err() {
            self.reset_discovery();
            if !required {
                return Ok(false);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_available_exact_endpoint_can_replace_a_working_fallback() {
        let desktop = "unix:///home/demo/.docker/desktop/docker.sock";
        let mut env = json!({"runtimeCandidates":[
            {"provider":"docker_engine","dockerHost":"unix:///var/run/docker.sock","available":true},
            {"provider":"docker_desktop","dockerHost":"unix:///tmp/other.sock","source":"docker_context","available":false},
            {"provider":"docker_desktop","dockerHost":desktop,"source":"known_socket","available":false}
        ]});
        assert_eq!(stopped_desktop(&env), Some(2));
        assert!(started_candidate(&env, desktop).is_none());
        env["runtimeCandidates"][2]["available"] = true.into();
        assert_eq!(stopped_desktop(&env), None);
        assert_eq!(
            started_candidate(&env, desktop),
            Some(&env["runtimeCandidates"][2])
        );
    }
}
