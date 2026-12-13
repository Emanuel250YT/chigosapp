//! How much memory the app uses, and giving some back.
//!
//! A line in `debug.log` every ten minutes (and when the window hides or shows) says what the
//! process holds: its private bytes and working set, the Rust heap, SQLite's own memory, the
//! textures, the pictures waiting in the image loaders and how many messages, chats and
//! profile pictures the window keeps. Counts and sizes only: never names, numbers or text.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::app::App;

/// The Rust heap, counted: the memory line tells it apart from what the graphics driver, SQLite
/// and the C libraries hold. One relaxed atomic add per allocation.
pub struct Counting;

static HEAP: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator unchanged; only the sizes are counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's layout, passed on as it came.
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            HEAP.fetch_add(layout.size(), Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as in `alloc`.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() {
            HEAP.fetch_add(layout.size(), Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: the pointer came from this allocator with this layout.
        unsafe { System.dealloc(pointer, layout) };
        HEAP.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the pointer came from this allocator with this layout.
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        if !moved.is_null() {
            HEAP.fetch_add(new_size, Ordering::Relaxed);
            HEAP.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        moved
    }
}

/// Bytes the Rust heap holds right now.
pub fn heap_bytes() -> usize {
    HEAP.load(Ordering::Relaxed)
}

/// The process's private bytes (what Task Manager calls "memory") and working set.
#[derive(Clone, Copy, Debug, Default)]
pub struct Process {
    pub private: usize,
    pub working_set: usize,
}

#[cfg(windows)]
pub fn process() -> Option<Process> {
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: a correctly sized counters struct for the current process's pseudo handle.
    unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            &mut counters,
            size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        )
    }
    .ok()?;
    Some(Process {
        // The commit charge: the private bytes.
        private: counters.PagefileUsage,
        working_set: counters.WorkingSetSize,
    })
}

#[cfg(not(windows))]
pub fn process() -> Option<Process> {
    None
}

/// Memory SQLite holds for every connection in the process: ours and the protocol library's
/// session store (one SQLite is linked).
pub fn sqlite_bytes() -> usize {
    // SAFETY: a plain counter read; SQLite is built thread-safe.
    let used = unsafe { rusqlite::ffi::sqlite3_memory_used() };
    usize::try_from(used).unwrap_or(0)
}

/// What one memory line says.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub private: usize,
    pub working_set: usize,
    pub heap: usize,
    pub sqlite: usize,
    /// Textures egui holds (pictures, the font atlas, players, the QR code...) and their bytes.
    pub textures: usize,
    pub texture_bytes: usize,
    /// The font atlas's size in pixels.
    pub font_atlas: [usize; 2],
    /// Files and decoded pixels the image loaders hold.
    pub image_cache: usize,
    /// Messages kept by the open chat, the Media section, the info panel, starred messages and
    /// the chat's search.
    pub messages: usize,
    pub chats: usize,
    /// Profile pictures kept (with their bytes).
    pub avatars: usize,
    pub avatar_bytes: usize,
    /// Downloads the window remembers the state of.
    pub media: usize,
}

const MB: f64 = 1024.0 * 1024.0;

impl Report {
    pub fn take(app: &App, ctx: &egui::Context) -> Self {
        let process = process().unwrap_or_default();
        let (textures, texture_bytes, font_atlas) = {
            let manager = ctx.tex_manager();
            let manager = manager.read();
            let mut bytes = 0;
            let mut atlas = [0, 0];
            for (id, meta) in manager.allocated() {
                bytes += meta.bytes_used();
                if *id == egui::TextureId::default() {
                    atlas = meta.resolution;
                }
            }
            (manager.num_allocated(), bytes, atlas)
        };
        let image_cache = {
            let loaders = ctx.loaders();
            let bytes: usize = loaders.bytes.lock().iter().map(|l| l.byte_size()).sum();
            let images: usize = loaders.image.lock().iter().map(|l| l.byte_size()).sum();
            bytes + images
        };
        let avatar_bytes = app
            .avatars
            .values()
            .map(|bytes| bytes.as_ref().map_or(0, |b| b.len()))
            .sum();
        Self {
            private: process.private,
            working_set: process.working_set,
            heap: heap_bytes(),
            sqlite: sqlite_bytes(),
            textures,
            texture_bytes,
            font_atlas,
            image_cache,
            messages: messages_kept(app),
            chats: app.chats.len(),
            avatars: app.avatars.values().filter(|b| b.is_some()).count(),
            avatar_bytes,
            media: app.media.len(),
        }
    }

    /// The line for `debug.log`: sizes in MB (the log masks long runs of digits), counts.
    pub fn line(&self, why: &str) -> String {
        let mb = |bytes: usize| (bytes as f64 / MB).round() as u64;
        format!(
            "memory ({why}): private {} MB, working set {} MB, heap {} MB, sqlite {} MB, \
             textures {} ({} MB), font atlas {}x{}, image cache {} MB, messages in memory {}, \
             chats loaded {}, avatars {} ({} KB), media states {}",
            mb(self.private),
            mb(self.working_set),
            mb(self.heap),
            mb(self.sqlite),
            self.textures,
            mb(self.texture_bytes),
            self.font_atlas[0],
            self.font_atlas[1],
            mb(self.image_cache),
            self.messages,
            self.chats,
            self.avatars,
            self.avatar_bytes / 1024,
            self.media,
        )
    }
}

/// Messages the window keeps in memory, wherever they are listed.
fn messages_kept(app: &App) -> usize {
    let gallery = app
        .gallery
        .as_ref()
        .map_or(0, |g| g.lists.iter().map(|l| l.items.len()).sum());
    let profile = app.profile.as_ref().map_or(0, |p| {
        p.strip.len() + p.lists.iter().map(|l| l.items.len()).sum::<usize>()
    });
    let starred = app.starred.view.as_ref().map_or(0, |v| v.items.len());
    let search = app.message_search.as_ref().map_or(0, |s| s.results.len());
    app.messages.len() + gallery + profile + starred + search
}

