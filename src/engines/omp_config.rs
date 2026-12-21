//! Model providers for the omp engine, and the files an omp agent runs with.
//!
//! A console model name is `<provider>/<model id>`, e.g. `vercel/anthropic/claude-sonnet-5.5`.
//! The provider part picks one of the providers below; the rest is that provider's model id.
//! A name whose first part is not a known provider goes to omp unchanged, so any provider
//! omp supports natively still works (with a key from the console's environment that the
//! env scrub keeps, see ENGINE_ENV_UNSET).
//!
//! Provider kinds:
//! - `openai`: an OpenAI-compatible endpoint. The console writes it into the agent's
//!   `models.yml` (`baseUrl`, `api: openai-completions`, `apiKey: <env var name>`, headers,
//!   models), and hands the key to omp in that env var.
//! - `omp`: one of omp's own providers (`omp_provider`, e.g. `vercel-ai-gateway`, `anthropic`).
//!   Nothing is written; the key, if any, is handed over in `key_env`.
//!
//! Built in: `vercel`, the Vercel AI Gateway (OpenAI-compatible, https://ai-gateway.vercel.sh/v1,
//! key `AI_GATEWAY_API_KEY`). More providers, or changes to a built-in one, go in
//! `state/omp/settings.json` under `providers` (same shape as `Provider`). The key for a provider
//! comes from Settings (stored in `state/omp/keys.json`, never sent to the browser) or else from
//! the console's environment variable `key_env`.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub const DEFAULT_MODEL: &str = "vercel/anthropic/claude-sonnet-5.5";
pub const GATEWAY_URL: &str = "https://ai-gateway.vercel.sh/v1";
pub const GATEWAY_KEY_ENV: &str = "AI_GATEWAY_API_KEY";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct ModelDef {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    Openai,
    Omp,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Provider {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: ProviderKind,
    /// `openai`: the endpoint, e.g. https://ai-gateway.vercel.sh/v1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// `openai`: omp's wire API (default `openai-completions`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    /// The environment variable the key is read from (console side) and handed to omp in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_env: Option<String>,
    /// `omp`: omp's provider id (default: `id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omp_provider: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub models: Vec<ModelDef>,
}

impl Provider {
    /// The provider id omp sees. Console `openai` providers get an `ac-` prefix so they can
    /// never replace one of omp's built-in providers of the same name.
    pub fn omp_id(&self) -> String {
        match self.kind {
            ProviderKind::Openai => format!("ac-{}", self.id),
            ProviderKind::Omp => self.omp_provider.clone().unwrap_or_else(|| self.id.clone()),
        }
    }
    pub fn needs_key(&self) -> bool {
        self.key_env.is_some()
    }
}

// Public language-model metadata only. Never accept provider URLs, credentials or
// headers from the catalog. A Settings override of "vercel" still wins in full.
const CATALOG: &str = "gateway-models.json";
static BUNDLED: std::sync::LazyLock<Vec<ModelDef>> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("gateway-models.json")).expect("bundled Gateway models")
});

fn gateway_models(bytes: &[u8]) -> Result<Vec<ModelDef>, &'static str> {
    let body: Value = serde_json::from_slice(bytes).map_err(|_| "Invalid Gateway response")?;
    let rows = body["data"].as_array().ok_or("Missing Gateway catalog")?;
    let mut models = BTreeMap::new();
    for row in rows.iter().filter(|r| r["type"] == "language") {
        let Some(id) = row["id"].as_str() else { continue };
        if id.len() > 160 || !id.contains('/') || id.split('/').any(|part| {
            matches!(part, "" | "." | "..") || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        }) {
            continue;
        }
        let limit = |k: &str| row[k].as_u64().filter(|n| *n > 0);
        models.insert(id, ModelDef {
            id: id.into(),
            name: row["name"].as_str().filter(|s| s.len() <= 160 && !s.chars().any(char::is_control)).map(String::from),
            reasoning: row["tags"].as_array().map(|tags| tags.iter().any(|t| t == "reasoning")),
            vision: row["tags"].as_array().map(|tags| tags.iter().any(|t| t == "vision")),
            context_window: limit("context_window"),
            max_tokens: limit("max_tokens"),
        });
    }
    if models.is_empty() {
        return Err("No language models in Gateway response");
    }
    Ok(models.into_values().collect())
}

