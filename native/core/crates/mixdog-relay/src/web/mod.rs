//! What the relay serves from disk: the renderer release registry and the per-device choice of release, the `/readyz` report, the
//! rule that names a content-hashed asset, and the static files themselves. The gate in front of them (`gate`), the device routes
//! (`device_route`) and the preview frame (`preview`) answer what a browser or the phone WebView fetches over HTTP; `page_host` is the
//! second host name, for the PC's localhost pages.

pub mod device_route;
pub mod files;
pub mod gate;
pub mod hashed;
pub mod headers;
pub mod negotiate;
pub mod page_host;
pub mod preview;
pub mod readiness;
pub mod releases;
