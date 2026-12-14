//! Dictation's Bubble page: how the recording bubble looks on this desktop
//! (`features::dictation::look`, saved in the app's `settings.json`; the
//! phone keeps its own). A live preview first: the real bubble, its wave
//! moving with a sample voice (`gentle_core::dictation::preview_levels`,
//! held still with reduced motion) and following every change at once.
//! Then the wave (its style, each drawn beside its name, and its color:
//! the theme's accent or one picked) and the bubble itself (size, shape,
//! whether it shows the time and Stop and Cancel).

use gentle_core::dictation::{
    BubbleColor, BubbleShape, BubbleSize, ShortcutMode, WaveStyle, preview_levels,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::SettingsView;
use super::dictation::choice;
use super::layout::{section_described, setting, stacked, switch};
use crate::features::dictation::bubble::{self, BARS, Shown};
use crate::features::dictation::{look, shortcut};
use crate::shared::{language, ui};

/// How many levels the preview's sample voice gives: one per bar from the
/// middle out, as the microphone's.
const LEVELS: usize = BARS / 2 + 1;

/// How long the preview's recording has run, as its clock shows.
const PREVIEW_MS: u64 = 7_000;

/// The moment of the sample voice each style's row draws (a still shape
/// with some rise and fall).
const SAMPLE_AT: f32 = 0.37;

/// Each wave style's name and what it looks like, as catalog keys.
fn wave_keys(style: WaveStyle) -> (&'static str, &'static str) {
    match style {
        WaveStyle::Bars => (
            "settings.dictation.bubble.wave_bars",
            "settings.dictation.bubble.wave_bars_detail",
        ),
        WaveStyle::Mirrored => (
            "settings.dictation.bubble.wave_mirrored",
            "settings.dictation.bubble.wave_mirrored_detail",
        ),
        WaveStyle::Line => (
            "settings.dictation.bubble.wave_line",
            "settings.dictation.bubble.wave_line_detail",
        ),
        WaveStyle::Dots => (
            "settings.dictation.bubble.wave_dots",
            "settings.dictation.bubble.wave_dots_detail",
        ),
        WaveStyle::Ring => (
            "settings.dictation.bubble.wave_ring",
            "settings.dictation.bubble.wave_ring_detail",
        ),
    }
}

fn size_key(size: BubbleSize) -> &'static str {
    match size {
        BubbleSize::Compact => "settings.dictation.bubble.size_compact",
        BubbleSize::Normal => "settings.dictation.bubble.size_normal",
        BubbleSize::Large => "settings.dictation.bubble.size_large",
    }
}

/// Each shape's name and what it means, as catalog keys.
fn shape_keys(shape: BubbleShape) -> (&'static str, &'static str) {
    match shape {
        BubbleShape::Rounded => (
            "settings.dictation.bubble.shape_rounded",
            "settings.dictation.bubble.shape_rounded_summary",
        ),
        BubbleShape::Pill => (
            "settings.dictation.bubble.shape_pill",
            "settings.dictation.bubble.shape_pill_summary",
        ),
    }
}

/// Each color choice's name and what it means, as catalog keys.
fn color_keys(color: BubbleColor) -> (&'static str, &'static str) {
    match color {
        BubbleColor::Accent => (
            "settings.dictation.bubble.color_accent",
            "settings.dictation.bubble.color_accent_summary",
        ),
        BubbleColor::Custom => (
            "settings.dictation.bubble.color_custom",
            "settings.dictation.bubble.color_custom_summary",
        ),
    }
}

/// The wave's custom color: the picker, seeded with the saved color (else
/// the accent, so a first pick starts from what the bubble shows).
pub(super) struct BubbleColorPicker {
    picker: Entity<ColorPickerState>,
    _change: Subscription,
}

impl BubbleColorPicker {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        let style = look::current(cx);
        let initial = style
            .custom_color
            .map_or_else(ui::petal, |color| rgb(color).into());
        let picker = cx.new(|cx| ColorPickerState::new(window, cx).default_value(initial));
        let change = cx.subscribe(&picker, |_, _, event: &ColorPickerEvent, cx| {
            let ColorPickerEvent::Change(Some(color)) = event else {
                return;
            };
            look::pick_color(*color, cx);
            cx.notify();
        });
        Self {
            picker,
            _change: change,
        }
    }
}

