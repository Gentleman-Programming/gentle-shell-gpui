//! Find in a browser card's page (⌘F / Ctrl+F). The page is a native web
//! view, so the matching runs in it (`find.js`): every case-insensitive
//! literal occurrence of the query in the page's text is marked, the current
//! one stronger and scrolled to the middle. The card shows the shared
//! [`FindBar`] as a row above the page, which gives the page that much less
//! room (the native view draws over anything GPUI draws within its bounds).

use gentle_core::find::Cursor;
use gpui_kit::*;

use super::BrowserPanel;
use crate::shared::find_bar::{FindBar, FindEvent, FindInView};
use crate::shared::ui;

/// The page script; see its header.
const SCRIPT: &str = include_str!("find.js");

pub(super) struct Find {
    bar: Entity<FindBar>,
    /// The bar shows. Closed, it keeps its query for the next time.
    open: bool,
    cursor: Cursor,
    /// Bumped by each search and by closing, so a page's late answer to an
    /// earlier one is dropped.
    generation: u64,
    _events: Subscription,
    /// The page's answer to the last search.
    _answer: Option<Task<()>>,
    /// The page's answer to the last move to a match.
    _moved: Option<Task<()>>,
}

/// A JavaScript string literal for `text`.
fn literal(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// Mark `query` in the page and go to the first match; the page answers the
/// number of matches.
fn find_script(query: &str) -> String {
    let petal = Rgba::from(ui::petal());
    let byte = |c: f32| (c.clamp(0., 1.) * 255.).round() as u8;
    let rgb = format!("{},{},{}", byte(petal.r), byte(petal.g), byte(petal.b));
    format!(
        "{SCRIPT};\n__gentleFind.find({}, {})",
        literal(query),
        literal(&rgb)
    )
}

/// Make match `index` the current one and scroll to it.
fn go_script(index: usize) -> String {
    format!("{SCRIPT};\n__gentleFind.go({index})")
}

/// Remove every mark from the page.
fn clear_script() -> String {
    format!("{SCRIPT};\n__gentleFind.clear()")
}

/// The page's answer to a move says it has no such match any more (-1).
fn match_gone(raw: &str) -> bool {
    raw.trim().parse::<f64>().is_ok_and(|index| index < 0.)
}

/// The number of matches in the page's answer (a JSON number); anything
/// else (the page failed to run the script) is none.
fn match_count(raw: &str) -> usize {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| value.as_f64())
        .filter(|count| *count >= 0.)
        .map_or(0, |count| count as usize)
}

impl BrowserPanel {
    /// The find chord on the card.
    pub(super) fn on_find(&mut self, _: &FindInView, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open_find(window, cx) {
            cx.propagate();
        }
    }

