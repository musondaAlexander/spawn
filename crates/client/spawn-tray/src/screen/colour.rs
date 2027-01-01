//! Screen colours to video's (NV12, BT.709), for the rare graphics card
//! that cannot do it itself.

/// Converts rows of `pitch` bytes with four bytes a pixel (blue, green, red,
/// unused) to `nv12`, which has the size for `width` and as many rows.
pub(super) fn to_nv12(bgra: &[u8], pitch: usize, width: usize, nv12: &mut [u8]) {
    let height = nv12.len() * 2 / 3 / width;
    let (light, colours) = nv12.split_at_mut(width * height);
    let clamp = |value: i32| u8::try_from(value.clamp(0, 255)).unwrap_or(0);
    let parts = |pixel: &[u8]| {
        (
            i32::from(pixel[0]),
            i32::from(pixel[1]),
            i32::from(pixel[2]),
        )
    };
    for (row, to) in bgra.chunks_exact(pitch).zip(light.chunks_exact_mut(width)) {
        for (pixel, to) in row.as_chunks::<4>().0.iter().zip(to) {
            let (b, g, r) = parts(pixel);
            *to = clamp((16 * b + 157 * g + 47 * r + 4224) >> 8);
        }
    }
    for (row, to) in bgra
        .chunks_exact(pitch * 2)
        .zip(colours.chunks_exact_mut(width))
    {
        for (pixel, to) in row.as_chunks::<8>().0.iter().zip(to.as_chunks_mut::<2>().0) {
            let (b, g, r) = parts(pixel);
            to[0] = clamp((112 * b - 86 * g - 26 * r + 32896) >> 8);
            to[1] = clamp((-10 * b - 102 * g + 112 * r + 32896) >> 8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_colours_come_out_right() {
        for (bgr, expected) in [
            ([0, 0, 0], [16, 128, 128]),
            ([255, 255, 255], [235, 128, 128]),
            ([0, 0, 255], [63, 102, 240]),
            ([255, 0, 0], [32, 240, 118]),
        ] {
            // Two by two pixels in rows that are longer than the picture.
            let pixel = [bgr[0], bgr[1], bgr[2], 0];
            let row = [pixel, pixel, [9; 4]].concat();
            let mut nv12 = vec![0; 6];
            to_nv12(&[row.clone(), row].concat(), 12, 2, &mut nv12);
            let near = |got: u8, want: u8| got.abs_diff(want) <= 1;
            assert!(nv12[..4].iter().all(|y| near(*y, expected[0])), "{nv12:?}");
            assert!(
                near(nv12[4], expected[1]) && near(nv12[5], expected[2]),
                "{nv12:?}"
            );
        }
    }
}
