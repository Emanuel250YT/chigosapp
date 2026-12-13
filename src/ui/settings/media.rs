//! Settings > Video and voice: the camera, microphone and speakers calls use (the microphone
//! also records voice messages), with a microphone level meter and a camera preview that run
//! only while their test is on and the page is shown.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Rect, RichText, Sense, Ui, pos2, vec2};

use crate::app::App;
use crate::theme;
use crate::ui::settings::widgets;

/// A test stops when its page was not drawn for this long (another page or section opened).
const UNSEEN: Duration = Duration::from_millis(1500);

/// The devices on this computer, listed off the window's thread.
#[derive(Clone, Default)]
struct Devices {
    // Cameras are listed on Windows only.
    #[cfg_attr(not(windows), allow(dead_code))]
    cameras: Vec<String>,
    /// (cpal device id, name)
    microphones: Vec<(String, String)>,
    speakers: Vec<(String, String)>,
}

fn list() -> Devices {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    let named = |devices: Vec<cpal::Device>| -> Vec<(String, String)> {
        devices
            .into_iter()
            .filter_map(|device| Some((device.id().ok()?.to_string(), device.to_string())))
            .collect()
    };
    // Cameras are read through Media Foundation, which only Windows has.
    #[cfg(windows)]
    let cameras = crate::video::camera::cameras()
        .map(|cameras| cameras.into_iter().map(|c| c.name).collect())
        .unwrap_or_default();
    #[cfg(not(windows))]
    let cameras = Vec::new();
    Devices {
        cameras,
        microphones: named(
            host.input_devices()
                .map(Iterator::collect)
                .unwrap_or_default(),
        ),
        speakers: named(
            host.output_devices()
                .map(Iterator::collect)
                .unwrap_or_default(),
        ),
    }
}

/// The demo's devices: made up, nothing is opened.
fn demo_devices() -> Devices {
    Devices {
        cameras: vec!["Integrated Camera".to_owned()],
        microphones: vec![(
            "demo-mic".to_owned(),
            "Microphone (Realtek(R) Audio)".to_owned(),
        )],
        speakers: vec![(
            "demo-speakers".to_owned(),
            "Speakers (Realtek(R) Audio)".to_owned(),
        )],
    }
}

/// When the page last drew a running test, and whether it was stopped.
#[derive(Clone)]
struct Seen {
    at: Arc<Mutex<Instant>>,
    stop: Arc<AtomicBool>,
}

impl Seen {
    fn new() -> Self {
        Self {
            at: Arc::new(Mutex::new(Instant::now())),
            stop: Arc::new(AtomicBool::new(false)),
        }
    }

    fn touch(&self) {
        if let Ok(mut at) = self.at.lock() {
            *at = Instant::now();
        }
    }

