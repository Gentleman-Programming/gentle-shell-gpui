//! Spotify's desktop client over MPRIS: what it plays and the controls the
//! Spotify island sends. The app asks the session bus through `busctl`
//! (part of systemd, so no D-Bus crate is needed):
//!
//! ```text
//! busctl --user --json=short get-property org.mpris.MediaPlayer2.spotify \
//!   /org/mpris/MediaPlayer2 org.mpris.MediaPlayer2.Player PlaybackStatus Metadata \
//!   Shuffle LoopStatus
//! ```
//!
//! answers one JSON line per property, in that order:
//!
//! ```json
//! {"type":"s","data":"Playing"}
//! {"type":"a{sv}","data":{"xesam:title":{"type":"s","data":"Song"},
//!  "xesam:artist":{"type":"as","data":["Artist"]}}}
//! {"type":"b","data":false}
//! {"type":"s","data":"None"}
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
    pub album: String,
    /// The cover, an https URL; empty when Spotify gives none.
    pub art_url: String,
    /// MPRIS track id, an object path that `Control::Seek` needs.
    pub track_id: String,
    pub playing: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// The track's length and where it plays, in microseconds.
    pub length_us: u64,
    pub position_us: u64,
    /// Spotify's own volume, 0 to 100.
    pub volume: u8,
}

/// MPRIS `LoopStatus`: what Spotify plays again when the track ends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    Playlist,
    Track,
}

impl Repeat {
    /// The next mode on a click, in Spotify's own order.
    pub fn next(self) -> Self {
        match self {
            Repeat::Off => Repeat::Playlist,
            Repeat::Playlist => Repeat::Track,
            Repeat::Track => Repeat::Off,
        }
    }

    fn status(self) -> &'static str {
        match self {
            Repeat::Off => "None",
            Repeat::Playlist => "Playlist",
            Repeat::Track => "Track",
        }
    }

    fn parse(status: &str) -> Self {
        match status {
            "Playlist" => Repeat::Playlist,
            "Track" => Repeat::Track,
            _ => Repeat::Off,
        }
    }
}

/// A button on the island.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    Previous,
    PlayPause,
    Next,
    /// Turn shuffle on or off.
    Shuffle(bool),
    /// Set the repeat mode.
    Repeat(Repeat),
    /// Jump to `position_us` in the track `track_id`.
    Seek {
        track_id: String,
        position_us: u64,
    },
    /// Set Spotify's volume, 0 to 100.
    Volume(u8),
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
        "Shuffle",
        "LoopStatus",
        "Position",
        "Volume",
    ]
}

