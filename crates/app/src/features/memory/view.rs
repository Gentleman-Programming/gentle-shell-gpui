//! The memory screen: observation list, detail pane, search and scope.

use crate::shared::button::ActionButton;
use gentle_core::engram::{SectionKind, parse_sections};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{MemoryEvent, MemoryView};
use crate::shared::language;
use crate::shared::ui;

fn kind_color(kind: &str) -> Hsla {
    match kind.trim().to_ascii_lowercase().as_str() {
        "bugfix" | "bug" => ui::danger(),
        "decision" => ui::purple(),
        "architecture" => ui::info(),
        "discovery" | "learning" => ui::teal(),
        "pattern" => ui::success(),
        "config" | "preference" => ui::warning(),
        "session_summary" | "summary" => ui::champagne(),
        _ => ui::petal(),
    }
}

fn section_color(kind: SectionKind) -> Hsla {
    match kind {
        SectionKind::What => ui::info(),
        SectionKind::Why => ui::purple(),
        SectionKind::Where => ui::teal(),
        SectionKind::Learned => ui::success(),
    }
}

impl Render for MemoryView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self
            .selected
            .and_then(|id| self.items.iter().find(|o| o.id == id))
            .cloned();
        // The rows are the scroll area's own children, so `list_scroll` can
        // bring the memory the screen opened on into view.
        let rows: Vec<AnyElement> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let id = o.id;
                let active = self.selected == Some(id);
                let row = v_flex()
                    .id(("memory", id as u64))
                    .px_3()
                    .py_2()
                    .gap_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .border_1()
                    .border_color(transparent_black())
                    .when(active, |d| {
                        d.bg(ui::raised()).border_color(ui::border_strong())
                    })
                    .when(!active, |d| d.hover(|d| d.bg(ui::surface_hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(id);
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .child(ui::chip(o.kind.clone(), kind_color(&o.kind)).flex_shrink_0())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .text_color(ui::fg())
                                    .child(o.title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(ui::faint())
                            .child(format!(
                                "{}{}",
                                o.updated_at
                                    .get(..16)
                                    .unwrap_or(&o.updated_at)
                                    .replace('T', " "),
                                o.project
                                    .as_ref()
                                    .filter(|_| self.all_projects)
                                    .map(|p| format!(" · {p}"))
                                    .unwrap_or_default()
                            )),
                    );
                ui::appear(("memory-row", i), div().child(row)).into_any_element()
            })
            .collect();

        let body: AnyElement = if let Some(error) = &self.error {
            div()
                .p_4()
                .child(
                    h_flex()
                        .items_start()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(ui::danger().opacity(0.08))
                        .border_1()
                        .border_color(ui::danger().opacity(0.22))
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .small()
                                .text_color(ui::danger())
                                .mt_0p5(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_sm()
                                .text_color(ui::danger())
                                .child(error.clone()),
                        ),
                )
                .into_any_element()
        } else if self.items.is_empty() && !self.loading {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_8()
                .child(Icon::new(IconName::Brain).text_color(ui::faint()))
                .child(
                    div()
                        .max_w(rems(420. / 16.))
                        .text_center()
                        .text_sm()
                        .text_color(ui::muted())
                        .child(if self.listed.is_empty() {
                            language::text(cx, "memory.empty.nothing")
                        } else {
                            language::text(cx, "memory.empty.no_match")
                        }),
                )
                .into_any_element()
        } else {
            let layout = if self.docked { v_flex() } else { h_flex() };
            layout
                .size_full()
                .min_h_0()
                .items_start()
                .child(
                    div()
                        .relative()
                        .when(self.docked, |d| d.w_full().h(relative(0.4)).min_h_0())
                        .when(!self.docked, |d| {
                            d.w(relative(0.4))
                                .min_w(rems(220. / 16.))
                                .max_w(rems(340. / 16.))
                                .h_full()
                        })
                        .flex_shrink_0()
                        .child(
                            div()
                                .id("memory-list")
                                .debug_selector(|| "memory-list".into())
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.list_scroll)
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .p_2()
                                .children(rows)
                                .when(self.more, |d| {
                                    d.child(
                                        h_flex().pt_1().child(
                                            ActionButton::new("memory-more")
                                                .small()
                                                .ghost()
                                                .icon(Icon::new(IconName::ChevronDown))
                                                .label(language::text(cx, "memory.load_more"))
                                                .loading(self.loading)
                                                .on_click(
                                                    cx.listener(|this, _, _, cx| {
                                                        this.load_more(cx)
                                                    }),
                                                ),
                                        ),
                                    )
                                }),
                        )
                        .vertical_scrollbar(&self.list_scroll),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .when(self.docked, |d| d.w_full().border_t_1())
                        .when(!self.docked, |d| d.h_full().border_l_1())
                        .border_color(ui::border())
                        .child(
                            v_flex()
                                .id("memory-detail")
                                .debug_selector(|| "memory-detail".into())
                                .size_full()
                                .when(self.docked, |d| d.p_3())
                                .when(!self.docked, |d| d.p_5())
                                .overflow_y_scroll()
                                .track_scroll(&self.detail_scroll)
                                .gap_3()
                                .when_some(selected, |d, o| {
                                    d.child(
                                        div()
                                            .text_lg()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(ui::fg())
                                            .child(o.title.clone()),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_wrap()
                                            .gap_1()
                                            .child(ui::chip(format!("#{}", o.id), ui::faint()))
                                            .child(ui::chip(o.kind.clone(), kind_color(&o.kind)))
                                            .when(!o.scope.is_empty(), |d| {
                                                d.child(ui::chip(o.scope.clone(), ui::petal()))
                                            })
                                            .when_some(o.topic_key.clone(), |d, k| {
                                                d.child(ui::chip(k, ui::champagne()))
                                            })
                                            .when(o.revision_count > 0, |d| {
                                                d.child(ui::chip(
                                                    format!(
                                                        "{} {}",
                                                        o.revision_count,
                                                        language::text(cx, "memory.revisions")
                                                    ),
                                                    ui::muted(),
                                                ))
                                            }),
                                    )
                                    .child(
                                        if let Some(sections) = parse_sections(&o.content) {
                                            ui::card()
                                                .p_4()
                                                .gap_4()
                                                .children(sections.into_iter().enumerate().map(
                                                    |(idx, section)| {
                                                        let color = section_color(section.kind);
                                                        v_flex()
                                                    .gap_1p5()
                                                    .child(h_flex().child(ui::chip(
                                                        section.kind.label(),
                                                        color,
                                                    )))
                                                    .child(
                                                        div().text_sm().text_color(ui::fg()).child(
                                                            TextView::markdown(
                                                                SharedString::from(format!(
                                                                    "memory-sec-{}-{}",
                                                                    o.id, idx
                                                                )),
                                                                section.body,
                                                            )
                                                            .selectable(true)
                                                            .style(ui::prose_style())
                                                            .list_style(ui::prose_list_style()),
                                                        ),
                                                    )
                                                    },
                                                ))
                                                .into_any_element()
                                        } else {
                                            ui::card()
                                                .p_4()
                                                .child(
                                                    div().text_sm().text_color(ui::fg()).child(
                                                        TextView::markdown(
                                                            SharedString::from(format!(
                                                                "memory-body-{}",
                                                                o.id
                                                            )),
                                                            o.content.clone(),
                                                        )
                                                        .selectable(true)
                                                        .style(ui::prose_style())
                                                        .list_style(ui::prose_list_style()),
                                                    ),
                                                )
                                                .into_any_element()
                                        },
                                    )
                                }),
                        )
                        .vertical_scrollbar(&self.detail_scroll),
                )
                .into_any_element()
        };

        let all = self.all_projects;
        let (backdrop, panel) = ui::workspace_screen(None);
        let panel = if self.docked {
            v_flex().size_full().min_h_0()
        } else {
            panel.max_w(rems(1100. / 16.))
        };
        let panel = panel
            .child(
                ui::screen_header()
                    .child(Icon::new(IconName::Brain).small().text_color(ui::muted()))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ui::fg())
                            .child(language::text(cx, "memory.title")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(ui::muted())
                            .child(match (&self.project, all) {
                                (_, true) => language::text(cx, "memory.header.all_projects"),
                                (Some(p), false) => format!("Engram · {p}"),
                                (None, false) => "Engram".to_string(),
                            }),
                    )
                    .when(self.loading, |d| {
                        d.child(Spinner::new().small().color(ui::accent()))
                    })
                    .child(
                        ActionButton::new("memory-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::X))
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(MemoryEvent::Close))),
                    ),
            )
            .child(
                (if self.docked { v_flex() } else { h_flex() })
                    .flex_none()
                    .px_4()
                    .py_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(ui::border())
                    .child(
                        ui::field()
                            .flex_1()
                            .min_w_0()
                            .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
                            .child(Input::new(&self.query).appearance(false).small()),
                    )
                    // Scope and reload share a row: docked, under the search,
                    // the reload takes the row's free end instead of a row
                    // of its own.
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .justify_between()
                            .child({
                                let scope = vec![
                                    language::text(cx, "memory.scope.this_project"),
                                    language::text(cx, "memory.scope.all_projects"),
                                ];
                                ui::segmented(
                                    "memory-scope",
                                    &scope,
                                    Some(usize::from(all)),
                                    cx.listener(|this, index: &usize, _, cx| {
                                        let all = *index == 1;
                                        if this.all_projects != all {
                                            this.all_projects = all;
                                            this.reload(cx);
                                        }
                                    }),
                                )
                                .debug_selector(|| "memory-scope".into())
                            })
                            .child(
                                ActionButton::new("memory-refresh")
                                    .debug_selector(|| "memory-refresh".into())
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::RefreshCw))
                                    .tooltip(language::text(cx, "memory.reload"))
                                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                            ),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body));
        if self.docked {
            panel.into_any_element()
        } else {
            backdrop
                .occlude()
                .child(ui::pop_in("memory-screen", panel))
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use gentle_core::engram::{MemoryTarget, Observation};
    use gpui_kit::component::Theme;
    use gpui_kit::component::scroll::ScrollbarMode;
    use gpui_kit::{
        AppContext as _, Bounds, Context, Entity, IntoElement, Modifiers, MouseButton,
        ParentElement as _, Pixels, Point, Render, Styled as _, Task, TestAppContext,
        VisualTestContext, Window, div, point, px,
    };

    use super::MemoryView;

    /// The memory screen at a fixed size, so its layout doesn't depend on
    /// the test display.
    struct Host(Entity<MemoryView>, Pixels);

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().w(self.1).h(px(700.)).child(self.0.clone())
        }
    }

    fn observation(id: i64) -> Observation {
        Observation {
            id,
            kind: "decision".into(),
            title: format!("Memory {id}"),
            content: (0..120).map(|line| format!("Line {line}\n\n")).collect(),
            project: Some("shop".into()),
            scope: "project".into(),
            topic_key: None,
            revision_count: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    /// The screen showing 40 long memories, without asking Engram: the load
    /// `new` starts is dropped before it runs.
    fn open(
        cx: &mut TestAppContext,
        docked: bool,
        width: f32,
    ) -> (Entity<MemoryView>, &mut VisualTestContext) {
        let (host, cx) = cx.add_window_view(|window, cx| {
            let memory = cx.new(|cx| {
                let cwd = std::env::temp_dir();
                let mut view = if docked {
                    MemoryView::new_docked(cwd, window, cx)
                } else {
                    MemoryView::new(cwd, MemoryTarget::default(), window, cx)
                };
                view._load = Task::ready(());
                view.loading = false;
                view.items = (1..=40).map(observation).collect();
                view.selected = Some(1);
                view
            });
            Host(memory, px(width))
        });
        let memory = host.read_with(cx, |host, _| host.0.clone());
        draw(cx);
        (memory, cx)
    }

    fn init(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| Theme::set_scrollbar_mode(ScrollbarMode::Always, cx));
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
        cx.debug_bounds(selector).expect(selector)
    }

    /// A press near the bottom of the pane's right edge, where its
    /// scrollbar's track runs.
    fn press_track(cx: &mut VisualTestContext, pane: Bounds<Pixels>) {
        let at: Point<Pixels> = point(pane.right() - px(6.), pane.bottom() - px(8.));
        cx.simulate_mouse_move(at, None, Modifiers::default());
        draw(cx);
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        draw(cx);
    }

    /// S10: the list and the detail each show a scrollbar, so a press on
    /// its track scrolls that pane, and only that one.
    #[gpui_kit::test]
    fn list_and_detail_scroll_from_their_own_scrollbar(cx: &mut TestAppContext) {
        init(cx);
        for (docked, width) in [(true, 320.), (false, 1000.)] {
            let (memory, cx) = open(cx, docked, width);
            let offsets = |cx: &mut VisualTestContext| {
                memory.read_with(cx, |view, _| {
                    (view.list_scroll.offset().y, view.detail_scroll.offset().y)
                })
            };
            assert_eq!(offsets(cx), (px(0.), px(0.)), "docked: {docked}");

            let list = bounds(cx, "memory-list");
            press_track(cx, list);
            let (list_offset, detail_offset) = offsets(cx);
            assert!(list_offset < px(0.), "docked: {docked}: {list_offset:?}");
            assert_eq!(detail_offset, px(0.), "docked: {docked}");

            let detail = bounds(cx, "memory-detail");
            press_track(cx, detail);
            let (list_after, detail_offset) = offsets(cx);
            assert_eq!(list_after, list_offset, "docked: {docked}");
            assert!(
                detail_offset < px(0.),
                "docked: {docked}: {detail_offset:?}"
            );
        }
    }

    /// S11: Reload sits on the scope's row, after it, both docked (under
    /// the search) and in the screen (beside the search).
    #[gpui_kit::test]
    fn reload_sits_on_the_scope_row(cx: &mut TestAppContext) {
        init(cx);
        for (docked, width) in [(true, 320.), (false, 1000.)] {
            let (_, cx) = open(cx, docked, width);
            let scope = bounds(cx, "memory-scope");
            let refresh = bounds(cx, "memory-refresh");
            let middle = refresh.center().y;
            assert!(
                scope.top() <= middle && middle <= scope.bottom(),
                "docked: {docked}: scope {scope:?}, refresh {refresh:?}"
            );
            assert!(
                refresh.left() >= scope.right(),
                "docked: {docked}: scope {scope:?}, refresh {refresh:?}"
            );
            assert!(refresh.right() <= px(width), "docked: {docked}");
        }
    }
}
