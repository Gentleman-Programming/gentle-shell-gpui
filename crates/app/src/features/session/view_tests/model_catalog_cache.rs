//! Model catalog cache preload, disabled preview, authoritative replacement,
//! context isolation, and invalidation tests.

use gentle_core::backend::Backend;
use gpui_kit::{Keystroke, TestAppContext};
use serde_json::json;

use super::tab;
use crate::features::diagnostics::StartupClock;
use crate::features::remote::SessionRef;
use crate::features::session::model_cache;
use crate::features::session::state::{BackendStatus, ModelInfo};

fn sample_model(provider: &str, id: &str, name: &str) -> ModelInfo {
    ModelInfo {
        provider: provider.into(),
        id: id.into(),
        name: name.into(),
        context_window: 200_000,
        reasoning: true,
        images: true,
    }
}

#[gpui_kit::test]
fn cache_hit_preloads_preview_without_becoming_authoritative(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let cached = vec![
        sample_model("anthropic", "claude-sonnet-4", "Claude Sonnet 4"),
        sample_model("openai", "gpt-5", "GPT-5"),
    ];

    view.update(cx, |view, cx| {
        view.runs_on = Some(Backend::Local);
        view.backend.status = BackendStatus::Starting;
        view.backend.startup = StartupClock::start();
        let key = view
            .catalog_context_key()
            .expect("local backend produces a context key");
        let epoch = model_cache::epoch(cx);
        assert!(model_cache::put(cx, key, epoch, cached.clone()));

        view.preload_cached_models(cx);

        assert_eq!(view.models.cached_available, cached);
        assert!(!view.models.loaded);
        assert!(view.models.available.is_empty());
        assert!(!view.backend_settled());
        assert!(view.model_choices().is_empty());
        assert!(view.usage_scope().is_empty());
        // Sign-in prompt requires authoritative loaded + empty available.
        let needs_sign_in =
            view.backend.is_ready() && view.models.loaded && view.models.available.is_empty();
        assert!(!needs_sign_in);
        assert!(view.showing_cached_models());

        let sample = view
            .backend
            .startup
            .sample(None)
            .expect("startup clock started");
        assert!(sample.models_cached_ms.is_some());
        assert!(sample.models_ms.is_none());
    });
}

#[gpui_kit::test]
fn picker_preview_cannot_dispatch_selection_while_unconfirmed(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let cached = vec![sample_model(
        "anthropic",
        "claude-sonnet-4",
        "Claude Sonnet 4",
    )];

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.runs_on = Some(Backend::Local);
            view.backend.status = BackendStatus::Starting;
            view.models.loaded = false;
            view.models.cached_available = cached;
            view.set_model_picker(true, window, cx);
            assert!(view.model_picker_open());
            assert!(view.showing_cached_models());

            let enter = Keystroke::parse("enter").unwrap();
            assert!(view.model_picker_key(&enter, window, cx));
            // Enter in preview mode must not close the picker or select a model.
            assert!(view.model_picker_open());
            assert!(view.models.current.is_none());
        });
    });
}

#[gpui_kit::test]
fn authoritative_models_atomically_replace_cached_preview(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let stale_preview = vec![sample_model("anthropic", "old-model", "Old Model")];

    view.update(cx, |view, cx| {
        view.runs_on = Some(Backend::Local);
        view.backend.status = BackendStatus::Starting;
        view.backend.startup = StartupClock::start();
        let key = view.catalog_context_key().unwrap();
        let epoch = model_cache::epoch(cx);
        model_cache::put(cx, key.clone(), epoch, stale_preview);

        view.preload_cached_models(cx);
        assert!(view.showing_cached_models());

        let captured = model_cache::epoch(cx);
        view.apply_available_models(
            Some(key.clone()),
            captured,
            Ok(json!({
                "models": [
                    {
                        "provider": "openai",
                        "id": "gpt-5",
                        "name": "GPT-5",
                        "contextWindow": 200000,
                        "reasoning": true,
                        "input": ["text", "image"]
                    }
                ]
            })),
            cx,
        );

        assert!(view.models.loaded);
        assert!(view.models.cached_available.is_empty());
        assert!(!view.showing_cached_models());
        assert_eq!(view.models.available.len(), 1);
        assert_eq!(view.models.available[0].id, "gpt-5");
        assert_eq!(view.model_choices().len(), 1);

        let sample = view.backend.startup.sample(None).unwrap();
        assert!(sample.models_cached_ms.is_some());
        assert!(sample.models_ms.is_some());

        // App-scoped cache now holds the authoritative replacement.
        let cached_now = model_cache::get(cx, &key).expect("updated cache");
        assert_eq!(cached_now.len(), 1);
        assert_eq!(cached_now[0].id, "gpt-5");
    });
}

