//! Pictures drawn through egui's `Image`: profile pictures, thumbnails, previews, stickers and
//! the catalog's, channels' and statuses' pictures.
//!
//! egui's own loaders keep every picture ever shown until the end: its file, its pixels at full
//! size and its texture. Here a picture is decoded at the size it is drawn (never bigger than
//! itself), lives on only as its texture once uploaded (its file and pixels are let go), and the
//! texture goes too once the picture was not drawn for [`KEEP_UNUSED`]. Drawn again, it comes
//! back from its bytes (kept by the message or the profile) or from its file.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use egui::load::{
    Bytes, BytesLoader, BytesPoll, ImageLoadResult, ImageLoader, ImagePoll, LoadError, Loaders,
    SizeHint, SizedTexture, TextureLoadResult, TextureLoader, TexturePoll,
};
use egui::{ColorImage, TextureHandle, TextureOptions, Vec2};

/// Pictures not drawn for this long leave memory.
pub const KEEP_UNUSED: Duration = Duration::from_secs(20);
/// How often the caches look for pictures to let go (egui would ask after every frame).
const SWEEP_EVERY: Duration = Duration::from_secs(2);
/// Threads decoding pictures at once: enough to keep up while scrolling, few enough that a
/// list of big photos never decodes dozens at full size at the same time.
const DECODERS: usize = 2;

/// Installs the loaders: `file://` reading (egui_extras'), and the decoder and texture cache
/// here, which egui asks before its own.
pub fn install(ctx: &egui::Context) {
    use egui_extras::loaders::file_loader::FileLoader;
    if !ctx.is_loader_installed(FileLoader::ID) {
        ctx.add_bytes_loader(Arc::new(FileLoader::default()));
    }
    let timing = Timing::default();
    ctx.add_image_loader(Arc::new(Stills::new(timing)));
    ctx.add_texture_loader(Arc::new(Textures::new(
        Arc::downgrade(&ctx.loaders()),
        timing,
    )));
}

/// The picture a request is for: egui asks for GIFs and WebPs as their first frame (`uri#0`);
/// nothing here animates through egui's loaders, so that is the picture itself.
fn picture(uri: &str) -> &str {
    egui::decode_animated_image_uri(uri).map_or(uri, |(picture, _)| picture)
}

/// The size a picture of `source` pixels is decoded at to look sharp drawn for `hint`: big
/// enough to cover the box it is drawn in (a picture cropped to a square still has every pixel
/// the square needs), never bigger than the picture itself.
pub fn wanted(source: [u32; 2], hint: SizeHint) -> [u32; 2] {
    let [width, height] = source.map(|side| side.max(1) as f32);
    let scale = match hint {
        SizeHint::Scale(_) => 1.0,
        SizeHint::Width(w) => w as f32 / width,
        SizeHint::Height(h) => h as f32 / height,
        SizeHint::Size {
            width: w,
            height: h,
            ..
        } => (w as f32 / width).max(h as f32 / height),
    };
    if !scale.is_finite() || scale >= 1.0 {
        return source;
    }
    [
        ((width * scale).ceil() as u32).clamp(1, source[0].max(1)),
        ((height * scale).ceil() as u32).clamp(1, source[1].max(1)),
    ]
}

/// Whether pixels decoded at `have` look sharp where `want` is needed: a little enlarging is
/// fine, so a window growing by a few pixels decodes nothing again.
pub fn covers(have: [u32; 2], want: [u32; 2]) -> bool {
    have[0] * 5 >= want[0] * 4 && have[1] * 5 >= want[1] * 4
}

fn pixels(size: Vec2) -> [u32; 2] {
    [size.x.round() as u32, size.y.round() as u32]
}

fn resolution(image: &ColorImage) -> [u32; 2] {
    let [w, h] = image.resolution();
    [w as u32, h as u32]
}

