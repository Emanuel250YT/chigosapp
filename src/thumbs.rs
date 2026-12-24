//! Small pictures for the info panel's lists and for document bubbles, made from downloaded
//! files on a thread of their own: a frame of a video (or GIF) that came without a thumbnail, and
//! a PDF's first page. Each is saved as a PNG in a cache folder, reused on later launches, and
//! drawn through its file URI. Also remembers which messages' files are on disk from earlier runs.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::model::Message;
use crate::paths;

/// A video frame's longer side, in pixels (grid squares are about 120 points wide).
const POSTER_SIDE: u32 = 320;
/// A PDF page's width, in pixels (the docs list's tiles are about 44 points wide).
const PAGE_WIDTH: u32 = 160;
/// A PDF's first page in its chat bubble (about 300 points wide).
const PREVIEW_WIDTH: u32 = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A still from a video or a GIF.
    Poster,
    /// A PDF's first page.
    FirstPage,
    /// A PDF's first page, big enough for its chat bubble.
    PagePreview,
}

/// Where a small picture stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Thumb {
    Ready(PathBuf),
    Making,
    /// It could not be made (a file Windows cannot decode): the list draws its stand-in.
    Failed,
}

struct Job {
    source: PathBuf,
    target: PathBuf,
    kind: Kind,
}

#[derive(Default)]
pub struct Thumbs {
    /// The cache folder; `media\thumbs` unless set (demo runs keep theirs in the temp folder).
    dir: Option<PathBuf>,
    known: HashMap<(PathBuf, Kind), Thumb>,
    jobs: Option<Sender<Job>>,
    done: Option<Receiver<(PathBuf, Kind, bool)>>,
    /// Files of messages found on disk from earlier runs, by (chat, id).
    files: HashMap<(String, String), Option<PathBuf>>,
}

impl Thumbs {
    pub fn set_dir(&mut self, dir: PathBuf) {
        self.dir = Some(dir);
    }

    fn dir(&self) -> PathBuf {
        self.dir
            .clone()
            .unwrap_or_else(|| crate::session::media_dir().join("thumbs"))
    }

    /// The small picture of `source`, asked for the first time it is wanted.
    pub fn get(&mut self, ctx: &egui::Context, source: &Path, kind: Kind) -> Thumb {
        self.collect();
        let key = (source.to_path_buf(), kind);
        if let Some(known) = self.known.get(&key) {
            return known.clone();
        }
        let target = self.dir().join(file_name(source, kind));
        if target.is_file() {
            let ready = Thumb::Ready(target);
            self.known.insert(key, ready.clone());
            return ready;
        }
        let sent = self.sender(ctx).send(Job {
            source: source.to_path_buf(),
            target,
            kind,
        });
        let state = if sent.is_ok() {
            Thumb::Making
        } else {
            Thumb::Failed
        };
        self.known.insert(key, state.clone());
        state
    }

    /// The downloaded file of a video or document message, when an earlier run left it on
    /// disk; looked for once per message. Demo runs never look (it is the real data folder).
    pub fn stored_file(&mut self, demo: bool, message: &Message) -> Option<PathBuf> {
        if demo {
            return None;
        }
        self.files
            .entry((message.chat.clone(), message.id.clone()))
            .or_insert_with(|| {
                crate::session::downloaded_file(&message.chat, &message.id, &message.body)
            })
            .clone()
    }

    fn collect(&mut self) {
        let Some(done) = &self.done else {
            return;
        };
        while let Ok((source, kind, made)) = done.try_recv() {
            let state = if made {
                Thumb::Ready(self.dir().join(file_name(&source, kind)))
            } else {
                Thumb::Failed
            };
            self.known.insert((source, kind), state);
        }
    }

    /// The thread's inbox, starting the thread the first time.
    fn sender(&mut self, ctx: &egui::Context) -> &Sender<Job> {
        if self.jobs.is_none() {
            let (jobs, inbox) = channel::<Job>();
            let (outbox, done) = channel();
            let ctx = ctx.clone();
            let spawned = std::thread::Builder::new()
                .name("thumbs".into())
                .spawn(move || {
                    while let Ok(job) = inbox.recv() {
                        let made = match make(&job) {
                            Ok(()) => true,
                            Err(error) => {
                                // Never the file's name: it is what someone sent.
                                paths::debug_log(&format!("thumbs: {error}"));
                                false
                            }
                        };
                        if outbox.send((job.source, job.kind, made)).is_err() {
                            return;
                        }
                        ctx.request_repaint();
                    }
                });
            if let Err(error) = spawned {
                paths::debug_log(&format!("thumbs: no thread: {error}"));
            }
            self.jobs = Some(jobs);
            self.done = Some(done);
        }
        self.jobs.as_ref().expect("set above")
    }
}

