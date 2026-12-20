//! The provider controls and the exact defaults sent to the worker are shared
//! between Settings and Create. Only Create compiles defaults into an environment.
use super::*;
use std::{collections::BTreeMap, rc::Rc};

struct Slot {
    name: &'static str,
    setting: &'static str,
    fallback: &'static str,
    example: &'static str,
}

const SLOTS: [Slot; 3] = [
    Slot {
        name: "Main",
        setting: "chat_model",
        fallback: "openrouter",
        example: "openai/gpt-5.6-terra",
    },
    Slot {
        name: "Utility",
        setting: "utility_model",
        fallback: "openrouter",
        example: "google/gemini-3.1-flash-lite-preview",
    },
    Slot {
        name: "Embedding",
        setting: "embedding_model",
        fallback: "huggingface",
        example: "sentence-transformers/all-MiniLM-L6-v2",
    },
];

// Keep display labels separate from the provider IDs used by Agent Zero.
const PROVIDERS: &[(&str, &str)] = &[
    ("a0_venice", "Agent Zero API"),
    ("openrouter", "OpenRouter"),
    ("anthropic", "Anthropic"),
    ("openai", "OpenAI"),
    ("google", "Google Gemini"),
    ("xai", "xAI"),
    ("groq", "Groq"),
    ("mistral", "Mistral"),
    ("deepseek", "DeepSeek"),
    ("moonshot", "Moonshot AI"),
    ("nebius", "Nebius Token Factory"),
    ("sambanova", "Sambanova"),
    ("venice", "Venice.ai"),
    ("zai", "Z.AI"),
    ("zai_coding", "Z.AI Coding"),
    ("github_copilot", "GitHub Copilot"),
    ("cometapi", "CometAPI"),
    ("ollama", "Ollama"),
    ("ollama_cloud", "Ollama Cloud"),
    ("lm_studio", "LM Studio"),
    ("llama_cpp", "llama.cpp"),
    ("omlx", "oMLX"),
    ("vllm", "vLLM"),
    ("huggingface", "Hugging Face"),
    ("azure", "OpenAI Azure"),
    ("bedrock", "AWS Bedrock"),
    ("other", "Other"),
];

const EMBEDDING: &[&str] = &[
    "huggingface",
    "openai",
    "openrouter",
    "google",
    "mistral",
    "a0_venice",
    "venice",
    "ollama",
    "lm_studio",
    "llama_cpp",
    "omlx",
    "vllm",
    "azure",
    "bedrock",
    "other",
];

fn providers(slot: &Slot, current: &str) -> Vec<(String, String)> {
    let mut choices: Vec<_> = PROVIDERS
        .iter()
        .filter(|(id, _)| slot.name != "Embedding" || EMBEDDING.contains(id))
        .map(|&(id, name)| (id.to_owned(), name.to_owned()))
        .collect();
    if slot.name == "Embedding" {
        choices.sort_by_key(|(id, _)| EMBEDDING.iter().position(|&p| p == id));
    }
    // A provider saved in another Launcher release may not be listed here.
    if !current.is_empty() && !choices.iter().any(|(id, _)| id == current) {
        choices.push((current.to_owned(), current.to_owned()));
    }
    choices
}

fn key_placeholder(provider: &str) -> String {
    let label = PROVIDERS
        .iter()
        .find(|(id, _)| *id == provider)
        .map(|(_, label)| *label)
        .unwrap_or(provider);
    match label {
        "Other" | "" => "Provider API key".to_owned(),
        label if label.ends_with(" API") => format!("{label} key"),
        label => format!("{label} API key"),
    }
}

pub(crate) fn normalized(defaults: &Value) -> Value {
    crate::service::instance_defaults(defaults)
}

