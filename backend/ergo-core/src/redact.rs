//! Keeps secrets (passwords, tokens, API keys) out of the places a workflow's
//! settings are shown or shared: run history, exports and the Database page.
//!
//! Each node type knows its own secret settings and masks them through
//! [`crate::NodeExecutor::redact`]; the helpers here do the common work.
//! Template references such as `{{ steps.login.output.token }}` are not
//! secrets and are kept, so an exported workflow still works once its
//! literal secrets are filled in again.

use serde_json::Value;

/// What a masked secret shows as. ASCII, so it reads the same in a URL.
pub const MASK: &str = "****";

/// How a secret value is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Redaction {
    /// Replaced with [`MASK`], so it's clear something was there (run
    /// history, the Database page).
    Mask,
    /// Emptied, so an imported copy doesn't send a placeholder as a real
    /// token (exports).
    Blank,
}

impl Redaction {
    fn replacement(self) -> &'static str {
        match self {
            Redaction::Mask => MASK,
            Redaction::Blank => "",
        }
    }
}

fn is_template(s: &str) -> bool {
    s.contains("{{") || s.contains("{%")
}

/// Names that usually carry a secret: header, query, form and JSON keys.
pub fn sensitive_name(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    const PARTS: [&str; 12] = [
        "auth",
        "token",
        "secret",
        "password",
        "passwd",
        "apikey",
        "api-key",
        "api_key",
        "cookie",
        "session",
        "signature",
        "credential",
    ];
    matches!(n.as_str(), "key" | "sig" | "pass" | "pwd") || PARTS.iter().any(|p| n.contains(p))
}

/// Removes a secret string. Empty strings, non-strings and template
/// references are left alone. True when something was removed.
pub fn redact_value(value: &mut Value, how: Redaction) -> bool {
    match value {
        Value::String(s) if !s.is_empty() && !is_template(s) && s != how.replacement() => {
            *s = how.replacement().to_string();
            true
        }
        _ => false,
    }
}

/// `[{ key, value }]` lists from the editor (headers, query, form fields):
/// removes the values whose key looks secret.
pub fn redact_pairs(list: &mut Value, how: Redaction) -> bool {
    let mut changed = false;
    for pair in list.as_array_mut().into_iter().flatten() {
        let secret = pair["key"].as_str().is_some_and(sensitive_name);
        if secret && let Some(v) = pair.get_mut("value") {
            changed |= redact_value(v, how);
        }
    }
    changed
}

/// Walks a JSON document and removes the values of secret-looking keys,
/// e.g. `{"api_key": "…"}` in a request body.
pub fn redact_json_keys(value: &mut Value, how: Redaction) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            for (k, v) in map.iter_mut() {
                changed |= if sensitive_name(k) && v.is_string() {
                    redact_value(v, how)
                } else {
                    redact_json_keys(v, how)
                };
            }
            changed
        }
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |acc, v| redact_json_keys(v, how) | acc),
        _ => false,
    }
}

/// Removes the password in `scheme://user:password@host` and the values of
/// secret-looking query parameters. Works on the text, so the rest of the
/// URL (templates, encoding) is kept exactly as written. `None` when
/// nothing needed removing.
pub fn redact_url(url: &str, how: Redaction) -> Option<String> {
    let mut out = url.to_string();
    let mut changed = false;

    // user:password@ between "://" and the end of the authority.
    if let Some(start) = out.find("://").map(|i| i + 3) {
        let end = out[start..]
            .find(['/', '?', '#'])
            .map_or(out.len(), |i| start + i);
        if let Some(at) = out[start..end].rfind('@').map(|i| start + i)
            && let Some(colon) = out[start..at].find(':').map(|i| start + i)
        {
            let password = &out[colon + 1..at];
            if !password.is_empty() && !is_template(password) && password != how.replacement() {
                out.replace_range(colon + 1..at, how.replacement());
                changed = true;
            }
        }
    }

    // ?a=1&token=… up to any #fragment.
    if let Some(q) = out.find('?') {
        let end = out[q..].find('#').map_or(out.len(), |i| q + i);
        let rebuilt: Vec<String> = out[q + 1..end]
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((k, v))
                    if sensitive_name(&percent_decode(k))
                        && !v.is_empty()
                        && !is_template(v)
                        && v != how.replacement() =>
                {
                    changed = true;
                    format!("{k}={}", how.replacement())
                }
                _ => pair.to_string(),
            })
            .collect();
        out.replace_range(q + 1..end, &rebuilt.join("&"));
    }

    changed.then_some(out)
}

