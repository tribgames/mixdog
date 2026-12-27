//! The inverse multiple component transforms of ITU-T T.800 annex G as OpenJPEG 2.5 (`mct.c`) computes them: the
//! reversible component transform (RCT) on integers and the irreversible one (ICT, YCbCr to RGB) on floats, over
//! the first three components of a tile.

/// Inverse RCT: `c0, c1, c2` hold Y, Cb, Cr and are replaced by R, G, B.
pub fn inverse_rct(c0: &mut [i32], c1: &mut [i32], c2: &mut [i32]) {
    for ((a, b), c) in c0.iter_mut().zip(c1.iter_mut()).zip(c2.iter_mut()) {
        let (y, u, v) = (*a, *b, *c);
        let g = y.wrapping_sub(u.wrapping_add(v) >> 2);
        *a = v.wrapping_add(g);
        *b = g;
        *c = u.wrapping_add(g);
    }
}

/// Inverse ICT: `c0, c1, c2` hold Y, Cb, Cr and are replaced by R, G, B.
pub fn inverse_ict(c0: &mut [f32], c1: &mut [f32], c2: &mut [f32]) {
    for ((a, b), c) in c0.iter_mut().zip(c1.iter_mut()).zip(c2.iter_mut()) {
        let (y, u, v) = (*a, *b, *c);
        *a = y + v * 1.402;
        *b = y - u * 0.34413 - v * 0.71414;
        *c = y + u * 1.772;
    }
}
