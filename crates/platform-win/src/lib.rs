//! Windows platform boundary.
//!
//! All Win32 calls live here so `search-core` stays portable and testable. The
//! implementation uses the current user's token only: no elevation, no service,
//! no credentials.

#[cfg(windows)]
mod apps;
#[cfg(windows)]
mod known_folders;
#[cfg(windows)]
mod shell;
#[cfg(windows)]
mod walk;

#[cfg(windows)]
pub use apps::detect_installed_apps;
#[cfg(windows)]
pub use known_folders::resolve_known_folders;
#[cfg(windows)]
pub use walk::WindowsPlatform;

#[cfg(not(windows))]
mod fallback;

#[cfg(not(windows))]
pub use fallback::WindowsPlatform;
