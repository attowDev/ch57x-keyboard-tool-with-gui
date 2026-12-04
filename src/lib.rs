//! Library part of `ch57x-keyboard-tool`, shared by the command-line tool
//! and the graphical configurator.

pub mod config;
pub mod device;
pub mod keyboard;
pub mod monitor;
pub mod options;
pub mod parse;
pub mod readback;
#[cfg(windows)]
mod winmedia;