/// Run off the manager thread. A failed refresh leaves the last good catalog intact.
pub async fn refresh_gateway(state_dir: &Path) -> Result<usize, &'static str> {
    let mut cmd = tokio::process::Command::new("curl");
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let output = cmd.args(["-q", "-fsS", "--max-time", "15", "--max-filesize", "8388608", "https://ai-gateway.vercel.sh/v1/models"])
        .kill_on_drop(true).output().await.map_err(|_| "Could not start curl")?;
    if !output.status.success() {
        return Err("Could not reach Vercel AI Gateway");
    }
    save_gateway(state_dir, &output.stdout)
}

fn save_gateway(state_dir: &Path, bytes: &[u8]) -> Result<usize, &'static str> {
    let models = gateway_models(bytes)?;
    let d = dir(state_dir);
    let tmp = d.join("gateway-models.json.tmp");
    let err = "Could not save Gateway catalog";
    std::fs::create_dir_all(&d).map_err(|_| err)?;
    std::fs::write(&tmp, serde_json::to_vec(&models).map_err(|_| err)?).map_err(|_| err)?;
    std::fs::rename(tmp, d.join(CATALOG)).map_err(|_| err)?;
    Ok(models.len())
}

/// The built-in providers: the Vercel AI Gateway.
fn builtin_providers(models: &[ModelDef]) -> Vec<Provider> {
    vec![Provider {
        id: "vercel".into(),
        label: "Vercel AI Gateway".into(),
        kind: ProviderKind::Openai,
        base_url: Some(GATEWAY_URL.into()),
        api: Some("openai-completions".into()),
        key_env: Some(GATEWAY_KEY_ENV.into()),
        omp_provider: None,
        headers: BTreeMap::new(),
        models: models.to_vec(),
    }]
}

/// What Settings saves for the omp engine (`state/omp/settings.json`).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct OmpSettings {
    /// The model new omp agents start on (default DEFAULT_MODEL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    /// More models for the pickers, as console model names (`vercel/xai/grok-4.7`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    /// More providers, or replacements for a built-in one (same id).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub providers: Vec<Provider>,
}

/// The omp engine's settings, providers and keys.
#[derive(Clone, Debug, Default)]
pub struct OmpConfig {
    pub settings: OmpSettings,
    catalog: Option<Vec<ModelDef>>,
    /// provider id -> key set in Settings.
    keys: BTreeMap<String, String>,
}

/// A console model name resolved for omp.
#[derive(Clone, Debug, PartialEq)]
pub struct Resolved {
    /// What `--model` gets: `<omp provider>/<model id>`.
    pub omp_model: String,
    pub provider: Option<Provider>,
    pub model_id: String,
}

pub fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("omp")
}

