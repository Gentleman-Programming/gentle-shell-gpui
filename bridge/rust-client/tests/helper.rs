use gentle_bridge_client::{Bridge, Error, Update, Watcher};
use serde_json::Value;
use std::{fs, path::PathBuf, time::Duration};
const ID: &str = "12345678-1234-1234-1234-123456789abc";

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("gsb-rust-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("helper.mjs"), include_str!("fixtures/helper.mjs")).unwrap();
        Self(root)
    }
    fn bridge(&self) -> Bridge {
        Bridge::local(self.0.join("helper.mjs")).with_timeout(Duration::from_secs(10))
    }
    fn requests(&self) -> Vec<Value> {
        fs::read_to_string(self.0.join("requests.log"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn helper_discovery_reconnect_and_history_reset() {
    let fixture = Fixture::new();
    let bridge = fixture.bridge();
    assert_eq!(bridge.list().await.unwrap()[0].instance_id, ID);
    bridge.connect(ID).await.unwrap().ping().await.unwrap();
    let mut watcher = Watcher::new(bridge, ID, None).unwrap().with_retries(2);
    assert!(matches!(watcher.next().await.unwrap(), Update::Snapshot(s) if s.seq == 0));
    assert!(matches!(watcher.next().await.unwrap(), Update::Event(e) if e.seq == 1));
    assert!(matches!(watcher.next().await.unwrap(), Update::Event(e) if e.seq == 2));
    assert!(matches!(watcher.next().await.unwrap(), Update::Event(e) if e.kind == "history.reset"));
    assert_eq!(watcher.cursor(), None);
    assert!(matches!(watcher.next().await.unwrap(), Update::Snapshot(s) if s.seq == 3));
    assert!(matches!(watcher.next().await.unwrap(), Update::Event(e) if e.seq == 4));
    drop(watcher);
    let requests = fixture.requests();
    let cursors: Vec<_> = requests
        .iter()
        .filter(|v| v["type"] == "subscribe")
        .map(|v| v["after"].as_u64().unwrap())
        .collect();
    assert_eq!(cursors, vec![0, 1, 3]);
    assert!(
        requests
            .iter()
            .all(|v| v["type"] != "send_prompt" && v["type"] != "abort")
    );
}

#[tokio::test]
async fn lost_control_receipt_is_unconfirmed_and_not_retried() {
    let fixture = Fixture::new();
    let mut client = fixture.bridge().connect(ID).await.unwrap();
    assert!(matches!(client.send_prompt("stable-id", "hello").await,
        Err(Error::Unconfirmed { id, .. }) if id == "stable-id"));
    assert!(matches!(client.ping().await, Err(Error::Closed)));
    drop(client);
    assert_eq!(
        fixture
            .requests()
            .iter()
            .filter(|v| v["type"] == "send_prompt")
            .count(),
        1
    );
}
