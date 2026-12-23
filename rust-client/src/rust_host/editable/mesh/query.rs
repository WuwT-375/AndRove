//! Surface queries use f64 intermediates on the f32 bind-pose positions.
//! All operations share the same quad split, including mesh-part collisions.
use super::*;
pub(super) mod spatial;
use spatial::Bounds;

pub(in crate::rust_host::editable) fn sub(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] - b[i])
}
pub(super) fn add(a: V, b: V) -> V {
    std::array::from_fn(|i| a[i] + b[i])
}
pub(super) fn mul(a: V, s: f64) -> V {
    a.map(|n| n * s)
}
pub(in crate::rust_host::editable) fn dot(a: V, b: V) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(in crate::rust_host::editable) fn cross(a: V, b: V) -> V {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn length2(a: V) -> f64 {
    dot(a, a)
}
pub(in crate::rust_host::editable) fn unit(a: V) -> V {
    let len = length2(a).sqrt();
    if len > 0. {
        mul(a, 1. / len)
    } else {
        [0.; 3]
    }
}
fn weighted(p: [V; 3], b: V) -> V {
    add(add(mul(p[0], b[0]), mul(p[1], b[1])), mul(p[2], b[2]))
}
fn ray([a, b, c]: [V; 3], start: V, dir: V) -> Option<(f64, V)> {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let p = cross(dir, ac);
    let det = dot(ab, p);
    if det.abs() <= 1e-14 * (length2(ab) * length2(p)).sqrt() {
        return None;
    }
    let s = sub(start, a);
    let u = dot(s, p) / det;
    let q = cross(s, ab);
    let v = dot(dir, q) / det;
    let t = dot(ac, q) / det;
    (u >= -1e-12 && v >= -1e-12 && u + v <= 1. + 1e-12 && (0.0..=1.).contains(&t))
        .then_some((t, [1. - u - v, u, v]))
}
fn closest(points: [V; 3], origin: V) -> (f64, V) {
    let [a, b, c] = points;
    let normal = cross(sub(b, a), sub(c, a));
    let n2 = length2(normal);
    if n2 > 0. {
        let rel = sub(origin, a);
        let u = dot(cross(rel, sub(c, a)), normal) / n2;
        let v = dot(cross(sub(b, a), rel), normal) / n2;
        if u >= 0. && v >= 0. && u + v <= 1. {
            let bary = [1. - u - v, u, v];
            let dist = dot(rel, normal);
            return (dist * dist / n2, bary);
        }
    }
    // Outside the triangle, or flat: clamp to each segment. A triangle
    // whose positions coincide is still a point, not a source of NaNs.
    let mut best = (f64::INFINITY, [0.; 3]);
    for i in 0..3 {
        let j = (i + 1) % 3;
        let d = sub(points[j], points[i]);
        let l = length2(d);
        let t = if l > 0. {
            (dot(sub(origin, points[i]), d) / l).clamp(0., 1.)
        } else {
            0.
        };
        let distance = length2(sub(origin, add(points[i], mul(d, t))));
        if distance < best.0 {
            let mut w = [0.; 3];
            w[i] = 1. - t;
            w[j] = t;
            best = (distance, w)
        }
    }
    best
}
impl Geometry {
    pub(super) fn aabb(&self) -> (V, V) {
        *self.bounds.get_or_init(|| {
            if self.vertices.is_empty() {
                return ([0.; 3], [0.; 3]);
            }
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for vertex in self.vertices.values() {
                for i in 0..3 {
                    lo[i] = lo[i].min(vertex.pos[i] as f64);
                    hi[i] = hi[i].max(vertex.pos[i] as f64);
                }
            }
            (mul(add(lo, hi), 0.5), sub(hi, lo))
        })
    }
    fn split(&self, face: &Face) -> [[usize; 3]; 2] {
        // Pick the shorter diagonal unless that would flip one half of a
        // concave quad. With equal lengths prefer the 0-2 diagonal.
        if face.len == 4 {
            let [a, b, c, d] = face.corners.map(|x| self.vertex_pos(x.0[VERT]));
            let ac = sub(c, a);
            let bd = sub(d, b);
            let fold_ac = dot(cross(sub(b, a), ac), cross(ac, sub(d, a))) <= 0.;
            let fold_bd = dot(cross(sub(c, b), bd), cross(bd, sub(a, b))) <= 0.;
            if (fold_ac && !fold_bd) || (fold_ac == fold_bd && length2(bd) < length2(ac)) {
                return [[1, 2, 3], [1, 3, 0]];
            }
        }
        [[0, 1, 2], [0, 2, 3]]
    }
    pub(super) fn triangles_of<'a>(
        &self,
        face: &'a Face,
    ) -> impl Iterator<Item = [Corner; 3]> + 'a {
        self.split(face)
            .into_iter()
            .take(face.len as usize - 2)
            .map(move |idx| idx.map(|i| face.corners[i]))
    }
    pub(super) fn auto_normal(&self, id: Id) -> Point {
        let normals = self.auto.get_or_init(|| {
            let mut sums: HashMap<Id, V> = HashMap::new();
            for f in self.faces.values() {
                let mut normal = [0.; 3];
                for corners in self.triangles_of(f) {
                    let [a, b, c] = corners.map(|c| self.vertex_pos(c.0[VERT]));
                    normal = add(normal, cross(sub(b, a), sub(c, a)));
                }
                for (i, c) in f.slice().iter().enumerate() {
                    let n = c.0[NORM];
                    if f.slice()[..i].iter().any(|c| c.0[NORM] == n) {
                        continue;
                    }
                    let value = sums.entry(n).or_default();
                    *value = add(*value, normal);
                }
            }
            sums.into_iter()
                .map(|(i, n)| (i, unit(n).map(|x| x as f32)))
                .collect()
        });
        normals.get(&id).copied().unwrap_or_default()
    }
    pub(super) fn surface_hit(&self, start: V, dir: Option<V>) -> Option<(Id, V, V, [Corner; 3])> {
        let mut best = (f64::INFINITY, Id::MAX);
        let mut hit = None;
        let mut check = |f, face: &Face| {
            for cs in self.triangles_of(face) {
                let ids = cs.map(|c| c.0[VERT]);
                let p = ids.map(|i| self.vertex_pos(i));
                let (dist, bary) = if let Some(dir) = dir {
                    let Some(ray) = ray(p, start, dir) else {
                        continue;
                    };
                    ray
                } else {
                    closest(p, start)
                };
                if (dist, f) < best {
                    best = (dist, f);
                    hit = Some((f, weighted(p, bary), bary, cs));
                }
            }
            best.0
        };
        let tree = self.face_index.get(self.faces.len(), || {
            self.faces
                .iter()
                .map(|(&id, face)| {
                    let mut bounds = Bounds::point(self.vertices[&face.corners[0].0[VERT]].pos);
                    for c in &face.slice()[1..] {
                        bounds.include(self.vertices[&c.0[VERT]].pos)
                    }
                    (id, bounds)
                })
                .collect()
        });
        if let Some(tree) = tree {
            tree.visit(start, dir, f64::INFINITY, |f| check(f, &self.faces[&f]));
        } else {
            for (&id, face) in &self.faces {
                check(id, face);
            }
        }
        hit
    }
    fn hit(&self, start: V, dir: Option<V>) -> MultiValue {
        let Some((face, p, bary, corners)) = self.surface_hit(start, dir) else {
            return MultiValue::from_vec(vec![Value::Nil]);
        };
        let [a, b, c] = corners.map(|c| c.0[VERT]);
        let num = |n: Id| Value::Number(n as f64);
        MultiValue::from_vec(vec![
            num(face),
            vector64(p),
            vector64(bary),
            num(a),
            num(b),
            num(c),
        ])
    }
    fn visit_points(&self, p: V, limit: f64, mut check: impl FnMut(Id, f64) -> f64) {
        let tree = self.vertex_index.get(self.vertices.len(), || {
            self.vertices
                .iter()
                .map(|(&id, v)| (id, Bounds::point(v.pos)))
                .collect()
        });
        if let Some(tree) = tree {
            tree.visit(p, None, limit, |id| {
                check(id, length2(sub(self.vertex_pos(id), p)))
            });
        } else {
            for (&id, v) in &self.vertices {
                check(id, length2(sub(v.pos.map(f64::from), p)));
            }
        }
    }
    fn triangulate(&mut self, core: &Core) -> Result<()> {
        let quads = self.triangles - self.faces.len();
        self.room(core, FACE_COST * quads, quads)?;
        if quads == 0 {
            return Ok(());
        }
        let old: Vec<_> = self
            .faces
            .iter()
            .filter_map(|(&id, f)| (f.len == 4).then_some(id))
            .collect();
        let removed: Vec<_> = old.iter().map(|id| self.faces[id]).collect();
        self.detach_many(&old);
        for (id, face) in old.into_iter().zip(removed) {
            let indices = self.split(&face);
            let second = self.allocate(FACE);
            for (new_id, [a, b, c]) in [id, second].into_iter().zip(indices) {
                let cs = face.corners;
                self.attach(
                    new_id,
                    Face {
                        corners: [cs[a], cs[b], cs[c], Corner::default()],
                        len: 3,
                    },
                );
            }
        }
        Ok(())
    }
}
pub(super) fn install<M: UserDataMethods<Mesh>>(m: &mut M) {
    m.add_method("GetSize", |_, m, ()| m.read(|g| Ok(vector64(g.aabb().1))));
    m.add_method("GetCenter", |_, m, ()| m.read(|g| Ok(vector64(g.aabb().0))));
    m.add_method("FindClosestPointOnSurface", |_, m, p: Value| {
        m.read(|g| Ok(g.hit(point(Some(&p))?.map(f64::from), None)))
    });
    m.add_method("RaycastLocal", |_, m, a: MultiValue| {
        m.read(|g| {
            Ok(g.hit(
                point(a.front())?.map(f64::from),
                Some(point(a.get(1))?.map(f64::from)),
            ))
        })
    });
    m.add_method("FindClosestVertex", |_, m, p: Value| {
        m.read(|g| {
            let p = point(Some(&p))?.map(f64::from);
            let mut closest = (f64::INFINITY, Id::MAX);
            g.visit_points(p, f64::INFINITY, |id, d| {
                if (d, id) < closest {
                    closest = (d, id)
                }
                closest.0
            });
            Ok((closest.1 != Id::MAX).then_some(closest.1))
        })
    });
    m.add_method("FindVerticesWithinSphere", |_, m, a: MultiValue| {
        m.read(|g| {
            let p = point(a.front())?.map(f64::from);
            let r = number(a.get(1))?;
            if r < 0. {
                return Err(err("Negative radius"));
            }
            let mut found = Vec::new();
            g.visit_points(p, r * r, |id, d| {
                if d <= r * r {
                    found.push(id);
                }
                r * r
            });
            found.sort_unstable();
            Ok(found)
        })
    });
    m.add_method("Triangulate", |_, m, ()| m.write(Geometry::triangulate));
    m.add_method("MergeVertices", |_, m, v: Value| {
        m.write(|g, _| g.merge(number(Some(&v))?))
    });
}

