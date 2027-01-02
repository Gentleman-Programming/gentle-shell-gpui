//! The phone enrollment block next to the proxy URL: the pending one-time
//! code with its expiry, the action that makes one, the enrolled phones
//! with their revoke, and the refusal of the last operation — in both
//! languages.

use super::enroll_block;
use gpui_kit::{
    Context, IntoElement, Modifiers, ParentElement as _, Render, TestAppContext, VisualTestContext,
    Window, div,
};
use pi_rpc::remote::relay::{EnrollCode, EnrollStatus, EnrolledDevice};

const CODE: &str = "483920";

/// Now plus `millis`, as the server's `expiresAt`.
fn in_ms(millis: u64) -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
        + millis
}

fn pending(expires_in_ms: u64) -> EnrollCode {
    EnrollCode {
        code: CODE.into(),
        expires_at: in_ms(expires_in_ms),
    }
}

fn device(id: &str, name: Option<&str>, enrolled_ms_ago: i64) -> EnrolledDevice {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64);
    EnrolledDevice {
        device_id: id.into(),
        name: name.map(str::to_owned),
        enrolled_at: (now - enrolled_ms_ago) as u64,
    }
}

fn status(pending: Option<EnrollCode>, devices: Vec<EnrolledDevice>) -> EnrollStatus {
    EnrollStatus { pending, devices }
}

struct EnrollCard {
    status: Option<EnrollStatus>,
    error: Option<String>,
}

impl Render for EnrollCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().children(enroll_block(
            self.status.as_ref(),
            self.error.as_deref(),
            cx,
        ))
    }
}

fn open<'a>(
    cx: &'a mut TestAppContext,
    status: Option<EnrollStatus>,
    error: Option<&str>,
) -> (gpui_kit::Entity<EnrollCard>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::shared::language::use_for_test("en", cx);
    });
    cx.add_window_view(|_, _| EnrollCard {
        status,
        error: error.map(str::to_owned),
    })
}

/// The block again, redrawn in `language` without saving it.
fn shown_in(card: &gpui_kit::Entity<EnrollCard>, language: &str, cx: &mut VisualTestContext) {
    cx.update(|_, cx| crate::shared::language::use_for_test(language, cx));
    card.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

/// The selector a text-bearing element carries, as the notice tests leak
/// theirs; GPUI's test selectors need a static lifetime.
fn shown(kind: &str, text: &str) -> &'static str {
    format!("{kind}:{text}").leak()
}

/// A pending code shows its digits, how long is left of them, and the
/// action that makes another, in both languages.
#[gpui::test]
fn a_pending_code_shows_its_digits_and_expiry(cx: &mut TestAppContext) {
    let (card, cx) = open(cx, Some(status(Some(pending(90_000)), Vec::new())), None);
    assert!(
        cx.debug_bounds(shown("remote-enroll-code", CODE)).is_some(),
        "the pending code must show its digits"
    );
    let expiry = shown("remote-error-detail", "Expires in 1m");
    assert!(
        cx.debug_bounds(expiry).is_some(),
        "the expiry must be told in English"
    );
    assert!(cx.debug_bounds("remote-enroll-make").is_some());
    shown_in(&card, "es", cx);
    let expiry = shown("remote-error-detail", "Expira en 1 min");
    assert!(
        cx.debug_bounds(expiry).is_some(),
        "the expiry must be told in Spanish"
    );
}

/// No code pending says so and offers the action that makes one.
#[gpui::test]
fn no_pending_code_says_so_and_offers_to_make_one(cx: &mut TestAppContext) {
    let (card, cx) = open(cx, Some(status(None, Vec::new())), None);
    let none = shown(
        "remote-error-detail",
        "No code is pending. Make one and the phone enters it.",
    );
    assert!(
        cx.debug_bounds(none).is_some(),
        "the none-pending state must be told in English"
    );
    assert!(cx.debug_bounds("remote-enroll-make").is_some());
    shown_in(&card, "es", cx);
    let none = shown(
        "remote-error-detail",
        "No hay ningún código pendiente. Haz uno y el teléfono lo introduce.",
    );
    assert!(
        cx.debug_bounds(none).is_some(),
        "the none-pending state must be told in Spanish"
    );
}

/// A code close to its end says less than a minute, not a rounded zero.
#[gpui::test]
fn a_code_near_its_end_says_less_than_a_minute(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, Some(status(Some(pending(30_000)), Vec::new())), None);
    let soon = shown("remote-error-detail", "Expires in less than a minute");
    assert!(
        cx.debug_bounds(soon).is_some(),
        "a code close to its end must say less than a minute"
    );
}