impl OmpConfig {
    pub fn load(state_dir: &Path) -> OmpConfig {
        let d = dir(state_dir);
        let settings = std::fs::read_to_string(d.join("settings.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let keys = std::fs::read_to_string(d.join("keys.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        let catalog = std::fs::read(d.join(CATALOG)).ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<ModelDef>>(&bytes).ok())
            .filter(|models| !models.is_empty());
        OmpConfig { settings, keys, catalog }
    }

    pub fn save(&self, state_dir: &Path) -> std::io::Result<()> {
        let d = dir(state_dir);
        std::fs::create_dir_all(&d)?;
        std::fs::write(d.join("settings.json"), serde_json::to_string_pretty(&self.settings).unwrap_or_default())?;
        let keys = d.join("keys.json");
        if self.keys.is_empty() {
            let _ = std::fs::remove_file(&keys);
        } else {
            std::fs::write(&keys, json!(self.keys).to_string())?;
            restrict(&keys);
        }
        Ok(())
    }

    /// Built-in providers, with the ones from Settings added or replacing them by id.
    pub fn providers(&self) -> Vec<Provider> {
        let mut out = builtin_providers(self.catalog.as_deref().unwrap_or(&BUNDLED));
        for p in &self.settings.providers {
            if p.id.is_empty() || p.id.contains('/') {
                continue;
            }
            match out.iter_mut().find(|o| o.id == p.id) {
                Some(o) => *o = p.clone(),
                None => out.push(p.clone()),
            }
        }
        out
    }

    pub fn provider(&self, id: &str) -> Option<Provider> {
        self.providers().into_iter().find(|p| p.id == id)
    }

    pub fn default_model(&self) -> String {
        self.settings.default_model.clone().filter(|m| !m.trim().is_empty()).unwrap_or_else(|| DEFAULT_MODEL.into())
    }

    /// Every model for the pickers: each provider's models, Settings' extra models, the default.
    pub fn model_names(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let mut seen = std::collections::HashSet::new();
        let mut add = |m: String| {
            if !m.is_empty() && seen.insert(m.clone()) {
                out.push(m);
            }
        };
        add(self.default_model());
        for p in self.providers() {
            for m in &p.models {
                add(format!("{}/{}", p.id, m.id));
            }
        }
        for m in &self.settings.models {
            add(m.trim().to_string());
        }
        out
    }

    pub fn resolve(&self, model: &str) -> Resolved {
        let model = model.trim();
        if let Some((pid, rest)) = model.split_once('/') {
            // Accept the native OMP prefix from MCP callers while preserving an
            // explicitly configured provider with that name.
            let pid = if pid == "vercel-ai-gateway" && !self.settings.providers.iter().any(|p| p.id == pid) {
                "vercel"
            } else {
                pid
            };
            if let Some(p) = self.provider(pid) {
                return Resolved { omp_model: format!("{}/{rest}", p.omp_id()), model_id: rest.to_string(), provider: Some(p) };
            }
        }
        Resolved { omp_model: model.to_string(), provider: None, model_id: model.to_string() }
    }

    /// Set (Some, non-empty) or remove (None or empty) the Settings key of a provider.
    pub fn set_key(&mut self, provider: &str, key: Option<&str>) {
        match key.map(str::trim).filter(|k| !k.is_empty()) {
            Some(k) => {
                self.keys.insert(provider.to_string(), k.to_string());
            }
            None => {
                self.keys.remove(provider);
            }
        }
    }

    pub fn has_settings_key(&self, provider: &str) -> bool {
        self.keys.contains_key(provider)
    }

    /// The key for a provider, and where it came from: Settings first, then the console's env.
    pub fn key(&self, p: &Provider, env: impl Fn(&str) -> Option<String>) -> Option<(String, &'static str)> {
        if let Some(k) = self.keys.get(&p.id) {
            return Some((k.clone(), "settings"));
        }
        let name = p.key_env.as_deref()?;
        env(name).filter(|v| !v.is_empty()).map(|v| (v, "env"))
    }

    /// Settings for the browser: never a key, only whether one is set and where.
    pub fn public_json(&self, env: impl Fn(&str) -> Option<String> + Copy) -> Value {
        let providers: Vec<Value> = self
            .providers()
            .iter()
            .map(|p| {
                let src = self.key(p, env).map(|(_, s)| s);
                json!({
                    "id": p.id,
                    "label": if p.label.is_empty() { p.id.clone() } else { p.label.clone() },
                    "kind": p.kind,
                    "base_url": p.base_url,
                    "key_env": p.key_env,
                    "key_set": src.is_some(),
                    "key_source": src,
                    "models": p.models.iter().map(|m| format!("{}/{}", p.id, m.id)).collect::<Vec<_>>(),
                })
            })
            .collect();
        json!({
            "gateway_catalog": !self.settings.providers.iter().any(|p| p.id == "vercel"),
            "default_model": self.default_model(),
            "models": self.settings.models,
            "providers": providers,
        })
    }

    /// Apply a Settings change: `default_model`, `models` (list or newline/comma text),
    /// `providers` (list of Provider), `key` + `provider` (set a key; "" or null removes it).
    pub fn apply(&mut self, v: &Value) -> Result<(), String> {
        if let Some(m) = v.get("default_model") {
            let m = m.as_str().unwrap_or("").trim().to_string();
            if m.chars().any(char::is_whitespace) {
                return Err("a model name has no spaces".into());
            }
            self.settings.default_model = (!m.is_empty()).then_some(m);
        }
        if let Some(ms) = v.get("models") {
            let list: Vec<String> = match ms {
                Value::Array(a) => a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).collect(),
                Value::String(s) => s.split(['\n', ',']).map(|s| s.trim().to_string()).collect(),
                _ => vec![],
            };
            let list: Vec<String> = list.into_iter().filter(|s| !s.is_empty()).collect();
            if let Some(bad) = list.iter().find(|m| m.chars().any(char::is_whitespace)) {
                return Err(format!("not a model name: {bad}"));
            }
            self.settings.models = list;
        }
        if let Some(ps) = v.get("providers") {
            let ps: Vec<Provider> = serde_json::from_value(ps.clone()).map_err(|e| format!("providers: {e}"))?;
            for p in &ps {
                if p.id.is_empty() || p.id.contains(['/', ' ']) {
                    return Err(format!("provider id {:?}: no slashes or spaces", p.id));
                }
                if p.kind == ProviderKind::Openai && p.base_url.as_deref().unwrap_or("").is_empty() {
                    return Err(format!("provider {}: an OpenAI-compatible provider needs base_url", p.id));
                }
                if let Some(e) = &p.key_env {
                    if !e.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || e.is_empty() {
                        return Err(format!("provider {}: key_env must be an environment variable name", p.id));
                    }
                }
            }
            self.settings.providers = ps;
        }
        if let Some(pid) = v.get("provider").and_then(|p| p.as_str()) {
            if v.get("key").is_some() {
                if self.provider(pid).is_none() {
                    return Err(format!("no provider {pid}"));
                }
                self.set_key(pid, v.get("key").and_then(|k| k.as_str()));
            }
        }
        Ok(())
    }

