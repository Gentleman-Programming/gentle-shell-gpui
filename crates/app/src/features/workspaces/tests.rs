use std::path::PathBuf;

use super::store::{backfill_ids, backfill_ids_in, backfill_ids_with, load_from, save_to};
use super::{
    Badge, BadgeColor, BadgeIcon, ID_CEILING, MachineItem, ProjectGroupStyle, SavedMachinePin,
    SavedMachineWorkspace, SavedPane, SavedState, SavedTab, SavedWorkspace, TabLayout, TabStamps,
    VERSION, fresh_workspace_id, fresh_workspace_id_in,
};
use crate::shared::pane::{PaneKind, PaneTree, SplitAxis};

fn sample() -> SavedState {
    let agent = SavedPane {
        kind: PaneKind::Agent,
        cwd: PathBuf::from("/tmp/project"),
        path: None,
        session: Some(PathBuf::from("/tmp/sessions/a.jsonl")),
        title: None,
        served: None,
        agent: None,
    };
    let terminal = SavedPane {
        kind: PaneKind::Terminal,
        cwd: PathBuf::from("/tmp/project"),
        path: None,
        session: None,
        title: None,
        served: None,
        agent: None,
    };
    let file = SavedPane {
        kind: PaneKind::File,
        cwd: PathBuf::from("/tmp/project"),
        path: Some(PathBuf::from("/tmp/project/README.md")),
        session: None,
        title: None,
        served: None,
        agent: None,
    };
    SavedState {
        version: VERSION,
        current: 1,
        workspaces: vec![
            SavedWorkspace {
                id: 1,
                name: "Default".into(),
                root: PathBuf::from("/tmp"),
                tabs: vec![SavedTab {
                    stamps: Default::default(),
                    layout: PaneTree::Leaf(agent.clone()),
                    pinned: true,
                    focused: 0,
                }],
                active_tab: 0,
                last_active: 10,
                badge: Badge::default(),
                sidebar_expanded: true,
                opened: 0,
                project_group: None,
            },
            SavedWorkspace {
                id: 2,
                name: "project".into(),
                root: PathBuf::from("/tmp/project"),
                tabs: vec![SavedTab {
                    stamps: Default::default(),
                    pinned: false,
                    layout: PaneTree::Split {
                        axis: SplitAxis::Horizontal,
                        ratio: 0.4,
                        first: Box::new(PaneTree::Leaf(agent)),
                        second: Box::new(PaneTree::Split {
                            axis: SplitAxis::Vertical,
                            ratio: 0.5,
                            first: Box::new(PaneTree::Leaf(terminal)),
                            second: Box::new(PaneTree::Leaf(file)),
                        }),
                    },
                    focused: 2,
                }],
                active_tab: 0,
                last_active: 20,
                sidebar_expanded: false,
                project_group: None,
                badge: Badge {
                    icon: Some(BadgeIcon::Rocket),
                    color: Some(BadgeColor::Teal),
                },
                opened: 20,
            },
        ],
        sidebar: false,
        tab_layout: TabLayout::Vertical,
        presentation: None,
        tabs_sidebar_width: 300.,
        files_sidebar_width: 350.,
        sidebar_compact: true,
        tabs_sidebar_hidden: true,
        recent_folders: vec![PathBuf::from("/tmp/deleted"), PathBuf::from("/tmp/project")],
        collapsed_project_groups: Vec::new(),
        project_groups: Vec::new(),
        machine_workspaces: Vec::new(),
        machine_pins: Vec::new(),
        folded_machines: Vec::new(),
        command_center: Vec::new(),
    }
}

/// Recent folders round-trip in order; a file from before them loads with
/// none, and an empty list stays out of the file.
#[test]
fn recent_folders_are_optional() {
    let state = sample();
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["recent_folders"],
        serde_json::json!(["/tmp/deleted", "/tmp/project"])
    );
    let back: SavedState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back.recent_folders, state.recent_folders);
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("recent_folders");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(old.recent_folders.is_empty());
    assert_eq!(old.workspaces, state.workspaces);
    let empty = serde_json::to_value(SavedState::default()).unwrap();
    assert!(empty.get("recent_folders").is_none());
}

