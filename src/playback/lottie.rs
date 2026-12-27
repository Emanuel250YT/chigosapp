//! WhatsApp's vector stickers (`.was`, `application/was`): a Lottie animation, packed in a zip
//! next to a second one and the files that vouch for it. Drawn here frame by frame on the CPU
//! (velato reads the animation, vello_cpu paints it), small, like the animated WebP stickers.
//!
//! Stickers come from anyone, so an animation is checked before it is drawn: its size, its
//! length, and how many shapes a frame draws once repeaters copy them (velato draws every copy
//! it is asked for).

use std::io::Read;
use std::time::Duration;

use kurbo::{Affine, Shape};
use velato::model::{ImageAsset, fixed};
use velato::{Composition, RenderSink, Renderer};
use vello_cpu::{Pixmap, RenderContext, Resources};

use crate::playback::sticker::Frames;

/// A sticker's animation is at most this big once unpacked (WhatsApp's are well under 1 MB).
const MOST_JSON: usize = 4 << 20;
/// The canvas an animation states: no sticker is near this.
const MOST_SIDE: usize = 4096;
/// Frames an animation may last (ten seconds at 60 frames a second).
const MOST_FRAMES: f64 = 600.0;
/// Frames are drawn at most this often: a sticker in a bubble needs no more.
const MOST_FPS: f64 = 30.0;
/// How flat curves are cut into lines, in pixels of the drawn frame.
const TOLERANCE: f64 = 0.1;

/// Whether a sticker file's first bytes are a vector sticker rather than a WebP picture: a zip
/// (`.was`), a gzip (Lottie as Telegram packs it) or the bare animation.
pub fn is_vector(head: &[u8]) -> bool {
    head.starts_with(b"PK\x03\x04")
        || head.starts_with(&[0x1f, 0x8b])
        || head.trim_ascii_start().starts_with(b"{")
}

/// A vector sticker's animation, checked: the zip's `animation.json`, a gzip's content, or the
/// file itself.
pub fn composition(bytes: &[u8]) -> Result<Composition, String> {
    let json = unpack(bytes)?;
    let value: serde_json::Value = serde_json::from_slice(&json).map_err(|e| e.to_string())?;
    check(&value)?;
    let composition = Composition::from_json(value).map_err(|e| e.to_string())?;
    let length = composition.frames.end - composition.frames.start;
    if composition.width == 0
        || composition.height == 0
        || composition.width > MOST_SIDE
        || composition.height > MOST_SIDE
    {
        return Err(format!(
            "a {}×{} animation",
            composition.width, composition.height
        ));
    }
    if !length.is_finite() || length <= 0.0 || length > MOST_FRAMES {
        return Err(format!("an animation of {length} frames"));
    }
    // Below one frame a second, a frame's delay could overflow a `Duration`.
    if !composition.frame_rate.is_finite() || composition.frame_rate < 1.0 {
        return Err("an animation without a usable frame rate".into());
    }
    Ok(composition)
}

fn unpack(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.starts_with(b"PK\x03\x04") {
        return crate::update::zip::extract_at_most(bytes, "animation.json", MOST_JSON)
            .map_err(|e| e.to_string());
    }
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut json = Vec::new();
        flate2::read::GzDecoder::new(bytes)
            .take(MOST_JSON as u64 + 1)
            .read_to_end(&mut json)
            .map_err(|e| e.to_string())?;
        if json.len() > MOST_JSON {
            return Err("the animation is too big".into());
        }
        return Ok(json);
    }
    if bytes.len() > MOST_JSON {
        return Err("the animation is too big".into());
    }
    Ok(bytes.to_vec())
}

/// Refuses an animation that would draw too many shapes in a frame. A repeater (`"ty": "rp"`)
/// copies everything before it in its group, so repeaters one after another, or after a group
/// that has one, multiply; a precomposition layer draws its asset's layers again. Every shape is
/// counted that way (the most copies a repeater ever makes), each asset once, and
/// precompositions may only go [`MOST_PRECOMP_DEPTH`] deep, so no file can loop or overflow the
/// stack here.
fn check(animation: &serde_json::Value) -> Result<(), String> {
    use std::collections::HashMap;
    let assets: HashMap<&str, &serde_json::Value> = animation
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|asset| Some((asset.get("id")?.as_str()?, asset.get("layers")?)))
        .collect();
    let mut counted = HashMap::new();
    layers_shapes(animation.get("layers"), &assets, &mut counted, 0)?;
    Ok(())
}

