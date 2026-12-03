//! End-to-end helper process tests. Requires Node.js 24+; no Pi or SSH.
use std::{path::PathBuf, process::Stdio, time::Duration};

use serde_json::Value;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::{Child, Command},
    time::timeout,
};

const ID: &str = "00000000-0000-4000-8000-000000000001";
const ID2: &str = "00000000-0000-4000-8000-000000000002";
const LIMIT: Duration = Duration::from_secs(15);

fn helper(mode: &str, id: &str) -> Child {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/attachment-relay.mjs");
    Command::new(env!("CARGO_BIN_EXE_gentle-bridge-discovery"))
        .args(["attach", id])
        .env("GENTLE_BRIDGE_CLI", fixture)
        .env("GENTLE_TEST_RELAY_MODE", mode)
        .env_remove("GENTLE_BRIDGE_NODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("start desktop helper")
}

async fn attached(child: &mut Child, id: &str) {
    let mut stdout = BufReader::new(child.stdout.take().expect("helper stdout"));
    let mut line = String::new();
    let n = timeout(LIMIT, stdout.read_line(&mut line))
        .await
        .expect("attachment timed out")
        .expect("read attachment");
    assert!(n > 0, "helper exited before acknowledging");
    let hello: Value = serde_json::from_str(&line).expect("valid acknowledgement");
    assert_eq!(hello["version"], 1);
    assert_eq!(hello["type"], "attached");
    assert_eq!(hello["instanceId"], id);
    // The helper emits one acknowledgement; preserve the underlying pipe.
    child.stdout = Some(stdout.into_inner());
}

async fn detach(child: &mut Child) {
    drop(child.stdin.take());
    assert!(
        timeout(LIMIT, child.wait()).await.unwrap().unwrap().success(),
        "detach must exit successfully"
    );
}

#[tokio::test]
async fn independent_attachments_and_reattach() {
    let mut first = helper("normal", ID);
    let mut second = helper("normal", ID2);
    attached(&mut first, ID).await;
    attached(&mut second, ID2).await;
    detach(&mut first).await;
    assert!(second.try_wait().unwrap().is_none());
    let mut again = helper("normal", ID);
    attached(&mut again, ID).await;
    detach(&mut again).await;
    detach(&mut second).await;
}

#[tokio::test]
async fn wrong_identity_fails_without_acknowledgement() {
    let mut child = helper("wrong", ID);
    assert!(!timeout(LIMIT, child.wait()).await.unwrap().unwrap().success());
}

#[tokio::test]
async fn cancel_pending_hello_is_prompt() {
    let mut child = helper("stall", ID);
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(child.stdin.take());
    assert!(
        timeout(Duration::from_secs(5), child.wait())
            .await
            .expect("cancel must not wait for the hello timeout")
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn heartbeat_failure_exits_and_explicit_retry_works() {
    let mut child = helper("disconnect", ID);
    attached(&mut child, ID).await;
    assert!(!timeout(LIMIT, child.wait()).await.unwrap().unwrap().success());
    let mut retry = helper("normal", ID);
    attached(&mut retry, ID).await;
    detach(&mut retry).await;
}
