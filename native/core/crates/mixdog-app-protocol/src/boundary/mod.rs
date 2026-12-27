//! The protocol boundary a core enforces on what a client sends: which methods a window-scoped connection may call
//! (`window_scope`), which params carry blob references (`blob_fields`) and the per-method input validators (`validate`).

pub mod blob_fields;
pub mod validate;
pub mod window_scope;
