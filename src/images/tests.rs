use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::load::{BytesLoader, ImageLoader, SizeHint, TextureLoader};
use egui::{Rect, pos2, vec2};

use crate::images::{Stills, Textures, Timing, covers, decode, wanted};

fn size(width: u32, height: u32) -> SizeHint {
    SizeHint::Size {
        width,
        height,
        maintain_aspect_ratio: false,
    }
}

/// A `width` x `height` PNG.
fn png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x % 256) as u8, (y % 256) as u8, 90, 255])
    });
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .unwrap();
    bytes
}

#[test]
fn pictures_are_decoded_big_enough_to_cover_where_they_are_drawn() {
    // A 4:3 photo in a 120 px square: its short side fills the square, so a cropped middle
    // square keeps every pixel it needs.
    assert_eq!(wanted([1600, 1200], size(120, 120)), [160, 120]);
    // Never bigger than the picture itself.
    assert_eq!(wanted([96, 96], size(400, 400)), [96, 96]);
    assert_eq!(wanted([800, 600], SizeHint::Scale(1.0.into())), [800, 600]);
    assert_eq!(wanted([800, 600], SizeHint::Width(200)), [200, 150]);
    assert_eq!(wanted([800, 600], SizeHint::Height(60)), [80, 60]);
    // Nothing drawn still decodes a pixel.
    assert_eq!(wanted([800, 600], size(0, 0)), [1, 1]);
}

#[test]
fn a_little_enlarging_decodes_nothing_again() {
    assert!(covers([100, 100], [100, 100]));
    assert!(covers([100, 100], [120, 120]));
    assert!(!covers([100, 100], [200, 100]));
}

#[test]
fn decoding_scales_down_and_keeps_the_pictures_own_size() {
    let bytes = png(200, 100);
    let image = decode(&bytes, size(50, 50)).unwrap();
    assert_eq!(image.resolution(), [100, 50]);
    assert_eq!(image.source_size(), vec2(200.0, 100.0));
    let whole = decode(&bytes, SizeHint::Scale(1.0.into())).unwrap();
    assert_eq!(whole.resolution(), [200, 100]);
    assert!(decode(b"not a picture", size(10, 10)).is_err());
}

/// A window with the loaders installed, timed so a test sees pictures go.
struct Window {
    ctx: egui::Context,
    stills: Arc<Stills>,
    textures: Arc<Textures>,
}

impl Window {
    fn new() -> Self {
        let ctx = egui::Context::default();
        let timing = Timing {
            keep: Duration::from_millis(150),
            sweep: Duration::ZERO,
        };
        let stills = Arc::new(Stills::new(timing));
        let textures = Arc::new(Textures::new(Arc::downgrade(&ctx.loaders()), timing));
        ctx.add_image_loader(stills.clone());
        ctx.add_texture_loader(textures.clone());
        Self {
            ctx,
            stills,
            textures,
        }
    }

    /// One frame drawing `uri` (with `bytes`) in a `side` x `side` box, if any.
    fn frame(&self, draw: Option<(&str, &Arc<[u8]>, f32)>) {
        let mut output = self.ctx.run_ui(egui::RawInput::default(), |ui| {
            if let Some((uri, bytes, side)) = draw {
                egui::Image::from_bytes(uri.to_owned(), egui::load::Bytes::Shared(bytes.clone()))
                    .paint_at(ui, Rect::from_min_size(pos2(0.0, 0.0), vec2(side, side)));
            }
        });
        // No renderer here to hand the textures to.
        output.textures_delta.clear();
    }

    /// Draws until the picture's texture is up (its decoding runs on another thread).
    fn draw_until_shown(&self, uri: &str, bytes: &Arc<[u8]>, side: f32, have: usize) {
        let started = Instant::now();
        while self.textures.byte_size() != have {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "never shown: {} bytes",
                self.textures.byte_size()
            );
            self.frame(Some((uri, bytes, side)));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn a_shown_picture_keeps_only_its_texture_and_goes_once_unused() {
    let window = Window::new();
    let bytes: Arc<[u8]> = png(200, 100).into();
    let uri = "bytes://test/picture.png";
    // Drawn at 40 x 40: decoded at 80 x 40, not at 200 x 100.
    window.draw_until_shown(uri, &bytes, 40.0, 80 * 40 * 4);
    assert_eq!(window.textures.count(), 1);
    // On the graphics card now: no decoded pixels are left in the image loader.
    assert_eq!(window.stills.byte_size(), 0);

    // Drawn bigger, it is decoded again at the size needed (the whole picture here).
    window.draw_until_shown(uri, &bytes, 200.0, 200 * 100 * 4);
    assert_eq!(window.textures.count(), 1);

    // Not drawn for a while: the texture and the bytes egui kept of it go.
    let started = Instant::now();
    while window.textures.count() > 0 {
        assert!(started.elapsed() < Duration::from_secs(10), "never let go");
        window.frame(None);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(window.ctx.loaders().include.byte_size(), 0);

    // Drawn again, it comes back from its bytes.
    window.draw_until_shown(uri, &bytes, 40.0, 80 * 40 * 4);
}

#[test]
fn forgetting_a_picture_drops_its_texture() {
    let window = Window::new();
    let bytes: Arc<[u8]> = png(64, 64).into();
    let uri = "bytes://test/forget.png";
    window.draw_until_shown(uri, &bytes, 32.0, 32 * 32 * 4);
    window.ctx.forget_image(uri);
    assert_eq!(window.textures.count(), 0);
}

#[test]
fn a_broken_picture_fails_once_and_lets_go_of_its_bytes() {
    let window = Window::new();
    let bytes: Arc<[u8]> = Arc::from(&b"not a picture at all"[..]);
    let uri = "bytes://test/broken.png";
    let started = Instant::now();
    loop {
        window.frame(Some((uri, &bytes, 32.0)));
        let failed = window
            .ctx
            .try_load_image(uri, SizeHint::Scale(1.0.into()))
            .is_err();
        if failed {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "never failed");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(window.textures.count(), 0);
    assert!(!window.stills.has_pending());
}
