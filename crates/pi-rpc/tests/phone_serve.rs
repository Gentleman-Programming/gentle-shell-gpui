use pi_rpc::remote::phone_serve::probe_with;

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
