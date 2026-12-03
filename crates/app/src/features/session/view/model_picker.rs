//! The composer's model picker: trigger, searchable list and its keys.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::features::session::SessionView;
use crate::features::session::state::{BackendStatus, ModelInfo};
use crate::shared::ui;
use gentle_core::transcript::format_tokens;

pub(crate) fn shared_model_button(label: String, dot: Hsla, narrow: bool, enabled: bool) -> Button {
    Button::new("model")
            .ghost()
            .xsmall()
            .text_color(if enabled { ui::info() } else { ui::faint() })
            .tooltip(if enabled { "Choose model" } else { "Model selection unavailable on original agent" })
            .child(div().size(rems(7. / 16.)).rounded_full().bg(if enabled { dot } else { ui::faint() }))
            .child(
                div()
                    .min_w_0()
                    .when(narrow, |d| d.max_w(rems(120. / 16.)))
                    .truncate()
                    .child(label),
            )
            .dropdown_caret(true)
            .disabled(!enabled)
}

impl SessionView {
    fn filtered_models(&self, cx: &App) -> Vec<ModelInfo> {
        let query = self.model_search.read(cx).value().trim().to_lowercase();
        self.ordered_models()
            .into_iter()
            .filter(|m| {
                query.is_empty()
                    || m.name.to_lowercase().contains(&query)
                    || m.id.to_lowercase().contains(&query)
                    || m.provider.to_lowercase().contains(&query)
            })
            .collect()
    }

