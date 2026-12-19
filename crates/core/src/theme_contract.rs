//! Stable desktop theme-file contract. Keep the legacy defaults in the app's
//! v1 palette; this module translates explicit semantic tokens without GPUI.
//! Pi files are handled separately by the app and never acquire desktop keys.

use serde_json::{Map, Value};

pub const SCHEMA_VERSION: u64 = 1;
pub const PALETTE_VERSION: u64 = 1;
pub const SCENE_API_VERSION: u64 = 1;

/// Optional surface colors, before the palette applies glass and contrast.
/// Missing values keep the original v1 derivation, including for old themes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SurfaceOverrides {
    pub window: Option<u32>,
    pub panel: Option<u32>,
    pub card: Option<u32>,
    pub hover: Option<u32>,
    pub well: Option<u32>,
    pub popover: Option<u32>,
    pub screen: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ContractError {
    InvalidObject,
    UnsupportedVersion,
    InvalidBase,
    InvalidTokens,
}

fn version(object: &Map<String, Value>, key: &str, supported: u64) -> Result<(), ContractError> {
    match object.get(key) {
        None => Ok(()),
        Some(value) if value.as_u64() == Some(supported) => Ok(()),
        _ => Err(ContractError::UnsupportedVersion),
    }
}

fn hex(value: &Value) -> Option<u32> {
    let text = value.as_str()?.strip_prefix('#')?;
    if text.len() != 6 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(text, 16).ok()
}

fn object<'a>(
    root: &'a mut Map<String, Value>,
    key: &str,
) -> Result<&'a mut Map<String, Value>, ContractError> {
    root.entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or(ContractError::InvalidObject)
}