/// One cache file per source file and kind.
fn file_name(source: &Path, kind: Kind) -> String {
    // FNV-1a over the path: stable across runs, unlike the standard hasher.
    let hash = source
        .to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
    let kind = match kind {
        Kind::Poster => "poster",
        Kind::FirstPage => "page",
        Kind::PagePreview => "preview",
    };
    format!("{hash:016x}-{kind}.png")
}

/// Makes one picture and saves it; written under another name first, so the window never
/// reads half a file.
fn make(job: &Job) -> Result<(), String> {
    let picture = match job.kind {
        Kind::Poster => crate::playback::poster(&job.source, POSTER_SIDE)
            .map_err(|error| format!("{error:#}"))?,
        Kind::FirstPage => crate::docview::pdf::first_page(&job.source, PAGE_WIDTH)?,
        Kind::PagePreview => crate::docview::pdf::first_page(&job.source, PREVIEW_WIDTH)?,
    };
    let [w, h] = picture.resolution();
    let rgba: Vec<u8> = picture.pixels().iter().flat_map(|p| p.to_array()).collect();
    let image = image::RgbaImage::from_raw(w as u32, h as u32, rgba).ok_or("picture size")?;
    if let Some(dir) = job.target.parent() {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
    }
    let partial = job.target.with_extension("part");
    image
        .save_with_format(&partial, image::ImageFormat::Png)
        .map_err(|error| error.to_string())?;
    std::fs::rename(&partial, &job.target).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    #[cfg(windows)]
    use std::time::{Duration, Instant};

    use crate::thumbs::{Kind, file_name};
    #[cfg(windows)]
    use crate::thumbs::{Thumb, Thumbs};

    #[test]
    fn cache_names_are_stable_and_distinct() {
        let a = file_name(Path::new("C:/media/A.mp4"), Kind::Poster);
        assert_eq!(a, file_name(Path::new("C:/media/A.mp4"), Kind::Poster));
        assert_ne!(a, file_name(Path::new("C:/media/B.mp4"), Kind::Poster));
        assert_ne!(a, file_name(Path::new("C:/media/A.mp4"), Kind::FirstPage));
        assert!(a.ends_with("-poster.png"));
    }

    #[cfg(windows)]
    #[test]
    fn a_pdf_gets_its_first_page_once() {
        let dir =
            std::env::temp_dir().join(format!("chigosapp-test-thumbs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let pdf = crate::demo::docs::roadmap_file();
        let ctx = egui::Context::default();
        let mut thumbs = Thumbs::default();
        thumbs.set_dir(dir.clone());
        assert_eq!(thumbs.get(&ctx, &pdf, Kind::FirstPage), Thumb::Making);
        let until = Instant::now() + Duration::from_secs(20);
        let ready = loop {
            match thumbs.get(&ctx, &pdf, Kind::FirstPage) {
                Thumb::Ready(path) => break path,
                Thumb::Failed => panic!("not made"),
                Thumb::Making if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20))
                }
                Thumb::Making => panic!("too slow"),
            }
        };
        let page = image::open(&ready).unwrap();
        assert_eq!(page.width(), 160);
        // A fresh list finds it on disk without making it again.
        let mut again = Thumbs::default();
        again.set_dir(dir.clone());
        assert_eq!(again.get(&ctx, &pdf, Kind::FirstPage), Thumb::Ready(ready));
        // What is not a PDF fails, and says so.
        let broken = dir.join("broken.pdf");
        std::fs::write(&broken, b"not a pdf").unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while thumbs.get(&ctx, &broken, Kind::FirstPage) == Thumb::Making {
            assert!(Instant::now() < until, "too slow");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(thumbs.get(&ctx, &broken, Kind::FirstPage), Thumb::Failed);
        let _ = std::fs::remove_file(pdf);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
