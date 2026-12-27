#[cfg(target_os = "linux")]
#[path = "linux.rs"]
pub mod desktop;
#[cfg(windows)]
#[path = "windows.rs"]
pub mod desktop;
pub mod link;
pub mod router;
mod scancodes;

pub mod diagnostics;
pub mod profile;
pub mod recovery;