/// Translate native v1 tokens into the existing Pi-compatible roles. The
/// caller owns the temporary JSON; no migration rewrites the user's file.
/// Unknown token names are ignored so additive changes remain compatible.
/// An unsupported scene API disables just the scene, not the theme colors.
pub fn normalize_app_theme(value: &mut Value) -> Result<SurfaceOverrides, ContractError> {
    let root = value.as_object_mut().ok_or(ContractError::InvalidObject)?;
    version(root, "schemaVersion", SCHEMA_VERSION)?;
    version(root, "paletteVersion", PALETTE_VERSION)?;
    if let Some(scene_version) = root.get("sceneApiVersion") {
        let version = scene_version
            .as_u64()
            .filter(|version| *version > 0)
            .ok_or(ContractError::UnsupportedVersion)?;
        if version != SCENE_API_VERSION {
            root.remove("wallpaper");
            if let Some(background) = root.get_mut("background").and_then(Value::as_object_mut) {
                background.remove("scene");
                background.remove("sceneCode");
            }
        }
    }

    let mut surfaces = SurfaceOverrides::default();
    if !root.contains_key("tokens") && !root.contains_key("extends") {
        return Ok(surfaces);
    }
    if root.get("schemaVersion").and_then(Value::as_u64) != Some(SCHEMA_VERSION) {
        return Err(ContractError::UnsupportedVersion);
    }

    // Built-in base presets provide only missing base colors; explicit tokens
    // and existing legacy roles take precedence. No filesystem inheritance.
    if let Some(base) = root.get("extends") {
        let (bg, fg) = match base.as_str() {
            Some("default-dark") => ("#0e0e11", "#e6e6e6"),
            Some("default-light") => ("#ffffff", "#1f2328"),
            _ => return Err(ContractError::InvalidBase),
        };
        root.entry("bg".to_string()).or_insert_with(|| bg.into());
        root.entry("text".to_string()).or_insert_with(|| fg.into());
    }

    let Some(tokens) = root.get("tokens").cloned() else {
        return Ok(surfaces);
    };
    let tokens = tokens.as_object().ok_or(ContractError::InvalidTokens)?;
    for (key, value) in tokens {
        let role = match key.as_str() {
            "text.primary" => Some("text"),
            "text.secondary" => Some("muted"),
            "text.faint" => Some("dim"),
            "accent.primary" => Some("accent"),
            "accent.active" => Some("borderAccent"),
            "surface.raised" => Some("userMessageBg"),
            "border.strong" => Some("border"),
            "text.heading" => Some("toolTitle"),
            "status.success" => Some("success"),
            "status.warning" => Some("warning"),
            "status.danger" => Some("error"),
            "selection.background" => Some("selectedBg"),
            _ => None,
        };
        if let Some(role) = role {
            hex(value).ok_or(ContractError::InvalidTokens)?;
            object(root, "colors")?.insert(role.to_string(), value.clone());
            continue;
        }
        match key.as_str() {
            "surface.base" => {
                hex(value).ok_or(ContractError::InvalidTokens)?;
                object(root, "export")?.insert("pageBg".to_string(), value.clone());
            }
            "status.info" => {
                hex(value).ok_or(ContractError::InvalidTokens)?;
                object(root, "vars")?.insert("blue".to_string(), value.clone());
            }
            _ => {
                let slot = match key.as_str() {
                    "surface.window" => &mut surfaces.window,
                    "surface.panel" => &mut surfaces.panel,
                    "surface.card" => &mut surfaces.card,
                    "surface.hover" => &mut surfaces.hover,
                    "surface.well" => &mut surfaces.well,
                    "surface.popover" => &mut surfaces.popover,
                    "surface.screen" => &mut surfaces.screen,
                    _ => continue,
                };
                *slot = Some(hex(value).ok_or(ContractError::InvalidTokens)?);
            }
        }
    }
    Ok(surfaces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn legacy_document_is_untouched() {
        let original = json!({
            "name": "Old",
            "vars": {"bg": "#123456", "accent": 5},
            "colors": {"accent": "accent"},
            "background": {"scene": "rain.js"}
        });
        let mut value = original.clone();
        assert_eq!(
            normalize_app_theme(&mut value),
            Ok(SurfaceOverrides::default())
        );
        assert_eq!(value, original);
    }

    #[test]
    fn native_tokens_override_legacy_and_preserve_unknown_fields() {
        let mut value = json!({
            "name": "Native", "schemaVersion": 1, "extends": "default-light",
            "colors": {"accent": "#000000"},
            "tokens": {
                "accent.primary": "#aabbcc", "surface.panel": "#123456",
                "surface.base": "#eeeeee", "future.token": {"any": 1}
            },
            "futureField": true
        });
        let overrides = normalize_app_theme(&mut value).unwrap();
        assert_eq!(overrides.panel, Some(0x123456));
        assert_eq!(overrides.card, None);
        assert_eq!(value["colors"]["accent"], "#aabbcc");
        assert_eq!(value["export"]["pageBg"], "#eeeeee");
        assert_eq!(value["text"], "#1f2328");
        assert_eq!(value["futureField"], true);
    }

    #[test]
    fn bad_versions_and_known_tokens_are_rejected() {
        for mut value in [
            json!({"schemaVersion": 2}),
            json!({"paletteVersion": 0}),
            json!({"schemaVersion": "1"}),
            json!({"schemaVersion": 1, "tokens": {"surface.base": "invalid"}}),
            json!({"schemaVersion": 1, "extends": "../outside"}),
            json!({"tokens": {"surface.panel": "#123456"}}),
        ] {
            assert!(normalize_app_theme(&mut value).is_err(), "{value}");
        }
    }

    #[test]
    fn unknown_scene_version_keeps_static_decorations() {
        let mut value = json!({
            "schemaVersion": 1, "sceneApiVersion": 2, "wallpaper": "old",
            "background": {"scene": "rain.js", "sceneCode": "code", "image": "art.png"}
        });
        normalize_app_theme(&mut value).unwrap();
        assert!(value.get("wallpaper").is_none());
        assert!(value["background"].get("scene").is_none());
        assert!(value["background"].get("sceneCode").is_none());
        assert_eq!(value["background"]["image"], "art.png");
    }
}
