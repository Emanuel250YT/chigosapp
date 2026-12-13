//! Media Foundation plumbing shared by the encoder and the decoder.
//!
//! The few `mfplat.dll` functions used are looked up when video first starts instead of being
//! linked: Windows "N" editions have no Media Foundation until the Media Feature Pack is
//! installed, and a linked import would keep the whole app from starting there. Everything else
//! is COM interfaces, which need no import.

use std::ffi::c_void;
use std::sync::OnceLock;

use anyhow::{Context, anyhow};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MF_VERSION, MFSTARTUP_FULL,
    MFT_ENUM_FLAG, MFT_REGISTER_TYPE_INFO,
};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_UI4};
use windows::core::{GUID, HRESULT, Interface, PCSTR, PWSTR, s, w};

/// What `GetProcAddress` returns, before it is given its real signature.
type Proc = unsafe extern "system" fn() -> isize;
type StartupFn = unsafe extern "system" fn(u32, u32) -> HRESULT;
type CreateFn = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type CreateBufferFn = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;
type EnumFn = unsafe extern "system" fn(
    GUID,
    u32,
    *const MFT_REGISTER_TYPE_INFO,
    *const MFT_REGISTER_TYPE_INFO,
    *mut *mut *mut c_void,
    *mut u32,
) -> HRESULT;

/// Media Foundation's entry points, started once for the process.
pub struct Api {
    create_media_type: CreateFn,
    create_sample: CreateFn,
    create_memory_buffer: CreateBufferFn,
    enum_ex: EnumFn,
}

/// Why Media Foundation (or a part of it) could not start. Kept once per process, and put into
/// words each time it is shown, in the interface's language of the moment.
pub enum Unavailable {
    /// `mfplat.dll` is missing (Windows N without the Media Feature Pack): Windows' error.
    NotInstalled(String),
    /// Another of its DLLs is missing: its name and Windows' error.
    Missing { file: &'static str, error: String },
    /// Anything else, in English.
    Other(String),
}

impl Unavailable {
    /// As the window says it (the person can do something about a missing DLL).
    pub fn shown(&self) -> String {
        match self {
            Unavailable::NotInstalled(error) => t!(
                "Media Foundation is not installed ({error}); Windows N editions need the Media \
                 Feature Pack",
                error = error
            ),
            Unavailable::Missing { file, error } => t!(
                "{file} is missing ({error}); Windows N editions need the Media Feature Pack",
                file = file,
                error = error
            ),
            Unavailable::Other(error) => error.clone(),
        }
    }
}

static API: OnceLock<Result<Api, Unavailable>> = OnceLock::new();

fn load() -> Result<Api, Unavailable> {
    // SAFETY: the library is only searched in System32, is never unloaded, and each symbol is
    // transmuted to the signature Media Foundation documents for it.
    unsafe {
        let module = LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
            .map_err(|error| Unavailable::NotInstalled(error.to_string()))?;
        let symbol = |name: PCSTR| {
            GetProcAddress(module, name).ok_or_else(|| {
                Unavailable::Other(format!(
                    "mfplat.dll has no {}",
                    name.to_string().unwrap_or_default()
                ))
            })
        };
        let startup = std::mem::transmute::<Proc, StartupFn>(symbol(s!("MFStartup"))?);
        let api = Api {
            create_media_type: std::mem::transmute::<Proc, CreateFn>(symbol(s!(
                "MFCreateMediaType"
            ))?),
            create_sample: std::mem::transmute::<Proc, CreateFn>(symbol(s!("MFCreateSample"))?),
            create_memory_buffer: std::mem::transmute::<Proc, CreateBufferFn>(symbol(s!(
                "MFCreateMemoryBuffer"
            ))?),
            enum_ex: std::mem::transmute::<Proc, EnumFn>(symbol(s!("MFTEnumEx"))?),
        };
        startup(MF_VERSION, MFSTARTUP_FULL)
            .ok()
            .map_err(|error| Unavailable::Other(format!("MFStartup: {error}")))?;
        Ok(api)
    }
}

/// Starts Media Foundation (once per process) and COM on the calling thread.
pub fn start() -> anyhow::Result<&'static Api> {
    // SAFETY: plain COM initialization; a thread already in COM (any model) keeps its own.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    API.get_or_init(load)
        .as_ref()
        .map_err(|error| anyhow!(error.shown()))
}

