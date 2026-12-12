use std::{io::Read, time::Duration};

use tracing::warn;
use xcursor::{
    CursorTheme,
    parser::{Image, parse_xcursor},
};

static FALLBACK_CURSOR_DATA: &[u8] = include_bytes!("../resources/cursor.rgba");

pub struct Cursor {
    icons: Vec<Image>,
    size: u32,
}

impl Cursor {
    pub fn load() -> Cursor {
        let name = std::env::var("XCURSOR_THEME")
            .ok()
            .unwrap_or_else(|| "default".into());
        let size = std::env::var("XCURSOR_SIZE")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|size| *size > 0)
            .unwrap_or(24);

        let theme = CursorTheme::load(&name);
        let icons = load_icon(&theme)
            .map_err(|err| warn!("Unable to load xcursor: {}, using fallback cursor", err))
            .unwrap_or_else(|_| vec![fallback_image()]);

        Cursor { icons, size }
    }

    pub fn get_image(&self, scale: u32, time: Duration) -> Image {
        let size = self.size.saturating_mul(scale.max(1));
        frame(time.as_millis(), size, &self.icons)
    }
}

fn fallback_image() -> Image {
    Image {
        size: 32,
        width: 64,
        height: 64,
        xhot: 1,
        yhot: 1,
        delay: 1,
        pixels_rgba: Vec::from(FALLBACK_CURSOR_DATA),
        pixels_argb: vec![], // Unused: the renderer imports RGBA pixels.
    }
}

fn nearest_images(size: u32, images: &[Image]) -> impl Iterator<Item = &Image> + Clone {
    // Animation frames belong to the same nominal size. Their actual bounds
    // can differ, and two distinct nominal sizes can have identical bounds.
    let nearest_size = images
        .iter()
        .min_by_key(|image| size.abs_diff(image.size))
        .map(|image| image.size);

    images
        .iter()
        .filter(move |image| Some(image.size) == nearest_size)
}

fn frame(mut millis: u128, size: u32, images: &[Image]) -> Image {
    let mut frames = nearest_images(size, images);
    let total: u128 = frames.clone().map(|image| u128::from(image.delay)).sum();
    if total == 0 {
        return frames.next().cloned().unwrap_or_else(fallback_image);
    }
    millis %= total;

    for image in frames {
        if millis < u128::from(image.delay) {
            return image.clone();
        }
        millis -= u128::from(image.delay);
    }

    fallback_image()
}

#[derive(thiserror::Error, Debug)]
enum Error {
    #[error("Theme has no default cursor")]
    NoDefaultCursor,
    #[error("Error opening xcursor file: {0}")]
    File(#[from] std::io::Error),
    #[error("Failed to parse XCursor file")]
    Parse,
}

fn load_icon(theme: &CursorTheme) -> Result<Vec<Image>, Error> {
    let icon_path = theme.load_icon("default").ok_or(Error::NoDefaultCursor)?;
    let mut cursor_file = std::fs::File::open(icon_path)?;
    let mut cursor_data = Vec::new();
    cursor_file.read_to_end(&mut cursor_data)?;
    parse_xcursor(&cursor_data)
        .filter(|images| !images.is_empty())
        .ok_or(Error::Parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(size: u32, width: u32, delay: u32) -> Image {
        Image {
            size,
            width,
            height: width,
            xhot: 0,
            yhot: 0,
            delay,
            pixels_rgba: vec![],
            pixels_argb: vec![],
        }
    }

    #[test]
    fn animation_uses_nominal_size_even_when_frame_bounds_differ() {
        let images = [image(24, 32, 10), image(48, 32, 10), image(24, 40, 10)];
        assert_eq!(frame(0, 24, &images), images[0]);
        assert_eq!(frame(10, 24, &images), images[2]);
        assert_eq!(frame(20, 24, &images), images[0]);
        assert_eq!(frame(10, 48, &images), images[1]);
    }

    #[test]
    fn cursor_sizes_and_long_animations_do_not_overflow() {
        let images = vec![image(24, 24, u32::MAX), image(24, 32, u32::MAX)];
        assert_eq!(frame(u128::from(u32::MAX), 24, &images), images[1]);
        let cursor = Cursor {
            icons: images,
            size: u32::MAX,
        };
        assert_eq!(cursor.get_image(2, Duration::ZERO).size, 24);
        assert_eq!(frame(0, u32::MAX, &[image(0, 1, 0)]).size, 0);
    }

    #[test]
    fn static_and_empty_cursors_have_a_valid_frame() {
        let images = [image(24, 24, 0), image(24, 32, 0)];
        assert_eq!(frame(u128::MAX, 24, &images), images[0]);
        assert_eq!(frame(0, 24, &[]), fallback_image());
    }
}
