//! What the camera helper (`autark-camera`) hands the bar: pictures over a pipe, and why it stopped. The helper owns
//! GStreamer and the bar does not link it, so the two meet only here, in a few bytes each side can read.
//!
//! A picture is a header, `ACAM`, the width and the height as little-endian `u32`, and then `width * height * 4` bytes of
//! packed RGBA. The helper says why it stopped as one line on its standard error (see [`Failure`]).

use std::io::{self, Read, Write};

const MAGIC: [u8; 4] = *b"ACAM";
/// The longest side a picture may have: a header that says more is not one of ours.
pub const MAX_SIDE: u32 = 4096;

/// Writes one picture. `rgba` must be `width * height * 4` bytes.
pub fn write_frame(out: &mut impl Write, width: u32, height: u32, rgba: &[u8]) -> io::Result<()> {
    if rgba.len() != width as usize * height as usize * 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the pixels are not width * height * 4 bytes",
        ));
    }
    let mut header = [0u8; 12];
    header[..4].copy_from_slice(&MAGIC);
    header[4..8].copy_from_slice(&width.to_le_bytes());
    header[8..].copy_from_slice(&height.to_le_bytes());
    out.write_all(&header)?;
    out.write_all(rgba)?;
    out.flush()
}

/// Reads the next picture into `pixels` (which is resized to fit) and says how big it is. `None` when the pipe ended
/// between two pictures; an error when it ended in the middle of one or the header is not ours.
pub fn read_frame(input: &mut impl Read, pixels: &mut Vec<u8>) -> io::Result<Option<(u32, u32)>> {
    let mut header = [0u8; 12];
    let mut got = 0;
    while got < header.len() {
        match input.read(&mut header[got..])? {
            0 if got == 0 => return Ok(None),
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            n => got += n,
        }
    }
    if header[..4] != MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "not a picture"));
    }
    let width = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let height = u32::from_le_bytes([header[8], header[9], header[10], header[11]]);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a picture of an impossible size",
        ));
    }
    pixels.resize(width as usize * height as usize * 4, 0);
    input.read_exact(pixels)?;
    Ok(Some((width, height)))
}

/// Why the helper stopped, as the page words it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The device is there and this user may not open it.
    Denied,
    /// Another program has the camera.
    Busy,
    /// There is no such device.
    NoDevice,
    Other(String),
}

impl Failure {
    /// The line the helper writes: `denied`, `busy`, `none`, or `failed: <text>`.
    pub fn line(&self) -> String {
        match self {
            Failure::Denied => "denied".to_owned(),
            Failure::Busy => "busy".to_owned(),
            Failure::NoDevice => "none".to_owned(),
            Failure::Other(text) => format!("failed: {}", text.replace('\n', " ")),
        }
    }

    /// What a line says (the last non-empty one of what the helper wrote); anything else is a failure with that text.
    pub fn parse(text: &str) -> Option<Failure> {
        let line = text
            .lines()
            .rev()
            .find(|line| !line.trim().is_empty())?
            .trim();
        Some(match line {
            "denied" => Failure::Denied,
            "busy" => Failure::Busy,
            "none" => Failure::NoDevice,
            other => Failure::Other(other.strip_prefix("failed: ").unwrap_or(other).to_owned()),
        })
    }

    /// What GStreamer's error says (its message and its debug text) means. v4l2src puts the system error in the debug text.
    pub fn from_gstreamer(text: &str) -> Failure {
        let text_lower = text.to_ascii_lowercase();
        if text_lower.contains("permission denied") || text_lower.contains("not authorized") {
            Failure::Denied
        } else if text_lower.contains("busy") {
            Failure::Busy
        } else if text_lower.contains("no such file") || text_lower.contains("no such device") {
            Failure::NoDevice
        } else {
            Failure::Other(text.trim().to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_goes_through_a_pipe_and_the_pipe_ending_between_pictures_is_not_an_error() {
        let mut pipe = Vec::new();
        write_frame(&mut pipe, 2, 1, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        write_frame(&mut pipe, 1, 1, &[9, 9, 9, 9]).unwrap();
        let mut input = pipe.as_slice();
        let mut pixels = Vec::new();
        assert_eq!(read_frame(&mut input, &mut pixels).unwrap(), Some((2, 1)));
        assert_eq!(pixels, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(read_frame(&mut input, &mut pixels).unwrap(), Some((1, 1)));
        assert_eq!(pixels, [9, 9, 9, 9], "resized to the smaller picture");
        assert_eq!(read_frame(&mut input, &mut pixels).unwrap(), None);
    }

    #[test]
    fn a_picture_cut_short_a_stranger_and_an_impossible_size_are_errors() {
        let mut pixels = Vec::new();
        let mut pipe = Vec::new();
        write_frame(&mut pipe, 2, 2, &[0; 16]).unwrap();
        let cut = &pipe[..pipe.len() - 3];
        assert!(
            read_frame(&mut &cut[..], &mut pixels).is_err(),
            "in the pixels"
        );
        assert!(
            read_frame(&mut &pipe[..5], &mut pixels).is_err(),
            "in the header"
        );
        assert!(read_frame(&mut &b"GET / HTTP/1.1\r\n"[..], &mut pixels).is_err());
        let mut big = Vec::new();
        big.extend(MAGIC);
        big.extend((MAX_SIDE + 1).to_le_bytes());
        big.extend(1u32.to_le_bytes());
        assert!(read_frame(&mut big.as_slice(), &mut pixels).is_err());
        let mut zero = Vec::new();
        zero.extend(MAGIC);
        zero.extend(0u32.to_le_bytes());
        zero.extend(5u32.to_le_bytes());
        assert!(read_frame(&mut zero.as_slice(), &mut pixels).is_err());
        assert!(write_frame(&mut Vec::new(), 2, 2, &[0; 3]).is_err());
    }

    #[test]
    fn a_failure_goes_through_its_line_and_gstreamers_words_are_sorted() {
        for failure in [
            Failure::Denied,
            Failure::Busy,
            Failure::NoDevice,
            Failure::Other("the pipeline broke".into()),
        ] {
            assert_eq!(Failure::parse(&failure.line()), Some(failure));
        }
        assert_eq!(Failure::parse(""), None);
        assert_eq!(
            Failure::parse("noise\nbusy\n"),
            Some(Failure::Busy),
            "the last line"
        );
        assert_eq!(
            Failure::from_gstreamer(
                "Could not open device '/dev/video0' for reading and writing. | system error: Permission denied"
            ),
            Failure::Denied
        );
        assert_eq!(
            Failure::from_gstreamer(
                "Could not open device | system error: Device or resource busy"
            ),
            Failure::Busy
        );
        assert_eq!(
            Failure::from_gstreamer(
                "Cannot identify device '/dev/video9'. | system error: No such file or directory"
            ),
            Failure::NoDevice
        );
        assert_eq!(
            Failure::from_gstreamer(" something else "),
            Failure::Other("something else".into())
        );
    }
}
