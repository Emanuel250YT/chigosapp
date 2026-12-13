//! PDFs: Windows' own renderer (`Windows.Data.Pdf`) draws the pages on a thread of its own, only
//! the ones on screen, at the resolution the zoom and the display ask for. Pages too big for one
//! texture are drawn in tiles. Textures live in [`PdfView`] and go with it when the viewer closes.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use egui::{Color32, ColorImage, TextureHandle, TextureOptions, Vec2};

use crate::docview::pages::{Pages, page_pixels, step_scale, tile_pixels};

/// The widest tile, whatever the graphics card allows (the window caps textures at this too).
const TILE: u32 = crate::ui::MAX_TEXTURE_SIDE as u32;

/// Why a PDF shows no pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PdfError {
    /// It is locked with a password.
    // PDF pages are drawn by Windows; elsewhere nothing reports this.
    #[cfg_attr(not(windows), allow(dead_code))]
    Password,
    /// It is damaged, or not a PDF after all.
    Broken(String),
}

/// One tile of one page at one render step.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TileKey {
    pub page: u32,
    /// The render scale's step (see [`step_scale`]).
    pub step: i32,
    pub column: u32,
    pub row: u32,
}

impl TileKey {
    /// The tile's pixels in its page at its scale: left, top, right, bottom.
    pub fn pixels(&self, page_size: Vec2, tile: u32) -> [u32; 4] {
        let pixels = page_pixels(page_size, step_scale(self.step));
        tile_pixels(pixels, tile, [self.column, self.row])
    }
}

/// A tile to render: which, and where in its page.
struct Job {
    key: TileKey,
    pixels: [u32; 4],
    scale: f32,
}

#[derive(Default)]
struct State {
    /// Page sizes once the document is open, or why it did not open. Taken by the window.
    opened: Option<Result<Vec<Vec2>, PdfError>>,
    /// What the window wants rendered, most wanted first; replaced every frame.
    wanted: Vec<Job>,
    /// The tile being rendered now.
    busy: Option<TileKey>,
    done: Vec<(TileKey, Result<ColorImage, String>)>,
    /// The viewer closed: the thread ends after its current tile.
    closed: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The rendering thread's handle. Dropping it lets the thread go; nothing waits for it.
struct Renderer {
    shared: Arc<Shared>,
}

impl Renderer {
    fn open(ctx: &egui::Context, path: &Path) -> Self {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
        });
        let thread_shared = shared.clone();
        let ctx = ctx.clone();
        let path = path.to_path_buf();
        let spawned = std::thread::Builder::new()
            .name("pdf".into())
            .spawn(move || run(&path, &thread_shared, &ctx));
        if let Err(error) = spawned {
            shared.lock().opened = Some(Err(PdfError::Broken(error.to_string())));
        }
        Self { shared }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.wake.notify_all();
    }
}

