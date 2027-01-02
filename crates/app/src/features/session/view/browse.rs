//! Keyboard navigation of the session's existing virtualized transcript.

use gpui_kit::*;

use super::{SessionView, language, ui};
use crate::features::session::Abort;

#[derive(Default)]
pub(in crate::features::session) struct Browse {
    pending_g: bool,
}

impl SessionView {
    pub(in crate::features::session) fn leave_browse(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.browse = None;
        self.focus_composer(window, cx);
        cx.notify();
    }

    pub(in crate::features::session) fn browse_key(
        &mut self,
        key: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let m = &key.modifiers;
        if self.browse.is_none() {
            if !m.alt || m.control || m.platform || m.shift || key.key != "v" {
                return false;
            }
            if !self.composer.focus_handle(cx).is_focused(window)
                || window.has_pending_keystrokes()
                || !self.extension.dialogs.is_empty()
                || self.live.model_picker
                || self.live.history_picker
                || self.live.effort_picker
                || self.live.link_menu.is_some()
                || self.usage.context_details_open
                || self.genui.expanded().is_some()
                || self.slash_menu_open(cx)
            {
                return false;
            }
            // Move the input target, not the caret. Even IME and paste must
            // no longer reach the draft while reading.
            self.browse = Some(Browse::default());
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return true;
        }
        if !self.focus_handle.is_focused(window) || !self.extension.dialogs.is_empty() {
            return false;
        }
        let Some(browse) = self.browse.as_mut() else {
            return false;
        };
        let pending_g = std::mem::take(&mut browse.pending_g);
        if m.platform || m.alt {
            return false;
        }
        let state = self.list.state();
        let page = state.viewport_bounds().size.height;
        let line = window.line_height();
        let delta = match (m.control, m.shift, key.key.as_str()) {
            (false, false, "escape") => {
                // Use the same held-key and settling protection as dialogs.
                self.abort(&Abort, window, cx);
                return true;
            }
            (false, false, "i") => {
                self.leave_browse(window, cx);
                return true;
            }
            (false, false, "g") if !pending_g => {
                browse.pending_g = true;
                return true;
            }
            (false, false, "g" | "home") => {
                state.scroll_to(ListOffset {
                    item_ix: 0,
                    offset_in_item: px(0.),
                });
                None
            }
            (false, true, "g") | (false, _, "G") | (false, false, "end") => {
                self.list.scroll_to_end();
                None
            }
            (false, false, "j" | "down") => Some(line),
            (false, false, "k" | "up") => Some(-line),
            (true, false, "d") => Some(page * 0.5),
            (true, false, "u") => Some(-page * 0.5),
            (true, false, "f") | (false, false, "pagedown") => Some(page),
            (true, false, "b") | (false, false, "pageup") => Some(-page),
            _ => return !m.control,
        };
        self.on_user_scroll(cx);
        if let Some(delta) = delta {
            state.scroll_by(delta);
            // Wheel events use the opposite sign to ListState offsets.
            self.page_on_scroll(-delta, cx);
        }
        cx.notify();
        true
    }

    pub(super) fn render_browse(&self, cx: &App) -> Option<AnyElement> {
        self.browse.as_ref()?;
        Some(
            div()
                .debug_selector(|| "browse-mode".into())
                .absolute()
                .bottom(rems(0.75))
                .left(rems(1.))
                .max_w_full()
                .rounded_lg()
                .bg(ui::surface())
                .text_color(ui::fg())
                .text_sm()
                .px_2()
                .py_1()
                .child(language::text(cx, "session.view.browse_mode"))
                .into_any_element(),
        )
    }
}
