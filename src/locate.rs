//! Where this computer is, from Windows location services (Wi-Fi, a GPS, whatever Windows uses).
//! Asked on a thread of its own and only when the person opens the location dialog: Windows may
//! ask them first whether Chigosapp may know. Linux and macOS have no such service an app can
//! simply ask, so there a location is only sent from a pasted map link or coordinates.

use std::sync::{Arc, Mutex};

/// A position Windows found.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Located {
    pub latitude: f64,
    pub longitude: f64,
    /// Meters, as Windows estimates them.
    pub accuracy: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    Found(Located),
    /// Location is off in Windows settings, or desktop apps may not use it.
    // Only Windows location services answer these.
    #[cfg_attr(not(windows), allow(dead_code))]
    Blocked,
    /// Windows could not tell; the text says why.
    #[cfg_attr(not(windows), allow(dead_code))]
    Failed(String),
    /// Nothing to ask on this system (Linux, macOS): only a pasted link or coordinates.
    #[cfg_attr(windows, allow(dead_code))]
    Unavailable,
}

/// A position being asked for; the answer arrives on its own and wakes the window.
pub struct Lookup {
    answer: Arc<Mutex<Option<Fix>>>,
}

impl Lookup {
    pub fn start(ctx: &egui::Context) -> Self {
        // Nothing to wait for: the dialog shows the manual way at once.
        #[cfg(not(windows))]
        {
            let _ = ctx;
            Self {
                answer: Arc::new(Mutex::new(Some(locate()))),
            }
        }
        #[cfg(windows)]
        Self::ask_windows(ctx)
    }

    #[cfg(windows)]
    fn ask_windows(ctx: &egui::Context) -> Self {
        let answer = Arc::new(Mutex::new(None));
        let (slot, ctx) = (answer.clone(), ctx.clone());
        let started = std::thread::Builder::new()
            .name("locate".into())
            .spawn(move || {
                let fix = locate();
                if let Ok(mut slot) = slot.lock() {
                    *slot = Some(fix);
                }
                ctx.request_repaint();
            });
        if let Err(error) = started {
            *answer.lock().unwrap_or_else(|e| e.into_inner()) = Some(Fix::Failed(t!(
                "Could not ask Windows: {error}",
                error = error
            )));
        }
        Self { answer }
    }

    /// The answer, once Windows gave it.
    pub fn answer(&self) -> Option<Fix> {
        self.answer.lock().ok().and_then(|slot| slot.clone())
    }
}

#[cfg(windows)]
fn locate() -> Fix {
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    // SAFETY: paired with the uninitialization below, on this thread.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
    let fix = ask_windows();
    if com {
        // SAFETY: pairs the successful call above; nothing from Windows outlives `ask_windows`.
        unsafe { CoUninitialize() };
    }
    fix
}

#[cfg(windows)]
fn ask_windows() -> Fix {
    use windows::Devices::Geolocation::{
        GeolocationAccessStatus, Geolocator, PositionAccuracy, PositionStatus,
    };
    use windows::Foundation::TimeSpan;
    use windows::Win32::Foundation::E_ACCESSDENIED;

    /// Windows counts time in 100-nanosecond units.
    const SECOND: i64 = 10_000_000;
    // The first time, Windows 11 asks the person whether Chigosapp may know where they are.
    match Geolocator::RequestAccessAsync().and_then(|asking| asking.join()) {
        Ok(GeolocationAccessStatus::Denied) => return Fix::Blocked,
        Ok(_) => {}
        // Older Windows versions may not answer this for desktop apps: ask for the position.
        Err(error) => crate::paths::debug_log(&format!("location access: {error}")),
    }
    let locator = match Geolocator::new() {
        Ok(locator) => locator,
        Err(error) => {
            return Fix::Failed(t!(
                "Windows location services: {error}",
                error = error.message()
            ));
        }
    };
    let _ = locator.SetDesiredAccuracy(PositionAccuracy::High);
    if matches!(
        locator.LocationStatus(),
        Ok(PositionStatus::Disabled | PositionStatus::NotAvailable)
    ) {
        return Fix::Blocked;
    }
    // A position up to half a minute old is still where the person is.
    let position = locator
        .GetGeopositionAsyncWithAgeAndTimeout(
            TimeSpan {
                Duration: 30 * SECOND,
            },
            TimeSpan {
                Duration: 20 * SECOND,
            },
        )
        .and_then(|asking| asking.join())
        .and_then(|position| {
            let coordinate = position.Coordinate()?;
            let point = coordinate.Point()?.Position()?;
            Ok(Located {
                latitude: point.Latitude,
                longitude: point.Longitude,
                accuracy: coordinate.Accuracy()?,
            })
        });
    match position {
        Ok(found) => Fix::Found(found),
        Err(error) if error.code() == E_ACCESSDENIED => Fix::Blocked,
        Err(error) => {
            crate::paths::debug_log(&format!("location: {error}"));
            // ERROR_TIMEOUT and ERROR_CANCELLED, as HRESULTs.
            let timed_out = matches!(error.code().0 as u32, 0x8007_05B4 | 0x8007_04C7);
            Fix::Failed(if timed_out {
                t!("Windows couldn't find your position in time.").to_owned()
            } else {
                t!(
                    "Windows couldn't find your position: {error}",
                    error = error.message()
                )
            })
        }
    }
}

#[cfg(not(windows))]
fn locate() -> Fix {
    Fix::Unavailable
}

/// Opens the Location page of Windows settings (offered only on Windows, after [`Fix::Blocked`]).
pub fn open_settings() {
    #[cfg(windows)]
    let _ = std::process::Command::new("explorer")
        .arg("ms-settings:privacy-location")
        .spawn();
}
