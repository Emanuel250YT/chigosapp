//! End-to-end checks of the call video: synthetic pictures through Media Foundation's encoders
//! into WhatsApp's stream format and back through the decoder, the call sink, and (ignored by
//! default, it reads the real screen) a screen share of the primary monitor.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use whatsapp_rust::voip::{KeyframeUrgency, VideoFrame, VideoSink, VideoSource};

use crate::video::call::{CallVideoSink, ScreenShareSource};
use crate::video::capture::monitors;
use crate::video::color::rgba_to_nv12;
use crate::video::decoder::H264Decoder;
use crate::video::encoder::{EncodedUnit, EncoderChoice, EncoderSettings, H264Encoder};
use crate::video::nal::{
    NAL_AUD, NAL_IDR, NAL_PPS, NAL_SEI, NAL_SLICE, NAL_SPS, PROFILE_BASELINE, has_idr, nal_ref_idc,
    nal_type, nal_units, parse_sps,
};
use crate::video::share::ShareSettings;

/// Quadrant colors of the test picture: red, green, blue, light grey.
const QUADRANTS: [[u8; 3]; 4] = [[200, 40, 40], [40, 180, 60], [40, 60, 200], [190, 190, 190]];

/// Four colored quadrants and a black square moving along the top, so delta frames differ.
fn picture(width: u32, height: u32, frame: u32) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    let square = 16;
    let square_x = (frame * 8) % (width - square);
    for y in 0..height {
        for x in 0..width {
            let in_square = y < square && x >= square_x && x < square_x + square;
            let quadrant = usize::from(x >= width / 2) + 2 * usize::from(y >= height / 2);
            let [r, g, b] = if in_square {
                [0, 0, 0]
            } else {
                QUADRANTS[quadrant]
            };
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

fn encode(
    choice: EncoderChoice,
    (width, height): (u32, u32),
    frames: u32,
    forced: &[u32],
) -> (H264Encoder, Vec<EncodedUnit>) {
    let mut encoder = H264Encoder::new(
        choice,
        EncoderSettings {
            width,
            height,
            fps: 15,
            bitrate: 800_000,
            keyframe_interval: 600,
        },
    )
    .expect("an H.264 encoder");
    let mut units = Vec::new();
    for frame in 0..frames {
        let nv12 = rgba_to_nv12(&picture(width, height, frame), width, height);
        let time = i64::from(frame) * 666_667;
        units.extend(
            encoder
                .encode(&nv12, forced.contains(&frame), time)
                .expect("encodes"),
        );
    }
    (encoder, units)
}

/// Every unit is Annex-B; keyframes are SPS (Constrained Baseline, `size`) + PPS + IDR; nothing
/// else (delimiters, SEI) travels.
fn assert_whatsapp_format(units: &[EncodedUnit], size: (u32, u32)) -> usize {
    assert!(!units.is_empty(), "no output");
    assert!(units[0].keyframe, "the stream starts with a keyframe");
    let mut keyframes = 0;
    for unit in units {
        assert!(unit.data.starts_with(&[0, 0, 0, 1]));
        let nals = nal_units(&unit.data);
        let types: Vec<u8> = nals.iter().map(|n| nal_type(n)).collect();
        assert!(
            !types.contains(&NAL_AUD) && !types.contains(&NAL_SEI),
            "{types:?}"
        );
        assert_eq!(unit.keyframe, types.contains(&NAL_IDR));
        if unit.keyframe {
            keyframes += 1;
            assert_eq!(&types[..3], &[NAL_SPS, NAL_PPS, NAL_IDR], "{types:?}");
            let sps = parse_sps(nals[0]).expect("SPS parses");
            assert_eq!(sps.profile_idc, PROFILE_BASELINE);
            assert!(sps.constraint_set(0) && sps.constraint_set(1), "{sps:?}");
            assert!(sps.level_idc <= 31, "{sps:?}");
            assert_eq!((sps.width, sps.height), size);
        } else {
            assert!(types.iter().all(|&t| t == NAL_SLICE), "{types:?}");
        }
    }
    keyframes
}

/// The mean color of a 16x16 block centered at (`x`, `y`).
fn mean(rgba: &[u8], width: u32, (x, y): (u32, u32)) -> [i32; 3] {
    let mut sum = [0i32; 3];
    for dy in 0..16 {
        for dx in 0..16 {
            let p = (((y + dy - 8) * width + x + dx - 8) * 4) as usize;
            for (total, value) in sum.iter_mut().zip(&rgba[p..p + 3]) {
                *total += i32::from(*value);
            }
        }
    }
    sum.map(|s| s / 256)
}

fn assert_quadrants(rgba: &[u8], (width, height): (u32, u32)) {
    // Quadrant centers, below the moving square (top 16 rows).
    let centers = [
        (width / 4, height / 4),
        (width * 3 / 4, height / 4),
        (width / 4, height * 3 / 4),
        (width * 3 / 4, height * 3 / 4),
    ];
    for (center, expected) in centers.into_iter().zip(QUADRANTS) {
        let got = mean(rgba, width, center);
        let close = got
            .iter()
            .zip(expected)
            .all(|(g, e)| (g - i32::from(e)).abs() <= 24);
        assert!(close, "at {center:?}: {got:?} vs {expected:?}");
    }
}

#[test]
fn software_encoder_writes_constrained_baseline_with_parameter_sets_before_every_idr() {
    let (encoder, units) = encode(EncoderChoice::Software, (320, 240), 20, &[10]);
    assert!(!encoder.is_hardware());
    let keyframes = assert_whatsapp_format(&units, (320, 240));
    assert_eq!(units.len(), 20, "a software encoder answers every frame");
    assert!(keyframes >= 2, "the requested keyframe came out");
    assert!(units[10].keyframe);
}

#[test]
fn decoding_gives_back_the_picture() {
    let size = (640, 360);
    let (_, units) = encode(EncoderChoice::Software, size, 10, &[]);
    assert_whatsapp_format(&units, size);
    let mut decoder = H264Decoder::new().expect("an H.264 decoder");
    let mut last = None;
    for unit in &units {
        if let Some(frame) = decoder.decode(&unit.data) {
            last = Some(frame);
        }
        assert!(!decoder.needs_keyframe());
    }
    let frame = last.expect("pictures came out");
    assert_eq!((frame.width, frame.height), size);
    assert_eq!(frame.rgba.len(), (size.0 * size.1 * 4) as usize);
    assert_quadrants(&frame.rgba, size);
}

#[test]
fn every_access_unit_gives_a_picture_right_away() {
    let (_, units) = encode(EncoderChoice::Software, (320, 240), 8, &[]);
    let mut decoder = H264Decoder::new().expect("an H.264 decoder");
    for unit in &units {
        assert!(
            decoder.push(&unit.data),
            "low latency: no picture held back"
        );
    }
}

#[test]
fn the_automatic_encoder_output_decodes() {
    // The graphics card's encoder when there is one: it runs a frame or two behind.
    let size = (640, 352);
    let (encoder, units) = encode(EncoderChoice::Automatic, size, 12, &[6]);
    println!(
        "automatic encoder: {} (hardware: {})",
        encoder.name(),
        encoder.is_hardware()
    );
    let keyframes = assert_whatsapp_format(&units, size);
    assert!(keyframes >= 2, "the requested keyframe came out");
    let mut decoder = H264Decoder::new().expect("an H.264 decoder");
    let pictures: Vec<_> = units
        .iter()
        .filter_map(|u| decoder.decode(&u.data))
        .collect();
    let last = pictures.last().expect("pictures came out");
    assert_eq!((last.width, last.height), size);
    assert_quadrants(&last.rgba, size);
}

#[test]
fn the_decoder_follows_a_resolution_change() {
    let (_, small) = encode(EncoderChoice::Software, (320, 240), 4, &[]);
    let (_, large) = encode(EncoderChoice::Software, (640, 360), 4, &[]);
    let mut decoder = H264Decoder::new().expect("an H.264 decoder");
    let sizes: Vec<(u32, u32)> = small
        .iter()
        .chain(&large)
        .filter_map(|u| decoder.decode(&u.data))
        .map(|f| (f.width, f.height))
        .collect();
    assert_eq!(sizes.first(), Some(&(320, 240)));
    assert_eq!(sizes.last(), Some(&(640, 360)));
    assert_eq!(sizes.len(), 8);
}

#[test]
fn after_a_lost_reference_frame_the_decoder_waits_for_a_keyframe() {
    let (_, units) = encode(EncoderChoice::Software, (320, 240), 16, &[12]);
    assert!(units[12].keyframe);
    // A delta frame others predict from, well before the next keyframe.
    let lost = (2..10)
        .find(|&i| nal_ref_idc(nal_units(&units[i].data)[0]) != 0)
        .expect("a reference delta frame");
    let mut decoder = H264Decoder::new().expect("an H.264 decoder");
    for unit in &units[..lost] {
        assert!(decoder.push(&unit.data));
    }
    for unit in &units[lost + 1..12] {
        assert!(!decoder.push(&unit.data), "a picture missing its reference");
        assert!(decoder.needs_keyframe());
    }
    let recovered = decoder
        .decode(&units[12].data)
        .expect("the keyframe decodes");
    assert!(!decoder.needs_keyframe());
    assert_quadrants(&recovered.rgba, (320, 240));
    assert!(decoder.push(&units[13].data));
}

#[test]
fn a_stream_joined_mid_way_waits_for_its_first_keyframe() {
    let (_, units) = encode(EncoderChoice::Software, (320, 240), 6, &[4]);
    let mut decoder = H264Decoder::new().expect("an H.264 decoder");
    assert!(decoder.needs_keyframe());
    assert!(decoder.decode(&units[2].data).is_none());
    assert!(decoder.needs_keyframe());
    assert!(decoder.decode(&units[4].data).is_some());
    assert!(!decoder.needs_keyframe());
}

#[test]
fn the_call_sink_publishes_pictures_and_asks_for_keyframes() {
    let (_, units) = encode(EncoderChoice::Software, (320, 240), 6, &[3]);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let requests = requests.clone();
        CallVideoSink::new(
            move |urgency| requests.lock().expect("lock").push(urgency),
            || {},
        )
        .expect("a sink")
    };
    let frames = sink.frames();
    let playout = sink.playout();
    let send = |unit: &EncodedUnit, orientation: u8| {
        let frame = VideoFrame::builder()
            .data(unit.data.clone())
            .keyframe(unit.keyframe)
            .orientation(orientation)
            .timestamp(0)
            .generation(1)
            .build();
        playout.send_blocking(frame).expect("the sink is open");
    };
    // Joined after the first keyframe: the delta frames ask for one, the forced one starts it.
    send(&units[1], 0);
    send(&units[2], 0);
    send(&units[3], 1);
    send(&units[4], 1);
    let begin = Instant::now();
    let picture = loop {
        if let Some(picture) = frames.latest(&None)
            && picture.serial >= 1
        {
            break picture;
        }
        assert!(begin.elapsed() < Duration::from_secs(10), "no picture");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!((picture.width, picture.height), (320, 240));
    assert_eq!(picture.orientation, 1);
    assert_quadrants(&picture.rgba, (320, 240));
    let requests = requests.lock().expect("lock").clone();
    assert!(!requests.is_empty());
    assert!(requests.iter().all(|&u| u == KeyframeUrgency::Coalesced));
    drop(sink);
    drop(playout);
}

/// Reads the primary monitor for about a second through the call's video source, as a call
/// would. Ignored by default: it reads the real screen. Nothing is shown or focused.
#[test]
#[ignore = "captures the real primary monitor"]
fn screen_share_of_the_primary_monitor() {
    use windows::Win32::Foundation::FILETIME;
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

    fn cpu_time() -> Duration {
        let (mut a, mut b, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        // SAFETY: four valid out pointers for the current process.
        unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut kernel, &mut user) }
            .expect("process times");
        let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime);
        Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    }
    fn memory() -> (usize, usize) {
        let mut counters = PROCESS_MEMORY_COUNTERS::default();
        // SAFETY: a correctly sized counters struct for the current process.
        unsafe {
            GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut counters,
                size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            )
        }
        .expect("memory info");
        (counters.WorkingSetSize, counters.PagefileUsage)
    }

    let all = monitors();
    let primary = all.iter().find(|m| m.primary).expect("a primary monitor");
    let (cpu_before, (memory_before, _)) = (cpu_time(), memory());
    let started = Instant::now();
    let source = ScreenShareSource::start(
        primary,
        ShareSettings {
            fps: 20,
            ..ShareSettings::default()
        },
    )
    .expect("the share starts");
    let opened_in = started.elapsed();
    let control = source.control();
    let info = source.info().clone();
    assert!(info.width <= 1280 && info.height <= 720);
    assert!(info.width.is_multiple_of(2) && info.height.is_multiple_of(2));
    assert_eq!(source.rtp_timestamp_stride(), 4500);
    let frames = source.timed_frames().expect("timed frames");

    let begin = Instant::now();
    let (mut units, mut bytes) = (Vec::new(), 0usize);
    let mut asked = false;
    while begin.elapsed() < Duration::from_secs(1) {
        if !asked && begin.elapsed() > Duration::from_millis(500) {
            control.request_keyframe();
            control.set_bitrate(600_000);
            asked = true;
        }
        let frame = frames.recv_blocking().expect("the share runs");
        bytes += frame.data.len();
        units.push((frame.data, frame.timestamp));
    }
    let elapsed = begin.elapsed().as_secs_f64();
    let cpu = cpu_time() - cpu_before;
    let (memory_after, private) = memory();
    let total = started.elapsed().as_secs_f64();
    assert!(control.is_running(), "{:?}", control.error());
    drop(frames);
    drop(source);

    let keyframes = units.iter().filter(|(data, _)| has_idr(data)).count();
    assert!(has_idr(&units[0].0), "starts with a keyframe");
    assert!(keyframes >= 2, "the requested keyframe came out");
    let steps: Vec<u32> = units
        .windows(2)
        .map(|pair| pair[1].1.wrapping_sub(pair[0].1))
        .collect();
    assert!(
        steps.iter().all(|&s| s > 0 && s < 0x8000_0000),
        "timestamps move forward ({}): {steps:?}",
        info.encoder
    );
    let sps = parse_sps(nal_units(&units[0].0)[0]).expect("SPS first");
    assert!(sps.profile_idc == 66 && sps.constraint_set(1));
    let mut decoder = H264Decoder::new().expect("an H.264 decoder");
    let mut decoded = None;
    for (data, _) in &units {
        decoded = decoder.decode(data).or(decoded);
    }
    let decoded = decoded.expect("the share decodes");
    assert_eq!((decoded.width, decoded.height), (info.width, info.height));
    println!(
        "screen share: encoder=\"{}\" hardware={} monitor={}x{} picture={}x{} opened in {:.0} ms; \
         {} frames in {elapsed:.2} s ({:.1} fps), {keyframes} keyframes, {:.0} kbit/s; \
         CPU {:.0} ms over {total:.2} s ({:.0}% of one core); working set {:.0} -> {:.0} MB, \
         private {:.0} MB",
        info.encoder,
        info.hardware,
        primary.width,
        primary.height,
        info.width,
        info.height,
        opened_in.as_secs_f64() * 1000.0,
        units.len(),
        units.len() as f64 / elapsed,
        bytes as f64 * 8.0 / elapsed / 1000.0,
        cpu.as_secs_f64() * 1000.0,
        cpu.as_secs_f64() / total * 100.0,
        memory_before as f64 / 1e6,
        memory_after as f64 / 1e6,
        private as f64 / 1e6,
    );
}
