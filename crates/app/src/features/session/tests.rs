use gentle_core::gentle_state::PermissionMode;

use super::{from_desktop_mode, to_desktop_mode};

#[test]
fn desktop_permission_modes_round_trip() {
    for mode in PermissionMode::ALL {
        assert_eq!(from_desktop_mode(to_desktop_mode(mode)), mode);
    }
}

#[cfg(unix)]
mod model_refresh {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use serde_json::{Value, json};

    use crate::features::session::SessionView;
    use crate::features::session::state::{BackendStatus, Link, ModelInfo};

    const DEADLINE: Duration = Duration::from_secs(10);

    /// Logs every command to `$1/log` and answers it: `get_state` with
    /// `$1/state.json`, anything else with `{}`.
    const BACKEND: &str = r#"while IFS= read -r line; do
  printf '%s\n' "$line" >> "$1/log"
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"type":"get_state"'*) data=$(cat "$1/state.json") ;;
    *) data='{}' ;;
  esac
  printf '{"type":"response","id":"%s","success":true,"data":%s}\n' "$id" "$data"
done"#;

    /// A folder of this test's own, removed when it ends, passed or not.
    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "gs-model-refresh-{}-{:x}-{}",
                std::process::id(),
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            // Not `create_dir_all`: a folder already there isn't ours.
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Tab<'a> {
        view: Entity<SessionView>,
        cx: &'a mut VisualTestContext,
        incoming: async_channel::Receiver<pi_rpc::Incoming>,
        dir: Temp,
    }

    fn model(id: &str) -> Value {
        json!({"provider": "acme", "id": id, "name": id})
    }

    impl<'a> Tab<'a> {
        /// A tab whose backend runs the model `id`, already read.
        fn open(id: &str, cx: &'a mut TestAppContext) -> Self {
            // The answers come from the process's reader thread.
            cx.executor().allow_parking();
            let dir = Temp::new();
            cx.update(|cx| {
                gpui_kit::init(cx);
                cx.set_reduce_motion(true);
            });
            let cwd = dir.0.clone();
            let (view, cx) = cx.add_window_view(|window, cx| {
                let mut view = SessionView::new(cwd, None, window, cx, false);
                view.backend.started = true;
                view
            });
            let (process, incoming) = pi_rpc::PiProcess::spawn(&pi_rpc::LaunchSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    BACKEND.into(),
                    "sh".into(),
                    dir.0.to_string_lossy().into_owned(),
                ],
                cwd: dir.0.clone(),
                env: Vec::new(),
                launcher: "/bin/sh".into(),
                bundled: None,
            })
            .expect("spawn the fake backend");
            view.update(cx, |view, _| {
                view.backend.status = BackendStatus::Ready(Link::Local(process));
            });
            let mut tab = Self {
                view,
                cx,
                incoming,
                dir,
            };
            tab.run_model(id);
            tab.view.update(tab.cx, |view, cx| {
                view.refresh_model(cx);
            });
            tab.settle();
            assert_eq!(tab.current(), id);
            tab
        }

        /// The model the backend says it runs from now on.
        fn run_model(&self, id: &str) {
            std::fs::write(
                self.dir.0.join("state.json"),
                json!({"model": model(id), "thinkingLevel": "off"}).to_string(),
            )
            .unwrap();
        }

        /// An assistant message from the model `id`, start and end, before
        /// any answer arrives.
        fn message_from(&mut self, id: &str) {
            let event = |kind: &str| {
                pi_rpc::Incoming::Event(json!({
                    "type": kind,
                    "message": {"role": "assistant", "provider": "acme", "model": id},
                }))
            };
            let batch = [event("message_start"), event("message_end")];
            self.view.update_in(self.cx, |view, window, cx| {
                view.handle_batch(batch, window, cx)
            });
        }

        /// Apply the answers to everything sent so far: the pipe keeps their
        /// order, so the marker's comes last.
        fn settle(&mut self) {
            self.cx.run_until_parked();
            let marker = self
                .view
                .read_with(self.cx, |view, _| view.process())
                .expect("a backend")
                .request(json!({"type": "marker"}));
            smol::block_on(smol::future::or(
                async { marker.await.map(|_| ()) },
                async {
                    smol::Timer::after(DEADLINE).await;
                    panic!("the backend never answered the marker")
                },
            ))
            .expect("the marker's answer");
            self.cx.run_until_parked();
        }

        /// How many `get_state` the backend has read.
        fn get_states(&self) -> usize {
            std::fs::read_to_string(self.dir.0.join("log"))
                .unwrap_or_default()
                .lines()
                .filter(|line| line.contains(r#""type":"get_state""#))
                .count()
        }

        fn current(&self) -> String {
            self.view.read_with(self.cx, |view, _| {
                view.models.current.as_ref().expect("a model").id.clone()
            })
        }

        fn close(self) {
            let status = self.view.update(self.cx, |view, _| {
                std::mem::replace(&mut view.backend.status, BackendStatus::Exited(None))
            });
            if let BackendStatus::Ready(link) = status {
                link.shutdown(Duration::ZERO);
            }
            let deadline = Instant::now() + DEADLINE;
            while !matches!(self.incoming.try_recv(), Ok(pi_rpc::Incoming::Exited(_))) {
                assert!(Instant::now() < deadline, "the backend never exited");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Issue #1574: the start and the end of a message from another model
    /// read the state once between them, and each later change reads it again.
    #[gpui_kit::test]
    fn a_message_from_another_model_reads_the_state_once(cx: &mut TestAppContext) {
        let mut tab = Tab::open("a", cx);
        let read = tab.get_states();

        tab.run_model("b");
        tab.message_from("b");
        tab.settle();
        assert_eq!(tab.get_states(), read + 1, "a → b");
        assert_eq!(tab.current(), "b");

        tab.message_from("b");
        tab.settle();
        assert_eq!(tab.get_states(), read + 1, "b is current");

        tab.run_model("c");
        tab.message_from("c");
        tab.settle();
        assert_eq!(tab.get_states(), read + 2, "b → c");
        assert_eq!(tab.current(), "c");

        // The user picks a, and c answers again before a ever did.
        let a = ModelInfo::parse(&model("a")).unwrap();
        tab.view
            .update(tab.cx, |view, cx| view.set_model(a, false, cx));
        tab.settle();
        tab.settle();
        assert_eq!(tab.current(), "a");
        let read = tab.get_states();
        tab.message_from("c");
        tab.settle();
        assert_eq!(tab.get_states(), read + 1, "a → c");
        assert_eq!(tab.current(), "c");
        tab.close();
    }

    /// Only a read in flight holds back another: one whose answer disagreed
    /// with the message doesn't, nor does it after the user picks a model.
    #[gpui_kit::test]
    fn an_answer_naming_another_model_does_not_stop_later_reads(cx: &mut TestAppContext) {
        let mut tab = Tab::open("a", cx);
        let read = tab.get_states();

        // b answers, but the state still says a.
        tab.message_from("b");
        tab.settle();
        assert_eq!(tab.get_states(), read + 1, "b, the state says a");
        assert_eq!(tab.current(), "a");

        tab.run_model("b");
        tab.message_from("b");
        tab.settle();
        assert_eq!(tab.get_states(), read + 2, "b again");
        assert_eq!(tab.current(), "b");

        // The same with a, and the user picks c before a answers again.
        tab.message_from("a");
        tab.settle();
        assert_eq!(tab.get_states(), read + 3, "a, the state says b");
        assert_eq!(tab.current(), "b");
        let c = ModelInfo::parse(&model("c")).unwrap();
        tab.view
            .update(tab.cx, |view, cx| view.set_model(c, false, cx));
        tab.settle();
        tab.settle();
        assert_eq!(tab.current(), "c");
        let read = tab.get_states();
        tab.run_model("a");
        tab.message_from("a");
        tab.settle();
        assert_eq!(tab.get_states(), read + 1, "c → a");
        assert_eq!(tab.current(), "a");
        tab.close();
    }
}