    /// The agent's `models.yml`: every `openai` provider (JSON, which YAML reads as is).
    pub fn models_yml(&self) -> String {
        let mut providers = serde_json::Map::new();
        for p in self.providers().into_iter().filter(|p| p.kind == ProviderKind::Openai) {
            let Some(base) = p.base_url.clone() else { continue };
            let mut models: Vec<Value> = p
                .models
                .iter()
                .map(|m| {
                    let mut def = json!({
                        "id": m.id,
                        "name": m.name.clone().unwrap_or_else(|| m.id.clone()),
                        "reasoning": m.reasoning.unwrap_or(true),
                        "contextWindow": m.context_window.unwrap_or(200_000),
                        "maxTokens": m.max_tokens.unwrap_or(32_000),
                    });
                    if m.vision == Some(true) { def["input"] = json!(["text", "image"]); }
                    def
                })
                .collect();
            // extra models of this provider from Settings, with generic limits
            for name in self.settings.models.iter().chain(std::iter::once(&self.default_model())) {
                if let Some(rest) = name.strip_prefix(&format!("{}/", p.id)) {
                    if !models.iter().any(|m| m["id"] == rest) {
                        models.push(json!({"id": rest, "name": rest, "reasoning": true, "contextWindow": 200_000, "maxTokens": 32_000}));
                    }
                }
            }
            let mut o = json!({
                "baseUrl": base,
                "api": p.api.clone().unwrap_or_else(|| "openai-completions".into()),
                "models": models,
            });
            match &p.key_env {
                Some(e) => o["apiKey"] = json!(e),
                // a local or open endpoint: omp skips models of a keyless provider otherwise
                None => o["auth"] = json!("none"),
            }
            if !p.headers.is_empty() {
                o["headers"] = json!(p.headers);
            }
            providers.insert(p.omp_id(), o);
        }
        json!({ "providers": providers }).to_string()
    }
}

/// The console MCP server for one agent (omp's `mcp.json`).
pub fn mcp_json(url: &str, token: &str, node: &str) -> String {
    json!({"mcpServers": {"console": {
        "type": "http",
        "url": url,
        "headers": {"Authorization": format!("Bearer {token}"), "X-Console-Node": node},
    }}})
    .to_string()
}