/// `busctl` arguments that press `control`: a player method, or a write to
/// the `Shuffle`, `LoopStatus` or `Volume` property.
pub fn control_args(control: Control) -> Vec<String> {
    let call = |method: &str| {
        ["call", BUS_NAME, OBJECT, PLAYER, method]
            .map(String::from)
            .to_vec()
    };
    let set = |property: &str, kind: &str, value: String| {
        let mut args = ["set-property", BUS_NAME, OBJECT, PLAYER, property, kind]
            .map(String::from)
            .to_vec();
        args.push(value);
        args
    };
    let rest = match control {
        Control::Previous => call("Previous"),
        Control::PlayPause => call("PlayPause"),
        Control::Next => call("Next"),
        Control::Shuffle(on) => set("Shuffle", "b", on.to_string()),
        Control::Repeat(repeat) => set("LoopStatus", "s", repeat.status().into()),
        Control::Seek {
            track_id,
            position_us,
        } => {
            let mut args = call("SetPosition");
            args.extend(["ox".into(), track_id, position_us.to_string()]);
            args
        }
        Control::Volume(volume) => set(
            "Volume",
            "d",
            (f64::from(volume.min(100)) / 100.).to_string(),
        ),
    };
    ["--user", TIMEOUT]
        .map(String::from)
        .into_iter()
        .chain(rest)
        .collect()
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
    // Shuffle, LoopStatus, Position and Volume follow; missing ones read as
    // off, zero or silent.
    let mut next = || {
        lines
            .next()
            .and_then(Result::ok)
            .and_then(|value| value.get("data").cloned())
    };
    let shuffle = next().and_then(|v| v.as_bool()).unwrap_or_default();
    let repeat = next()
        .and_then(|v| v.as_str().map(Repeat::parse))
        .unwrap_or_default();
    let position = next().and_then(|v| v.as_i64()).unwrap_or_default();
    let volume = next().and_then(|v| v.as_f64()).unwrap_or_default();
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
    let text = |key: &str| {
        data(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let length_us = data("mpris:length")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let mut position_us = u64::try_from(position).unwrap_or_default();
    if length_us > 0 {
        position_us = position_us.min(length_us);
    }
    Some(NowPlaying {
        title,
        artist,
        album: text("xesam:album"),
        art_url: text("mpris:artUrl"),
        track_id: text("mpris:trackid"),
        playing: status == "Playing",
        shuffle,
        repeat,
        length_us,
        position_us,
        volume: (volume.clamp(0., 1.) * 100.).round() as u8,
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
                shuffle: false,
                repeat: Repeat::Off,
                length_us: 162152000,
                ..Default::default()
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
                shuffle: false,
                repeat: Repeat::Off,
                ..Default::default()
            })
        );
    }

    #[test]
    fn reads_shuffle_and_repeat() {
        let out = format!(
            "{PLAYING}{{\"type\":\"b\",\"data\":true}}\n{{\"type\":\"s\",\"data\":\"Track\"}}\n"
        );
        let now = parse_status(&out).unwrap();
        assert!(now.shuffle);
        assert_eq!(now.repeat, Repeat::Track);
        let out = format!(
            "{PLAYING}{{\"type\":\"b\",\"data\":false}}\n{{\"type\":\"s\",\"data\":\"Playlist\"}}\n"
        );
        let now = parse_status(&out).unwrap();
        assert!(!now.shuffle);
        assert_eq!(now.repeat, Repeat::Playlist);
        let out = format!(
            "{PLAYING}{{\"type\":\"b\",\"data\":false}}\n{{\"type\":\"s\",\"data\":\"None\"}}\n"
        );
        assert_eq!(parse_status(&out).unwrap().repeat, Repeat::Off);
    }

    #[test]
    fn reads_album_cover_track_position_and_volume() {
        let out = r#"{"type":"s","data":"Playing"}
{"type":"a{sv}","data":{"mpris:trackid":{"type":"s","data":"/com/spotify/track/2zVG"},"mpris:length":{"type":"t","data":136891000},"mpris:artUrl":{"type":"s","data":"https://i.scdn.co/image/ab67"},"xesam:album":{"type":"s","data":"Revil"},"xesam:artist":{"type":"as","data":["UdieNnx"]},"xesam:title":{"type":"s","data":"Revil - Slowed"}}}
{"type":"b","data":true}
{"type":"s","data":"Playlist"}
{"type":"x","data":57425000}
{"type":"d","data":6.379797055008773476459e-01}
"#;
        assert_eq!(
            parse_status(out),
            Some(NowPlaying {
                title: "Revil - Slowed".into(),
                artist: "UdieNnx".into(),
                album: "Revil".into(),
                art_url: "https://i.scdn.co/image/ab67".into(),
                track_id: "/com/spotify/track/2zVG".into(),
                playing: true,
                shuffle: true,
                repeat: Repeat::Playlist,
                length_us: 136891000,
                position_us: 57425000,
                volume: 64,
            })
        );
    }

    #[test]
    fn position_never_passes_the_length_and_volume_stays_in_range() {
        let out = format!(
            "{PLAYING}{{\"type\":\"b\",\"data\":false}}\n{{\"type\":\"s\",\"data\":\"None\"}}\n{{\"type\":\"x\",\"data\":999999999999}}\n{{\"type\":\"d\",\"data\":1.7}}\n"
        );
        let now = parse_status(&out).unwrap();
        assert_eq!(now.position_us, 162152000);
        assert_eq!(now.volume, 100);
        let out = format!(
            "{PLAYING}{{\"type\":\"b\",\"data\":false}}\n{{\"type\":\"s\",\"data\":\"None\"}}\n{{\"type\":\"x\",\"data\":-5}}\n{{\"type\":\"d\",\"data\":-0.2}}\n"
        );
        let now = parse_status(&out).unwrap();
        assert_eq!(now.position_us, 0);
        assert_eq!(now.volume, 0);
    }

    #[test]
    fn seek_and_volume_call_set_position_and_set_the_volume() {
        assert_eq!(
            control_args(Control::Seek {
                track_id: "/com/spotify/track/2zVG".into(),
                position_us: 57425000,
            }),
            [
                "--user",
                "--timeout=1",
                "call",
                "org.mpris.MediaPlayer2.spotify",
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
                "SetPosition",
                "ox",
                "/com/spotify/track/2zVG",
                "57425000"
            ]
        );
        assert_eq!(
            control_args(Control::Volume(64))[2..],
            [
                "set-property",
                "org.mpris.MediaPlayer2.spotify",
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
                "Volume",
                "d",
                "0.64"
            ]
        );
        assert_eq!(control_args(Control::Volume(0)).last().unwrap(), "0");
        assert_eq!(control_args(Control::Volume(100)).last().unwrap(), "1");
        assert_eq!(control_args(Control::Volume(250)).last().unwrap(), "1");
    }

    #[test]
    fn repeat_cycles_off_playlist_track() {
        assert_eq!(Repeat::Off.next(), Repeat::Playlist);
        assert_eq!(Repeat::Playlist.next(), Repeat::Track);
        assert_eq!(Repeat::Track.next(), Repeat::Off);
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
        assert_eq!(control_args(Control::Next).last().unwrap(), "Next");
        assert_eq!(control_args(Control::Previous).last().unwrap(), "Previous");
        assert_eq!(
            status_args()[3..5],
            ["get-property", "org.mpris.MediaPlayer2.spotify"]
        );
        assert_eq!(
            status_args()[7..],
            [
                "PlaybackStatus",
                "Metadata",
                "Shuffle",
                "LoopStatus",
                "Position",
                "Volume"
            ]
        );
    }

    #[test]
    fn shuffle_and_repeat_set_the_mpris_properties() {
        assert_eq!(
            control_args(Control::Shuffle(true)),
            [
                "--user",
                "--timeout=1",
                "set-property",
                "org.mpris.MediaPlayer2.spotify",
                "/org/mpris/MediaPlayer2",
                "org.mpris.MediaPlayer2.Player",
                "Shuffle",
                "b",
                "true"
            ]
        );
        assert_eq!(
            control_args(Control::Shuffle(false))[6..],
            ["Shuffle", "b", "false"]
        );
        assert_eq!(
            control_args(Control::Repeat(Repeat::Off))[6..],
            ["LoopStatus", "s", "None"]
        );
        assert_eq!(
            control_args(Control::Repeat(Repeat::Playlist))[6..],
            ["LoopStatus", "s", "Playlist"]
        );
        assert_eq!(
            control_args(Control::Repeat(Repeat::Track))[6..],
            ["LoopStatus", "s", "Track"]
        );
    }
}