/// Decodes a picture file (JPEG, PNG, WebP, a GIF's first frame, BMP) turned the way its EXIF
/// says, scaled down to what `hint` needs. Its source size stays the picture's own, so layouts
/// that read it are unchanged.
pub fn decode(bytes: &[u8], hint: SizeHint) -> Result<ColorImage, String> {
    use image::{DynamicImage, ImageDecoder, ImageReader};
    let reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().map_err(|e| e.to_string())?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    image.apply_orientation(orientation);
    let source = [image.width(), image.height()];
    let [width, height] = wanted(source, hint);
    let image = if [width, height] == source {
        image
    } else {
        image.thumbnail_exact(width, height)
    };
    let rgba = image.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
        .with_source_size(Vec2::new(source[0] as f32, source[1] as f32)))
}

/// Whether `uri` may be a picture: a file whose extension names another kind is not read.
fn maybe_picture(uri: &str) -> bool {
    if !uri.starts_with("file://") {
        return true;
    }
    let extension = std::path::Path::new(uri)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    extension.is_none_or(|e| {
        image::ImageFormat::from_extension(&e).is_some_and(|format| format.reading_enabled())
    })
}

/// How long pictures stay unused, and how often that is looked at.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    pub keep: Duration,
    pub sweep: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            keep: KEEP_UNUSED,
            sweep: SWEEP_EVERY,
        }
    }
}

/// Paces the look for pictures to let go.
struct Sweep {
    timing: Timing,
    last: Mutex<Instant>,
}

impl Sweep {
    fn new(timing: Timing) -> Self {
        Self {
            timing,
            last: Mutex::new(Instant::now()),
        }
    }

    fn due(&self) -> bool {
        let mut last = lock(&self.last);
        let due = last.elapsed() >= self.timing.sweep;
        if due {
            *last = Instant::now();
        }
        due
    }

