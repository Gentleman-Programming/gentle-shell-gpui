use std::time::{Duration, Instant};

use gentle_core::presence::Reporter;
use gpui_kit::{App, Global};

const REPORT_EVERY: Duration = Duration::from_secs(30);

struct Presence(Reporter);

impl Global for Presence {}

pub fn init(cx: &mut App) {
    cx.set_global(Presence(Reporter::default()));
    cx.on_system_sleep(away).detach();
    cx.on_system_wake(away).detach();
    #[cfg(target_os = "macos")]
    cx.spawn(async move |cx| {
        let mut locked = false;
        loop {
            cx.background_executor().timer(Duration::from_secs(1)).await;
            let now = crate::platform::presence::locked();
            if now && !locked {
                cx.update(away);
            }
            locked = now;
        }
    })
    .detach();
}

pub fn touched(cx: &mut App) {
    if !cx.has_global::<Presence>() {
        return;
    }
    let now = Instant::now();
    if !cx.global_mut::<Presence>().0.touched(now, REPORT_EVERY) {
        return;
    }
    crate::features::remote::report_presence(true, cx);
}

fn away(cx: &mut App) {
    if cx.has_global::<Presence>() {
        cx.global_mut::<Presence>().0.clear();
    }
    crate::features::remote::report_presence(false, cx);
}
