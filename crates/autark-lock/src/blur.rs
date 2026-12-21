//! A box blur on a small picture, for the Frost lock screen's wallpaper: the wallpaper is drawn at an eighth of the
//! size, blurred here in three passes (which together are close to a Gaussian), and drawn back up to fill the screen.
//! The picture is cairo's ARGB32, so four bytes a pixel; the blur treats the channels alike.

/// Blurs `px`, `width` by `height` pixels of four bytes, with a box of `radius` pixels either side, `passes` times
/// over, each way. The edges repeat their last pixel. A radius of 0 changes nothing.
pub fn box_blur(px: &mut [u8], width: usize, height: usize, radius: usize, passes: usize) {
    assert!(
        px.len() >= width * height * 4,
        "the picture is smaller than its size"
    );
    if radius == 0 || width == 0 || height == 0 {
        return;
    }
    let mut scratch = vec![0u8; width.max(height) * 4];
    let mut column = vec![0u8; height * 4];
    for _ in 0..passes {
        for row in px[..width * height * 4].chunks_exact_mut(width * 4) {
            blur_line(row, 4, width, radius, &mut scratch);
        }
        for x in 0..width {
            // A column is every `width`th pixel, so it is copied out, blurred and copied back.
            for y in 0..height {
                let at = (y * width + x) * 4;
                column[y * 4..y * 4 + 4].copy_from_slice(&px[at..at + 4]);
            }
            blur_line(&mut column, 4, height, radius, &mut scratch);
            for y in 0..height {
                let at = (y * width + x) * 4;
                px[at..at + 4].copy_from_slice(&column[y * 4..y * 4 + 4]);
            }
        }
    }
}

/// One line of `len` pixels of `step` bytes, blurred in place with a running sum; `scratch` is as long as the line.
fn blur_line(line: &mut [u8], step: usize, len: usize, radius: usize, scratch: &mut [u8]) {
    let scratch = &mut scratch[..len * step];
    scratch.copy_from_slice(&line[..len * step]);
    let window = (2 * radius + 1) as u32;
    let at = |i: isize| -> usize { i.clamp(0, len as isize - 1) as usize * step };
    for channel in 0..step {
        let mut sum: u32 = 0;
        for i in -(radius as isize)..=radius as isize {
            sum += u32::from(scratch[at(i) + channel]);
        }
        for i in 0..len {
            line[i * step + channel] = ((sum + window / 2) / window) as u8;
            sum += u32::from(scratch[at(i as isize + radius as isize + 1) + channel]);
            sum -= u32::from(scratch[at(i as isize - radius as isize) + channel]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stripes of `period` pixels, black and white, across a picture.
    fn stripes(width: usize, height: usize, period: usize) -> Vec<u8> {
        let mut px = vec![0u8; width * height * 4];
        for y in 0..height {
            for x in 0..width {
                let on = (x / period).is_multiple_of(2);
                let at = (y * width + x) * 4;
                px[at..at + 4].copy_from_slice(&[if on { 255 } else { 0 }; 4]);
            }
        }
        px
    }

    /// The biggest step between two pixels of a row, over the middle of the picture (the edges repeat).
    fn contrast(px: &[u8], width: usize) -> i32 {
        let row = &px[..width * 4];
        let values: Vec<i32> = (width / 4..width * 3 / 4)
            .map(|x| i32::from(row[x * 4]))
            .collect();
        values.iter().max().unwrap() - values.iter().min().unwrap()
    }

    #[test]
    fn three_passes_take_the_stripes_down_by_at_least_four_fifths() {
        // The lock draws the wallpaper at an eighth of the size, so a stripe of 16 px is 2 px here.
        let mut px = stripes(160, 100, 2);
        let before = contrast(&px, 160);
        box_blur(&mut px, 160, 100, 3, 3);
        let after = contrast(&px, 160);
        assert_eq!(before, 255);
        assert!(after * 5 <= before, "stripes went from {before} to {after}");
    }

    #[test]
    fn a_flat_picture_stays_flat_and_a_zero_radius_changes_nothing() {
        let mut flat = vec![77u8; 40 * 30 * 4];
        box_blur(&mut flat, 40, 30, 3, 3);
        assert!(flat.iter().all(|&byte| byte == 77));
        let mut px = stripes(40, 30, 2);
        let same = px.clone();
        box_blur(&mut px, 40, 30, 0, 3);
        assert_eq!(px, same);
    }
}
