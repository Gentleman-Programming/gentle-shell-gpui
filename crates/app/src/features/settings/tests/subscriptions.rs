//! Claude's and Antigravity's own sign-ins in Configuration: Setup's provider
//! check and Models › Sign-ins, from what the active tab's server says.

use std::sync::Arc;

use gentle_core::backend::Backend;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pi_rpc::desktop_rpc::{AuthStatus, AuthType, ProviderAuth};
use serde_json::{Value, json};

use super::super::SettingsView;
use crate::features::onboarding::Probe;
use crate::features::session::SessionView;
use crate::features::setup::{Check, CheckId, Fix, Need, Status};
use crate::features::workspace::{isolate_test_homes, settings_capture_window};

const CLAUDE: &str = "Anthropic · subscription";
const GEMINI: &str = "Gemini · subscription";

/// What a computer with Antigravity's program says, Claude signed in or not.
fn look(claude: bool) -> Probe {
    let (status, fix) = match claude {
        true => (Status::Ok(CLAUDE.into()), Fix::None),
        false => (Status::Missing("not checked".into()), Fix::SignIn),
    };
    Probe {
        platform: "test".into(),
        first_run: false,
        checks: vec![Check {
            id: CheckId::Provider,
            title: "setup.check.provider.title",
            summary: "setup.check.provider.summary",
            need: Need::Required,
            status,
            fix,
            subscriptions: claude.then(|| CLAUDE.into()).into_iter().collect(),
            unchecked: Some("not checked".into()),
        }],
    }
}

/// Configuration open for a tab on `backend` whose server answered `models`.
fn open(
    claude: bool,
    backend: Backend,
    models: Value,
    cx: &mut TestAppContext,
) -> (Entity<SettingsView>, VisualTestContext) {
    let (settings, mut cx) = settings_capture_window(cx);
    cx.update(|window, cx| {
        crate::shared::language::use_for_test("en", cx);
        let session = cx.new(|cx| SessionView::new(std::env::temp_dir(), None, window, cx, false));
        session.update(cx, |session, _| {
            session.set_fork_backend(backend);
            session.models_for_test(&models);
        });
        settings.update(cx, |this, cx| {
            this.session = Some(session);
            this.setup.update(cx, |setup, cx| {
                setup.test_probe = Some(Arc::new(move || look(claude)));
                setup.check_again(cx);
            });
            this.session_changed(cx);
        });
    });
    cx.run_until_parked();
    (settings, cx)
}

fn sign_ins(settings: &Entity<SettingsView>, cx: &VisualTestContext) -> String {
    settings.read_with(cx, |s, cx| {
        s.sign_ins_text(s.snapshot.as_ref().unwrap(), cx)
    })
}

fn needs_sign_in(settings: &Entity<SettingsView>, cx: &VisualTestContext) -> bool {
    settings.read_with(cx, |s, cx| s.setup.read(cx).needs_sign_in())
}

fn with_gemini() -> Value {
    json!({"models": [{"provider": "antigravity", "id": "pro", "name": "Pro"}]})
}

/// S1, S2: each one signed in is a sign-in and passes the check, with the
/// files' read and with `get_auth_status`, which lists none of them.
#[gpui::test]
fn subscriptions_are_sign_ins(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::subscriptions_are_sign_ins",
    ) {
        return;
    }
    let (settings, mut cx) = open(true, Backend::Local, with_gemini(), cx);
    assert!(!needs_sign_in(&settings, &cx));
    assert_eq!(sign_ins(&settings, &cx), format!("{CLAUDE}, {GEMINI}"));
    settings.update(&mut cx, |s, _| {
        s.snapshot.as_mut().unwrap().sign_ins = vec![("groq".into(), "api_key".into())];
    });
    let beside = format!("groq (api_key), {CLAUDE}, {GEMINI}");
    assert_eq!(sign_ins(&settings, &cx), beside);
    for (provider, says) in [
        (None, format!("{CLAUDE}, {GEMINI}")),
        (Some("groq"), beside),
    ] {
        settings.update(&mut cx, |s, cx| {
            let providers = provider.map(|id| ProviderAuth {
                provider: id.into(),
                display_name: id.into(),
                configured: true,
                kind: Some(AuthType::ApiKey),
                source: None,
            });
            s.sign_ins.status = Some(AuthStatus {
                providers: providers.into_iter().collect(),
                truncated: false,
            });
            s.adopt_shell(cx);
        });
        assert_eq!(sign_ins(&settings, &cx), says);
        assert!(!needs_sign_in(&settings, &cx));
    }
}

/// S1: Antigravity alone passes the check, as Claude alone does; one signed
/// out, or that nobody could ask, isn't a sign-in.
#[gpui::test]
fn only_a_known_sign_in_counts(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::only_a_known_sign_in_counts",
    ) {
        return;
    }
    let refused = |sign_in: bool| {
        json!({"models": [], "unavailable": [
            {"provider": "antigravity", "why": "no", "signIn": sign_in}]})
    };
    for (models, says) in [
        (with_gemini(), GEMINI),
        (refused(true), "none"),
        (refused(false), "none"),
        (json!({"models": [], "loading": true}), "none"),
    ] {
        let (settings, cx) = open(false, Backend::Local, models, cx);
        assert_eq!(sign_ins(&settings, &cx), says);
        assert_eq!(needs_sign_in(&settings, &cx), says == "none");
    }
}

/// S2: a tab whose agents run elsewhere doesn't show this computer's.
#[gpui::test]
fn a_tab_elsewhere_has_none_of_this_computer(cx: &mut TestAppContext) {
    if isolate_test_homes(
        "features::settings::sign_ins::subscription_tests::a_tab_elsewhere_has_none_of_this_computer",
    ) {
        return;
    }
    let wsl = Backend::Wsl {
        distro: "Ubuntu".into(),
    };
    let command = Backend::Command {
        prefix: vec!["docker".into()],
    };
    for backend in [wsl, command] {
        let (settings, mut cx) = open(true, backend, with_gemini(), cx);
        assert_eq!(sign_ins(&settings, &cx), "none");
        settings.update(&mut cx, |s, _| {
            s.snapshot.as_mut().unwrap().sign_ins = vec![("groq".into(), "api_key".into())];
        });
        assert_eq!(sign_ins(&settings, &cx), "groq (api_key)");
    }
}
