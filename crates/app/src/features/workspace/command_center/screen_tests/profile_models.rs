//! The models Profiles lists, opened from the Command center or on an agent:
//! those of where its profiles are, also when they come after it opened.

use gentle_core::remote_machines::THIS_MACHINE;
use pi_rpc::remote::relay::{self, Activity};

use super::super::super::SessionKey;
use super::super::super::all_sessions::tests::{listed, serve};
use super::super::tests::change_saved;
use super::*;
use crate::features::session::SessionEvent;

const OPUS: &str = "anthropic/claude-opus-5-5";
const SOL: &str = "openai-codex/gpt-6.2-sol";
const GLM: &str = "zai/glm-5.3";

/// `models` as `get_available_models` answers them.
fn answer(models: &[&str]) -> Value {
    let models = models.iter().map(|model| {
        let (provider, id) = model.split_once('/').unwrap();
        json!({"provider": provider, "id": id, "name": id})
    });
    json!({"models": models.collect::<Vec<_>>()})
}

impl Home {
    /// The Command center over the same three agents, on this computer: their
    /// backends are none, not a stand-in's command.
    fn over_agents_here(cx: &mut TestAppContext) -> Self {
        let (workspace, mut cx, started) = launched(cx);
        let agents = [11, 12, 21].map(|tab| {
            act(&workspace, &mut cx, |ws, window, cx| {
                ws.go_to_tab(tab, window, cx);
                ws.active_session().unwrap()
            })
        });
        started.set(0);
        let mut home = Self {
            workspace,
            cx,
            agents: agents.into(),
            dir: crate::TestDir::new(),
            started,
            marks: 0,
        };
        home.back_home();
        home
    }

    /// `agent`'s list of models comes, and it tells the window.
    fn offers(&mut self, agent: &Entity<SessionView>, models: &[&str]) {
        agent.update(&mut self.cx, |agent, cx| {
            agent.models_for_test(&answer(models));
            cx.emit(SessionEvent::ChromeChanged);
        });
        self.redraw();
    }

    fn opens_profiles_of_new(&mut self) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.open_profiles_of_new(window, cx)
        });
    }

    fn opens_profiles_of_shown(&mut self) {
        act(&self.workspace, &mut self.cx, |ws, window, cx| {
            ws.open_profiles(window, cx)
        });
    }

    /// The models Profiles lists, and the agent it is opened on.
    fn profiles(&self) -> (Vec<String>, Option<Entity<SessionView>>) {
        self.workspace.read_with(&self.cx, |ws, cx| {
            let Some((Overlay::Profiles(view), _)) = &ws.overlay else {
                panic!("Profiles isn't open");
            };
            let view = view.read(cx);
            (view.models_listed(), view.session().cloned())
        })
    }
}

/// From the Command center it lists what an agent of this computer offers,
/// and is opened on none.
#[gpui::test]
fn from_the_command_center_it_lists_this_computers_models(cx: &mut TestAppContext) {
    let mut home = Home::over_agents_here(cx);
    let agent = home.agents[TWO].clone();
    home.offers(&agent, &[OPUS, SOL]);
    home.opens_profiles_of_new();
    assert_eq!(home.profiles(), (vec![OPUS.into(), SOL.into()], None));
    assert_eq!(home.started.get(), 0);
}

/// A list that comes while it is open shows there, whichever way it opened.
#[gpui::test]
fn a_list_that_comes_later_shows(cx: &mut TestAppContext) {
    let mut home = Home::over_agents_here(cx);
    let agent = home.agents[TWO].clone();
    home.opens_profiles_of_new();
    assert!(home.profiles().0.is_empty());
    home.offers(&agent, &[OPUS]);
    assert_eq!(home.profiles().0, [OPUS]);

    home.at_tab(12);
    home.opens_profiles_of_shown();
    home.offers(&agent, &[OPUS, SOL]);
    assert_eq!(
        home.profiles(),
        (vec![OPUS.into(), SOL.into()], Some(agent))
    );
}

