//! Local CLI checks don't wait for the active tab or the launcher probe.

use gpui_kit::assets::IconName;
use gpui_kit::*;
use pi_rpc::remote::relay::Agent;

use super::services::native_updates::{self, Offer};
use super::{SettingsView, layout};
use crate::shared::{button::ActionButton, language};

#[derive(Default)]
pub(super) struct NativeUpdates {
    generation: u64,
    rows: [NativeUpdate; Agent::ALL.len()],
}

#[derive(Default)]
enum NativeUpdate {
    #[default]
    Hidden,
    Checking(u64),
    Available(Offer),
    Updating,
    Installed(String),
    Failed,
}

impl NativeUpdate {
    fn check(&mut self, generation: u64) -> bool {
        if matches!(self, Self::Updating) {
            return false;
        }
        *self = Self::Checking(generation);
        true
    }

    fn checked(&mut self, generation: u64, offer: Option<Offer>) -> bool {
        if !matches!(self, Self::Checking(id) if *id == generation) {
            return false;
        }
        *self = offer.map_or(Self::Hidden, Self::Available);
        true
    }

    fn start(&mut self) -> Option<Offer> {
        let Self::Available(offer) = self else {
            return None;
        };
        let offer = offer.clone();
        *self = Self::Updating;
        Some(offer)
    }
}

impl SettingsView {
    pub(super) fn check_native_updates(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if cx.has_global::<super::InertSettingsProbes>() {
            return;
        }
        self.native_updates.generation += 1;
        let generation = self.native_updates.generation;
        for (i, agent) in Agent::ALL.into_iter().enumerate() {
            if !self.native_updates.rows[i].check(generation) {
                continue;
            }
            cx.spawn(async move |this, cx| {
                let offer = cx
                    .background_executor()
                    .spawn(async move { native_updates::check(agent) })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.native_updates.rows[i].checked(generation, offer) {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn update_native(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(offer) = self.native_updates.rows[i].start() else {
            return;
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if offer.update() {
                        NativeUpdate::Installed(offer.latest)
                    } else {
                        NativeUpdate::Failed
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.native_updates.rows[i] = result;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn native_updates_section(&self, cx: &mut Context<Self>) -> Option<Div> {
        use NativeUpdate::*;
        let mut section = None;
        for (i, agent) in Agent::ALL.into_iter().enumerate() {
            let mut control = div();
            let hint = match &self.native_updates.rows[i] {
                Hidden | Checking(_) => continue,
                Available(offer) => {
                    control = control.child(
                        ActionButton::new(("native-update", i))
                            .small()
                            .primary()
                            .label(language::text(cx, "settings.updates.native.update"))
                            .on_click(cx.listener(move |this, _, _, cx| this.update_native(i, cx))),
                    );
                    format!("{} → {}", offer.current, offer.latest)
                }
                Updating => language::text(cx, "settings.updates.updating"),
                Installed(version) => {
                    language::text(cx, "settings.updates.native.installed").replace("{}", version)
                }
                Failed => language::text(cx, "settings.updates.native.failed"),
            };
            let name = match agent {
                Agent::Claude => language::text(cx, "settings.updates.native.claude"),
                Agent::Antigravity => language::text(cx, "settings.updates.native.antigravity"),
            };
            let card = section.unwrap_or_else(|| {
                layout::section(
                    IconName::RefreshCw,
                    language::text(cx, "settings.updates.native.section"),
                )
            });
            section = Some(card.child(layout::setting(name, Some(hint.into()), control)));
        }
        section
    }
}

#[cfg(test)]
mod tests {
    use super::NativeUpdate;

    #[test]
    fn refresh_rejects_stale_checks_and_leaves_an_update_running() {
        let mut cli = NativeUpdate::default();
        assert!(cli.check(1));
        assert!(cli.check(2));
        assert!(!cli.checked(1, None));
        assert!(cli.checked(2, None));
        assert!(cli.start().is_none());

        let mut busy = NativeUpdate::Updating;
        assert!(!busy.check(3));
        assert!(!busy.checked(2, None));
        assert!(busy.start().is_none());
        assert!(matches!(busy, NativeUpdate::Updating));
    }
}