/// Workspaces on another machine round-trip in order, each with its machine,
/// name, folder as that machine spells it, fold and badge; a file from before them
/// loads with none and keeps its workspaces, and an empty list stays out of
/// the file.
#[test]
fn machine_workspaces_are_optional() {
    let mut state = sample();
    state.machine_workspaces = vec![
        SavedMachineWorkspace {
            machine: "SHA256:wsl".into(),
            name: "app".into(),
            root: "/home/me/code/app".into(),
            sidebar_expanded: true,
            badge: Badge {
                icon: Some(BadgeIcon::Rocket),
                color: Some(BadgeColor::Teal),
            },
        },
        SavedMachineWorkspace {
            machine: "SHA256:box".into(),
            name: "site".into(),
            root: "C:/Work/Site".into(),
            sidebar_expanded: false,
            badge: Badge::default(),
        },
    ];
    let json = serde_json::to_value(&state).unwrap();
    // A badge left as its name picks it stays out of the file.
    assert_eq!(
        json["machine_workspaces"],
        serde_json::json!([
            {"machine": "SHA256:wsl", "name": "app", "root": "/home/me/code/app", "sidebar_expanded": true,
             "badge": {"icon": "rocket", "color": "teal"}},
            {"machine": "SHA256:box", "name": "site", "root": "C:/Work/Site", "sidebar_expanded": false},
        ])
    );
    let back: SavedState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back, state);
    // A machine workspace saved without its fold shows expanded.
    let unfolded: SavedMachineWorkspace = serde_json::from_value(
        serde_json::json!({"machine": "SHA256:wsl", "name": "app", "root": "/a"}),
    )
    .unwrap();
    assert!(unfolded.sidebar_expanded);
    // One saved before badges reads with the badge its name picks.
    assert!(unfolded.badge.is_default());
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("machine_workspaces");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(old.machine_workspaces.is_empty());
    assert_eq!(old.workspaces, state.workspaces);
    let empty = serde_json::to_value(sample()).unwrap();
    assert!(empty.get("machine_workspaces").is_none());
    assert!(SavedState::default().machine_workspaces.is_empty());
}

/// Where a machine's sessions and shells were dragged round-trips in
/// order: each with its machine, kind and id, and the workspace root it
/// lists under (none: the machine's own list). A file from before them
/// loads with none, an empty list stays out of the file, and one of a kind
/// this build doesn't know is skipped, keeping the rest of the file.
#[test]
fn folded_machines_are_saved_and_optional() {
    let mut state = sample();
    let open = serde_json::to_value(&state).unwrap();
    assert!(open.get("folded_machines").is_none());
    let read: SavedState = serde_json::from_value(open).unwrap();
    assert!(read.folded_machines.is_empty());
    state.folded_machines = vec!["box".into()];
    let json = serde_json::to_value(&state).unwrap();
    let read: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(read.folded_machines, ["box"]);
}

#[test]
fn machine_pins_are_optional() {
    let mut state = sample();
    state.machine_pins = vec![
        SavedMachinePin {
            machine: "SHA256:wsl".into(),
            item: MachineItem::Terminal("t1".into()),
            root: Some("/srv/app".into()),
        },
        SavedMachinePin {
            machine: "SHA256:wsl".into(),
            item: MachineItem::Session("s1".into()),
            root: None,
        },
    ];
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["machine_pins"],
        serde_json::json!([
            {"machine": "SHA256:wsl", "terminal": "t1", "root": "/srv/app"},
            {"machine": "SHA256:wsl", "session": "s1"},
        ])
    );
    let back: SavedState = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(back, state);
    let mut newer = json.clone();
    newer["machine_pins"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"machine": "SHA256:wsl", "browser": "b1"}));
    let read: SavedState = serde_json::from_value(newer).unwrap();
    assert_eq!(read.machine_pins, state.machine_pins);
    assert_eq!(read.workspaces, state.workspaces);
    // A hand-edited null reads as none and keeps the rest of the file.
    let mut nulled = json.clone();
    nulled["machine_pins"] = serde_json::Value::Null;
    let read: SavedState = serde_json::from_value(nulled).unwrap();
    assert!(read.machine_pins.is_empty());
    assert_eq!(read.workspaces, state.workspaces);
    let mut legacy = json;
    legacy.as_object_mut().unwrap().remove("machine_pins");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(old.machine_pins.is_empty());
    assert_eq!(old.workspaces, state.workspaces);
    let empty = serde_json::to_value(sample()).unwrap();
    assert!(empty.get("machine_pins").is_none());
}

/// An icon or color saved by a newer build reads as unset, keeping the rest
/// of the badge and the workspace.
#[test]
fn unknown_badge_values_read_as_unset() {
    let mut json = serde_json::to_value(sample()).unwrap();
    json["workspaces"][1]["badge"]["icon"] = "unicorn".into();
    let state: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(
        state.workspaces[1].badge,
        Badge {
            icon: None,
            color: Some(BadgeColor::Teal),
        }
    );
    // A workspace without a chosen badge doesn't write one.
    let plain = serde_json::to_value(&state.workspaces[0]).unwrap();
    assert!(plain.get("badge").is_none());
}

#[test]
fn restores_legacy_compact_rail_and_width() {
    let state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [], "tab_layout": "vertical",
        "sidebar_compact": true, "sidebar_width": 340.
    }))
    .unwrap();
    assert!(state.sidebar_compact);
    assert_eq!(state.tabs_sidebar_width, 340.);
    assert_eq!(state.files_sidebar_width, 260.);
    // A legacy file never had an explicit hidden flag: the panel shows.
    assert!(!state.tabs_sidebar_hidden);
    let stored = serde_json::to_value(state).unwrap();
    assert_eq!(stored["sidebar_width"], 340.);
    assert!(stored.get("tabs_sidebar_width").is_none());
}

