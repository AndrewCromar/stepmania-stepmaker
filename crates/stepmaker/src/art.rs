//! Turning a video's thumbnail into pictures shaped the way the game shows them.

use anyhow::Result;
use image::imageops::{self, FilterType};
use image::{DynamicImage, RgbImage, codecs::jpeg::JpegEncoder};

/// Song select shows a strip about three times as wide as it's tall.
const BANNER: (u32, u32) = (1024, 320);
const BACKGROUND: (u32, u32) = (1280, 720);

/// The thumbnail as a JPEG, without the bars that pad it to a video's shape.
pub fn cover(thumbnail: &[u8]) -> Result<Vec<u8>> {
    jpeg(&without_bars(&image::load_from_memory(thumbnail)?.into_rgb8()))
}

/// A banner and a background that show the whole cover, as JPEGs.
pub fn banner_and_background(cover: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let cover = image::load_from_memory(cover)?.into_rgb8();
    Ok((jpeg(&widen(&cover, BANNER))?, jpeg(&widen(&cover, BACKGROUND))?))
}

fn jpeg(picture: &RgbImage) -> Result<Vec<u8>> {
    let mut bytes = vec![];
    picture.write_with_encoder(JpegEncoder::new_with_quality(&mut bytes, 90))?;
    Ok(bytes)
}

/// The whole picture in the middle, over a dim and blurry copy that fills the rest.
fn widen(picture: &RgbImage, (width, height): (u32, u32)) -> RgbImage {
    let shape = picture.width() as f64 / picture.height() as f64;
    if (shape / (width as f64 / height as f64) - 1.0).abs() < 0.03 {
        return imageops::resize(picture, width, height, FilterType::CatmullRom);
    }
    // Shrinking to a few pixels and stretching back is a cheap, strong blur.
    let filled = DynamicImage::from(picture.clone()).resize_to_fill(width, height, FilterType::Triangle).into_rgb8();
    let tiny = imageops::resize(&filled, width / 40, height / 40, FilterType::Triangle);
    let mut out = imageops::resize(&tiny, width, height, FilterType::Gaussian);
    out.pixels_mut().flat_map(|p| &mut p.0).for_each(|v| *v = (*v as f32 * 0.55) as u8);

    let scale = (width as f64 / picture.width() as f64).min(height as f64 / picture.height() as f64);
    let fit = |side: u32| ((side as f64 * scale).round() as u32).max(1);
    let (w, h) = (fit(picture.width()), fit(picture.height()));
    let whole = imageops::resize(picture, w, h, FilterType::CatmullRom);
    imageops::replace(&mut out, &whole, (width as i64 - w as i64) / 2, (height as i64 - h as i64) / 2);
    out
}

/// Cut off black bars, and the plain or blurry sides around a square cover.
fn without_bars(picture: &RgbImage) -> RgbImage {
    let (w, h) = picture.dimensions();
    let dark = |x: u32, y: u32| picture.get_pixel(x, y).0.iter().all(|v| *v < 20);
    let dark_row = |y: &u32| (0..w).all(|x| dark(x, *y));
    let dark_column = |x: &u32| (0..h).all(|y| dark(*x, y));
    let top = (0..h).take_while(dark_row).count() as u32;
    let left = (0..w).take_while(dark_column).count() as u32;
    if top == h {
        return picture.clone();
    }
    let bottom = (0..h).rev().take_while(dark_row).count() as u32;
    let right = (0..w).rev().take_while(dark_column).count() as u32;
    // A few dark pixels at the edge are part of the picture.
    let bars = |a: u32, b: u32, side: u32| if a.min(b) * 25 > side { (a, side - a - b) } else { (0, side) };
    let ((x, w), (y, h)) = (bars(left, right, w), bars(top, bottom, h));
    let inner = imageops::crop_imm(picture, x, y, w, h).to_image();
    if w > h && has_padded_sides(&inner) {
        return imageops::crop_imm(&inner, (w - h) / 2, 0, h, h).to_image();
    }
    inner
}

