use crate::render_assets::DecodedMesh;
use serde_json::Value as Json;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReferenceOperation {
    pub vertices: Vec<u32>,
    pub face: u32,
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PublishSkinning {
    pub bindings: Vec<[u8; 10]>,
    pub parameters: Vec<[u8; 4]>,
}

struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let end = self.position.checked_add(count)?;
        let bytes = self.bytes.get(self.position..end)?;
        self.position = end;
        Some(bytes)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(*self.take(1)?.first()?)
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
}

fn count(value: u32, size: usize) -> Option<usize> {
    (value as usize).checked_mul(size)
}

pub(crate) fn binary_value(value: &Json) -> Option<Vec<u8>> {
    if let Some(text) = value.as_str() {
        return Some(text.as_bytes().to_vec());
    }
    let hex = value.get("$bytes_hex")?.as_str()?;
    if hex.len() % 2 != 0 || hex.len() > 32 * 1024 * 1024 {
        return None;
    }
    let digit = |byte| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    };
    hex.as_bytes().chunks_exact(2)
        .map(|pair| Some((digit(pair[0])? << 4) | digit(pair[1])?))
        .collect()
}

pub(crate) fn parse_publish_skinning(bytes: &[u8]) -> Option<PublishSkinning> {
    let mut reader = Reader { bytes, position: 0 };
    let version = reader.u8()?;
    let cage_vertices = reader.u32()?;
    let face_count = reader.u32()?;
    let index_count = reader.u32()?;
    let cluster_count = if version >= 18 { reader.u32()? } else { 0 };
    let (binding_count, parameter_count, has_skinning) = if version == 21 {
        (reader.u32()?, reader.u32()?, reader.u32()? == 1)
    } else {
        return None;
    };
    reader.take(count(cage_vertices.div_ceil(8), 1)?)?;
    reader.take(count(face_count, 4)?)?;
    reader.take(count(index_count, 2)?)?;
    reader.take(count(face_count, 2)?)?;
    reader.take(count(cluster_count, 24)?)?;
    reader.take(count(cluster_count, 4)?)?;
    if !has_skinning {
        return (binding_count == 0 && parameter_count == 0)
            .then_some(PublishSkinning { bindings: Vec::new(), parameters: Vec::new() });
    }
    let bindings = reader.take(count(binding_count, 12)?)?;
    let parameters = reader.take(count(parameter_count, 4)?)?;
    reader.take(32)?;
    let bindings = bindings.chunks_exact(12).map(|record| {
        if record[1] & 0x80 != 0
            || record[5] & 0x80 != 0
            || record[9] > 7
            || record[10] != 0
            || record[11] != 0
        {
            return None;
        }
        Some(<[u8; 10]>::try_from(&record[..10]).ok()?)
    }).collect::<Option<Vec<_>>>()?;
    let parameters = parameters.chunks_exact(4)
        .map(|record| <[u8; 4]>::try_from(record).ok())
        .collect::<Option<Vec<_>>>()?;
    Some(PublishSkinning { bindings, parameters })
}

fn point(mesh: &DecodedMesh, index: u32) -> [f64; 3] {
    let index = index as usize * 3;
    [mesh.positions[index], mesh.positions[index + 1], mesh.positions[index + 2]]
}

