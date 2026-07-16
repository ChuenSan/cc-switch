//! 渠道策略：anyrouter 识别与 transient 故障容错判定（选路/转发共用）

use crate::provider::Provider;

/// anyrouter 的两个已知接入域名：主站 + 阿里云函数计算备用端点。
/// 渠道名含 "anyrouter" 或 base_url 命中任一域名（含子域）即按 anyrouter 适配。
pub const ANYROUTER_KNOWN_HOSTS: &[&str] =
    &["anyrouter.top", "a-ocnfniawgw.cn-shanghai.fcapp.run"];

/// 轻量提取 base_url，供选路侧 anyrouter 主机启发式使用（无需完整 adapter）。
/// 覆盖 Claude / Gemini / Codex 常见字段；提取失败时返回空串（仅 name 启发式仍可命中）。
pub fn extract_provider_base_url_hint(provider: &Provider) -> String {
    let settings = &provider.settings_config;
    let trim = |s: &str| s.trim_end_matches('/').to_string();

    if let Some(env) = settings.get("env") {
        for key in [
            "ANTHROPIC_BASE_URL",
            "GOOGLE_GEMINI_BASE_URL",
            "OPENAI_BASE_URL",
        ] {
            if let Some(url) = env.get(key).and_then(|v| v.as_str()) {
                if !url.trim().is_empty() {
                    return trim(url);
                }
            }
        }
    }

    for key in ["base_url", "baseURL", "apiEndpoint"] {
        if let Some(url) = settings.get(key).and_then(|v| v.as_str()) {
            if !url.trim().is_empty() {
                return trim(url);
            }
        }
    }

    if let Some(config) = settings.get("config") {
        if let Some(url) = config.get("base_url").and_then(|v| v.as_str()) {
            if !url.trim().is_empty() {
                return trim(url);
            }
        }
        if let Some(config_str) = config.as_str() {
            for prefix in ["base_url = \"", "base_url = '"] {
                if let Some(start) = config_str.find(prefix) {
                    let rest = &config_str[start + prefix.len()..];
                    let end_char = if prefix.ends_with('"') { '"' } else { '\'' };
                    if let Some(end) = rest.find(end_char) {
                        let url = &rest[..end];
                        if !url.trim().is_empty() {
                            return trim(url);
                        }
                    }
                }
            }
        }
    }

    String::new()
}

pub fn is_anyrouter_channel(provider_name: &str, base_url: &str) -> bool {
    if provider_name.to_ascii_lowercase().contains("anyrouter") {
        return true;
    }
    let Some(host) = base_url
        .parse::<http::Uri>()
        .ok()
        .and_then(|uri| uri.host().map(|h| h.to_ascii_lowercase()))
    else {
        return false;
    };
    ANYROUTER_KNOWN_HOSTS
        .iter()
        .any(|known| host == *known || host.ends_with(&format!(".{known}")))
}

/// 真 anyrouter 或用户显式开启 `transientFailoverMode`。
/// `base_url` 由调用方提供：选路侧用轻量 hint，转发侧优先用 adapter 提取值。
pub fn is_transient_provider_with_base_url(provider: &Provider, base_url: &str) -> bool {
    is_anyrouter_channel(&provider.name, base_url)
        || provider
            .meta
            .as_ref()
            .and_then(|m| m.transient_failover_mode)
            .unwrap_or(false)
}

/// 选路侧便捷入口：内部用 hint 提取 base_url。
pub fn is_transient_provider(provider: &Provider) -> bool {
    let base_url = extract_provider_base_url_hint(provider);
    is_transient_provider_with_base_url(provider, &base_url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::ProviderMeta;
    use serde_json::json;

    #[test]
    fn anyrouter_channel_is_detected_by_name_or_known_hosts() {
        assert!(is_anyrouter_channel(
            "AnyRouter 主力",
            "https://example.com"
        ));
        assert!(is_anyrouter_channel("中转A", "https://anyrouter.top"));
        assert!(is_anyrouter_channel(
            "备用",
            "https://a-ocnfniawgw.cn-shanghai.fcapp.run/api"
        ));
        assert!(is_anyrouter_channel("x", "https://api.anyrouter.top/v1"));
        assert!(!is_anyrouter_channel("packy", "https://api.packycode.com"));
        assert!(!is_anyrouter_channel(
            "x",
            "https://fakeanyrouter.top.evil.com"
        ));
    }

    #[test]
    fn transient_provider_honors_meta_flag_and_anyrouter() {
        let mut p = Provider::with_id(
            "p".into(),
            "中转A".into(),
            json!({ "env": { "ANTHROPIC_BASE_URL": "https://relay.example.com" } }),
            None,
        );
        assert!(!is_transient_provider(&p));

        p.meta = Some(ProviderMeta {
            transient_failover_mode: Some(true),
            ..ProviderMeta::default()
        });
        assert!(is_transient_provider(&p));

        let anyrouter = Provider::with_id(
            "ar".into(),
            "AnyRouter".into(),
            json!({ "env": { "ANTHROPIC_BASE_URL": "https://example.com" } }),
            None,
        );
        assert!(is_transient_provider(&anyrouter));

        let by_host = Provider::with_id(
            "h".into(),
            "中转".into(),
            json!({ "env": { "ANTHROPIC_BASE_URL": "https://api.anyrouter.top" } }),
            None,
        );
        assert!(is_transient_provider(&by_host));
    }
}