/// Shapes a frame may draw at most, every repeater's copies counted.
const MOST_SHAPES: f64 = 4000.0;
/// Precompositions inside precompositions, and groups inside groups.
const MOST_PRECOMP_DEPTH: usize = 8;
const MOST_GROUP_DEPTH: usize = 64;

fn too_many() -> String {
    "an animation that draws too many shapes".into()
}

/// The shapes a list of layers draws.
fn layers_shapes<'a>(
    layers: Option<&'a serde_json::Value>,
    assets: &std::collections::HashMap<&'a str, &'a serde_json::Value>,
    counted: &mut std::collections::HashMap<&'a str, f64>,
    depth: usize,
) -> Result<f64, String> {
    if depth > MOST_PRECOMP_DEPTH {
        return Err("precompositions nested too deep".into());
    }
    let mut shapes = 0.0;
    for layer in layers
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        shapes += match layer.get("ty").and_then(serde_json::Value::as_u64) {
            // A precomposition: its asset's layers.
            Some(0) => {
                let id = layer.get("refId").and_then(serde_json::Value::as_str);
                match id.and_then(|id| Some((id, *assets.get(id)?))) {
                    Some((id, asset)) => match counted.get(id) {
                        Some(&known) => known,
                        None => {
                            let known = layers_shapes(Some(asset), assets, counted, depth + 1)?;
                            counted.insert(id, known);
                            known
                        }
                    },
                    None => 0.0,
                }
            }
            Some(4) => group_shapes(layer.get("shapes"), 0)?,
            _ => 1.0,
        };
        if shapes > MOST_SHAPES {
            return Err(too_many());
        }
    }
    Ok(shapes)
}

/// The shapes a group's items draw: each shape and group adds, each repeater multiplies what
/// came before it.
fn group_shapes(items: Option<&serde_json::Value>, depth: usize) -> Result<f64, String> {
    if depth > MOST_GROUP_DEPTH {
        return Err("groups nested too deep".into());
    }
    let mut shapes: f64 = 0.0;
    for item in items
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
    {
        match item.get("ty").and_then(serde_json::Value::as_str) {
            Some("gr") => shapes += group_shapes(item.get("it"), depth + 1)?,
            Some("rp") => shapes *= most_copies(item.get("c")).max(1.0),
            Some("rc" | "el" | "sh" | "sr") => shapes += 1.0,
            _ => {}
        }
        if shapes > MOST_SHAPES {
            return Err(too_many());
        }
    }
    Ok(shapes)
}

/// The most copies a repeater's count (`{"a": 0, "k": 3}`, or keyframes whose `s` and `e` hold
/// it) ever asks for; infinity when it cannot be read.
fn most_copies(count: Option<&serde_json::Value>) -> f64 {
    use serde_json::Value;
    let Some(value) = count.and_then(|count| count.get("k")) else {
        return f64::INFINITY;
    };
    let numbers = |value: Option<&Value>| -> Vec<f64> {
        match value {
            Some(Value::Number(number)) => vec![number.as_f64().unwrap_or(f64::INFINITY)],
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_f64().unwrap_or(f64::INFINITY))
                .collect(),
            _ => Vec::new(),
        }
    };
    let found = match value {
        Value::Array(keyframes) if keyframes.iter().all(Value::is_object) => keyframes
            .iter()
            .flat_map(|keyframe| {
                let mut both = numbers(keyframe.get("s"));
                both.extend(numbers(keyframe.get("e")));
                both
            })
            .collect(),
        other => numbers(Some(other)),
    };
    let most = found.into_iter().fold(0.0, f64::max);
    if most.is_finite() {
        most
    } else {
        f64::INFINITY
    }
}

/// Draws a composition's frames into `side`×`side` pixmaps (its shape kept, centred).
struct Painter {
    renderer: Renderer,
    context: RenderContext,
    resources: Resources,
    transform: Affine,
    size: [u16; 2],
}

impl Painter {
    fn new(composition: &Composition, side: u32) -> Self {
        let (w, h) = (composition.width as f64, composition.height as f64);
        let scale = f64::from(side.max(1)) / w.max(h);
        let size = [
            ((w * scale).round() as u16).max(1),
            ((h * scale).round() as u16).max(1),
        ];
        Self {
            renderer: Renderer::new(),
            context: RenderContext::new(size[0], size[1]),
            resources: Resources::new(),
            transform: Affine::scale(scale),
            size,
        }
    }

