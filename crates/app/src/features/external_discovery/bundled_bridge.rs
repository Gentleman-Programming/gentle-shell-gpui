//! The checked-in bridge source is embedded into every Desktop binary.
//! No Node, npm or Git build step is required to compile/package GPUI.
use sha2::{Digest as _, Sha256};

pub(super) const REVISION: &str = "0b3adf17f60e38d40832c4d203ae5d24afedf793";
pub(super) const UNIX_BOOTSTRAP: &str = "node -e 'const x=JSON.parse(require(\"node:fs\").readFileSync(0,\"utf8\")); try{new Function(\"require\",\"bundle\",x.script)(require,x.bundle)}catch(e){console.error(String(e));process.exitCode=process.exitCode||1}'";
pub(super) const WINDOWS_BOOTSTRAP: &str = r#"$ErrorActionPreference='Stop'; [Console]::InputEncoding=[Text.UTF8Encoding]::new($false); $x=ConvertFrom-Json -InputObject ([Console]::In.ReadToEnd()); $bundle=$x.bundle; & ([scriptblock]::Create($x.script))"#;

pub(super) fn windows_command() -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let bytes: Vec<u8> = WINDOWS_BOOTSTRAP.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!("powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {}", STANDARD.encode(bytes))
}

const FILES: &[(&str, &str)] = &[
    ("package.json", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/package.json"))),
    ("src/advanced.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/advanced.ts"))),
    ("src/bin.mjs", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/bin.mjs"))),
    ("src/chat.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/chat.ts"))),
    ("src/cli.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/cli.ts"))),
    ("src/control.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/control.ts"))),
    ("src/desktop-advanced.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/desktop-advanced.ts"))),
    ("src/desktop-prompt.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/desktop-prompt.ts"))),
    ("src/desktop-watch.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/desktop-watch.ts"))),
    ("src/desktop.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/desktop.ts"))),
    ("src/diagnostics.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/diagnostics.ts"))),
    ("src/index.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/index.ts"))),
    ("src/installation.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/installation.ts"))),
    ("src/interaction.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/interaction.ts"))),
    ("src/ipc-client.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/ipc-client.ts"))),
    ("src/ipc-server.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/ipc-server.ts"))),
    ("src/local-transport.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/local-transport.ts"))),
    ("src/pipe-security.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/pipe-security.ts"))),
    ("src/platform.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/platform.ts"))),
    ("src/protocol.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/protocol.ts"))),
    ("src/registry.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/registry.ts"))),
    ("src/relay.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/relay.ts"))),
    ("src/remote-ui.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/remote-ui.ts"))),
    ("src/session-management.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/session-management.ts"))),
    ("src/session.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/session.ts"))),
    ("src/shell-owner.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/shell-owner.ts"))),
    ("src/shell-questions.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/shell-questions.ts"))),
    ("src/socket-path.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/socket-path.ts"))),
    ("src/ssh.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/ssh.ts"))),
    ("src/transcript.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/transcript.ts"))),
    ("src/watch.ts", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/src/watch.ts"))),
];

pub(super) fn payload(windows: bool) -> Result<Vec<u8>, String> {
    let files: Vec<_> = FILES.iter().map(|(path, contents)| {
        let contents = contents.replace("\r\n", "\n");
        let hash = format!("{:x}", Sha256::digest(contents.as_bytes()));
        serde_json::json!({"path": path, "contents": contents, "sha256": hash})
    }).collect();
    let script = if windows { include_str!("bundled_bridge_install.ps1") }
        else { include_str!("bundled_bridge_install.cjs") };
    serde_json::to_vec(&serde_json::json!({
        "script":script.replace("\r\n", "\n"),
        "bundle":{"revision":REVISION,"files":files}
    })).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_payload_has_expected_runtime_files_and_digests() {
        let raw = payload(false).unwrap();
        assert!(raw.len() < 1024 * 1024);
        let value: serde_json::Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(value["bundle"]["revision"], REVISION);
        let files = value["bundle"]["files"].as_array().unwrap();
        assert!(files.iter().any(|f| f["path"] == "src/index.ts"));
        assert!(files.iter().any(|f| f["path"] == "src/session-management.ts"));
        assert!(files.iter().any(|f| f["path"] == "src/cli.ts"));
        for file in files {
            let text = file["contents"].as_str().unwrap();
            assert_eq!(file["sha256"], format!("{:x}", Sha256::digest(text.as_bytes())));
        }
        assert!(windows_command().len() < 8191);
        assert_eq!(include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../bridge/UPSTREAM_REVISION")).trim(), REVISION);
    }
}