impl Api {
    pub fn media_type(&self) -> windows::core::Result<IMFMediaType> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: MFCreateMediaType fills `raw` with an owned reference on success.
        unsafe {
            (self.create_media_type)(&mut raw).ok()?;
            Ok(IMFMediaType::from_raw(raw))
        }
    }

    pub fn sample(&self) -> windows::core::Result<IMFSample> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: MFCreateSample fills `raw` with an owned reference on success.
        unsafe {
            (self.create_sample)(&mut raw).ok()?;
            Ok(IMFSample::from_raw(raw))
        }
    }

    pub fn memory_buffer(&self, length: u32) -> windows::core::Result<IMFMediaBuffer> {
        let mut raw = std::ptr::null_mut();
        // SAFETY: MFCreateMemoryBuffer fills `raw` with an owned reference on success.
        unsafe {
            (self.create_memory_buffer)(length, &mut raw).ok()?;
            Ok(IMFMediaBuffer::from_raw(raw))
        }
    }

    /// A sample holding a copy of `data`, timed in 100-nanosecond units.
    pub fn sample_with(
        &self,
        data: &[u8],
        time: i64,
        duration: i64,
    ) -> windows::core::Result<IMFSample> {
        let buffer = self.memory_buffer(data.len() as u32)?;
        // SAFETY: the locked buffer holds at least `data.len()` bytes until Unlock.
        unsafe {
            let mut target = std::ptr::null_mut();
            buffer.Lock(&mut target, None, None)?;
            std::ptr::copy_nonoverlapping(data.as_ptr(), target, data.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(data.len() as u32)?;
            let sample = self.sample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            Ok(sample)
        }
    }

    /// The transforms of `category` turning `input` into `output`, best first.
    pub fn enumerate(
        &self,
        category: GUID,
        flags: MFT_ENUM_FLAG,
        input: &MFT_REGISTER_TYPE_INFO,
        output: &MFT_REGISTER_TYPE_INFO,
    ) -> Vec<IMFActivate> {
        let mut list: *mut *mut c_void = std::ptr::null_mut();
        let mut count = 0u32;
        let mut found = Vec::new();
        // SAFETY: MFTEnumEx returns a CoTaskMem array of `count` owned activation objects.
        unsafe {
            let result = (self.enum_ex)(
                category,
                flags.0 as u32,
                input,
                output,
                &mut list,
                &mut count,
            );
            if result.is_err() || list.is_null() {
                return found;
            }
            for i in 0..count as usize {
                let raw = *list.add(i);
                if !raw.is_null() {
                    found.push(IMFActivate::from_raw(raw));
                }
            }
            CoTaskMemFree(Some(list as *const c_void));
        }
        found
    }
}

/// A string attribute of an activation object (its name, its vendor).
pub fn string(activate: &IMFActivate, key: &GUID) -> Option<String> {
    let mut value = PWSTR::null();
    let mut length = 0u32;
    // SAFETY: the string is allocated by the callee and freed here once copied.
    unsafe {
        activate
            .GetAllocatedString(key, &mut value, &mut length)
            .ok()?;
        let text = value.to_string().ok();
        CoTaskMemFree(Some(value.0 as *const c_void));
        text
    }
}

pub fn variant_u32(value: u32) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: writes the tag and the matching union member of a fresh VARIANT.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = value;
    }
    variant
}

pub fn variant_bool(value: bool) -> VARIANT {
    let mut variant = VARIANT::default();
    // SAFETY: writes the tag and the matching union member of a fresh VARIANT.
    unsafe {
        let inner = &mut *variant.Anonymous.Anonymous;
        inner.vt = VT_BOOL;
        inner.Anonymous.boolVal =
            windows::Win32::Foundation::VARIANT_BOOL(if value { -1 } else { 0 });
    }
    variant
}

/// Sets one side's media type: built from scratch first; transforms that only take a type they
/// offered themselves get their own with our values on it.
pub fn set_type(
    api: &Api,
    transform: &IMFTransform,
    input: bool,
    subtype: &GUID,
    fill: &dyn Fn(&IMFMediaType) -> windows::core::Result<()>,
) -> anyhow::Result<()> {
    use windows::Win32::Media::MediaFoundation::{
        MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MFMediaType_Video,
    };
    // SAFETY: plain COM calls on live interfaces.
    let apply = |kind: &IMFMediaType| unsafe {
        if input {
            transform.SetInputType(0, kind, 0)
        } else {
            transform.SetOutputType(0, kind, 0)
        }
    };
    let fresh = api.media_type()?;
    // SAFETY: plain COM calls on live interfaces.
    unsafe {
        fresh.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        fresh.SetGUID(&MF_MT_SUBTYPE, subtype)?;
    }
    fill(&fresh)?;
    let Err(first) = apply(&fresh) else {
        return Ok(());
    };
    for index in 0..64 {
        // SAFETY: plain COM calls on live interfaces.
        let offered = match unsafe {
            if input {
                transform.GetInputAvailableType(0, index)
            } else {
                transform.GetOutputAvailableType(0, index)
            }
        } {
            Ok(kind) => kind,
            Err(_) => break,
        };
        // SAFETY: plain COM call on a live interface.
        let same = unsafe { offered.GetGUID(&MF_MT_SUBTYPE) }.is_ok_and(|s| s == *subtype);
        if same && fill(&offered).is_ok() && apply(&offered).is_ok() {
            return Ok(());
        }
    }
    Err(first).context(if input { "input type" } else { "output type" })
}