    /// The frame `frame` (in the animation's own frames), as unpremultiplied RGBA.
    fn paint(&mut self, composition: &Composition, frame: f64) -> Result<Vec<u8>, String> {
        self.context.reset();
        let mut sink = Sink {
            context: &mut self.context,
            depth: 0,
        };
        self.renderer
            .try_append(composition, frame, self.transform, 1.0, &mut sink)
            .map_err(|e| e.to_string())?;
        // A layer left open would panic the rasterizer.
        while sink.depth > 0 {
            sink.pop_layer();
        }
        self.context.flush();
        let mut pixmap = Pixmap::new(self.size[0], self.size[1]);
        self.context.render(&mut pixmap, &mut self.resources);
        Ok(pixmap.take_rgba8(peniko::ImageAlphaType::Alpha))
    }
}

/// velato's drawing calls, sent to vello_cpu.
struct Sink<'a> {
    context: &'a mut RenderContext,
    /// Layers pushed and not popped yet.
    depth: usize,
}

impl RenderSink for Sink<'_> {
    fn push_layer(
        &mut self,
        blend: impl Into<peniko::BlendMode>,
        alpha: f32,
        transform: Affine,
        shape: &impl Shape,
    ) {
        self.context.set_transform(transform);
        let path = shape.to_path(TOLERANCE);
        let alpha = if alpha.is_finite() { alpha } else { 0.0 };
        self.context
            .push_layer(Some(&path), Some(blend.into()), Some(alpha), None, None);
        self.depth += 1;
    }

    fn push_clip_layer(&mut self, transform: Affine, shape: &impl Shape) {
        self.context.set_transform(transform);
        self.context.push_clip_layer(&shape.to_path(TOLERANCE));
        self.depth += 1;
    }

    fn pop_layer(&mut self) {
        if self.depth > 0 {
            self.context.pop_layer();
            self.depth -= 1;
        }
    }

    fn draw(
        &mut self,
        stroke: Option<&fixed::Stroke>,
        transform: Affine,
        brush: &fixed::Brush,
        shape: &impl Shape,
    ) {
        match brush {
            peniko::Brush::Solid(color) => self.context.set_paint(*color),
            peniko::Brush::Gradient(gradient) => self.context.set_paint(gradient.clone()),
            // Pictures inside animations are not drawn (nor fetched from anywhere).
            peniko::Brush::Image(_) => return,
        }
        self.context.set_transform(transform);
        let path = shape.to_path(TOLERANCE);
        match stroke {
            Some(stroke) => {
                self.context.set_stroke(stroke.clone());
                self.context.stroke_path(&path);
            }
            None => {
                self.context.set_fill_rule(peniko::Fill::NonZero);
                self.context.fill_path(&path);
            }
        }
    }

    fn draw_image(&mut self, _: &ImageAsset, _: Affine, _: f64) {}
}

/// Every frame of a vector sticker, at most [`MOST_FPS`] a second and `most_bytes` in all (a
/// long one is drawn less often rather than cut), fitting in `side`×`side`.
pub fn decode(bytes: &[u8], side: u32, most_bytes: usize) -> Result<Frames, String> {
    let composition = composition(bytes)?;
    let mut painter = Painter::new(&composition, side);
    let frame_bytes = usize::from(painter.size[0]) * usize::from(painter.size[1]) * 4;
    let length = composition.frames.end - composition.frames.start;
    let fit = (most_bytes / frame_bytes.max(1)).max(1) as f64;
    let step = (composition.frame_rate / MOST_FPS)
        .max(length / fit)
        .max(1.0);
    let delay = Duration::from_secs_f64(step / composition.frame_rate);
    let mut images = Vec::new();
    let mut delays = Vec::new();
    // Counted, not added up: from a huge first frame, adding a step may not move at all.
    let count = (length / step).ceil() as usize;
    for index in 0..count {
        let frame = composition.frames.start + index as f64 * step;
        let rgba = guarded(|| painter.paint(&composition, frame))?;
        let size = [usize::from(painter.size[0]), usize::from(painter.size[1])];
        images.push(std::sync::Arc::new(
            egui::ColorImage::from_rgba_unmultiplied(size, &rgba),
        ));
        delays.push(delay);
    }
    if images.is_empty() {
        return Err("an animation without frames".into());
    }
    Ok(Frames { images, delays })
}