/// The first line comes this long after start, when the chats are drawn; then one every
/// `EVERY`. `CHIGOSAPP_MEMORY_EVERY=<seconds>` sets both (measuring the demo).
const FIRST: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(10 * 60);

fn every() -> Option<Duration> {
    std::env::var("CHIGOSAPP_MEMORY_EVERY")
        .ok()?
        .parse::<u64>()
        .ok()
        .filter(|seconds| *seconds > 0)
        .map(Duration::from_secs)
}

/// The hidden window lets go of what only drawing needs this long after hiding (once Windows
/// faded it out), and is measured this long after that (once the pass that frees the textures
/// ran).
const AFTER_HIDING: Duration = Duration::from_secs(1);
const AFTER_LETTING_GO: Duration = Duration::from_secs(2);

/// When the next memory lines are due.
pub struct MemoryLog {
    next: Instant,
    every: Duration,
    /// The window hid: it lets go of what only drawing needs then.
    hidden: Option<Instant>,
    /// It let go: memory is handed back and measured then.
    measure: Option<Instant>,
}

impl Default for MemoryLog {
    fn default() -> Self {
        let every = every();
        Self {
            next: Instant::now() + every.unwrap_or(FIRST),
            every: every.unwrap_or(EVERY),
            hidden: None,
            measure: None,
        }
    }
}

impl MemoryLog {
    /// Writes the lines that are due (runs every tick, also while the window is hidden).
    pub fn tick(app: &mut App, ctx: &egui::Context) {
        let now = Instant::now();
        if app.memory_log.hidden.is_some_and(|due| due <= now) {
            app.memory_log.hidden = None;
            app.memory_log.measure = Some(now + AFTER_LETTING_GO);
            app.let_go_hidden(ctx);
        }
        if app.memory_log.measure.is_some_and(|due| due <= now) {
            app.memory_log.measure = None;
            give_back(app);
            log(app, ctx, "hidden");
        }
        if now >= app.memory_log.next {
            app.memory_log.next = now + app.memory_log.every;
            log(app, ctx, "periodic");
        }
        let timers = &app.memory_log;
        let due = [timers.hidden, timers.measure]
            .into_iter()
            .flatten()
            .fold(timers.next, Instant::min);
        ctx.request_repaint_after(due.saturating_duration_since(now));
    }

    /// The window went to the notification area.
    pub fn hidden(&mut self) {
        self.hidden = Some(Instant::now() + AFTER_HIDING);
    }

    /// The window came back: what it holds after being hidden.
    pub fn shown(app: &mut App, ctx: &egui::Context) {
        app.memory_log.hidden = None;
        app.memory_log.measure = None;
        log(app, ctx, "shown");
    }
}

/// Writes a memory line now.
pub fn log(app: &App, ctx: &egui::Context, why: &str) {
    crate::paths::debug_log(&Report::take(app, ctx).line(why));
}

/// Hands back to Windows what the hidden window no longer needs: the heap's free pages and
/// the window's SQLite page caches. The pictures and textures are dropped by the caller.
pub fn give_back(app: &App) {
    app.release_store_memory();
    #[cfg(windows)]
    {
        use windows::Win32::System::Memory::{
            GetProcessHeap, HeapCompact, HeapOptimizeResources, HeapSetInformation,
        };
        /// `HEAP_OPTIMIZE_RESOURCES_INFORMATION`, which the `windows` crate keeps behind a
        /// feature (`Win32_System_SystemServices`) that is large to build for two numbers.
        #[repr(C)]
        #[allow(dead_code, reason = "Windows reads the fields, Rust never does")]
        struct Optimize {
            version: u32,
            flags: u32,
        }
        let information = Optimize {
            // HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION
            version: 1,
            flags: 0,
        };
        // SAFETY: a correctly sized information struct; `None` applies it to every heap of the
        // process. Failing only leaves the memory where it is.
        unsafe {
            let _ = HeapSetInformation(
                None,
                HeapOptimizeResources,
                Some(std::ptr::from_ref(&information).cast()),
                size_of::<Optimize>(),
            );
            if let Ok(heap) = GetProcessHeap() {
                HeapCompact(heap, Default::default());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::memory::Report;

    #[test]
    fn the_line_holds_sizes_and_counts_only() {
        let report = Report {
            private: 230 * 1024 * 1024,
            working_set: 190 * 1024 * 1024,
            heap: 61 * 1024 * 1024 + 300_000,
            sqlite: 5 * 1024 * 1024,
            textures: 412,
            texture_bytes: 38 * 1024 * 1024,
            font_atlas: [2048, 1024],
            image_cache: 3 * 1024 * 1024,
            messages: 60,
            chats: 105,
            avatars: 310,
            avatar_bytes: 1_200_000,
            media: 412,
        };
        let line = report.line("hidden");
        assert_eq!(
            line,
            "memory (hidden): private 230 MB, working set 190 MB, heap 61 MB, sqlite 5 MB, \
             textures 412 (38 MB), font atlas 2048x1024, image cache 3 MB, messages in memory \
             60, chats loaded 105, avatars 310 (1171 KB), media states 412"
        );
        // Nothing in it is long enough for the log to mask as a number.
        assert_eq!(crate::paths::redact(&line), line);
    }

    #[test]
    fn the_heap_counts_what_is_allocated() {
        let block = vec![7u8; 8 << 20];
        // Other tests allocate and free at the same time: only a lower bound holds.
        assert!(crate::memory::heap_bytes() >= block.len());
        drop(block);
    }
}
