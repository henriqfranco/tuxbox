//! The parts of the app that only work on Windows.
#![allow(unsafe_code)] // The Windows API has no safe interface.

pub mod background;
pub mod clips;
pub mod desktop;
mod overlay;
