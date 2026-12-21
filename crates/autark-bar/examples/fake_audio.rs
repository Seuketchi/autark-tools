//! A stand-in sound server for looking at the Island's Controls, Tools and mixer pages without the machine's own: it starts a
//! PipeWire and a WirePlumber of its own on the runtime directory it is given, and puts two speakers and a microphone in it
//! (`fake_audio --private-bus`; `fake_audio --private-bus muted` starts with the microphone muted; `streams` adds three
//! apps' streams, for the mixer). PipeWire's socket is
//! `$XDG_RUNTIME_DIR/pipewire-0`, so it runs only on a private session's (the look harness's), and refuses the live one.
//! WirePlumber is told to leave the machine's own devices alone. Everything it starts ends with the session.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[path = "fake/guard.rs"]
mod guard;

/// The properties of a null node that keeps living after `pw-cli` has gone.
fn node(name: &str, description: &str, class: &str) -> String {
    format!(
        "{{ factory.name=support.null-audio-sink node.name={name} node.description=\"{description}\" \
         media.class={class} object.linger=true audio.position=[FL FR] }}"
    )
}

fn main() {
    let args = guard::private_bus_only("fake_audio", "PipeWire's socket");
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_default();
    let mut pipewire = Command::new("pipewire")
        .stdin(Stdio::null())
        .spawn()
        .expect("pipewire");
    let socket = std::path::Path::new(&runtime).join("pipewire-0");
    let waited = Instant::now();
    while !socket.exists() && waited.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    // WirePlumber must not find the machine's own sound cards (or its cameras and Bluetooth): only the nodes made below.
    if let Some(config) = std::env::var_os("XDG_CONFIG_HOME") {
        let dir = std::path::Path::new(&config).join("wireplumber/wireplumber.conf.d");
        let off = "wireplumber.profiles = {\n  main = {\n    monitor.alsa = disabled\n    monitor.alsa-midi = disabled\n    \
                   monitor.bluez = disabled\n    monitor.v4l2 = disabled\n    monitor.libcamera = disabled\n  }\n}\n";
        if std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join("90-fake-audio.conf"), off))
            .is_err()
        {
            eprintln!(
                "fake_audio: could not write WirePlumber's config; it may find the real sound cards"
            );
        }
    }
    let mut session = Command::new("wireplumber")
        .stdin(Stdio::null())
        .spawn()
        .expect("wireplumber");
    std::thread::sleep(Duration::from_millis(800));
    for (name, description, class) in [
        ("fake-speakers", "Fake speakers", "Audio/Sink"),
        ("fake-headphones", "Fake headphones", "Audio/Sink"),
        ("fake-mic", "Fake microphone", "Audio/Source"),
    ] {
        let status = Command::new("pw-cli")
            .args(["create-node", "adapter", &node(name, description, class)])
            .stdout(Stdio::null())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            eprintln!("fake_audio: could not make {name}");
        }
    }
    if args.iter().any(|a| a == "streams") {
        for (app, title) in [
            ("Firefox", "Video"),
            ("Spotify", "A song"),
            ("Fake Game", ""),
        ] {
            let props = format!(
                "{{ factory.name=support.null-audio-sink node.name=app-{} application.name=\"{app}\" \
                 media.name=\"{title}\" media.class=Stream/Output/Audio object.linger=true audio.position=[FL FR] }}",
                app.to_lowercase().replace(' ', "-")
            );
            let status = Command::new("pw-cli")
                .args(["create-node", "adapter", &props])
                .stdout(Stdio::null())
                .status();
            if !status.is_ok_and(|s| s.success()) {
                eprintln!("fake_audio: could not make a stream for {app}");
            }
        }
    }
    if args.iter().any(|a| a == "muted") {
        std::thread::sleep(Duration::from_millis(500));
        let _ = Command::new("wpctl")
            .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "1"])
            .status();
    }
    let _ = pipewire.wait();
    let _ = session.kill();
    let _ = session.wait();
}
