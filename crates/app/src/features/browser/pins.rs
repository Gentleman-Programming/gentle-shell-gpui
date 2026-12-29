//! The pages the user pinned to the Pages list, once for the whole app: the
//! header's Pin adds one, and `settings.json` keeps them over a restart. A
//! pin is only an address; its page exists while a card shows it.

use gentle_core::browser::{PINS_KEY, PinnedPage, pin_once, pinned_pages};
use gpui_kit::*;

use crate::shared::themes;

struct Pins(Vec<PinnedPage>);

impl Global for Pins {}

pub(super) fn init(cx: &mut App) {
    let pins = themes::store_path()
        .and_then(|path| themes::read_key(&path, PINS_KEY))
        .map(|value| pinned_pages(&value))
        .unwrap_or_default();
    cx.set_global(Pins(pins));
}

/// Every pinned page, in the order they were pinned.
pub fn pages(cx: &App) -> &[PinnedPage] {
    cx.try_global::<Pins>().map_or(&[], |pins| &pins.0)
}

/// Pin `page`, unless it already is; the id of its pin.
pub(super) fn pin(page: PinnedPage, cx: &mut App) -> String {
    let mut pins = pages(cx).to_vec();
    let id = pin_once(&mut pins, page);
    save(pins, cx);
    id
}

pub fn unpin(id: &str, cx: &mut App) {
    let mut pins = pages(cx).to_vec();
    pins.retain(|pin| pin.id != id);
    save(pins, cx);
}

fn save(pins: Vec<PinnedPage>, cx: &mut App) {
    if let Some(path) = themes::store_path()
        && let Err(err) = themes::write_key(&path, PINS_KEY, serde_json::json!(pins))
    {
        eprintln!("gentle-shell-gpui: could not save the pinned pages: {err}");
    }
    cx.set_global(Pins(pins));
    // The list and every card's header show it.
    cx.refresh_windows();
}
