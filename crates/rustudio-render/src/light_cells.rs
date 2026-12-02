//! Local lights listed per world cell, so a surface walks only the lights
//! that can reach it instead of every light in the frame (shader.wgsl
//! `light_span`). Studio's Future lighting clusters its lights too; this
//! grid is rustudio's own: a box of cells around the camera, each listing
//! the lights whose reach (Range, plus a SurfaceLight's face) overlaps it.
//! Outside the box a surface walks every light, as before.
//!
//! The buffer (`light_cells` in shader.wgsl, u32 words):
//! - 0..3: the box's first corner (f32 bits), 3: cell size in studs (f32
//!   bits; 0 = no grid, walk every light), 4..7: cells along x, y, z, 7: 0;
//! - then one start per cell and one end: the positions in this same
//!   buffer of that cell's light indices, which follow.

use crate::render::LightRaw;
use rustudio_core::mech::{LIGHT_CELL_DIMS, LIGHT_CELL_MAX_ENTRIES, LIGHT_CELL_STUDS};

pub const HEADER: usize = 8;

fn cells() -> usize {
    LIGHT_CELL_DIMS[0] * LIGHT_CELL_DIMS[1] * LIGHT_CELL_DIMS[2]
}

/// The buffer's size in words: header, starts and the end, indices.
pub fn capacity_words() -> usize {
    HEADER + cells() + 1 + LIGHT_CELL_MAX_ENTRIES
}

/// A header that turns the grid off (every surface walks every light).
pub fn disabled() -> [u32; HEADER] {
    [0; HEADER]
}

/// How far a light reaches from its position: its Range, and a
/// SurfaceLight lights from anywhere on its face (shader.wgsl light_point).
fn reach(l: &LightRaw) -> f32 {
    let mut r = l.pos_range[3];
    if l.color[3] > 1.5 {
        r += (l.surface_u[3] * l.surface_u[3] + l.surface_v[3] * l.surface_v[3]).sqrt();
    }
    r
}

/// Lists `lights` in the cells of a box around `camera` into `out`
/// (cleared first). With more listings than the buffer holds, writes only a
/// disabled header.
pub fn build(lights: &[LightRaw], camera: [f32; 3], out: &mut Vec<u32>) {
    out.clear();
    let size = LIGHT_CELL_STUDS;
    let dims = LIGHT_CELL_DIMS.map(|d| d as i64);
    // The box's first corner, on the cell grid, with the camera's cell in the middle.
    let origin: [f32; 3] = std::array::from_fn(|a| ((camera[a] / size).floor() - (dims[a] / 2) as f32) * size);
    let n = cells();
    // Each light's range of cells, clamped to the box (None: outside it).
    let spans: Vec<Option<([i64; 3], [i64; 3])>> = lights
        .iter()
        .map(|l| {
            let r = reach(l);
            if !(r > 0.0) {
                return None;
            }
            let mut lo = [0i64; 3];
            let mut hi = [0i64; 3];
            for a in 0..3 {
                let p = l.pos_range[a] - origin[a];
                lo[a] = (((p - r) / size).floor() as i64).max(0);
                hi[a] = (((p + r) / size).floor() as i64).min(dims[a] - 1);
                if lo[a] > hi[a] {
                    return None;
                }
            }
            Some((lo, hi))
        })
        .collect();
    let index = |x: i64, y: i64, z: i64| (x + dims[0] * (y + dims[1] * z)) as usize;
    let mut counts = vec![0u32; n];
    let mut total = 0usize;
    for (lo, hi) in spans.iter().flatten() {
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    counts[index(x, y, z)] += 1;
                }
            }
        }
        total += ((hi[0] - lo[0] + 1) * (hi[1] - lo[1] + 1) * (hi[2] - lo[2] + 1)) as usize;
    }
    if total > LIGHT_CELL_MAX_ENTRIES {
        out.extend_from_slice(&disabled());
        return;
    }
    out.reserve(HEADER + n + 1 + total);
    out.extend(origin.iter().map(|v| v.to_bits()));
    out.push(size.to_bits());
    out.extend(dims.iter().map(|&d| d as u32));
    out.push(0);
    // Starts: positions in `out` of each cell's indices (after the starts and the end).
    let first = (HEADER + n + 1) as u32;
    let mut at = first;
    for &c in &counts {
        out.push(at);
        at += c;
    }
    out.push(at);
    out.resize(HEADER + n + 1 + total, 0);
    let mut fill: Vec<u32> = out[HEADER..HEADER + n].to_vec();
    for (i, span) in spans.iter().enumerate() {
        let Some((lo, hi)) = span else { continue };
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                for x in lo[0]..=hi[0] {
                    let c = index(x, y, z);
                    out[fill[c] as usize] = i as u32;
                    fill[c] += 1;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light(pos: [f32; 3], range: f32) -> LightRaw {
        LightRaw { pos_range: [pos[0], pos[1], pos[2], range], color: [1.0, 1.0, 1.0, 0.0], ..Default::default() }
    }

    /// The lights a point's cell lists, as the shader reads them.
    fn listed(buf: &[u32], p: [f32; 3]) -> Option<Vec<u32>> {
        let size = f32::from_bits(buf[3]);
        if size <= 0.0 {
            return None;
        }
        let o = [f32::from_bits(buf[0]), f32::from_bits(buf[1]), f32::from_bits(buf[2])];
        let d = [buf[4] as i64, buf[5] as i64, buf[6] as i64];
        let c: Vec<i64> = (0..3).map(|a| ((p[a] - o[a]) / size).floor() as i64).collect();
        if (0..3).any(|a| c[a] < 0 || c[a] >= d[a]) {
            return None;
        }
        let i = HEADER + (c[0] + d[0] * (c[1] + d[1] * c[2])) as usize;
        Some(buf[buf[i] as usize..buf[i + 1] as usize].to_vec())
    }

    #[test]
    fn a_cell_lists_only_the_lights_that_reach_it() {
        let lights = [light([0.0, 5.0, 0.0], 20.0), light([100.0, 5.0, 0.0], 10.0)];
        let mut buf = Vec::new();
        build(&lights, [0.0, 5.0, 0.0], &mut buf);
        assert!(buf.len() <= capacity_words());
        assert_eq!(listed(&buf, [1.0, 5.0, 1.0]), Some(vec![0]));
        assert_eq!(listed(&buf, [100.0, 5.0, 1.0]), Some(vec![1]));
        assert_eq!(listed(&buf, [50.0, 5.0, 1.0]), Some(vec![]));
        // Every point a light reaches is in a cell that lists it.
        for p in [[19.0, 5.0, 0.0], [0.0, -14.0, 0.0], [-13.0, 13.0, 13.0]] {
            assert!(listed(&buf, p).unwrap().contains(&0), "{p:?}");
        }
    }

    #[test]
    fn a_surface_light_reaches_past_its_range_by_its_face() {
        let mut l = light([0.0, 0.0, 0.0], 4.0);
        l.color[3] = 2.0;
        l.surface_u = [1.0, 0.0, 0.0, 30.0];
        let mut buf = Vec::new();
        build(&[l], [0.0, 0.0, 0.0], &mut buf);
        assert_eq!(listed(&buf, [33.0, 0.0, 0.0]), Some(vec![0]));
    }

    #[test]
    fn outside_the_box_there_is_no_list() {
        let mut buf = Vec::new();
        build(&[light([0.0, 0.0, 0.0], 10.0)], [0.0, 0.0, 0.0], &mut buf);
        assert_eq!(listed(&buf, [10_000.0, 0.0, 0.0]), None);
    }
}