pub(crate) fn controls(
    s: &State,
    key: &str,
    defaults: &Value,
    w: f32,
    on_change: impl Fn(&mut State, &str, &str, String) + 'static,
) -> El {
    let mut body = col().w_full().gap(14.);
    let on_change = Rc::new(on_change);
    for slot in SLOTS {
        let name = slot.name;
        let item = &defaults["models"][name];
        let provider = txt(&item["provider"]);
        let change = |field: &'static str| {
            let handler = Rc::clone(&on_change);
            move |s: &mut State, value: String| handler(s, name, field, value)
        };
        let picker = select(
            format!("{key}-{name}-provider"),
            provider,
            providers(&slot, provider),
            true,
            change("provider"),
        )
        .label(format!("{name} provider"));
        let model = field(
            s,
            format!("{key}-{name}-model"),
            txt(&item["model"]),
            slot.example,
            false,
            change("model"),
        )
        .label(format!("{name} model"));
        let credential = field(
            s,
            format!("{key}-{name}-key"),
            txt(&item["apiKey"]),
            &key_placeholder(provider),
            true,
            change("apiKey"),
        )
        .label(format!("{name} API key"));
        let inputs = if w < 425. {
            col()
                .w_full()
                .gap(7.)
                .child(picker)
                .child(model)
                .child(credential)
        } else if w < 740. {
            let provider_width = (w * 0.36).clamp(154., 212.);
            col()
                .w_full()
                .gap(7.)
                .child(
                    row()
                        .w_full()
                        .gap(8.)
                        .child(picker.w(provider_width))
                        .child(model.w(w - provider_width - 8.)),
                )
                .child(credential)
        } else {
            let available = w - 226.;
            row()
                .w_full()
                .gap(8.)
                .child(picker.w(210.))
                .child(model.w(available * 0.53))
                .child(credential.w(available * 0.47))
        };
        body = body.child(
            col()
                .w_full()
                .gap(7.)
                .child(label(name, 13., 600., WHITE))
                .child(inputs),
        );
    }
    body
}

fn key_name(provider: &str) -> Result<String, String> {
    let suffix = provider
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_")
        .to_ascii_uppercase();
    if suffix.is_empty() {
        return Err("Choose the provider for this API key.".to_owned());
    }
    Ok(format!("API_KEY_{suffix}"))
}

pub(crate) fn validate(defaults: &Value) -> Result<(), String> {
    environment(defaults).map(drop)
}

pub(super) fn environment(defaults: &Value) -> Result<Vec<(String, String)>, String> {
    let values = normalized(defaults);
    let mut env = Vec::new();
    let mut keys = BTreeMap::new();
    for slot in SLOTS {
        let item = &values["models"][slot.name];
        let provider = txt(&item["provider"]);
        let model = txt(&item["model"]);
        let key = txt(&item["apiKey"]);
        // Never silently truncate a secret or provider on the way to the profile.
        for (field, description) in [
            ("provider", "provider"),
            ("model", "model"),
            ("apiKey", "API key"),
        ] {
            let original = txt(&defaults["models"][slot.name][field]).trim();
            if !original.is_empty() && original != txt(&item[field]) {
                return Err(format!(
                    "Check the length and characters of the {} {description}.",
                    slot.name
                ));
            }
        }
        if provider != slot.fallback || !model.is_empty() || !key.is_empty() {
            env.push((
                format!("A0_SET__model_config__{}__provider", slot.setting),
                provider.to_owned(),
            ));
        }
        if !model.is_empty() {
            env.push((
                format!("A0_SET__model_config__{}__name", slot.setting),
                model.to_owned(),
            ));
        }
        if !key.is_empty() {
            let name = key_name(provider)?;
            if key.len() + name.len() + 1 > 4096 {
                return Err(format!("The {} API key is too long.", slot.name));
            }
            if let Some(previous) = keys.insert(name, key.to_owned())
                && previous != key
            {
                return Err(
                    "Use one API key per provider across all models, or choose separate providers."
                        .to_owned(),
                );
            }
        }
    }
    env.extend(keys);
    Ok(env)
}