impl Geometry {
    /// Collapse coincident positions without merging corners: UV, normal and
    /// color seams survive. Bucket representatives are mutually separated by
    /// more than the tolerance, bounding the work for a dense cluster.
    pub(super) fn merge(&mut self, tolerance: f64) -> Result<BTreeMap<Id, Id>> {
        self.flexible()?;
        if tolerance < 0. || tolerance > f32::MAX as f64 {
            return Err(err("Invalid merge tolerance"));
        }
        let mut remap = BTreeMap::new();
        if tolerance == 0. {
            let mut exact = HashMap::new();
            for (&id, v) in &self.vertices {
                let key = v.pos.map(|p| if p == 0. { 0 } else { p.to_bits() });
                let to = *exact.entry(key).or_insert(id);
                if id != to {
                    remap.insert(id, to);
                }
            }
        } else {
            let mut cells: HashMap<[i64; 3], Vec<Id>> = HashMap::new();
            let r2 = tolerance * tolerance;
            for (&id, vertex) in &self.vertices {
                let p = vertex.pos.map(f64::from);
                let cell = p.map(|c| (c / tolerance).floor());
                // Large values with sub-ULP tolerances can only match the
                // same f32 coordinate. Encode them outside the grid interval.
                let key = cell.map(|x| {
                    if x.abs() < 1e16 {
                        x as i64
                    } else {
                        x.to_bits() as i64
                    }
                });
                let mut to = None;
                for x in -1..=1 {
                    for y in -1..=1 {
                        for z in -1..=1 {
                            let bucket = [key[0] + x, key[1] + y, key[2] + z];
                            if let Some(candidates) = cells.get(&bucket) {
                                for &other in candidates {
                                    if length2(sub(p, self.vertex_pos(other))) <= r2 {
                                        to = Some(to.map_or(other, |prev: Id| prev.min(other)));
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(keep) = to {
                    remap.insert(id, keep);
                } else {
                    cells.entry(key).or_default().push(id);
                }
            }
        }
        if remap.is_empty() {
            return Ok(remap);
        }
        self.vertices.retain(|id, v| {
            v.faces.clear();
            !remap.contains_key(id)
        });
        self.rig.prune(&self.vertices);
        self.triangles = 0;
        self.faces.retain(|id, face| {
            let mut len = 0;
            for mut c in face.corners.into_iter().take(face.len as usize) {
                if let Some(&mapped) = remap.get(&c.0[VERT]) {
                    c.0[VERT] = mapped;
                }
                if !face.corners[..len]
                    .iter()
                    .any(|prev| prev.0[VERT] == c.0[VERT])
                {
                    face.corners[len] = c;
                    len += 1;
                }
            }
            if len < 3 {
                return false;
            }
            face.len = len as u8;
            self.triangles += len - 2;
            for c in face.slice() {
                self.vertices.get_mut(&c.0[VERT]).unwrap().faces.push(*id)
            }
            true
        });
        self.changed();
        self.topology_changed();
        Ok(remap)
    }
}
