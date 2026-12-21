//! The camera helper of the Island's mirror page. It owns GStreamer, so the bar does not link it: it opens the camera, and
//! writes mirrored RGBA pictures to its standard output (see `autark_common::frames`) until it is killed or the pipe is
//! closed. Opening the camera is what lights it, so the page starts this program on a click and ends it when the page is
//! left. Why it stopped is one line on its standard error.
//!
//! `autark-camera [--device /dev/videoN] [--width N] [--fps N] [--no-mirror]`: with no device, or with
//! `AUTARK_CAMERA_SOURCE=test` in the environment, a moving test pattern stands in for the camera.

mod shim;

use std::fs::OpenOptions;
use std::process::ExitCode;

use autark_common::frames::{Failure, write_frame};

use shim::{Camera, Next};

#[derive(Debug, PartialEq, Eq)]
struct Options {
    device: String,
    width: u32,
    fps: u32,
    mirror: bool,
}

/// What the command line asks for, or why it can't be done. A device must be a `/dev/video` node.
fn parse(args: &[String], test: bool) -> Result<Options, String> {
    let mut options = Options {
        device: String::new(),
        width: 480,
        fps: 30,
        mirror: true,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut number = |name: &str, low: u32, high: u32| -> Result<u32, String> {
            args.next()
                .and_then(|value| value.parse::<u32>().ok())
                .filter(|value| (low..=high).contains(value))
                .ok_or_else(|| format!("{name} wants a number from {low} to {high}"))
        };
        match arg.as_str() {
            "--device" => {
                let device = args.next().ok_or("--device wants a path")?;
                if !is_video_node(device) {
                    return Err(format!("{device} is not a /dev/video node"));
                }
                options.device = device.clone();
            }
            "--width" => options.width = number("--width", 16, 1920)?,
            "--fps" => options.fps = number("--fps", 1, 60)?,
            "--no-mirror" => options.mirror = false,
            other => return Err(format!("unknown argument {other}")),
        }
    }
    if test {
        options.device.clear();
    }
    Ok(options)
}

/// `/dev/video` and a number, and nothing else: the name goes into a pipeline description.
fn is_video_node(path: &str) -> bool {
    path.strip_prefix("/dev/video")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn stop(failure: &Failure) -> ExitCode {
    eprintln!("{}", failure.line());
    ExitCode::from(1)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let test = std::env::var("AUTARK_CAMERA_SOURCE").is_ok_and(|v| v == "test");
    let options = match parse(&args, test) {
        Ok(options) => options,
        Err(text) => {
            eprintln!("autark-camera: {text}");
            return ExitCode::from(2);
        }
    };
    if !options.device.is_empty() && !std::path::Path::new(&options.device).exists() {
        return stop(&Failure::NoDevice);
    }
    let mut camera = match Camera::open(&options.device, options.mirror, options.width, options.fps)
    {
        Ok(camera) => camera,
        Err(text) => return stop(&Failure::from_gstreamer(&text)),
    };
    // /dev/stdout, not `std::io::stdout()`: that one flushes at every newline, which pictures are full of.
    let mut out = match OpenOptions::new().write(true).open("/dev/stdout") {
        Ok(out) => out,
        Err(err) => return stop(&Failure::Other(format!("no standard output: {err}"))),
    };
    loop {
        match camera.next(200) {
            Next::Frame(width, height) => {
                // The page has closed its end of the pipe: it has left, and the camera goes off with this process.
                if write_frame(&mut out, width, height, camera.pixels(width, height)).is_err() {
                    return ExitCode::SUCCESS;
                }
            }
            Next::Nothing => {}
            Next::Failed(text) => return stop(&Failure::from_gstreamer(&text)),
            Next::Ended => return ExitCode::SUCCESS,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn the_command_line_takes_a_video_node_a_width_a_rate_and_mirroring() {
        let options = parse(&args(&[]), false).unwrap();
        assert_eq!(
            options,
            Options {
                device: String::new(),
                width: 480,
                fps: 30,
                mirror: true
            }
        );
        let options = parse(
            &args(&[
                "--device",
                "/dev/video2",
                "--width",
                "320",
                "--fps",
                "15",
                "--no-mirror",
            ]),
            false,
        )
        .unwrap();
        assert_eq!(options.device, "/dev/video2");
        assert_eq!(
            (options.width, options.fps, options.mirror),
            (320, 15, false)
        );
    }

    #[test]
    fn a_device_that_is_not_a_video_node_or_a_number_out_of_range_is_refused() {
        for bad in [
            &["--device", "/etc/passwd"][..],
            &["--device", "/dev/video"],
            &["--device", "/dev/video0\" ! fakesink"],
            &["--device", "/dev/../dev/video0"],
            &["--device"],
            &["--width", "0"],
            &["--width", "many"],
            &["--fps", "500"],
            &["--bogus"],
        ] {
            assert!(parse(&args(bad), false).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_test_source_replaces_whatever_device_was_named() {
        let options = parse(&args(&["--device", "/dev/video0"]), true).unwrap();
        assert_eq!(options.device, "");
    }
}