impl SettingsView {
    /// The bubble as it looks now: the real one, recording a sample voice
    /// (still with reduced motion), with how the voice toggle's keys stop
    /// it in the mode chosen.
    pub(super) fn dictation_bubble_section(&self, cx: &mut Context<Self>) -> Div {
        let style = look::current(cx);
        let levels = preview_levels(ui::live_clock(), LEVELS);
        let wave = bubble::wave(&levels, cx.reduce_motion(), &style);
        let hint = crate::features::session::voice_stop_hint(
            match shortcut::current(cx) {
                ShortcutMode::Toggle => "dictation.bubble.press_again",
                ShortcutMode::Hold => "dictation.bubble.release",
            },
            cx,
        );
        let preview = bubble::bubble(
            "dictation-preview",
            Shown::Recording {
                elapsed_ms: PREVIEW_MS,
            },
            wave,
            false,
            hint.map(Into::into),
            &style,
            |_, _, _| {},
            Some(Box::new(|_, _, _| {})),
            cx,
        );
        section_described(
            IconName::MessageCircle,
            language::text(cx, "settings.dictation.bubble.section"),
            language::text(cx, "settings.dictation.bubble.description"),
        )
        .child(stacked(
            language::text(cx, "settings.dictation.bubble.preview"),
            Some(language::text(cx, "settings.dictation.bubble.preview_hint").into()),
            h_flex()
                .debug_selector(|| "dictation-bubble-preview".into())
                .w_full()
                .min_w_0()
                .justify_center()
                .px_3()
                .py_5()
                .rounded_lg()
                .bg(ui::well())
                .child(preview.max_w_full()),
        ))
    }

    /// The wave: its style (each drawn beside its name, in the chosen
    /// color) and its color, the theme's accent or one picked.
    pub(super) fn dictation_wave_section(&self, cx: &mut Context<Self>) -> Div {
        let style = look::current(cx);
        let sample = preview_levels(SAMPLE_AT, LEVELS);
        let rows =
            WaveStyle::ALL
                .iter()
                .enumerate()
                .fold(v_flex().gap_0p5(), |list, (ix, wave)| {
                    let (title, detail) = wave_keys(*wave);
                    let shape = ui::still(|| {
                        ui::voice_wave(
                            &bubble::wave_heights(&sample, false),
                            look::color(&style),
                            *wave,
                            BubbleSize::Normal.wave_box(),
                        )
                    });
                    let chosen = *wave;
                    list.child(
                        choice(
                            ("dictation-bubble-wave", ix),
                            *wave == style.wave,
                            true,
                            language::text(cx, title),
                            Some(language::text(cx, detail)),
                            Some(div().child(shape)),
                            move |_, _, cx| look::update(cx, |style| style.wave = chosen),
                        )
                        .debug_selector(move || format!("dictation-bubble-wave-{ix}")),
                    )
                });
        let colors: Vec<String> = BubbleColor::ALL
            .iter()
            .map(|color| language::text(cx, color_keys(*color).0))
            .collect();
        section_described(
            IconName::AudioLines,
            language::text(cx, "settings.dictation.bubble.wave_section"),
            language::text(cx, "settings.dictation.bubble.wave_description"),
        )
        .child(stacked(
            language::text(cx, "settings.dictation.bubble.wave"),
            None,
            rows,
        ))
        .child(setting(
            language::text(cx, "settings.dictation.bubble.color"),
            Some(language::text(cx, color_keys(style.color).1).into()),
            h_flex()
                .debug_selector(|| "dictation-bubble-color".into())
                .gap_2()
                .child(ui::segmented(
                    "dictation-bubble-color",
                    &colors,
                    BubbleColor::ALL.iter().position(|c| *c == style.color),
                    |index: &usize, _, cx| {
                        let color = BubbleColor::ALL[*index];
                        look::update(cx, |style| style.color = color);
                    },
                )),
        ))
        // On a row of its own, from the left: the picker's panel always
        // opens rightward, so at the row's right end it left the window.
        .when(style.color == BubbleColor::Custom, |section| {
            section.child(stacked(
                language::text(cx, "settings.dictation.bubble.color_picker"),
                None,
                div()
                    .debug_selector(|| "dictation-bubble-color-picker".into())
                    .child(
                        ColorPicker::new(&self.dictation.bubble_color.picker)
                            .small()
                            .accessibility_label(language::text(
                                cx,
                                "settings.dictation.bubble.color_picker",
                            )),
                    ),
            ))
        })
    }