/// Is this a square picture with smooth filling on both sides?
fn has_padded_sides(picture: &RgbImage) -> bool {
    let (w, h) = picture.dimensions();
    let side = (w - h) / 2;
    if side < 24 {
        return false;
    }
    // Average change between pixels `step` apart, over a range of columns.
    let change = |from: u32, to: u32, step: u32| {
        let (mut sum, mut count) = (0u64, 0u64);
        for y in (0..h).step_by(3) {
            for x in from..to {
                let (a, b) = (picture.get_pixel(x, y).0, picture.get_pixel(x + step, y).0);
                sum += a.iter().zip(b).map(|(a, b)| a.abs_diff(b) as u64).sum::<u64>();
                count += 3;
            }
        }
        sum as f64 / count as f64
    };
    let margin = 8;
    let sides = change(0, side - margin, 1).max(change(w - side + margin, w - 1, 1));
    let middle = change(side + margin, w - side - margin, 1);
    // A jump right where a square would start and end.
    let seams = change(side - 5, side - 4, 9).min(change(w - side - 5, w - side - 4, 9));
    let nearby = change(4, side - 13, 9).max(change(w - side + 4, w - 13, 9));
    sides < 1.5 && sides < 0.5 * middle && seams > 6.0 && seams > 3.0 * nearby
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    /// Something with detail everywhere.
    fn busy(w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let v = ((x * 7919) ^ (y * 104_729)).wrapping_mul(2_654_435_761) >> 24;
            Rgb([60 + (v / 2) as u8, (x * 255 / w) as u8, (y * 255 / h) as u8])
        })
    }

    fn padded(w: u32, h: u32, inner: &RgbImage, fill: impl Fn(u32, u32) -> Rgb<u8>) -> RgbImage {
        let mut out = RgbImage::from_fn(w, h, fill);
        let (x, y) = ((w - inner.width()) / 2, (h - inner.height()) / 2);
        imageops::replace(&mut out, inner, x as i64, y as i64);
        out
    }

    #[test]
    fn finds_the_picture_inside_the_bars() {
        let (square, wide) = (busy(360, 360), busy(480, 270));
        for (name, picture, inner) in [
            ("black sides", padded(640, 360, &square, |_, _| Rgb([0, 0, 0])), &square),
            ("plain sides", padded(640, 360, &square, |_, _| Rgb([230, 40, 40])), &square),
            ("shaded sides", padded(640, 360, &square, |x, y| Rgb([(x / 8) as u8, (y / 6) as u8, 30])), &square),
            ("black top and bottom", padded(480, 360, &wide, |_, _| Rgb([3, 3, 3])), &wide),
            ("no bars", wide.clone(), &wide),
            ("already square", square.clone(), &square),
        ] {
            assert!(without_bars(&picture) == *inner, "{name}: got {:?}", without_bars(&picture).dimensions());
        }
        // Nothing to find: it must come through whole.
        for plain in [[0, 0, 0], [90, 120, 200]] {
            let picture = RgbImage::from_pixel(640, 360, Rgb(plain));
            assert_eq!(without_bars(&picture).dimensions(), (640, 360));
        }
    }

    #[test]
    fn shows_the_whole_cover() {
        for (w, h) in [(360, 360), (640, 360), (100, 700), (1, 1), (3000, 200)] {
            let bytes = jpeg(&RgbImage::from_pixel(w, h, Rgb([200, 200, 200]))).unwrap();
            let (banner, background) = banner_and_background(&bytes).unwrap();
            for (bytes, size) in [(banner, BANNER), (background, BACKGROUND)] {
                let made = image::load_from_memory(&bytes).unwrap().into_rgb8();
                assert_eq!(made.dimensions(), size);
                assert!(made.get_pixel(size.0 / 2, size.1 / 2).0[0] > 190, "{w}x{h}: the middle was dimmed");
            }
        }
        assert!(cover(b"not a picture").is_err());
    }
}