#[test]
fn mixed_sidebar_width_keys_keep_workspaces_and_prefer_modern_width() {
    let mut json = serde_json::to_value(sample()).unwrap();
    json["sidebar_width"] = 371.0.into();
    json["tabs_sidebar_width"] = 333.0.into();
    json["files_sidebar_width"] = 302.0.into();
    let state: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(state.workspaces, sample().workspaces);
    assert_eq!(state.tabs_sidebar_width, 333.);
    assert_eq!(state.files_sidebar_width, 302.);
    assert_eq!(serde_json::to_value(&state).unwrap()["sidebar_width"], 333.);
}

#[test]
fn json_round_trip() {
    let state = sample();
    let json = serde_json::to_string(&state).unwrap();
    let back: SavedState = serde_json::from_str(&json).unwrap();
    assert_eq!(back, state);
    // Optional fields stay out of the file and default back in.
    assert!(!json.contains("\"path\":null"));
    let minimal: SavedState =
        serde_json::from_str(r#"{"workspaces":[{"name":"x","root":"/x"}]}"#).unwrap();
    // A file from before ids existed loads, with none.
    assert_eq!(minimal.workspaces[0].id, 0);
    assert_eq!(minimal.workspaces[0].tabs.len(), 0);
    assert_eq!(minimal.current, 0);
    // A file from before the sidebar was saved keeps it showing.
    assert!(minimal.sidebar);
    assert!(minimal.workspaces[0].sidebar_expanded);
    assert!(minimal.workspaces[0].project_group.is_none());
    assert!(minimal.collapsed_project_groups.is_empty());
    assert!(!json.contains("project_group"));
    assert_eq!(minimal.tab_layout, TabLayout::Horizontal);
    assert!(!minimal.sidebar_compact);
    assert!(back.sidebar_compact);
    assert!(!minimal.tabs_sidebar_hidden);
    assert!(back.tabs_sidebar_hidden);
    assert!(minimal.workspaces[0].tabs.is_empty());
    assert!(back.workspaces[0].tabs[0].pinned);
    // Both sidebar widths round-trip and legacy files default to 260.
    assert_eq!(back.tabs_sidebar_width, 300.);
    assert_eq!(back.files_sidebar_width, 350.);
    assert_eq!(
        minimal.tabs_sidebar_width,
        gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH
    );
    assert_eq!(
        minimal.files_sidebar_width,
        gentle_core::workspaces::SIDEBAR_DEFAULT_WIDTH
    );

    // Data saved before this feature must still load without layout or pin fields.
    let mut legacy = serde_json::to_value(&state).unwrap();
    legacy.as_object_mut().unwrap().remove("tab_layout");
    legacy.as_object_mut().unwrap().remove("sidebar_width");
    legacy
        .as_object_mut()
        .unwrap()
        .remove("files_sidebar_width");
    legacy["workspaces"][0]["tabs"][0]
        .as_object_mut()
        .unwrap()
        .remove("pinned");
    let old: SavedState = serde_json::from_value(legacy).unwrap();
    assert_eq!(old.tab_layout, TabLayout::Horizontal);
    assert!(!old.workspaces[0].tabs[0].pinned);
    assert_eq!(old.tabs_sidebar_width, 260.);
    assert_eq!(old.files_sidebar_width, 260.);
    assert_eq!(SavedState::default().sidebar, minimal.sidebar);
}

/// Each workspace's id round-trips through the file, and a file from
/// before ids existed — every workspace without one — gets them
/// backfilled on load: each distinct, never 0, and kept from then on.
#[test]
fn workspace_ids_round_trip_and_backfill() {
    let state = sample();
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(json["workspaces"][0]["id"], 1);
    let back: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(back, state, "the ids round-trip");
    // A file saved before ids existed: none anywhere, duplicates included.
    let mut legacy = serde_json::to_value(&state).unwrap();
    for workspace in legacy["workspaces"].as_array_mut().unwrap() {
        workspace.as_object_mut().unwrap().remove("id");
    }
    let mut loaded: SavedState = serde_json::from_value(legacy).unwrap();
    assert!(loaded.workspaces.iter().all(|w| w.id == 0));
    backfill_ids(&mut loaded);
    let ids: Vec<_> = loaded.workspaces.iter().map(|w| w.id).collect();
    assert!(ids.iter().all(|id| *id != 0), "each workspace gets one");
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "no two workspaces share an id");
    // A second load changes nothing: saved ids stay as they were.
    let before = ids.clone();
    backfill_ids(&mut loaded);
    assert_eq!(
        loaded.workspaces.iter().map(|w| w.id).collect::<Vec<_>>(),
        before
    );
    // Two made one after the other never collide, a coarse clock included.
    assert_ne!(fresh_workspace_id(), fresh_workspace_id());
    // A hand-edited file that repeats another workspace's id (a
    // copy-pasted entry): the first keeps it, the duplicate gets a
    // fresh one, and none stays shared.
    let mut hand_edited: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [
            {"id": 7, "name": "A", "root": "/a"},
            {"id": 7, "name": "A", "root": "/b"},
            {"id": 0, "name": "B", "root": "/c"}
        ]
    }))
    .unwrap();
    backfill_ids(&mut hand_edited);
    let ids: Vec<_> = hand_edited.workspaces.iter().map(|w| w.id).collect();
    assert_eq!(ids[0], 7, "the first of the duplicates keeps its id");
    assert!(ids.iter().all(|id| *id != 0), "the id-less one gets one");
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "no two workspaces share an id");
}