    pub(crate) fn set_model_picker(
        &mut self,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.live.model_picker == open {
            return;
        }
        self.live.model_picker = open;
        if open {
            self.live.effort_picker = false;
            self.usage.context_details_open = false;
            self.usage.session_details_expanded = false;
            self.live.model_query.clear();
            self.model_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
                state.focus(window, cx);
            });
            self.live.model_cursor = self
                .models
                .current
                .as_ref()
                .and_then(|current| self.ordered_models().iter().position(|m| m == current))
                .unwrap_or(0);
        } else {
            self.focus_composer(window, cx);
        }
        cx.notify();
    }

    /// The search text changed: highlight the first match again.
    pub(in crate::features::session) fn model_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.model_search.read(cx).value().to_string();
        if query != self.live.model_query {
            self.live.model_query = query;
            self.live.model_cursor = 0;
        }
        cx.notify();
    }

    /// ↑/↓/Enter/Esc while the model picker is open. Runs as a keystroke
    /// interceptor so it wins over the focused search field.
    pub(in crate::features::session) fn model_picker_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.live.model_picker {
            return false;
        }
        let m = &keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return false;
        }
        let models = self.filtered_models(cx);
        let n = models.len();
        let cursor = self.live.model_cursor.min(n.saturating_sub(1));
        match keystroke.key.as_str() {
            "up" | "down" if n > 0 => {
                let next = if keystroke.key == "up" {
                    (cursor + n - 1) % n
                } else {
                    (cursor + 1) % n
                };
                self.live.model_cursor = next;
                // Rows sit between provider headers in the scrolled list.
                let headers = 1 + models[1..=next]
                    .iter()
                    .zip(&models[..next])
                    .filter(|(a, b)| a.provider != b.provider)
                    .count();
                self.live.model_scroll.scroll_to_item(next + headers);
            }
            "enter" => {
                if let Some(model) = models.get(cursor) {
                    self.pick_model(model.clone(), window, cx);
                }
            }
            "escape" => {
                self.set_model_picker(false, window, cx);
                self.live.escape_closed = Some(std::time::Instant::now());
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    fn pick_model(&mut self, model: ModelInfo, window: &mut Window, cx: &mut Context<Self>) {
        self.set_model_picker(false, window, cx);
        if self.models.current.as_ref() != Some(&model) {
            self.set_model(model, cx);
        }
    }

    pub(super) fn render_model_picker(
        &self,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let label = self
            .models
            .current
            .as_ref()
            .map(|m| m.name.clone())
            .unwrap_or_else(|| "No model".into());
        let dot = self
            .models
            .current
            .as_ref()
            .map_or(ui::faint(), |m| ui::provider_color(&m.provider));
        let trigger = shared_model_button(label, dot, narrow, true);

        let models = self.filtered_models(cx);
        let cursor = self.live.model_cursor.min(models.len().saturating_sub(1));
        let current = self.models.current.clone();
        let search = self.model_search.clone();
        let has_any = !self.models.available.is_empty();
        let loading = models_loading(self.models.loaded, &self.backend.status);
        let (empty_message, show_sign_in) = model_picker_empty_state(loading, has_any);
        // A tab in a backend signs in there: say where.
        let empty_message = match &self.runs_on {
            Some(choice)
                if !has_any && !loading && *choice != gentle_core::backend::Backend::Local =>
            {
                format!(
                    "No models yet. Gentle Shell on {} signs in there: /login.",
                    choice.label()
                )
            }
            _ => empty_message.to_string(),
        };
        let content_weak = weak.clone();
        let scroll = self.live.model_scroll.clone();

        Popover::new("model-picker")
            .anchor(Anchor::BottomLeft)
            .trigger(trigger)
            .open(self.live.model_picker)
            .track_focus(&self.model_search.focus_handle(cx))
            .on_open_change(move |open, window, cx| {
                let _ = weak.update(cx, |this, cx| this.set_model_picker(*open, window, cx));
            })
            .w(rems(380. / 16.))
            .appearance(false)
            .content(move |_, _, cx| {
                let choose = content_weak.clone();
                let sign_in = content_weak.clone();
                shared_model_picker_content(&models, current.as_ref(), cursor, &search, &scroll, &empty_message, has_any, show_sign_in,
                    std::rc::Rc::new(move |pick, window, cx| { let _ = choose.update(cx, |this,cx| this.pick_model(pick, window, cx)); }),
                    std::rc::Rc::new(move |window,cx| { let _ = sign_in.update(cx, |this,cx| { this.set_model_picker(false,window,cx); cx.emit(crate::features::session::SessionEvent::OpenProviders); }); }), cx)

            })
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn shared_model_picker_content(
    models: &[ModelInfo], current: Option<&ModelInfo>, cursor: usize,
    search: &Entity<gpui_kit::component::input::InputState>, scroll: &ScrollHandle,
    empty_message: &str, has_any: bool, show_sign_in: bool,
    choose: std::rc::Rc<dyn Fn(ModelInfo, &mut Window, &mut App)>,
    sign_in: std::rc::Rc<dyn Fn(&mut Window, &mut App)>, cx: &mut Context<gpui_kit::component::popover::PopoverState>,
) -> AnyElement {
                let mut list = v_flex()
                    .id("model-list")
                    .max_h(rems(340. / 16.))
                    .overflow_y_scroll()
                    .track_scroll(scroll)
                    .px(rems(6. / 16.));
                let mut provider = "";
                for (i, model) in models.iter().enumerate() {
                    if model.provider != provider {
                        provider = &model.provider;
                        list = list.child(
                            h_flex()
                                .gap_1p5()
                                .px_2()
                                .pt_2()
                                .pb_1()
                                .child(
                                    div()
                                        .size(rems(6. / 16.))
                                        .rounded_full()
                                        .bg(ui::provider_color(provider)),
                                )
                                .child(ui::section_label(provider.to_string())),
                        );
                    }
                    let is_current = current.is_some_and(|current| current.provider == model.provider && current.id == model.id);
                    let pick = model.clone();
                    let choose = choose.clone();
                    list = list.child(
                        h_flex()
                            .id(("model-row", i))
                            .relative()
                            .w_full()
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .rounded(rems(ui::ISLAND_ROW / 16.))
                            .cursor_pointer()
                            .hover(|s| s.bg(ui::surface_hover()))
                            .when(i == cursor, |this| this.bg(ui::surface_hover()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(rems(13. / 16.))
                                    .text_color(if is_current { ui::accent() } else { ui::fg() })
                                    .child(model.name.clone()),
                            )
                            .when(model.context_window > 0, |this| {
                                this.child(
                                    ui::chip(format_tokens(model.context_window), ui::muted())
                                        .border_0()
                                        .rounded_full(),
                                )
                            })
                            .when(model.reasoning, |this| {
                                this.child(
                                    ui::chip("reasoning", ui::petal()).border_0().rounded_full(),
                                )
                            })
                            .when(is_current, |this| {
                                this.child(
                                    Icon::new(IconName::Check).xsmall().text_color(ui::accent()),
                                )
                            })
                            .on_click(move |_, window, cx| {
                                choose(pick.clone(), window, cx);
                            }),
                    );
                }
                if models.is_empty() {
                    list = list.child(
                        div()
                            .px_3()
                            .py_4()
                            .text_size(rems(12. / 16.))
                            .text_color(ui::faint())
                            .child(empty_message.to_owned()),
                    );
                }
                let sign_in = sign_in.clone();
                let content = v_flex()
                    .w_full()
                    .font_family(cx.theme().font_family.clone())
                    .text_color(ui::fg())
                    .child(
                        div().p(rems(6. / 16.)).child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .h(rems(36. / 16.))
                                .px_3()
                                .rounded(rems(ui::ISLAND_ROW / 16.))
                                .bg(ui::well())
                                .child(Icon::new(IconName::Search).xsmall().text_color(ui::faint()))
                                .child(div().flex_1().child(Input::new(search).appearance(false))),
                        ),
                    )
                    .child(list)
                    .children(show_sign_in.then(|| {
                        div().p(rems(6. / 16.)).child(
                            Button::new("picker-sign-in")
                                .ghost()
                                .small()
                                .w_full()
                                .icon(Icon::new(IconName::LogIn))
                                .label(if has_any {
                                    "Sign in to another provider…"
                                } else {
                                    "Sign in to a provider…"
                                })
                                .on_click(move |_, window, cx| {
                                    sign_in(window, cx);
                                }),
                        )
                    }));
                ui::island(cx)
                    .w_full()
                    .child(ui::popover_in(
                        ElementId::Name("model-picker-in".into()),
                        content,
                    ))
                    .into_any_element()
}

/// The list is still on its way only while the backend can answer; once it
/// failed or exited, `loaded` would stay `false` for good.
fn models_loading(loaded: bool, status: &BackendStatus) -> bool {
    !loaded && matches!(status, BackendStatus::Starting | BackendStatus::Ready(_))
}

fn model_picker_empty_state(loading: bool, has_any: bool) -> (&'static str, bool) {
    if has_any {
        ("No models match.", true)
    } else if loading {
        ("Loading models…", false)
    } else {
        ("No models yet. Sign in to a provider.", true)
    }
}

#[cfg(test)]
mod tests {
    use super::{model_picker_empty_state, models_loading};
    use crate::features::session::state::BackendStatus;

    #[test]
    fn model_picker_empty_state_loading() {
        assert_eq!(
            model_picker_empty_state(true, false),
            ("Loading models…", false)
        );
    }

    #[test]
    fn model_picker_empty_state_preserves_loaded_and_search_states() {
        assert_eq!(
            model_picker_empty_state(false, false),
            ("No models yet. Sign in to a provider.", true)
        );
        for loading in [false, true] {
            assert_eq!(
                model_picker_empty_state(loading, true),
                ("No models match.", true)
            );
        }
    }

    #[test]
    fn models_loading_only_while_the_backend_can_still_answer() {
        assert!(models_loading(false, &BackendStatus::Starting));
        assert!(!models_loading(true, &BackendStatus::Starting));
        // A backend that never answers must not leave the picker loading.
        assert!(!models_loading(
            false,
            &BackendStatus::Failed("not installed".into())
        ));
        assert!(!models_loading(false, &BackendStatus::Exited(Some(1))));
        assert!(!models_loading(false, &BackendStatus::Exited(None)));
    }
}