    /// Show the find bar and give it the keyboard with its query selected;
    /// false when there is no page to search (a blank card's address field).
    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.address_field.is_some() {
            return false;
        }
        let find = match &mut self.find {
            Some(find) => find,
            None => {
                let bar = cx.new(|cx| FindBar::new(window, cx));
                let events = cx.subscribe_in(&bar, window, |this, _, event, window, cx| {
                    this.on_find_event(event, window, cx)
                });
                self.find.insert(Find {
                    bar,
                    open: false,
                    cursor: Cursor::default(),
                    generation: 0,
                    _events: events,
                    _answer: None,
                    _moved: None,
                })
            }
        };
        let reopened = !find.open;
        find.open = true;
        let bar = find.bar.clone();
        bar.update(cx, |bar, cx| bar.focus(window, cx));
        // Its marks went with the bar: find its query again.
        if reopened {
            let query = bar.read(cx).query(cx);
            self.search(&query, cx);
        }
        cx.notify();
        true
    }

    fn on_find_event(&mut self, event: &FindEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FindEvent::Query(query) => self.search(query, cx),
            FindEvent::Next => self.step(Cursor::next, cx),
            FindEvent::Previous => self.step(Cursor::previous, cx),
            FindEvent::Close => self.close_find(window, cx),
        }
    }

    /// Find `query` in the page and go to its first match.
    fn search(&mut self, query: &str, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        find.generation += 1;
        let generation = find.generation;
        let (tx, rx) = async_channel::bounded(1);
        let started = self
            .surface
            .read(cx)
            .evaluate_with(&find_script(query), move |raw| {
                let _ = tx.try_send(match_count(&raw));
            });
        if !started {
            find._answer = None;
            self.show_count(Cursor::new(0), cx);
            return;
        }
        find._answer = Some(cx.spawn(async move |this, cx| {
            let Ok(count) = rx.recv().await else { return };
            let _ = this.update(cx, |this, cx| {
                let current = this
                    .find
                    .as_ref()
                    .is_some_and(|find| find.open && find.generation == generation);
                if current {
                    this.show_count(Cursor::new(count), cx);
                }
            });
        }));
    }

    /// Move to the next or previous match (both wrap).
    /// When the page no longer has the match (it navigated or redrew), the
    /// query is found again in what it shows now.
    fn step(&mut self, step: fn(Cursor) -> Cursor, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let cursor = step(find.cursor);
        if let Some(index) = cursor.index() {
            let generation = find.generation;
            let (tx, rx) = async_channel::bounded(1);
            let started = self
                .surface
                .read(cx)
                .evaluate_with(&go_script(index), move |raw| {
                    let _ = tx.try_send(match_gone(&raw));
                });
            find._moved = started.then(|| {
                cx.spawn(async move |this, cx| {
                    if rx.recv().await != Ok(true) {
                        return;
                    }
                    let _ = this.update(cx, |this, cx| {
                        let Some(find) = this.find.as_ref() else {
                            return;
                        };
                        if find.open && find.generation == generation {
                            let query = find.bar.read(cx).query(cx);
                            this.search(&query, cx);
                        }
                    });
                })
            });
        }
        self.show_count(cursor, cx);
    }

    /// Hide the bar, clear the page's marks and give the card the keyboard.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        find.open = false;
        find.generation += 1;
        find._answer = None;
        self.surface.read(cx).evaluate(&clear_script());
        self.show_count(Cursor::default(), cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// The page became another document (`Started`): what the old one
    /// answered no longer holds. Once the new one loaded, an open bar's
    /// query is found in it.
    pub(super) fn follow_load(&mut self, event: wry::PageLoadEvent, cx: &mut Context<Self>) {
        let Some(find) = self.find.as_mut().filter(|find| find.open) else {
            return;
        };
        match event {
            wry::PageLoadEvent::Started => {
                find.generation += 1;
                self.show_count(Cursor::default(), cx);
            }
            wry::PageLoadEvent::Finished => {
                let query = find.bar.read(cx).query(cx);
                self.search(&query, cx);
            }
        }
    }

    fn show_count(&mut self, cursor: Cursor, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.cursor = cursor;
            find.bar.update(cx, |bar, cx| bar.set_count(cursor, cx));
        }
    }

    /// The find bar, while it shows.
    pub(super) fn find_bar(&self) -> Option<Entity<FindBar>> {
        self.find
            .as_ref()
            .filter(|find| find.open)
            .map(|find| find.bar.clone())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui_kit::TestAppContext;
    use wry::PageLoadEvent;

    use super::{find_script, match_count, match_gone};
    use crate::features::browser::BrowserPanel;

    /// When the page becomes another document an open bar drops what the old
    /// one answered, a late answer included, and finds its query again once
    /// the new one loaded, also when the old one had no match. A closed bar
    /// asks the page nothing.
    #[gpui::test]
    fn a_new_document_is_searched_again_for_the_open_bars_query(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::shared::find_bar::bind_keys(cx);
        });
        let (panel, cx) =
            cx.add_window_view(|_, cx| BrowserPanel::new("http://localhost/".into(), None, cx));
        // How many matches the page has now, and how often it was searched.
        let (matches, searches) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let page = (matches.clone(), searches.clone());
        panel.update(cx, |panel, cx| {
            panel.surface().clone().update(cx, |surface, _| {
                surface.page = Some(Box::new(move |script| {
                    if script.contains(r#"__gentleFind.find("needle""#) {
                        page.1.set(page.1.get() + 1);
                        return page.0.get().to_string();
                    }
                    "0".into()
                }))
            })
        });
        let load = |event, cx: &mut gpui_kit::VisualTestContext| {
            panel.read_with(cx, |panel, cx| panel.surface().read(cx).report_load(event));
            cx.run_until_parked();
        };
        let cursor = |cx: &gpui_kit::VisualTestContext| {
            panel.read_with(cx, |panel, _| {
                let cursor = panel.find.as_ref().expect("opened").cursor;
                (cursor.index(), cursor.count)
            })
        };
        panel.update_in(cx, |panel, window, cx| panel.open_find(window, cx));
        cx.simulate_input("needle");
        cx.run_until_parked();
        assert_eq!(cursor(cx), (None, 0));

        matches.set(3);
        load(PageLoadEvent::Started, cx);
        load(PageLoadEvent::Finished, cx);
        assert_eq!(cursor(cx), (Some(0), 3), "found in the new document");

        // The old document's answer arrives after the new one started.
        panel.update(cx, |panel, cx| panel.search("needle", cx));
        panel.read_with(cx, |panel, cx| {
            panel.surface().read(cx).report_load(PageLoadEvent::Started)
        });
        cx.run_until_parked();
        assert_eq!(cursor(cx), (None, 0), "the old answers are gone");
        matches.set(1);
        load(PageLoadEvent::Finished, cx);
        assert_eq!(cursor(cx), (Some(0), 1));

        cx.simulate_keystrokes("escape");
        let before = searches.get();
        load(PageLoadEvent::Started, cx);
        load(PageLoadEvent::Finished, cx);
        assert_eq!(searches.get(), before, "a closed bar searches nothing");
    }

    /// The page's answer is a JSON number; a script that failed in the page
    /// answers something else, which counts as no matches.
    #[test]
    fn the_match_count_is_the_page_answer_or_none() {
        assert_eq!(match_count("3"), 3);
        assert_eq!(match_count("3.0"), 3);
        assert_eq!(match_count("0"), 0);
        assert_eq!(match_count(""), 0);
        assert_eq!(match_count("null"), 0);
        assert_eq!(match_count("\"oops\""), 0);
        assert_eq!(match_count("-1"), 0);
    }

    /// Only a page that answers it has no such match finds again; one that
    /// failed to answer (no number) is left alone, so it can't loop.
    #[test]
    fn a_move_finds_again_only_when_the_page_lost_the_match() {
        assert!(match_gone("-1"));
        assert!(match_gone("-1.0"));
        assert!(!match_gone("2"));
        assert!(!match_gone("0"));
        assert!(!match_gone(""));
        assert!(!match_gone("null"));
    }

    /// The query reaches the page as a string literal: quotes, backslashes
    /// and line breaks in it can't end the string and run as script.
    #[test]
    fn the_query_reaches_the_page_as_a_string_literal() {
        let script = find_script("a\"); alert(1); (\"\\\n");
        let call = script.lines().last().unwrap_or_default();
        assert!(
            call.starts_with(r#"__gentleFind.find("a\"); alert(1); (\"\\\n", ""#),
            "{call}"
        );
    }
}
