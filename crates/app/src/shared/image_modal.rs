use std::sync::Arc;

use gentle_core::image_viewer::enlarged_size;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, WindowExt as _, h_flex};
use gpui_kit::*;

use crate::shared::{language, ui};

const WINDOW_SHARE: f32 = 0.8;
const SIDES: Pixels = px(34.);
const TITLE_AND_SIDES: Pixels = px(62.);
const MIN_DIALOG_WIDTH: Rems = rems(20.);

fn open(image: Arc<Image>, window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, move |dialog, window, cx| {
        let rem = window.rem_size();
        let viewport = window.viewport_size();
        let available = (
            (viewport.width * WINDOW_SHARE - SIDES).max(px(0.)),
            (viewport.height * WINDOW_SHARE - TITLE_AND_SIDES).max(px(0.)),
        );
        let (width, height) = match image.clone().use_render_image(window, cx) {
            Some(rendered) => {
                let natural = rendered.size(0);
                let (width, height) = enlarged_size(
                    (natural.width.0 as u32, natural.height.0 as u32),
                    (available.0.as_f32(), available.1.as_f32()),
                );
                (px(width), px(height))
            }
            None => available,
        };
        dialog
            .centered()
            .bg(ui::popover_bg())
            .title(language::text(cx, "ui.image"))
            .width((width + SIDES).max(MIN_DIALOG_WIDTH.to_pixels(rem)))
            .child(
                h_flex().w_full().justify_center().child(
                    div()
                        .debug_selector(|| "image-modal".into())
                        .flex_shrink_0()
                        .w(width)
                        .h(height)
                        .child(
                            img(image.clone())
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .with_fallback(|| {
                                    h_flex()
                                        .size_full()
                                        .justify_center()
                                        .child(Icon::new(IconName::Image).text_color(ui::faint()))
                                        .into_any_element()
                                }),
                        ),
                ),
            )
    });
}

#[derive(IntoElement)]
pub struct Enlarge {
    pub id: SharedString,
    pub tile: Div,
    pub image: Option<Arc<Image>>,
}

impl RenderOnce for Enlarge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let selector = self.id.to_string();
        let tile = self.tile.debug_selector(move || selector);
        let Some(image) = self.image else {
            return tile.into_any_element();
        };
        tile.id(self.id)
            .role(Role::Button)
            .aria_label(language::text(cx, "ui.enlarge_image"))
            .cursor_pointer()
            .hover(|s| s.border_color(ui::petal().opacity(0.6)))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                open(image.clone(), window, cx);
            })
            .test_support()
            .into_any_element()
    }
}
