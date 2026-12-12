//! Spotify's desktop client over MPRIS: what it plays and the controls the
//! Spotify island sends. The app asks the session bus through `busctl`
//! (part of systemd, so no D-Bus crate is needed):
//!
//! ```text
//! busctl --user --json=short get-property org.mpris.MediaPlayer2.spotify \
//!   /org/mpris/MediaPlayer2 org.mpris.MediaPlayer2.Player PlaybackStatus Metadata
//! ```
//!
//! answers one JSON line per property, in that order:
//!
//! ```json
//! {"type":"s","data":"Playing"}
//! {"type":"a{sv}","data":{"xesam:title":{"type":"s","data":"Song"},
//!  "xesam:artist":{"type":"as","data":["Artist"]}}}
//! ```

use serde_json::Value;

const BUS_NAME: &str = "org.mpris.MediaPlayer2.spotify";
const OBJECT: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// How long `busctl` may wait for Spotify, in seconds.
const TIMEOUT: &str = "--timeout=1";

/// The track Spotify has loaded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NowPlaying {
    pub title: String,
    /// Every artist, joined with ", ".
    pub artist: String,
    pub playing: bool,
}

/// A button on the island.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Previous,
    PlayPause,
    Next,
}

impl Control {
    fn method(self) -> &'static str {
        match self {
            Control::Previous => "Previous",
            Control::PlayPause => "PlayPause",
            Control::Next => "Next",
        }
    }
}

/// `busctl` arguments that read the playback status and the metadata.
pub fn status_args() -> Vec<&'static str> {
    vec![
        "--user",
        TIMEOUT,
        "--json=short",
        "get-property",
        BUS_NAME,
        OBJECT,
        PLAYER,
        "PlaybackStatus",
        "Metadata",
    ]
}

/// `busctl` arguments that press `control`.
pub fn control_args(control: Control) -> Vec<&'static str> {
    vec![
        "--user",
        TIMEOUT,
        "call",
        BUS_NAME,
        OBJECT,
        PLAYER,
        control.method(),
    ]
}

/// What `status_args` printed. `None` when Spotify isn't running, has no
/// track loaded, or answered something unexpected.
pub fn parse_status(stdout: &str) -> Option<NowPlaying> {
    let mut lines = stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(serde_json::from_str::<Value>);
    let status = lines.next()?.ok()?;
    let metadata = lines.next()?.ok()?;
    let status = status.get("data")?.as_str()?;
    let fields = metadata.get("data")?.as_object()?;
    let data = |key: &str| fields.get(key).and_then(|field| field.get("data"));
    let title = data("xesam:title")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if title.is_empty() {
        return None;
    }
    let artist = data("xesam:artist")
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    Some(NowPlaying {
        title,
        artist,
        playing: status == "Playing",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYING: &str = r#"{"type":"s","data":"Playing"}
{"type":"a{sv}","data":{"mpris:length":{"type":"t","data":162152000},"xesam:artist":{"type":"as","data":["bxkq","Other"]},"xesam:autoRating":{"type":"d","data":3.099999999999999977796e-01},"xesam:title":{"type":"s","data":"TE PIENSO - Super Slowed"}}}
"#;

    #[test]
    fn reads_title_every_artist_and_whether_it_plays() {
        assert_eq!(
            parse_status(PLAYING),
            Some(NowPlaying {
                title: "TE PIENSO - Super Slowed".into(),
                artist: "bxkq, Other".into(),
                playing: true,
            })
        );
        let paused = PLAYING.replace("\"Playing\"", "\"Paused\"");
        assert_eq!(parse_status(&paused).map(|now| now.playing), Some(false));
    }

    #[test]
    fn a_track_without_artist_still_shows() {
        let out = "{\"type\":\"s\",\"data\":\"Paused\"}\n{\"type\":\"a{sv}\",\"data\":{\"xesam:title\":{\"type\":\"s\",\"data\":\"Ad\"}}}\n";
        assert_eq!(
            parse_status(out),
            Some(NowPlaying {
                title: "Ad".into(),
                artist: String::new(),
                playing: false,
            })
        );
    }

    #[test]
    fn nothing_when_spotify_is_closed_idle_or_answers_garbage() {
        // busctl prints nothing on stdout when the name isn't on the bus.
        assert_eq!(parse_status(""), None);
        // Spotify open without a track: empty metadata.
        assert_eq!(
            parse_status(
                "{\"type\":\"s\",\"data\":\"Stopped\"}\n{\"type\":\"a{sv}\",\"data\":{}}\n"
            ),
            None
        );
        assert_eq!(
            parse_status("{\"type\":\"s\",\"data\":\"Playing\"}\n"),
            None
        );
        assert_eq!(parse_status("not json\nnot json\n"), None);
    }

    #[test]
    fn controls_call_the_mpris_player_methods() {
        assert_eq!(
            control_args(Control::PlayPause),
            [
                "--user",
                "--timeout=1",
                "call",
                "org.mpris.MediaPlayer2.spotify",
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
                "PlayPause"
            ]
        );
        assert_eq!(control_args(Control::Next).last(), Some(&"Next"));
        assert_eq!(control_args(Control::Previous).last(), Some(&"Previous"));
        assert_eq!(
            status_args()[3..5],
            ["get-property", "org.mpris.MediaPlayer2.spotify"]
        );
        assert_eq!(status_args()[7..], ["PlaybackStatus", "Metadata"]);
    }
}
