//! App-scoped GPUI `Global` cache of last-known model catalogs.
//!
//! Wraps [`gentle_core::model_catalog_cache::ModelCatalogCache`] in a GPUI
//! `Global` (never a Rust `static`) so each GPUI app and test context stays
//! isolated.

use gentle_core::backend::Backend;
use gentle_core::model_catalog_cache::{CatalogContextKey, ModelCatalogCache};
use gpui_kit::{App, Global};

use super::state::ModelInfo;

#[derive(Default)]
struct GlobalModelCatalogCache(ModelCatalogCache<ModelInfo>);

impl Global for GlobalModelCatalogCache {}

/// Current cache invalidation epoch, captured before sending
/// `get_available_models`.
pub(super) fn epoch(cx: &App) -> u64 {
    cx.try_global::<GlobalModelCatalogCache>()
        .map_or(0, |cache| cache.0.epoch())
}

/// Last-known model catalog for `key`, if cached and non-empty.
pub(super) fn get(cx: &App, key: &CatalogContextKey) -> Option<Vec<ModelInfo>> {
    cx.try_global::<GlobalModelCatalogCache>()?
        .0
        .get(key)
        .map(|items| items.to_vec())
}

/// Store an authoritative catalog for `key` if `epoch` still matches.
pub(super) fn put(cx: &mut App, key: CatalogContextKey, epoch: u64, items: Vec<ModelInfo>) -> bool {
    cx.default_global::<GlobalModelCatalogCache>()
        .0
        .put(key, epoch, items)
}

/// Invalidate one context and bump the epoch.
pub(super) fn invalidate_context(cx: &mut App, key: &CatalogContextKey) {
    cx.default_global::<GlobalModelCatalogCache>()
        .0
        .invalidate_context(key);
}

/// Invalidate a remote machine's cached catalog and bump the epoch.
pub(super) fn invalidate_machine(cx: &mut App, machine: &str) {
    cx.default_global::<GlobalModelCatalogCache>()
        .0
        .invalidate_machine(machine);
}

/// Invalidate all local and WSL cached catalogs and bump the epoch.
pub(super) fn invalidate_local(cx: &mut App) {
    cx.default_global::<GlobalModelCatalogCache>()
        .0
        .invalidate_local();
}

/// Invalidate every cached catalog and bump the epoch.
pub(super) fn invalidate_all(cx: &mut App) {
    cx.default_global::<GlobalModelCatalogCache>()
        .0
        .invalidate_all();
}

/// Resolve the cache context key for a session's remote machine or local/WSL
/// backend and homes. Returns `None` for uncertain contexts (such as
/// `Backend::Command` or when resolved homes do not belong to `backend`) so
/// they conservatively miss.
pub(super) fn context_key_for_session(
    remote_machine: Option<&str>,
    backend: Backend,
) -> Option<CatalogContextKey> {
    match remote_machine {
        Some(machine) => CatalogContextKey::remote(machine),
        None => {
            let homes = crate::features::backend::homes_for(&backend)?;
            CatalogContextKey::local(
                backend,
                homes.agent.to_string_lossy().into_owned(),
                homes.config.to_string_lossy().into_owned(),
            )
        }
    }
}
