//! Whose the drawn Mermaid diagrams are: a conversation's, through its
//! backend's restarts and its session's sleep, and never the next one's, even
//! when a drawing ends late.

use std::path::{Path, PathBuf};

use gentle_core::backend::Backend;
use gpui_kit::{Entity, ImageSource, TestAppContext, VisualTestContext};
use pi_rpc::Incoming;
use serde_json::{Value, json};

use super::super::{InertTestBackend, SessionView};
use super::{sleep, tab};

const DOC: &str = "```mermaid\nflowchart LR\n  a --> b\n```\n";
const DRAWN: &str = "<svg>drawn</svg>";

/// Start drawing [`DOC`] with `cli`; whether there was anything to draw. The
/// drawing ends when the test next lets the app run.
fn draw(view: &mut SessionView, cli: &Path, cx: &mut gpui_kit::Context<SessionView>) -> bool {
    let jobs = view.diagrams.prepare(DOC, true, Some(&cli.into())).jobs;
    let any = !jobs.is_empty();
    view.draw_diagrams(jobs, cx);
    any
}

/// Have [`DOC`] drawn as `svg`.
fn drawn(view: &SessionView, svg: &str) {
    let jobs = view
        .diagrams
        .prepare(DOC, true, Some(&"merman".into()))
        .jobs;
    assert_eq!(jobs.len(), 1, "drawn before");
    view.diagrams.finish(&jobs[0], Ok(svg.into()));
}

/// What [`DOC`] shows: its image's SVG, `failed`, or `source`.
fn shown(view: &Entity<SessionView>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, _| {
        let text = view
            .diagrams
            .prepare(DOC, true, Some(&"merman".into()))
            .text;
        if text.contains("couldn't draw") {
            return "failed".into();
        }
        let Some((_, uri)) = text.split_once("](") else {
            return "source".into();
        };
        let uri = uri.split(')').next().unwrap().to_string();
        match view.diagrams.image(&uri.into()) {
            Some(ImageSource::Image(image)) => String::from_utf8(image.bytes.clone()).unwrap(),
            _ => panic!("no image for the drawn diagram"),
        }
    })
}

/// A folder of the test's own, removed with it.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let name = format!("gs-diagrams-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    /// Renderers whose drawing fails and, where a script can stand in for
    /// one, whose drawing succeeds.
    fn renderers(&self) -> Vec<PathBuf> {
        let missing = self.0.join("missing");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let draws = self.0.join("draws");
            let script = "#!/bin/sh\ncat > /dev/null\nprintf '<svg>late</svg>'\n";
            std::fs::write(&draws, script).unwrap();
            std::fs::set_permissions(&draws, std::fs::Permissions::from_mode(0o755)).unwrap();
            vec![missing, draws]
        }
        #[cfg(not(unix))]
        {
            vec![missing]
        }
    }

    /// The file of session `a`, which says "one". The header names the
    /// session, whatever the file is called.
    fn session_file(&self) -> PathBuf {
        let file = self.0.join("2026-01-01_copy.jsonl");
        let lines = [
            json!({"type": "session", "version": 3, "id": "a", "cwd": "/w",
                   "timestamp": "2026-01-01T00:00:00.000Z"}),
            json!({"type": "message", "id": "m", "parentId": null,
                   "message": {"role": "user", "content": "one"}}),
        ];
        std::fs::write(&file, lines.map(|line| format!("{line}\n")).concat()).unwrap();
        file
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[gpui_kit::test]
fn a_drawing_that_ends_late_stays_out_of_the_new_conversation(cx: &mut TestAppContext) {
    let dir = Dir::new("late");
    let (view, cx) = tab(cx);
    for renderer in dir.renderers() {
        for again in [false, true] {
            view.update(cx, |view, cx| {
                view.reset_conversation();
                assert!(draw(view, &renderer, cx));
                view.reset_conversation();
                if again {
                    drawn(view, DRAWN);
                }
            });
            cx.run_until_parked();
            let expected = if again { DRAWN } else { "source" };
            assert_eq!(shown(&view, cx), expected, "{renderer:?}");
        }
    }
}

#[gpui_kit::test]
fn another_folder_starts_without_the_diagrams(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(InertTestBackend(Default::default())));
    let dir = Dir::new("folder");
    let (view, cx) = tab(cx);
    view.update_in(cx, |view, window, cx| {
        drawn(view, DRAWN);
        view.change_cwd(dir.0.clone(), window, cx);
    });
    assert_eq!(shown(&view, cx), "source");

    for renderer in dir.renderers() {
        view.update_in(cx, |view, window, cx| {
            view.reset_conversation();
            assert!(draw(view, &renderer, cx));
            view.change_cwd(std::env::temp_dir(), window, cx);
        });
        cx.run_until_parked();
        assert_eq!(shown(&view, cx), "source", "{renderer:?}");
    }
}