fn subtract(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn barycentric(point: [f64; 3], a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> [f64; 3] {
    let ab = subtract(b, a);
    let ac = subtract(c, a);
    if dot(ab, ab) == 0.0 && dot(ac, ac) == 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let ap = subtract(point, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let bp = subtract(point, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return [0.0, 1.0, 0.0];
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return [1.0 - v, v, 0.0];
    }
    let cp = subtract(point, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return [0.0, 0.0, 1.0];
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return [1.0 - w, 0.0, w];
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return [0.0, 1.0 - w, w];
    }
    let denominator = 1.0 / (va + vb + vc);
    let v = vb * denominator;
    let w = vc * denominator;
    [1.0 - v - w, v, w]
}

fn quantized(weights: [f64; 3]) -> [u8; 2] {
    let mut first = (weights[0] * 255.0).round() as i32;
    let mut second = (weights[1] * 255.0).round() as i32;
    if first + second > 255 {
        if first as f64 - weights[0] * 255.0 >= second as f64 - weights[1] * 255.0 {
            first -= 1;
        } else {
            second -= 1;
        }
    }
    [first.clamp(0, 255) as u8, second.clamp(0, 255) as u8]
}

fn deform_mesh(render: &DecodedMesh, reference: &DecodedMesh, bake: &PublishSkinning) -> DecodedMesh {
    let mut deformed = render.clone();
    for (index, record) in bake.bindings.iter().enumerate() {
        if index * 3 + 2 >= deformed.positions.len() {
            continue;
        }
        let mut targets = Vec::new();
        for (offset, flag, weight_offset) in [(0, 1, 2), (4, 2, 6)] {
            if record[9] & flag == 0 {
                continue;
            }
            let face = u16::from_le_bytes([record[offset], record[offset + 1]]) as usize;
            let Some(triangle) = reference.indices.chunks_exact(3).nth(face) else { continue };
            let first = record[weight_offset] as f64 / 255.0;
            let second = record[weight_offset + 1] as f64 / 255.0;
            let third = (1.0 - first - second).max(0.0);
            let (a, b, c) = (point(reference, triangle[0]), point(reference, triangle[1]), point(reference, triangle[2]));
            targets.push([
                a[0] * first + b[0] * second + c[0] * third,
                a[1] * first + b[1] * second + c[1] * third,
                a[2] * first + b[2] * second + c[2] * third,
            ]);
        }
        if targets.is_empty() {
            continue;
        }
        for component in 0..3 {
            deformed.positions[index * 3 + component] = targets.iter().map(|target| target[component]).sum::<f64>() / targets.len() as f64;
        }
    }
    deformed
}

pub(crate) fn apply_operations(
    render: &DecodedMesh,
    reference: &DecodedMesh,
    bake: &mut PublishSkinning,
    operations: &[ReferenceOperation],
) -> Result<DecodedMesh, String> {
    let vertex_count = render.positions.len() / 3;
    for operation in operations {
        if operation.face > u16::MAX as u32 {
            return Err(format!("ReferenceFaceIndex {} exceeds the bake's face ID range", operation.face));
        }
        let face = operation.face as usize;
        let triangle = reference.indices.chunks_exact(3).nth(face)
            .ok_or_else(|| format!("ReferenceFaceIndex {} is past the reference mesh's faces", operation.face))?;
        let a = point(reference, triangle[0]);
        let b = point(reference, triangle[1]);
        let c = point(reference, triangle[2]);
        for vertex in &operation.vertices {
            let index = *vertex as usize;
            let Some(record) = bake.bindings.get_mut(index) else {
                return Err(format!("VertexIndices has {vertex}, past the bake's {} records", bake.bindings.len()));
            };
            if index >= vertex_count {
                return Err(format!("VertexIndices has {vertex}, past the render mesh's {vertex_count} vertices"));
            }
            if operation.weight <= 0.0 {
                continue;
            }
            let weights = quantized(barycentric(point(render, *vertex), a, b, c));
            let second = u16::from_le_bytes([record[4], record[5]]) == operation.face as u16 && record[9] & 2 != 0;
            if second {
                let previous = [record[6] as f64 / 255.0, record[7] as f64 / 255.0];
                let blend = operation.weight.clamp(0.0, 1.0) as f64;
                let target = [weights[0] as f64 / 255.0, weights[1] as f64 / 255.0];
                let blended = [
                    previous[0] * (1.0 - blend) + target[0] * blend,
                    previous[1] * (1.0 - blend) + target[1] * blend,
                ];
                let blended = quantized([blended[0], blended[1], (1.0 - blended[0] - blended[1]).max(0.0)]);
                record[6..8].copy_from_slice(&blended);
                continue;
            }
            if record[9] & 2 == 0 || operation.weight >= 0.5 {
                record[4..6].copy_from_slice(&(operation.face as u16).to_le_bytes());
                record[6..8].copy_from_slice(&weights);
                record[9] |= 2;
            }
        }
    }
    Ok(deform_mesh(render, reference, bake))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[cfg(test)]
    pub(crate) fn fixture() -> Vec<u8> {
        let mut bytes = vec![21];
        for value in [1u32; 7] {
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.push(1);
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&0u16.to_le_bytes());
        bytes.extend_from_slice(&[0; 24]);
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&[1, 0, 2, 3, 4, 0, 5, 6, 7, 0, 0, 0]);
        bytes.extend_from_slice(&[8, 9, 10, 11]);
        bytes.extend_from_slice(&[0; 32]);
        bytes
    }

    #[test]
    fn reads_version_21_publish_skinning_records() {
        let parsed = parse_publish_skinning(&fixture()).unwrap();
        assert_eq!(parsed.bindings, vec![[1, 0, 2, 3, 4, 0, 5, 6, 7, 0]]);
        assert_eq!(parsed.parameters, vec![[8, 9, 10, 11]]);
    }

    #[test]
    fn rejects_missing_invalid_or_unsupported_skinning_data() {
        assert_eq!(parse_publish_skinning(&fixture()[..fixture().len() - 1]), None);
        for index in [1, 5, 9, 10, 11] {
            let mut bytes = fixture();
            let record = 29 + 1 + 4 + 2 + 2 + 24 + 4;
            bytes[record + index] = if index == 9 { 8 } else { 0x80 };
            assert_eq!(parse_publish_skinning(&bytes), None, "invalid record byte {index}");
        }
        let mut older = fixture();
        older[0] = 18;
        assert_eq!(parse_publish_skinning(&older), None);
        assert_eq!(parse_publish_skinning(&[]), None);
        assert_eq!(binary_value(&serde_json::json!("raw\u{0}bytes")), Some(b"raw\0bytes".to_vec()));
        assert_eq!(binary_value(&serde_json::json!({"$bytes_hex":"00ff10"})), Some(vec![0, 255, 16]));
        assert_eq!(binary_value(&serde_json::json!({"$bytes_hex":"0"})), None);
    }

    #[test]
    fn reference_binding_updates_real_bake_records() {
        let mesh = DecodedMesh {
            positions: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0].into_boxed_slice(),
            normals: Vec::new().into_boxed_slice(),
            uv: Vec::new().into_boxed_slice(),
            indices: vec![0, 1, 2, 0, 2, 3].into_boxed_slice(),
            version: "version 4.00".into(),
            skinned: false,
            bones: Vec::new().into_boxed_slice(),
            influences: Vec::new().into_boxed_slice(),
        };
        let mut bake = PublishSkinning { bindings: vec![[0; 10]; 3], parameters: Vec::new() };
        let deformed = apply_operations(&mesh, &mesh, &mut bake, &[ReferenceOperation { vertices: vec![0, 1, 2], face: 0, weight: 1.0 }]).unwrap();
        assert_eq!(deformed.positions.as_ref(), &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0]);
        assert_eq!(bake.bindings[0][6..8], [255, 0]);
        assert_eq!(bake.bindings[1][6..8], [0, 255]);
        assert_eq!(bake.bindings[2][6..8], [0, 0]);
        assert!(bake.bindings.iter().all(|record| record[9] == 2));
        apply_operations(&mesh, &mesh, &mut bake, &[ReferenceOperation { vertices: vec![0], face: 1, weight: 1.0 }]).unwrap();
        assert_eq!(bake.bindings[0][4..6], [1, 0]);
        assert_eq!(bake.bindings[0][9], 2);
        let second = bake.clone();
        apply_operations(&mesh, &mesh, &mut bake, &[ReferenceOperation { vertices: vec![0], face: 1, weight: 1.0 }]).unwrap();
        assert_eq!(bake, second);
        apply_operations(&mesh, &mesh, &mut bake, &[ReferenceOperation { vertices: vec![0], face: 0, weight: 0.25 }]).unwrap();
        assert_eq!(bake.bindings[0][4..6], [1, 0]);
        assert_eq!(bake.bindings[0][9], 2);
        let before = bake.clone();
        apply_operations(&mesh, &mesh, &mut bake, &[ReferenceOperation { vertices: vec![0], face: 0, weight: 0.0 }]).unwrap();
        assert_eq!(bake, before);
        assert!(apply_operations(&mesh, &mesh, &mut bake, &[ReferenceOperation { vertices: vec![0], face: 2, weight: 1.0 }]).is_err());
        assert!(apply_operations(&mesh, &mesh, &mut bake, &[ReferenceOperation { vertices: vec![3], face: 0, weight: 1.0 }]).is_err());
    }
}