/// A fresh id the generator hands out may collide with one the file
/// already holds (or with 0): the backfill reserves every existing
/// nonzero id before making any and keeps generating until it lands on
/// one nobody has. The generator is injected here, so the collision is
/// forced and deterministic instead of waiting for the clock.
#[test]
fn backfilled_ids_outgrow_collisions_with_the_file() {
    let mut state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [
            {"id": 7, "name": "A", "root": "/a"},
            {"id": 7, "name": "A", "root": "/b"},
            {"id": 0, "name": "B", "root": "/c"}
        ]
    }))
    .unwrap();
    let mut calls = 0;
    backfill_ids_with(&mut state, move || {
        calls += 1;
        match calls {
            1..=4 => 7, // the file's own id, again and again
            5 => 0,     // never a valid id either
            _ => 100 + calls,
        }
    });
    let ids: Vec<_> = state.workspaces.iter().map(|w| w.id).collect();
    assert_eq!(ids[0], 7, "the first of the duplicates keeps hers");
    assert!(ids.iter().all(|id| *id != 0));
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "no two workspaces share an id");
    assert!(
        ids[1..].iter().all(|id| *id > 7),
        "the replacements outgrew the collisions"
    );
}

/// An id past the ceiling (`u64::MAX` in a hand-edited file) is read
/// like a missing one: re-issued on load and never reserved. Before, the
/// backfill kept and reserved it, and every id after saturated to it,
/// so every workspace created after the load shared one id; the
/// re-issued id and two fresh ones are three distinct ids now.
#[test]
fn an_id_past_the_ceiling_is_reissued_not_reserved() {
    let mut state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [{"id": u64::MAX, "name": "A", "root": "/a"}]
    }))
    .unwrap();
    backfill_ids(&mut state);
    let mut ids: Vec<_> = state.workspaces.iter().map(|w| w.id).collect();
    assert!(
        ids.iter().all(|id| *id != u64::MAX),
        "the hand-edited id is re-issued"
    );
    // Two workspaces created after the load.
    ids.push(fresh_workspace_id());
    ids.push(fresh_workspace_id());
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "no two workspaces share an id");
}

/// The clock stepping back never makes the allocator reuse an id (a
/// counter added to wall-clock nanoseconds: 1000 + 0 and 999 + 1 are
/// both 1000), and never lands a fresh one on an id the loaded file
/// holds. Every id is past the last one the counter issued, and the
/// loader lifts that last one past every id it reads. The counter and
/// the clock are the test's own, so none of this depends on the ids
/// other tests issue or the order they run in.
#[test]
fn fresh_ids_survive_a_clock_rolling_back() {
    use std::cell::Cell;
    use std::sync::atomic::AtomicU64;

    // Past the rollback below, so nothing underflows; far below the
    // ceiling, where a real clock sits.
    let base = 3_000_000_000u64;
    let counter = AtomicU64::new(0);
    let clock = Cell::new(base);
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(fresh_workspace_id_in(&counter, || clock.get()));
    }
    clock.set(base - 1); // the clock steps back over every id above
    for _ in 0..3 {
        ids.push(fresh_workspace_id_in(&counter, || clock.get()));
    }
    for pair in ids.windows(2) {
        assert!(pair[0] < pair[1], "ids keep increasing: {ids:?}");
    }
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "no id is reused");

    // A loaded file's id, ahead of everything issued, and a clock that
    // then rolls back over it: the loader keeps the next fresh id past
    // it, so a new workspace never takes a loaded one's place.
    let loaded = base + 5_000_000_000;
    let mut state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [{"id": loaded, "name": "A", "root": "/a"}]
    }))
    .unwrap();
    backfill_ids_in(&mut state, &counter, || clock.get()); // the loader reads the saved ids
    clock.set(base - 2_000_000_000);
    let after = fresh_workspace_id_in(&counter, || clock.get());
    assert!(after > loaded, "a fresh id never lands on a loaded one");
    assert!(ids.last().unwrap() < &after, "ids keep increasing");
}

/// A system clock set past the year 2262 (2300, say) reads at or
/// above the ceiling, where no id is real: every id the allocator
/// handed the backfill would be one the loader rejects, and the
/// backfill would never finish starting up. The allocator clamps the
/// reading back into the real range, so a legacy file still loads:
/// every id comes out real, distinct, and past the ones already made.
#[test]
fn a_clock_past_the_ceiling_still_backfills_legacy_ids() {
    use std::sync::atomic::AtomicU64;

    let mut state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [
            {"name": "A", "root": "/a"},
            {"name": "B", "root": "/b"},
            {"name": "C", "root": "/c"}
        ]
    }))
    .unwrap();
    let counter = AtomicU64::new(0);
    backfill_ids_in(&mut state, &counter, || u64::MAX - 1);
    let mut ids: Vec<_> = state.workspaces.iter().map(|w| w.id).collect();
    assert!(
        ids.iter().all(|id| *id != 0 && *id < ID_CEILING),
        "every backfilled id is real: {ids:?}"
    );
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "no two workspaces share an id");
    // The counter ends inside the real range too, so the next id —
    // a workspace created under the same stuck clock — is real as well.
    ids.push(fresh_workspace_id_in(&counter, || u64::MAX - 1));
    assert!(
        *ids.last().unwrap() < ID_CEILING,
        "a fresh id is real too: {ids:?}"
    );
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "no id is re-issued: {ids:?}");
}