/// The backend's restart goes on with its conversation; one that comes back
/// on another session (nothing to resume) starts without them.
#[gpui_kit::test]
fn a_restart_keeps_the_diagrams_of_the_same_session(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_global(InertTestBackend(Default::default())));
    let (view, cx) = tab(cx);
    view.update_in(cx, |view, window, cx| {
        view.apply_state(&json!({"sessionId": "a"}));
        drawn(view, DRAWN);
        view.restart_backend(window, cx);
        view.apply_state(&json!({"sessionId": "a"}));
    });
    assert_eq!(shown(&view, cx), DRAWN);

    view.update(cx, |view, cx| {
        let answer = json!({"role": "assistant", "content": [{"type": "text", "text": "hi"}]});
        view.apply_messages(&[answer]);
        view.sync_view(cx);
        cx.notify();
    });
    cx.run_until_parked();
    view.update_in(cx, |view, window, cx| {
        assert!(!view.markdown.is_empty());
        view.restart_backend(window, cx);
        view.apply_state(&json!({"sessionId": "b"}));
        // Still on screen, it would ask for images that are gone.
        assert!(view.markdown.is_empty());
    });
    assert_eq!(shown(&view, cx), "source");
}

/// A restored tab draws its session's file before its backend names any: that
/// same session keeps them, also when it grew meanwhile, and another doesn't.
#[gpui_kit::test]
fn the_session_of_the_file_shown_first_keeps_its_diagrams(cx: &mut TestAppContext) {
    let dir = Dir::new("file");
    let file = dir.session_file();
    let user = |text: &str| json!({"role": "user", "content": text});

    for (session, expected) in [("a", DRAWN), ("b", "source")] {
        for told in ["state", "first snapshot", "later snapshot"] {
            let (view, cx) = tab(cx);
            view.update(cx, |view, cx| {
                view.runs_on = Some(Backend::Local);
                view.preload_session(file.clone(), cx);
            });
            cx.run_until_parked();
            view.update(cx, |view, cx| {
                assert_eq!(view.transcript.items.len(), 1, "the file shows");
                drawn(view, DRAWN);
                let state = json!({"sessionId": session});
                if told == "state" {
                    return view.apply_state(&state);
                }
                view.awaiting_workspace_snapshot = told == "first snapshot";
                let messages = [user("one"), user("two")];
                view.apply_snapshot(&json!({"messages": messages, "state": state}), cx);
            });
            assert_eq!(shown(&view, cx), expected, "{session} by its {told}");
        }
    }
}

/// What a starting tab is told, one thing at a time: its session's file is
/// read, or its backend names `session` or answers with its messages.
fn told(
    view: &Entity<SessionView>,
    what: &str,
    session: &str,
    file: &Path,
    cx: &mut VisualTestContext,
) {
    view.update(cx, |view, cx| match what {
        "named" => view.apply_state(&json!({"sessionId": session})),
        "file" => {
            view.runs_on = Some(Backend::Local);
            view.preload_session(file.to_path_buf(), cx);
        }
        _ => {
            let said = ["one", "two"].map(|text| json!({"role": "user", "content": text}));
            view.messages_answered(Ok(json!({"messages": said})));
        }
    });
    if what == "file" {
        cx.run_until_parked();
    }
}

