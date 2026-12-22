//! Create a child in the local/host-UNC directory being browsed.
use super::*;
use crate::shared::language;

pub(super) struct FolderEditor {
    parent: PathBuf,
    name: Entity<InputState>,
    error: Option<String>,
    busy: bool,
}

impl ExplorerView {
    pub(super) fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pick
            || self.remote.is_some()
            || self.editor.is_some()
            || self.dir.as_os_str().is_empty()
        {
            return;
        }
        // A pending navigation must not replace the parent beneath the editor.
        self.listing = Task::ready(());
        let name = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "explorer.folder_name"))
        });
        name.update(cx, |state, cx| state.focus(window, cx));
        self.editor = Some(FolderEditor {
            parent: self.dir.clone(),
            name,
            error: None,
            busy: false,
        });
        cx.notify();
    }

    pub(super) fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|edit| edit.busy) {
            return;
        }
        if self.editor.take().is_some() {
            self.filter.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        } else {
            cx.emit(ExplorerEvent::Close);
        }
    }

    pub(super) fn submit_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pick || self.remote.is_some() {
            return;
        }
        let Some(edit) = self.editor.as_mut().filter(|edit| !edit.busy) else {
            return;
        };
        let name = edit.name.read(cx).value().to_string();
        if !gentle_core::explorer::valid_folder_name(&name, cfg!(windows)) {
            edit.error = Some(language::text(cx, "explorer.invalid_folder_name"));
            cx.notify();
            return;
        }
        edit.busy = true;
        edit.error = None;
        let dest = edit.parent.join(name);
        self.mutation = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::create_dir(&dest).map(|()| dest) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(dest) => {
                        this.editor = None;
                        this.keep_filter = false;
                        this.filter.update(cx, |state, cx| state.focus(window, cx));
                        this.load(dest, None, window, cx);
                    }
                    Err(error) => {
                        if let Some(edit) = &mut this.editor {
                            edit.busy = false;
                            edit.error =
                                Some(if error.kind() == std::io::ErrorKind::AlreadyExists {
                                    language::text(cx, "explorer.folder_exists")
                                } else {
                                    language::text(cx, "explorer.folder_create_failed")
                                        .replace("{}", &error.to_string())
                                });
                            edit.name.update(cx, |state, cx| state.focus(window, cx));
                        }
                    }
                }
                cx.notify();
            });
        });
        cx.notify();
    }

    pub(super) fn render_folder_editor(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let edit = self.editor.as_ref()?;
        Some(
            div()
                .id("explorer-folder-editor")
                .debug_selector(|| "explorer-folder-scrim".into())
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .occlude()
                .bg(ui::backdrop())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(
                    v_flex()
                        .w(rems(416. / 16.))
                        .max_w_full()
                        .min_w_0()
                        .max_h_full()
                        .gap_3()
                        .p_4()
                        .rounded_xl()
                        .bg(ui::screen_bg())
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(language::text(cx, "explorer.new_folder")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(ui::muted())
                                .truncate()
                                .child(self.display_path(&edit.parent).display().to_string()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .child(language::text(cx, "explorer.folder_name")),
                        )
                        .child(
                            div()
                                .id("explorer-folder-name")
                                .debug_selector(|| "explorer-folder-name".into())
                                .child(Input::new(&edit.name).disabled(edit.busy)),
                        )
                        .when_some(edit.error.clone(), |d, error| {
                            d.child(
                                div()
                                    .debug_selector(|| "explorer-folder-error".into())
                                    .text_xs()
                                    .text_color(ui::danger())
                                    .child(error),
                            )
                        })
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    ActionButton::new("explorer-folder-cancel")
                                        .ghost()
                                        .xsmall()
                                        .debug_selector(|| "explorer-folder-cancel".into())
                                        .label(language::text(cx, "explorer.cancel_create"))
                                        .disabled(edit.busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.dismiss(window, cx)
                                        })),
                                )
                                .child(
                                    ActionButton::new("explorer-folder-save")
                                        .primary()
                                        .xsmall()
                                        .debug_selector(|| "explorer-folder-save".into())
                                        .label(language::text(cx, "explorer.create_folder"))
                                        .disabled(edit.busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_folder(window, cx)
                                        })),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }
}
