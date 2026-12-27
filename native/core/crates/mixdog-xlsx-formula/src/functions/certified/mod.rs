//! Certified numerics for the statistical worksheet functions (design: xlsx-numerics-design.md). Kernels take the
//! worksheet's own coordinates and exact counts, compute enclosures (balls) in dyadic arithmetic with explicit
//! remainder bounds, and round only the final result; the working precision is raised until the enclosure decides
//! the double (a bounded number of doublings, see `certify`).

pub(super) mod ball;
pub(super) mod discrete;
pub(super) mod dist;
pub(super) mod export;
pub(super) mod gammafn;
pub(super) mod inverse;
pub(super) mod num;
pub(super) mod quad;
pub(super) mod rat;
pub(super) mod ser;
