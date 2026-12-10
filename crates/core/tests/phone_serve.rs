use gentle_core::phone_serve::verified_https_url;

const TARGET: &str = "http://127.0.0.1:8765/test-prefix";

fn status() -> serde_json::Value {
    serde_json::json!({
        "TCP": {"443": {"HTTPS": true}},
        "Web": {"studio.example.ts.net:443": {"Handlers": {"/": {"Proxy": TARGET}}}}
    })
}

#[test]
fn returns_only_the_public_facing_private_https_url() {
    assert_eq!(
        verified_https_url(&status().to_string(), TARGET).as_deref(),
        Some("https://studio.example.ts.net/")
    );
}

#[test]
fn does_not_verify_funnel_or_foreground_overlays() {
    let mut funnel = status();
    funnel["AllowFunnel"] = serde_json::json!({"studio.example.ts.net:443": true});
    let mut foreground = status();
    foreground["Foreground"] = serde_json::json!({"session": funnel.clone()});
    for config in [funnel, foreground] {
        assert_eq!(verified_https_url(&config.to_string(), TARGET), None);
    }
}

#[test]
fn does_not_verify_a_stale_ambiguous_or_invalid_config() {
    let mut duplicate = status();
    duplicate["Web"]["other.example.ts.net:443"] =
        duplicate["Web"]["studio.example.ts.net:443"].clone();
    assert_eq!(verified_https_url(&duplicate.to_string(), TARGET), None);
    assert_eq!(
        verified_https_url(&status().to_string(), "http://127.0.0.1:8765/new-prefix"),
        None
    );
    assert_eq!(verified_https_url("not json", TARGET), None);
}