/// A hand-edited id at the ceiling (the top of the real range) used to
/// pin the counter there, and the exhaustion wrap then reset it to the
/// clock's id — re-issuing the id the backfill had just handed the
/// legacy workspace. An id at or above the ceiling is never reserved,
/// and there is no wrap: ids this process loaded or issued are never
/// re-issued, so the backfill, the ceiling id's replacement and a
/// workspace created after are all distinct.
#[test]
fn backfill_a_ceiling_id_and_creation_stay_distinct() {
    use std::cell::Cell;
    use std::sync::atomic::AtomicU64;

    let clock = Cell::new(1_000u64);
    let counter = AtomicU64::new(0);
    let mut state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [
            {"name": "legacy", "root": "/a"},
            {"id": ID_CEILING, "name": "B", "root": "/b"}
        ]
    }))
    .unwrap();
    backfill_ids_in(&mut state, &counter, || clock.get());
    let mut ids: Vec<_> = state.workspaces.iter().map(|w| w.id).collect();
    assert!(
        ids.iter().all(|id| *id != 0 && *id < ID_CEILING),
        "the ceiling id is re-issued as a real one: {ids:?}"
    );
    ids.push(fresh_workspace_id_in(&counter, || clock.get()));
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), ids.len(), "no id is re-issued: {ids:?}");
}

/// The ceiling id and a clock-valued id in one file: the ceiling id
/// used to pin the counter and the wrap reset it to the clock, so a
/// workspace created after the clock-valued one was deleted took its
/// id back — and two workspaces shared an identity. Now neither comes
/// back: the new workspace's id equals neither the ceiling id nor the
/// deleted one's.
#[test]
fn a_ceiling_id_and_a_clock_valued_id_are_never_reissued() {
    use std::cell::Cell;
    use std::sync::atomic::AtomicU64;

    let clock = Cell::new(1_000u64);
    let counter = AtomicU64::new(0);
    let mut state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [
            {"id": ID_CEILING, "name": "A", "root": "/a"},
            {"id": 1_000, "name": "B", "root": "/b"}
        ]
    }))
    .unwrap();
    backfill_ids_in(&mut state, &counter, || clock.get());
    state.workspaces.remove(1); // the clock-valued id's workspace goes
    let created = fresh_workspace_id_in(&counter, || clock.get());
    assert_ne!(created, ID_CEILING, "the ceiling id is never re-issued");
    assert_ne!(
        created, 1_000,
        "the deleted workspace's id is never re-issued"
    );
}

#[test]
fn project_groups_round_trip() {
    let state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [
            { "name": "General", "root": "/general", "project_group": "Example" },
            { "name": "Portal", "root": "/portal", "project_group": "Example" },
            { "name": "Other", "root": "/other" }
        ],
        "collapsed_project_groups": ["Example"]
    }))
    .unwrap();
    let saved = serde_json::to_value(state).unwrap();
    assert_eq!(saved["workspaces"][0]["project_group"], "Example");
    assert_eq!(saved["workspaces"][1]["project_group"], "Example");
    assert!(saved["workspaces"][2].get("project_group").is_none());
    assert_eq!(
        saved["collapsed_project_groups"],
        serde_json::json!(["Example"])
    );
}

#[test]
fn project_group_styles_round_trip_and_default_to_none() {
    let state: SavedState = serde_json::from_value(serde_json::json!({
        "workspaces": [{ "name": "General", "root": "/general", "project_group": "Example" }],
        "project_groups": [
            { "name": "Example", "badge": { "icon": "rocket", "color": "teal" } },
            { "name": "Logo", "logo": "abc.png" }
        ]
    }))
    .unwrap();
    assert_eq!(state.project_groups.len(), 2);
    assert_eq!(state.project_groups[1].logo.as_deref(), Some("abc.png"));
    let saved = serde_json::to_value(&state).unwrap();
    assert_eq!(saved["project_groups"][0]["badge"]["icon"], "rocket");
    assert!(saved["project_groups"][0].get("logo").is_none());
    assert!(saved["project_groups"][1].get("badge").is_none());
    let legacy: SavedState =
        serde_json::from_str(r#"{"workspaces":[{"name":"x","root":"/x"}]}"#).unwrap();
    assert!(legacy.project_groups.is_empty());
    assert!(
        serde_json::to_value(&legacy)
            .unwrap()
            .get("project_groups")
            .is_none()
    );
}

#[test]
fn choosing_a_glyph_replaces_a_group_logo_and_keeps_its_color() {
    let mut style = ProjectGroupStyle {
        name: "Example".into(),
        badge: Badge {
            icon: None,
            color: Some(BadgeColor::Teal),
        },
        logo: Some("abc.png".into()),
    };
    style.choose_glyph(Some(BadgeIcon::Rocket));
    assert_eq!(style.logo, None);
    assert_eq!(style.badge.icon, Some(BadgeIcon::Rocket));
    assert_eq!(style.badge.color, Some(BadgeColor::Teal));
    style.logo = Some("abc.png".into());
    style.choose_glyph(None);
    assert_eq!(style.logo, None);
    assert_eq!(style.badge.icon, None);
    assert_eq!(style.badge.color, Some(BadgeColor::Teal));
}

#[test]
fn file_round_trip() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-test-{}", std::process::id()));
    let path = dir.join("nested").join("workspaces.json");
    let state = sample();
    save_to(&path, &state).unwrap();
    assert_eq!(load_from(&path), Some(state));
    std::fs::write(&path, "not json").unwrap();
    assert_eq!(load_from(&path), None);
    let _ = std::fs::remove_dir_all(dir);
}

