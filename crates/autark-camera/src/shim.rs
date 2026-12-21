//! The camera pipeline (see `csrc/camera_shim.c`): open a device or a test pattern and take the newest picture as RGBA.
//! Used from one thread.

use std::ffi::{CString, c_char, c_int};

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn camera_new(
        device: *const c_char,
        mirror: c_int,
        width: c_int,
        max_fps: c_int,
        err: *mut c_char,
        errlen: usize,
    ) -> *mut Raw;
    fn camera_frame(
        camera: *mut Raw,
        dst: *mut u8,
        cap: usize,
        w: *mut c_int,
        h: *mut c_int,
        timeout_ms: c_int,
        err: *mut c_char,
        errlen: usize,
    ) -> c_int;
    fn camera_free(camera: *mut Raw);
}

/// What one look at the pipeline found.
#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    /// A picture, `width` by `height`, in `Camera::pixels`.
    Frame(u32, u32),
    /// Nothing yet.
    Nothing,
    /// GStreamer's words about why it failed.
    Failed(String),
    Ended,
}

pub struct Camera {
    raw: *mut Raw,
    pixels: Vec<u8>,
}

/// Text a C function wrote into a buffer.
fn text(buffer: &[u8]) -> String {
    let end = buffer
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(buffer.len());
    String::from_utf8_lossy(&buffer[..end]).into_owned()
}

impl Camera {
    /// Opens `device` (a `/dev/video` node), or a test pattern when it is empty; the pipeline plays at once.
    pub fn open(device: &str, mirror: bool, width: u32, max_fps: u32) -> Result<Self, String> {
        let device =
            CString::new(device).map_err(|_| "the device name has a null byte in it".to_owned())?;
        let mut error = [0u8; 256];
        // SAFETY: `device` is a C string and `error` is as long as the length says.
        let raw = unsafe {
            camera_new(
                device.as_ptr(),
                c_int::from(mirror),
                width as c_int,
                max_fps as c_int,
                error.as_mut_ptr().cast(),
                error.len(),
            )
        };
        if raw.is_null() {
            Err(text(&error))
        } else {
            Ok(Self {
                raw,
                pixels: Vec::new(),
            })
        }
    }

    /// Waits up to `timeout_ms` for the next picture, or for the pipeline to say something.
    pub fn next(&mut self, timeout_ms: u32) -> Next {
        loop {
            let (mut w, mut h): (c_int, c_int) = (0, 0);
            let mut error = [0u8; 512];
            // SAFETY: `pixels` is as long as its length says and the C side writes no more; `error` likewise.
            let status = unsafe {
                camera_frame(
                    self.raw,
                    self.pixels.as_mut_ptr(),
                    self.pixels.len(),
                    &mut w,
                    &mut h,
                    timeout_ms as c_int,
                    error.as_mut_ptr().cast(),
                    error.len(),
                )
            };
            match status {
                1 => return Next::Frame(w as u32, h as u32),
                // Too small for this size: the picture was dropped, so make room and look again.
                -1 => self.pixels.resize(w as usize * h as usize * 4, 0),
                2 => return Next::Failed(text(&error)),
                3 => return Next::Ended,
                _ => return Next::Nothing,
            }
        }
    }

    /// The picture `next` found, packed RGBA.
    pub fn pixels(&self, width: u32, height: u32) -> &[u8] {
        &self.pixels[..width as usize * height as usize * 4]
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        // SAFETY: `raw` came from `camera_new` and is freed once.
        unsafe { camera_free(self.raw) }
    }
}