#[gpui_kit::test]
fn cache_miss_preserves_loading_state(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);

    view.update(cx, |view, cx| {
        view.runs_on = Some(Backend::Local);
        view.backend.status = BackendStatus::Starting;
        view.backend.startup = StartupClock::start();
        view.preload_cached_models(cx);

        assert!(view.models.cached_available.is_empty());
        assert!(!view.models.loaded);
        assert!(!view.showing_cached_models());
        let sample = view.backend.startup.sample(None).unwrap();
        assert!(sample.models_cached_ms.is_none());
    });
}

#[gpui_kit::test]
fn context_isolation_and_invalidation_prevent_cross_context_reuse(cx: &mut TestAppContext) {
    let (view, cx) = tab(cx);
    let local_models = vec![sample_model("anthropic", "local-m", "Local Model")];
    let remote_models = vec![sample_model("openai", "remote-m", "Remote Model")];

    view.update(cx, |view, cx| {
        // Populate local cache.
        view.runs_on = Some(Backend::Local);
        view.remote = None;
        let local_key = view.catalog_context_key().unwrap();
        let e0 = model_cache::epoch(cx);
        assert!(model_cache::put(cx, local_key.clone(), e0, local_models));

        // Remote tab must not see local cache.
        view.remote = Some(SessionRef {
            machine: "machine-a".into(),
            machine_name: "Machine A".into(),
            session: "sess-1".into(),
            title: "Remote".into(),
        });
        view.preload_cached_models(cx);
        assert!(view.models.cached_available.is_empty());

        // Populate machine-a; machine-b must not see it.
        let remote_a_key = view.catalog_context_key().unwrap();
        let e1 = model_cache::epoch(cx);
        assert!(model_cache::put(
            cx,
            remote_a_key.clone(),
            e1,
            remote_models
        ));
        view.preload_cached_models(cx);
        assert_eq!(view.models.cached_available.len(), 1);
        assert_eq!(view.models.cached_available[0].id, "remote-m");

        view.remote.as_mut().unwrap().machine = "machine-b".into();
        view.preload_cached_models(cx);
        assert!(view.models.cached_available.is_empty());

        // Command backend conservatively misses.
        view.remote = None;
        view.runs_on = Some(Backend::Command {
            prefix: vec!["orb".into(), "-m".into(), "dev".into()],
        });
        assert!(view.catalog_context_key().is_none());
        view.preload_cached_models(cx);
        assert!(view.models.cached_available.is_empty());

        // Invalidation clears local and rejects stale in-flight writes.
        view.runs_on = Some(Backend::Local);
        let stale_epoch = model_cache::epoch(cx);
        model_cache::invalidate_local(cx);
        assert!(model_cache::get(cx, &local_key).is_none());
        // Remote machine-a stays intact after local invalidation.
        assert!(model_cache::get(cx, &remote_a_key).is_some());
        assert!(!model_cache::put(
            cx,
            local_key.clone(),
            stale_epoch,
            vec![sample_model("anthropic", "stale", "Stale")]
        ));
        assert!(model_cache::get(cx, &local_key).is_none());
    });
}
