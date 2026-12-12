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

fn named_service() -> serde_json::Value {
    serde_json::json!({
        "svc:files": {
            "TCP": {"443": {"HTTPS": true}},
            "Web": {"files.example.ts.net:443": {"Handlers": {"/": {"Proxy": TARGET}}}}
        }
    })
}

#[test]
fn keeps_the_node_url_when_a_named_service_also_exists() {
    let mut config = status();
    config["Services"] = named_service();
    assert_eq!(
        verified_https_url(&config.to_string(), TARGET).as_deref(),
        Some("https://studio.example.ts.net/")
    );
}

#[test]
fn does_not_use_a_named_service_in_place_of_a_node_route() {
    let config = serde_json::json!({"Services": named_service()});
    assert_eq!(verified_https_url(&config.to_string(), TARGET), None);
}

#[test]
fn does_not_verify_an_invalid_services_container() {
    let mut config = status();
    config["Services"] = serde_json::json!([]);
    assert_eq!(verified_https_url(&config.to_string(), TARGET), None);
}
