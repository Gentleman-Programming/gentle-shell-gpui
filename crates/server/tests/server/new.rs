//! The server CLI creates an empty conversation without keeping a client attached.
use super::*;

fn create(scratch: &Scratch, args: &[&str]) -> std::process::Output {
    scratch
        .command("new")
        .current_dir(scratch.project())
        .args(["--cwd", "project", "--json"])
        .args(args)
        .output()
        .unwrap()
}

fn sessions(scratch: &Scratch) -> Value {
    let output = list(scratch, true);
    assert!(output.status.success());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn cold_start_then_another_session_without_a_prompt() {
    let scratch = Scratch::new("new");
    let project = scratch.project().join("project");
    std::fs::write(project.join("fresh"), "").unwrap();
    let mut ids = Vec::new();
    for (args, title) in [
        (&["--title", "Backend work"][..], "Backend work"),
        (&[][..], "project"),
    ] {
        let output = create(&scratch, args);
        assert!(output.status.success(), "{output:?}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        let id = result["id"].as_str().unwrap();
        assert!(!id.is_empty());
        assert_eq!(result["piSessionId"], "pi-fixture");
        let listed = sessions(&scratch);
        let row = listed
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        assert_eq!(row["title"], title);
        assert_eq!(
            row["cwd"],
            project.canonicalize().unwrap().to_str().unwrap()
        );
        let mut rpc = Bridge::start(&scratch, id);
        rpc.send(r#"{"type":"get_messages","id":"read"}"#);
        assert_eq!(rpc.next()["data"]["messages"], json!([]));
        rpc.close_input();
        assert!(rpc.wait().0.success());
        ids.push(id.to_owned());
    }
    assert_ne!(ids[0], ids[1]);
    assert_eq!(sessions(&scratch).as_array().unwrap().len(), 2);
    assert!(!project.join("prompted").exists());
    assert!(!project.join("answers").exists());
}

#[test]
fn invalid_arguments_do_not_start_a_server() {
    let scratch = Scratch::new("new-args");
    for args in [
        &["--json"][..],
        &["--cwd", "project"],
        &["--cwd", "missing", "--json"],
        &["--cwd", "project", "--json", "--title", " "],
        &["--cwd", "project", "--json", "--cwd", "project"],
        &["--cwd", "project", "--json", "--unknown"],
    ] {
        let output = scratch
            .command("new")
            .current_dir(scratch.project())
            .args(args)
            .output()
            .unwrap();
        assert!(!output.status.success() && output.stdout.is_empty() && !output.stderr.is_empty());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("unknown command"));
    }
    assert!(!list(&scratch, true).status.success());
}

#[test]
fn missing_pi_identity_reports_the_created_session_without_retry() {
    let scratch = Scratch::new("new-partial");
    let output = create(&scratch, &[]);
    assert!(!output.status.success() && output.stdout.is_empty());
    let listed = sessions(&scratch);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(listed[0]["id"].as_str().unwrap()) && error.contains("Pi"),
        "{error}"
    );
}

#[test]
fn a_trust_question_is_still_open_for_the_next_client() {
    let scratch = Scratch::new("new-trust");
    let project = scratch.project().join("project");
    std::fs::write(project.join("fresh"), "").unwrap();
    std::fs::write(project.join("startup"), r#"printf '%s\n' '{"type":"extension_ui_request","method":"confirm","id":"trust","title":"Trust this folder?"}'"#).unwrap();
    let output = create(&scratch, &[]);
    assert!(output.status.success(), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    let mut rpc = Bridge::start(&scratch, result["id"].as_str().unwrap());
    let question = rpc.next();
    assert_eq!(question["id"], "trust");
    assert_eq!(question["method"], "confirm");
    assert!(!project.join("answers").exists());
    rpc.close_input();
    assert!(rpc.wait().0.success());
}

#[test]
fn title_refused_does_not_hide_or_repeat_creation() {
    let scratch = Scratch::new("new-name");
    let project = scratch.project().join("project");
    for file in ["fresh", "refuses-name"] {
        std::fs::write(project.join(file), "").unwrap();
    }
    let output = create(&scratch, &["--title", "Refused"]);
    assert!(!output.status.success() && output.stdout.is_empty());
    let listed = sessions(&scratch);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains(listed[0]["id"].as_str().unwrap()) && error.contains("name refused"),
        "{error}"
    );
}

/// Claude takes no name until the user says whether the folder is trusted.
#[test]
#[cfg_attr(not(debug_assertions), ignore = "needs the test translator")]
fn a_title_does_not_wait_for_the_answer_to_a_question() {
    let scratch = Scratch::new("new-title-trust");
    std::fs::create_dir_all(scratch.0.join("gentle-ai")).unwrap();
    for program in ["gentle-shell", "translator"] {
        std::fs::write(scratch.0.join(program), engines::ENGINE).unwrap();
    }
    profiles::has_profiles(&scratch, "claude");
    let project = scratch.project().join("project");
    for file in ["asks-claude", "unsaid"] {
        std::fs::write(project.join(file), "").unwrap();
    }
    let output = create(&scratch, &["--title", "Backend work"]);
    assert!(!output.status.success() && output.stdout.is_empty());
    let listed = sessions(&scratch);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["state"], "waiting");
    let id = listed[0]["id"].as_str().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    for part in [id, "Pi session claude-", "question"] {
        assert!(error.contains(part), "{part}: {error}");
    }
    let mut rpc = Bridge::start(&scratch, id);
    assert_eq!(rpc.next()["id"], "trust");
    rpc.close_input();
    assert!(rpc.wait().0.success());
}

#[test]
fn a_question_that_comes_after_the_title_ends_the_wait() {
    let scratch = Scratch::new("new-title-asks");
    let project = scratch.project().join("project");
    for file in ["fresh", "asks-on-name"] {
        std::fs::write(project.join(file), "").unwrap();
    }
    let output = create(&scratch, &["--title", "Backend work"]);
    assert!(!output.status.success() && output.stdout.is_empty());
    let listed = sessions(&scratch);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    let error = String::from_utf8_lossy(&output.stderr);
    for part in [listed[0]["id"].as_str().unwrap(), "pi-fixture", "question"] {
        assert!(error.contains(part), "{part}: {error}");
    }
    assert!(!project.join("answers").exists());
}
