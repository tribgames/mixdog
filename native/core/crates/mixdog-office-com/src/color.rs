//! `color_value("#FF8000")` is `33023`, `color_value("12")` is the refusal `Invalid color '12'; expected RRGGBB`, and
//! `color_hex(33023)` is `FF8000`.

pub use crate::ps::convert::color_hex;
pub use crate::ps::convert::color_hex_of;
pub use crate::ps::convert::color_value;
