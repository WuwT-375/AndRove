//! Inline packet format for ui/world-editable.js. Small meshes stay raw;
//! larger meshes share corners, never just positions (UV/hard-normal seams).
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};

const RECORD: usize = 18;
const HEADER: usize = 4 + 10 * 4;
const PREFIX: &str = "i1:";

impl Geometry {
    fn channels(&self, Corner([v, n, c, u]): Corner) -> ([f32; 5], Point, [u8; 4]) {
        let [x, y, z] = self.vertices[&v].pos;
        let normal = self.normals[&n].unwrap_or_else(|| self.auto_normal(n));
        let [s, t] = self.uvs[&u];
        (
            [x, y, z, s, t],
            normal,
            self.colors[&c].map(|x| (255. * x + 0.5) as u8),
        )
    }
    pub(in super::super) fn preview(&self, max: usize) -> Option<String> {
        let count = self.triangles * 3;
        if count == 0 {
            return None;
        }
        if count <= 24 {
            let mut data = Vec::with_capacity(count * 36);
            for f in self.faces.values() {
                for cs in self.triangles_of(f) {
                    for corner in cs {
                        let ([x, y, z, s, t], normal, color) = self.channels(corner);
                        for value in [x, y, z].into_iter().chain(normal).chain([s, t]) {
                            data.extend_from_slice(&value.to_le_bytes());
                        }
                        data.extend_from_slice(&color);
                    }
                }
            }
            return (data.len() / 3 * 4 <= max).then(|| STANDARD.encode(data));
        }
        // LE u16 vertex/index counts, 5 pairs of f32 bounds for XYZ/UV,
        // then 18-byte packed records and a u16 triangle index stream.
        let budget = max.checked_sub(PREFIX.len())? / 4 * 3;
        let available = budget.checked_sub(HEADER + count * 2)? / RECORD;
        let estimate = self.vertices.len().min(available).min(count);
        let mut ids = HashMap::with_capacity(estimate);
        let mut records = Vec::with_capacity(estimate);
        let mut indices = Vec::with_capacity(count);
        let mut lo = [f32::INFINITY; 5];
        let mut hi = [f32::NEG_INFINITY; 5];
        for f in self.faces.values() {
            for cs in self.triangles_of(f) {
                for c in cs {
                    use std::collections::hash_map::Entry;
                    let index = match ids.entry(c.0) {
                        Entry::Occupied(e) => *e.get(),
                        Entry::Vacant(e) => {
                            if records.len() >= available {
                                return None;
                            }
                            let record = self.channels(c);
                            for i in 0..5 {
                                lo[i] = lo[i].min(record.0[i]);
                                hi[i] = hi[i].max(record.0[i]);
                            }
                            let idx = records.len() as u16;
                            records.push(record);
                            e.insert(idx);
                            idx
                        }
                    };
                    indices.push(index)
                }
            }
        }
        drop(ids);
        let mut data = Vec::with_capacity(HEADER + records.len() * RECORD + count * 2);
        data.extend_from_slice(&(records.len() as u16).to_le_bytes());
        data.extend_from_slice(&(count as u16).to_le_bytes());
        let mut scale = [0.; 5];
        for i in 0..5 {
            data.extend_from_slice(&lo[i].to_le_bytes());
            data.extend_from_slice(&hi[i].to_le_bytes());
            if lo[i] < hi[i] {
                scale[i] = 65535. / (hi[i] as f64 - lo[i] as f64);
            }
        }
        for (values, normal, color) in records {
            for i in 0..5 {
                let q = ((values[i] as f64 - lo[i] as f64) * scale[i]).round() as u16;
                data.extend_from_slice(&q.to_le_bytes());
            }
            for q in octahedral(normal) {
                data.extend_from_slice(&q.to_le_bytes());
            }
            data.extend_from_slice(&color);
        }
        for i in indices {
            data.extend_from_slice(&i.to_le_bytes());
        }
        let mut encoded = String::with_capacity(PREFIX.len() + data.len().div_ceil(3) * 4);
        encoded.push_str(PREFIX);
        STANDARD.encode_string(data, &mut encoded);
        Some(encoded)
    }
}
fn octahedral(normal: Point) -> [i16; 2] {
    let [x, y, z] = normal.map(f64::from);
    let length = x.abs() + y.abs() + z.abs();
    if length == 0. {
        return [i16::MIN; 2];
    }
    let pack = |a: f64, b: f64| {
        let v = if z >= 0. {
            a / length
        } else {
            (1. - b.abs() / length).copysign(a)
        };
        (v * 32767.).round() as i16
    };
    [pack(x, y), pack(y, x)]
}
