//! Process boundary for a desktop that cannot depend on this private crate.
use gentle_bridge_client::{Bridge, Remote};
use std::{
    env,
    error::Error,
    io::{Read, Write},
    path::PathBuf,
    sync::mpsc,
    time::Duration,
};

fn emit(value: serde_json::Value) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{value}")?;
    out.flush()
}

/// Keep a verified request connection open until the desktop closes stdin.
/// Only protocol hello and ping are sent. No prompt, abort, or process control.
async fn attach(bridge: Bridge, id: &str) -> Result<(), Box<dyn Error>> {
    let (stop, stopped) = mpsc::channel();
    std::thread::spawn(move || {
        // EOF (or any byte) means detach; this thread owns no session handles.
        let _ = std::io::stdin().read_exact(&mut [0u8; 1]);
        let _ = stop.send(());
    });
    let disconnected = async {
        loop {
            if !matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let connected = async {
        let mut client = bridge.connect(id).await?;
        client.ping().await?;
        emit(serde_json::json!({
            "version": 1, "type": "attached", "instanceId": client.instance_id()
        }))?;
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            client.ping().await?;
        }
        #[allow(unreachable_code)]
        Ok::<(), Box<dyn Error>>(())
    };
    // Cancel a pending hello or ping too. Dropping the client/transport
    // closes its own helper, never the original agent.
    tokio::select! {
        biased;
        () = disconnected => Ok(()),
        result = connected => result,
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let cli =
        PathBuf::from(env::var_os("GENTLE_BRIDGE_CLI").ok_or("GENTLE_BRIDGE_CLI is required")?);
    if !cli.is_absolute() {
        return Err("GENTLE_BRIDGE_CLI must be an absolute path".into());
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let (bridge, instance) = match args.as_slice() {
        [cmd] if cmd == "list" => (Bridge::local(cli), None),
        [cmd, id] if cmd == "attach" => (Bridge::local(cli), Some(id.as_str())),
        [cmd, host, remote_cli] if cmd == "remote-list" => (
            Bridge::remote(
                cli,
                Remote {
                    host: host.clone(),
                    cli: remote_cli.clone(),
                    node: env::var("GENTLE_BRIDGE_REMOTE_NODE").ok(),
                },
            ),
            None,
        ),
        [cmd, host, remote_cli, id] if cmd == "remote-attach" => (
            Bridge::remote(
                cli,
                Remote {
                    host: host.clone(),
                    cli: remote_cli.clone(),
                    node: env::var("GENTLE_BRIDGE_REMOTE_NODE").ok(),
                },
            ),
            Some(id.as_str()),
        ),
        _ => return Err("usage: gentle-bridge-discovery list | remote-list HOST REMOTE_CLI | attach ID | remote-attach HOST REMOTE_CLI ID".into()),
    };
    let bridge = match env::var_os("GENTLE_BRIDGE_NODE") {
        Some(node) => bridge.with_node(PathBuf::from(node)),
        None => bridge,
    };
    if let Some(id) = instance {
        attach(bridge, id).await?;
    } else {
        let sessions = bridge.list().await?;
        emit(serde_json::json!({ "version": 1, "sessions": sessions }))?;
    }
    Ok(())
}
