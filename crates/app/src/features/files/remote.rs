//! Project-scoped SSH files, using the same row styling and file editor as
//! local Files. No remote path is interpreted by the desktop filesystem.
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::features::external_discovery::RemoteGitTarget;
use crate::shared::ui;

#[derive(Clone)]
pub(crate) struct OpenRemoteFile { pub target: RemoteGitTarget, pub rel: String }

#[derive(Clone, Deserialize)]
struct Entry { name: String, directory: bool }

#[derive(Deserialize)]
struct Listing { entries: Vec<Entry>, truncated: bool }

pub(crate) struct RemoteFilesView {
    target: RemoteGitTarget,
    directory: String,
    listing: Option<Listing>,
    selected: Option<String>,
    filter: Entity<InputState>,
    name: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    _filter: Subscription,
}
impl EventEmitter<OpenRemoteFile> for RemoteFilesView {}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() { name.to_owned() } else { format!("{parent}/{name}") }
}
fn valid_name(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.eq_ignore_ascii_case(".git")
        && !name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
}

impl RemoteFilesView {
    pub(crate) fn new(target: RemoteGitTarget, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter files"));
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("New name"));
        let subscription = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| { if matches!(event, InputEvent::Change) { cx.notify(); } });
        let mut view = Self { target, directory: String::new(), listing: None, selected: None, filter, name, busy: false, error: None, _filter: subscription };
        view.refresh(cx);
        view
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        let directory = self.directory.clone();
        self.load(directory, cx);
    }

    fn load(&mut self, directory: String, cx: &mut Context<Self>) {
        if self.busy { return; }
        self.busy = true; self.error = None;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let path = directory.clone();
            let result = cx.background_executor().spawn(async move {
                target.file_request(json!({"op":"list","path":path})).await
                    .and_then(|v| serde_json::from_value::<Listing>(v).map_err(|e| e.to_string()))
            }).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(listing) => { this.directory = directory; this.selected = None; this.listing = Some(listing); }
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn mutate(&mut self, request: Value, cx: &mut Context<Self>) {
        if self.busy { return; }
        self.busy = true; self.error = None;
        let target = self.target.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { target.file_request(request).await }).await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(_) => this.refresh(cx),
                    Err(error) => { this.error = Some(error); cx.notify(); }
                }
            });
        }).detach();
        cx.notify();
    }

    fn create(&mut self, directory: bool, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().to_string();
        if !valid_name(&name) { self.error = Some("Enter one valid file or folder name".into()); cx.notify(); return; }
        self.mutate(json!({"op":"create","path":join(&self.directory,&name),"directory":directory}), cx);
    }

    fn rename(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = self.selected.clone() else { return; };
        let name = self.name.read(cx).value().to_string();
        if !valid_name(&name) { self.error = Some("Enter one valid new name".into()); cx.notify(); return; }
        self.mutate(json!({"op":"rename","path":join(&self.directory,&selected),"to":join(&self.directory,&name)}), cx);
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(selected) = self.selected.clone() else { return; };
        let path = join(&self.directory,&selected);
        let this = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (this, path) = (this.clone(), path.clone());
            alert.title(format!("Delete remote {path}?"))
                .description("This permanently deletes a file or an empty folder on the selected remote machine. Non-empty folders are refused.")
                .ok_text("Delete").ok_variant(ButtonVariant::Danger).show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let path = path.clone();
                    let _ = this.update(cx, |this, cx| this.mutate(json!({"op":"delete","path":path}), cx));
                    true
                })
        });
    }
}
impl Render for RemoteFilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.filter.read(cx).value().to_string().to_lowercase();
        let mut rows = v_flex().id("ssh-file-rows").gap_0p5().flex_1().min_h_0().overflow_y_scroll();
        if let Some(listing) = &self.listing {
            for entry in &listing.entries {
                if !entry.name.to_lowercase().contains(&query) { continue; }
                let name = entry.name.clone();
                let dir = entry.directory;
                let (icon, tint) = if dir { (IconName::Folder, ui::muted()) } else { super::file_icon(&name) };
                let open = name.clone();
                rows = rows.child(super::project_row_shell(SharedString::from(format!("ssh-file-{name}")), 0, self.selected.as_ref() == Some(&name))
                    .child(Icon::new(icon).small().text_color(tint))
                    .child(div().flex_1().min_w_0().truncate().text_xs().child(name.clone()))
                    .when(!self.busy, |d| d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = Some(name.clone()); cx.notify();
                    })))
                    .child(Button::new(SharedString::from(format!("ssh-open-{open}"))).ghost().xsmall()
                        .icon(Icon::new(if dir { IconName::ChevronRight } else { IconName::ExternalLink }))
                        .tooltip("Open").disabled(self.busy).on_click(cx.listener(move |this, _, _, cx| {
                            let rel = join(&this.directory,&open);
                            if dir { this.load(rel,cx); } else { cx.emit(OpenRemoteFile { target:this.target.clone(), rel }); }
                        }))));
            }
            if listing.truncated { rows = rows.child(div().px_2().text_xs().text_color(ui::muted()).child("Listing limited to 2000 entries")); }
        }
        v_flex().size_full().min_h_0().gap_2().px_2()
            .child(h_flex().gap_1().child(Button::new("ssh-files-parent").ghost().xsmall().icon(Icon::new(IconName::ChevronLeft))
                .tooltip("Parent folder").disabled(self.busy || self.directory.is_empty()).on_click(cx.listener(|this, _, _, cx| {
                    let parent = this.directory.rsplit_once('/').map_or("", |(p,_)| p).to_owned(); this.load(parent,cx);
                })))
                .child(div().flex_1().min_w_0().truncate().text_xs().child(format!("/{}",self.directory))))
            .child(Input::new(&self.filter).small())
            .child(h_flex().gap_1().child(div().flex_1().min_w_0().child(Input::new(&self.name).small()))
                .child(Button::new("ssh-files-create").ghost().xsmall().icon(Icon::new(IconName::FilePlus)).tooltip("Create file").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.create(false,cx))))
                .child(Button::new("ssh-files-mkdir").ghost().xsmall().icon(Icon::new(IconName::FolderPlus)).tooltip("Create folder").disabled(self.busy).on_click(cx.listener(|this, _, _, cx| this.create(true,cx)))))
            .child(h_flex().gap_1()
                .child(Button::new("ssh-files-rename").ghost().small().label("Rename").disabled(self.busy || self.selected.is_none()).on_click(cx.listener(|this, _, _, cx| this.rename(cx))))
                .child(Button::new("ssh-files-delete").ghost().small().label("Delete").disabled(self.busy || self.selected.is_none()).on_click(cx.listener(|this, _, window, cx| this.delete(window,cx))))
                .when(self.busy, |d| d.child(div().text_xs().text_color(ui::muted()).child("Loading…"))))
            .when_some(self.error.clone(), |d,error| d.child(div().text_xs().text_color(ui::danger()).child(error)))
            .child(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::{join, valid_name};

    #[::core::prelude::v1::test]
    fn names_are_single_project_entries() {
        for name in ["", ".", "..", ".git", "a/b", "a\\b", "C:x", "a\nb"] { assert!(!valid_name(name)); }
        assert!(valid_name("my file.rs"));
        assert_eq!(join("src", "my file.rs"), "src/my file.rs");
    }
}
