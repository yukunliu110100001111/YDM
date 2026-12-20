//! YDM native messaging: the message protocol shared by the browser
//! extension, the native host and the app, plus native-messaging framing
//! and browser manifest installation (SPEC §5.2).
//!
//! ```text
//! extension ──(Chrome native messaging: u32 length + JSON)──▶ ydm-native-host
//! ydm-native-host ──(Unix socket: one JSON object per line)──▶ YDM app
//! ```

pub mod framing;
pub mod install;
pub mod protocol;

pub use protocol::{DownloadItem, PROTOCOL_VERSION, Request, Response};

#[cfg(any(windows, test))]
pub mod windows;