/// Another machine's models are never listed for this computer, nor this
/// computer's for that machine.
#[gpui::test]
fn each_machine_lists_its_own_models(cx: &mut TestAppContext) {
    let mut home = Home::over_agents_here(cx);
    let far = vec![listed("far", Activity::Idle, None)];
    let served = serve(Vec::new(), far, &mut home.cx);
    let key = SessionKey::Detached {
        machine: served.1.fingerprint.clone(),
        session: "far".into(),
    };
    let there = act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_by_key(&key, window, cx);
        ws.active_session().unwrap()
    });
    assert!(there.read_with(&home.cx, |there, _| there.is_remote()));
    home.back_home();
    home.offers(&there, &[GLM]);
    home.opens_profiles_of_new();
    assert!(home.profiles().0.is_empty());
    home.offers(&there, &[GLM, SOL]);
    assert!(home.profiles().0.is_empty());

    let here = home.agents[ONE].clone();
    act(&home.workspace, &mut home.cx, |ws, window, cx| {
        ws.open_by_key(&key, window, cx)
    });
    home.offers(&there, &[]);
    home.offers(&here, &[OPUS]);
    home.opens_profiles_of_shown();
    home.offers(&here, &[OPUS, SOL]);
    assert_eq!(home.profiles(), (Vec::new(), Some(there)));
}

/// Opened on an agent it lists that agent's.
#[gpui::test]
fn on_an_agent_it_lists_that_agents_models(cx: &mut TestAppContext) {
    let mut home = Home::over_agents_here(cx);
    let (one, two) = (home.agents[ONE].clone(), home.agents[TWO].clone());
    home.offers(&one, &[OPUS]);
    home.offers(&two, &[SOL]);
    home.at_tab(12);
    home.opens_profiles_of_shown();
    assert_eq!(home.profiles(), (vec![SOL.into()], Some(two)));
}

/// The app opened again and no tab is built: it follows an agent that this
/// computer's server runs, awake, and lists what that one says. None is
/// started, restarted or woken.
#[gpui::test]
fn with_no_tab_built_it_asks_an_agent_that_runs(cx: &mut TestAppContext) {
    let (workspace, cx, started) = launched(cx);
    let mut home = Home {
        workspace,
        cx,
        agents: Vec::new(),
        dir: crate::TestDir::new(),
        started,
        marks: 0,
    };
    let _served = serve(Vec::new(), Vec::new(), &mut home.cx);
    act(&home.workspace, &mut home.cx, |ws, _, cx| {
        change_saved(ws, 11, |pane| pane.served = Some("off".into()));
        change_saved(ws, 12, |pane| pane.served = Some("on".into()));
        cx.notify();
    });
    let sessions = [
        super::loading::asleep("off"),
        listed("on", Activity::Idle, None),
    ];
    let end = home.answers(THIS_MACHINE, None, &sessions);
    home.cx
        .update(|_, cx| cx.remove_global::<InertTestBackend>());
    home.opens_profiles_of_new();
    assert!(home.profiles().0.is_empty());

    let mut sent = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(10);
    while home.profiles().0.is_empty() {
        assert!(Instant::now() < deadline, "no models came: {sent:?}");
        home.redraw();
        while let Ok(message) = end.incoming().try_recv() {
            if message["type"] == "attach" {
                let state = json!({"sessionId": "s1"});
                let snapshot = relay::snapshot("on", json!([]), state, Vec::new());
                end.send(&snapshot).unwrap();
            } else if message["command"]["type"] == "get_available_models" {
                let id = message["id"].as_str().unwrap();
                let told = json!({"type": "response", "command": "get_available_models",
                    "success": true, "data": answer(&[OPUS])});
                end.send(&relay::response("on", id, told)).unwrap();
            }
            sent.push(message);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(home.profiles(), (vec![OPUS.into()], None));
    let of = |kind: &str| {
        let sent = sent.iter().filter(|message| message["type"] == kind);
        sent.map(|message| message["session"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(of("attach"), ["on"]);
    for kind in ["open", "restart", "wake", "prompt"] {
        assert!(of(kind).is_empty(), "{kind}: {sent:?}");
    }
    assert!(at_home(&home.workspace, &mut home.cx));
}
