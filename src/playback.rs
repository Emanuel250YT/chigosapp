//! Media that moves inside the window: animated stickers, GIFs (which WhatsApp sends as silent
//! MP4 videos) playing in their bubbles, and videos playing in the viewer.
//!
//! Only what is on screen plays: bubbles ask for their player or animation every frame they are
//! drawn, and whatever was not asked for during a frame is stopped and freed at its end. At most
//! [`MAX_GIFS`] GIFs play at once in bubbles and [`MAX_TILES`] in the GIF panel; the rest show
//! their thumbnail.

#[cfg(windows)]
mod mf;
#[cfg(not(windows))]
mod mf {
    //! Video decoding uses Media Foundation, which only Windows has.
    use std::path::Path;

    pub struct Runtime;

    impl Runtime {
        pub fn start() -> anyhow::Result<Self> {
            anyhow::bail!("video playback needs Windows")
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct SoundFormat {
        pub rate: u32,
        pub channels: usize,
    }

    pub struct VideoSample {
        pub pts: f64,
    }

    impl VideoSample {
        pub fn picture(&self) -> anyhow::Result<egui::ColorImage> {
            anyhow::bail!("video playback needs Windows")
        }
    }

    pub struct Decoder;

    impl Decoder {
        pub fn open(_: &Path, _: [u32; 2], _: Option<u32>) -> anyhow::Result<Self> {
            anyhow::bail!("video playback needs Windows")
        }
        pub fn has_video(&self) -> bool {
            false
        }
        pub fn sound(&self) -> Option<SoundFormat> {
            None
        }
        pub fn duration(&self) -> f64 {
            0.0
        }
        pub fn read_video(&mut self) -> anyhow::Result<Option<VideoSample>> {
            Ok(None)
        }
        pub fn read_sound(&mut self) -> anyhow::Result<Option<(f64, Vec<f32>)>> {
            Ok(None)
        }
        pub fn seek(&mut self, _: f64) -> anyhow::Result<()> {
            Ok(())
        }
    }
}
pub mod lottie;
pub mod pacing;
pub mod picture;
mod probe;
mod sound;
pub(crate) mod sticker;
pub mod stretch;
#[cfg(windows)]
pub mod transcode;
#[cfg(not(windows))]
pub mod transcode {
    //! GIF conversion uses Media Foundation's H.264 encoder, which only Windows has.
    use std::path::Path;

    pub struct Converted {
        pub seconds: f64,
        pub width: u32,
        pub height: u32,
    }

    /// Whether a GIF moves (more than one frame), as on Windows.
    pub fn is_animated(path: &Path) -> anyhow::Result<bool> {
        use image::AnimationDecoder as _;
        let file = std::io::BufReader::new(std::fs::File::open(path)?);
        let decoder = image::codecs::gif::GifDecoder::new(file)?;
        Ok(decoder.into_frames().take(2).filter(Result::is_ok).count() > 1)
    }

    pub fn gif_to_mp4(_: &Path, _: &Path) -> anyhow::Result<Converted> {
        anyhow::bail!("GIF conversion needs Windows")
    }
}
mod video;
pub mod voice;

use std::collections::HashMap;
use std::path::Path;

use egui::load::SizedTexture;

use crate::model::ChatId;

pub use pacing::time_label;
pub use probe::{poster, video_facts};
pub use video::{Options, Player};

use sticker::Sticker;

/// A message: (chat, message id).
pub type Key = (ChatId, String);

/// GIFs playing in bubbles at the same time.
pub const MAX_GIFS: usize = 4;
/// GIFs playing in the GIF panel's tiles at the same time.
pub const MAX_TILES: usize = 12;

struct Used<T> {
    value: T,
    /// Asked for during the current frame.
    used: bool,
}

impl<T> Used<T> {
    fn new(value: T) -> Self {
        Self { value, used: true }
    }
}

pub struct Playback {
    gifs: HashMap<Key, Used<Player>>,
    tiles: HashMap<Key, Used<Player>>,
    stickers: HashMap<Key, Used<Sticker>>,
    viewer: Option<(Key, Used<Player>)>,
    /// The viewer's volume, kept between videos.
    pub volume: f32,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            gifs: HashMap::new(),
            tiles: HashMap::new(),
            stickers: HashMap::new(),
            viewer: None,
            volume: 1.0,
        }
    }
}

