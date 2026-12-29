//! User extensions (docs/adr/0005-user-extensions.md): JavaScript packages
//! that each run on their own thread and reach the app only through
//! generic, bounded surfaces.
//!
//! - [`discovery`] finds the packages in `<app data>/user-extensions/`.
//! - [`saved`] is what the app keeps about them in its `settings.json`
//!   (`extensions`): enabled, the digest consent is bound to, why the app
//!   disabled one, the setting values.
//! - [`runtime`] runs one extension.
//! - [`Registry`] owns them all: the API Configuration uses, the pump that
//!   takes what the runtimes send, the notices and the overlay.
//! - [`layer`] draws the notices and the overlay over a window.

mod clock;
mod discovery;
mod notices;
mod overlay;
pub mod registry;
pub mod runtime;
pub mod saved;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::Instant;

use gpui_kit::*;

use registry::{PaletteCommand, Registry};

struct RegistryGlobal(Entity<Registry>);

impl Global for RegistryGlobal {}

/// Finds the packages in the app's data folder and starts those the person
/// enabled, unchanged since. `app_start` is when the app started
/// (`gentle.uptime()` counts from it). Without a data folder there are no
/// extensions.
pub fn init(app_start: Instant, cx: &mut App) {
    if let Some(root) = crate::shared::data_dir::app() {
        init_at(&root, app_start, cx);
    }
}

/// [`init`] with the app's data folder `root` (tests use a temporary one).
pub(crate) fn init_at(root: &Path, app_start: Instant, cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        notices::DismissNotice,
        Some(notices::NOTICE_CONTEXT),
    )]);
    let dirs = registry::Dirs::new(root);
    let registry = cx.new(|cx| Registry::new(dirs, app_start, cx));
    cx.set_global(RegistryGlobal(registry.clone()));
    // Quitting stops every extension; each thread saves its storage and
    // ends, and GPUI waits for that up to its shutdown timeout.
    cx.on_app_quit(move |cx| {
        let (alive, ended) = registry.update(cx, |r, cx| r.stop_all(cx));
        async move {
            for _ in 0..alive {
                if ended.recv().await.is_err() {
                    break;
                }
            }
        }
    })
    .detach();
}

/// The app's extensions, once [`init`] ran with a data folder.
pub fn registry(cx: &App) -> Option<Entity<Registry>> {
    cx.try_global::<RegistryGlobal>().map(|g| g.0.clone())
}

/// `window`'s extensions layer, to draw over everything else in it: the
/// overlay and the notices. Always mounted, so it can show them the moment
/// they come; it is empty and takes no input otherwise.
pub fn layer(window: &mut Window, cx: &mut App) -> Option<AnyView> {
    let registry = registry(cx)?;
    let id = window.window_handle().window_id();
    let existing = registry.read(cx).layers.get(&id).cloned();
    let layer = existing.unwrap_or_else(|| {
        let layer = cx.new(|cx| overlay::Layer::new(registry.downgrade(), cx));
        registry.update(cx, |r, cx| {
            r.forget_closed_windows(cx);
            r.layers.insert(id, layer.clone());
        });
        layer
    });
    Some(layer.into())
}

/// The running extensions' commands, for the palette.
#[allow(dead_code, reason = "the palette's caller comes in the next PR")]
pub fn palette_commands(cx: &App) -> Vec<PaletteCommand> {
    registry(cx).map_or_else(Vec::new, |r| r.read(cx).palette_commands(cx))
}

/// Runs an extension's command chosen in the palette.
#[allow(dead_code, reason = "the palette's caller comes in the next PR")]
pub fn run_command(extension: &str, command: &str, cx: &App) {
    if let Some(registry) = registry(cx) {
        registry.read(cx).run_command(extension, command);
    }
}