/// The rendering thread: opens the document, reports its page sizes, then renders what the
/// window wants until the viewer closes.
fn run(path: &Path, shared: &Shared, ctx: &egui::Context) {
    let _apartment = native::Apartment::enter();
    let document = match native::open(path) {
        Ok((document, sizes)) => {
            shared.lock().opened = Some(Ok(sizes));
            document
        }
        Err(error) => {
            if let PdfError::Broken(reason) = &error {
                crate::paths::debug_log(&format!("pdf: not opened: {reason}"));
            }
            shared.lock().opened = Some(Err(error));
            ctx.request_repaint();
            return;
        }
    };
    ctx.request_repaint();
    loop {
        let job = {
            let mut state = shared.lock();
            while state.wanted.is_empty() && !state.closed {
                state = shared
                    .wake
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
            if state.closed {
                return;
            }
            let job = state.wanted.remove(0);
            state.busy = Some(job.key);
            job
        };
        let result = native::render(&document, job.key.page, job.pixels, job.scale)
            .and_then(|bytes| bmp_image(&bytes).map_err(str::to_owned));
        if let Err(error) = &result {
            crate::paths::debug_log(&format!("pdf: page not rendered: {error}"));
        }
        let mut state = shared.lock();
        state.busy = None;
        state.done.push((job.key, result));
        drop(state);
        ctx.request_repaint();
    }
}

/// A PDF in the viewer: its pages, the tiles rendered so far as textures, and how it is shown.
pub struct PdfView {
    renderer: Renderer,
    pub pages: Option<Pages>,
    pub error: Option<PdfError>,
    tiles: HashMap<TileKey, TextureHandle>,
    /// Tiles the renderer could not draw: not asked for again.
    failed: HashSet<TileKey>,
    /// `None` until the first frame that knows the pages and the view: then it fits the width.
    pub zoom: Option<f32>,
    /// The scroll position drawn last.
    pub offset: Vec2,
    /// A scroll position to jump to on the next frame (zoom, Page Up/Down, Home, End).
    pub scroll_to: Option<Vec2>,
}

impl PdfView {
    pub fn open(ctx: &egui::Context, path: &Path) -> Self {
        Self {
            renderer: Renderer::open(ctx, path),
            pages: None,
            error: None,
            tiles: HashMap::new(),
            failed: HashSet::new(),
            zoom: None,
            offset: Vec2::ZERO,
            scroll_to: None,
        }
    }

    /// The tile size for this window's graphics.
    pub fn tile(ctx: &egui::Context) -> u32 {
        let side = ctx.input(|i| i.max_texture_side) as u32;
        TILE.min(side.max(256))
    }

    /// Takes what the renderer finished since the last frame: the page sizes, then tiles,
    /// turned into textures.
    pub fn poll(&mut self, ctx: &egui::Context) {
        let (opened, done) = {
            let mut state = self.renderer.shared.lock();
            (state.opened.take(), std::mem::take(&mut state.done))
        };
        match opened {
            Some(Ok(sizes)) if sizes.is_empty() => {
                self.error = Some(PdfError::Broken("no pages".to_owned()));
            }
            Some(Ok(sizes)) => self.pages = Some(Pages::new(sizes)),
            Some(Err(error)) => self.error = Some(error),
            None => {}
        }
        for (key, result) in done {
            match result {
                Ok(image) => {
                    let name = format!("pdf-{}-{}-{}-{}", key.page, key.step, key.column, key.row);
                    let texture = ctx.load_texture(name, image, TextureOptions::LINEAR);
                    self.tiles.insert(key, texture);
                }
                Err(_) => {
                    self.failed.insert(key);
                }
            }
        }
    }

    /// Asks for the tiles in `wanted` (most wanted first) that are not drawn or being drawn yet;
    /// anything asked for earlier and not started is forgotten.
    pub fn want(&self, wanted: &[TileKey], tile: u32) {
        let Some(pages) = &self.pages else {
            return;
        };
        let mut state = self.renderer.shared.lock();
        let busy = state.busy;
        state.wanted = wanted
            .iter()
            .copied()
            .filter(|key| {
                Some(*key) != busy
                    && !self.tiles.contains_key(key)
                    && !self.failed.contains(key)
                    && (key.page as usize) < pages.len()
            })
            .map(|key| Job {
                key,
                pixels: key.pixels(pages.size(key.page as usize), tile),
                scale: step_scale(key.step),
            })
            .collect();
        let work = !state.wanted.is_empty();
        drop(state);
        if work {
            self.renderer.shared.wake.notify_all();
        }
    }

    pub fn texture(&self, key: &TileKey) -> Option<&TextureHandle> {
        self.tiles.get(key)
    }

    /// The tiles kept for `page`, at any step.
    pub fn page_tiles(&self, page: u32) -> impl Iterator<Item = (&TileKey, &TextureHandle)> {
        self.tiles.iter().filter(move |(key, _)| key.page == page)
    }

    /// Frees the textures `keep` says no to.
    pub fn retain(&mut self, mut keep: impl FnMut(&TileKey) -> bool) {
        self.tiles.retain(|key, _| keep(key));
    }

    /// A tile could not be rendered (the page is drawn blank).
    pub fn has_failed(&self, key: &TileKey) -> bool {
        self.failed.contains(key)
    }
}

/// The first page of the PDF at `path`, `width` pixels wide, rendered on the calling thread:
/// lists show it for PDFs that came without a thumbnail.
pub fn first_page(path: &Path, width: u32) -> Result<ColorImage, String> {
    let _apartment = native::Apartment::enter();
    let (document, sizes) = native::open(path).map_err(|error| match error {
        PdfError::Password => "locked with a password".to_owned(),
        PdfError::Broken(reason) => reason,
    })?;
    let size = *sizes.first().ok_or("no pages")?;
    let scale = width.max(1) as f32 / size.x;
    let [w, h] = page_pixels(size, scale);
    let bytes = native::render(&document, 0, [0, 0, w, h], scale)?;
    bmp_image(&bytes).map_err(str::to_owned)
}

/// A rendered page as Windows wrote it (a BMP: 32-bit blue, green, red, unused or 24-bit, rows
/// bottom-up unless the height is negative) into an opaque egui image.
pub fn bmp_image(bytes: &[u8]) -> Result<ColorImage, &'static str> {
    let u16_at = |at: usize| {
        bytes
            .get(at..at + 2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
    };
    let u32_at = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    if !bytes.starts_with(b"BM") {
        return Err("not a bitmap");
    }
    let (Some(data), Some(width), Some(height), Some(bits), Some(compression)) =
        (u32_at(10), u32_at(18), u32_at(22), u16_at(28), u32_at(30))
    else {
        return Err("bitmap header cut short");
    };
    let width = width as i32;
    let height = height as i32;
    if width <= 0 || height == 0 || width > 1 << 15 || height.unsigned_abs() > 1 << 15 {
        return Err("bitmap size out of range");
    }
    // Bit fields are fine as long as they are the usual blue, green, red byte order.
    let standard_masks = || {
        u32_at(54) == Some(0x00FF_0000)
            && u32_at(58) == Some(0x0000_FF00)
            && u32_at(62) == Some(0x0000_00FF)
    };
    let bytes_per_pixel = match (bits, compression) {
        (32, 0) => 4,
        (32, 3 | 6) if standard_masks() => 4,
        (24, 0) => 3,
        _ => return Err("unsupported bitmap format"),
    };
    let (width, rows) = (width as usize, height.unsigned_abs() as usize);
    let stride = (width * bytes_per_pixel).div_ceil(4) * 4;
    let data = data as usize;
    if bytes.len() < data + stride * rows {
        return Err("bitmap data cut short");
    }
    let mut pixels = Vec::with_capacity(width * rows);
    for y in 0..rows {
        let source = if height > 0 { rows - 1 - y } else { y };
        let row = &bytes[data + source * stride..][..width * bytes_per_pixel];
        pixels.extend(
            row.chunks_exact(bytes_per_pixel)
                .map(|p| Color32::from_rgb(p[2], p[1], p[0])),
        );
    }
    Ok(ColorImage::new([width, rows], pixels))
}

#[cfg(windows)]
mod native {
    //! `Windows.Data.Pdf` on the rendering thread.

    use std::path::Path;

    use egui::{Vec2, vec2};
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Foundation::Rect;
    use windows::Storage::FileAccessMode;
    use windows::Storage::Streams::{
        Buffer, DataReader, IRandomAccessStream, InMemoryRandomAccessStream, InputStreamOptions,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::WinRT::CreateRandomAccessStreamOnFile;
    use windows::core::{GUID, HRESULT, HSTRING};

    use crate::docview::pdf::PdfError;

    /// WIC's BMP encoder (`BitmapEncoder.BmpEncoderId`): pages come out uncompressed, quick to
    /// write and to read back.
    const BMP_ENCODER: GUID = GUID::from_u128(0x69be8bb4_d66d_47c8_865a_ed1589433782);
    /// `HRESULT_FROM_WIN32(ERROR_WRONG_PASSWORD)`: the document is locked.
    const WRONG_PASSWORD: HRESULT = HRESULT(0x8007_052B_u32 as i32);

    /// The Windows Runtime on this thread (multithreaded, so waiting on its operations is fine),
    /// for as long as this lives.
    pub struct Apartment(bool);

    impl Apartment {
        pub fn enter() -> Self {
            // SAFETY: plain initialization, undone in `drop` on the same thread.
            Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
        }
    }

    impl Drop for Apartment {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: pairs the successful call in `enter`, on the same thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    pub struct Document(PdfDocument);

    /// Opens the PDF at `path` and reads each page's size (device-independent pixels).
    pub fn open(path: &Path) -> Result<(Document, Vec<Vec2>), PdfError> {
        let broken = |error: windows::core::Error| PdfError::Broken(error.message());
        // SAFETY: the path is a valid wide string for the call; the stream is a COM object.
        let stream: IRandomAccessStream = unsafe {
            CreateRandomAccessStreamOnFile(&HSTRING::from(path), FileAccessMode::Read.0 as u32)
        }
        .map_err(broken)?;
        let document = PdfDocument::LoadFromStreamAsync(&stream)
            .and_then(|operation| operation.join())
            .map_err(|error| {
                if error.code() == WRONG_PASSWORD {
                    PdfError::Password
                } else {
                    broken(error)
                }
            })?;
        let count = document.PageCount().map_err(broken)?;
        let mut sizes = Vec::with_capacity(count as usize);
        for index in 0..count {
            let page = document.GetPage(index).map_err(broken)?;
            let size = page.Size().map_err(broken)?;
            let _ = page.Close();
            sizes.push(vec2(size.Width.max(1.0), size.Height.max(1.0)));
        }
        Ok((Document(document), sizes))
    }

    /// Renders `pixels` (left, top, right, bottom at `scale` pixels per page unit) of `page`
    /// on white, as a BMP file in memory.
    pub fn render(
        document: &Document,
        page: u32,
        pixels: [u32; 4],
        scale: f32,
    ) -> Result<Vec<u8>, String> {
        render_bmp(&document.0, page, pixels, scale).map_err(|error| error.message())
    }

    fn render_bmp(
        document: &PdfDocument,
        page: u32,
        pixels: [u32; 4],
        scale: f32,
    ) -> windows::core::Result<Vec<u8>> {
        let [left, top, right, bottom] = pixels;
        let page = document.GetPage(page)?;
        let options = PdfPageRenderOptions::new()?;
        options.SetSourceRect(Rect {
            X: left as f32 / scale,
            Y: top as f32 / scale,
            Width: (right - left) as f32 / scale,
            Height: (bottom - top) as f32 / scale,
        })?;
        options.SetDestinationWidth(right - left)?;
        options.SetDestinationHeight(bottom - top)?;
        options.SetBitmapEncoderId(BMP_ENCODER)?;
        let stream = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&stream, &options)?
            .join()?;
        let _ = page.Close();
        let size = u32::try_from(stream.Size()?).unwrap_or(u32::MAX);
        let buffer = Buffer::Create(size)?;
        let read = stream
            .GetInputStreamAt(0)?
            .ReadAsync(&buffer, size, InputStreamOptions::None)?
            .join()?;
        let reader = DataReader::FromBuffer(&read)?;
        let mut bytes = vec![0; read.Length()? as usize];
        reader.ReadBytes(&mut bytes)?;
        Ok(bytes)
    }
}

#[cfg(not(windows))]
mod native {
    //! Pages are rendered by Windows; elsewhere every PDF shows the "open in another app" card.

    use std::path::Path;

    use egui::Vec2;

    use crate::docview::pdf::PdfError;

    pub struct Apartment;

    impl Apartment {
        pub fn enter() -> Self {
            Self
        }
    }

    pub struct Document;

    pub fn open(_: &Path) -> Result<(Document, Vec<Vec2>), PdfError> {
        Err(PdfError::Broken("PDF pages need Windows".to_owned()))
    }

    pub fn render(_: &Document, _: u32, _: [u32; 4], _: f32) -> Result<Vec<u8>, String> {
        Err("PDF pages need Windows".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use egui::Color32;

    use crate::docview::pdf::bmp_image;

    /// A BMP with a 40-byte header: `rows` from the top, as `bits`-bit pixels.
    fn bmp(width: u32, rows: &[&[[u8; 3]]], bits: u16, top_down: bool) -> Vec<u8> {
        let bytes_per_pixel = usize::from(bits / 8);
        let stride = (width as usize * bytes_per_pixel).div_ceil(4) * 4;
        let mut out = b"BM".to_vec();
        out.extend(0u32.to_le_bytes()); // file size, unused
        out.extend(0u32.to_le_bytes());
        out.extend(54u32.to_le_bytes());
        out.extend(40u32.to_le_bytes());
        out.extend(width.to_le_bytes());
        let height = rows.len() as i32;
        out.extend((if top_down { -height } else { height }).to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(bits.to_le_bytes());
        out.extend([0u8; 24]);
        let ordered: Vec<&&[[u8; 3]]> = if top_down {
            rows.iter().collect()
        } else {
            rows.iter().rev().collect()
        };
        for row in ordered {
            let mut line = Vec::new();
            for [r, g, b] in row.iter() {
                line.extend([*b, *g, *r]);
                if bytes_per_pixel == 4 {
                    line.push(0);
                }
            }
            line.resize(stride, 0);
            out.extend(line);
        }
        out
    }

    #[test]
    fn bitmaps_read_top_to_bottom() {
        let red = [255, 0, 0];
        let blue = [0, 0, 255];
        let rows: [&[[u8; 3]]; 2] = [&[red, red, blue], &[blue, blue, red]];
        for (bits, top_down) in [(32, false), (32, true), (24, false), (24, true)] {
            let image = bmp_image(&bmp(3, &rows, bits, top_down)).expect("bitmap");
            let pixels = image.pixels();
            assert_eq!(image.resolution(), [3, 2], "{bits} {top_down}");
            assert_eq!(pixels[0], Color32::RED, "{bits} {top_down}");
            assert_eq!(pixels[2], Color32::BLUE, "{bits} {top_down}");
            assert_eq!(pixels[3], Color32::BLUE, "{bits} {top_down}");
            assert_eq!(pixels[5], Color32::RED, "{bits} {top_down}");
        }
    }

    /// Windows renders the demo PDF: three A4 pages, the cover's teal band at the top on white.
    #[cfg(windows)]
    #[test]
    fn windows_renders_the_demo_pdf() {
        use crate::docview::pages::page_pixels;
        use crate::docview::pdf::native;

        let path = crate::demo::docs::roadmap_file();
        let _apartment = native::Apartment::enter();
        let (document, sizes) = native::open(&path).expect("demo PDF opens");
        assert_eq!(sizes.len(), 3);
        // A4 is 595 x 842 points, 96/72 device-independent pixels each.
        assert!(
            (sizes[0].x - 595.0 * 96.0 / 72.0).abs() < 1.0,
            "{:?}",
            sizes[0]
        );
        assert!(
            (sizes[0].y - 842.0 * 96.0 / 72.0).abs() < 1.0,
            "{:?}",
            sizes[0]
        );
        let [width, height] = page_pixels(sizes[0], 1.0);
        let bytes = native::render(&document, 0, [0, 0, width, height], 1.0).expect("render");
        let image = bmp_image(&bytes).expect("a bitmap comes back");
        assert_eq!(image.resolution(), [width as usize, height as usize]);
        let at = |x: usize, y: usize| image.pixels()[y * width as usize + x];
        let band = at(10, 10);
        let near = |a: u8, b: u8| a.abs_diff(b) <= 8;
        assert!(
            near(band.r(), 13) && near(band.g(), 92) && near(band.b(), 84),
            "{band:?}"
        );
        assert_eq!(at(10, 420), Color32::WHITE);
        // A tile from the middle of the second page at twice the size.
        let bytes = native::render(&document, 1, [300, 400, 812, 912], 2.0).expect("tile");
        assert_eq!(
            bmp_image(&bytes).expect("tile bitmap").resolution(),
            [512, 512]
        );
        let _ = std::fs::remove_file(path);
    }

    /// Lists get the first page small, on the calling thread.
    #[cfg(windows)]
    #[test]
    fn the_first_page_comes_small() {
        let path = crate::demo::docs::roadmap_file();
        let page = crate::docview::pdf::first_page(&path, 120).expect("first page");
        let [width, height] = page.resolution();
        assert_eq!(width, 120);
        // A4's shape.
        assert!((height as f32 / width as f32 - 842.0 / 595.0).abs() < 0.02);
        let band = page.pixels()[2 * width + 2];
        assert!(band.g() > band.r() + 40, "{band:?}");
        let _ = std::fs::remove_file(path);
        let dir = std::env::temp_dir().join("chigosapp-test-docview");
        assert!(crate::docview::pdf::first_page(&dir.join("missing.pdf"), 120).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn damaged_and_missing_pdfs_do_not_open() {
        use crate::docview::pdf::{PdfError, native};

        let dir = std::env::temp_dir().join("chigosapp-test-docview");
        let _ = std::fs::create_dir_all(&dir);
        let broken = dir.join(format!("broken-{}.pdf", std::process::id()));
        std::fs::write(&broken, b"%PDF-1.4\n1 0 obj\n<< /Type /Catalog").expect("write");
        let _apartment = native::Apartment::enter();
        assert!(matches!(native::open(&broken), Err(PdfError::Broken(_))));
        assert!(matches!(
            native::open(&dir.join("missing.pdf")),
            Err(PdfError::Broken(_))
        ));
        let _ = std::fs::remove_file(broken);
    }

    /// The viewer's side: the thread reports the pages, then renders a tile it is asked for into
    /// a texture.
    #[cfg(windows)]
    #[test]
    fn the_view_gets_pages_and_tiles_from_its_thread() {
        use std::time::{Duration, Instant};

        use crate::docview::pdf::{PdfView, TileKey};

        let path = crate::demo::docs::roadmap_file();
        let ctx = egui::Context::default();
        let mut view = PdfView::open(&ctx, &path);
        let deadline = Instant::now() + Duration::from_secs(20);
        while view.pages.is_none() && view.error.is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            view.poll(&ctx);
        }
        assert_eq!(
            view.pages.as_ref().map(|p| p.len()),
            Some(3),
            "{:?}",
            view.error
        );
        let key = TileKey {
            page: 2,
            step: -3,
            column: 0,
            row: 0,
        };
        view.want(&[key], 2048);
        while view.texture(&key).is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
            view.poll(&ctx);
        }
        let texture = view.texture(&key).expect("tile rendered");
        // Step -3 is half a doubling down: 1/sqrt(2) pixels per unit.
        assert_eq!(
            texture.resolution()[0],
            (595.0f32 * 96.0 / 72.0 / 2f32.sqrt()).ceil() as usize
        );
        drop(view);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn odd_bitmaps_are_refused() {
        assert!(bmp_image(b"PNG").is_err());
        let mut short = bmp(2, &[&[[1, 2, 3], [4, 5, 6]]], 24, false);
        short.truncate(short.len() - 1);
        assert!(bmp_image(&short).is_err());
        let mut eight_bit = bmp(2, &[&[[1, 2, 3], [4, 5, 6]]], 24, false);
        eight_bit[28] = 8;
        assert!(bmp_image(&eight_bit).is_err());
    }
}
