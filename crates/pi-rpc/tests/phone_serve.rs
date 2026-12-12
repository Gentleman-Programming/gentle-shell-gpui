use pi_rpc::remote::phone_serve::probe_with;

#[cfg(windows)]
mod phone_serve_windows {
    use std::process::Command;

    #[test]
    fn phone_serve_real_executable_uses_neutral_cwd_and_no_console() {
        const CHILD: &str = "PI_RPC_PHONE_SERVE_FIXTURE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let result =
                pi_rpc::remote::phone_serve::probe(|status| Some(status.trim().to_owned()));
            let expected = format!("{}|true", pi_rpc::neutral_dir().unwrap().display());
            assert_eq!(result.as_deref(), Some(expected.as_str()));
            return;
        }
        let dir = std::env::temp_dir().join(format!("pi-rpc-phone-serve-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let exe = dir.join("tailscale-fixture.exe");
        let source =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/phone_serve.rs");
        assert!(
            Command::new("rustc")
                .args(["--edition=2024", "-o"])
                .arg(&exe)
                .arg(source)
                .status()
                .unwrap()
                .success()
        );
        // Set the override only in a separate process, not in the test runner.
        for program in [exe, ".\\tailscale-fixture.exe".into()] {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "phone_serve_windows::phone_serve_real_executable_uses_neutral_cwd_and_no_console"])
                .current_dir(&dir)
                .env(CHILD, "1")
                .env("GENTLE_SHELL_TAILSCALE", program)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "fixture test failed: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
        }
    }
}

#[test]
fn phone_serve_passes_status_to_verifier_only_on_success() {
    let result = probe_with(
        |args| {
            assert_eq!(args, ["serve", "status", "--json"]);
            Some("status".to_string())
        },
        |status| (status == "status").then(|| "https://host.example/".to_string()),
    );
    assert_eq!(result.as_deref(), Some("https://host.example/"));
    assert_eq!(
        probe_with(|_| None, |_| panic!("must not verify failure")),
        None
    );
}