/// Enough decoding to recognise a parameter name such as `api%5Fkey`.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'%'),
                }
            }
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Removes a secret URL held in a JSON string.
pub fn redact_url_value(value: &mut Value, how: Redaction) -> bool {
    match value.as_str().and_then(|u| redact_url(u, how)) {
        Some(clean) => {
            *value = Value::String(clean);
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recognises_secret_names() {
        for n in [
            "Authorization",
            "X-Api-Key",
            "api_key",
            "access_token",
            "Cookie",
            "key",
            "client_secret",
            "X-Auth-Token",
        ] {
            assert!(sensitive_name(n), "{n}");
        }
        for n in ["Content-Type", "Accept", "q", "city", "keyword", "monkey"] {
            assert!(!sensitive_name(n), "{n}");
        }
    }

    #[test]
    fn masks_values_but_keeps_templates_and_empties() {
        let mut v = json!("hunter2");
        assert!(redact_value(&mut v, Redaction::Mask));
        assert_eq!(v, MASK);
        let mut v = json!("hunter2");
        assert!(redact_value(&mut v, Redaction::Blank));
        assert_eq!(v, "");
        let mut t = json!("{{ steps.login.output.json.token }}");
        assert!(!redact_value(&mut t, Redaction::Mask));
        let mut e = json!("");
        assert!(!redact_value(&mut e, Redaction::Mask));
        // Masking twice reports no change the second time.
        let mut m = json!(MASK);
        assert!(!redact_value(&mut m, Redaction::Mask));
    }

    #[test]
    fn masks_secret_pairs_only() {
        let mut list = json!([
            { "key": "Authorization", "value": "Bearer abc" },
            { "key": "Accept", "value": "application/json" },
        ]);
        assert!(redact_pairs(&mut list, Redaction::Mask));
        assert_eq!(list[0]["value"], MASK);
        assert_eq!(list[1]["value"], "application/json");
    }

    #[test]
    fn masks_secret_keys_in_json() {
        let mut body = json!({ "title": "hi", "auth": { "api_key": "abc", "n": 1 }, "list": [{ "password": "x" }] });
        assert!(redact_json_keys(&mut body, Redaction::Mask));
        assert_eq!(
            body,
            json!({ "title": "hi", "auth": { "api_key": MASK, "n": 1 }, "list": [{ "password": MASK }] })
        );
    }

    #[test]
    fn masks_url_passwords_and_secret_query_values() {
        assert_eq!(
            redact_url(
                "https://me:hunter2@api.example.com/v1?q=rain&appid=1&api_key=abc#top",
                Redaction::Mask
            )
            .as_deref(),
            Some("https://me:****@api.example.com/v1?q=rain&appid=1&api_key=****#top")
        );
        assert_eq!(
            redact_url("https://x.io/?Api%5FKey=abc", Redaction::Blank).as_deref(),
            Some("https://x.io/?Api%5FKey=")
        );
        // Nothing secret, templates and a bare user: left exactly as written.
        assert_eq!(
            redact_url("https://x.io/a?q={{ input.q }}", Redaction::Mask),
            None
        );
        assert_eq!(
            redact_url("https://x.io/?token={{ trigger.payload }}", Redaction::Mask),
            None
        );
        assert_eq!(redact_url("https://user@x.io/p@th", Redaction::Mask), None);
        assert_eq!(redact_url("not a url", Redaction::Mask), None);
    }
}
