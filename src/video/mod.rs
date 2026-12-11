// Calls (the session and the UI) will use this module; nothing calls it yet.
#![allow(dead_code)]
//! Call video. whatsapp-rust carries call media as H.264 Annex-B access units and never touches
//! pixels; this module turns pixels into WhatsApp's H.264 and back:
//!
//! - [`decoder::H264Decoder`]: a peer's access units → RGBA pictures (Media Foundation,
//!   software).
//! - [`share::VideoStream`]: pictures from a [`share::Pictures`] source encoded as Constrained
//!   Baseline, at most 1280x720 and 15-20 fps, hardware encoder first ([`encoder::H264Encoder`]).
//!   The sources: one monitor ([`capture::monitors`]) captured with DXGI Desktop Duplication, or a
//!   webcam ([`camera::cameras`]) read through Media Foundation.
//! - [`call::StreamSource`] and [`call::CallVideoSink`]: the two as whatsapp-rust's
//!   `VideoSource` and `VideoSink`, with [`call::PeerFrames`] holding each peer's latest picture
//!   (and our camera's, for the self-preview) for the UI.
//!
//! Windows only: Desktop Duplication and Media Foundation. Media Foundation is loaded when video
//! first starts, so Windows N editions without the Media Feature Pack still run the app.
#![cfg(windows)]

pub mod call;
pub mod camera;
pub mod capture;
pub mod clock;
pub mod color;
pub mod decoder;
pub mod encoder;
mod mf;
mod nal;
pub mod share;
#[cfg(test)]
mod tests;