    fn keep(&self) -> Duration {
        self.timing.keep
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

enum Decoded {
    Pending,
    Ready(Arc<ColorImage>),
    Failed(String),
}

struct Entry {
    decoded: Decoded,
    used: Instant,
}

type Cache = Arc<Mutex<HashMap<String, Entry>>>;

/// Still pictures decoded at the size they are drawn, on a couple of threads. A picture's
/// pixels stay here only until [`Textures`] uploads them, or for [`KEEP_UNUSED`] when it
/// scrolled away before that.
pub struct Stills {
    cache: Cache,
    queue: Arc<Queue>,
    sweep: Sweep,
}

impl Stills {
    pub fn new(timing: Timing) -> Self {
        Self {
            cache: Cache::default(),
            queue: Arc::default(),
            sweep: Sweep::new(timing),
        }
    }
}

impl ImageLoader for Stills {
    fn id(&self) -> &str {
        egui::generate_loader_id!(Stills)
    }

    fn load(&self, ctx: &egui::Context, uri: &str, hint: SizeHint) -> ImageLoadResult {
        let uri = picture(uri);
        if !maybe_picture(uri) {
            return Err(LoadError::NotSupported);
        }
        {
            let mut cache = lock(&self.cache);
            if let Some(entry) = cache.get_mut(uri) {
                entry.used = Instant::now();
                match &entry.decoded {
                    Decoded::Ready(image)
                        if covers(resolution(image), wanted(pixels(image.source_size()), hint)) =>
                    {
                        return Ok(ImagePoll::Ready {
                            image: image.clone(),
                        });
                    }
                    // Drawn bigger than decoded (the picture viewer): decode again, bigger.
                    Decoded::Ready(_) => {}
                    Decoded::Pending => return Ok(ImagePoll::Pending { size: None }),
                    Decoded::Failed(error) => return Err(LoadError::Loading(error.clone())),
                }
            }
        }
        let bytes = match ctx.try_load_bytes(uri)? {
            BytesPoll::Ready { bytes, .. } => bytes,
            BytesPoll::Pending { size } => return Ok(ImagePoll::Pending { size }),
        };
        lock(&self.cache).insert(
            uri.to_owned(),
            Entry {
                decoded: Decoded::Pending,
                used: Instant::now(),
            },
        );
        self.queue.push(Job {
            uri: uri.to_owned(),
            bytes,
            hint,
            cache: self.cache.clone(),
            ctx: ctx.clone(),
        });
        Ok(ImagePoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        lock(&self.cache).remove(picture(uri));
    }

    fn forget_all(&self) {
        lock(&self.cache).clear();
    }

    fn end_pass(&self, _: u64) {
        if self.sweep.due() {
            let keep = self.sweep.keep();
            lock(&self.cache).retain(|_, entry| {
                matches!(entry.decoded, Decoded::Pending) || entry.used.elapsed() < keep
            });
        }
    }

    fn byte_size(&self) -> usize {
        lock(&self.cache)
            .values()
            .map(|entry| match &entry.decoded {
                Decoded::Ready(image) => image.pixels().len() * 4,
                _ => 0,
            })
            .sum()
    }

    fn has_pending(&self) -> bool {
        lock(&self.cache)
            .values()
            .any(|entry| matches!(entry.decoded, Decoded::Pending))
    }
}

/// A picture to decode.
struct Job {
    uri: String,
    bytes: Bytes,
    hint: SizeHint,
    cache: Cache,
    ctx: egui::Context,
}

impl Job {
    fn run(self) {
        // Forgotten while it waited (the chat closed, the window hid): nothing to do.
        let wanted = lock(&self.cache)
            .get(&self.uri)
            .is_some_and(|entry| matches!(entry.decoded, Decoded::Pending));
        if !wanted {
            return;
        }
        let decoded = match decode(&self.bytes, self.hint) {
            Ok(image) => Decoded::Ready(Arc::new(image)),
            Err(error) => Decoded::Failed(error),
        };
        drop(self.bytes);
        if matches!(decoded, Decoded::Failed(_)) {
            // Never uploaded, so nothing else lets go of the file: its failure stays here.
            let loaders = self.ctx.loaders();
            loaders.include.forget(&self.uri);
            for loader in loaders.bytes.lock().iter() {
                loader.forget(&self.uri);
            }
        }
        let stored = {
            let mut cache = lock(&self.cache);
            match cache.get_mut(&self.uri) {
                Some(entry) if matches!(entry.decoded, Decoded::Pending) => {
                    entry.decoded = decoded;
                    true
                }
                _ => false,
            }
        };
        // Never with the cache locked: the window may be waiting on it inside the context.
        if stored {
            self.ctx.request_repaint();
        }
    }
}

/// Pictures waiting to be decoded, newest first: while scrolling, what is on screen now comes
/// before what scrolled past.
#[derive(Default)]
struct Queue {
    state: Mutex<(VecDeque<Job>, usize)>,
}

impl Queue {
    fn push(self: &Arc<Self>, job: Job) {
        let mut state = lock(&self.state);
        state.0.push_back(job);
        if state.1 >= DECODERS {
            return;
        }
        state.1 += 1;
        drop(state);
        let queue = self.clone();
        let spawned = std::thread::Builder::new()
            .name("pictures".into())
            .spawn(move || queue.work());
        if spawned.is_err() {
            // No thread: decode here, on the window's thread.
            lock(&self.state).1 -= 1;
            let job = lock(&self.state).0.pop_back();
            if let Some(job) = job {
                job.run();
            }
        }
    }

    /// Decodes until nothing waits; the thread ends then.
    fn work(&self) {
        loop {
            let job = {
                let mut state = lock(&self.state);
                match state.0.pop_back() {
                    Some(job) => job,
                    None => {
                        state.1 -= 1;
                        return;
                    }
                }
            };
            job.run();
        }
    }
}

/// A picture on the graphics card.
struct Uploaded {
    handle: TextureHandle,
    /// The picture's own size, which layouts read.
    source: Vec2,
    /// The pixels it was decoded at.
    have: [u32; 2],
    used: Instant,
}

/// Textures for every picture, in place of egui's own cache (which keeps them all until the
/// end): a picture's file and pixels leave memory once it is on the graphics card, and its
/// texture once it was not drawn for [`KEEP_UNUSED`].
pub struct Textures {
    textures: Mutex<HashMap<(String, TextureOptions), Uploaded>>,
    /// egui's loaders, to let go of a picture's bytes with its texture.
    loaders: Weak<Loaders>,
    sweep: Sweep,
}

impl Textures {
    pub fn new(loaders: Weak<Loaders>, timing: Timing) -> Self {
        Self {
            textures: Mutex::new(HashMap::new()),
            loaders,
            sweep: Sweep::new(timing),
        }
    }

    /// How many pictures are on the graphics card.
    #[cfg(test)]
    pub fn count(&self) -> usize {
        lock(&self.textures).len()
    }

    /// Lets go of what the bytes and image loaders keep of `uri`.
    fn forget_source(&self, uri: &str) {
        let Some(loaders) = self.loaders.upgrade() else {
            return;
        };
        for uri in [uri, picture(uri)] {
            loaders.include.forget(uri);
            for loader in loaders.bytes.lock().iter() {
                loader.forget(uri);
            }
            for loader in loaders.image.lock().iter() {
                loader.forget(uri);
            }
        }
    }
}

impl TextureLoader for Textures {
    fn id(&self) -> &str {
        egui::generate_loader_id!(Textures)
    }

    fn load(
        &self,
        ctx: &egui::Context,
        uri: &str,
        options: TextureOptions,
        hint: SizeHint,
    ) -> TextureLoadResult {
        let key = (picture(uri).to_owned(), options);
        let mut stale = None;
        if let Some(uploaded) = lock(&self.textures).get_mut(&key) {
            uploaded.used = Instant::now();
            let texture = SizedTexture::new(uploaded.handle.id(), uploaded.source);
            if covers(uploaded.have, wanted(pixels(uploaded.source), hint)) {
                return Ok(TexturePoll::Ready { texture });
            }
            // Drawn bigger now: the smaller one shows until the bigger one is decoded.
            stale = Some(texture);
        }
        let image = match ctx.try_load_image(uri, hint) {
            Ok(ImagePoll::Ready { image }) => image,
            Ok(ImagePoll::Pending { size }) => {
                return Ok(match stale {
                    Some(texture) => TexturePoll::Ready { texture },
                    None => TexturePoll::Pending { size },
                });
            }
            Err(error) => {
                return match stale {
                    Some(texture) => Ok(TexturePoll::Ready { texture }),
                    None => Err(error),
                };
            }
        };
        let source = image.source_size();
        let have = resolution(&image);
        let id = {
            let mut textures = lock(&self.textures);
            match textures.get_mut(&key) {
                Some(uploaded) => {
                    uploaded.handle.set(image, options);
                    uploaded.source = source;
                    uploaded.have = have;
                    uploaded.used = Instant::now();
                    uploaded.handle.id()
                }
                None => {
                    // Not the URI as its name: it can hold a chat's or a person's id.
                    let handle = ctx.load_texture("picture", image, options);
                    let id = handle.id();
                    textures.insert(
                        key,
                        Uploaded {
                            handle,
                            source,
                            have,
                            used: Instant::now(),
                        },
                    );
                    id
                }
            }
        };
        // On the graphics card now: the file and the pixels are not needed unless the texture
        // goes, and then they come back from the message's bytes or the file.
        self.forget_source(uri);
        Ok(TexturePoll::Ready {
            texture: SizedTexture::new(id, source),
        })
    }

    fn forget(&self, uri: &str) {
        let picture = picture(uri);
        lock(&self.textures).retain(|(key, _), _| key != picture);
    }

    fn forget_all(&self) {
        lock(&self.textures).clear();
    }

    fn end_pass(&self, _: u64) {
        if !self.sweep.due() {
            return;
        }
        let mut gone = Vec::new();
        let keep = self.sweep.keep();
        lock(&self.textures).retain(|(uri, _), uploaded| {
            let keep = uploaded.used.elapsed() < keep;
            if !keep {
                gone.push(uri.clone());
            }
            keep
        });
        // Not drawn for a while: whatever its loaders still hold of it goes too (the window
        // includes a picture's bytes again whenever it draws it).
        for uri in gone {
            self.forget_source(&uri);
        }
    }

    fn byte_size(&self) -> usize {
        lock(&self.textures)
            .values()
            .map(|uploaded| uploaded.have[0] as usize * uploaded.have[1] as usize * 4)
            .sum()
    }
}

#[cfg(test)]
mod tests;