/// Built-in tools that write, run code or reach out. Each is set to `prompt`: in the agent's
/// own session (approval mode always-ask) that is what it does anyway, and every call becomes
/// an approval card in the console. omp's internal subagents (the `task` tool) run headless in
/// yolo mode, where a `prompt` policy rejects the call, so they can read and search but cannot
/// write or run anything behind the console's back.
pub const PROMPT_TOOLS: &[&str] = &[
    "bash", "edit", "write", "ast_edit", "eval", "debug", "github", "gitlab", "task", "lsp", "security_scan", "manage_skill", "browser",
    "computer", "image_gen", "tts", "vibe_spawn",
];

/// The console tools an omp agent can call (`mcp__console_<tool>`): also `prompt`, for the same
/// reason. The console allows its own read-only and own-subtree tools without a card.
pub fn policy_yml(console_tools: &[String]) -> String {
    let mut approval = serde_json::Map::new();
    for t in PROMPT_TOOLS {
        approval.insert((*t).to_string(), json!("prompt"));
    }
    for t in console_tools {
        approval.insert(format!("mcp__console_{t}"), json!("prompt"));
    }
    json!({
        "tools": { "approvalMode": "always-ask", "approval": approval },
        // a repository's own MCP servers are not loaded: only the console's
        // and the first prompt waits (up to 10 s) until the console's tools are registered
        "mcp": { "enableProjectConfig": false, "startupTimeoutMs": 10000 },
    })
    .to_string()
}

/// Map the console's effort onto omp's thinking levels.
pub fn thinking_level(effort: &str) -> Option<&'static str> {
    match effort.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => Some("off"),
        "minimal" => Some("minimal"),
        "low" => Some("low"),
        "medium" | "med" => Some("medium"),
        "high" => Some("high"),
        "xhigh" | "max" => Some("xhigh"),
        _ => None,
    }
}