/// A newer build saved a pane kind this one doesn't know (as the History
/// pane was for older builds): the file still loads with every workspace,
/// and only that pane goes.
#[test]
fn unknown_pane_kinds_drop_only_those_panes() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-unknown-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    let mut json = serde_json::to_value(sample()).unwrap();
    // Workspace 1: the file pane (second of the inner split) becomes unknown.
    json["workspaces"][1]["tabs"][0]["layout"]["split"]["second"]["split"]["second"]["leaf"]["kind"] =
        "from_a_newer_build".into();
    // Workspace 0: its only tab is unknown and goes; a second tab stays.
    json["workspaces"][0]["tabs"][0]["layout"]["leaf"]["kind"] = "from_a_newer_build".into();
    let kept = serde_json::to_value(&sample().workspaces[0].tabs[0]).unwrap();
    json["workspaces"][0]["tabs"]
        .as_array_mut()
        .unwrap()
        .push(kept);
    json["workspaces"][0]["active_tab"] = 1.into();
    std::fs::write(&path, json.to_string()).unwrap();

    let state = load_from(&path).expect("loads despite the unknown panes");
    assert_eq!(state.workspaces.len(), 2);
    assert_eq!(state.workspaces[0].tabs.len(), 1);
    assert_eq!(state.workspaces[0].active_tab, 0);
    let tab = &state.workspaces[1].tabs[0];
    let kinds: Vec<PaneKind> = tab.layout.leaves().iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [PaneKind::Agent, PaneKind::Terminal]);
    // The focused pane was the dropped one: focus falls back to the first.
    assert_eq!(tab.focused, 0);
    assert!(!dir.join("workspaces.json.unreadable").exists());
    let _ = std::fs::remove_dir_all(dir);
}