impl Playback {
    /// The current frame of the GIF in `key`'s bubble, decoded at `size` pixels at most; `None`
    /// until its first frame, or when too many GIFs already play.
    pub fn gif(
        &mut self,
        ctx: &egui::Context,
        key: &Key,
        path: &Path,
        size: [u32; 2],
    ) -> Option<SizedTexture> {
        silent_loop(&mut self.gifs, MAX_GIFS, ctx, key, path, size)
    }

    /// The same for a tile of the GIF panel, which has its own players: [`MAX_TILES`] of them.
    pub fn tile(
        &mut self,
        ctx: &egui::Context,
        key: &Key,
        path: &Path,
        size: [u32; 2],
    ) -> Option<SizedTexture> {
        silent_loop(&mut self.tiles, MAX_TILES, ctx, key, path, size)
    }

    /// The current frame of an animated sticker; `None` while it decodes or when it cannot be
    /// animated (the still preview is drawn instead).
    pub fn sticker(&mut self, ctx: &egui::Context, key: &Key, path: &Path) -> Option<SizedTexture> {
        let entry = self
            .stickers
            .entry(key.clone())
            .or_insert_with(|| Used::new(Sticker::open(ctx, path)));
        entry.used = true;
        entry.value.frame(ctx)
    }

    /// The viewer's player for `key`, opened on first use (a different message replaces it).
    pub fn viewer(
        &mut self,
        ctx: &egui::Context,
        key: &Key,
        path: &Path,
        gif: bool,
        max_size: [u32; 2],
    ) -> &mut Player {
        let current = self
            .viewer
            .as_ref()
            .is_some_and(|(open, player)| open == key && player.value.path() == path);
        if !current {
            let options = Options {
                looped: gif,
                sound: !gif,
                autoplay: true,
                max_size,
                queue: 3,
                volume: self.volume,
            };
            self.viewer = Some((key.clone(), Used::new(Player::open(ctx, path, options))));
        }
        let (_, entry) = self.viewer.as_mut().expect("viewer player");
        entry.used = true;
        entry.value.update(ctx);
        &mut entry.value
    }

    pub fn pause_viewer(&mut self) {
        if let Some((_, entry)) = &mut self.viewer {
            entry.value.pause();
        }
    }

    /// Stops and frees the viewer's player.
    pub fn close_viewer(&mut self) {
        self.viewer = None;
    }

    /// Ends a frame: stops and frees what was not drawn during it.
    pub fn end_frame(&mut self) {
        self.gifs.retain(|_, entry| std::mem::take(&mut entry.used));
        self.tiles
            .retain(|_, entry| std::mem::take(&mut entry.used));
        self.stickers
            .retain(|_, entry| std::mem::take(&mut entry.used));
        if self
            .viewer
            .as_mut()
            .is_some_and(|(_, entry)| !std::mem::take(&mut entry.used))
        {
            self.viewer = None;
        }
    }

    /// Stops the silent loops (GIFs, link and sticker tiles, stickers) and lets go of their
    /// decoders and frames: the hidden window draws none. The viewer's video plays on.
    pub fn let_go_loops(&mut self) {
        self.gifs.clear();
        self.tiles.clear();
        self.stickers.clear();
    }

    /// Stops everything (another chat opened, or logged out).
    pub fn clear(&mut self) {
        self.gifs.clear();
        self.tiles.clear();
        self.stickers.clear();
        self.viewer = None;
    }
}

/// A looping, silent player from `players` (opened on first use unless `cap` already play): its
/// current frame, `None` until the first one.
fn silent_loop(
    players: &mut HashMap<Key, Used<Player>>,
    cap: usize,
    ctx: &egui::Context,
    key: &Key,
    path: &Path,
    size: [u32; 2],
) -> Option<SizedTexture> {
    if !players.contains_key(key) {
        if players.len() >= cap {
            return None;
        }
        let options = Options {
            looped: true,
            sound: false,
            autoplay: true,
            max_size: size,
            queue: 2,
            volume: 0.0,
        };
        players.insert(key.clone(), Used::new(Player::open(ctx, path, options)));
    }
    let entry = players.get_mut(key)?;
    entry.used = true;
    entry.value.update(ctx);
    entry.value.texture()
}