#[cfg(unix)]
fn restrict(p: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
}
#[cfg(not(unix))]
fn restrict(_p: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn gateway_catalog_survives_bad_updates_and_respects_overrides() {
        let temp = tempfile::tempdir().unwrap();
        let d = temp.path();
        let cfg = OmpConfig::load(d);
        let names = cfg.model_names();
        for id in ["amazon/ergo-1.0", "google/gemini-4-neon", "google/gemini-4-neon-fast"] {
            assert!(names.contains(&format!("vercel/{id}")));
            assert_eq!(cfg.resolve(&format!("vercel/{id}")).omp_model, format!("ac-vercel/{id}"));
        }
        let data = br#"{"data":[{"id":"demo/one","type":"language","name":"One","context_window":8192,"max_tokens":512,"tags":["reasoning","vision"],"apiKey":"private"},
            {"id":"demo/two","type":"image"},{"id":"demo/../bad","type":"language"},{"id":"demo/bad\nline","type":"language"}]}"#;
        assert_eq!(save_gateway(d, data).unwrap(), 1);
        assert!(save_gateway(d, br#"{"data":[]}"#).is_err());
        assert!(save_gateway(d, b"broken").is_err());
        let mut cfg = OmpConfig::load(d);
        let yml: Value = serde_json::from_str(&cfg.models_yml()).unwrap();
        let model = &yml["providers"]["ac-vercel"]["models"][0];
        assert_eq!(model["id"], "demo/one");
        assert_eq!(model["contextWindow"], 8192);
        assert_eq!(model["maxTokens"], 512);
        assert_eq!(model["reasoning"], true);
        assert_eq!(model["input"], json!(["text","image"]));
        assert!(!cfg.models_yml().contains("private"));
        cfg.apply(&json!({"providers":[{"id":"vercel","base_url":"https://example.com","models":[{"id":"custom"}]}]})).unwrap();
        assert!(!cfg.model_names().contains(&"vercel/demo/one".into()));
        assert!(cfg.model_names().contains(&"vercel/custom".into()));
        assert_eq!(cfg.public_json(no_env)["gateway_catalog"], false);
    }

    #[test]
    fn resolves_models() {
        let c = OmpConfig::default();
        let r = c.resolve("vercel/anthropic/claude-opus-5.5");
        assert_eq!(r.omp_model, "ac-vercel/anthropic/claude-opus-5.5");
        assert_eq!(r.model_id, "anthropic/claude-opus-5.5");
        assert_eq!(r.provider.unwrap().key_env.as_deref(), Some(GATEWAY_KEY_ENV));
        // an unknown provider goes to omp unchanged (omp's own providers)
        let r = c.resolve("anthropic/claude-opus-5-5");
        assert_eq!(r.omp_model, "anthropic/claude-opus-5-5");
        assert!(r.provider.is_none());
        assert_eq!(c.default_model(), DEFAULT_MODEL);
        assert!(c.model_names().contains(&"vercel/openai/gpt-5.5".to_string()));
    }

    #[test]
    fn settings_add_providers_models_and_keys() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = OmpConfig::load(dir.path());
        c.apply(&json!({
            "default_model": "local/qwen3",
            "models": "vercel/xai/grok-4.7\n, vercel/openai/gpt-6.2-sol",
            "providers": [
                {"id": "local", "label": "LM Studio", "kind": "openai", "base_url": "http://127.0.0.1:1234/v1", "models": [{"id": "qwen3", "context_window": 32000}]},
                {"id": "omp-anthropic", "kind": "omp", "omp_provider": "anthropic", "key_env": "ANTHROPIC_API_KEY"}
            ]
        }))
        .unwrap();
        c.apply(&json!({"provider": "vercel", "key": "  sk-test  "})).unwrap();
        c.save(dir.path()).unwrap();
        let c = OmpConfig::load(dir.path());
        assert_eq!(c.default_model(), "local/qwen3");
        assert_eq!(c.resolve("local/qwen3").omp_model, "ac-local/qwen3");
        assert_eq!(c.resolve("omp-anthropic/claude-opus-5-5").omp_model, "anthropic/claude-opus-5-5");
        let v = c.provider("vercel").unwrap();
        assert_eq!(c.key(&v, no_env), Some(("sk-test".into(), "settings")));
        // the browser never sees a key
        let pubj = c.public_json(no_env).to_string();
        assert!(!pubj.contains("sk-test"), "{pubj}");
        assert!(pubj.contains("\"key_set\":true"));
        let yml: Value = serde_json::from_str(&c.models_yml()).unwrap();
        assert_eq!(yml["providers"]["ac-vercel"]["baseUrl"], GATEWAY_URL);
        assert_eq!(yml["providers"]["ac-vercel"]["apiKey"], GATEWAY_KEY_ENV);
        assert!(yml["providers"]["ac-vercel"]["models"].as_array().unwrap().iter().any(|m| m["id"] == "xai/grok-4.7"));
        assert_eq!(yml["providers"]["ac-local"]["models"][0]["contextWindow"], 32000);
        // a keyless endpoint says so, or omp skips its models
        assert_eq!(yml["providers"]["ac-local"]["auth"], "none");
        assert!(yml["providers"]["ac-vercel"].get("auth").is_none());
        assert!(yml["providers"].get("omp-anthropic").is_none() && yml["providers"].get("anthropic").is_none());
        // removing the key; then the environment variable is used
        let mut c = c;
        c.apply(&json!({"provider": "vercel", "key": ""})).unwrap();
        assert_eq!(c.key(&v, |n| (n == GATEWAY_KEY_ENV).then(|| "from-env".to_string())), Some(("from-env".into(), "env")));
        assert!(c.apply(&json!({"providers": [{"id": "x/y", "base_url": "http://a"}]})).is_err());
        assert!(c.apply(&json!({"providers": [{"id": "nourl"}]})).is_err());
        assert!(c.apply(&json!({"provider": "nope", "key": "k"})).is_err());
    }

    #[test]
    fn policy_prompts_for_writes_and_console_tools() {
        let v: Value = serde_json::from_str(&policy_yml(&["spawn_agent".into(), "list_agents".into()])).unwrap();
        assert_eq!(v["tools"]["approval"]["bash"], "prompt");
        assert_eq!(v["tools"]["approval"]["write"], "prompt");
        assert_eq!(v["tools"]["approval"]["mcp__console_spawn_agent"], "prompt");
        assert!(v["tools"]["approval"].get("read").is_none());
        assert_eq!(v["mcp"]["enableProjectConfig"], false);
        assert_eq!(thinking_level("high"), Some("high"));
        assert_eq!(thinking_level("max"), Some("xhigh"));
        assert_eq!(thinking_level(""), None);
    }
}