    fn gone(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || self.at.lock().map_or(true, |at| at.elapsed() > UNSEEN)
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Holds the test's device open on this thread until the page goes.
    fn wait(&self) {
        while !self.gone() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// The microphone's level while its test runs.
struct Meter {
    seen: Seen,
    /// The loudest recent sample, as f32 bits.
    level: Arc<AtomicU32>,
    /// What is drawn: falls slowly.
    shown: f32,
    failed: Arc<AtomicBool>,
}

impl Meter {
    fn start() -> Self {
        let seen = Seen::new();
        let level = Arc::new(AtomicU32::new(0));
        let failed = Arc::new(AtomicBool::new(false));
        let (thread_seen, thread_level, thread_failed) =
            (seen.clone(), level.clone(), failed.clone());
        let spawned = std::thread::Builder::new()
            .name("mic-meter".into())
            .spawn(move || {
                use cpal::traits::StreamTrait;
                let Some(device) = crate::settings::input_device(&cpal::default_host()) else {
                    thread_failed.store(true, Ordering::Relaxed);
                    return;
                };
                let stream = crate::call::devices::input_stream(&device, move |mono| {
                    let peak = mono.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
                    let before = f32::from_bits(thread_level.load(Ordering::Relaxed));
                    thread_level.store(peak.max(before).to_bits(), Ordering::Relaxed);
                });
                match stream {
                    Ok((stream, _)) => {
                        let _ = stream.play();
                        crate::paths::debug_log("settings: microphone test on");
                        thread_seen.wait();
                        drop(stream);
                        crate::paths::debug_log("settings: microphone test off");
                    }
                    Err(error) => {
                        crate::paths::debug_log(&format!(
                            "settings: microphone test: {}",
                            error.log
                        ));
                        thread_failed.store(true, Ordering::Relaxed);
                    }
                }
            });
        if spawned.is_err() {
            failed.store(true, Ordering::Relaxed);
        }
        Self {
            seen,
            level,
            shown: 0.0,
            failed,
        }
    }

    /// The level to draw now, 0 to 1.
    fn level(&mut self) -> f32 {
        let peak = f32::from_bits(self.level.swap(0, Ordering::Relaxed));
        // Speech peaks near 0.3: scale so talking fills most of the bar.
        let wanted = (peak * 2.5).clamp(0.0, 1.0);
        self.shown = if wanted > self.shown {
            wanted
        } else {
            (self.shown - 0.04).max(wanted)
        };
        self.shown
    }
}

impl Drop for Meter {
    fn drop(&mut self) {
        self.seen.stop();
    }
}

/// The camera's preview while its test runs.
#[cfg(windows)]
struct CameraTest {
    seen: Seen,
    frames: crate::video::call::PeerFrames,
    texture: Option<(u64, egui::TextureHandle)>,
    failed: Arc<AtomicBool>,
}

#[cfg(windows)]
impl CameraTest {
    fn start(ctx: &egui::Context) -> Self {
        let seen = Seen::new();
        let frames = crate::video::call::PeerFrames::default();
        let failed = Arc::new(AtomicBool::new(false));
        let (thread_seen, thread_frames, thread_failed) =
            (seen.clone(), frames.clone(), failed.clone());
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("camera-test".into())
            .spawn(move || {
                let preview = crate::video::camera::Preview {
                    frames: thread_frames,
                    on_frame: Box::new(move || ctx.request_repaint()),
                };
                let index = crate::settings::camera_index();
                match crate::video::camera::Camera::open(index, (640, 360), Some(preview)) {
                    Ok(camera) => {
                        crate::paths::debug_log("settings: camera test on");
                        thread_seen.wait();
                        drop(camera);
                        crate::paths::debug_log("settings: camera test off");
                    }
                    Err(error) => {
                        crate::paths::debug_log(&format!("settings: camera test: {error:#}"));
                        thread_failed.store(true, Ordering::Relaxed);
                    }
                }
            });
        if spawned.is_err() {
            failed.store(true, Ordering::Relaxed);
        }
        Self {
            seen,
            frames,
            texture: None,
            failed,
        }
    }

    /// The newest picture as a texture.
    fn texture(&mut self, ctx: &egui::Context) -> Option<&egui::TextureHandle> {
        let serial = self.frames.serial();
        if self
            .texture
            .as_ref()
            .is_none_or(|(seen, _)| *seen != serial)
            && let Some((_, frame)) = self.frames.all().into_iter().max_by_key(|(_, f)| f.serial)
        {
            let (width, height) = (frame.width as usize, frame.height as usize);
            if width > 0 && height > 0 && frame.rgba.len() == width * height * 4 {
                let image = egui::ColorImage::from_rgba_unmultiplied([width, height], &frame.rgba);
                match &mut self.texture {
                    Some((seen, texture)) => {
                        texture.set(image, egui::TextureOptions::LINEAR);
                        *seen = serial;
                    }
                    None => {
                        let texture = ctx.load_texture(
                            "settings-camera",
                            image,
                            egui::TextureOptions::LINEAR,
                        );
                        self.texture = Some((serial, texture));
                    }
                }
            }
        }
        self.texture.as_ref().map(|(_, texture)| texture)
    }
}

#[cfg(windows)]
impl Drop for CameraTest {
    fn drop(&mut self) {
        self.seen.stop();
    }
}

#[derive(Default)]
pub struct MediaPage {
    listing: Option<Receiver<Devices>>,
    devices: Option<Devices>,
    meter: Option<Meter>,
    #[cfg(windows)]
    camera: Option<CameraTest>,
}

impl MediaPage {
    /// Lists the devices afresh; tests start off.
    pub fn opened(&mut self) {
        self.meter = None;
        #[cfg(windows)]
        {
            self.camera = None;
        }
        self.devices = None;
        self.listing = None;
    }
}

/// A dropdown of devices: the system's default first, then each by name. `picked` is the stored
/// choice; returns the new one when another was picked (`Some(None)`: the default).
fn device_choice(
    ui: &mut Ui,
    id: &str,
    title: &str,
    subtitle: &str,
    devices: &[(String, String)],
    picked: Option<&str>,
    loading: bool,
) -> Option<Option<String>> {
    #[cfg(windows)]
    let default = t!("Windows default");
    #[cfg(not(windows))]
    let default = t!("System default");
    let mut choices = vec![(0usize, default.to_owned())];
    choices.extend(
        devices
            .iter()
            .enumerate()
            .map(|(index, (_, name))| (index + 1, name.clone())),
    );
    // A device picked earlier and not plugged in now is still shown.
    let current = match picked {
        None => 0,
        Some(picked) => match devices.iter().position(|(id, _)| id == picked) {
            Some(index) => index + 1,
            None => {
                choices.push((usize::MAX, t!("Not connected").to_owned()));
                usize::MAX
            }
        },
    };
    let current = (!loading).then_some(current);
    let chosen = widgets::choice(
        ui,
        id,
        title,
        Some(subtitle),
        current,
        &choices,
        t!("Looking for devices…"),
    )?;
    match chosen {
        0 => Some(None),
        usize::MAX => None,
        index => devices.get(index - 1).map(|(id, _)| Some(id.clone())),
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let demo = app.demo;
    let page = &mut app.settings_view.media;
    if page.devices.is_none() {
        if demo {
            page.devices = Some(demo_devices());
        } else if page.listing.is_none() {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = ui.ctx().clone();
            let spawned = std::thread::Builder::new()
                .name("devices".into())
                .spawn(move || {
                    let _ = tx.send(list());
                    ctx.request_repaint();
                });
            if spawned.is_ok() {
                page.listing = Some(rx);
            } else {
                page.devices = Some(Devices::default());
            }
        } else if let Some(devices) = page.listing.as_ref().and_then(|rx| rx.try_recv().ok()) {
            page.devices = Some(devices);
            page.listing = None;
        }
    }
    let ctx = ui.ctx().clone();
    widgets::page(ui, "media", t!("Video and voice"), |ui| {
        let page = &mut app.settings_view.media;
        let loading = page.devices.is_none();
        let devices = page.devices.clone().unwrap_or_default();

        // ---- Camera
        camera(page, ui, &ctx, &devices, loading, demo);
        widgets::separator(ui);

        // ---- Microphone
        widgets::heading(ui, t!("Microphone"));
        let picked = crate::settings::with(|s| s.microphone.clone());
        if let Some(microphone) = device_choice(
            ui,
            "microphone",
            t!("Microphone"),
            t!("Used for calls and voice messages."),
            &devices.microphones,
            picked.as_deref(),
            loading,
        ) {
            crate::settings::change(|s| s.microphone = microphone);
            if page.meter.is_some() {
                page.meter = Some(Meter::start());
            }
        }
        ui.add_space(4.0);
        let testing = page.meter.is_some()
            || (demo
                && ui.data(|d| {
                    d.get_temp::<bool>(egui::Id::unique("demo-meter"))
                        .unwrap_or(false)
                }));
        ui.horizontal(|ui| {
            if widgets::button(
                ui,
                if testing {
                    t!("Stop test")
                } else {
                    t!("Test microphone")
                },
            )
            .clicked()
            {
                if demo {
                    ui.data_mut(|d| d.insert_temp(egui::Id::unique("demo-meter"), !testing));
                } else {
                    page.meter = if testing { None } else { Some(Meter::start()) };
                }
            }
            if testing {
                ui.add_space(12.0);
                let level = match &mut page.meter {
                    Some(meter) => {
                        meter.seen.touch();
                        meter.level()
                    }
                    None => 0.45,
                };
                let failed = page
                    .meter
                    .as_ref()
                    .is_some_and(|m| m.failed.load(Ordering::Relaxed));
                if failed {
                    ui.label(
                        RichText::new(t!("The microphone could not start."))
                            .size(13.0)
                            .color(theme::RED),
                    );
                } else {
                    level_bar(ui, level);
                    ui.ctx().request_repaint_after(Duration::from_millis(40));
                }
            }
        });
        if testing {
            ui.add_space(2.0);
            widgets::note(
                ui,
                t!("Speak: the bar moves when your microphone hears you."),
            );
        }
        widgets::separator(ui);

        // ---- Speakers
        widgets::heading(ui, t!("Speakers"));
        let picked = crate::settings::with(|s| s.speakers.clone());
        if let Some(speakers) = device_choice(
            ui,
            "speakers",
            t!("Speakers"),
            t!("Used for calls."),
            &devices.speakers,
            picked.as_deref(),
            loading,
        ) {
            crate::settings::change(|s| s.speakers = speakers);
        }
        ui.add_space(4.0);
        widgets::note(ui, t!("Changes apply to the next call."));
    });
}

/// The camera calls use, and its test with a preview.
#[cfg(windows)]
fn camera(
    page: &mut MediaPage,
    ui: &mut Ui,
    ctx: &egui::Context,
    devices: &Devices,
    loading: bool,
    demo: bool,
) {
    widgets::heading(ui, t!("Camera"));
    let cameras: Vec<(String, String)> = devices
        .cameras
        .iter()
        .map(|name| (name.clone(), name.clone()))
        .collect();
    let picked = crate::settings::with(|s| s.camera.clone());
    if let Some(camera) = device_choice(
        ui,
        "camera",
        t!("Camera"),
        t!("Used for video calls."),
        &cameras,
        picked.as_deref(),
        loading,
    ) {
        crate::settings::change(|s| s.camera = camera);
        page.camera = None;
    }
    ui.add_space(4.0);
    let testing = page.camera.is_some();
    if widgets::button(
        ui,
        if testing {
            t!("Stop camera")
        } else {
            t!("Test camera")
        },
    )
    .clicked()
    {
        page.camera = if testing || demo {
            None
        } else {
            Some(CameraTest::start(ctx))
        };
    }
    if let Some(test) = &mut page.camera {
        test.seen.touch();
        ui.add_space(10.0);
        let width = ui.available_width().min(360.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, width * 9.0 / 16.0), Sense::hover());
        ui.painter().rect_filled(rect, 12.0, theme::BAR);
        if test.failed.load(Ordering::Relaxed) {
            widgets_center(ui, rect, t!("The camera could not start."));
        } else if let Some(texture) = test.texture(ctx) {
            let size = texture.resolution_vec2();
            // Fit inside, mirrored like a mirror.
            let scale = (rect.width() / size.x).min(rect.height() / size.y);
            let shown = Rect::from_center_size(rect.center(), size * scale);
            egui::Image::new((texture.id(), shown.size()))
                .uv(Rect::from_min_max(pos2(1.0, 0.0), pos2(0.0, 1.0)))
                .corner_radius(12.0)
                .paint_at(ui, shown);
        } else {
            widgets_center(ui, rect, t!("Starting the camera…"));
        }
    }
}

/// Calls take no camera here: video goes through Media Foundation, which only Windows has.
#[cfg(not(windows))]
fn camera(
    _page: &mut MediaPage,
    ui: &mut Ui,
    _ctx: &egui::Context,
    _devices: &Devices,
    _loading: bool,
    _demo: bool,
) {
    widgets::heading(ui, t!("Camera"));
    widgets::note(ui, t!("The camera needs Windows."));
}

/// A muted line centered in `rect`.
// The camera preview's text, on Windows only.
#[cfg_attr(not(windows), allow(dead_code))]
fn widgets_center(ui: &Ui, rect: Rect, text: &str) {
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        text,
        egui::FontId::proportional(13.5),
        theme::MUTED,
    );
}

/// The microphone's level: a row of short bars, lit up to `level`.
fn level_bar(ui: &mut Ui, level: f32) {
    const BARS: usize = 24;
    let (rect, _) = ui.allocate_exact_size(vec2(BARS as f32 * 7.0, 16.0), Sense::hover());
    let lit = (level * BARS as f32).round() as usize;
    for bar in 0..BARS {
        let x = rect.left() + bar as f32 * 7.0;
        let color = if bar < lit {
            theme::ACCENT
        } else {
            theme::INPUT
        };
        ui.painter().rect_filled(
            Rect::from_min_size(pos2(x, rect.top()), vec2(4.0, rect.height())),
            2.0,
            color,
        );
    }
}
