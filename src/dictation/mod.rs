//! Speech processing and the desktop recording controller.

pub mod fillers;
pub mod pipeline;
pub mod ports;
pub mod segmenter;
pub mod transcript;

#[cfg(feature = "desktop")]
mod controller;
#[cfg(feature = "desktop")]
pub use controller::*;