/// One frame of a vector sticker as a PNG, at most `side` wide and tall: its first, or its
/// middle one when the first is nearly empty (many start by popping in).
pub fn still_png(bytes: &[u8], side: u32) -> Result<Vec<u8>, String> {
    let composition = composition(bytes)?;
    let mut painter = Painter::new(&composition, side);
    let mut rgba = guarded(|| painter.paint(&composition, composition.frames.start))?;
    let covered = rgba.chunks_exact(4).filter(|pixel| pixel[3] > 16).count();
    if covered * 20 < rgba.len() / 4 {
        let middle = (composition.frames.start + composition.frames.end) / 2.0;
        rgba = guarded(|| painter.paint(&composition, middle))?;
    }
    let image =
        image::RgbaImage::from_raw(u32::from(painter.size[0]), u32::from(painter.size[1]), rgba)
            .ok_or("a frame of the wrong size")?;
    let mut png = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(png.into_inner())
}

/// A panic while drawing someone's animation fails that sticker, not the app.
fn guarded<T>(paint: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(paint))
        .unwrap_or_else(|_| Err("the animation could not be drawn".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 100×100 animation of one second at 60 frames a second: a square that moves right.
    fn square(extra_shapes: &str) -> String {
        format!(
            r#"{{"v":"5.7.0","fr":60,"ip":0,"op":60,"w":100,"h":100,"layers":[{{"ty":4,"ind":1,"ip":0,"op":60,"st":0,"sr":1,
            "ks":{{"o":{{"a":0,"k":100}},"r":{{"a":0,"k":0}},"a":{{"a":0,"k":[0,0]}},"s":{{"a":0,"k":[100,100]}},
            "p":{{"a":1,"k":[{{"t":0,"s":[20,50],"i":{{"x":[1],"y":[1]}},"o":{{"x":[0],"y":[0]}}}},{{"t":60,"s":[80,50]}}]}}}},
            "shapes":[{{"ty":"gr","it":[{{"ty":"rc","p":{{"a":0,"k":[0,0]}},"s":{{"a":0,"k":[30,30]}},"r":{{"a":0,"k":0}}}},
            {{"ty":"fl","c":{{"a":0,"k":[1,0,0,1]}},"o":{{"a":0,"k":100}},"r":1}}{extra_shapes},
            {{"ty":"tr","p":{{"a":0,"k":[0,0]}},"a":{{"a":0,"k":[0,0]}},"s":{{"a":0,"k":[100,100]}},"r":{{"a":0,"k":0}},"o":{{"a":0,"k":100}}}}]}}]}}]}}"#
        )
    }

    fn zipped(json: &str) -> Vec<u8> {
        crate::update::zip::build(&[
            ("animation/animation_secondary.json", b"{}", true),
            ("animation/animation.json", json.as_bytes(), true),
        ])
    }

    #[test]
    fn vector_stickers_are_told_from_pictures() {
        assert!(is_vector(b"PK\x03\x04rest"));
        assert!(is_vector(&[0x1f, 0x8b, 8, 0]));
        assert!(is_vector(b"  {\"v\":"));
        assert!(!is_vector(b"RIFF\0\0\0\0WEBPVP8X"));
        assert!(!is_vector(b"\x89PNG"));
    }

    #[test]
    fn a_was_sticker_moves() {
        let frames = decode(&zipped(&square("")), 64, 16 << 20).unwrap();
        // 60 frames at 60 a second, drawn at 30 a second: 30 frames of a thirtieth each.
        assert_eq!(frames.images.len(), 30);
        assert!(frames.delays.iter().all(|d| d.as_millis() == 33));
        assert_eq!(frames.images[0].resolution(), [64, 64]);
        assert_ne!(frames.images[0].pixels(), frames.images[29].pixels());
        // Something red is drawn.
        assert!(
            frames.images[0]
                .pixels()
                .iter()
                .any(|p| p.r() > 200 && p.a() > 200)
        );
    }

    #[test]
    fn a_long_sticker_is_drawn_less_often_to_fit() {
        // Room for 10 frames of 64×64: one second of animation keeps its length.
        let frames = decode(&zipped(&square("")), 64, 64 * 64 * 4 * 10).unwrap();
        assert!(frames.images.len() <= 10);
        let total: Duration = frames.delays.iter().sum();
        assert!(total.as_secs_f64() > 0.9, "{total:?}");
    }

    #[test]
    fn a_huge_first_frame_does_not_draw_forever() {
        // At 1e16 a step of one frame is lost to rounding.
        let far = square("").replacen(
            r#""ip":0,"op":60"#,
            r#""ip":10000000000000000,"op":10000000000000060"#,
            1,
        );
        let frames = decode(far.as_bytes(), 16, 16 << 20).unwrap();
        // A second at 30 drawn frames, as from any other first frame.
        assert_eq!(frames.images.len(), 30);
    }

    #[test]
    fn its_still_picture_is_a_png() {
        let png = still_png(&zipped(&square("")), 48).unwrap();
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (48, 48));
    }

    #[test]
    fn gzip_and_bare_animations_open_too() {
        use std::io::Write;
        let json = square("");
        assert!(composition(json.as_bytes()).is_ok());
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(json.as_bytes()).unwrap();
        assert!(composition(&gz.finish().unwrap()).is_ok());
    }

    #[test]
    fn hostile_animations_are_refused() {
        let repeater = |copies: u32| {
            format!(
                r#",{{"ty":"rp","c":{{"a":0,"k":{copies}}},"o":{{"a":0,"k":0}},"m":1,"tr":{{"ty":"tr","p":{{"a":0,"k":[1,0]}},"a":{{"a":0,"k":[0,0]}},"s":{{"a":0,"k":[100,100]}},"r":{{"a":0,"k":0}},"so":{{"a":0,"k":100}},"eo":{{"a":0,"k":100}}}}}}"#
            )
        };
        assert!(composition(zipped(&square(&repeater(5))).as_slice()).is_ok());
        assert!(composition(zipped(&square(&repeater(100_000))).as_slice()).is_err());
        // Repeaters copy what comes before them: one after another they multiply.
        let rect = serde_json::json!({"ty": "rc"});
        let repeat = |copies: u32| serde_json::json!({"ty": "rp", "c": {"a": 0, "k": copies}});
        let shapes = |items: Vec<serde_json::Value>| serde_json::json!({"layers": [{"ty": 4, "shapes": items}]});
        assert!(check(&shapes(vec![rect.clone(), repeat(30), repeat(30)])).is_ok());
        let cubed = shapes(vec![rect.clone(), repeat(30), repeat(30), repeat(30)]);
        assert!(check(&cubed).is_err());
        // So do repeaters after groups that have one.
        let inner = serde_json::json!({"ty": "gr", "it": [rect.clone(), repeat(20)]});
        let middle = serde_json::json!({"ty": "gr", "it": [inner, repeat(20)]});
        assert!(check(&shapes(vec![middle.clone()])).is_ok());
        assert!(check(&shapes(vec![middle, repeat(20)])).is_err());
        // A keyframed count is read from its values, not its times.
        let keyframed = |most: u32| {
            serde_json::json!({"ty": "rp", "c": {"a": 1, "k": [
                {"t": 0, "s": [1]}, {"t": 500, "s": [most]}
            ]}})
        };
        assert!(check(&shapes(vec![rect.clone(), keyframed(3)])).is_ok());
        assert!(check(&shapes(vec![rect.clone(), keyframed(100_000)])).is_err());
        // Precompositions draw their asset again for every layer that uses it.
        let uses = |asset: &str| serde_json::json!({"ty": 0, "refId": asset});
        let fanned = serde_json::json!({
            "assets": [
                {"id": "a", "layers": vec![uses("b"); 10]},
                {"id": "b", "layers": vec![uses("c"); 10]},
                {"id": "c", "layers": vec![serde_json::json!({"ty": 4, "shapes": [rect]}); 10]},
            ],
            "layers": vec![uses("a"); 10],
        });
        assert!(check(&fanned).is_err());
        let looped = serde_json::json!({
            "assets": [{"id": "a", "layers": [uses("a")]}],
            "layers": [uses("a")],
        });
        assert!(check(&looped).is_err());
        let huge = square("").replace(r#""w":100"#, r#""w":100000"#);
        assert!(composition(huge.as_bytes()).is_err());
        let endless = square("").replace(r#""op":60,"w""#, r#""op":100000,"w""#);
        assert!(composition(endless.as_bytes()).is_err());
        for rate in ["0", "-30", "1e-300", "0.5"] {
            let slow = square("").replace(r#""fr":60"#, &format!(r#""fr":{rate}"#));
            assert!(
                composition(slow.as_bytes()).is_err(),
                "{rate} frames a second"
            );
        }
        assert!(composition(b"PK\x03\x04 not a zip").is_err());
        assert!(composition(b"{ not json").is_err());
    }
}
