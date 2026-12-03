use gentle_bridge_client::{Bridge, Remote, Update, Watcher, new_request_id};
use std::{env, error::Error};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut args: Vec<String> = env::args().skip(1).collect();
    let cli = env::var("GENTLE_BRIDGE_CLI").unwrap_or_else(|_| "src/cli.ts".into());
    let bridge = if args.first().is_some_and(|arg| arg == "remote") {
        if args.len() < 4 {
            return Err("remote HOST REMOTE_CLI COMMAND".into());
        }
        let remote = Remote {
            host: args[1].clone(),
            cli: args[2].clone(),
            node: env::var("GENTLE_BRIDGE_REMOTE_NODE").ok(),
        };
        args.drain(..3);
        Bridge::remote(cli, remote)
    } else {
        Bridge::local(cli)
    };
    let bridge = if let Ok(node) = env::var("GENTLE_BRIDGE_NODE") {
        bridge.with_node(node)
    } else {
        bridge
    };
    match args.as_slice() {
        [cmd] if cmd == "list" => println!("{}", serde_json::to_string_pretty(&bridge.list().await?)?),
        [cmd, id] if cmd == "ping" => { bridge.connect(id).await?.ping().await?; println!("pong {id}"); }
        [cmd, id] if cmd == "history" => println!("{}", serde_json::to_string_pretty(&bridge.connect(id).await?.history().await?)?),
        [cmd, id] if cmd == "watch" => {
            let mut watcher = Watcher::new(bridge, id, None)?;
            loop {
                match watcher.next().await? {
                    Update::Snapshot(snapshot) => println!("{}", serde_json::json!({"type":"snapshot","instanceId":id,"snapshot":snapshot})),
                    Update::Event(event) => println!("{}", serde_json::to_string(&event)?),
                }
            }
        }
        [cmd, id, text] if cmd == "send" => {
            let request = new_request_id();
            eprintln!("request ID: {request}");
            let receipt = bridge.connect(id).await?.send_prompt(&request, text).await?;
            println!("{}", serde_json::to_string_pretty(&receipt)?);
            if !receipt.ok { return Err("prompt rejected".into()); }
        }
        [cmd, id] if cmd == "abort" => {
            let request = new_request_id();
            eprintln!("request ID: {request}");
            let receipt = bridge.connect(id).await?.abort(&request).await?;
            println!("{}", serde_json::to_string_pretty(&receipt)?);
            if !receipt.ok { return Err("abort rejected".into()); }
        }
        _ => return Err("usage: [remote HOST REMOTE_CLI] list | ping ID | history ID | watch ID | send ID TEXT | abort ID".into()),
    }
    Ok(())
}
