//! uncoil-hid: talking to real hardware.
//!
//! * [`transport`] — open Razer devices by their definition's USB endpoint and send/ack reports,
//!   honouring each device's quirks.
//! * [`guard`]     — the Razer device lock other Razer software and OpenRGB share, taken around every
//!   request and reply.
//! * [`display`]   — Windows display power notifications (on / off / dimmed).
//! * [`hotplug`]   — Windows' notice that a HID device arrived or left.
//! * [`idle`]      — time since the last user or mouse input (no hooks, coordinates or key data), to avoid polling active wireless receivers.
//! * [`keys`]      — key press notifications (Raw Input) for reactive effects; positions only, never logged.
//! * [`audio`]     — the default playback device's peak level (WASAPI meter) for the audio meter effect.

pub mod audio;
pub mod display;
pub mod guard;
pub mod hotplug;
pub mod idle;
pub mod keys;
pub mod transport;

pub use transport::{candidates, LiveDevice};