/// A file that doesn't read at all is kept aside before the next save
/// replaces it.
#[test]
fn an_unreadable_file_is_copied_aside() {
    let dir = std::env::temp_dir().join(format!("gentle-ws-unreadable-{}", std::process::id()));
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&path, "{ not json").unwrap();
    assert_eq!(load_from(&path), None);
    assert_eq!(
        std::fs::read_to_string(dir.join("workspaces.json.unreadable")).unwrap(),
        "{ not json"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_folder_reached_another_way_keys_the_same_workspace() {
    let base = std::env::temp_dir().join(format!("ws-key-test-{}", std::process::id()));
    std::fs::create_dir_all(base.join("a")).unwrap();
    let canonical = dunce::canonicalize(base.join("a")).unwrap();
    // The explorer builds `dir.join(name)`; `gsd` passes a canonical path.
    assert_eq!(
        super::root_key(base.join("a").join("..").join("a")),
        canonical
    );
    assert_eq!(super::root_key(canonical.clone()), canonical);
    // A folder that can't be resolved keeps its path.
    let missing = base.join("missing");
    assert_eq!(super::root_key(missing.clone()), missing);
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn a_workspace_saved_with_a_non_canonical_root_is_still_found() {
    let base = std::env::temp_dir().join(format!("ws-find-test-{}", std::process::id()));
    std::fs::create_dir_all(base.join("a")).unwrap();
    std::fs::create_dir_all(base.join("b")).unwrap();
    // Saved before roots were canonical: `a/../a`.
    let roots = [base.join("b"), base.join("a").join("..").join("a")];
    let canonical = dunce::canonicalize(base.join("a")).unwrap();
    assert_eq!(super::find_root(roots.iter(), &canonical), Some(1));
    assert_eq!(super::find_root(roots.iter(), &base.join("missing")), None);
    std::fs::remove_dir_all(&base).unwrap();
}

/// A workspace a build before #199 saved inside gentle-ai's managed install
/// comes back at the profile, with its panes; a folder that is merely missing
/// elsewhere stays, to say so. Windows paths, compared as Windows does.
#[test]
fn folders_saved_inside_the_managed_install_come_back_at_the_profile() {
    let install = PathBuf::from(r"C:\Users\devel\AppData\Local\gentle-shell\install");
    let profile = PathBuf::from(r"C:\Users\devel");
    let housed = PathBuf::from(
        r"C:\Users\devel\AppData\Local\gentle-shell\install\home\AppData\Local\Programs\Gentle Shell",
    );
    let gone = PathBuf::from(r"C:\Users\devel\projects\gone");
    let installer = PathBuf::from(r"C:\Users\devel\AppData\Local\gentle-shell\installer");
    let mut state = sample();
    state.workspaces[0].root = housed.clone();
    state.workspaces[1].root = gone.clone();
    let mut folders = [housed.clone(), gone.clone(), installer.clone()].into_iter();
    for tab in &mut state.workspaces[1].tabs {
        tab.layout
            .for_each_leaf_mut(&mut |pane| pane.cwd = folders.next().unwrap());
    }
    state.recent_folders = vec![
        PathBuf::from(r"c:\users\devel\appdata\local\gentle-shell\install\home"),
        gone.clone(),
    ];

    super::heal_installed_roots(&mut state, &install, &profile, true);

    assert_eq!(state.workspaces[0].root, profile);
    assert_eq!(state.workspaces[1].root, gone);
    let cwds: Vec<PathBuf> = state.workspaces[1].tabs[0]
        .layout
        .leaves()
        .into_iter()
        .map(|pane| pane.cwd)
        .collect();
    assert_eq!(cwds, [profile, gone.clone(), installer]);
    assert_eq!(state.recent_folders, [gone]);
}

/// A tab's stamps round-trip; a tab without them (an older file, or never
/// stamped) writes none and loads unset.
#[test]
fn tab_stamps_round_trip_and_are_optional() {
    let mut state = sample();
    state.workspaces[0].tabs[0].stamps = TabStamps {
        opened: 5,
        active: 9,
    };
    let json = serde_json::to_value(&state).unwrap();
    assert_eq!(
        json["workspaces"][0]["tabs"][0]["stamps"],
        serde_json::json!({"opened": 5, "active": 9})
    );
    assert!(json["workspaces"][1]["tabs"][0].get("stamps").is_none());
    let back: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(back.workspaces, state.workspaces);
    assert!(back.workspaces[1].tabs[0].stamps.is_unset());
}

/// An explicit `null` in `id` or `opened` (a hand-edited file) reads
/// like a missing key: serde's `default` covers only absence, so
/// before it failed the whole file — copied aside as unreadable, the
/// app starting empty. The null id goes through the backfill, the
/// null opened comes back unset, and valid numbers stay.
#[test]
fn null_ids_and_opened_stamps_read_like_missing_ones() {
    // A failed earlier run could leave this dir behind (with the copied
    // aside `workspaces.json.unreadable`), so the name is unique per run
    // and the dir goes even when an assert fails.
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!(
        "gentle-ws-null-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _scratch = Scratch(dir.clone());
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        &path,
        serde_json::json!({
            "workspaces": [
                {"id": null, "name": "A", "root": "/a", "opened": 7},
                {"id": 5, "name": "B", "root": "/b", "opened": null}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut state = load_from(&path).expect("loads despite the null fields");
    assert!(!dir.join("workspaces.json.unreadable").exists());
    assert_eq!(state.workspaces[0].opened, 7, "a valid opened stays");
    assert_eq!(
        state.workspaces[1].opened, 0,
        "a null opened comes back unset"
    );
    assert_eq!(state.workspaces[0].id, 0, "a null id reads as missing");
    backfill_ids(&mut state);
    assert_eq!(state.workspaces[1].id, 5, "a valid id stays");
    assert_ne!(state.workspaces[0].id, 0, "the null id is backfilled");
    assert_ne!(state.workspaces[0].id, 5, "the backfilled id is unique");
}

/// A malformed `id` or `opened` (a string, a negative number, a
/// float — a hand-edited file, or one a tool rewrote large ids as
/// floats in) reads like a missing key, as it did before the fields
/// existed as unknown ones: once this build knew them, a value that
/// wasn't a number failed the whole file — copied aside as unreadable,
/// the app starting empty. Every workspace loads: the malformed ids go
/// through the backfill, the malformed opened stamps come back unset,
/// and valid numbers stay.
#[test]
fn malformed_ids_and_opened_stamps_read_like_missing_ones() {
    // A failed earlier run could leave this dir behind (with the copied
    // aside `workspaces.json.unreadable`), so the name is unique per run
    // and the dir goes even when an assert fails.
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!(
        "gentle-ws-malformed-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _scratch = Scratch(dir.clone());
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("workspaces.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        &path,
        serde_json::json!({
            "workspaces": [
                {"id": "project-a", "name": "A", "root": "/a", "opened": 7},
                {"id": 5, "name": "B", "root": "/b", "opened": -1},
                {"id": 1.76e18, "name": "C", "root": "/c", "opened": 1.5},
                {"id": {}, "name": "D", "root": "/d"}
            ]
        })
        .to_string(),
    )
    .unwrap();
    let mut state = load_from(&path).expect("loads despite the malformed fields");
    assert!(!dir.join("workspaces.json.unreadable").exists());
    assert_eq!(state.workspaces.len(), 4, "every workspace loads");
    assert_eq!(state.workspaces[0].opened, 7, "a valid opened stays");
    assert_eq!(
        state.workspaces[1].opened, 0,
        "a negative opened reads as unset"
    );
    assert_eq!(
        state.workspaces[2].opened, 0,
        "a float opened reads as unset"
    );
    assert_eq!(
        state.workspaces[3].opened, 0,
        "a missing opened reads as unset"
    );
    assert_eq!(state.workspaces[1].id, 5, "a valid id stays");
    for (at, workspace) in state.workspaces.iter().enumerate() {
        if at != 1 {
            assert_eq!(workspace.id, 0, "a malformed id reads as missing");
        }
    }
    backfill_ids(&mut state);
    let ids: Vec<u64> = state
        .workspaces
        .iter()
        .map(|workspace| workspace.id)
        .collect();
    assert!(
        ids.iter().all(|&id| id != 0),
        "every malformed id is backfilled"
    );
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(ids.len(), unique.len(), "the backfilled ids are distinct");
}

/// A file saved before a workspace's creation stamp existed loads without
/// it, an `opened` stamp round-trips, and zero stays unwritten (an older
/// binary writes the file as it read it).
#[test]
fn a_workspace_creation_stamp_is_optional_and_round_trips() {
    let json = serde_json::json!({
        "version": VERSION,
        "current": 0,
        "workspaces": [
            {"name": "A", "root": "/tmp"},
            {"name": "B", "root": "/tmp/b", "opened": 1234}
        ]
    });
    let state: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(state.workspaces[0].opened, 0, "the older file loads");
    assert_eq!(state.workspaces[1].opened, 1234);
    let json = serde_json::to_value(&state).unwrap();
    assert!(json["workspaces"][0].get("opened").is_none());
    assert_eq!(json["workspaces"][1]["opened"], 1234);
    let back: SavedState = serde_json::from_value(json).unwrap();
    assert_eq!(back.workspaces, state.workspaces);
}

/// What is written in the Command center round-trips. A file from before it
/// loads with none, and a value that doesn't read, whole or in part, leaves
/// the rest of the state as it was.
#[test]
fn a_damaged_command_center_message_keeps_the_rest() {
    use serde_json::{Value, json};
    let state = serde_json::to_value(sample()).unwrap();
    assert!(state.get("command_center").is_none());
    let old: SavedState = serde_json::from_value(state.clone()).unwrap();
    assert_eq!(old, sample());
    let far = json!({"text": "go on", "name": "far",
        "to": {"session": {"machine": "SHA256:box", "session": "s1"}}});
    let new = json!({"text": "fix it", "why": "No key", "to": "new"});
    let odd = json!({"text": "x", "to": {"someone": 3}});
    for (saved, read) in [
        (json!([far, new]), json!([far, new])),
        (json!([far, odd]), json!([far])),
        (json!([far, 7]), json!([far])),
        (json!(null), Value::Null),
        (json!("damaged"), Value::Null),
        (json!({"text": 3}), Value::Null),
    ] {
        let mut file = state.clone();
        file["command_center"] = saved.clone();
        let read_state: SavedState = serde_json::from_value(file).unwrap();
        assert_eq!(read_state.workspaces, sample().workspaces, "{saved}");
        let again = serde_json::to_value(&read_state).unwrap();
        let kept = again.get("command_center").unwrap_or(&Value::Null);
        assert_eq!(*kept, read, "{saved}");
    }
}

/// S7: a tab says its agent only when it isn't Gentle Shell, so the file is
/// the one there was; an older app reads past it. One this app doesn't know
/// takes only its own pane away: it never comes back as Gentle Shell.
#[test]
fn a_tab_says_its_agent_only_when_it_is_not_gentle_shell() {
    use pi_rpc::remote::relay::Agent;
    let leaf = |state: &SavedState| {
        let json = serde_json::to_value(state).unwrap();
        json["workspaces"][0]["tabs"][0]["layout"]["leaf"].clone()
    };
    let mut state = sample();
    assert!(leaf(&state).get("agent").is_none());
    for (agent, name) in [
        (Agent::Claude, "claude"),
        (Agent::Antigravity, "antigravity"),
    ] {
        let PaneTree::Leaf(pane) = &mut state.workspaces[0].tabs[0].layout else {
            panic!("the sample's first tab is one pane");
        };
        pane.agent = Some(agent);
        assert_eq!(leaf(&state)["agent"], name);
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(serde_json::from_str::<SavedState>(&json).unwrap(), state);
    }
    let dir = crate::TestDir::new();
    let path = dir.0.join("workspaces.json");
    let mut json = serde_json::to_value(&state).unwrap();
    json["workspaces"][0]["tabs"][0]["layout"]["leaf"]["agent"] = "from_a_newer_build".into();
    std::fs::write(&path, json.to_string()).unwrap();
    let read = load_from(&path).expect("the file still loads");
    assert_eq!(read.workspaces.len(), state.workspaces.len());
    assert!(read.workspaces[0].tabs.is_empty());
}