/// A code that outlived its validity says so instead of counting down.
#[gpui::test]
fn an_expired_code_says_it_expired(cx: &mut TestAppContext) {
    let (card, cx) = open(
        cx,
        Some(status(
            Some(EnrollCode {
                code: CODE.into(),
                expires_at: in_ms(0).saturating_sub(1_000),
            }),
            Vec::new(),
        )),
        None,
    );
    let expired = shown(
        "remote-error-detail",
        "This code has expired; make a new one.",
    );
    assert!(
        cx.debug_bounds(expired).is_some(),
        "an expired code must say so in English"
    );
    shown_in(&card, "es", cx);
    let expired = shown(
        "remote-error-detail",
        "Este código ha expirado; haz uno nuevo.",
    );
    assert!(
        cx.debug_bounds(expired).is_some(),
        "an expired code must say so in Spanish"
    );
}

/// The enrolled phones show their name (or their id, when they gave none),
/// when they enrolled, and the action that revokes each, in both
/// languages.
#[gpui::test]
fn enrolled_phones_show_their_names_dates_and_revoke(cx: &mut TestAppContext) {
    let devices = vec![
        device("d1", Some("Pixel"), 2 * 86_400_000),
        device("d2", None, 0),
    ];
    let (card, cx) = open(cx, Some(status(None, devices)), None);
    assert!(
        cx.debug_bounds(shown("remote-enroll-device", "Pixel"))
            .is_some(),
        "the named phone must show its name"
    );
    assert!(
        cx.debug_bounds(shown("remote-enroll-device", "d2"))
            .is_some(),
        "the phone without a name must go by its id"
    );
    let enrolled = shown("remote-enroll-enrolled", "Enrolled 2d ago");
    assert!(
        cx.debug_bounds(enrolled).is_some(),
        "the enrollment date must be told in English"
    );
    assert!(cx.debug_bounds("remote-enroll-revoke-0").is_some());
    assert!(cx.debug_bounds("remote-enroll-revoke-1").is_some());
    shown_in(&card, "es", cx);
    let enrolled = shown("remote-enroll-enrolled", "Registrado hace 2 d");
    assert!(
        cx.debug_bounds(enrolled).is_some(),
        "the enrollment date must be told in Spanish"
    );
}

/// With no phone enrolled, the block says so instead of showing rows.
#[gpui::test]
fn no_phone_enrolled_says_so(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, Some(status(None, Vec::new())), None);
    let none = shown("remote-error-detail", "No phones are enrolled.");
    assert!(
        cx.debug_bounds(none).is_some(),
        "the empty device list must say so"
    );
}

/// The last operation's refusal shows in the block, as the server words
/// it, in both languages.
#[gpui::test]
fn a_refused_operation_shows_its_error(cx: &mut TestAppContext) {
    let (card, cx) = open(
        cx,
        Some(status(None, Vec::new())),
        Some("no device is enrolled with that id"),
    );
    assert!(
        cx.debug_bounds("remote-error-notice").is_some(),
        "a refused operation must show a notice"
    );
    let refusal = shown("remote-error-detail", "no device is enrolled with that id");
    assert!(
        cx.debug_bounds(refusal).is_some(),
        "the refusal must be the server's words, in English"
    );
    shown_in(&card, "es", cx);
    assert!(
        cx.debug_bounds(refusal).is_some(),
        "the refusal stays the server's words in Spanish too"
    );
}

/// Until the server answers, the block stays away: no empty promise of a
/// code or a phone.
#[gpui::test]
fn the_block_stays_away_until_the_server_answers(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, None, None);
    assert!(cx.debug_bounds(shown("remote-enroll-code", CODE)).is_none());
    assert!(cx.debug_bounds("remote-enroll-make").is_none());
    assert!(cx.debug_bounds("remote-enroll-revoke-0").is_none());
}

/// A folder for one test's settings and host files, removed after.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "gentle-enroll-{name}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Make and revoke reach this machine's server through the state module;
/// with no server to answer, each says so in the app state at once.
#[gpui::test]
fn make_and_revoke_reach_the_state_module(cx: &mut TestAppContext) {
    let scratch = Scratch::new("ui");
    cx.update(|cx| {
        crate::features::remote::load(
            Some(scratch.0.join("settings.json")),
            Some(scratch.0.join("remote")),
            false,
            cx,
        )
    });
    let devices = vec![device("d1", Some("Pixel"), 0)];
    let (_, cx) = open(cx, Some(status(Some(pending(90_000)), devices)), None);
    let make = cx.debug_bounds("remote-enroll-make").unwrap().center();
    cx.simulate_click(make, Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        let remote = crate::features::remote::get(cx).unwrap();
        assert!(
            remote
                .enroll_error()
                .is_some_and(|why| why.contains("gentle-shell-server")),
            "making a code with no server to answer must say so"
        );
    });
    let revoke = cx.debug_bounds("remote-enroll-revoke-0").unwrap().center();
    cx.simulate_click(revoke, Modifiers::none());
    cx.run_until_parked();
    cx.update(|_, cx| {
        let remote = crate::features::remote::get(cx).unwrap();
        assert!(
            remote
                .enroll_error()
                .is_some_and(|why| why.contains("gentle-shell-server")),
            "revoking with no server to answer must say so"
        );
    });
}