    /// The bubble itself: its size and shape, and whether it shows the
    /// time and Stop and Cancel (the keys stop and cancel without them).
    pub(super) fn dictation_bubble_parts_section(&self, cx: &mut Context<Self>) -> Div {
        let style = look::current(cx);
        let sizes: Vec<String> = BubbleSize::ALL
            .iter()
            .map(|size| language::text(cx, size_key(*size)))
            .collect();
        let shapes: Vec<String> = BubbleShape::ALL
            .iter()
            .map(|shape| language::text(cx, shape_keys(*shape).0))
            .collect();
        section_described(
            IconName::Maximize2,
            language::text(cx, "settings.dictation.bubble.parts_section"),
            language::text(cx, "settings.dictation.bubble.parts_description"),
        )
        .child(setting(
            language::text(cx, "settings.dictation.bubble.size"),
            None,
            div()
                .debug_selector(|| "dictation-bubble-size".into())
                .child(ui::segmented(
                    "dictation-bubble-size",
                    &sizes,
                    BubbleSize::ALL.iter().position(|s| *s == style.size),
                    |index: &usize, _, cx| {
                        let size = BubbleSize::ALL[*index];
                        look::update(cx, |style| style.size = size);
                    },
                )),
        ))
        .child(setting(
            language::text(cx, "settings.dictation.bubble.shape"),
            Some(language::text(cx, shape_keys(style.shape).1).into()),
            div()
                .debug_selector(|| "dictation-bubble-shape".into())
                .child(ui::segmented(
                    "dictation-bubble-shape",
                    &shapes,
                    BubbleShape::ALL.iter().position(|s| *s == style.shape),
                    |index: &usize, _, cx| {
                        let shape = BubbleShape::ALL[*index];
                        look::update(cx, |style| style.shape = shape);
                    },
                )),
        ))
        .child(setting(
            language::text(cx, "settings.dictation.bubble.time"),
            Some(language::text(cx, "settings.dictation.bubble.time_hint").into()),
            div()
                .debug_selector(|| "dictation-bubble-time".into())
                .child(switch(
                    "dictation-bubble-time",
                    style.show_time,
                    |on: &bool, _, cx| {
                        let on = *on;
                        look::update(cx, |style| style.show_time = on);
                    },
                )),
        ))
        .child(setting(
            language::text(cx, "settings.dictation.bubble.buttons"),
            Some(language::text(cx, "settings.dictation.bubble.buttons_hint").into()),
            div()
                .debug_selector(|| "dictation-bubble-buttons".into())
                .child(switch(
                    "dictation-bubble-buttons",
                    style.show_buttons,
                    |on: &bool, _, cx| {
                        let on = *on;
                        look::update(cx, |style| style.show_buttons = on);
                    },
                )),
        ))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use gentle_core::dictation::{
        BUBBLE_SETTINGS_KEY, BubbleShape, BubbleSize, BubbleStyle, WaveStyle,
    };
    use gpui_kit::{
        Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, point, px, size,
    };

    use super::super::SettingsView;
    use super::super::navigation::SettingsPage;
    use crate::features::dictation::look;

    /// What the app's `settings.json` holds for the bubble's look.
    fn saved() -> Option<serde_json::Value> {
        let path = crate::shared::themes::store_path()?;
        crate::shared::themes::read_key(&path, BUBBLE_SETTINGS_KEY)
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// Scroll Configuration's body until `selector` sits in its middle,
    /// and say where it is.
    fn reveal(
        settings: &Entity<SettingsView>,
        selector: &'static str,
        cx: &mut VisualTestContext,
    ) -> Bounds<Pixels> {
        let body = cx.debug_bounds("settings-body").expect("the body");
        let target = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} on the page"));
        cx.update(|_, cx| {
            let scroll = &settings.read(cx).body_scroll;
            let offset = scroll.offset();
            scroll.set_offset(point(
                offset.x,
                (offset.y - (target.center().y - body.center().y)).min(px(0.)),
            ));
        });
        draw(cx);
        cx.debug_bounds(selector).unwrap()
    }

    fn click(settings: &Entity<SettingsView>, selector: &'static str, cx: &mut VisualTestContext) {
        let at = reveal(settings, selector, cx).center();
        cx.simulate_click(at, Modifiers::default());
        draw(cx);
    }

    /// Click option `ix` of `count` in the segmented control `selector`.
    fn pick(
        settings: &Entity<SettingsView>,
        selector: &'static str,
        ix: usize,
        count: usize,
        cx: &mut VisualTestContext,
    ) {
        let bounds = reveal(settings, selector, cx);
        let x = bounds.left() + bounds.size.width * ((ix as f32 + 0.5) / count as f32);
        cx.simulate_click(point(x, bounds.center().y), Modifiers::default());
        draw(cx);
    }

    /// S15: the preview is the real bubble in the look chosen, and follows
    /// each change at once: the wave style, the size (its wave grows),
    /// the time and the buttons.
    #[gpui::test]
    fn the_preview_follows_the_look(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation_bubble::tests::the_preview_follows_the_look",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.simulate_resize(size(px(1280.), px(2000.)));
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::DictationBubble, cx)
            });
            let _ = window.draw(cx);
        });
        let inside = |selector: &'static str, cx: &mut VisualTestContext| {
            let preview = cx.debug_bounds("dictation-bubble-preview").unwrap();
            cx.debug_bounds(selector)
                .is_some_and(|b| preview.contains(&b.center()))
        };
        // Today's bubble.
        assert!(inside("voice-wave-bars", &mut cx));
        let wave = cx.debug_bounds("dictation-preview-wave").unwrap();
        assert_eq!(wave.size, size(px(43.), px(20.)));
        for selector in [
            "dictation-preview-clock",
            "dictation-preview-hint",
            "dictation-preview-stop",
            "dictation-preview-cancel",
        ] {
            assert!(inside(selector, &mut cx), "{selector}");
        }

        for (ix, wave) in WaveStyle::ALL.iter().enumerate().rev() {
            let row: &'static str = [
                "dictation-bubble-wave-0",
                "dictation-bubble-wave-1",
                "dictation-bubble-wave-2",
                "dictation-bubble-wave-3",
                "dictation-bubble-wave-4",
            ][ix];
            click(&settings, row, &mut cx);
            let shown: &'static str = [
                "voice-wave-bars",
                "voice-wave-mirrored",
                "voice-wave-line",
                "voice-wave-dots",
                "voice-wave-ring",
            ][ix];
            assert!(inside(shown, &mut cx), "{wave:?} in the preview");
            cx.update(|_, cx| assert_eq!(look::current(cx).wave, *wave));
        }

        pick(&settings, "dictation-bubble-size", 2, 3, &mut cx);
        let large = cx.debug_bounds("dictation-preview-wave").unwrap();
        assert_eq!(large.size, size(px(56.), px(28.)), "the large wave");

        click(&settings, "dictation-bubble-time", &mut cx);
        assert!(!inside("dictation-preview-clock", &mut cx));
        assert!(!inside("dictation-preview-hint", &mut cx));
        click(&settings, "dictation-bubble-buttons", &mut cx);
        assert!(!inside("dictation-preview-stop", &mut cx));
        assert!(!inside("dictation-preview-cancel", &mut cx));
        assert!(inside("voice-wave-bars", &mut cx), "waves only");

        // Custom color: the picker shows, with room on its right for the
        // panel it opens there (it always opens rightward).
        assert!(cx.debug_bounds("dictation-bubble-color-picker").is_none());
        pick(&settings, "dictation-bubble-color", 1, 2, &mut cx);
        let picker = cx.debug_bounds("dictation-bubble-color-picker").unwrap();
        let width = cx.update(|window, _| window.viewport_size().width);
        assert!(
            picker.left() + px(300.) <= width,
            "the picker's panel would leave the window: picker at {:?}, window {width:?}",
            picker.left()
        );
    }

    /// S15: what is chosen is saved in the app's `settings.json` at once
    /// and read back on the next start; nothing is written until then.
    #[gpui::test]
    fn the_bubble_s_look_persists(cx: &mut TestAppContext) {
        use crate::features::workspace::{isolated_with_shell, settings_capture_window};
        if isolated_with_shell(
            "features::settings::dictation_bubble::tests::the_bubble_s_look_persists",
            false,
        ) {
            return;
        }
        let (settings, mut cx) = settings_capture_window(cx);
        cx.simulate_resize(size(px(1280.), px(2000.)));
        cx.update(|window, cx| {
            settings.update(cx, |this, cx| {
                this.navigate_to(SettingsPage::DictationBubble, cx)
            });
            let _ = window.draw(cx);
        });
        assert_eq!(saved(), None, "nothing saved before a choice");
        click(&settings, "dictation-bubble-wave-2", &mut cx);
        pick(&settings, "dictation-bubble-size", 0, 3, &mut cx);
        pick(&settings, "dictation-bubble-shape", 1, 2, &mut cx);
        click(&settings, "dictation-bubble-buttons", &mut cx);
        let chosen = BubbleStyle {
            wave: WaveStyle::Line,
            size: BubbleSize::Compact,
            shape: BubbleShape::Pill,
            show_buttons: false,
            ..BubbleStyle::default()
        };
        assert_eq!(saved(), Some(chosen.to_json()));
        // The next start reads it back.
        cx.update(|_, cx| {
            look::set_for_test(BubbleStyle::default(), cx);
            look::init(cx);
            assert_eq!(look::current(cx), chosen);
        });
    }
}