/// The backend may name its session before the file is read, and the file's
/// conversation stays on screen, drawing its own, until the messages come.
#[gpui_kit::test]
fn the_messages_of_another_session_leave_the_files_diagrams(cx: &mut TestAppContext) {
    let dir = Dir::new("order");
    let file = dir.session_file();
    for order in [
        &["named", "file", "messages"][..],
        &["file", "named", "messages"],
        &["file", "messages", "named"],
        &["named", "file", "named", "messages"],
    ] {
        for (session, expected) in [("b", "source"), ("a", DRAWN)] {
            let (view, cx) = tab(cx);
            for what in order {
                told(&view, what, session, &file, cx);
                view.update(cx, |view, _| {
                    let cli = Some(&"merman".into());
                    if view.transcript.items.len() == 1 {
                        for job in view.diagrams.prepare(DOC, true, cli).jobs {
                            view.diagrams.finish(&job, Ok(DRAWN.into()));
                        }
                    }
                });
            }
            assert_eq!(shown(&view, cx), expected, "{session}: {order:?}");

            // From here on they are its own.
            let own = view.read_with(cx, |view, _| view.diagrams.clone());
            told(&view, "named", session, &file, cx);
            told(&view, "messages", session, &file, cx);
            let kept = view.read_with(cx, |view, _| std::sync::Arc::ptr_eq(&own, &view.diagrams));
            assert!(kept, "{session} goes on: {order:?}");
        }

        for renderer in dir.renderers() {
            let (view, cx) = tab(cx);
            for what in order {
                told(&view, what, "b", &file, cx);
                view.update(cx, |view, cx| {
                    if view.transcript.items.len() == 1 {
                        draw(view, &renderer, cx);
                    }
                });
            }
            cx.run_until_parked();
            assert_eq!(shown(&view, cx), "source", "late, {renderer:?}: {order:?}");
        }
    }
}

/// The messages came first: the file isn't shown, and takes nothing away.
#[gpui_kit::test]
fn a_file_read_after_the_messages_leaves_the_diagrams(cx: &mut TestAppContext) {
    let dir = Dir::new("after");
    let file = dir.session_file();
    let (view, cx) = tab(cx);
    told(&view, "named", "b", &file, cx);
    view.update(cx, |view, cx| {
        view.runs_on = Some(Backend::Local);
        view.preload_session(file.clone(), cx);
    });
    told(&view, "messages", "b", &file, cx);
    view.update(cx, |view, _| drawn(view, DRAWN));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.transcript.items.len(), 2));
    assert_eq!(shown(&view, cx), DRAWN);
}

/// A tab whose backend ended resumes another session: the file shows before
/// the new backend names it, without the old one's, and then keeps its own.
#[gpui_kit::test]
fn a_file_shown_after_another_session_starts_without_its_diagrams(cx: &mut TestAppContext) {
    let dir = Dir::new("resumed");
    let file = dir.session_file();
    let (view, cx) = tab(cx);
    told(&view, "named", "b", &file, cx);
    view.update(cx, |view, _| drawn(view, "<svg>old</svg>"));
    told(&view, "file", "a", &file, cx);
    view.update(cx, |view, _| drawn(view, DRAWN));
    told(&view, "named", "a", &file, cx);
    told(&view, "messages", "a", &file, cx);
    assert_eq!(shown(&view, cx), DRAWN);
}

/// A session that slept and woke, or is followed again, comes back as a
/// snapshot: the same one keeps them, also when it was compacted or grew
/// meanwhile, and another one doesn't.
#[gpui_kit::test]
fn a_session_that_wakes_keeps_its_diagrams(cx: &mut TestAppContext) {
    let (view, _played, cx) = sleep::tab(vec![sleep::listed(true)], cx);
    let user = |text: &str| json!({"role": "user", "content": text});
    let snapshot = |cx: &mut VisualTestContext, session: &str, messages: &[Value]| {
        let event = json!({"type": pi_rpc::remote::SNAPSHOT, "messages": messages,
            "state": {"sessionId": session}});
        view.update_in(cx, |view, window, cx| {
            view.handle_batch([Incoming::Event(event)], window, cx);
        });
    };
    let messages = [user("one"), user("two"), user("three")];
    snapshot(cx, "a", &messages);
    view.update(cx, |view, cx| {
        drawn(view, DRAWN);
        view.set_asleep(true, cx);
        view.set_asleep(false, cx);
    });
    snapshot(cx, "a", &messages);
    assert_eq!(shown(&view, cx), DRAWN, "woken");

    snapshot(cx, "a", &[user("summary"), user("four")]);
    assert_eq!(shown(&view, cx), DRAWN, "compacted meanwhile");

    let folder = std::env::temp_dir().join("elsewhere");
    view.update_in(cx, |view, window, cx| view.change_cwd(folder, window, cx));
    snapshot(cx, "a", &messages);
    assert_eq!(shown(&view, cx), DRAWN, "followed again");

    snapshot(cx, "b", &messages);
    assert_eq!(shown(&view, cx), "source", "another session");
}
