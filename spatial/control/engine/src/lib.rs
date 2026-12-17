//! The spatial control room's engine (spec `spatial/docs/TODO/04-control-room.md`):
//! one output stream per device, sources (files, generators or a live input)
//! routed to per-speaker strips, each output delayed so every speaker sounds
//! together. No HTTP in here: the
//! `spatial-control` server wraps it today, WZRD embeds it later.
//!
//! The surface: [`Engine::start`] → [`Engine::apply`] a whole [`Session`]
//! document on every change, [`Engine::command`] for one-shot actions, and
//! the [`Telemetry`] receiver. Edit the document with [`merge_patch`] and
//! validate it with [`Session::from_value`].

pub mod beat;
pub mod clock;
pub mod devices;
pub mod dsp;
mod engine;
pub mod live;
pub mod mic;
pub mod pan;
pub mod session;
pub mod source;
pub mod stream;

pub use engine::{
    Command, Engine, Feed, LiveTelemetry, MeasureSpec, MeasureTelemetry, OutputTelemetry,
    SourceTelemetry, Telemetry,
};
pub use session::{Alignment, Session, alignment, merge_patch};
