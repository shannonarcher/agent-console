//! Resolve a launch before starting its worktree. Explicit invalid requests fail
//! instead of silently starting a different harness. Saved preferences can fall back.
use super::Manager;
use crate::engines::Registry;
use crate::protocol::{AgentChoice, EngineInfo, ThemeSettings};
use serde_json::Value;

fn known_engine(model: &str) -> Option<&'static str> {
    ["claude", "codex", "grok", "mock"].into_iter().find(|e| Registry::models(e).contains(&model))
}

// Unknown custom names are valid. omp also has a configurable provider catalog.
fn compatible(engine: &EngineInfo, model: &str) -> bool {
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
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    let preferred = preferences.iter().flatten().find_map(|(name, _)| available(name));
    let explicit = engine.trim();
    let selected = if !explicit.is_empty() {
        available(explicit).ok_or_else(|| format!("unknown or unavailable engine {explicit}"))?
    } else if let Some(name) = model.filter(|m| !preferred.is_some_and(|e| compatible(e, m))).and_then(known_engine) {
        available(name).ok_or_else(|| format!("unavailable engine {name}"))?
    } else {
        preferred.or_else(|| engines.iter().find(|e| e.available && e.name != "mock")).or_else(|| available("mock")).ok_or("no available engine")?
    };
    let model = match model {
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
                if self.theme.default_engine == name && compatible(&info, &self.theme.default_model) {
                    &self.theme.default_model
                } else {
                    &info.default_model
                }
            });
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
