//! Whether this server is the host: the one machine that keeps the owner's
//! machine list, so every client reads and changes the same one
//! (`make_host`, `machines`, `put_machines`, `step_down` in
//! `pi_rpc::remote::relay`). Kept in `<server state>/machines.json`, owner
//! only, as the `machines` message says it (without its `type`), so a
//! restart keeps it. One that stepped down keeps where the host moved.

use std::path::{Path, PathBuf};

use pi_rpc::remote::relay::{self as wire, MachineList};
use serde_json::Value;

use crate::saved;

pub struct Role {
    file: PathBuf,
    list: MachineList,
}

impl Role {
    /// The role saved in `state`; not the host when there is none, or it
    /// can't be read (the log says why).
    pub fn load(state: &Path) -> Self {
        let file = state.join("machines.json");
        let list = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| wire::parse_machine_list(&value))
                .unwrap_or_else(|| {
                    eprintln!("{} can't be read: not the host", file.display());
                    MachineList::default()
                }),
            Err(_) => MachineList::default(),
        };
        Self { file, list }
    }

    pub fn list(&self) -> &MachineList {
        &self.list
    }

    /// Be the host, keeping `machines`.
    pub fn make_host(&mut self, machines: Vec<Value>) -> Result<(), String> {
        self.save(MachineList {
            host: true,
            moved: None,
            machines,
        })
    }

    /// Replace the list, while this is the host.
    pub fn put(&mut self, machines: Vec<Value>) -> Result<(), String> {
        if !self.list.host {
            return Err(match &self.list.moved {
                Some(moved) => format!("this machine isn't the host; the host is {moved}"),
                None => "this machine isn't the host".into(),
            });
        }
        self.make_host(machines)
    }

    /// The machine at `host` is the host now: forget the list, and keep
    /// where it moved.
    pub fn step_down(&mut self, host: String) -> Result<(), String> {
        self.save(MachineList {
            host: false,
            moved: Some(host),
            machines: Vec::new(),
        })
    }

    /// Save `list` and take it; nothing changes when it can't be saved.
    fn save(&mut self, list: MachineList) -> Result<(), String> {
        let mut text = wire::machine_list(&list);
        if let Some(object) = text.as_object_mut() {
            object.remove("type");
        }
        saved::write_private(&self.file, &text.to_string())
            .map_err(|error| format!("could not save the machine list: {error:#}"))?;
        self.list = list;
        Ok(())
    }
}
