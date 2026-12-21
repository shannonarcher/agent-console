//! Resolve a launch before starting its worktree. Explicit invalid requests fail
//! instead of silently starting a different harness. Saved preferences can fall back.
use super::Manager;
use crate::engines::Registry;
use crate::protocol::{AgentChoice, EngineInfo, ThemeSettings};
use serde_json::Value;

fn known_engine(model: &str) -> Option<&'static str> {
    ["claude", "codex", "grok", "mock"].into_iter().find(|e| Registry::models(e).contains(&model))
}

// Only a deliberate class can route a Google child. Never inspect a brief or prompt.
pub(super) fn child_model(engine: &str, args: &Value) -> Result<Option<String>, String> {
    let model = args.get("model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty()).map(String::from);
    if engine == "antigravity" && args.get("model").is_some() && model.is_none() {
        return Err("model must be a non-empty Antigravity identifier".into());
    }
    let Some(class) = args.get("task_class") else { return Ok(model) };
    if engine != "antigravity" {
        return Err("task_class requires explicit engine=antigravity".into());
    }
    let target = match class.as_str() {
        Some("architecture" | "diagnosis" | "review") => "gemini-helium-high",
        Some("feature" | "visual") => "gemini-4-neon-high",
        Some("regression" | "logs" | "evidence") => "gemini-4-carbon-medium",
        _ => return Err("unsupported Antigravity task_class".into()),
    };
    Ok(model.or_else(|| Some(target.into())))
}

// Unknown custom names are valid outside the native agy catalog.
fn compatible(engine: &EngineInfo, model: &str) -> bool {
    if engine.name == "antigravity" {
        return engine.available && !model.is_empty() && engine.models.iter().any(|m| m == model);
    }
    !model.is_empty() && (engine.models.iter().any(|m| m == model) || known_engine(model).is_none_or(|e| e == engine.name))
}

// Earlier settings could change the engine alone, leaving a model from the old
// engine (including serde's implicit Sonnet). Repair before sending the first
// hello, even when the old engine is disabled and absent from the UI catalog.
pub(super) fn repair_saved_pairs(theme: &mut ThemeSettings) {
    fn repair(name: &str, model: &mut String) {
        if !Registry::models(name).is_empty() && (model.trim().is_empty() || known_engine(model.trim()).is_some_and(|e| e != name)) {
            *model = Registry::default_model(name).into();
        }
    }
    repair(&theme.default_engine, &mut theme.default_model);
    if let Some(last) = &mut theme.last_agent {
        repair(&last.engine, &mut last.model);
    }
}

pub(super) fn resolve(
    engines: &[EngineInfo],
    theme: &ThemeSettings,
    parent: Option<(&str, &str)>,
    inherit: bool,
    engine: &str,
    model: Option<&str>,
) -> Result<AgentChoice, String> {
    let fixed = (theme.fixed_default == Some(true)).then_some((theme.default_engine.as_str(), theme.default_model.as_str()));
    let last = theme.last_agent.as_ref().map(|p| (p.engine.as_str(), p.model.as_str()));
    let preferences = if inherit { [parent, fixed, last] } else { [fixed, last, parent] };
    let available = |name: &str| engines.iter().find(|e| e.name == name && e.available);
    let explicit = engine.trim();
    let preference = preferences.iter().flatten().find(|(name, _)| *name == "antigravity" || available(name).is_some());
    let google = engines.iter().find(|e| e.name == "antigravity");
    if explicit == "antigravity" || (explicit.is_empty() && preference.is_some_and(|p| p.0 == "antigravity")) {
        let info = google.ok_or("Google Antigravity is disabled. Include antigravity in ENGINES.")?;
        if !info.available {
            return Err(format!("Google Antigravity unavailable: {}", info.note.as_deref().unwrap_or("check AGY_BIN and refresh models")));
        }
        let saved = preferences.iter().flatten().find(|p| p.0 == "antigravity").map(|p| p.1.trim());
        let id = model.map(str::trim).or(saved).unwrap_or(&info.default_model);
        if !compatible(info, id) {
            return Err(format!("Antigravity model '{id}' unavailable. Refresh agy models and choose an exact ID."));
        }
        return Ok(AgentChoice { engine: info.name.clone(), model: id.into() });
    }
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    let preferred = preference.and_then(|p| available(p.0));
    let selected = if !explicit.is_empty() {
        available(explicit).ok_or_else(|| {
            if explicit == "omp" {
                if engines.iter().any(|e| e.name == "omp") {
                    return "omp CLI not found. Install Oh My Pi or set OMP_BIN and restart the engine host.".to_string();
                }
                return "omp is disabled. Include omp in ENGINES and restart the engine host.".to_string();
            }
            format!("unknown or unavailable engine {explicit}")
        })?
    } else if let Some(name) = model.filter(|m| !preferred.is_some_and(|e| compatible(e, m))).and_then(known_engine) {
        available(name).ok_or_else(|| format!("unavailable engine {name}"))?
    } else {
        preferred.or_else(|| engines.iter().find(|e| e.available && e.name != "mock" && e.name != "antigravity")).or_else(|| available("mock")).ok_or("no available engine")?
    };
    let model = match model {
        Some(m) if google.is_some_and(|g| g.models.iter().any(|id| id == m)) && !selected.models.iter().any(|id| id == m) => {
            return Err(format!("model {m} requires engine=antigravity"));
        }
        Some(m) if !compatible(selected, m) => return Err(format!("model {m} does not belong to {}", selected.name)),
        Some(m) => m,
        None => preferences
            .into_iter()
            .flatten()
            .find(|(name, m)| *name == selected.name && compatible(selected, m.trim()))
            .map(|(_, m)| m.trim())
            .unwrap_or(&selected.default_model),
    };
    Ok(AgentChoice { engine: selected.name.clone(), model: model.into() })
}

impl Manager {
    pub(super) fn update_agent_defaults(&mut self, settings: &Value) -> Result<(), String> {
        let engine = settings.get("default_engine").and_then(Value::as_str);
        let model = settings.get("default_model").and_then(Value::as_str).map(str::trim).filter(|m| !m.is_empty());
        if engine.is_some() || model.is_some() {
            let name = engine.unwrap_or(&self.theme.default_engine);
            let info = self.registry.infos().into_iter().find(|e| e.name == name).ok_or_else(|| format!("unknown engine {name}"))?;
            let saved = model.unwrap_or_else(|| {
                if self.theme.default_engine == name && (name == "antigravity" || compatible(&info, &self.theme.default_model)) {
                    &self.theme.default_model
                } else {
                    &info.default_model
                }
            });
            if name == "antigravity" && settings.get("default_model").is_some() && model.is_none() {
                return Err("Choose an exact Antigravity model ID".into());
            }
            if !compatible(&info, saved) {
                return Err(format!("model {saved} does not belong to {name}"));
            }
            self.theme.default_model = saved.to_string();
            self.theme.default_engine = info.name;
            self.theme.fixed_default = Some(true);
        }
        if let Some(fixed) = settings.get("fixed_default").and_then(Value::as_bool) {
            self.theme.fixed_default = Some(fixed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(name: &str) -> EngineInfo {
        EngineInfo {
            name: name.into(),
            label: name.into(),
            available: true,
            default_model: Registry::default_model(name).into(),
            models: Registry::models(name).iter().copied().map(String::from).collect(),
            note: None,
            warning: None,
            settings: None,
        }
    }

    fn pair(engine: &str, model: &str) -> AgentChoice {
        AgentChoice { engine: engine.into(), model: model.into() }
    }

    #[test]
    fn delegate_prefers_saved_then_last_then_parent_and_child_inherits() {
        let engines = [engine("claude"), engine("codex")];
        let parent = Some(("codex", "custom"));
        let mut theme = ThemeSettings::default();
        let pick = |theme: &ThemeSettings, inherit| resolve(&engines, theme, parent, inherit, "", None).unwrap();
        assert_eq!(pick(&theme, false), pair("codex", "custom"));
        theme.last_agent = Some(pair("codex", "gpt-5.5"));
        assert_eq!(pick(&theme, false), pair("codex", "gpt-5.5"));
        theme.fixed_default = Some(true);
        assert_eq!(pick(&theme, false), pair("claude", "sonnet"));
        assert_eq!(pick(&theme, true), pair("codex", "custom"));
        let explicit = |e, m| resolve(&engines, &theme, parent, false, e, m);
        assert_eq!(explicit("codex", Some("my-model")).unwrap(), pair("codex", "my-model"));
        assert_eq!(explicit("", Some("gpt-5.5")).unwrap(), pair("codex", "gpt-5.5"));
        assert_eq!(explicit("codex", None).unwrap(), pair("codex", "gpt-5.5"));
        assert!(explicit("codex", Some("opus")).is_err());
    }

    fn google() -> EngineInfo {
        EngineInfo {
            default_model: "gemini-4-neon-high".into(),
            models: ["gemini-helium-high", "gemini-4-neon-high", "gemini-4-carbon-medium", "gemini-4-hydrogen-xhigh"]
                .into_iter().map(String::from).collect(),
            ..engine("antigravity")
        }
    }

    #[test]
    fn deliberate_classes_only_and_explicit_model_wins() {
        use serde_json::json;
        for (expected, classes) in [
            ("gemini-helium-high", &["architecture", "diagnosis", "review"][..]),
            ("gemini-4-neon-high", &["feature", "visual"][..]),
            ("gemini-4-carbon-medium", &["regression", "logs", "evidence"][..]),
        ] {
            for class in classes {
                let mut args = json!({"task_class": class});
                assert_eq!(child_model("antigravity", &args).unwrap().as_deref(), Some(expected));
                assert!(child_model("codex", &args).is_err());
                assert!(child_model("", &args).is_err());
                args["model"] = json!("gemini-4-hydrogen-xhigh");
                assert_eq!(child_model("antigravity", &args).unwrap().as_deref(), Some("gemini-4-hydrogen-xhigh"));
            }
        }
        assert!(child_model("antigravity", &json!({"task_class": "unknown"})).is_err());
        assert!(child_model("antigravity", &json!({"task_class": "review", "model": " "})).is_err());
        assert_eq!(child_model("codex", &json!({"brief": "review logs", "prompt": "diagnosis"})).unwrap(), None);
    }

    #[test]
    fn mixed_children_respect_explicit_engines_and_live_catalog() {
        let mut engines = [engine("codex"), google()];
        let theme = ThemeSettings { fixed_default: Some(true), default_engine: "codex".into(), default_model: "gpt-6.3-astra".into(), ..ThemeSettings::default() };
        for inherit in [false, true] {
            let parent = Some(("antigravity", "gemini-helium-high"));
            let pick = |e: &str, m: Option<&str>| resolve(&engines, &theme, parent, inherit, e, m);
            assert_eq!(pick("", None).unwrap(), if inherit { pair("antigravity", "gemini-helium-high") } else { pair("codex", "gpt-6.3-astra") });
            assert_eq!(pick("codex", None).unwrap(), pair("codex", "gpt-6.3-astra"));
            assert_eq!(pick("antigravity", Some("gemini-4-carbon-medium")).unwrap(), pair("antigravity", "gemini-4-carbon-medium"));
            assert!(pick("codex", Some("gemini-4-carbon-medium")).is_err());
            assert!(pick("antigravity", Some("missing")).is_err());
            assert!(pick("antigravity", Some("gpt-6.3-astra")).is_err());
        }
        let parent = Some(("codex", "gpt-6.3-astra"));
        assert_eq!(resolve(&engines, &theme, parent, true, "antigravity", None).unwrap(), pair("antigravity", "gemini-4-neon-high"));
        engines[1].models.remove(0);
        let stale = Some(("antigravity", "gemini-helium-high"));
        assert!(resolve(&engines, &theme, stale, true, "", None).is_err());
        engines[1].models.clear();
        assert!(resolve(&engines, &theme, parent, true, "antigravity", None).is_err());
        engines[1].available = false;
        assert!(resolve(&engines, &theme, stale, true, "", None).is_err());
        assert!(resolve(&engines, &theme, stale, true, "codex", None).is_ok());
    }

    #[test]
    fn repair_legacy_engine_only_settings_without_losing_custom_models() {
        let mut theme: ThemeSettings = serde_json::from_str(r#"{"default_engine":"codex"}"#).unwrap();
        theme.last_agent = Some(pair("codex", "my-model"));
        repair_saved_pairs(&mut theme);
        assert_eq!(theme.default_model, Registry::default_model("codex"));
        assert_eq!(theme.last_agent.unwrap().model, "my-model");
    }

    #[test]
    fn unavailable_or_incompatible_preferences_do_not_cross_engines() {
        let mut engines = [engine("mock"), engine("claude"), engine("codex")];
        engines[1].available = false;
        let theme = ThemeSettings { fixed_default: Some(true), last_agent: Some(pair("codex", "sonnet")), ..ThemeSettings::default() };
        let pick = |e| resolve(&engines, &theme, None, false, e, None);
        assert_eq!(pick("").unwrap(), pair("codex", Registry::default_model("codex")));
        assert!(pick("claude").is_err());
        assert_eq!(pick("mock").unwrap(), pair("mock", "mock-1"));
    }
}
