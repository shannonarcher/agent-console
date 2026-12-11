//! Secret-looking strings (API keys, tokens, private keys) are masked before an event is
//! stored, so a key pasted into a chat is not kept verbatim in the transcript, the browser
//! or the history index (B33). The engine still gets the message as it was written.
use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

/// Common key formats. Each match keeps its first few characters, so you can still tell
/// which key it was.
static KEYS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"\b(?:",
        r"sk-ant-[A-Za-z0-9_-]{20,}",           // Anthropic
        r"|sk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{20,}", // OpenAI
        r"|xai-[A-Za-z0-9]{20,}",               // xAI
        r"|gh[pousr]_[A-Za-z0-9]{30,}",         // GitHub tokens
        r"|github_pat_[A-Za-z0-9_]{30,}",       // GitHub fine-grained
        r"|glpat-[A-Za-z0-9_-]{20,}",           // GitLab
        r"|xox[abposr]-[A-Za-z0-9-]{10,}",      // Slack
        r"|AKIA[0-9A-Z]{16}",                   // AWS access key id
        r"|AIza[0-9A-Za-z_-]{35}",              // Google API key
        r"|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}", // JWT
        r")"
    ))
    .unwrap()
});
static PEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-----BEGIN ([A-Z ]*)PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)").unwrap());

/// `s` with every secret-looking string masked (borrowed when there is none).
pub fn mask(s: &str) -> Cow<'_, str> {
    // cheap pre-check: most text has none of the markers
    if !["sk-", "xai-", "gh", "github_pat_", "glpat-", "xox", "AKIA", "AIza", "eyJ", "PRIVATE KEY"].iter().any(|m| s.contains(m)) {
        return Cow::Borrowed(s);
    }
    let s = PEM.replace_all(s, |c: &regex::Captures| format!("-----BEGIN {}PRIVATE KEY----- [redacted]", &c[1]));
    match KEYS.replace_all(&s, |c: &regex::Captures| {
        let k = &c[0];
        let keep: String = k.chars().take(if k.starts_with("sk-ant-") { 10 } else { 6 }).collect();
        format!("{keep}…[redacted]")
    }) {
        Cow::Borrowed(_) => s,
        Cow::Owned(o) => Cow::Owned(o),
    }
}

/// Masks every string in a JSON value in place.
pub fn mask_value(v: &mut Value) {
    match v {
        Value::String(s) => {
            if let Cow::Owned(m) = mask(s) {
                *s = m;
            }
        }
        Value::Array(a) => a.iter_mut().for_each(mask_value),
        Value::Object(o) => o.values_mut().for_each(mask_value),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_common_keys_and_leaves_text_alone() {
        let ant = format!("sk-ant-api03-{}", "a".repeat(40));
        let m = mask(&format!("my key is {ant} thanks")).into_owned();
        assert!(m.contains("sk-ant-api…[redacted]") && !m.contains(&"a".repeat(20)), "{m}");
        for k in [
            format!("sk-proj-{}", "B".repeat(40)),
            format!("ghp_{}", "c".repeat(36)),
            format!("github_pat_{}", "d".repeat(60)),
            format!("xoxb-{}", "1234567890-abc"),
            "AKIAIOSFODNN7EXAMPLE".to_string(),
            format!("AIza{}", "e".repeat(35)),
            format!("glpat-{}", "f".repeat(20)),
            format!("xai-{}", "g".repeat(40)),
        ] {
            let m = mask(&format!("x {k} y")).into_owned();
            assert!(m.contains("…[redacted]") && !m.contains(&k), "{k} -> {m}");
            assert!(m.starts_with("x ") && m.ends_with(" y"));
        }
        let pem = "-----BEGIN RSA PRIVATE KEY-----\nMIIEow\nabc\n-----END RSA PRIVATE KEY-----";
        assert_eq!(mask(pem), "-----BEGIN RSA PRIVATE KEY----- [redacted]");
        // ordinary text, short sk- words and git hashes stay as they are
        for s in ["ask-me later", "sk-short", "the task-runner", "commit 3f86b6e5f444ee817207242c1a892ba24bbb8770", "ghost town"] {
            assert!(matches!(mask(s), Cow::Borrowed(_)) || mask(s) == s, "{s}");
        }
        let mut v = serde_json::json!({"kind": "user", "text": format!("use {ant}"), "list": [format!("ghp_{}", "c".repeat(36))]});
        mask_value(&mut v);
        assert!(!v.to_string().contains(&"a".repeat(20)) && !v.to_string().contains(&"c".repeat(20)), "{v}");
    }
}
