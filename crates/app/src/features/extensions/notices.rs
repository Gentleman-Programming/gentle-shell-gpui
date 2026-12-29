//! Extension notices as cards (ADR 0005, Decision 7): up to three in the
//! window's bottom-right corner and one in its center. Each names the
//! extension that sent it and can be closed; an action reaches the
//! extension (`action` event), closing without one sends `dismissed`.
//! The queue's policy is `gentle_core::extensions::NoticeQueue`.

use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gentle_core::extensions::{Entry, NoticeKey};

use super::registry::Registry;
use crate::shared::button::ActionButton;
use crate::shared::{language, ui};

actions!(extensions, [DismissNotice]);

/// The center card's key context: Escape closes it.
pub const NOTICE_CONTEXT: &str = "ExtensionNotice";

/// The test selector of a notice's card, its actions and its close button.
fn selector(key: &NoticeKey, part: &str) -> String {
    format!("ext-notice-{}-{}{part}", key.extension, key.id)
}

/// Who sent it, the title and the close button.
fn header(entry: &Entry, registry: &Entity<Registry>, large: bool, cx: &App) -> Div {
    let (key, revision) = (entry.key.clone(), entry.revision);
    let name = registry.read(cx).name(&key.extension, cx);
    let close = SharedString::from(language::text(cx, "ui.close"));
    let close = {
        let registry = registry.clone();
        let selector = selector(&key, "-close");
        ActionButton::new(SharedString::from(selector.clone()))
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::X))
            .tooltip(close)
            .debug_selector(move || selector)
            .on_click(move |_, _, cx| {
                registry.update(cx, |r, cx| r.dismiss(&key, revision, cx));
            })
    };
    let title = div()
        .text_color(ui::fg())
        .font_weight(FontWeight::SEMIBOLD)
        .map(|d| if large { d.text_lg() } else { d.text_sm() })
        .child(SharedString::from(entry.notice.title.clone()));
    h_flex()
        .items_start()
        .justify_between()
        .gap_3()
        .child(
            v_flex()
                .min_w_0()
                .gap_0p5()
                .child(
                    div()
                        .text_xs()
                        .text_color(ui::muted())
                        .child(SharedString::from(name)),
                )
                .child(title),
        )
        .child(close)
}

fn body(entry: &Entry, large: bool) -> Option<Div> {
    (!entry.notice.body.is_empty()).then(|| {
        div()
            .text_color(ui::muted())
            .map(|d| if large { d.text_sm() } else { d.text_xs() })
            .child(SharedString::from(entry.notice.body.clone()))
    })
}

fn actions(entry: &Entry, registry: &Entity<Registry>) -> Option<Div> {
    (!entry.notice.actions.is_empty()).then(|| {
        h_flex()
            .flex_wrap()
            .gap_2()
            .children(entry.notice.actions.iter().map(|action| {
                let (key, id) = (entry.key.clone(), action.id.clone());
                let (registry, revision) = (registry.clone(), entry.revision);
                let selector = selector(&key, &format!("-action-{id}"));
                ActionButton::new(SharedString::from(selector.clone()))
                    .small()
                    .label(SharedString::from(action.label.clone()))
                    .debug_selector(move || selector)
                    .on_click(move |_, _, cx| {
                        registry.update(cx, |r, cx| r.choose(&key, revision, &id, cx));
                    })
            }))
    })
}

/// A corner notice: a floating card in the corner stack.
pub fn corner_card(entry: &Entry, registry: &Entity<Registry>, cx: &App) -> AnyElement {
    let selector = selector(&entry.key, "");
    ui::island(cx)
        .occlude()
        .w(rems(20.))
        .max_w(rems(20.))
        .p_3()
        .flex()
        .flex_col()
        .gap_2()
        .debug_selector(move || selector)
        .child(header(entry, registry, false, cx))
        .children(body(entry, false))
        .children(actions(entry, registry))
        .into_any_element()
}

/// The center notice: a larger card that takes the keyboard while it shows
/// (`overlay::Layer`), so Escape closes it.
pub fn center_card(
    entry: &Entry,
    registry: &Entity<Registry>,
    focus: &FocusHandle,
    cx: &App,
) -> AnyElement {
    let selector = selector(&entry.key, "");
    let (key, revision) = (entry.key.clone(), entry.revision);
    let dismiss = registry.clone();
    let card = ui::island(cx)
        .occlude()
        .key_context(NOTICE_CONTEXT)
        .track_focus(focus)
        .on_action(move |_: &DismissNotice, _, cx| {
            dismiss.update(cx, |r, cx| r.dismiss(&key, revision, cx));
        })
        .min_w(rems(20.))
        .max_w(rems(28.))
        .px_6()
        .py_5()
        .flex()
        .flex_col()
        .gap_3()
        .debug_selector({
            let selector = selector.clone();
            move || selector
        })
        .child(header(entry, registry, true, cx))
        .children(body(entry, true))
        .children(actions(entry, registry));
    ui::pop_in(SharedString::from(selector), card).into_any_element()
}
