//! Occupied-volume queries and generalized part sweeps. No scene-wide mesh
//! cache: retain the source and one candidate, with a shared work budget.
use super::*;
use std::collections::{HashMap, HashSet};

type V3 = [f64; 3];
const CONTACT_EPS: f64 = 1e-8;
/// How far apart two shapes may still read when the sweep can no longer
/// advance and their support gap says they touch.
pub(super) const STALL_CONTACT_EPS: f64 = 1e-6;
/// Roblox (measured on a server): a block-shaped cast (Blockcast, or Shapecast
/// with a block part) treats a part it starts within ~0.000347 studs of as
/// initially touching and ignores it; 0.000345 is ignored, 0.00035 is hit,
/// whatever the sizes or the direction. A sphere cast has no such margin.
const BOX_CAST_START_TOUCH: f64 = 3.475e-4;
const WORK_LIMIT: usize = 1_000_000;
const MAX_SIDE: f64 = 512.0;
const MAX_SWEEP: f64 = 1024.0;

pub(in crate::rust_host) fn checked_triangle(vertices: &[V3], face: &Json, scale: V3) -> mlua::Result<[usize; 3]> {
    let ids = face.as_array().filter(|v| v.len() == 3)
        .ok_or_else(|| err("collision triangle requires three indices"))?;
    let mut indices = [0; 3];
    for i in 0..3 {
        indices[i] = ids[i].as_u64()
            .filter(|v| *v < vertices.len() as u64)
            .ok_or_else(|| err("collision triangle index out of range"))? as usize;
    }
    let [a, b, c] = indices.map(|i| [0, 1, 2].map(|j| vertices[i][j] * scale[j]));
    let ab = sub3(b, a);
    let ac = sub3(c, a);
    let area = length3(cross(ab, ac));
    // Uniform resizing changes area quadratically but not the angle
    // between edges. Reject collapsed edges and collinear vertices.
    if !area.is_finite() || area <= 16. * f64::EPSILON * length3(ab) * length3(ac) {
        return Err(err("decoded mesh has a degenerate triangle"));
    }
    Ok(indices)
}

fn charge(work: &mut usize, n: usize) -> mlua::Result<()> {
    *work = work.saturating_add(n);
    if *work > WORK_LIMIT {
        return Err(err("spatial query geometry work limit exceeded"));
    }
    Ok(())
}

pub(super) fn validate_root_in_world(
    world: &world::World,
    root: &str,
    label: &str,
) -> mlua::Result<()> {
    let valid = world.nodes.live_class_name(root).is_some_and(|c| {
        c == "Workspace"
            || c == "WorldModel"
            || world::class_chain(c)
                .iter()
                .any(|base| base == "Workspace" || base == "WorldModel")
    });
    if !valid {
        return Err(err(format!("{label} requires a live WorldRoot")));
    }
    Ok(())
}

pub(super) fn validate_root(ctx: &WorldRef, root: &str, label: &str) -> mlua::Result<()> {
    validate_root_in_world(&ctx.borrow(), root, label)
}

fn source_id(ctx: &WorldRef, value: &Value) -> mlua::Result<String> {
    // Roblox's message (checked) for nil or anything that is no BasePart.
    const NOT_PART: &str = "Part parameter must be BasePart";
    let id = world::instance_id(value)
        .filter(|_| world::instance_belongs_to(value, ctx))
        .ok_or_else(|| err(NOT_PART))?;
    if !world::is_a(ctx, &id, "BasePart") {
        return Err(err(NOT_PART));
    }
    let valid = {
        let w = ctx.borrow();
        w.nodes.is_live(&id)
            && w.nodes
                .class_name(&id)
                .is_some_and(|c| !matches!(part_class_info(c), PartClass::NotPart | PartClass::Terrain))
    };
    if !valid {
        return Err(err(
            "query source must be a live BasePart without Terrain geometry",
        ));
    }
    Ok(id)
}

#[derive(Clone, Copy)]
struct Bounds {
    low: V3,
    high: V3,
}
impl Bounds {
    // Compare each face against the opposite body's full footprint.
    // A side face inside the footprint may itself have zero width.
    fn grazes_side(self, other: Self) -> bool {
        [0,2].into_iter().any(|k| self.high[k] <= other.low[k]+CONTACT_EPS
            || other.high[k] <= self.low[k]+CONTACT_EPS)
    }

    // A zero-distance simplex has no reliable normal. An interval boundary
    // can still certify a supporting plane. Ignore that pair only when the
    // motion bound rules out approach for the entire remaining sweep.
    fn stays_separated(self, other: Self, travel: Option<&dyn Fn(f64,V3)->f64>,
        moving: Piece<'_>, fixed: Piece<'_>, rotation: [f64;9]) -> bool {
        let Some(budget) = travel else { return false };
        for i in 0..3 {
            let mut axis = [0.;3];
            axis[i] = if self.low[i] >= other.high[i] && self.high[i] > other.low[i] {
                1.
            } else if self.high[i] <= other.low[i] && self.low[i] < other.high[i] {
                -1.
            } else {
                continue;
            };
            if budget(0.,axis) == f64::INFINITY { return true; }
        }
        // On ramps the world intervals overlap. Try the posed body's
        // axes (also available for faceless hulls) and triangle/shape
        // normals, verifying each against the actual pair of supports.
        let (a,na) = piece_normals(moving);
        let (b,nb) = piece_normals(fixed);
        let pose_axes = (0..3).filter(|_| matches!(moving, Piece::Hull(_)))
            .map(|i| [rotation[i],rotation[i+3],rotation[i+6]]);
        for n in a[..na].iter().chain(&b[..nb]).copied().chain(pose_axes) {
            for axis in [n,scale3(n,-1.)] {
                if budget(0.,axis) != f64::INFINITY { continue; }
                let low = moving.support(scale3(axis,-1.));
                let delta = sub3(low,fixed.support(axis));
                // Separately authored mesh poses round to float coordinates.
                // Allow a bounded projected rounding error at a sliding seam,
                // never for a pair moving into the support.
                let tolerance = if matches!((moving,fixed),(Piece::Triangle(_),Piece::Triangle(_))) {
                    let magnitude = dot3(axis.map(f64::abs),low.map(f64::abs));
                    // In a relative frame the origin may be near zero even
                    // though both world poses were rounded before subtraction.
                    (magnitude*f32::EPSILON as f64).clamp(STALL_CONTACT_EPS,2e-5)
                } else if matches!((moving,fixed),(Piece::Primitive(_),Piece::Triangle(_))) {
                    STALL_CONTACT_EPS
                } else { 1e-12 };
                if dot3(axis,delta) < -tolerance { continue; }
                // Coplanar sheets support either sign. Only skip them when
                // neither side can close, as with a box sliding on a floor.
                let opposite = sub3(moving.support(axis),fixed.support(scale3(axis,-1.)));
                if dot3(axis,opposite) > tolerance || budget(0.,scale3(axis,-1.)) == f64::INFINITY {
                    return true;
                }
            }
        }
        false
    }

    fn from_support(support: impl Fn(V3) -> V3) -> Self {
        let mut result = Self {
            low: [0.; 3],
            high: [0.; 3],
        };
        for axis in 0..3 {
            let mut v = [0.; 3];
            v[axis] = 1.;
            result.high[axis] = support(v)[axis];
            result.low[axis] = support(scale3(v, -1.))[axis];
        }
        result
    }
    #[inline]
    fn to_aabb(self, margin: f64) -> WorldAabb {
        WorldAabb {
            low: [
                self.low[0] - margin,
                self.low[1] - margin,
                self.low[2] - margin,
            ],
            high: [
                self.high[0] + margin,
                self.high[1] + margin,
                self.high[2] + margin,
            ],
        }
    }
    #[inline]
    fn overlaps(self, other: Self, margin: f64) -> bool {
        (0..3)
            .all(|i| self.low[i] <= other.high[i] + margin && other.low[i] <= self.high[i] + margin)
    }
    #[inline]
    fn contains(self, p: V3, margin: f64) -> bool {
        (0..3).all(|i| p[i] >= self.low[i] - margin && p[i] <= self.high[i] + margin)
    }
    #[inline]
    fn swept_to(
        self,
        center: V3,
        direction: V3,
        full_length: f64,
        limit: f64,
        gradient: f64,
        margin: f64,
    ) -> Self {
        let end_scale = if full_length > 0. {
            1. + gradient * (limit / full_length)
        } else {
            1.
        };
        let mut result = self;
        for i in 0..3 {
            let lo = center[i] + direction[i] * limit + (self.low[i] - center[i]) * end_scale;
            let hi = center[i] + direction[i] * limit + (self.high[i] - center[i]) * end_scale;
            result.low[i] = self.low[i].min(lo) - margin;
            result.high[i] = self.high[i].max(hi) + margin;
        }
        result
    }
}

struct Primitive {
    frame: CFrameValue,
    half: V3,
    kind: i64,
}
struct Mesh {
    vertices: Vec<V3>,
    // Posing a mesh changes vertices, never triangle connectivity.
    faces: std::sync::Arc<Vec<[usize; 3]>>,
    closed: bool,
    welded_shell: bool,
}
enum Geometry {
    Primitive(Primitive),
    Mesh(Mesh),
    /// Convex hulls in world space (a MeshPart's or union's decoded
    /// PhysicalConfigData); each is solid.
    Hulls(Vec<Vec<V3>>),
}
struct Body {
    geometry: Geometry,
    center: V3,
    bounds: Bounds,
}

#[derive(Clone, Copy)]
enum Piece<'a> {
    Primitive(&'a Primitive),
    Triangle([V3; 3]),
    Hull(&'a [V3]),
}
impl Piece<'_> {
    // Vertical movement leaves the XZ projection unchanged. Test diagonal
    // triangle edges too: a touching corner can be deep inside both AABBs.
    // Use the opposite solid's bounds for individual shell faces, since
    // a vertical face has no projected area even during real penetration.
    fn grazes_projected_edge(self, other: Self, body: &Body, work: &mut usize) -> bool {
        let Self::Triangle(v) = self else { return false };
        for i in 0..3 {
            let edge = sub3(v[(i+1)%3],v[i]);
            if edge[0] == 0. || edge[2] == 0. { continue; }
            let axis = [edge[2],0.,-edge[0]];
            // Posed Vector3 coordinates have already rounded to f32.
            let tolerance = 4.*CONTACT_EPS * edge[0].hypot(edge[2]);
            let opposite = dot3(axis,sub3(v[(i+2)%3],v[i]));
            for sign in [-1.,1.] {
                if sign*opposite > tolerance { continue; }
                let toward = scale3(axis,-sign);
                let outside = |p| dot3(toward,sub3(p,v[i])) <= tolerance;
                if let Self::Triangle(_) = other {
                    let bounds = body.bounds;
                    if outside(std::array::from_fn(|k|
                        if toward[k] > 0. { bounds.high[k] } else { bounds.low[k] })) { return true; }
                    // An AABB corner can protrude past a rotated side.
                    // Only scan the full shell when the candidate face
                    // itself cannot establish penetration.
                    if outside(other.support(toward)) {
                        if let Geometry::Mesh(m) = &body.geometry {
                            if m.vertices.len() <= WORK_LIMIT.saturating_sub(*work)/2 {
                                *work += m.vertices.len();
                                if m.vertices.iter().copied().all(outside) { return true; }
                            }
                        }
                    }
                } else if outside(other.support(toward)) { return true; }
            }
        }
        false
    }

    fn support(self, axis: V3) -> V3 {
        match self {
            Self::Primitive(p) => primitive_world_support(&p.frame, p.half, p.kind, axis),
            Self::Triangle(v) => *v
                .iter()
                .max_by(|a, b| dot3(**a, axis).total_cmp(&dot3(**b, axis)))
                .unwrap(),
            Self::Hull(v) => *v
                .iter()
                .max_by(|a, b| dot3(**a, axis).total_cmp(&dot3(**b, axis)))
                .unwrap(),
        }
    }
    fn bounds(self) -> Bounds {
        match self {
            Self::Triangle(v) => vertex_bounds(&v),
            Self::Hull(v) => vertex_bounds(v),
            Self::Primitive(_) => Bounds::from_support(|v| self.support(v)),
        }
    }
}

fn finite_frame(value: &Json) -> mlua::Result<CFrameValue> {
    finite_position(read_frame(value)?)
}

fn finite_position(frame: CFrameValue) -> mlua::Result<CFrameValue> {
    if frame.position.iter().any(|v| v.abs() > f32::MAX as f64) {
        return Err(err(
            "spatial query CFrame must fit finite Vector3 coordinates",
        ));
    }
    Ok(frame)
}

pub(super) fn finite_cframe_arg(lua: &Lua, value: &Value) -> mlua::Result<CFrameValue> {
    let Value::UserData(ud) = value else {
        return Err(err("CFrame expected"));
    };
    let Ok(cf) = crate::rust_host::cframe::userdata_value(ud) else {
        return Err(err("CFrame expected"));
    };
    if cf.rotation_known {
        if !cf.position.iter().all(|v| v.is_finite()) {
            return Err(err("ray query needs a rigid part rotation"));
        }
        validate_rotation(&cf.rotation)?;
        if cf.position.iter().any(|v| v.abs() > f32::MAX as f64) {
            return Err(err(
                "spatial query CFrame must fit finite Vector3 coordinates",
            ));
        }
        return Ok(CFrameValue::new(cf.position, super::orthonormal_rotation(cf.rotation)));
    }
    drop(cf);
    finite_frame(&values::to_json(lua, value)?)
}

impl Body {
    fn inset_placement_sides(&mut self) {
        let bounds = self.bounds;
        let inset = |p: &mut V3| {
            for k in [0,2] {
                let extent = bounds.high[k]-bounds.low[k];
                if extent > 0. {
                    let center = bounds.low[k]+extent*0.5;
                    p[k] += (center-p[k])*(16.*CONTACT_EPS/extent).min(1.);
                }
            }
        };
        match &mut self.geometry {
            Geometry::Mesh(m) => m.vertices.iter_mut().for_each(inset),
            Geometry::Hulls(h) => h.iter_mut().flatten().for_each(inset),
            Geometry::Primitive(_) => return,
        }
        inset(&mut self.bounds.low);
        inset(&mut self.bounds.high);
    }

    // Touching solids can share an edge without leaving an open boundary.
    // Enable their interiors only on local bodies used for volume tests.
    fn use_welded_volume(&mut self) {
        if let Geometry::Mesh(mesh) = &mut self.geometry {
            mesh.closed |= mesh.welded_shell;
        }
    }

    fn primitive(frame: CFrameValue, half: V3, kind: i64) -> Self {
        let half = collision_half(half, kind);
        let center = frame.position;
        let is_id = frame.rotation == IDENTITY_ROT;
        let primitive = Primitive { frame, half, kind };
        let bounds = if kind == 1 || (kind == 0 && is_id) {
            let ext = obb_world_extents(&primitive.frame.rotation, half, is_id);
            Bounds {
                low: sub3(center, ext),
                high: add3(center, ext),
            }
        } else {
            Piece::Primitive(&primitive).bounds()
        };
        Self {
            center,
            bounds,
            geometry: Geometry::Primitive(primitive),
        }
    }
    #[inline]
    fn from_part_pose(pose: PartPose) -> Self {
        let center = pose.pos;
        let half = collision_half(pose.half(), pose.shape);
        let primitive = Primitive {
            frame: pose.cframe(),
            half,
            kind: pose.shape,
        };
        let bounds = if pose.shape == 0 {
            Bounds {
                low: sub3(center, half),
                high: add3(center, half),
            }
        } else if pose.shape == 1 {
            Bounds {
                low: sub3(center, pose.ext),
                high: add3(center, pose.ext),
            }
        } else {
            Piece::Primitive(&primitive).bounds()
        };
        Self {
            center,
            bounds,
            geometry: Geometry::Primitive(primitive),
        }
    }
    // A missing field on received geometry is not an explicit Box request.
    // Keep the decoded pieces unless the part requests a different shape.
    fn fidelity(ctx: &WorldRef, id: &str) -> Option<i64> {
        let world = ctx.borrow();
        let n = world.nodes.get(id)?;
        let v = n.local_overrides.get("CollisionFidelity")
            .or_else(|| received_joint_field(n, "CollisionFidelity"))
            .or_else(|| n.properties.get("CollisionFidelity"))?;
        crate::physical_config::fidelity(v)
    }

    fn load(
        ctx: &WorldRef,
        id: &str,
        pose: Option<CFrameValue>,
        size: Option<V3>,
        work: &mut usize,
    ) -> mlua::Result<Self> {
        charge(work, 1)?;
        let frame = finite_position(current_part_frame(&ctx.borrow(), id, true)?)?;
        let original_size = point(&world::get_property(ctx, id, "Size")?)?;
        let actual_frame = pose.unwrap_or_else(|| frame.clone());
        let actual_size = size.unwrap_or(original_size);
        if world::is_a(ctx, id, "TriangleMeshPart") {
            let fidelity = Self::fidelity(ctx, id);
            if fidelity == Some(2) {
                return Ok(Self::primitive(actual_frame, scale3(actual_size, 0.5), 1));
            }
            let Ok(data) = world::get_property(ctx, id, "CollisionGeometry") else {
                // What a client receives: the hulls in PhysicalConfigData, or
                // the part's box when they are missing or do not decode.
                // Roblox answers GetPartsInPart(union) from its geometry
                // (checked on a server, 6 Dec 2026: a part inside the union's
                // box but outside its shape is not returned).
                let hulls = world::get_property(ctx, id, "PhysicalConfigData")
                    .ok()
                    .and_then(|v| crate::physical_config::collision_hulls(&v, fidelity));
                let Some(hulls) = hulls else {
                    return Ok(Self::primitive(actual_frame, scale3(actual_size, 0.5), 1));
                };
                let r = actual_frame.rotation;
                let world_hulls: Vec<Vec<V3>> = hulls
                    .scaled_to(actual_size)
                    .into_iter()
                    .map(|hull| {
                        hull.into_iter()
                            .map(|p| {
                                [0, 1, 2].map(|i| {
                                    actual_frame.position[i]
                                        + r[i * 3] * p[0]
                                        + r[i * 3 + 1] * p[1]
                                        + r[i * 3 + 2] * p[2]
                                })
                            })
                            .collect()
                    })
                    .collect();
                charge(work, world_hulls.iter().map(Vec::len).sum())?;
                return Ok(Self {
                    center: actual_frame.position,
                    bounds: vertex_bounds(world_hulls.iter().flatten()),
                    geometry: Geometry::Hulls(world_hulls),
                });
            };
            if data.get("kind").and_then(Json::as_str) != Some("triangle_mesh") {
                return Err(err(
                    "spatial query requires decoded triangle_mesh collision geometry",
                ));
            }
            let raw = data
                .get("vertices")
                .and_then(Json::as_array)
                .filter(|v| !v.is_empty() && v.len() <= 65_536)
                .ok_or_else(|| err("decoded collision mesh vertex count is invalid"))?;
            charge(work, raw.len())?;
            let (points, scale) = mesh_source_points(
                ctx, id, raw, data["local_scaled"] == true, &frame, original_size, actual_size,
            )?;
            let mut body = Self::mesh(points, &data, actual_frame.position, work)?;
            let Geometry::Mesh(mesh) = &mut body.geometry else {
                unreachable!()
            };
            for p in &mut mesh.vertices {
                let mut local = *p;
                for i in 0..3 {
                    local[i] *= scale[i];
                }
                *p = add3(
                    actual_frame.position,
                    [
                        dot3(
                            [
                                actual_frame.rotation[0],
                                actual_frame.rotation[1],
                                actual_frame.rotation[2],
                            ],
                            local,
                        ),
                        dot3(
                            [
                                actual_frame.rotation[3],
                                actual_frame.rotation[4],
                                actual_frame.rotation[5],
                            ],
                            local,
                        ),
                        dot3(
                            [
                                actual_frame.rotation[6],
                                actual_frame.rotation[7],
                                actual_frame.rotation[8],
                            ],
                            local,
                        ),
                    ],
                );
                if p.iter()
                    .any(|n| !n.is_finite() || n.abs() > f32::MAX as f64)
                {
                    return Err(err("mesh override exceeds finite Vector3 coordinates"));
                }
            }
            // Overrides may flatten a valid mesh to a plane, line or point.
            // Validate the receipt before transforming it, then retain these
            // collapsed convex pieces without pretending they enclose volume.
            if actual_size.contains(&0.) {
                mesh.closed = false;
                mesh.welded_shell = false;
            }
            body.bounds = vertex_bounds(&mesh.vertices);
            if fidelity == Some(1) {
                body.geometry = Geometry::Hulls(vec![std::mem::take(&mut mesh.vertices)]);
            }
            Ok(body)
        } else {
            let class = ctx
                .borrow()
                .nodes
                .class_name(id)
                .map(str::to_owned)
                .unwrap_or_default();
            let kind = match part_class_info(&class) {
                PartClass::Part => read_part_shape_fast(&ctx.borrow(), id, PartClass::Part, ShapeMode::Strict)
                    .ok_or_else(|| err("unsupported primitive Shape"))?,
                PartClass::Primitive(kind) => kind,
                _ => {
                    return Err(err(format!(
                        "collision geometry is unavailable for {class}"
                    )))
                }
            };
            if !(0..=5).contains(&kind) {
                return Err(err("unsupported primitive Shape"));
            }
            Ok(Self::primitive(
                actual_frame,
                scale3(actual_size, 0.5),
                kind,
            ))
        }
    }
    /// A part being tested against (not the query's own part). Roblox never
    /// fails a query because of a nearby part, so a MeshPart whose collision
    /// mesh Rove has not decoded (or an unknown part class) answers as its
    /// oriented bounding box instead of failing the whole query.
    fn load_candidate(
        ctx: &WorldRef,
        id: &str,
        pose: Option<CFrameValue>,
        size: Option<V3>,
        work: &mut usize,
    ) -> mlua::Result<Self> {
        match Self::load(ctx, id, pose.clone(), size, work) {
            Err(e) if e.to_string().contains("collision geometry is unavailable") => {
                let frame = finite_position(current_part_frame(&ctx.borrow(), id, true)?)?;
                let actual_frame = pose.unwrap_or(frame);
                let actual_size = match size {
                    Some(s) => s,
                    None => point(&world::get_property(ctx, id, "Size")?)?,
                };
                Ok(Self::primitive(actual_frame, scale3(actual_size, 0.5), 1))
            }
            other => other,
        }
    }
    fn terrain_mesh(ctx: &WorldRef, id: &str, data: &Json, work: &mut usize) -> mlua::Result<Self> {
        let raw = data.get("vertices").and_then(Json::as_array)
            .filter(|v| !v.is_empty() && v.len() <= 65_536)
            .ok_or_else(|| err("Terrain vertex count is invalid"))?;
        charge(work, raw.len())?;
        let vertices = mesh_world_points(ctx, id, raw, data["local_scaled"] == true)?;
        Self::mesh(vertices, data, [0.; 3], work)
    }

    fn mesh(vertices: Vec<V3>, data: &Json, center: V3, work: &mut usize) -> mlua::Result<Self> {
        let raw = data
            .get("triangles")
            .and_then(Json::as_array)
            .filter(|v| !v.is_empty() && v.len() <= 131_072)
            .ok_or_else(|| err("decoded collision mesh triangle count is invalid"))?;
        charge(work, raw.len() * 3)?;
        let key = |v: V3| v.map(|x| if x == 0. { 0 } else { x.to_bits() });
        let mut edges: HashMap<([u64; 3], [u64; 3]), usize> = HashMap::new();
        let mut faces = Vec::with_capacity(raw.len());
        let mut used = vec![false; vertices.len()];
        let mut welded = false;
        for face in raw {
            let indices = checked_triangle(&vertices, face, [1.; 3])?;
            for i in 0..3 {
                used[indices[i]] = true;
                let a = key(vertices[indices[i]]);
                let b = key(vertices[indices[(i + 1) % 3]]);
                let count = edges
                    .entry(if a < b { (a, b) } else { (b, a) })
                    .or_default();
                *count += 1;
                welded |= *count > 2;
            }
            faces.push(indices);
        }
        let closed = closed_edges(&edges);
        // Classify volume queries separately from strict manifold checks.
        let welded_shell = welded && paired_edges(&edges, true);
        // Unreferenced vertices do not occupy space or establish containment.
        let mut remap = vec![0; vertices.len()];
        let mut next_index = 0;
        let vertices: Vec<_> = vertices
            .into_iter()
            .enumerate()
            .filter_map(|(i, p)| {
                if !used[i] {
                    return None;
                }
                remap[i] = next_index;
                next_index += 1;
                Some(p)
            })
            .collect();
        for face in &mut faces {
            *face = face.map(|i| remap[i]);
        }
        let bounds = vertex_bounds(&vertices);
        Ok(Self {
            center,
            bounds,
            geometry: Geometry::Mesh(Mesh {
                vertices,
                faces: std::sync::Arc::new(faces),
                closed,
                welded_shell,
            }),
        })
    }
    fn piece_count(&self) -> usize {
        match &self.geometry {
            Geometry::Primitive(_) => 1,
            Geometry::Mesh(m) => m.faces.len(),
            Geometry::Hulls(h) => h.len(),
        }
    }
    fn piece(&self, index: usize) -> Piece<'_> {
        match &self.geometry {
            Geometry::Primitive(p) => Piece::Primitive(p),
            Geometry::Mesh(m) => Piece::Triangle(m.faces[index].map(|i| m.vertices[i])),
            Geometry::Hulls(h) => Piece::Hull(&h[index]),
        }
    }
    fn contains(&self, p: V3, work: &mut usize) -> mlua::Result<bool> {
        self.contains_indexed(p, work, &PieceIndex::default())
    }

    fn contains_indexed(&self, p: V3, work: &mut usize, index: &PieceIndex) -> mlua::Result<bool> {
        if !self.bounds.contains(p, CONTACT_EPS) {
            return Ok(false);
        }
        match &self.geometry {
            Geometry::Primitive(_) | Geometry::Hulls(_) => {
                for i in 0..self.piece_count() {
                    let piece = self.piece(i);
                    let witness = cast_distance(
                        |axis| CastVertex {
                            delta: sub3(p, piece.support(scale3(axis, -1.))),
                            target: p,
                        },
                        work,
                    )?;
                    if witness.distance <= CONTACT_EPS {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Geometry::Mesh(m) if m.closed || m.welded_shell => {
                // Odd/even containment preserves cavities and disconnected
                // shells. Three directions avoid an edge-aligned parity ray.
                let mut inside = 0;
                let axes = [[1., 0.371, 0.529], [0.193, 1., 0.617], [0.419, 0.283, 1.]];
                for (i, axis) in axes.into_iter().enumerate() {
                    let mut odd = false;
                    let candidates = index.ray_faces(self.bounds, p, axis, m.faces.len(), work)?;
                    for id in candidates {
                        charge(work, 1)?;
                        let face = &m.faces[id];
                        if let Some((t, _)) = triangle_hit::<true>(
                            p,
                            axis,
                            m.vertices[face[0]],
                            m.vertices[face[1]],
                            m.vertices[face[2]],
                            f64::MAX,
                        ) {
                            if t <= CONTACT_EPS {
                                return Ok(true);
                            }
                            odd = !odd;
                        }
                    }
                    inside += usize::from(odd);
                    // Only cast a third ray to break a split vote.
                    if i == 1 && inside != 1 {
                        return Ok(inside == 2);
                    }
                }
                Ok(inside >= 2)
            }
            Geometry::Mesh(_) => Ok(false), // Open receipts describe surfaces.
        }
    }
}

fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn vertex_bounds<'a>(vertices: impl IntoIterator<Item=&'a V3>) -> Bounds {
    let mut bounds = Bounds {
        low: [f64::INFINITY; 3],
        high: [f64::NEG_INFINITY; 3],
    };
    for p in vertices {
        for i in 0..3 {
            bounds.low[i] = bounds.low[i].min(p[i]);
            bounds.high[i] = bounds.high[i].max(p[i]);
        }
    }
    bounds
}

fn sphere_core(piece: Piece<'_>) -> Option<(V3, f64)> {
    match piece {
        Piece::Primitive(p)
            if p.kind == 0
                && (p.half[0] - p.half[1]).abs() <= 1e-12
                && (p.half[1] - p.half[2]).abs() <= 1e-12 =>
        {
            Some((p.frame.position, p.half[0]))
        }
        _ => None,
    }
}

pub(super) const MAX_CONTACT_FACES: usize = 16_384;

pub(super) enum ShellProbe<'a> {
    Part(&'a PosedPrimitive),
    Mesh(V3, &'a [[V3;3]]),
}

// Both inputs are already closed surfaces. Recover shared vertices so the
// indexed overlap query can check containment once per connected island.
fn water_contact_body(tris: &[[V3; 3]], offset: V3, work: &mut usize) -> Option<Body> {
    if tris.len() > MAX_CONTACT_FACES { return None; }
    charge(work, tris.len() * 3).ok()?;
    let mut ids = HashMap::new();
    let mut vertices = Vec::new();
    let faces = tris.iter().map(|tri| tri.map(|p| {
        let key = p.map(|v| if v == 0. { 0 } else { v.to_bits() });
        *ids.entry(key).or_insert_with(|| {
            vertices.push(add3(p, offset));
            vertices.len() - 1
        })
    })).collect();
    Some(Body {
        center: offset,
        bounds: vertex_bounds(&vertices),
        geometry: Geometry::Mesh(Mesh {
            vertices, faces: std::sync::Arc::new(faces), closed: true, welded_shell: false,
        }),
    })
}

// Reuse the same face spans for all water cells in a sensor read. Keep
// the part in local coordinates for both the box tests and parity rays.
pub(super) struct WaterCellIndex {
    body: Body,
    index: PieceIndex,
}

impl WaterCellIndex {
    pub(super) fn new(tris: &[[V3; 3]], count: u64, work: &mut usize) -> Option<Self> {
        let body = water_contact_body(tris, [0.; 3], work)?;
        let index = PieceIndex::for_queries(count.min(65536) as usize, &body, work).ok()?;
        Some(Self { body, index })
    }

    pub(super) fn touches(&self, low: V3, high: V3, center: V3, work: &mut usize,
        intersects: impl Fn(usize) -> bool) -> Option<bool> {
        let bounds = Bounds { low, high };
        if !self.body.bounds.overlaps(bounds, CONTACT_EPS) { return Some(false); }
        let idx = &self.index;
        for id in PieceIndex::candidates(&idx.spans, idx.split, idx.axis, idx.secondary,
            bounds, CONTACT_EPS, self.body.piece_count(), work).ok()? {
            charge(work, 1).ok()?;
            if intersects(id) { return Some(true); }
        }
        self.body.contains_indexed(center, work, idx).ok()
    }
}

// Closed water shells use the same convex distance as part queries,
// including the analytic sphere radius for exact edge tangencies.
pub(super) fn shell_contact(shell:&[[V3;3]], probe:ShellProbe<'_>) -> Option<bool> {
    let mut work = 0;
    let mut touches = |a:Piece<'_>,b:Piece<'_>| -> Option<bool> {
        if !a.bounds().overlaps(b.bounds(),1e-7) { return Some(false); }
        Some(piece_distance(a,b,&mut work).ok()? <= 1e-7)
    };
    if let ShellProbe::Mesh(center,tris) = probe {
        if tris.len().checked_mul(shell.len())? > 16384 {
            let body = water_contact_body(tris, [0.; 3], &mut work)?;
            let water = water_contact_body(shell, scale3(center, -1.), &mut work)?;
            return overlap(&body, &water, 1e-7 - CONTACT_EPS, &mut work).ok();
        }
        for &tri in tris {
            let face = Piece::Triangle(tri.map(|p|add3(p,center)));
            for &bank in shell {
                if touches(face,Piece::Triangle(bank))? {return Some(true);}
            }
        }
        // Neither surface crossed the other. Test a vertex from every
        // triangle in both directions, including disconnected islands.
        for tri in tris {
            if mesh_contains(shell,add3(tri[0],center),&mut work).ok()? {return Some(true);}
        }
        for bank in shell {
            if mesh_contains(tris,sub3(bank[0],center),&mut work).ok()? {return Some(true);}
        }
    } else if let ShellProbe::Part(part) = probe {
        let body = FixedGeometry::source(part);
        let piece = body.piece(0);
        let bounds = piece.bounds();
        for &bank in shell {
            let face = Piece::Triangle(bank);
            if bounds.overlaps(face.bounds(), 1e-7)
                && piece_distance(piece, face, &mut work).ok()? <= 1e-7 {
                return Some(true);
            }
        }
        return mesh_contains(shell,part.position,&mut work).ok();
    }
    Some(false)
}

fn piece_distance(ap: Piece<'_>, bp: Piece<'_>, work: &mut usize) -> mlua::Result<f64> {
    let sa = sphere_core(ap);
    let sb = sphere_core(bp);
    let r_sum = sa.map_or(0., |(_, r)| r) + sb.map_or(0., |(_, r)| r);
    let nearest = cast_distance(
        |axis| {
            let moving = sa.map_or_else(|| ap.support(axis), |(c, _)| c);
            let target = sb.map_or_else(|| bp.support(scale3(axis, -1.)), |(c, _)| c);
            CastVertex {
                delta: sub3(moving, target),
                target,
            }
        },
        work,
    )?;
    Ok((nearest.distance - r_sum).max(0.))
}

// Only called after ruling out surface contact. Inside/outside cannot change
// along a connected triangle surface without crossing the target boundary.
// Build components on demand so ordinary casts don't retain extra mesh data.
fn mesh_inside_target(mesh: &Mesh, target: &Body, work: &mut usize, index: &PieceIndex) -> mlua::Result<bool> {
    fn root(parents: &mut [usize], mut i: usize) -> usize {
        while parents[i] != i {
            parents[i] = parents[parents[i]];
            i = parents[i];
        }
        i
    }
    charge(work, mesh.faces.len() * 3 + mesh.vertices.len())?;
    let mut parents: Vec<_> = (0..mesh.vertices.len()).collect();
    for &[a, b, c] in mesh.faces.iter() {
        let representative = root(&mut parents, a);
        for index in [b, c] {
            let other = root(&mut parents, index);
            parents[other] = representative;
        }
    }
    for (i, parent) in parents.into_iter().enumerate() {
        if i == parent && target.contains_indexed(mesh.vertices[i], work, index)? {
            return Ok(true);
        }
    }
    Ok(false)
}

// Query-local interval index. Prefix maxima keep long pieces that start
// before the query but extend into it. Small pairs use the original scan.
// Keep two conservative secondary-axis endpoints in the same eight bytes
// previously occupied by a usize face id.
#[derive(Clone, Copy)]
struct FaceSpan {
    id: u32,
    low: u16,
    high: u16,
}

#[derive(Default, Clone, Copy)]
struct SpanScale {
    axis: usize,
    origin: f64,
    scale: f64,
}

impl SpanScale {
    fn bin(self, value: f64) -> u16 {
        ((value - self.origin) * self.scale) as u16
    }
}

#[derive(Default)]
struct PieceIndex {
    axis: usize,
    secondary: SpanScale,
    spans: Vec<(f64, f64, FaceSpan)>,
    split: usize,
    hits: Vec<usize>,
}

impl PieceIndex {
    fn new(a: &Body, b: &Body, work: &mut usize) -> mlua::Result<Self> {
        Self::for_queries(a.piece_count(), b, work)
    }

    fn for_queries(queries: usize, b: &Body, work: &mut usize) -> mlua::Result<Self> {
        let n = b.piece_count();
        let mut index = Self::default();
        if n < 32 || queries < 32 || queries.saturating_mul(n) <= 16384 {
            return Ok(index);
        }
        let levels = n.ilog2() as usize + 1;
        let sample = n.min(64);
        let cost = (queries + n) * levels + sample;
        if cost > WORK_LIMIT.saturating_sub(*work) {
            return Ok(index);
        }
        charge(work, cost)?;
        // A strip can span the longest axis on every face. Prefer an axis
        // with many distinct face positions and narrow projected spans.
        // Counting occupied bins also discounts stacks of coplanar faces.
        let widths = sub3(b.bounds.high, b.bounds.low);
        let mut bins = [0u64; 3];
        let mut coverage = [0.; 3];
        for row in 0..sample {
            // Vary the offset within each stratum to avoid sampling just
            // the first column of a row-major grid.
            let start = row * n / sample;
            let len = (row + 1) * n / sample - start;
            let bounds = b.piece(start + (row * 37) % len).bounds();
            for i in 0..3 {
                if widths[i] <= CONTACT_EPS { continue; }
                let mid = (bounds.low[i] + bounds.high[i]) * 0.5;
                let bin = ((mid - b.bounds.low[i]) * 64. / widths[i]) as usize;
                bins[i] |= 1u64 << bin.min(63);
                coverage[i] += (bounds.high[i] - bounds.low[i]) / widths[i];
            }
        }
        let score = |i: usize| bins[i].count_ones() as f64 * (sample as f64 - coverage[i]).max(0.);
        let axis = (0..3).max_by(|&i, &j| {
            score(i).total_cmp(&score(j)).then_with(|| widths[i].total_cmp(&widths[j]))
        }).unwrap();
        index.axis = axis;
        let other = (0..3).filter(|&i| i != axis)
            .max_by(|&i, &j| score(i).total_cmp(&score(j))).unwrap();
        let secondary = SpanScale {
            axis: other,
            origin: b.bounds.low[other],
            scale: u16::MAX as f64 / widths[other].max(CONTACT_EPS),
        };
        index.secondary = secondary;
        index.spans = (0..n).map(|i| {
            let bounds = b.piece(i).bounds();
            (bounds.low[axis], bounds.high[axis], FaceSpan {
                id: i as u32,
                low: secondary.bin(bounds.low[other]),
                high: secondary.bin(bounds.high[other]),
            })
        }).collect();
        // A single floor spanning the mesh would raise every subsequent
        // prefix maximum. Partition in place before sorting the two runs.
        let cutoff = widths[axis] / (n as f64).sqrt();
        for i in 0..n {
            let (lo, hi, _) = index.spans[i];
            if hi - lo <= cutoff {
                index.spans.swap(i, index.split);
                index.split += 1;
            }
        }
        let (short, long) = index.spans.split_at_mut(index.split);
        for run in [short, long] {
            run.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut high = f64::NEG_INFINITY;
            for span in run {
                high = high.max(span.1);
                span.1 = high;
            }
        }
        Ok(index)
    }

    #[allow(clippy::too_many_arguments)]
    fn candidates<'a>(spans: &'a [(f64, f64, FaceSpan)], split: usize, axis: usize,
        secondary: SpanScale, bounds: Bounds, margin: f64, count: usize, work: &mut usize)
        -> mlua::Result<impl Iterator<Item = usize> + 'a + use<'a>>
    {
        let low = bounds.low[axis];
        let high = bounds.high[axis];
        let range = |run: &[(f64, f64, FaceSpan)]| {
            let start = run.partition_point(|s| s.1 + margin < low);
            let end = run.partition_point(|s| s.0 <= high + margin);
            (start, end.saturating_sub(start))
        };
        let (short, long) = spans.split_at(split);
        let (a, na) = range(short);
        let (b, nb) = range(long);
        let len = if spans.is_empty() { count } else { na + nb };
        // Bound the packed comparisons even if every face misses. The
        // unindexed path does no filtering and callers charge each hit.
        if !spans.is_empty() {
            charge(work, len.div_ceil(16))?;
        }
        let lo = secondary.bin(bounds.low[secondary.axis] - margin).saturating_sub(1);
        let hi = secondary.bin(bounds.high[secondary.axis] + margin).saturating_add(1);
        Ok((0..len).filter_map(move |i| {
            if spans.is_empty() { return Some(i); }
            let face = if i < na { short[a + i].2 } else { long[b + i - na].2 };
            (face.high >= lo && face.low <= hi).then_some(face.id as usize)
        }))
    }

    // Parity rays only toggle membership, so face order is irrelevant.
    // Clip the positive ray to the mesh box before looking up its axis span.
    fn ray_faces<'a>(&'a self, bounds: Bounds, p: V3, d: V3, count: usize, work: &mut usize)
        -> mlua::Result<impl Iterator<Item = usize> + 'a + use<'a>>
    {
        debug_assert!(d.iter().all(|v| *v > 0.));
        let exit = (0..3).map(|i| (bounds.high[i] + CONTACT_EPS - p[i]) / d[i])
            .fold(f64::INFINITY, f64::min).max(0.);
        let bounds = Bounds { low: p, high: add3(p, scale3(d, exit)) };
        Self::candidates(&self.spans, self.split, self.axis, self.secondary, bounds, CONTACT_EPS, count, work)
    }

    fn query<'a>(&'a mut self, bounds: Bounds, margin: f64, count: usize, work: &mut usize)
        -> mlua::Result<impl Iterator<Item = usize> + 'a + use<'a>> {
        self.hits.clear();
        let mut len = count;
        if !self.spans.is_empty() {
            let axis = self.axis;
            let candidates = Self::candidates(
                &self.spans, self.split, axis, self.secondary, bounds, margin, count, work,
            )?;
            let cap = (count / 2).min(4096);
            self.hits.extend(candidates.take(cap + 1));
            if self.hits.len() <= cap {
                // Preserve original face order for equal-distance hits.
                self.hits.sort_unstable();
                len = self.hits.len();
            } else {
                self.hits.clear();
            }
        }
        Ok((0..len).map(|i| self.hits.get(i).copied().unwrap_or(i)))
    }
}

pub(super) fn terrain_mesh_overlap(
    ctx: &WorldRef, id: &str, data: &Json, frame: CFrameValue, half: V3, shape: i64,
) -> mlua::Result<bool> {
    if skip_terrain_mesh(data, true) { return Ok(false); }
    let mut work = 0;
    let terrain = Body::terrain_mesh(ctx, id, data, &mut work)?;
    let query = Body::primitive(frame, half, shape);
    overlap(&query, &terrain, 0., &mut work)
}

fn overlap(a: &Body, b: &Body, tolerance: f64, work: &mut usize) -> mlua::Result<bool> {
    overlap_indexed(a, b, tolerance, work, None)
}

fn overlap_indexed(a: &Body, b: &Body, tolerance: f64, work: &mut usize,
    cached: Option<&PieceIndex>) -> mlua::Result<bool> {
    overlap_volumes::<false>(a,b,tolerance,work,cached)
}

// Sensors share the collision cache with the motion solver. Include
// welded interiors without cloning the mesh or changing its cached flags.
fn overlap_volumes<const WELDED: bool>(a: &Body, b: &Body, tolerance: f64, work: &mut usize,
    cached: Option<&PieceIndex>) -> mlua::Result<bool> {
    if !a.bounds.overlaps(b.bounds, tolerance + CONTACT_EPS) {
        return Ok(false);
    }
    let built;
    let index = if let Some(index) = cached { index } else {
        built = PieceIndex::new(a, b, work)?;
        &built
    };
    for i in 0..a.piece_count() {
        let ap = a.piece(i);
        let ab = ap.bounds();
        // Boolean contacts need no distance tie-break, so stream candidates
        // directly from the immutable index without a sorted scratch vector.
        for j in PieceIndex::candidates(&index.spans, index.split, index.axis, index.secondary,
            ab, tolerance + CONTACT_EPS, b.piece_count(), work)? {
            charge(work, 1)?;
            let bp = b.piece(j);
            if !ab.overlaps(bp.bounds(), tolerance + CONTACT_EPS) {
                continue;
            }
            if piece_distance(ap, bp, work)? <= tolerance + CONTACT_EPS {
                return Ok(true);
            }
        }
    }
    // Intersecting surfaces miss the case where a closed mesh completely contains
    // the other body inside its shell without any triangle intersection.
    for (source, target, reverse) in [(a, b, false), (b, a, true)] {
        if !matches!(&target.geometry, Geometry::Mesh(m) if m.closed || (WELDED && m.welded_shell)) {
            continue;
        }
        let reversed;
        let index = if reverse {
            reversed = PieceIndex::new(source, target, work)?;
            &reversed
        } else { index };
        match &source.geometry {
            Geometry::Primitive(_) => {
                if target.contains_indexed(source.center, work, index)? {
                    return Ok(true);
                }
            }
            Geometry::Mesh(m) => {
                if mesh_inside_target(m, target, work, index)? {
                    return Ok(true);
                }
            }
            Geometry::Hulls(hulls) => {
                for p in hulls.iter().filter_map(|h| h.first()) {
                    charge(work, 1)?;
                    if target.contains_indexed(*p, work, index)? {
                        return Ok(true);
                    }
                }
            }
        }
    }
    Ok(false)
}

#[derive(Clone, Copy)]
struct Motion {
    direction: V3,
    length: f64,
    gradient: f64,
    margin: f64,
    center: V3,
}
impl Motion {
    fn core_support(self, piece: Piece<'_>, is_sphere: bool, axis: V3, travel: f64) -> V3 {
        let translated = add3(self.center, scale3(self.direction, travel));
        if is_sphere {
            return translated;
        }
        let radial = sub3(piece.support(axis), self.center);
        add3(
            translated,
            scale3(radial, 1. + self.gradient * travel / self.length),
        )
    }
}

fn sweep_pair(
    moving: Piece<'_>,
    target: Piece<'_>,
    motion: Motion,
    limit: f64,
    work: &mut usize,
) -> mlua::Result<Option<ConvexHit>> {
    let moving_sphere = sphere_core(moving);
    let target_sphere = sphere_core(target);
    let is_moving_sphere = moving_sphere.is_some();
    let mr0 = moving_sphere.map_or(0., |(_, r)| r);
    let tr = target_sphere.map_or(0., |(_, r)| r);
    let dr_move = mr0 * motion.gradient / motion.length;
    let (mut travel, mut previous) = (0., [0.; 3]);
    for _ in 0..128 {
        let r_move = mr0 * (1. + motion.gradient * travel / motion.length) + motion.margin;
        let r_sum = r_move + tr;
        let support = |axis| {
            let target_pt =
                target_sphere.map_or_else(|| target.support(scale3(axis, -1.)), |(c, _)| c);
            CastVertex {
                delta: sub3(
                    motion.core_support(moving, is_moving_sphere, axis, travel),
                    target_pt,
                ),
                target: target_pt,
            }
        };
        let closest = cast_distance(support, work)?;
        let contact = |previous: V3| {
            let normal = if r_sum > 0. && closest.distance > 1e-12 {
                scale3(closest.delta, 1. / closest.distance)
            } else {
                previous
            };
            let point = if tr > 0. {
                add3(closest.target, scale3(normal, tr))
            } else {
                closest.target
            };
            ConvexHit {
                distance: travel,
                point,
                normal,
            }
        };
        if closest.distance <= r_sum + CONTACT_EPS {
            return Ok(Some(contact(previous)));
        }
        let normal = scale3(closest.delta, 1. / closest.distance);
        let core_radial = if is_moving_sphere {
            [0.; 3]
        } else {
            sub3(moving.support(scale3(normal, -1.)), motion.center)
        };
        let closing = -dot3(
            normal,
            add3(
                motion.direction,
                scale3(core_radial, motion.gradient / motion.length),
            ),
        ) + dr_move;
        if closing <= 0. {
            return Ok(None);
        }
        let core_gap = dot3(support(scale3(normal, -1.)).delta, normal);
        let gap = core_gap - r_sum;
        if travel == limit {
            return Ok(None);
        }
        let next = travel + gap / closing;
        if next - limit > 1e-10 * limit.max(1.) {
            return Ok(None);
        }
        if next <= travel {
            // The support gap along this normal is already zero or below: the
            // shapes touch, and the distance left over is rounding in the
            // distance query (it differs in the last bits between platforms; a
            // flat rotated cylinder against a block ends 1.3e-8 short on
            // Windows). Report the contact instead of failing the cast.
            if closest.distance <= r_sum + STALL_CONTACT_EPS {
                return Ok(Some(contact(if previous == [0.; 3] { normal } else { previous })));
            }
            return Err(err("shape sweep could not advance"));
        }
        travel = next.min(limit);
        previous = normal;
    }
    Err(err("shape sweep did not converge"))
}

// Split a convex volume along an edit boundary. Keep face loops while
// cutting so newly exposed caps can themselves be split by later cells.
type WaterSolid = Vec<Vec<V3>>;

fn split_water(solid: WaterSolid, axis: usize, level: f64, work: &mut usize)
    -> mlua::Result<[WaterSolid;2]> {
    let mut normal=[0.;3];
    normal[axis]=1.;
    split_water_plane(solid,normal,level,axis,work)
}

fn split_water_plane(solid: WaterSolid, normal: V3, level: f64, axis: usize, work: &mut usize)
    -> mlua::Result<[WaterSolid;2]> {
    let mut sides = [Vec::new(),Vec::new()];
    let mut rim = Vec::new();
    for face in solid {
        charge(work,face.len())?;
        let mut parts = [Vec::new(),Vec::new()];
        let mut prev = *face.last().unwrap();
        for point in face {
            let a = dot3(prev,normal)-level;
            let b = dot3(point,normal)-level;
            if (a<0. && b>0.) || (a>0. && b<0.) {
                let mut p = add3(prev,scale3(sub3(point,prev),a/(a-b)));
                p[axis]+=(level-dot3(p,normal))/normal[axis];
                rim.push(p);
                for part in &mut parts { part.push(p); }
            }
            if b==0. { rim.push(point); }
            if b<=0. { parts[0].push(point); }
            if b>=0. { parts[1].push(point); }
            prev=point;
        }
        for (side,part) in sides.iter_mut().zip(parts) {
            if part.len()>=3 { side.push(part); }
        }
    }
    if rim.len()>=3 {
        let center=scale3(rim.iter().copied().fold([0.;3],add3),1./rim.len() as f64);
        let (u,v)=((axis+1)%3,(axis+2)%3);
        let angle=|p: &V3| (p[v]-center[v]).atan2(p[u]-center[u]);
        rim.sort_unstable_by(|a,b| angle(a).total_cmp(&angle(b)));
        rim.dedup();
        if rim.len()>=3 {
            sides[0].push(rim.clone());
            sides[1].push(rim);
        }
    }
    Ok(sides)
}

// Within the sweep envelope a closed mesh has constant membership between
// its face planes. Split there, then classify one interior point per piece.
// Unlike a single hull this preserves reentrant shores and enclosed air.
fn local_water_solids(target: &Body, mesh: &Mesh, query: Bounds, work: &mut usize)
    -> mlua::Result<Vec<WaterSolid>> {
    let low: V3=std::array::from_fn(|i| target.bounds.low[i].max(query.low[i]-0.001));
    let high: V3=std::array::from_fn(|i| target.bounds.high[i].min(query.high[i]+0.001));
    if (0..3).any(|i| low[i]>=high[i]) { return Ok(Vec::new()); }
    let bounds=Bounds { low, high };
    let corner=|mask: usize| std::array::from_fn(|i| if mask & (1<<i)==0 { low[i] } else { high[i] });
    let solid=[[0,1,3,2],[4,5,7,6],[0,1,5,4],[2,3,7,6],[0,2,6,4],[1,3,7,5]]
        .map(|face| face.map(corner).to_vec()).to_vec();
    let mut pieces=vec![solid];
    charge(work,mesh.faces.len())?;
    for face in mesh.faces.iter() {
        let tri=face.map(|i| mesh.vertices[i]);
        let face_bounds=vertex_bounds(&tri);
        if !bounds.overlaps(face_bounds,CONTACT_EPS) { continue; }
        let [p,q,r]=tri;
        let a=sub3(q,p);
        let b=sub3(r,p);
        let n=cross(a,b);
        let length=length3(n);
        if length==0. { continue; }
        let normal=scale3(n,1./length);
        let axis=(0..3).max_by(|&i,&j| normal[i].abs().total_cmp(&normal[j].abs())).unwrap();
        let level=dot3(normal,p);
        let count=pieces.len();
        for i in 0..count {
            let piece=&mut pieces[i];
            charge(work,piece.iter().map(Vec::len).sum())?;
            if !vertex_bounds(piece.iter().flatten()).overlaps(face_bounds,CONTACT_EPS) { continue; }
            let mut above=false;
            let mut below=false;
            for &v in piece.iter().flatten() {
                let d=dot3(normal,v)-level;
                above |= d>CONTACT_EPS;
                below |= d< -CONTACT_EPS;
            }
            if above && below {
                let [left,right]=split_water_plane(std::mem::take(piece),normal,level,axis,work)?;
                *piece=left;
                pieces.push(right);
            }
        }
    }
    let index=PieceIndex::for_queries(pieces.len()*3,target,work)?;
    let mut wet=Vec::new();
    for piece in pieces {
        let mut sum=[0.;3];
        let mut count=0.;
        for &v in piece.iter().flatten() {
            sum=add3(sum,v);
            count+=1.;
        }
        if count>0. && target.contains_indexed(scale3(sum,1./count),work,&index)? {
            wet.push(piece);
        }
    }
    Ok(wet)
}

fn water_solids(target: &Body,mesh: &Mesh,query: Bounds,work: &mut usize) -> mlua::Result<Vec<WaterSolid>> {
    // Hull support is valid only if every triangle is a supporting plane.
    // Never bridge a concavity or fill a disconnected pool.
    if mesh.faces.len().saturating_mul(mesh.vertices.len()) > WORK_LIMIT/2 {
        return local_water_solids(target,mesh,query,work);
    }
    let mut solid = Vec::new();
    for face in mesh.faces.iter() {
        charge(work,mesh.vertices.len())?;
        let [p,q,r]=face.map(|i| mesh.vertices[i]);
        let a=sub3(q,p);
        let b=sub3(r,p);
        let n=cross(a,b);
        let eps=length3(n)*CONTACT_EPS;
        let (mut above,mut below)=(false,false);
        for &v in &mesh.vertices {
            let d=dot3(n,sub3(v,p));
            above |= d>eps;
            below |= d< -eps;
            if above && below { return local_water_solids(target,mesh,query,work); }
        }
        solid.push(vec![p,q,r]);
    }
    Ok(vec![solid])
}

fn subtract_water_cells(target: &mut Body,cells: &[[i32;3]],query: Bounds,work: &mut usize) -> mlua::Result<bool> {
    if cells.is_empty() { return Ok(true); }
    let Geometry::Mesh(mesh) = &target.geometry else { return Ok(true) };
    let mut pieces=water_solids(target,mesh,query,work)?;
    for &cell in cells {
        let lo=cell.map(|c| f64::from(c)*terrain_voxels::CELL_SIZE);
        let hi=lo.map(|x| x+terrain_voxels::CELL_SIZE);
        let mut next=Vec::new();
        'piece: for mut piece in pieces {
            charge(work,piece.iter().map(Vec::len).sum())?;
            let bounds=vertex_bounds(piece.iter().flatten());
            if (0..3).any(|i| bounds.high[i]<=lo[i] || bounds.low[i]>=hi[i]) {
                next.push(piece);
                continue;
            }
            // Keep the exterior at each plane; only the remaining interior
            // can be removed by this cell.
            for axis in 0..3 {
                charge(work,piece.iter().map(Vec::len).sum())?;
                let bounds=vertex_bounds(piece.iter().flatten());
                if bounds.high[axis]<=lo[axis] || bounds.low[axis]>=hi[axis] {
                    next.push(piece);
                    continue 'piece;
                }
                if bounds.low[axis]<lo[axis] {
                    let [outside,inside]=split_water(piece,axis,lo[axis],work)?;
                    next.push(outside);
                    piece=inside;
                }
                if bounds.high[axis]>hi[axis] {
                    let [inside,outside]=split_water(piece,axis,hi[axis],work)?;
                    next.push(outside);
                    piece=inside;
                }
            }
        }
        pieces=next;
    }
    if pieces.is_empty() { return Ok(false); }
    target.geometry=Geometry::Hulls(pieces.into_iter().map(|piece| {
        let mut vertices: Vec<_>=piece.into_iter().flatten().collect();
        vertices.sort_unstable_by(|a,b| a[0].total_cmp(&b[0])
            .then_with(|| a[1].total_cmp(&b[1])).then_with(|| a[2].total_cmp(&b[2])));
        vertices.dedup();
        vertices
    }).collect());
    Ok(true)
}

fn sweep(
    a: &Body,
    b: &Body,
    motion: Motion,
    limit: f64,
    work: &mut usize,
) -> mlua::Result<Option<ConvexHit>> {
    if !a
        .bounds
        .swept_to(
            motion.center,
            motion.direction,
            motion.length,
            limit,
            motion.gradient,
            motion.margin,
        )
        .overlaps(b.bounds, CONTACT_EPS)
    {
        return Ok(None);
    }
    // Ignore the whole initially intersecting part, including later faces of
    // a concave mesh. Otherwise casting out of a hollow part reports its exit.
    let sphere = (0..a.piece_count()).all(|i| sphere_core(a.piece(i)).is_some());
    let start_touch = if sphere { 0. } else { BOX_CAST_START_TOUCH };
    if overlap(a, b, motion.margin + start_touch, work)? {
        return Ok(None);
    }
    sweep_pieces(a, b, motion, limit, false, work)
}

fn sweep_pieces(
    a: &Body,
    b: &Body,
    motion: Motion,
    limit: f64,
    initial: bool,
    work: &mut usize,
) -> mlua::Result<Option<ConvexHit>> {
    let mut best: Option<ConvexHit> = None;
    let mut index = PieceIndex::new(a, b, work)?;
    for i in 0..a.piece_count() {
        let ap = a.piece(i);
        let cur_limit = best.as_ref().map_or(limit, |h| h.distance);
        let swept = ap.bounds().swept_to(
            motion.center,
            motion.direction,
            motion.length,
            cur_limit,
            motion.gradient,
            motion.margin,
        );
        for j in index.query(swept, CONTACT_EPS, b.piece_count(), work)? {
            charge(work, 1)?;
            let bp = b.piece(j);
            if !swept.overlaps(bp.bounds(), CONTACT_EPS) {
                continue;
            }
            if let Some(hit) = sweep_pair(
                ap,
                bp,
                motion,
                best.as_ref().map_or(limit, |h| h.distance),
                work,
            )? {
                if initial && hit.distance == 0. {
                    return Ok(Some(hit));
                }
                if hit.distance > 0. && best.as_ref().is_none_or(|h| hit.distance < h.distance) {
                    best = Some(hit)
                }
            }
        }
    }
    Ok(best)
}

#[test]
fn geometry_indexed_containment_matches_full_rays_on_each_axis() {
    for axis in 0..3 {
        let mut vertices = Vec::new();
        let mut faces = Vec::new();
        for i in 0..40 {
            let base = vertices.len();
            for mut p in [[0.; 3], [4., 0., 0.], [0., 4., 0.], [0., 0., 4.]] {
                p[axis] += 10. * i as f64;
                vertices.push(p);
            }
            for tri in [[0,1,2],[0,1,3],[0,2,3],[1,2,3]] {
                faces.push(tri.map(|j: usize| base + j));
            }
        }
        let body = Body::mesh(vertices, &serde_json::json!({"triangles":faces}), [0.;3], &mut 0).unwrap();
        let mut indexed = 0;
        let mut full = 0;
        let index = PieceIndex::new(&body, &body, &mut indexed).unwrap();
        for i in 0..40 {
            for offset in [0.5, 3., 7.] {
                let mut p = [1.; 3];
                p[axis] = 10. * i as f64 + offset;
                let expected = body.contains(p, &mut full).unwrap();
                assert_eq!(expected, offset == 0.5);
                assert_eq!(body.contains_indexed(p, &mut indexed, &index).unwrap(), expected);
            }
        }
        assert!(indexed < full / 2, "{indexed} vs {full}");
        let mut mesh = FixedGeometry(body, Default::default(), None);
        let probe = |m: &FixedGeometry, work: &mut usize| {
            let mut results = Vec::new();
            for i in 0..40 {
                for offset in [0., 0.5, 3., 7.] {
                    let mut p = [1.;3];
                    p[axis] = 10. * i as f64 + offset;
                    let agent = Body::primitive(CFrameValue::new(p, IDENTITY_ROT),[0.05;3],1);
                    results.push((m.interior(p),
                        m.clearance_blocked(None,p[0],p[2],0.05,p[1]-0.05,p[1]+0.05),
                        overlap_indexed(&agent,&m.0,0.,work,m.2.as_deref()).unwrap()));
                }
            }
            results
        };
        let mut budget = 0;
        mesh.index_navigation(&mut budget);
        assert!(mesh.2.is_none());
        let mut scan = 0;
        let expected = probe(&mesh,&mut scan);
        budget = 8192;
        let before = mesh.bytes();
        mesh.index_navigation(&mut budget);
        assert!(mesh.2.is_some());
        assert_eq!(mesh.bytes()-before,8192-budget);
        let mut fast = 0;
        assert_eq!(probe(&mesh,&mut fast),expected);
        assert!(fast < scan / 2,"axis {axis}: {fast} vs {scan}");
        eprintln!("navigation mesh axis {axis}: {scan} -> {fast} work units");
    }
}

#[test]
fn geometry_piece_index_prunes_long_strips_along_each_axis() {
    for axis in 0..3 {
        let long = (axis + 1) % 3;
        let hulls = (0..512).map(|i| {
            let mut low = [0.; 3];
            low[axis] = i as f64;
            let mut high = add3(low, [1.; 3]);
            high[long] = 4096.;
            vec![low, high]
        }).collect();
        let body = FixedGeometry::from_hulls(hulls).0;
        let mut index = PieceIndex::new(&body, &body, &mut 0).unwrap();
        for i in [0, 255, 511] {
            let bounds = body.piece(i).bounds();
            let candidates: Vec<_> = index.query(bounds, CONTACT_EPS, body.piece_count(), &mut 0).unwrap().collect();
            assert_eq!(candidates, (i.saturating_sub(1)..=(i+1).min(511)).collect::<Vec<_>>());
        }
    }
}

#[test]
fn geometry_secondary_rejections_still_consume_scan_budget() {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for x in 0..64 {
        for y in 0..64 {
            let base = vertices.len();
            let (x, y) = (x as f64, y as f64);
            vertices.extend([[x,y,0.], [x+0.5,y,0.], [x,y+0.5,0.]]);
            faces.push([base, base+1, base+2]);
        }
    }
    let body = Body::mesh(vertices, &serde_json::json!({"triangles":faces}), [0.;3], &mut 0).unwrap();
    let index = PieceIndex::for_queries(128, &body, &mut 0).unwrap();
    let Geometry::Mesh(mesh) = &body.geometry else { unreachable!() };
    let mut origin = [12.25,12.25,-1.];
    origin[index.secondary.axis] = 12.75;
    let trace = |work: &mut usize| FixedGeometry::camera_faces(
        mesh, body.bounds, &index, origin, [0.,0.,1.], 2., false, work,
    );
    let mut work = 0;
    assert_eq!(trace(&mut work).unwrap(), None);
    assert!(work > 0 && work < 64, "secondary scan cost {work}");
    assert!(trace(&mut {WORK_LIMIT}).is_err());
}

#[test]
fn terrain_faces_index_matches_scan_with_contact_margin() {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    for i in 0..512 {
        let n = vertices.len();
        let x = (i % 32) as f64;
        let z = (i / 32) as f64;
        vertices.extend([[x,0.,z], [x+0.75,0.,z], [x,1.,z+0.75]]);
        faces.push([n,n+1,n+2]);
    }
    let mut mesh = FixedGeometry::test_triangles(vertices, faces);
    let query = |mesh: &FixedGeometry| {
        let mut ids = Vec::new();
        mesh.walk_faces([4.8,0.,5.8], [6.,1.,7.], 0.06, |[a,_,_]| {
            ids.push((a[0] as usize, a[2] as usize));
        });
        ids.sort_unstable();
        ids
    };
    let size = mesh.bytes();
    mesh.index_triangles(size);
    assert_eq!(mesh.bytes(), size);
    let expected = query(&mesh);
    assert_eq!(expected.len(), 9);
    let probe = PosedPrimitive { position:[31.1,0.1,15.1], rotation:IDENTITY_ROT,
        size:[0.3;3], shape:1 };
    let mut scan_work = 0;
    assert_eq!(mesh.within_motion(&probe, 0.001, &mut scan_work), Some(true));
    let sweeps = |offset: f64| {
        let post = PosedPrimitive { position:[offset,0.,0.], ..probe };
        (0..64).map(|i| {
            let x = (i/2) as f64 + if i%2==0 {0.1} else {0.9} + offset;
            let start = PosedPrimitive { position:[x,-1.,6.1], size:[0.08;3], ..probe };
            (start,post,[x,2.,6.1])
        }).collect::<Vec<_>>()
    };
    let visits = |m:&FixedGeometry,offset| sweeps(offset).into_iter().map(|(p,q,end)|
        FixedGeometry::translation_visits(&p,None,end,&q,Some(m)).unwrap()
    ).collect::<Vec<_>>();
    let baseline = visits(&mesh,0.);
    for (i,visit) in baseline.iter().enumerate() {
        assert_eq!(*visit,(usize::from(i%2==0),false,false));
    }
    mesh.index_triangles(size*2);
    assert_eq!(visits(&mesh,0.),baseline);
    assert_eq!(visits(&mesh,100.),baseline);
    assert!(mesh.bytes() > size && mesh.bytes() <= size*2);
    assert_eq!(query(&mesh), expected);
    let mut indexed_work = 0;
    assert_eq!(mesh.within_motion(&probe, 0.001, &mut indexed_work), Some(true));
    assert!(indexed_work < scan_work / 2, "{indexed_work} vs {scan_work}");
}

#[test]
fn geometry_piece_index_prunes_tile_rows_and_preserves_edge_contacts() {
    for vertical in 0..3 {
        let mut hulls = Vec::new();
        for i in 0..4096 {
            let mut p = [-10000.; 3];
            p[(vertical+1)%3] += (i/64) as f64 * 2.;
            p[(vertical+2)%3] += (i%64) as f64 * 2.;
            hulls.push(vec![p, add3(p, [1.;3])]);
        }
        let body = FixedGeometry::from_hulls(hulls).0;
        let n = body.piece_count();
        let mut index = PieceIndex::new(&body, &body, &mut 0).unwrap();
        for id in [0, 63, 1350, 4095] {
            let bounds = body.piece(id).bounds();
            let actual: Vec<_> = index.query(bounds, CONTACT_EPS, n, &mut 0).unwrap().collect();
            assert_eq!(actual.len(), 1);
            assert_eq!(actual[0], id);
            let expected: Vec<_> = (0..n).filter(|&i| bounds.overlaps(body.piece(i).bounds(), 1.)).collect();
            assert_eq!(index.query(bounds, 1., n, &mut 0).unwrap().collect::<Vec<_>>(), expected);
            let mut d = [0.1; 3];
            d[vertical] = 1.;
            assert_eq!(index.ray_faces(body.bounds, bounds.low, d, n, &mut 0).unwrap().collect::<Vec<_>>(), [id]);
        }
    }
}

#[test]
fn geometry_piece_index_isolates_spanning_floor_from_small_tiles() {
    let mut hulls: Vec<_> = (0..2048).rev()
        .map(|i| vec![[i as f64, 0., 0.], [i as f64 + 0.5, 1., 1.]])
        .collect();
    hulls.insert(87, vec![[-1., -1., 0.], [2048., 0., 1.]]);
    let body = FixedGeometry::from_hulls(hulls).0;
    let n = body.piece_count();
    let mut index = PieceIndex::new(&body, &body, &mut 0).unwrap();
    for x in [0., 1500., 2047.] {
        let area = Bounds { low: [x, 0., 0.], high: [x+0.25, 1., 1.] };
        let expected: Vec<_> = (0..n).filter(|&i| area.overlaps(body.piece(i).bounds(), 0.)).collect();
        let actual: Vec<_> = index.query(area, 0., n, &mut 0).unwrap().collect();
        assert_eq!(actual.len(), 2);
        assert_eq!(actual, expected);
        let mut ray: Vec<_> = index.ray_faces(body.bounds, area.low, [0.1,1.,1.], n, &mut 0).unwrap().collect();
        ray.sort_unstable();
        assert_eq!(ray, expected);
    }
}

#[test]
fn geometry_piece_index_keeps_long_spans_margin_and_original_order() {
    let mut hulls: Vec<_> = (0..160).rev()
        .map(|i| vec![[i as f64, 0., 0.], [i as f64 + 0.5, 1., 1.]])
        .collect();
    hulls[111] = vec![[48., 0., 0.], [78., 1., 1.]];
    let body = FixedGeometry::from_hulls(hulls).0;
    let mut index = PieceIndex::new(&body, &body, &mut 0).unwrap();
    assert!(!index.spans.is_empty());
    for x in [-5., 49., 77., 78.5, 105., 170.] {
        let bounds = Bounds { low: [x, 0., 0.], high: [x + 1., 1., 1.] };
        let matches = |&i: &usize| bounds.overlaps(body.piece(i).bounds(), 0.5);
        let expected: Vec<_> = (0..body.piece_count()).filter(matches).collect();
        let actual: Vec<_> = index.query(bounds, 0.5, body.piece_count(), &mut 0).unwrap().filter(matches).collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn sensor_islands_keep_nested_shells_together_at_large_offsets() {
    let mut vertices = Vec::new();
    let mut faces = Vec::new();
    // The second tetrahedron is the inner boundary of the first.
    for (origin,size) in [(0.,8.),(1.,1.)] {
        let base = vertices.len();
        for [x,y,z] in [[0.,0.,0.],[size,0.,0.],[0.,size,0.],[0.,0.,size]] {
            vertices.push([1e6+0.8*x-0.6*z+0.2*origin,y+origin,
                -1e6+0.6*x+0.8*z+1.4*origin]);
        }
        for f in [[0,1,2],[0,1,3],[0,2,3],[1,2,3]] {
            faces.push(f.map(|i| i+base));
        }
    }
    let shell = FixedGeometry::test_triangles(vertices,faces);
    let mut work = 0;
    assert!(shell.sensor_islands(&mut work).is_none());
    assert!(work>0);
    let mut limited = WORK_LIMIT-1;
    assert!(shell.sensor_islands(&mut limited).is_none());
    assert_eq!(limited,WORK_LIMIT-1);
}

#[test]
fn geometry_overlap_checks_each_disconnected_surface_for_containment() {
    let target = Body::mesh(
        vec![[0.; 3], [8., 0., 0.], [0., 8., 0.], [0., 0., 8.]],
        &serde_json::json!({"triangles":[[0,1,2],[0,1,3],[0,2,3],[1,2,3]]}),
        [0.; 3], &mut 0,
    ).unwrap();
    for x in [6., 1.] {
        // Both triangles are inside the bounding box, but only the second
        // can be inside the tetrahedron. Neither crosses a face.
        let source = Body::mesh(
            vec![[5., 5., 5.], [6., 5., 5.], [5., 6., 5.],
                 [x, 2., 2.], [x, 3., 2.], [x, 2., 3.]],
            &serde_json::json!({"triangles":[[0,1,2],[3,4,5]]}),
            [0.; 3], &mut 0,
        ).unwrap();
        assert_eq!(overlap(&source, &target, 0., &mut 0).unwrap(), x == 1.);
        assert_eq!(overlap(&target, &source, 0., &mut 0).unwrap(), x == 1.);
    }
}

#[test]
fn indexed_nearby_hulls_keep_both_sides_and_clearance_margin() {
    let stack = |offset: f64| FixedGeometry::from_hulls((0..256).map(|i| {
        let x = 20.*i as f64 + if i == 127 { offset } else { offset*3. };
        (0..8).map(|j| [
            x + if j & 1 == 0 { -0.5 } else { 0.5 },
            if j & 2 == 0 { -0.5 } else { 0.5 },
            if j & 4 == 0 { -0.5 } else { 0.5 },
        ]).collect()
    }).collect());
    let (a,b) = (stack(0.),stack(3.000001));
    let mut work = 0;
    let (left,right) = a.nearby_hulls(&b,2.000002,&mut work).unwrap();
    let (left,right) = (left.unwrap(),right.unwrap());
    assert_eq!((left.0.piece_count(),right.0.piece_count()),(1,1));
    assert_eq!(left.0.bounds.low[0],2539.5);
    assert!((right.0.bounds.low[0]-2542.500001).abs()<1e-8);
    assert!(work < 256*256, "indexed search cost {work}");
}

#[test]
fn camera_hull_exit_merges_overlapping_pieces_but_stops_at_gaps() {
    let cube = |x:f64| (0..8).map(|i| [
        x + if i&1==0 {-1.} else {1.},
        if i&2==0 {-1.} else {1.},
        if i&4==0 {-1.} else {1.},
    ]).collect();
    let mesh = FixedGeometry::from_hulls(vec![cube(8.),cube(3.),cube(0.),cube(1.5)]);
    let cast = |limit| mesh.camera_distance([0.;3],[1.,0.,0.],limit,&mut 0).unwrap();
    assert_eq!(cast(3.99),None);
    for limit in [4.,10.] {
        assert!((cast(limit).unwrap()-4.).abs()<1e-6);
    }
}

#[test]
fn remote_hulls_do_not_hide_a_crossed_edge_or_allow_a_blocked_exit() {
    let bar = |i: usize| {
        let (s,c) = (i as f64 * 0.07).sin_cos();
        (0..8).map(|j| {
            let x = if j & 1 == 0 { -4. } else { 4. };
            let y = if j & 2 == 0 { -0.5 } else { 0.5 };
            [x*c-y*s, x*s+y*c, 20.*i as f64 + if j & 4 == 0 { -0.5 } else { 0.5 }]
        }).collect::<Vec<_>>()
    };
    let moving = FixedGeometry::from_hulls(vec![bar(0)]).at_pose(&PosedPrimitive {
        position:[0.,-0.72,0.96], rotation:[0.,0.8,0.6,0.8,-0.36,0.48,0.6,0.48,-0.64],
        shape:1, size:[8.,1.,1.],
    });
    let target = FixedGeometry::from_hulls((0..96).map(bar).rev().collect());
    for (a,b,sign) in [(&moving,&target,1.),(&target,&moving,-1.)] {
        let (_,n,depth) = a.hull_exit(b).expect("remote hulls exhausted the search");
        assert!((depth-0.2).abs()<1e-6,"{depth}");
        assert!(length3(sub3(n,scale3([0.,-0.6,0.8],sign))) < 1e-6);
    }
    // The second cube starts clear but blocks the shortest (+X) exit.
    let cube = |x: f64, y: f64, r: f64| (0..8).map(|i| [
        x + if i & 1 == 0 { -r } else { r },
        y + if i & 2 == 0 { -r } else { r },
        if i & 4 == 0 { -r } else { r },
    ]).collect::<Vec<_>>();
    let part = FixedGeometry::from_hulls(vec![cube(0.85,0.3,0.4)]);
    let mut pieces: Vec<_> = (1..96).map(bar).collect();
    pieces.extend([cube(0.,0.,1.),cube(2.5,0.,1.)]);
    let blocked = FixedGeometry::from_hulls(pieces);
    let (_,n,depth) = part.hull_exit(&blocked).unwrap();
    assert!(length3(sub3(n,[0.,1.,0.]))<1e-6 && (depth-1.1).abs()<1e-6);

    // Interleaved stacks share almost the same overall bounds, but the
    // only near pair is at the base. Keep the initially clear blocker too.
    let mut stack: Vec<_> = (1..96).map(|i| {
        bar(i).into_iter().map(|v| add3(v,[0.,0.,10.])).collect()
    }).collect();
    stack.push(cube(0.85,0.3,0.4));
    let stacked = FixedGeometry::from_hulls(stack);
    for (a,b,sign) in [(&stacked,&blocked,1.),(&blocked,&stacked,-1.)] {
        let (_,n,depth) = a.hull_exit(b).expect("interleaved stacks lost contact");
        assert!(length3(sub3(n,[0.,sign,0.]))<1e-6 && (depth-1.1).abs()<1e-6);
    }
}

#[test]
fn compound_correction_does_not_sweep_a_free_member_through_a_wall() {
    let block = |x: f64, y: f64, z: f64, r: f64| (0..8).map(|i| [
        x + if i & 1 == 0 { -r } else { r },
        y + if i & 2 == 0 { -r } else { r },
        z + if i & 4 == 0 { -r } else { r },
    ]).collect::<Vec<_>>();
    let moving = FixedGeometry::from_hulls(vec![
        block(1.,0.5,0.,1.), block(1.,0.5,10.,0.2),
    ]);
    for (wall_x,wall_y,axis,expected) in [
        (3.,0.5,1,4.5), (3.,1.5,0,4.),
        (1.3,0.5,1,4.5), // flush: slide along the wall, not through it
        (0.7,0.5,0,4.), // separating from a flush wall
        (3.,0.8,0,4.), // grazing the top during the correction
    ] {
        let target = FixedGeometry::from_hulls(vec![
            block(0.,0.,0.,4.), block(wall_x,wall_y,10.,0.1),
        ]);
        for (a,b,sign) in [(&moving,&target,1.),(&target,&moving,-1.)] {
            let (_,n,depth) = a.hull_exit(b).expect("missing unblocked exit");
            assert!((n[axis]-sign).abs()<1e-6, "wall=({wall_x},{wall_y}): {n:?}");
            assert!((depth-expected).abs()<1e-6, "{depth}");
        }
    }
}

#[test]
fn thin_beams_distinguish_flush_contact_from_penetration() {
    let prism = |center: V3, half: V3| (0..8).map(|i| {
        std::array::from_fn(|j| center[j] + if i & (1<<j) == 0 { -half[j] } else { half[j] })
    }).collect::<Vec<V3>>();
    let moving = FixedGeometry::from_hulls(vec![
        prism([1.,0.5,0.],[1.;3]), prism([1.,0.5,100.],[0.025,0.2,60.]),
    ]);
    for (x,y,axis) in [(1.05,0.5,1),(0.95,0.5,0),(3.,0.9,0),(3.,0.8999,1)] {
        let target = FixedGeometry::from_hulls(vec![
            prism([0.;3],[4.;3]), prism([x,y,100.],[0.025,0.2,60.]),
        ]);
        for rotation in [IDENTITY_ROT,[0.8,0.,-0.6,0.,1.,0.,0.6,0.,0.8]] {
            let pose = PosedPrimitive { position:[200.,-72.,-300.], rotation, size:[1.;3], shape:1 };
            let (left,right) = (moving.at_pose(&pose),target.at_pose(&pose));
            for (a,b,sign) in [(&left,&right,1.),(&right,&left,-1.)] {
                let (_,normal,_) = a.hull_exit(b).expect("missing thin beam correction");
                let expected = [rotation[axis],rotation[axis+3],rotation[axis+6]];
                assert!(length3(sub3(normal,scale3(expected,sign)))<1e-6,"({x},{y}): {normal:?}");
            }
        }
    }
}

#[test]
fn deep_compound_exit_rechecks_blockers_beyond_initial_margin() {
    let cube = |x: f64, y: f64, z: f64, r: f64| (0..8).map(|i| [
        x + if i & 1 == 0 { -r } else { r },
        y + if i & 2 == 0 { -r } else { r },
        z + if i & 4 == 0 { -r } else { r },
    ]).collect::<Vec<_>>();
    for scale in [1.,10.] {
        let moving = FixedGeometry::from_hulls(vec![cube(scale,0.5*scale,0.,scale)]);
        let mut pieces: Vec<_> = (1..128).map(|i| cube(0.,0.,20.*i as f64*scale,scale)).collect();
        pieces.push(cube(0.,0.,0.,4.*scale));
        // The nearest face is +X. Its exit is blocked by a piece whose
        // initial clearance is 3 studs or more, outside the first pass.
        pieces.push(cube(6.*scale,0.,0.,scale));
        let target = FixedGeometry::from_hulls(pieces);
        for (a,b,sign) in [(&moving,&target,1.),(&target,&moving,-1.)] {
            let (_,normal,depth) = a.hull_exit(b).expect("deep compound lost contact");
            assert!(length3(sub3(normal,[0.,sign,0.])) < 1e-6, "{normal:?}");
            assert!((depth-4.5*scale).abs() < 1e-6, "{depth}");
        }
    }
}

#[test]
fn triangulated_boxes_skip_redundant_edge_axes() {
    let cube = FixedGeometry::from_hulls(vec![(0..8).map(|i| [
        if i & 1 == 0 { -1. } else { 1. },
        if i & 2 == 0 { -1. } else { 1. },
        if i & 4 == 0 { -1. } else { 1. },
    ]).collect()]);
    let shifted = cube.at_pose(&PosedPrimitive {
        position:[1.7,0.1,0.2],rotation:IDENTITY_ROT,size:[2.;3],shape:1,
    });
    let mut work = 0;
    let (_,normal,depth) = shifted.hull_exit_candidate(&cube,&mut work).unwrap();
    assert!((depth-0.3).abs()<1e-6 && normal[0]>0.999999);
    assert_eq!(work,16);
    let Geometry::Hulls(parts) = &cube.0.geometry else { unreachable!() };
    let mut clipped = parts[0].clone();
    clipped[7] = clipped[0];
    let incomplete = FixedGeometry::from_hulls(vec![clipped]);
    let mut work = 0;
    let _ = shifted.hull_exit_candidate(&incomplete,&mut work);
    assert!(work > 16);
}

#[test]
fn sparse_compound_surfaces_fit_the_clipping_budget() {
    for axis in 0..3 {
        let mesh = FixedGeometry::from_hulls((0..600).map(|i| {
            (0..8).map(|j| {
                let mut p = std::array::from_fn(|k| if j & (1 << k) == 0 { -1. } else { 1. });
                p[axis] += 4. * i as f64;
                p
            }).collect()
        }).collect());
        assert_eq!(mesh.water_faces().map(|f| f.len()), Some(7200), "axis {axis}");
    }
}

#[test]
fn clipped_compound_cache_covers_new_triangles() {
    let mesh = FixedGeometry::from_hulls([0,1].map(|axis| {
        (0..8).map(|j| std::array::from_fn(|k| {
            let half = if k == axis { 4. } else { 1. };
            if j & (1 << k) == 0 { -half } else { half }
        })).collect()
    }).into());
    let reserved = mesh.cache_reservation();
    let faces = mesh.water_faces().unwrap();
    assert!(faces.len() > 24);
    assert!(reserved >= mesh.bytes() + std::mem::size_of_val(faces));
    assert_eq!(reserved, mesh.cache_reservation());
}

#[test]
fn compound_edge_search_stops_at_shared_work_limit() {
    let bars = FixedGeometry::from_hulls((0..32).map(|i| {
        let (s,c) = (i as f64 * 0.07).sin_cos();
        (0..8).map(|j| {
            let x = if j & 1 == 0 { -2. } else { 2. };
            let y = if j & 2 == 0 { -0.5 } else { 0.5 };
            [x*c-y*s, x*s+y*c, 3.*i as f64 + if j & 4 == 0 { -0.5 } else { 0.5 }]
        }).collect()
    }).collect());
    let reserved = bars.cache_reservation();
    assert!(bars.water_faces().is_some());
    assert!(reserved >= bars.bytes() + std::mem::size_of_val(bars.water_faces().unwrap()));
    assert_eq!(reserved, bars.cache_reservation());
    let mut work = 0;
    assert!(bars.exit_along_edges(&bars,f64::INFINITY,&mut work).is_none());
    assert!(work > WORK_LIMIT);
}

#[test]
fn embedded_ball_uses_nearest_hull_plane_and_respects_other_pieces() {
    let cube = |x: f64| (0..8).map(|i| [
        x + if i & 1 == 0 { -1. } else { 1. },
        if i & 2 == 0 { -1. } else { 1. },
        if i & 4 == 0 { -1. } else { 1. },
    ]).collect::<Vec<_>>();
    let ball = PosedPrimitive {
        position: [0.8,0.1,0.], rotation: IDENTITY_ROT, size: [0.6;3], shape: 0,
    };
    let single = FixedGeometry::from_hulls(vec![cube(0.)]);
    let (normal, depth) = single.ball_contact(&ball).unwrap();
    assert!(length3(sub3(normal,[1.,0.,0.])) < 1e-8);
    assert!((depth - 0.5).abs() < 1e-8);
    let compound = FixedGeometry::from_hulls(vec![cube(0.),cube(2.)]);
    let (normal, depth) = compound.ball_contact(&ball).unwrap();
    assert!(length3(sub3(normal,[0.,1.,0.])) < 1e-8);
    assert!((depth - 1.2).abs() < 1e-8);

    let rotate = |[x,y,z]: V3| [0.6*x - 0.8*y, 0.8*x + 0.6*y, z];
    let tilted = FixedGeometry::from_hulls(vec![cube(0.).into_iter().map(rotate).collect()]);
    for x in [0.8, 1., 1.1] {
        let pose = PosedPrimitive { position: rotate([x,0.1,0.]), ..ball };
        let (normal, depth) = tilted.ball_contact(&pose).unwrap();
        assert!(length3(sub3(normal,[0.6,0.8,0.])) < 1e-7);
        assert!((depth - (1.3-x)).abs() < 1e-7);
    }
}

#[test]
fn embedded_primitives_use_oriented_extent_and_skip_blocked_faces() {
    let cube = |x: f64| (0..8).map(|i| [
        x + if i & 1 == 0 { -1. } else { 1. },
        if i & 2 == 0 { -1. } else { 1. },
        if i & 4 == 0 { -1. } else { 1. },
    ]).collect::<Vec<_>>();
    let single = FixedGeometry::from_hulls(vec![cube(0.)]);
    let compound = FixedGeometry::from_hulls(vec![cube(0.),cube(2.)]);
    for shape in 1..=4 {
        let part = PosedPrimitive {
            position: [0.85,0.35,0.], rotation: [0.,-1.,0.,1.,0.,0.,0.,0.,1.],
            size: [0.4,0.6,0.6], shape,
        };
        for (target, axis, expected) in [(&single,0,0.45), (&compound,1,0.85)] {
            let (point,n,depth) = target.primitive_contact(&part).expect("missing hull contact");
            assert!((n[axis]-1.).abs()<1e-7, "shape {shape}: {n:?}");
            assert!((point[axis]-1.).abs()<1e-7);
            assert!((depth-expected).abs()<1e-7, "shape {shape}: {depth}");
            for (extra, overlaps) in [(-1e-4,true),(1e-4,false)] {
                let position = add3(part.position,scale3(n,depth+extra));
                assert_eq!(target.overlaps(&PosedPrimitive { position,..part }), Some(overlaps));
            }
        }
    }
}

#[test]
fn owned_compound_mesh_translation_merges_simultaneous_piece_hits() {
    let feet = |half: f64| FixedGeometry::from_hulls([-8.,8.].map(|x| {
        (0..8).map(|i| [x + if i&1==0 {-half} else {half},
            if i&2==0 {-1.} else {1.}, if i&4==0 {-2.} else {2.}]).collect()
    }).into());
    let moving = PosedPrimitive {position:[0.,0.,-40.],size:[24.,2.,4.],shape:1,
        rotation:[0.,0.,-1.,0.,1.,0.,1.,0.,0.]};
    let target = PosedPrimitive {position:[0.;3],..moving};
    // Two feet crossing two others: the middle two piece hits coincide.
    // Narrower feet leave three distinct runs.
    for (half,expected) in [(4.,1),(2.,3)] {
        let mesh = feet(half);
        assert_eq!(FixedGeometry::translation_runs(&moving,Some(&mesh),[0.,0.,40.],
            &target,Some(&mesh)),Some(expected));
    }
}

struct FluidSurface {
    faces: Box<[[V3;3]]>,
    moments: std::sync::OnceLock<Option<(f64,V3,[V3;3])>>,
}

/// Immutable world-space geometry for a single fixed part. The stepper
/// loads these only after a broad-phase hit and drops them on part edits.
pub(crate) struct FixedGeometry(Body, std::sync::OnceLock<Option<Box<FluidSurface>>>, Option<Box<PieceIndex>>);

// One rotating sweep can probe many poses of the same pair. Keep the
// target index and moving vertex storage only for the lifetime of the sweep.
pub(in crate::rust_host) struct MeshGapSearch<'a> {
    target: &'a Body,
    source: &'a Body,
    index: PieceIndex,
    vertices: Vec<V3>,
}

// Keep the target in its own frame across sensor samples. Rebuilding the
// interval index for every midpoint can exhaust the visit budget before
// a late crossing, even when the two meshes have few nearby pieces.
pub(in crate::rust_host) struct MeshSensor<'a> {
    target: &'a FixedGeometry,
    source: &'a FixedGeometry,
    index: Option<PieceIndex>,
    posed: Option<(PosedPrimitive, FixedGeometry)>,
}

impl MeshSensor<'_> {
    pub(in crate::rust_host) fn within(&mut self, pose: &PosedPrimitive, margin: f64,
        work: &mut usize) -> Option<bool> {
        let (last, posed) = self.posed.get_or_insert_with(|| (*pose, self.source.at_pose(pose)));
        let body = &mut posed.0;
        // The broad margin and exact check often use the same midpoint.
        if last.position != pose.position || last.rotation != pose.rotation {
            let transform = |p| pose_vertex(pose,p);
            body.center = transform(self.source.0.center);
            body.bounds = match (&self.source.0.geometry, &mut body.geometry) {
                (Geometry::Mesh(src), Geometry::Mesh(dst)) => {
                    for (out,&p) in dst.vertices.iter_mut().zip(&src.vertices) { *out = transform(p); }
                    vertex_bounds(&dst.vertices)
                }
                (Geometry::Hulls(src), Geometry::Hulls(dst)) => {
                    for (out,&p) in dst.iter_mut().flatten().zip(src.iter().flatten()) { *out = transform(p); }
                    vertex_bounds(dst.iter().flatten())
                }
                _ => unreachable!("sensor topology is fixed for the sweep"),
            };
            *last = *pose;
        }
        if !body.bounds.overlaps(self.target.0.bounds, margin + CONTACT_EPS) { return Some(false); }
        let index = if let Some(cached) = self.target.2.as_deref() {
            cached
        } else {
            if self.index.is_none() {
                self.index = Some(PieceIndex::new(body,&self.target.0,work).ok()?);
            }
            self.index.as_ref()?
        };
        overlap_volumes::<true>(body,&self.target.0,margin,work,Some(index)).ok()
    }
}

fn pose_vertex(pose: &PosedPrimitive, p: V3) -> V3 {
    let r = pose.rotation;
    std::array::from_fn(|i| pose.position[i] + r[3*i]*p[0] + r[3*i+1]*p[1] + r[3*i+2]*p[2])
}
impl std::fmt::Debug for FixedGeometry {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.debug_struct("FixedGeometry").field("pieces",&self.0.piece_count()).finish()
    }
}
impl FixedGeometry {
    pub(in crate::rust_host) fn visit_collision_vertices(&self, mut visit: impl FnMut(V3)) {
        match &self.0.geometry {
            Geometry::Mesh(mesh) => {
                for face in mesh.faces.iter() {
                    for &i in face { visit(mesh.vertices[i]); }
                }
            }
            Geometry::Hulls(hulls) => hulls.iter().flatten().copied().for_each(visit),
            Geometry::Primitive(_) => {}
        }
    }

    // A translating convex pair has one closed contact interval. Cast from
    // both ends, then union the intervals across all convex piece pairs.
    pub(in crate::rust_host) fn translation_runs(
        part: &PosedPrimitive, source: Option<&Self>, end: V3,
        post: &PosedPrimitive, target: Option<&Self>,
    ) -> Option<usize> {
        Self::translation_visits(part,source,end,post,target).map(|v|v.0)
    }

    // Count runs and retain boundary occupancy so adjacent substeps only
    // merge when the same visit actually spans the boundary.
    pub(in crate::rust_host) fn translation_visits(
        part: &PosedPrimitive, source: Option<&Self>, end: V3,
        post: &PosedPrimitive, target: Option<&Self>,
    ) -> Option<(usize,bool,bool)> {
        let mut intervals = Vec::new();
        let length = Self::translation_intervals(part, source, end, post, target, &mut intervals)?;
        Some(Self::merged_visits(&mut intervals, length))
    }

    // Terrain cells share a touch identity. Collect their intervals on
    // the same distance axis before counting distinct visits.
    pub(in crate::rust_host) fn translation_intervals(
        part: &PosedPrimitive, source: Option<&Self>, end: V3,
        post: &PosedPrimitive, target: Option<&Self>, intervals: &mut Vec<(f64,f64)>,
    ) -> Option<f64> {
        Self::sweep_intervals::<false>(part,source,end,post,target,intervals)
    }

    pub(in crate::rust_host) fn placement_intervals(
        part: &PosedPrimitive, source: Option<&Self>, end: V3,
        post: &PosedPrimitive, target: Option<&Self>, intervals: &mut Vec<(f64,f64)>,
    ) -> Option<f64> {
        Self::sweep_intervals::<true>(part,source,end,post,target,intervals)
    }

    fn sweep_intervals<const PLACEMENT: bool>(
        part: &PosedPrimitive, source: Option<&Self>, end: V3,
        post: &PosedPrimitive, target: Option<&Self>, intervals: &mut Vec<(f64,f64)>,
    ) -> Option<f64> {
        // A visit spans the interior of welded shells as well as ordinary solids.
        let closed = [source, target].into_iter().flatten().any(|m|
            matches!(&m.0.geometry, Geometry::Mesh(mesh) if mesh.closed || mesh.welded_shell));
        let first = intervals.len();
        let delta = sub3(end,part.position);
        let length = length3(delta);
        if length < 1e-9 { return None; }
        let direction = scale3(delta,length.recip());
        // Sensors count sliding contact, but placement allows flush faces.
        // Check a slightly inset primitive at the midpoint of each convex
        // interval, retaining the original entry and exit for the lift.
        let inset = |p:&PosedPrimitive| PosedPrimitive {
            size:p.size.map(|s| (s-8.*CONTACT_EPS).max(0.)), ..*p
        };
        let inner_post = (PLACEMENT && target.is_none()).then(|| Self::source(&inset(post)));
        let body = |pose: &PosedPrimitive, mesh: Option<&Self>| {
            mesh.map_or_else(|| Self::source(pose), |m| m.at_pose(pose).0)
        };
        let a = body(part,source);
        let b = body(&PosedPrimitive { position:end, ..*part },source);
        // Scene meshes and centered terrain already have the sweep frame.
        // Borrow their vertices and index instead of allocating a posed
        // copy per moving member. Never reuse an index after transforming.
        let posed;
        let (fixed,cached) = match target {
            Some(m) if post.position == [0.;3] && post.rotation == IDENTITY_ROT =>
                (&m.0,m.2.as_deref()),
            _ => {
                posed = body(post,target);
                (&posed,None)
            }
        };
        let forward = Motion { center:part.position, direction, length, gradient:0., margin:0. };
        let reverse = Motion { center:end, direction:scale3(direction,-1.), ..forward };
        let mut work = 0;
        // A sparse mesh pair can have many more face pairs than potential
        // contacts. Bound the cheap scans separately from the exact sweeps.
        const MAX_PAIRS: usize = 16384;
        let mut candidates = 0;
        let large = a.piece_count().saturating_mul(fixed.piece_count()) > MAX_PAIRS;
        if large { charge(&mut work, a.piece_count()).ok()?; }
        let built;
        let index = if let Some(index) = cached { index } else {
            built = PieceIndex::new(&a, fixed, &mut work).ok()?;
            &built
        };
        for i in 0..a.piece_count() {
            let moving = a.piece(i);
            let swept = moving.bounds().swept_to(part.position,direction,length,length,0.,0.);
            if PLACEMENT && swept.grazes_side(fixed.bounds) { continue; }
            if large && !swept.overlaps(fixed.bounds, CONTACT_EPS) { continue; }
            // Intervals are merged by distance, independent of face order.
            for j in PieceIndex::candidates(&index.spans,index.split,index.axis,index.secondary,
                swept,CONTACT_EPS,fixed.piece_count(),&mut work).ok()? {
                if large { charge(&mut work, 1).ok()?; }
                let piece = fixed.piece(j);
                if !swept.overlaps(piece.bounds(),CONTACT_EPS) { continue; }
                if PLACEMENT && a.bounds.grazes_side(piece.bounds()) { continue; }
                candidates += 1;
                if candidates > MAX_PAIRS { return None; }
                let Some(entry) = sweep_pair(moving,piece,forward,length,&mut work).ok()? else { continue };
                if PLACEMENT && source.is_some() && target.is_some()
                    && (piece.grazes_projected_edge(moving,&a,&mut work)
                        || moving.grazes_projected_edge(piece,fixed,&mut work)) { continue; }
                let exit = length - sweep_pair(b.piece(i),piece,reverse,length,&mut work).ok()??.distance;
                if exit + CONTACT_EPS < entry.distance { return None; }
                if PLACEMENT && (source.is_none() || target.is_none()) {
                    let shift = scale3(direction,(entry.distance+exit)*0.5);
                    let distance = if source.is_none() {
                        let probe = Self::source(&PosedPrimitive {
                            position:add3(part.position,shift), ..inset(part)
                        });
                        piece_distance(probe.piece(0),piece,&mut work)
                    } else {
                        // Move the primitive backwards rather than copying
                        // all moving mesh vertices for each candidate face.
                        let probe = Self::source(&PosedPrimitive {
                            position:sub3(post.position,shift), ..inset(post)
                        });
                        piece_distance(moving,probe.piece(0),&mut work)
                    };
                    if distance.ok()? > CONTACT_EPS { continue; }
                }
                if intervals.len() >= 16384 { return None; }
                intervals.push((entry.distance,exit));
            }
        }
        if closed {
            // Face contacts partition the sweep into stretches of constant
            // containment. Probe each uncovered stretch once: a completely
            // enclosed piece can miss every face, even for the entire sweep.
            // Restrict sorting to this pair (terrain callers accumulate runs).
            let last = intervals.len();
            intervals[first..last].sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut cursor = 0_f64;
            let mut run_start = 0_f64;
            let mut write = first;
            for slot in first..=last {
                let (start, stop) = if slot == last { (length, length) } else { intervals[slot] };
                if start > cursor + CONTACT_EPS {
                    let position = add3(part.position, scale3(direction, (cursor + start) * 0.5));
                    let inner = if PLACEMENT && source.is_none() { inset(part) } else { *part };
                    let mut probe = body(&PosedPrimitive { position, ..inner }, source);
                    if PLACEMENT && source.is_some() && target.is_some() {
                        // A flush side must not fill a gap between hits.
                        probe.inset_placement_sides();
                    }
                    let against = inner_post.as_ref().unwrap_or(fixed);
                    if !overlap_volumes::<true>(&probe,against,0.,&mut work,Some(index)).ok()? {
                        if cursor > run_start {
                            intervals[write] = (run_start, cursor);
                            write += 1;
                        }
                        run_start = start;
                    }
                }
                cursor = cursor.max(stop);
            }
            intervals.truncate(write);
            if cursor > run_start {
                if intervals.len() >= 16384 { return None; }
                intervals.push((run_start, cursor));
            }
        }
        Some(length)
    }

    pub(in crate::rust_host) fn merged_visits(
        intervals: &mut [(f64,f64)], length: f64,
    ) -> (usize,bool,bool) {
        intervals.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        let starts = intervals.first().is_some_and(|v|v.0 <= CONTACT_EPS);
        let mut runs = 0;
        let mut last = f64::NEG_INFINITY;
        // Compact in place so event dispatch can reuse the exact run boundaries.
        for i in 0..intervals.len() {
            let (lo,hi) = intervals[i];
            if runs == 0 || lo > last + CONTACT_EPS {
                intervals[runs] = (lo,hi);
                runs += 1;
            }
            last = last.max(hi);
            intervals[runs-1].1 = last;
        }
        (runs,starts,last >= length-CONTACT_EPS)
    }

    pub(in crate::rust_host) fn primitives_within(a:&PosedPrimitive,b:&PosedPrimitive,margin:f64)->Option<bool> {
        overlap(&Self::source(a),&Self::source(b),margin,&mut 0).ok()
    }
    pub(in crate::rust_host) fn water_faces(&self) -> Option<&[[V3;3]]> {
        Some(&self.fluid_surface()?.faces)
    }
    fn fluid_surface(&self) -> Option<&FluidSurface> {
        self.1.get_or_init(|| {
            let Geometry::Hulls(pieces) = &self.0.geometry else { return None };
            let mut work = 0;
            let mut index = PieceIndex::new(&self.0, &self.0, &mut work).ok()?;
            let faces = crate::rust_host::editable::water_faces(pieces, |low, high, margin, ids| {
                ids.clear();
                ids.extend(index.query(Bounds { low, high }, margin, pieces.len(), &mut work).ok()?);
                Some(())
            })?;
            Some(Box::new(FluidSurface { faces, moments: Default::default() }))
        }).as_deref()
    }
    pub(crate) fn solid_moments(&self) -> Option<(f64,V3,[V3;3])> {
        let surface = self.fluid_surface()?;
        *surface.moments.get_or_init(|| Self::integrate_moments(&surface.faces))
    }
    fn integrate_moments(faces: &[[V3;3]]) -> Option<(f64,V3,[V3;3])> {
        // Signed tetrahedra from the origin to each exterior face. The
        // common factor of six cancels in the normalized moments.
        let mut volume = 0.;
        let mut first = [0.;3];
        let mut magnitude = [0.;3];
        let mut second = [[0.;3];3];
        for &[a,b,c] in faces {
            let weight = dot3(a,cross(b,c));
            let sum = add3(add3(a,b),c);
            volume += weight;
            for i in 0..3 {
                let moment = weight*sum[i];
                first[i] += moment;
                magnitude[i] += moment.abs();
                for j in i..3 {
                    second[i][j] += weight*(sum[i]*sum[j]+a[i]*a[j]+b[i]*b[j]+c[i]*c[j]);
                }
            }
        }
        if !volume.is_finite() || volume == 0. { return None; }
        // Symmetric hulls must not acquire a lever arm from roundoff in
        // cancelling tetrahedra. Scale the tolerance by the actual terms
        // so a small but resolved asymmetric offset still produces torque.
        let center: V3 = std::array::from_fn(|i| {
            if first[i].abs() <= 8.*f64::EPSILON*magnitude[i] { 0. }
            else { first[i]/(4.*volume) }
        });
        if !center.iter().all(|v| v.is_finite()) { return None; }
        let covariance = std::array::from_fn(|i| std::array::from_fn(|j|
            second[i.min(j)][i.max(j)]/(20.*volume)-center[i]*center[j]));
        Some((volume.abs()/6.,center,covariance))
    }

    // Fluid-only consumers do not need to retain the source hull vertices.
    pub(in crate::rust_host) fn into_fluid_faces(self) -> Option<Box<[[V3;3]]>> {
        self.water_faces()?;
        Some(self.1.into_inner().flatten()?.faces)
    }
    pub(in crate::rust_host) fn query_mesh(ctx: &WorldRef, id: &str, work: &mut usize)
        -> mlua::Result<Option<Self>> {
        Self::query_mesh_at(ctx,id,None,work)
    }

    // Camera rays already have a local origin and direction. Keep the
    // mesh in that frame so its index doesn't widen as the part rotates.
    pub(in crate::rust_host) fn camera_mesh(ctx: &WorldRef, id: &str, work: &mut usize)
        -> mlua::Result<Option<Self>> {
        Self::query_mesh_at(ctx,id,Some(CFrameValue::new([0.;3],IDENTITY_ROT)),work)
    }

    fn query_mesh_at(ctx: &WorldRef, id: &str, pose: Option<CFrameValue>, work: &mut usize)
        -> mlua::Result<Option<Self>> {
        if !moving_mesh(&ctx.borrow(), id) { return Ok(None); }
        let body = Body::load(ctx, id, pose, None, work)?;
        Ok((!matches!(body.geometry, Geometry::Primitive(_))).then_some(Self(body, Default::default(), None)))
    }

    pub(in crate::rust_host) fn closed_shell(&self) -> bool {
        matches!(&self.0.geometry, Geometry::Mesh(m) if m.closed)
    }

    // Baked parts can touch along a welded edge. For volume checks, pairs
    // of coincident edge uses cancel; still reject any unpaired boundary.
    pub(in crate::rust_host) fn volume_mesh(ctx: &WorldRef, id: &str, work: &mut usize)
        -> mlua::Result<Option<Self>> {
        let Some(mut geometry) = Self::query_mesh(ctx,id,work)? else { return Ok(None) };
        geometry.0.use_welded_volume();
        Ok(Some(geometry))
    }

    pub(in crate::rust_host) fn navigation_mesh(ctx: &WorldRef, id: &str, work: &mut usize,
        index_budget: &mut usize, zone: bool)
        -> mlua::Result<Option<Self>> {
        let Some(mut geometry) = Self::volume_mesh(ctx,id,work)? else { return Ok(None) };
        // Open obstacles only emit individual faces. Zones and closed
        // shells also test the whole mesh repeatedly at route samples.
        if zone || geometry.closed_shell() {
            geometry.index_navigation(index_budget);
        }
        Ok(Some(geometry))
    }

    fn index_navigation(&mut self, remaining: &mut usize) {
        let before = self.bytes();
        self.index_triangles(before.saturating_add(*remaining));
        *remaining -= self.bytes() - before;
    }

    pub(in crate::rust_host) fn interior(&self, point: V3) -> bool {
        match self.2.as_deref() {
            Some(index) => self.0.contains_indexed(point, &mut 0, index),
            None => self.0.contains(point, &mut 0),
        }.unwrap_or(true)
    }

    pub(in crate::rust_host) fn navigation_pieces(&self)
        -> impl ExactSizeIterator<Item=(V3,V3,Option<[V3;3]>)> + '_ {
        (0..self.0.piece_count()).map(|i| {
            let piece = self.0.piece(i);
            let bounds = piece.bounds();
            let triangle = match piece { Piece::Triangle(t) => Some(t), _ => None };
            (bounds.low, bounds.high, triangle)
        })
    }

    pub(in crate::rust_host) fn navigation_hull_faces(&self, index: usize) -> Box<[[V3;3]]> {
        let Geometry::Hulls(pieces) = &self.0.geometry else { return Box::default() };
        // A single convex piece has no neighbours to clip against. Keep
        // only outward faces that can supply its upper vertical boundary.
        let Some(faces) = crate::rust_host::editable::water_faces(
            &pieces[index..=index], |_, _, _, _| Some(()),
        ) else { return Box::default() };
        let mut faces = faces.into_vec();
        faces.retain(|[a,b,c]| (b[2]-a[2])*(c[0]-a[0]) > (b[0]-a[0])*(c[2]-a[2]));
        faces.into_boxed_slice()
    }

    pub(in crate::rust_host) fn hull_column(&self, index: usize, x:f64, z:f64) -> Option<(f64,f64,f64)> {
        let piece = self.0.piece(index);
        let bounds = self.0.bounds;
        let extent = bounds.high[1] - bounds.low[1] + 2.;
        let cast = |y, sign| {
            let center = [x,y,z];
            let point = Body::primitive(CFrameValue::new(center,IDENTITY_ROT),[0.;3],0);
            let motion = Motion { center, direction:[0.,sign,0.], length:extent, gradient:0., margin:0. };
            let hit = sweep_pair(point.piece(0),piece,motion,extent,&mut 0).ok()??;
            Some((y + sign*hit.distance, hit.normal[1].abs()))
        };
        let (top, up) = cast(bounds.high[1]+1.,-1.)?;
        Some((cast(bounds.low[1]-1.,1.)?.0, top, up))
    }

    pub(in crate::rust_host) fn clearance_blocked(&self, index:Option<usize>, x:f64,z:f64,
        radius:f64, low:f64, high:f64) -> bool {
        // Primitive cylinders extend along local X. Rotate X onto world Y.
        let frame = CFrameValue::new([x,(low+high)*0.5,z],[0.,-1.,0.,1.,0.,0.,0.,0.,1.]);
        let agent = Body::primitive(frame,[(high-low)*0.5,radius,radius],2);
        match index {
            Some(i) => piece_distance(agent.piece(0),self.0.piece(i),&mut 0)
                .map_or(true, |d| d <= CONTACT_EPS),
            None => overlap_indexed(&agent,&self.0,0.,&mut 0,self.2.as_deref()).unwrap_or(true),
        }
    }

    // Reuse a query-local face index for many camera segments. Only
    // build it after the first miss, since any hit ends this part's scan.
    pub(in crate::rust_host) fn camera_occluder(&self, count: usize)
        -> impl FnMut(V3,V3,f64,&mut usize) -> mlua::Result<bool> + '_ {
        let mut index = PieceIndex::default();
        let mut attempted = false;
        move |origin,direction,limit,work| {
            let Geometry::Mesh(mesh) = &self.0.geometry else {
                return Ok(self.camera_distance(origin,direction,limit,work)?.is_some());
            };
            if Self::camera_faces(mesh, self.0.bounds, &index, origin, direction, limit, true, work)?.is_some() {
                return Ok(true);
            }
            if !attempted && count >= 32 {
                attempted = true;
                index = PieceIndex::for_queries(count,&self.0,work)?;
            }
            Ok(false)
        }
    }

    pub(super) fn terrain_rays(ctx: &WorldRef, id: &str, data: &Json, origin: V3,
        count: usize, work: &mut usize)
        -> mlua::Result<impl Fn(V3, f64, &mut usize) -> mlua::Result<Option<f64>> + use<>> {
        let raw = data["vertices"].as_array().filter(|a| !a.is_empty() && a.len() <= 65536)
            .ok_or_else(|| err("decoded collision mesh size is invalid"))?;
        let triangles = data["triangles"].as_array().filter(|a| !a.is_empty() && a.len() <= 131072)
            .ok_or_else(|| err("decoded collision mesh size is invalid"))?;
        charge(work, raw.len() + triangles.len())?;
        let (vertices, pose) = mesh_query_points(ctx, id, raw, data["local_scaled"] == true)?;
        let origin = pose.as_ref().map_or(origin, |cf| mul_t(cf.rotation, sub3(origin, cf.position)));
        let faces = triangles.iter().map(|face| checked_triangle(&vertices, face, [1.;3]))
            .collect::<mlua::Result<Vec<_>>>()?;
        // Double-sided surface rays don't require a closed-shell edge map.
        let bounds = vertex_bounds(&vertices);
        let mesh = Mesh { vertices, faces: std::sync::Arc::new(faces), closed: false, welded_shell: false };
        let body = Body { center: [0.;3], bounds, geometry: Geometry::Mesh(mesh) };
        let index = PieceIndex::for_queries(count, &body, work)?;
        let Geometry::Mesh(mesh) = body.geometry else { unreachable!() };
        Ok(move |direction: V3, limit, work: &mut usize| {
            let d = pose.as_ref().map_or(direction, |cf| mul_t(cf.rotation, direction));
            Self::camera_faces(&mesh, bounds, &index, origin, d, limit, false, work)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn camera_faces(mesh: &Mesh, bounds: Bounds, index: &PieceIndex, origin: V3,
        direction: V3, limit: f64, any_hit: bool, work: &mut usize) -> mlua::Result<Option<f64>> {
        let (mut near,mut far) = (0.0_f64,limit);
        for i in 0..3 {
            let low = bounds.low[i]-CONTACT_EPS-origin[i];
            let high = bounds.high[i]+CONTACT_EPS-origin[i];
            if direction[i] == 0. {
                if low > 0. || high < 0. { return Ok(None); }
                continue;
            }
            let a = low/direction[i];
            let b = high/direction[i];
            near = near.max(a.min(b));
            far = far.min(a.max(b));
            if near > far { return Ok(None); }
        }
        let start = add3(origin,scale3(direction,near));
        let end = add3(origin,scale3(direction,far));
        // Ordinary meshes can stop at the first obstruction. Welded
        // faces need all crossings to cancel internal boundaries.
        let mut crossings = Vec::new();
        let mut best = None;
        let segment = Bounds {
            low: std::array::from_fn(|i| start[i].min(end[i])),
            high: std::array::from_fn(|i| start[i].max(end[i])),
        };
        for id in PieceIndex::candidates(&index.spans, index.split, index.axis, index.secondary,
            segment, CONTACT_EPS, mesh.faces.len(), work)? {
            charge(work,1)?;
            let [a,b,c] = mesh.faces[id].map(|i|mesh.vertices[i]);
            if mesh.welded_shell {
                if let Some((t,_)) = triangle_hit::<true>(origin,direction,a,b,c,limit) {
                    crossings.push(t);
                }
            } else if let Some((t, _)) = ray_triangle(origin,direction,a,b,c,best.unwrap_or(limit)) {
                if any_hit { return Ok(Some(t)); }
                best = Some(t);
            }
        }
        if mesh.welded_shell {
            crossings.sort_unstable_by(f64::total_cmp);
            retain_mesh_crossings(&mut crossings, |t| t);
            return Ok(crossings.first().copied());
        }
        Ok(best)
    }

    pub(in crate::rust_host) fn camera_distance(&self, origin: V3, direction: V3,
        limit: f64, work: &mut usize) -> mlua::Result<Option<f64>> {
        if limit <= 0. { return Ok(None); }
        if let Geometry::Mesh(mesh) = &self.0.geometry {
            return Self::camera_faces(mesh,self.0.bounds,&PieceIndex::default(),
                origin,direction,limit,false,work);
        }
        let point = Body::primitive(CFrameValue::new(origin,IDENTITY_ROT),[0.;3],0);
        let motion = Motion { center:origin, direction, length:limit, gradient:0., margin:0. };
        let Some(first) = sweep_pieces(&point,&self.0,motion,limit,true,work)? else {
            return Ok(None);
        };
        if first.distance > 0. { return Ok(Some(first.distance)); }
        let (exit,_) = Self::hull_boundaries(&self.0,&point,motion,work)?;
        Ok(segment_distance(exit,limit))
    }

    // Cameras need the first exit; workspace rays need the next entry.
    fn hull_boundaries(body: &Body, point: &Body, motion: Motion, work: &mut usize)
        -> mlua::Result<(f64,Option<(f64,V3)>)> {
        let Motion { center: origin, direction, length: limit, .. } = motion;
        // Start each reverse sweep
        // beyond the hull, not at the target (which may still be inside).
        // Merge connected intervals so a compound's internal faces are
        // invisible, without crossing any gap to a separate piece.
        let mut spans = Vec::new();
        let mut exit = 0_f64;
        for i in 0..body.piece_count() {
            let piece = body.piece(i);
            let Some(entry) = sweep_pair(point.piece(0),piece,motion,limit,work)? else { continue };
            let far = dot3(sub3(piece.support(direction),origin),direction).max(0.) + 1.;
            let end = add3(origin,scale3(direction,far));
            let reverse = Motion { center:end, direction:scale3(direction,-1.), length:far, ..motion };
            let back = Body::primitive(CFrameValue::new(end,IDENTITY_ROT),[0.;3],0);
            let Some(hit) = sweep_pair(back.piece(0),piece,reverse,far,work)? else { continue };
            let stop = far-hit.distance;
            if entry.distance == 0. { exit = exit.max(stop); }
            else { spans.push((entry.distance,stop,entry.normal)); }
        }
        spans.sort_unstable_by(|a,b| a.0.total_cmp(&b.0));
        for (start,stop,normal) in spans {
            if start > exit+CONTACT_EPS { return Ok((exit,Some((start,normal)))); }
            exit = exit.max(stop);
        }
        Ok((exit,None))
    }

    pub(super) fn ray_fidelity(ctx: &WorldRef, id: &str) -> Option<i64> {
        Body::fidelity(ctx,id)
    }

    pub(super) fn ray_hull(ctx: &WorldRef, id: &str, origin: V3, direction: V3,
        limit: f64, work: &mut usize, blocked_origin: Option<&mut bool>) -> mlua::Result<Option<(f64,V3)>> {
        if limit <= 0. && blocked_origin.is_none() { return Ok(None); }
        let body = Body::load(ctx,id,None,None,work)?;
        if let Some(blocked) = blocked_origin {
            if body.contains(origin, work)? {
                *blocked = true;
                return Ok(None);
            }
        }
        if limit <= 0. { return Ok(None); }
        if let Geometry::Primitive(p) = &body.geometry {
            return Ok(ray_box(origin, direction, &p.frame, p.half, limit)
                .filter(|(_, n)| !leaves_part(*n, direction)));
        }
        let point = Body::primitive(CFrameValue::new(origin,IDENTITY_ROT),[0.;3],0);
        let motion = Motion { center:origin, direction, length:limit, gradient:0., margin:0. };
        let Some(first) = sweep_pieces(&point,&body,motion,limit,true,work)? else { return Ok(None) };
        if first.distance > 0. { return Ok(Some((first.distance,first.normal))); }
        if body.piece_count()==1 { return Ok(None); }
        Ok(Self::hull_boundaries(&body,&point,motion,work)?.1)
    }
    pub(in crate::rust_host) fn contact_piece_count(&self) -> usize {
        self.0.piece_count()
    }

    pub(in crate::rust_host) fn compound_hulls(&self) -> bool {
        matches!(&self.0.geometry, Geometry::Hulls(parts) if parts.len() > 1)
    }

    // A clear plane between triangles proves the shells are independent.
    // Never separate nested surfaces: parity inside a cavity needs both.
    pub(in crate::rust_host) fn sensor_islands(&self, work:&mut usize) -> Option<Vec<Self>> {
        let Geometry::Mesh(mesh) = &self.0.geometry else { return None };
        let n = mesh.faces.len();
        if n < 2 { return None; }
        // A single triangle spanning a projection rules out a gap on
        // that axis. A rotated mesh may still have a diagonal gap.
        let mut spans = [false;3];
        for face in mesh.faces.iter().take(12) {
            for axis in 0..3 {
                let [a,b,c] = face.map(|j|mesh.vertices[j][axis]);
                spans[axis] |= a.min(b).min(c) <= self.0.bounds.low[axis]
                    && a.max(b).max(c) >= self.0.bounds.high[axis];
            }
        }
        let cost = n * (n.ilog2() as usize + 2);
        // Leave most of the query budget available for actual overlaps.
        let limit = *work + WORK_LIMIT.saturating_sub(*work)/4;
        if cost > limit.saturating_sub(*work) { return None; }
        let mut axes = Vec::with_capacity(9);
        for axis in 0..3 {
            if !spans[axis] {
                let mut dir = [0.;3];
                dir[axis] = 1.;
                axes.push(dir);
            }
        }
        // Sample across the face list rather than assuming adjacent
        // triangles belong to different planes. Opposite normals give
        // identical partitions. Keep the projection work bounded.
        let samples = n.min(24);
        for i in 0..samples {
            let [a,b,c] = mesh.faces[i*n/samples].map(|j| mesh.vertices[j]);
            let normal = cross(sub3(b,a),sub3(c,a));
            let len = length3(normal);
            if len <= 1e-12 { continue; }
            let dir = scale3(normal,1./len);
            if dir.iter().any(|v| v.abs() >= 1.-1e-12)
                || axes.iter().any(|&v| dot3(v,dir).abs() >= 1.-1e-12) { continue; }
            axes.push(dir);
            if axes.len() == 9 { break; }
        }
        if axes.is_empty() { return None; }
        let mut order: Vec<_> = (0..n).collect();
        let mut groups = vec![0usize;n];
        let mut count = 1;
        let mut intervals = Vec::with_capacity(n);
        for axis in axes {
            if cost > limit.saturating_sub(*work) { break; }
            *work += cost;
            intervals.clear();
            intervals.extend(mesh.faces.iter().map(|face| {
                let [a,b,c] = face.map(|j| dot3(sub3(mesh.vertices[j],self.0.bounds.low),axis));
                (a.min(b).min(c),a.max(b).max(c))
            }));
            order.sort_unstable_by(|&a,&b| groups[a].cmp(&groups[b])
                .then_with(||intervals[a].0.total_cmp(&intervals[b].0)));
            let mut previous = None;
            let mut high = f64::NEG_INFINITY;
            count = 0;
            for &i in &order {
                let (lo,hi) = intervals[i];
                if previous != Some(groups[i]) || lo > high + CONTACT_EPS {
                    count += 1;
                    high = hi;
                } else { high = high.max(hi); }
                previous = Some(groups[i]);
                groups[i] = count-1;
            }
        }
        if count == 1 { return None; }
        let mut parts: Vec<_> = (0..count).map(|_| (Vec::new(),Vec::new())).collect();
        let mut remap = vec![usize::MAX;mesh.vertices.len()];
        for (face,group) in mesh.faces.iter().zip(groups) {
            let (vertices,faces) = &mut parts[group];
            faces.push(face.map(|i| {
                if remap[i]==usize::MAX {
                    remap[i]=vertices.len();
                    vertices.push(mesh.vertices[i]);
                }
                remap[i]
            }));
        }
        Some(parts.into_iter().map(|(vertices,faces)| {
            let bounds = vertex_bounds(&vertices);
            let geometry = Geometry::Mesh(Mesh {vertices,faces:std::sync::Arc::new(faces),
                closed:mesh.closed,welded_shell:mesh.welded_shell});
            Self(Body {geometry,bounds,center:self.0.center},Default::default(),None)
        }).collect())
    }

    pub(in crate::rust_host) fn sensor_hulls(&self,work:&mut usize)
        -> Option<impl Iterator<Item=(&[V3],V3,V3)> + '_> {
        let Geometry::Hulls(parts) = &self.0.geometry else { return None };
        // Count even the rejected hulls. Two sparse compound sensors can
        // otherwise do quadratic work before any narrow-phase query.
        charge(work,parts.len()).ok()?;
        let batches = parts.iter().map(|h| h.len().div_ceil(8)).sum();
        charge(work,batches).ok()?;
        Some(parts.iter().map(|h| {
            let bounds = vertex_bounds(h);
            (h.as_slice(),bounds.low,bounds.high)
        }))
    }

    #[cfg(test)]
    pub(in crate::rust_host) fn test_triangles(vertices: Vec<V3>, faces: Vec<[usize;3]>) -> Self {
        let data = serde_json::json!({"triangles":faces});
        Self(Body::mesh(vertices,&data,[0.;3],&mut 0).unwrap(),Default::default(), None)
    }

    pub(crate) fn from_hulls(hulls: Vec<Vec<V3>>) -> Self {
        let bounds=vertex_bounds(hulls.iter().flatten());
        Self(Body {
            center: [0.; 3],
            bounds,
            geometry: Geometry::Hulls(hulls),
        }, Default::default(), None)
    }
    pub(in crate::rust_host) fn supports_point(&self,p:V3,tolerance:f64)->bool {
        self.nearest_delta(p,&mut 0).is_ok_and(|(_,d)|d<=tolerance)
    }
    // Only use baked triangles with solid mass properties. Ordinary collision
    // meshes may be open and cannot be used for signed volume integration.
    pub(in crate::rust_host) fn local_for_water(ctx: &WorldRef, id: &str, half: V3) -> Option<Self> {
        let geometry = Self::local(ctx, id)?;
        let w = ctx.borrow();
        if let Some(surface) = fluid_surface::Surface::new(&w, id, IDENTITY_ROT, half) {
            if surface.triangles.len() > 16384 { return None; }
            let faces = surface.triangles.iter().map(|tri| surface.triangle(tri))
                .collect::<Option<Box<[_]>>>()?;
            geometry.1.set(Some(Box::new(FluidSurface {
                faces, moments: Default::default(),
            }))).ok()?;
        }
        Some(geometry)
    }

    pub(in crate::rust_host) fn local(ctx: &WorldRef, id: &str) -> Option<Self> {
        let frame = CFrameValue::new([0.;3], [1.,0.,0.,0.,1.,0.,0.,0.,1.]);
        let body = Body::load(ctx, id, Some(frame), None, &mut 0).ok()?;
        (!matches!(body.geometry, Geometry::Primitive(_))).then_some(Self(body, Default::default(), None))
    }

    pub(super) fn from_received_points(points: Vec<V3>, data: &Json) -> Option<Self> {
        let body = Body::mesh(points, data, [0.;3], &mut 0).ok()?;
        Some(Self(body, Default::default(), None))
    }

    pub(in crate::rust_host) fn from_terrain(ctx: &WorldRef, id: &str, data: &Json) -> Option<Self> {
        let body = Body::terrain_mesh(ctx, id, data, &mut 0).ok()?;
        Some(Self(body, Default::default(), None))
    }

    // Build once for repeated controller sweeps, only when the scene can
    // retain both the mesh and its index. Never evict geometry for an index.
    pub(crate) fn index_triangles(&mut self, budget: usize) {
        if !matches!(self.0.geometry, Geometry::Mesh(_)) { return; }
        let extra = std::mem::size_of::<PieceIndex>()
            + self.0.piece_count() * std::mem::size_of::<(f64,f64,FaceSpan)>();
        if self.bytes() + extra > budget { return; }
        if let Ok(index) = PieceIndex::for_queries(128, &self.0, &mut 0) {
            if !index.spans.is_empty() { self.2 = Some(Box::new(index)); }
        }
    }

    // Return false only when no usable surface could be decoded. A valid
    // mesh with zero nearby faces is an opening, not a fallback box.
    pub(crate) fn walk_faces(&self, low: V3, high: V3, margin: f64,
        mut emit: impl FnMut([V3;3])) -> bool {
        let bounds = Bounds { low, high };
        if !matches!(self.0.geometry, Geometry::Mesh(_)) {
            let Some(faces) = self.water_faces().filter(|f| !f.is_empty()) else { return false; };
            for face in faces {
                if vertex_bounds(face).overlaps(bounds, margin) { emit(*face); }
            }
            return true;
        }
        let mut visit = |i| {
            let piece = self.0.piece(i);
            if piece.bounds().overlaps(bounds, margin) {
                if let Piece::Triangle(face) = piece { emit(face); }
            }
        };
        let count = self.0.piece_count();
        if let Some(index) = &self.2 {
            if let Ok(ids) = PieceIndex::candidates(&index.spans, index.split, index.axis,
                index.secondary, bounds, margin, count, &mut 0) {
                ids.for_each(visit);
                return true;
            }
        }
        (0..count).for_each(&mut visit);
        true
    }

    pub(in crate::rust_host) fn load(ctx:&WorldRef,id:&str)->Option<Self>{
        if ctx.borrow().nodes.class_name(id) == Some("Terrain") {
            let world = ctx.borrow();
            let data = terrain_geometry(&world, id).ok()?;
            if data["kind"] != "triangle_mesh" || skip_terrain_mesh(&data, true) { return None; }
            return Self::from_terrain(ctx, id, &data);
        }
        let target=Body::load(ctx,id,None,None,&mut 0).ok()?;
        if matches!(target.geometry,Geometry::Primitive(_)){return None}
        Some(Self(target, Default::default(), None))
    }
    // Charge the same amount on cache insertion and removal. A single hull
    // can remain lazy, but clipping multiple hulls can create new vertices
    // and invalidate the original 2V - 4 bound.
    pub(in crate::rust_host) fn cache_reservation(&self) -> usize {
        let Geometry::Hulls(pieces) = &self.0.geometry else { return self.bytes(); };
        let faces = match pieces.as_slice() {
            [] => 0,
            [p] => (2 * p.len()).saturating_sub(4).min(16384),
            _ => self.water_faces().map_or(0, |f| f.len()),
        };
        self.bytes() + faces * std::mem::size_of::<[V3;3]>()
    }

    pub(in crate::rust_host) fn bytes(&self)->usize {
        let index = self.2.as_ref().map_or(0, |i| std::mem::size_of::<PieceIndex>()
            + i.spans.capacity() * std::mem::size_of::<(f64,f64,FaceSpan)>());
        let surface = self.1.get().and_then(Option::as_ref).map_or(0, |s|
            std::mem::size_of::<FluidSurface>() + std::mem::size_of_val(&*s.faces));
        std::mem::size_of::<Self>()+index+surface+match &self.0.geometry {
            Geometry::Primitive(_)=>0,
            Geometry::Hulls(h)=>h.capacity()*std::mem::size_of::<Vec<V3>>()+
                h.iter().map(|v|v.capacity()*std::mem::size_of::<V3>()).sum::<usize>(),
            Geometry::Mesh(m)=>m.vertices.capacity()*std::mem::size_of::<V3>()+
                m.faces.capacity()*std::mem::size_of::<[usize;3]>(),
        }
    }
    // Transform the moving geometry once per candidate pair. Keep the
    // target in its cached frame and reuse the bounded convex sweep.
    pub(in crate::rust_host) fn at_pose(&self, pose: &PosedPrimitive) -> Self {
        let transform = |p| pose_vertex(pose, p);
        let (geometry, bounds) = match &self.0.geometry {
            Geometry::Mesh(m) => {
                let vertices: Vec<_> = m.vertices.iter().copied().map(transform).collect();
                let bounds = vertex_bounds(&vertices);
                (Geometry::Mesh(Mesh { vertices, faces: m.faces.clone(), closed: m.closed,
                    welded_shell: m.welded_shell }), bounds)
            }
            Geometry::Hulls(pieces) => {
                let mut bounds = Bounds { low: [f64::INFINITY;3], high: [f64::NEG_INFINITY;3] };
                let hulls = pieces.iter().map(|hull| hull.iter().copied().map(|v| {
                    let p = transform(v);
                    for i in 0..3 {
                        bounds.low[i] = bounds.low[i].min(p[i]);
                        bounds.high[i] = bounds.high[i].max(p[i]);
                    }
                    p
                }).collect()).collect();
                (Geometry::Hulls(hulls), bounds)
            }
            Geometry::Primitive(_) => unreachable!("mesh geometry required"),
        };
        Self(Body { geometry, bounds, center: transform(self.0.center) }, Default::default(), None)
    }

    pub(in crate::rust_host) fn mesh_gap_search<'a>(
        &'a self, other: &'a Self, work: &mut usize,
    ) -> mlua::Result<MeshGapSearch<'a>> {
        Ok(MeshGapSearch {
            target: &self.0,
            source: &other.0,
            index: PieceIndex::new(&other.0, &self.0, work)?,
            vertices: Vec::new(),
        })
    }
}

impl MeshGapSearch<'_> {
    pub(in crate::rust_host) fn probe(
        &mut self, pose: &PosedPrimitive, reach: f64, work: &mut usize,
        travel: Option<&dyn Fn(f64,V3)->f64>,
    ) -> mlua::Result<Option<(f64, f64, V3, V3)>> {
        let mut best = None;
        let mut margin = reach;
        let rotation = pose.rotation;
        let transform = |p| pose_vertex(pose, p);
        if let Geometry::Mesh(mesh) = &self.source.geometry {
            // Transform shared vertices once, borrowing the original face list.
            self.vertices.clear();
            self.vertices.extend(mesh.vertices.iter().copied().map(transform));
        }
        for i in 0..self.source.piece_count() {
            let moving = match &self.source.geometry {
                Geometry::Mesh(mesh) => Piece::Triangle(mesh.faces[i].map(|j| self.vertices[j])),
                Geometry::Hulls(hulls) => {
                    // Hulls don't share vertices. Only the largest piece needs to fit.
                    self.vertices.clear();
                    self.vertices.extend(hulls[i].iter().copied().map(transform));
                    Piece::Hull(&self.vertices)
                }
                Geometry::Primitive(_) => unreachable!("mesh geometry required"),
            };
            let bounds = moving.bounds();
            if !bounds.overlaps(self.target.bounds, margin) { continue; }
            for j in self.index.query(bounds, margin, self.target.piece_count(), work)? {
                charge(work, 1)?;
                let piece = self.target.piece(j);
                let fixed = piece.bounds();
                if !bounds.overlaps(fixed, margin) { continue; }
                let support = |axis| {
                    let target = piece.support(scale3(axis, -1.));
                    CastVertex { delta: sub3(moving.support(axis), target), target }
                };
                let closest = cast_distance(support, work)?;
                if closest.distance <= 1e-7 && bounds.stays_separated(fixed, travel, moving, piece, rotation) { continue; }
                if closest.distance <= CONTACT_EPS {
                    return Ok(Some((0., closest.distance, closest.target, [0.; 3])));
                }
                let n = scale3(closest.delta, 1. / closest.distance);
                let gap = dot3(n, support(scale3(n, -1.)).delta).max(0.);
                let gap = travel.map_or(gap,|budget| budget(gap,n));
                if gap <= margin {
                    margin = gap;
                    best = Some((gap, closest.distance, closest.target, n));
                }
            }
        }
        Ok(best)
    }
}

#[test]
fn mesh_gap_search_reuses_index_and_vertices_across_poses() {
    let triangles: Vec<_> = (0..160).map(|i| {
        let x = 3. * i as f64;
        [[x,0.,0.], [x+1.,0.,0.], [x,0.,1.]]
    }).collect();
    let target = FixedGeometry::test_triangles(
        triangles.iter().flatten().copied().collect(),
        (0..160).map(|i| [3*i,3*i+1,3*i+2]).collect(),
    );
    let compound = FixedGeometry::from_hulls(triangles.iter().map(|t| {
        vec![t[0],t[1],t[2],add3(t[0],[0.,0.5,0.])]
    }).collect());
    for (source, count) in [(&target,480),(&compound,4)] {
        let mut work = 0;
        let mut search = target.mesh_gap_search(source,&mut work).unwrap();
        assert_eq!(search.index.spans.len(),160);
        let index = search.index.spans.as_ptr();
        let mut buffer = None;
        for (dx,dy,angle) in [(0.,0.25,0_f64),(0.,4.,0.1),(3.,0.1,-0.1),(0.,0.,0.)] {
            let (s,c) = angle.sin_cos();
            let pose = PosedPrimitive {
                position: [dx,dy,0.], rotation: [c,0.,s,0.,1.,0.,-s,0.,c],
                size: [1.;3], shape: 1,
            };
            let result = search.probe(&pose,1.,&mut work,None).unwrap();
            let posed = source.at_pose(&pose);
            let identity = PosedPrimitive {
                position:[0.;3],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],..pose
            };
            let reference = target.mesh_gap_search(&posed,&mut 0).unwrap()
                .probe(&identity,1.,&mut 0,None).unwrap();
            assert_eq!(result,reference);
            assert_eq!(result.is_some(),dy<=1.);
            assert_eq!(search.index.spans.as_ptr(),index);
            assert_eq!(search.vertices.len(),count);
            assert_eq!(*buffer.get_or_insert(search.vertices.as_ptr()),search.vertices.as_ptr());
        }
        let mut exhausted = WORK_LIMIT;
        assert!(search.probe(&PosedPrimitive {
            position:[0.;3],rotation:[1.,0.,0.,0.,1.,0.,0.,0.,1.],size:[1.;3],shape:1,
        },1.,&mut exhausted,None).is_err());
    }
}

impl FixedGeometry {
    pub(in crate::rust_host) fn sensor_search<'a>(&'a self, source: &'a Self) -> MeshSensor<'a> {
        MeshSensor {target:self,source,index:None,posed:None}
    }

    pub(in crate::rust_host) fn mesh_within(&self, other:&Self, margin:f64, work:&mut usize) -> Option<bool> {
        overlap_indexed(&self.0,&other.0,margin,work,other.2.as_deref()).ok()
    }

    pub(in crate::rust_host) fn intersects_mesh(&self, other: &Self) -> Option<bool> {
        overlap(&self.0,&other.0,0.,&mut 0).ok()
    }

    pub(in crate::rust_host) fn touches_mesh(&self, other: &Self) -> Option<bool> {
        self.sensor_mesh_within(other,0.,&mut 0)
    }

    pub(in crate::rust_host) fn touches_part(&self, part: &PosedPrimitive) -> Option<bool> {
        self.sensor_part_within(part,0.,&mut 0)
    }

    pub(in crate::rust_host) fn sensor_mesh_within(&self, other: &Self, margin:f64, work:&mut usize) -> Option<bool> {
        overlap_volumes::<true>(&self.0,&other.0,margin,work,other.2.as_deref()).ok()
    }

    pub(in crate::rust_host) fn sensor_part_within(&self, part:&PosedPrimitive, margin:f64, work:&mut usize) -> Option<bool> {
        overlap_volumes::<true>(&Self::source(part),&self.0,margin,work,self.2.as_deref()).ok()
    }

    // Whole-body bounds don't prune interleaved compounds. Mark both
    // sides of each nearby pair in one pass, retaining original order.
    fn nearby_hulls(&self, target: &Self, margin: f64, work: &mut usize)
        -> Option<(Option<Self>,Option<Self>)>
    {
        let Geometry::Hulls(left) = &self.0.geometry else { return None };
        let Geometry::Hulls(right) = &target.0.geometry else { return None };
        if left.len().max(right.len()) < 8 { return None; }
        let mut index = PieceIndex::new(&self.0,&target.0,work).ok()?;
        let mut keep_left = vec![false;left.len()];
        let mut keep_right = vec![false;right.len()];
        let mut bounds = Vec::with_capacity(right.len());
        for hull in right {
            charge(work,hull.len()).ok()?;
            bounds.push(vertex_bounds(hull));
        }
        let (mut nl,mut nr) = (0,0);
        for (i,hull) in left.iter().enumerate() {
            charge(work,hull.len()).ok()?;
            let area = vertex_bounds(hull);
            if !area.overlaps(target.0.bounds,margin) { continue; }
            for j in index.query(area,margin,right.len(), work).ok()? {
                charge(work,1).ok()?;
                if !area.overlaps(bounds[j],margin) { continue; }
                nl += usize::from(!keep_left[i]);
                nr += usize::from(!keep_right[j]);
                keep_left[i] = true;
                keep_right[j] = true;
                if nl > left.len()/2 && nr > right.len()/2 { return None; }
            }
        }
        let subset = |pieces: &[Vec<V3>], keep: Vec<bool>, count: usize| {
            (count > 0 && count <= pieces.len()/2).then(|| Self::from_hulls(
                pieces.iter().zip(keep).filter_map(|(h,k)| k.then(|| h.clone())).collect()
            ))
        };
        Some((subset(left,keep_left,nl),subset(right,keep_right,nr)))
    }

    // Find a separating translation along a target hull face. Test both
    // sides of the proposed contact against the entire compound: a face
    // may be an internal seam, or its plane may extend across an empty gap.
    pub(in crate::rust_host) fn hull_exit(&self, target: &Self) -> Option<(V3,V3,f64)> {
        if !matches!((&self.0.geometry, &target.0.geometry),
            (Geometry::Hulls(_), Geometry::Hulls(_))) { return None; }
        let mut work = 0;
        if !overlap(&self.0,&target.0,0.,&mut work).ok()? { return None; }
        // A reduced pair can suggest a deep exit but only certifies it
        // within the margin used to select pieces. Widen to include any
        // new blockers, including clearance probes, before accepting it.
        let mut reach: f64 = 2.;
        for _ in 0..4 {
            let Some((left,right)) = self.nearby_hulls(target,reach + 2e-6,&mut work)
                else { break };
            let a = left.as_ref().unwrap_or(self);
            let b = right.as_ref().unwrap_or(target);
            let Some(hit) = a.hull_exit_candidate(b, &mut work)
                else { break };
            if hit.2 <= reach {
                return (hit.2 > 1e-7).then_some(hit);
            }
            reach = hit.2.max(reach * 2.);
        }
        self.hull_exit_candidate(target, &mut work)
            .filter(|(_,_,depth)| *depth > 1e-7)
    }

    pub(in crate::rust_host) fn box_hull(&self) -> Option<PosedPrimitive> {
        // A single convex hull containing every corner of its AABB
        // fills that box exactly. Never assume this for a compound,
        // a tilted box or an incomplete set of corners.
        let is_box = |body: &Body| {
            let Geometry::Hulls(parts) = &body.geometry else { return false };
            if parts.len() != 1 || parts[0].len() != 8 { return false; }
            let mut corners = 0u8;
            for p in &parts[0] {
                let mut index = 0;
                for i in 0..3 {
                    if p[i] == body.bounds.high[i] { index |= 1 << i; }
                    else if p[i] != body.bounds.low[i] { return false; }
                }
                corners |= 1 << index;
            }
            corners == u8::MAX
        };
        let bounds = self.0.bounds;
        is_box(&self.0).then(|| PosedPrimitive {
            position: scale3(add3(bounds.low,bounds.high),0.5),
            size: sub3(bounds.high,bounds.low),
            rotation: IDENTITY_ROT,
            shape: 1,
        })
    }

    fn hull_exit_candidate(&self, target: &Self, work: &mut usize)
        -> Option<(V3,V3,f64)>
    {
        if self.box_hull().is_some() && target.box_hull().is_some() {
            charge(work,16).ok()?;
            let (a,b) = (self.0.bounds,target.0.bounds);
            let mut depth = f64::INFINITY;
            let mut normal = [0.;3];
            let mut point = std::array::from_fn(|i|
                (a.low[i].max(b.low[i]) + a.high[i].min(b.high[i])) * 0.5);
            for i in 0..3 {
                for (d,sign) in [(b.high[i]-a.low[i],1.),(a.high[i]-b.low[i],-1.)] {
                    if d < depth {
                        depth = d;
                        normal = [0.;3];
                        normal[i] = sign;
                    }
                }
            }
            for i in 0..3 {
                if normal[i] > 0. { point[i] = b.high[i]; }
                if normal[i] < 0. { point[i] = b.low[i]; }
            }
            return Some((point,normal,depth));
        }
        let direct = self.exit_along_faces(target, f64::INFINITY, work);
        let limit = direct.map_or(f64::INFINITY, |(_,_,depth)| depth);
        // The moving hull may carry the shorter separating axis. Reversing
        // the translation also moves the witness back onto the fixed hull.
        let reverse = target.exit_along_faces(self, limit, work)
            .map(|(point,n,depth)| (sub3(point,scale3(n,depth)), scale3(n,-1.), depth));
        let face = reverse.or(direct);
        let limit = face.map_or(f64::INFINITY, |(_,_,depth)| depth);
        if limit <= 1e-7 { return face; }
        self.exit_along_edges(target, limit, work).or(face)
    }

    fn exit_along_edges(&self, target: &Self, limit: f64, work: &mut usize)
        -> Option<(V3,V3,f64)>
    {
        // Opposite directions represent the same edge. Keep the list
        // bounded by the shared query budget, including deduplication.
        let directions = |faces: &[[V3;3]], work: &mut usize| -> Option<Vec<V3>> {
            // A true convex edge belongs to two non-coplanar faces.
            // Directions seen only within parallel faces are diagonals.
            let mut dirs: Vec<(V3,V3,bool)> = Vec::new();
            for &[a,b,c] in faces {
                let normal = cross(sub3(b,a),sub3(c,a));
                let len = length3(normal);
                if len <= 1e-12 { continue; }
                let normal = scale3(normal,1./len);
                for edge in [sub3(b,a),sub3(c,b),sub3(a,c)] {
                    charge(work,dirs.len()+1).ok()?;
                    let len = length3(edge);
                    if len <= 1e-12 { continue; }
                    let unit = scale3(edge,1./len);
                    if let Some((_,first,real)) = dirs.iter_mut()
                        .find(|(d,_,_)| length3(cross(*d,unit)) < 1e-10)
                    {
                        *real |= length3(cross(*first,normal)) > 1e-10;
                    } else {
                        dirs.push((unit,normal,false));
                    }
                }
            }
            Some(dirs.into_iter().filter_map(|(axis,_,real)| real.then_some(axis)).collect())
        };
        let left = directions(self.water_faces()?,work)?;
        let right = directions(target.water_faces()?,work)?;
        let Geometry::Hulls(fixed) = &target.0.geometry else { return None };
        let vertices: usize = fixed.iter().map(Vec::len).sum();
        let axes = left.iter().flat_map(|&a| right.iter().map(move |&b| cross(a,b)))
            .filter_map(|axis| {
                let len = length3(axis);
                (len > 1e-10).then(|| scale3(axis,1./len))
            }).flat_map(|n| [n,scale3(n,-1.)]);
        // Each target piece provides its own support plane. An edge
        // direction from a triangle diagonal still has to pass the
        // geometric contact and clearance checks below.
        let planes = axes.flat_map(|n| fixed.iter().map(move |h|
            (Piece::Hull(h).support(n), n)));
        charge(work,left.len().saturating_mul(right.len())
            .saturating_mul(vertices.saturating_mul(2))).ok()?;
        self.exit_along_planes(target,limit,work,planes)
    }

    fn exit_along_faces(&self, target: &Self, limit: f64, work: &mut usize)
        -> Option<(V3,V3,f64)>
    {
        let faces = target.water_faces()?;
        charge(work, faces.len()).ok()?;
        let planes = faces.iter().filter_map(|&[a,b,c]| {
            let axis = cross(sub3(b,a),sub3(c,a));
            let len = length3(axis);
            (len > 1e-12).then(|| (a,scale3(axis,1./len)))
        });
        self.exit_along_planes(target,limit,work,planes)
    }

    fn exit_along_planes(&self, target: &Self, mut limit: f64, work: &mut usize,
        planes: impl Iterator<Item=(V3,V3)>) -> Option<(V3,V3,f64)>
    {
        let Geometry::Hulls(moving) = &self.0.geometry else { return None };
        let Geometry::Hulls(fixed) = &target.0.geometry else { return None };
        let mut best = None;
        for (a,n) in planes {
            for hull in moving {
                charge(work,hull.len()).ok()?;
                let low = Piece::Hull(hull).support(scale3(n,-1.));
                let depth = dot3(n,sub3(a,low));
                if depth < -CONTACT_EPS || depth >= limit { continue; }
                let mut contact = None;
                let mut blocked = false;
                'pairs: for src in moving {
                    let bounds = vertex_bounds(src);
                    let shift = scale3(n,depth);
                    let moved = Bounds { low:add3(bounds.low,shift), high:add3(bounds.high,shift) };
                    let path = bounds.swept_to([0.;3],n,depth,depth,0.,0.);
                    for dst in fixed {
                        charge(work,src.len()+dst.len()).ok()?;
                        let obstacle = vertex_bounds(dst);
                        if !path.overlaps(obstacle,1e-6) { continue; }
                        // The swept volume of a translated convex hull is
                        // the convex hull of its start and end positions.
                        // Inset its support toward an interior point so
                        // flush and grazing faces aren't treated as embedded.
                        if depth > 1e-6 && (moving.len() > 1 || fixed.len() > 1) {
                            let center = scale3(src.iter().copied().fold([0.;3],add3),
                                1. / src.len() as f64);
                            // A relative inset preserves a resolvable gap on
                            // narrow faces even when the long axis is tilted.
                            let inset = 1e-6;
                            let penetrates = |swept: bool, work: &mut usize| {
                                cast_distance(|axis| {
                                    let p = Piece::Hull(src).support(axis);
                                    let mut point = add3(p,scale3(sub3(center,p),inset));
                                    if swept && dot3(shift,axis) > 0. {
                                        point = add3(point,shift);
                                    }
                                    let target = Piece::Hull(dst).support(scale3(axis,-1.));
                                    CastVertex { delta:sub3(point,target),target }
                                },work).ok().map(|hit| hit.distance <= CONTACT_EPS)
                            };
                            if !bounds.overlaps(obstacle,CONTACT_EPS) || !penetrates(false,work)? {
                                if penetrates(true,work)? {
                                    blocked = true;
                                    break 'pairs;
                                }
                                continue;
                            }
                        }
                        if !moved.overlaps(obstacle,1e-6) { continue; }
                        let witness = |offset: f64, work: &mut usize| {
                            let delta = scale3(n,depth+offset);
                            cast_distance(|axis| {
                                let target = Piece::Hull(dst).support(scale3(axis,-1.));
                                let p = add3(Piece::Hull(src).support(axis),delta);
                                CastVertex { delta:sub3(p,target), target }
                            },work).ok()
                        };
                        if witness(1e-6,work)?.distance <= CONTACT_EPS {
                            blocked = true;
                            break 'pairs;
                        }
                        if contact.is_none()
                            && dot3(n,sub3(Piece::Hull(dst).support(n),a)).abs() <= CONTACT_EPS
                        {
                            let hit = witness(-1e-6,work)?;
                            // A remote piece reached only after translating
                            // cannot justify ejecting through an empty gap.
                            if hit.distance <= CONTACT_EPS
                                && dot3(n,sub3(hit.target,a)).abs() < 2e-6
                                && witness(-depth,work)?.distance <= CONTACT_EPS
                            {
                                contact = Some(add3(hit.target,scale3(n,dot3(n,sub3(a,hit.target)))));
                            }
                        }
                    }
                }
                if let Some(point) = contact.filter(|_| !blocked) {
                    if depth <= 1e-7 { return Some((point,n,0.)); }
                    best = Some((point,n,depth));
                    limit = depth;
                }
            }
        }
        best
    }

    pub(in crate::rust_host) fn sweep_mesh(&self, target:&Self, delta:V3)
        -> mlua::Result<Option<(f64,V3,V3)>> {
        let length = length3(delta);
        if length < 1e-10 {
            return Ok(overlap(&self.0,&target.0,0.,&mut 0)?.then_some((0.,self.0.center,[0.;3])));
        }
        let motion = Motion { center:self.0.center, direction:scale3(delta,1./length),
            length, gradient:0., margin:0. };
        Ok(sweep_pieces(&self.0,&target.0,motion,length+1e-7,true,&mut 0)?
            .map(|hit| (hit.distance,hit.point,hit.normal)))
    }

    pub(crate) fn translated_bounds(&self, shift: V3) -> (V3,V3) {
        let b = self.0.bounds;
        (add3(b.low,shift),add3(b.high,shift))
    }

    pub(in crate::rust_host) fn contact_triangles(
        &self, point: V3, normal: V3, region: (V3,V3),
    ) -> impl Iterator<Item = [V3; 3]> + '_ {
        self.faces_in_region(Some(point),normal,Some(Bounds { low:region.0,high:region.1 }))
    }

    // With no specified contact plane, use each convex piece's own
    // supporting plane. This preserves recessed faces on compound parts.
    pub(super) fn face_triangles(
        &self, plane: Option<V3>, normal: V3,
    ) -> impl Iterator<Item = [V3; 3]> + '_ {
        self.faces_in_region(plane,normal,None)
    }

    fn faces_in_region(
        &self, plane: Option<V3>, normal: V3, region: Option<Bounds>,
    ) -> impl Iterator<Item = [V3; 3]> + '_ {
        // PhysicalConfigData supplies unordered convex vertices. Reconstruct
        // only the exposed face of each piece at this contact, never the
        // convex envelope of the whole union. Reuse scratch across pieces.
        let mut points = Vec::new();
        let mut boundary: Vec<V3> = Vec::new();
        let mut index = 0;
        let mut fan = 1;
        let drop_axis = (0..3).max_by(|&i,&j| normal[i].abs().total_cmp(&normal[j].abs())).unwrap();
        let (u,v) = ((drop_axis+1)%3, (drop_axis+2)%3);
        std::iter::from_fn(move || loop {
            if fan + 1 < boundary.len() {
                fan += 1;
                return Some([boundary[0], boundary[fan-1], boundary[fan]]);
            }
            if index == self.0.piece_count() { return None; }
            let piece = self.0.piece(index);
            index += 1;
            if region.is_some_and(|b| !b.overlaps(piece.bounds(),4e-6)) { continue; }
            let vertices = match piece {
                Piece::Triangle(t) => return Some(t),
                Piece::Primitive(_) => return None,
                Piece::Hull(h) => h,
            };
            points.clear();
            boundary.clear();
            fan = 1;
            let point = plane.unwrap_or_else(|| piece.support(normal));
            for &p in vertices {
                let d = dot3(normal, sub3(p,point));
                if d > 2e-7 {
                    // The plane cuts through this hull, not a support face.
                    points.clear();
                    break;
                }
                if d >= -2e-7 { points.push(p); }
            }
            if points.len() < 3 { continue; }
            points.sort_unstable_by(|a,b| a[u].total_cmp(&b[u]).then(a[v].total_cmp(&b[v])));
            points.dedup_by(|a,b| a[u] == b[u] && a[v] == b[v]);
            if points.len() < 3 { continue; }
            // Monotone chains discard interior and collinear vertices.
            for reverse in [false,true] {
                let base = boundary.len();
                for i in 0..points.len() {
                    let p = points[if reverse { points.len()-1-i } else { i }];
                    while boundary.len() >= base+2 {
                        let a = boundary[boundary.len()-2];
                        let b = boundary[boundary.len()-1];
                        if (b[u]-a[u])*(p[v]-a[v]) > (b[v]-a[v])*(p[u]-a[u]) { break; }
                        boundary.pop();
                    }
                    boundary.push(p);
                }
                boundary.pop();
            }
        })
    }

    fn source(a:&PosedPrimitive)->Body{
        Body::primitive(CFrameValue::new(a.position,a.rotation),a.support_half(),a.shape)
    }
    pub(in crate::rust_host) fn overlaps(&self,a:&PosedPrimitive)->Option<bool>{
        overlap(&Self::source(a),&self.0,0.,&mut 0).ok()
    }
    // A sphere can intersect an inner wall far from every outer box face.
    // Find the closest surface to its center, preserving disconnected pieces.
    pub(in crate::rust_host) fn ball_contact(&self, ball: &PosedPrimitive) -> Option<(V3, f64)> {
        let body = Self::source(ball);
        let (center, radius) = sphere_core(body.piece(0))?;
        let mut work = 0;
        let (delta, signed) = self.nearest_delta(center, &mut work).ok()?;
        if signed.abs() > CONTACT_EPS {
            return Some((scale3(delta, 1. / signed), radius - signed));
        }
        self.embedded_contact(ball, &body, &mut work).map(|(_, n, depth)| (n, depth))
    }

    fn embedded_contact(&self, part: &PosedPrimitive, body: &Body, work: &mut usize)
        -> Option<(V3, V3, f64)>
    {
        let center = part.position;
        let piece = body.piece(0);
        let sphere = sphere_core(piece);
        // Support distance is zero throughout a solid hull. Recover an
        // outward face, using the same cached triangulation as buoyancy.
        let faces = self.water_faces()?;
        charge(work, faces.len()).ok()?;
        let mut best = None;
        let mut limit = f64::INFINITY;
        for &[a,b,c] in faces {
            let axis = cross(sub3(b,a), sub3(c,a));
            let len = length3(axis);
            if len <= 1e-12 { continue; }
            let n = scale3(axis, 1. / len);
            let gap = dot3(n, sub3(a, center));
            if gap < -CONTACT_EPS || gap >= limit { continue; }
            let extent = sphere.map_or_else(|| {
                dot3(n, sub3(center, piece.support(scale3(n,-1.))))
            }, |(_, radius)| radius);
            let depth = gap.max(0.) + extent;
            if depth >= limit { continue; }
            // The perpendicular foot must lie on the actual triangle,
            // not its plane extended across a gap between pieces.
            if [(a,b),(b,c),(c,a)].into_iter().any(|(p,q)| {
                let edge = sub3(q,p);
                dot3(n, cross(edge, sub3(center,p))) < -CONTACT_EPS * length3(edge)
            }) { continue; }
            // Reject interior seams and gaps too narrow for this orientation.
            if let Some((_, radius)) = sphere {
                let corrected = add3(center, scale3(n, depth));
                let (_, clearance) = self.nearest_delta(corrected, work).ok()?;
                if clearance + CONTACT_EPS < radius { continue; }
            } else {
                // An asymmetric support vertex can miss the finite face.
                // Require a real transition from overlapping to separated.
                let shifted = |distance| Self::source(&PosedPrimitive {
                    position: add3(center, scale3(n, distance)), ..*part
                });
                if overlap(&shifted(depth + 1e-6), &self.0, 0., work).ok()?
                    || !overlap(&shifted((depth - 1e-6).max(0.)), &self.0, 0., work).ok()?
                { continue; }
            }
            best = Some((add3(center,scale3(n,gap)), n, depth));
            limit = depth;
        }
        best
    }

    pub(super) fn closest_point(ctx: &WorldRef, id: &str, center: V3) -> mlua::Result<Option<V3>> {
        let mut work = 0;
        let mut body = Body::load(ctx,id,None,None,&mut work)?;
        if matches!(body.geometry, Geometry::Primitive(_)) { return Ok(None); }
        body.use_welded_volume();
        Self(body, Default::default(), None).closest_solid_point(center, &mut work).map(Some)
    }

    pub(super) fn closest_solid_point(&self, center: V3, work: &mut usize) -> mlua::Result<V3> {
        let (delta, signed) = self.nearest_delta(center, work)?;
        Ok(if signed <= CONTACT_EPS { center } else { sub3(center, delta) })
    }

    pub(in crate::rust_host) fn surface_from(&self, center: V3, work: &mut usize) -> Option<(V3, f64)> {
        let (delta, signed) = self.nearest_delta(center, work).ok()?;
        if signed.abs() <= CONTACT_EPS { return None; }
        Some((scale3(delta, 1. / signed), signed))
    }

    fn nearest_delta(&self, center: V3, work: &mut usize) -> mlua::Result<(V3, f64)> {
        let mut nearest = None;
        let mut limit = f64::INFINITY;
        for i in 0..self.0.piece_count() {
            charge(work, 1)?;
            let piece = self.0.piece(i);
            if !piece.bounds().contains(center, limit) { continue; }
            let hit = cast_distance(|axis| {
                let target = piece.support(scale3(axis, -1.));
                CastVertex { delta: sub3(center, target), target }
            }, work)?;
            if hit.distance < limit {
                if hit.distance <= CONTACT_EPS { return Ok(([0.;3],0.)); }
                limit = hit.distance;
                nearest = Some(hit.delta);
            }
        }
        // Inside a closed shell the outward direction points toward the
        // nearest surface, not away from it.
        let inside = matches!(&self.0.geometry, Geometry::Mesh(m) if m.closed)
            && self.0.contains(center, work)?;
        let signed = if inside { -limit } else { limit };
        Ok((nearest.ok_or_else(|| err("empty collision geometry"))?, signed))
    }

    pub(in crate::rust_host) fn primitive_contact(&self, part: &PosedPrimitive) -> Option<(V3,V3,f64)> {
        let body = Self::source(part);
        let mut work = 0;
        if !overlap(&body, &self.0, 0., &mut work).ok()? { return None; }
        let (delta, signed) = self.nearest_delta(part.position, &mut work).ok()?;
        if signed.abs() <= CONTACT_EPS {
            return self.embedded_contact(part, &body, &mut work);
        }
        let n = scale3(delta, 1. / signed);
        let support = body.piece(0).support(scale3(n, -1.));
        let depth = dot3(sub3(part.position, support), n) - signed;
        if depth <= 1e-7 { return None; }
        // An edge or a disconnected piece may not cover the entire
        // support plane. Sweep back from just outside for a real witness.
        let retreat = depth + 1e-4;
        let mut start = *part;
        start.position = add3(part.position, scale3(n, retreat));
        let separated = Self::source(&start);
        if overlap(&separated, &self.0, 0., &mut work).ok()? { return None; }
        // Verify a planar support directly. A near-parallel wedge face
        // on a triangle seam can give an indeterminate cast normal.
        let mut probe = *part;
        probe.position = add3(part.position, scale3(n, (depth - 1e-6).max(0.)));
        if overlap(&Self::source(&probe), &self.0, 0., &mut work).ok()? {
            return Some((sub3(part.position,scale3(n,signed)),n,depth));
        }
        let motion = Motion { center: start.position, direction: scale3(n,-1.),
            length: retreat, gradient: 0., margin: 0. };
        let hit = sweep_pieces(&separated, &self.0, motion, retreat, true, &mut work).ok()??;
        let correction = (retreat - hit.distance) * dot3(n, hit.normal);
        (correction > 1e-7).then_some((hit.point, hit.normal, correction))
    }
    // Return a safe travel budget (speed * time) separately from the
    // simplex distance (an upper bound). Retain the witness for the impulse.
    pub(in crate::rust_host) fn motion_gap(
        &self, part: &PosedPrimitive, reach: f64, work: &mut usize,
        spin: Option<(V3, V3, V3, f64, (f64, f64))>,
        travel: Option<&dyn Fn(f64,V3)->f64>,
    ) -> mlua::Result<Option<(f64, f64, V3, V3)>> {
        let body = Self::source(part);
        let moving = body.piece(0);
        let mut best = None;
        let mut margin = reach;
        for index in 0..self.0.piece_count() {
            charge(work, 1)?;
            let piece = self.0.piece(index);
            let fixed = piece.bounds();
            if !body.bounds.overlaps(fixed, margin) {
                continue;
            }
            let support = |axis| {
                let target = piece.support(scale3(axis, -1.));
                CastVertex { delta: sub3(moving.support(axis), target), target }
            };
            let closest = cast_distance(support, work)?;
            if closest.distance <= 1e-7 && body.bounds.stays_separated(fixed, travel, moving, piece, part.rotation) { continue; }
            if closest.distance <= CONTACT_EPS {
                return Ok(Some((0., closest.distance, closest.target, [0.; 3])));
            }
            let mut normal = scale3(closest.delta, 1. / closest.distance);
            let mut gap = dot3(normal, support(scale3(normal, -1.)).delta).max(0.);
            // At close range preserve the rotating-plane witness, including
            // the exact face used to resolve an impact across adjacent tiles.
            // Its refined gap is already speed * time; never project it again.
            if let Some((pivot, linear, omega, speed, (w, alpha))) =
                spin.filter(|_| gap < margin && gap < 0.05)
            {
                // At tiny clearances the simplex normal can lose precision.
                // An exact box face is also a valid separating plane.
                if part.shape == 1 {
                    for i in 0..3 {
                        let axis = [part.rotation[i], part.rotation[i+3], part.rotation[i+6]];
                        let alignment = dot3(axis, normal);
                        if alignment.abs() < 0.999999 { continue; }
                        let axis = scale3(axis, alignment.signum());
                        let clearance = dot3(axis, support(scale3(axis, -1.)).delta);
                        if clearance > gap {
                            gap = clearance;
                            normal = axis;
                        }
                    }
                }
                // In the rotating frame the moving support plane is fixed.
                // Bound the approach of every vertex of this target piece
                // using its projected velocity and a common acceleration cap.
                if gap > 1e-7 {
                    let rate = cross(omega, normal);
                    let bounds = piece.bounds();
                    let radius = length3(std::array::from_fn(|i|
                        (bounds.high[i]-pivot[i]).abs().max((bounds.low[i]-pivot[i]).abs())));
                    let duration = margin / speed;
                    let v = length3(linear);
                    // With constant angular velocity, |omega x normal| is
                    // invariant and the normal's second derivative is bounded
                    // by w times that rate. Spin about the normal contributes
                    // no approach at all. A tumbling axis still needs full w.
                    let normal_speed = if alpha == 0. { length3(rate) } else { w };
                    let acceleration = (w*normal_speed + alpha) * (radius + v*duration)
                        + 2.*normal_speed*v;
                    let face = moving.support(scale3(normal, -1.));
                    let translation = dot3(normal, linear);
                    let mut dt = duration;
                    for _ in 0..26 {
                        if dt*speed <= gap { break; }
                        let axis = add3(normal, scale3(rate, dt));
                        let target = piece.support(axis);
                        let end = dot3(normal, sub3(face, target))
                            + dt * (translation - dot3(rate, sub3(target, pivot)))
                            - 0.5*acceleration*dt*dt;
                        if end > 0. {
                            gap = dt*speed;
                            break;
                        }
                        dt *= 0.5;
                    }
                }
            } else if let Some(budget) = travel {
                gap = budget(gap, normal);
            }
            if gap <= margin {
                margin = gap;
                best = Some((gap, closest.distance, closest.target, normal));
            }
        }
        Ok(best)
    }

    pub(in crate::rust_host) fn within_motion(
        &self, part: &PosedPrimitive, margin: f64, work: &mut usize,
    ) -> Option<bool> {
        overlap_indexed(&Self::source(part), &self.0, margin, work, self.2.as_deref()).ok()
    }
    /// Unlike Shapecast, a physics sweep must report an initial surface
    /// contact. The caller distinguishes a resting hit from grazing.
    pub(in crate::rust_host) fn cast(&self,a:&PosedPrimitive,delta:V3)->mlua::Result<Option<(f64,V3,V3)>>{
        let body=Self::source(a);
        let mut work=0;
        let distance=length3(delta);
        if distance<1e-10 {
            return Ok(overlap(&body,&self.0,0.,&mut work)?.then_some((0.,a.position,[0.;3])));
        }
        let motion=Motion{center:body.center,direction:scale3(delta,1./distance),length:distance,gradient:0.,margin:0.};
        let result=sweep_pieces(&body,&self.0,motion,distance+1e-7,true,&mut work)?;
        Ok(result.map(|v|(v.distance,v.point,v.normal)))
    }
}

fn params(
    ctx: &WorldRef,
    value: Option<&Value>,
    want_overlap: bool,
) -> mlua::Result<(Filter, usize, f64)> {
    let Some(value) = value.filter(|v| !matches!(v, Value::Nil)) else {
        return Ok((Filter::default(), 0, 0.));
    };
    let name = if want_overlap {
        "OverlapParams"
    } else {
        "RaycastParams"
    };
    let config = misc_values::spatial_config(value).ok_or_else(|| err(format!("{name} expected")))?;
    if config.overlap != want_overlap {
        return Err(err(format!("{name} expected")));
    }
    if !misc_values::query_params_belongs_to(value, ctx) {
        return Err(err(format!("{name} belongs to another world")));
    }
    Ok(query_filter(config))
}

// Constraint preservation also runs on detached CSG results. Neither part
// needs to be queryable or parented to the same WorldRoot.
pub(in crate::rust_host) fn parts_within(
    ctx: &WorldRef, a: &Value, b: &Value, tolerance: f64,
) -> mlua::Result<bool> {
    let mut work = 0;
    let mut load = |value| {
        let id = source_id(ctx, value)?;
        let mut body = Body::load(ctx, &id, None, None, &mut work)?;
        body.use_welded_volume();
        Ok::<_, mlua::Error>(body)
    };
    let first = load(a)?;
    let second = load(b)?;
    overlap(&first, &second, tolerance, &mut work)
}

fn get_parts(lua: &Lua, ctx: &WorldRef, root: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let arg_len = args.len();
    if !(1..=2).contains(&arg_len) {
        return Err(err(
            "GetPartsInPart expects a BasePart and optional OverlapParams",
        ));
    }
    let mut iter = args.into_iter();
    let arg0 = iter.next().unwrap();
    let arg1 = iter.next();

    validate_root(ctx, root, "spatial query")?;
    let id = source_id(ctx, &arg0)?;
    // Roblox (checked): the source part may be anywhere (unparented, in
    // ReplicatedStorage): only its shape and CFrame are used, and the query
    // still returns the overlapping parts in this WorldRoot.
    let (filter, max_parts, tolerance) = params(ctx, arg1.as_ref(), true)?;
    let mut work = 0;
    let mut source = Body::load(ctx, &id, None, None, &mut work)?;
    source.use_welded_volume();
    let query_aabb = source.bounds.to_aabb(tolerance + CONTACT_EPS);

    let out: Vec<String> = {
        let world = ctx.borrow();
        if world.nodes.len() > MAX_CANDIDATES {
            return Err(err("ray query geometry work limit exceeded"));
        }
        let groups = if filter.brute_force {
            None
        } else {
            Some(query_groups(&world, root)?)
        };
        let cf = CompiledFilter::new(&filter, groups.as_deref())?;
        if cf.impossible {
            Vec::new()
        } else {
            let check_default_group = cf.needs_default_group_check;
            let force_fallback_for_group = cf.blocks_fast_cull();
            let mut membership = HashMap::new();
            let mut root_work = 0usize;
            let mut path = FilterPath::default();
            let mut matched = OverlapHits::new(max_parts);
            RayCache::refresh(&world);
            let windowed = !force_fallback_for_group && RayCache::select_window(&world, query_aabb, true);
            let cache = world.ray_cache.borrow();

            for row in cache.candidates(windowed) {
                if !query_geometry_available(&world, row) { continue; }
                let candidate: &str = &row.id;
                if candidate == root || candidate == id || row.part_class() == PartClass::Terrain {
                    continue;
                }
                let cull = if force_fallback_for_group {
                    FastCull::Fallback
                } else {
                    RayCache::strict_cull(row, query_aabb, check_default_group)
                };
                if matches!(cull, FastCull::Culled) { continue; }
                let Some(class_name) = world.nodes.class_name(candidate) else { continue };
                match cull {
                    FastCull::Culled => continue,
                    FastCull::Candidate(pose) => {
                        if !in_root_fast(&world, candidate, root, &mut membership, &mut root_work)?
                            || !filtered_in_world(&world, candidate, class_name, &cf, &mut path)?
                        {
                            continue;
                        }
                        charge(&mut work, 1)?;
                        let target = Body::from_part_pose(pose);
                        if overlap(&source, &target, tolerance, &mut work)? {
                            matched.push(candidate);
                        }
                    }
                    FastCull::Fallback => {
                        if !in_root_fast(&world, candidate, root, &mut membership, &mut root_work)?
                            || !filtered_in_world(&world, candidate, class_name, &cf, &mut path)?
                        {
                            continue;
                        }
                        let mut target = Body::load_candidate(ctx, candidate, None, None, &mut work)?;
                        target.use_welded_volume();
                        if overlap(&source, &target, tolerance, &mut work)? {
                            matched.push(candidate);
                        }
                    }
                }
            }
            matched.finish()
        }
    };

    let table = lua.create_table_with_capacity(out.len(), 0)?;
    for (index, id) in out.into_iter().enumerate() {
        table.raw_set(index + 1, world::instance(lua, ctx, &id)?)?;
    }
    Ok(single_return(Value::Table(table)))
}

const DEFAULT_OVERLAP_IGNORED: f64 = 1e-4;
const MAX_TOUCH_PARTS: usize = 4096;

fn are_parts_touching_others(
    _lua: &Lua,
    ctx: &WorldRef,
    root: &str,
    args: MultiValue,
) -> mlua::Result<MultiValue> {
    let args: Vec<_> = args.into_iter().collect();
    if !(1..=2).contains(&args.len()) {
        return Err(err(
            "ArePartsTouchingOthers expects an array of Instances and optional overlapIgnored",
        ));
    }
    validate_root(ctx, root, "ArePartsTouchingOthers")?;
    let Value::Table(table) = &args[0] else {
        return Err(err("ArePartsTouchingOthers requires an array of Instances"));
    };
    let overlap_ignored = match args.get(1) {
        None | Some(Value::Nil) => DEFAULT_OVERLAP_IGNORED,
        Some(Value::Number(n)) => *n,
        Some(Value::Integer(n)) => *n as f64,
        Some(_) => return Err(err("overlapIgnored requires a number")),
    };
    if !overlap_ignored.is_finite() || overlap_ignored < 0. {
        return Err(err("overlapIgnored must be finite and non-negative"));
    }

    let len = table.raw_len();
    if len > MAX_TOUCH_PARTS {
        return Err(err("ArePartsTouchingOthers partList exceeds 4096 entries"));
    }
    let mut pair_count = 0usize;
    for pair in table.clone().pairs::<Value, Value>() {
        let (key, _) = pair?;
        pair_count += 1;
        let index = match key {
            Value::Integer(v) => v as f64,
            Value::Number(v) => v,
            _ => return Err(err("ArePartsTouchingOthers requires a dense array of Instances")),
        };
        if pair_count > MAX_TOUCH_PARTS
            || !index.is_finite()
            || index.fract() != 0.
            || index < 1.
            || index > len as f64
        {
            return Err(err("ArePartsTouchingOthers requires a dense array of Instances"));
        }
    }
    if pair_count != len {
        return Err(err("ArePartsTouchingOthers partList cannot contain holes"));
    }

    let mut work = 0usize;
    let mut membership = HashMap::new();
    let mut part_set = HashSet::with_capacity(len);
    let mut source_ids = Vec::new();
    for i in 1..=len {
        let item: Value = table.raw_get(i)?;
        if !world::instance_belongs_to(&item, ctx) {
            return Err(err(
                "ArePartsTouchingOthers requires Instances belonging to this world",
            ));
        }
        let id = world::instance_id(&item)
            .ok_or_else(|| err("ArePartsTouchingOthers requires Instances"))?;
        if !part_set.insert(id.clone()) {
            continue;
        }
        let (is_part, in_root) = {
            let w = ctx.borrow();
            let is_part = w
                .nodes
                .class_name(&id)
                .is_some_and(|c| !matches!(part_class_info(c), PartClass::NotPart | PartClass::Terrain));
            let in_root = is_part
                && w.nodes.is_live(&id)
                && in_root_fast(&w, &id, root, &mut membership, &mut work)?;
            (is_part, in_root)
        };
        // Roblox (checked): a part outside this WorldRoot (unparented, say)
        // is refused, not skipped.
        if is_part && !in_root {
            return Err(err("All parts passed to ArePartsTouchingOthers must be in the WorldRoot"));
        }
        if in_root {
            source_ids.push(id);
        }
    }
    if source_ids.is_empty() {
        return Ok(single_return(Value::Boolean(false)));
    }

    let mut union_low = [f64::INFINITY; 3];
    let mut union_high = [f64::NEG_INFINITY; 3];
    let mut sources = Vec::with_capacity(source_ids.len());
    for id in &source_ids {
        let orig_size = point(&world::get_property(ctx, id, "Size")?)?;
        let mut unshrunk = Body::load(ctx, id, None, None, &mut work)?;
        unshrunk.use_welded_volume();
        for k in 0..3 {
            union_low[k] = union_low[k].min(unshrunk.bounds.low[k]);
            union_high[k] = union_high[k].max(unshrunk.bounds.high[k]);
        }
        let default_shrunk = if overlap_ignored > 0.
            && orig_size.iter().all(|s| *s > overlap_ignored)
        {
            let shrunk = orig_size.map(|s| (s - overlap_ignored).max(0.));
            let mut body = Body::load(ctx, id, None, Some(shrunk), &mut work)?;
            body.use_welded_volume();
            Some(body)
        } else {
            None
        };
        sources.push((id.as_str(), orig_size, unshrunk, default_shrunk));
    }
    let pad = if overlap_ignored > 0. { 0. } else { CONTACT_EPS };
    let union_aabb = WorldAabb {
        low: [union_low[0] - pad, union_low[1] - pad, union_low[2] - pad],
        high: [
            union_high[0] + pad,
            union_high[1] + pad,
            union_high[2] + pad,
        ],
    };

    let world = ctx.borrow();
    if world.nodes.len() > MAX_CANDIDATES {
        return Err(err("ray query geometry work limit exceeded"));
    }
    let mut root_work = 0usize;
    RayCache::refresh(&world);
    let windowed = RayCache::select_window(&world, union_aabb, true);
    let cache = world.ray_cache.borrow();
    for row in cache.candidates(windowed) {
        if !query_geometry_available(&world, row) { continue; }
        let candidate: &str = &row.id;
        if candidate == root || row.part_class() == PartClass::Terrain || part_set.contains(candidate) {
            continue;
        }
        let cull = RayCache::strict_cull(row, union_aabb, false);
        let (cand_size, cand_unshrunk) = match cull {
            FastCull::Culled => continue,
            FastCull::Candidate(pose) => {
                if !in_root_fast(&world, candidate, root, &mut membership, &mut root_work)? {
                    continue;
                }
                charge(&mut work, 1)?;
                (pose.size, Body::from_part_pose(pose))
            }
            FastCull::Fallback => {
                if !in_root_fast(&world, candidate, root, &mut membership, &mut root_work)? {
                    continue;
                }
                let s = point(&world::get_property_from_world(&world, candidate, "Size")?)?;
                let mut b = Body::load_candidate(ctx, candidate, None, None, &mut work)?;
                b.use_welded_volume();
                (s, b)
            }
        };
        let mut cand_default_shrunk: Option<Body> = None;

        for (src_id, src_size, src_unshrunk, src_default_shrunk) in &sources {
            // Along any world axis k, if the minimum translation separating the
            // two unshrunk AABBs is <= overlap_ignored (or < -CONTACT_EPS when
            // overlap_ignored == 0), they cannot penetrate past tolerance.
            let mut min_axis_penetration = f64::INFINITY;
            for k in 0..3 {
                let d1 = cand_unshrunk.bounds.high[k] - src_unshrunk.bounds.low[k];
                let d2 = src_unshrunk.bounds.high[k] - cand_unshrunk.bounds.low[k];
                min_axis_penetration = min_axis_penetration.min(d1.min(d2));
            }
            if overlap_ignored > 0. {
                if min_axis_penetration <= overlap_ignored {
                    continue;
                }
            } else if min_axis_penetration < -CONTACT_EPS {
                continue;
            }

            if overlap_ignored == 0. {
                if overlap(src_unshrunk, &cand_unshrunk, 0., &mut work)? {
                    return Ok(single_return(Value::Boolean(true)));
                }
                continue;
            }

            if let Some(src_shrunk) = src_default_shrunk {
                if cand_size.iter().all(|s| *s > overlap_ignored) {
                    if cand_default_shrunk.is_none() {
                        let shrunk = cand_size.map(|s| (s - overlap_ignored).max(0.));
                        let mut body = Body::load_candidate(ctx, candidate, None, Some(shrunk), &mut work)?;
                        body.use_welded_volume();
                        cand_default_shrunk = Some(body);
                    }
                    let tgt_shrunk = cand_default_shrunk.as_ref().unwrap();
                    if overlap_beyond(
                        src_unshrunk,
                        &cand_unshrunk,
                        src_shrunk,
                        tgt_shrunk,
                        overlap_ignored,
                        &mut work,
                    )? {
                        return Ok(single_return(Value::Boolean(true)));
                    }
                    continue;
                }
            }

            // One or both parts have an axis <= overlap_ignored: redistribute
            // the total shrink budget of 2 * overlap_ignored on sizes (= overlap_ignored
            // on half-extents) across both parts before testing overlap.
            let mut size_a = *src_size;
            let mut size_b = cand_size;
            for i in 0..3 {
                let take_a = size_a[i].min(overlap_ignored);
                let take_b = size_b[i].min(2. * overlap_ignored - take_a);
                let rem = (2. * overlap_ignored - take_a - take_b).max(0.);
                let extra_a = (size_a[i] - take_a).min(rem);
                size_a[i] = (size_a[i] - take_a - extra_a).max(0.);
                size_b[i] = (size_b[i] - take_b).max(0.);
            }
            let mut body_a = Body::load(ctx, src_id, None, Some(size_a), &mut work)?;
            let mut body_b = Body::load_candidate(ctx, candidate, None, Some(size_b), &mut work)?;
            body_a.use_welded_volume();
            body_b.use_welded_volume();
            if overlap_beyond(
                src_unshrunk,
                &cand_unshrunk,
                &body_a,
                &body_b,
                overlap_ignored,
                &mut work,
            )? {
                return Ok(single_return(Value::Boolean(true)));
            }
        }
    }
    Ok(single_return(Value::Boolean(false)))
}

fn piece_normals(piece: Piece<'_>) -> ([V3; 5], usize) {
    let to_world = |rot: [f64; 9], local: V3| -> Option<V3> {
        let w = [
            rot[0] * local[0] + rot[1] * local[1] + rot[2] * local[2],
            rot[3] * local[0] + rot[4] * local[1] + rot[5] * local[2],
            rot[6] * local[0] + rot[7] * local[1] + rot[8] * local[2],
        ];
        let len = length3(w);
        (len > 1e-12).then(|| scale3(w, 1. / len))
    };
    let mut out = [[0.; 3]; 5];
    let mut count = 0usize;
    match piece {
        Piece::Primitive(p) => {
            for axis in axes(&p.frame) {
                let len = length3(axis);
                if len > 1e-12 {
                    out[count] = scale3(axis, 1. / len);
                    count += 1;
                }
            }
            if p.kind == 3 && p.half[1] > 1e-9 && p.half[2] > 1e-9 {
                if let Some(n) = to_world(p.frame.rotation, [0., 1. / p.half[1], -1. / p.half[2]]) {
                    out[count] = n;
                    count += 1;
                }
            } else if p.kind == 4 && p.half[0] > 1e-9 && p.half[1] > 1e-9 && p.half[2] > 1e-9 {
                if let Some(n) = to_world(p.frame.rotation, [-1. / p.half[0], 1. / p.half[1], 0.]) {
                    out[count] = n;
                    count += 1;
                }
                if let Some(n) = to_world(p.frame.rotation, [0., 1. / p.half[1], 1. / p.half[2]]) {
                    out[count] = n;
                    count += 1;
                }
            }
        }
        Piece::Triangle(v) => {
            let n = cross(sub3(v[1], v[0]), sub3(v[2], v[0]));
            let len = length3(n);
            if len > 1e-12 {
                out[count] = scale3(n, 1. / len);
                count += 1;
            }
        }
        // A hull keeps no faces: separation is only tested along the other
        // piece's normals.
        Piece::Hull(_) => {}
    }
    (out, count)
}

fn separated_within(ap: Piece<'_>, bp: Piece<'_>, limit: f64) -> bool {
    let check = |u: V3| {
        dot3(u, sub3(ap.support(u), bp.support(scale3(u, -1.)))) <= limit + CONTACT_EPS
    };
    let (na, ca) = piece_normals(ap);
    let (nb, cb) = piece_normals(bp);
    for &n in na[..ca].iter().chain(&nb[..cb]) {
        if check(n) || check(scale3(n, -1.)) {
            return true;
        }
    }
    false
}

fn overlap_beyond(
    unshrunk_a: &Body,
    unshrunk_b: &Body,
    shrunk_a: &Body,
    shrunk_b: &Body,
    overlap_ignored: f64,
    work: &mut usize,
) -> mlua::Result<bool> {
    if !shrunk_a.bounds.overlaps(shrunk_b.bounds, CONTACT_EPS) {
        return Ok(false);
    }
    for i in 0..shrunk_a.piece_count() {
        let sap = shrunk_a.piece(i);
        let sab = sap.bounds();
        for j in 0..shrunk_b.piece_count() {
            charge(work, 1)?;
            let sbp = shrunk_b.piece(j);
            if !sab.overlaps(sbp.bounds(), CONTACT_EPS) {
                continue;
            }
            if piece_distance(sap, sbp, work)? <= CONTACT_EPS
                && !separated_within(unshrunk_a.piece(i), unshrunk_b.piece(j), overlap_ignored)
            {
                return Ok(true);
            }
        }
    }
    for (source, target) in [(shrunk_a, shrunk_b), (shrunk_b, shrunk_a)] {
        if !matches!(&target.geometry, Geometry::Mesh(m) if m.closed) {
            continue;
        }
        match &source.geometry {
            Geometry::Primitive(_) => {
                if target.contains(source.center, work)? {
                    return Ok(true);
                }
            }
            Geometry::Mesh(m) => {
                for p in &m.vertices {
                    charge(work, 1)?;
                    if target.contains(*p, work)? {
                        return Ok(true);
                    }
                }
            }
            Geometry::Hulls(hulls) => {
                for p in hulls.iter().filter_map(|h| h.first()) {
                    charge(work, 1)?;
                    if target.contains(*p, work)? {
                        return Ok(true);
                    }
                }
            }
        }
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
fn sweep_world(
    lua: &Lua,
    ctx: &WorldRef,
    root: &str,
    source: &Body,
    exclude_id: Option<&str>,
    direction: V3,
    length: f64,
    filter: &Filter,
    mut work: usize,
) -> mlua::Result<MultiValue> {
    if length == 0. {
        return Ok(single_return(Value::Nil));
    }
    let motion = Motion {
        direction: scale3(direction, 1. / length),
        length,
        gradient: filter.size_gradient,
        margin: filter.margin,
        center: source.center,
    };

    let best_owned: Option<(ConvexHit, String, i64)> = {
        let world = ctx.borrow();
        if world.nodes.len() > MAX_CANDIDATES {
            return Err(err("ray query geometry work limit exceeded"));
        }
        let groups = if filter.brute_force {
            None
        } else {
            Some(query_groups(&world, root)?)
        };
        let cf = CompiledFilter::new(filter, groups.as_deref())?;
        if cf.impossible {
            None
        } else {
            let check_default_group = cf.needs_default_group_check;
            let force_fallback_for_group = cf.blocks_fast_cull();
            let mut cur_limit = length;
            let mut swept_aabb = source
                .bounds
                .swept_to(
                    motion.center,
                    motion.direction,
                    motion.length,
                    cur_limit,
                    motion.gradient,
                    motion.margin,
                )
                .to_aabb(CONTACT_EPS);

            let mut membership = HashMap::new();
            let mut root_work = 0usize;
            let mut path = FilterPath::default();
            let mut best: Option<(ConvexHit, &str, Option<i64>)> = None;
            RayCache::refresh(&world);
            let windowed = !force_fallback_for_group && RayCache::select_window(&world, swept_aabb, true);
            let cache = world.ray_cache.borrow();
            let better =
                |distance: f64, id: &str, best: &Option<(ConvexHit, &str, Option<i64>)>| -> bool {
                    match best {
                        None => true,
                        Some((h, best_id, _)) => {
                            distance < h.distance
                                || (distance == h.distance && id < *best_id)
                        }
                    }
                };

            for row in cache.candidates(windowed) {
                if !query_geometry_available(&world, row) { continue; }
                let candidate: &str = &row.id;
                if candidate == root || exclude_id == Some(candidate) {
                    continue;
                }
                let cull = if force_fallback_for_group {
                    FastCull::Fallback
                } else {
                    RayCache::strict_cull(row, swept_aabb, check_default_group)
                };
                if matches!(cull, FastCull::Culled) { continue; }
                let Some(class_name) = world.nodes.class_name(candidate) else { continue };
                let part_class = row.part_class();

                match cull {
                    FastCull::Culled => continue,
                    FastCull::Candidate(pose) => {
                        if !in_root_fast(&world, candidate, root, &mut membership, &mut root_work)?
                            || !filtered_in_world(&world, candidate, class_name, &cf, &mut path)?
                        {
                            continue;
                        }
                        charge(&mut work, 1)?;
                        let target = Body::from_part_pose(pose);
                        if let Some(hit) = sweep(source, &target, motion, cur_limit, &mut work)? {
                            if better(hit.distance, candidate, &best) {
                                cur_limit = hit.distance;
                                swept_aabb = source
                                    .bounds
                                    .swept_to(
                                        motion.center,
                                        motion.direction,
                                        motion.length,
                                        cur_limit,
                                        motion.gradient,
                                        motion.margin,
                                    )
                                    .to_aabb(CONTACT_EPS);
                                best = Some((hit, candidate, None));
                            }
                        }
                    }
                    FastCull::Fallback => {
                        if !in_root_fast(&world, candidate, root, &mut membership, &mut root_work)?
                            || !filtered_in_world(&world, candidate, class_name, &cf, &mut path)?
                        {
                            continue;
                        }
                        if part_class == PartClass::Terrain {
                            let exposed = terrain_voxels::sweep_surface(ctx, &world, candidate, cf.ignore_water);
                            for (center, half_y, mat_val) in terrain_voxels::terrain_cells_in_aabb(
                                ctx,
                                candidate,
                                swept_aabb.low,
                                swept_aabb.high,
                                cf.ignore_water,
                                &mut work,
                            )? {
                                let half = [2.0, half_y, 2.0];
                                if !swept_aabb.overlaps_center_extents(center, half) {
                                    continue;
                                }
                                let target = Body::primitive(
                                    CFrameValue::new(center, IDENTITY_ROT),
                                    half,
                                    1,
                                );
                                if let Some(hit) =
                                    sweep(source, &target, motion, cur_limit, &mut work)?
                                {
                                    if better(hit.distance, candidate, &best)
                                        && exposed(&hit, center, half, mat_val == terrain_voxels::MATERIAL_WATER)
                                    {
                                        let mat = Some(i64::from(mat_val));
                                        cur_limit = hit.distance;
                                        swept_aabb = source
                                            .bounds
                                            .swept_to(
                                                motion.center,
                                                motion.direction,
                                                motion.length,
                                                cur_limit,
                                                motion.gradient,
                                                motion.margin,
                                            )
                                            .to_aabb(CONTACT_EPS);
                                        best = Some((hit, candidate, mat));
                                    }
                                }
                            }
                            // Empty and locally edited Terrain may have no received
                            // snapshot. Sparse cells were already tested above.
                            let Ok(data) = terrain_geometry(&world, candidate) else {
                                continue;
                            };
                            match data.get("kind").and_then(Json::as_str) {
                                Some("voxel_grid") => {
                                    let grid = snapshot_grid(&data)?;
                                    // Scaling is linear about the source pivot. The larger
                                    // endpoint radius bounds every intermediate pose, even
                                    // for an asymmetric mesh with an off-center pivot.
                                    let scale = 1. + motion.gradient.max(0.) * cur_limit / length;
                                    let extent = std::array::from_fn(|i| {
                                        let lo = (source.bounds.low[i] - motion.center[i]).abs();
                                        let hi = (source.bounds.high[i] - motion.center[i]).abs();
                                        lo.max(hi) * scale + motion.margin + CONTACT_EPS
                                    });
                                    let indices = sweep_indices(&grid, motion.center, motion.direction,
                                        cur_limit, extent, swept_aabb);
                                    let cell = voxel_reader(grid, data.get("material"), cf.ignore_water);
                                    let slots = terrain_materials::QuerySlots::read(&world, candidate);
                                    let mut best_index = usize::MAX;
                                    for (enter, index) in indices {
                                        if enter > cur_limit + CONTACT_EPS { break; }
                                        charge(&mut work, 1)?;
                                        let Some(candidate_cell) = cell(index) else { continue };
                                        let (center, half, material) = candidate_cell?;
                                        if !swept_aabb.overlaps_center_extents(center, half) {
                                            continue;
                                        }
                                        let target = Body::primitive(
                                            CFrameValue::new(center, IDENTITY_ROT),
                                            half,
                                            1,
                                        );
                                        if let Some(hit) =
                                            sweep(source, &target, motion, cur_limit, &mut work)?
                                        {
                                            if (better(hit.distance, candidate, &best)
                                                || (best_index != usize::MAX && index < best_index
                                                    && hit.distance == cur_limit))
                                                && exposed(&hit, center, half, material == Some(i64::from(terrain_voxels::MATERIAL_WATER)))
                                            {
                                                best_index = index;
                                                let mat = material.ok_or_else(|| {
                                                    err("Terrain hit material is unavailable")
                                                })?;
                                                let mat = Some(slots.snapshot_code(mat));
                                                cur_limit = hit.distance;
                                                swept_aabb = source
                                                    .bounds
                                                    .swept_to(
                                                        motion.center,
                                                        motion.direction,
                                                        motion.length,
                                                        cur_limit,
                                                        motion.gradient,
                                                        motion.margin,
                                                    )
                                                    .to_aabb(CONTACT_EPS);
                                                best = Some((hit, candidate, mat));
                                            }
                                        }
                                    }
                                }
                                Some("triangle_mesh") => {
                                    if skip_terrain_mesh(&data, cf.ignore_water) {
                                        continue;
                                    }
                                    let mut target = Body::terrain_mesh(ctx, candidate, &data, &mut work)?;
                                    if data.get("material").and_then(|v| material_value(v).ok()) == Some(2048)
                                        && (data.get("__DrainedWaterCells").is_some() || terrain_has_sparse_voxels(ctx,candidate))
                                    {
                                        if let Some(shell) = terrain_voxels::water::edited_shell(ctx,candidate) {
                                            let edits = shell.sweep_edits(ctx,candidate,swept_aabb.low,swept_aabb.high);
                                            let query=Bounds { low:swept_aabb.low, high:swept_aabb.high };
                                            if !subtract_water_cells(&mut target,&edits,query,&mut work)? { continue; }
                                        }
                                    }
                                    if let Some(hit) =
                                        sweep(source, &target, motion, cur_limit, &mut work)?
                                    {
                                        if better(hit.distance, candidate, &best) {
                                            cur_limit = hit.distance;
                                            swept_aabb = source
                                                .bounds
                                                .swept_to(
                                                    motion.center,
                                                    motion.direction,
                                                    motion.length,
                                                    cur_limit,
                                                    motion.gradient,
                                                    motion.margin,
                                                )
                                                .to_aabb(CONTACT_EPS);
                                            let material = terrain_mesh_material(&world, candidate, &data)?;
                                            best = Some((hit, candidate, Some(material)));
                                        }
                                    }
                                }
                                _ => {
                                    return Err(err(
                                        "Terrain collision geometry kind is unavailable",
                                    ))
                                }
                            }
                        } else {
                            let mut target = Body::load_candidate(ctx, candidate, None, None, &mut work)?;
                            target.use_welded_volume();
                            if let Some(hit) = sweep(source, &target, motion, cur_limit, &mut work)?
                            {
                                if better(hit.distance, candidate, &best) {
                                    cur_limit = hit.distance;
                                    swept_aabb = source
                                        .bounds
                                        .swept_to(
                                            motion.center,
                                            motion.direction,
                                            motion.length,
                                            cur_limit,
                                            motion.gradient,
                                            motion.margin,
                                        )
                                        .to_aabb(CONTACT_EPS);
                                    best = Some((hit, candidate, None));
                                }
                            }
                        }
                    }
                }
            }
            // Only terrain needs a per-cell material during the scan.
            if let Some((hit, id, mat)) = best {
                let material = match mat {
                    Some(code) => code,
                    // A streamed part may have a pose before its material.
                    // Use the same Plastic fallback as a zero-margin ray.
                    None => part_hit_material(&world, id).unwrap_or(256),
                };
                Some((hit, id.to_owned(), material))
            } else {
                None
            }
        }
    };

    let value = if let Some((hit, id, material)) = best_owned {
        if !hit
            .point
            .iter()
            .all(|v| v.is_finite() && v.abs() <= f32::MAX as f64)
        {
            return Err(err("sweep hit position exceeds finite Vector3 range"));
        }
        Value::UserData(lua.create_userdata(Hit {
            world: Rc::downgrade(ctx),
            id,
            position: hit.point.map(|v| v as f32),
            normal: hit.normal.map(|v| v as f32),
            distance: hit.distance,
            material,
        })?)
    } else {
        Value::Nil
    };
    Ok(single_return(value))
}

fn shapecast(lua: &Lua, ctx: &WorldRef, root: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let arg_len = args.len();
    if !(2..=5).contains(&arg_len) {
        return Err(err("Shapecast expects a BasePart, direction, and optional RaycastParams, CFrame and size overrides"));
    }
    let mut iter = args.into_iter();
    let arg0 = iter.next().unwrap();
    let arg1 = iter.next().unwrap();
    let arg2 = iter.next();
    let arg3 = iter.next();
    let arg4 = iter.next();

    validate_root(ctx, root, "spatial query")?;
    let id = source_id(ctx, &arg0)?;
    let direction = read_vec(&arg1)?;
    let length = length3(direction);
    if length > MAX_SWEEP {
        return Err(err("Shapecast direction exceeds 1024 studs"));
    }
    let (filter, _, _) = params(ctx, arg2.as_ref(), false)?;
    let pose = arg3
        .as_ref()
        .filter(|v| !matches!(v, Value::Nil))
        .map(|v| finite_cframe_arg(lua, v))
        .transpose()?;
    let size = arg4
        .as_ref()
        .filter(|v| !matches!(v, Value::Nil))
        .map(read_vec)
        .transpose()?;
    let dimensions = match size {
        Some(v) => v,
        None => point(&world::get_property(ctx, &id, "Size")?)?,
    };
    if dimensions.iter().any(|v| {
        *v < 0. || *v * (1. + filter.size_gradient).max(1.) + 2. * filter.margin > MAX_SIDE
    }) {
        return Err(err(
            "expanded Shapecast size must fit 0..512 studs per axis",
        ));
    }
    let mut work = 0;
    let mut source = Body::load(ctx, &id, pose, size, &mut work)?;
    source.use_welded_volume();
    sweep_world(
        lua,
        ctx,
        root,
        &source,
        Some(&id),
        direction,
        length,
        &filter,
        work,
    )
}

fn blockcast(lua: &Lua, ctx: &WorldRef, root: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let arg_len = args.len();
    if !(3..=4).contains(&arg_len) {
        return Err(err(
            "Blockcast expects CFrame, size, direction and optional RaycastParams",
        ));
    }
    let mut iter = args.into_iter();
    let arg0 = iter.next().unwrap();
    let arg1 = iter.next().unwrap();
    let arg2 = iter.next().unwrap();
    let arg3 = iter.next();

    validate_root(ctx, root, "Blockcast")?;
    // Roblox's argument rules and messages (checked on a server).
    if let Value::UserData(ud) = &arg0 {
        if let Ok(cf) = crate::rust_host::cframe::userdata_value(ud) {
            if !cf.position.iter().chain(cf.rotation.iter()).all(|v| v.is_finite()) {
                return Err(err("Invalid CFrame. Must contain finite values."));
            }
        }
    }
    let frame = finite_cframe_arg(lua, &arg0)?;
    let size = read_vec_any(&arg1)?;
    if !finite3(&size) {
        return Err(err("Invalid size. Must contain finite values."));
    }
    let direction = read_vec_any(&arg2)?;
    if !finite3(&direction) || size.iter().any(|v| *v < 0.) {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    }
    let length = length3(direction);
    if length > MAX_SWEEP {
        return Err(err(format!("Attempt to shapecast with distance {length:.6}. The maximum distance is 1024.")));
    }
    let (filter, _, _) = params(ctx, arg3.as_ref(), false)?;
    if size.iter().any(|v| {
        *v < 0. || *v * (1. + filter.size_gradient).max(1.) + 2. * filter.margin > MAX_SIDE
    }) {
        return Err(err(
            "expanded Blockcast size must fit 0..512 studs per axis",
        ));
    }
    let source = Body::primitive(frame, scale3(size, 0.5), 1);
    sweep_world(
        lua,
        ctx,
        root,
        &source,
        None,
        direction,
        length,
        &filter,
        0,
    )
}

fn spherecast(lua: &Lua, ctx: &WorldRef, root: &str, args: MultiValue) -> mlua::Result<MultiValue> {
    let arg_len = args.len();
    if !(3..=4).contains(&arg_len) {
        return Err(err(
            "Spherecast expects position, radius, direction and optional RaycastParams",
        ));
    }
    let mut iter = args.into_iter();
    let arg0 = iter.next().unwrap();
    let arg1 = iter.next().unwrap();
    let arg2 = iter.next().unwrap();
    let arg3 = iter.next();

    validate_root(ctx, root, "Spherecast")?;
    // Roblox's argument rules and messages (checked on a server).
    let position = read_vec_any(&arg0)?;
    if !finite3(&position) || position.iter().any(|v| v.abs() > f32::MAX as f64) {
        return Err(err("Invalid position. Must contain finite values."));
    }
    let radius = match arg1 {
        Value::Number(n) => n,
        Value::Integer(n) => n as f64,
        _ => return Err(err("radius requires a number")),
    };
    if !radius.is_finite() {
        return Err(err("Invalid Radius. Must contain finite values."));
    }
    if radius < 0. {
        return Err(err(format!("Invalid Radius. Must be greater than or equal to 0, got {radius:.6}.")));
    }
    if radius > MAX_SIDE * 0.5 {
        return Err(err(format!("Attempt to spherecast with radius {radius:.6}. The maximum radius is 256.000000.")));
    }
    let direction = read_vec_any(&arg2)?;
    if !finite3(&direction) {
        return Ok(MultiValue::from_vec(vec![Value::Nil]));
    }
    let (mut filter, _, _) = params(ctx, arg3.as_ref(), false)?;
    // Spherecast scales the whole inflated radius, unlike block and part
    // sweeps where the margin stays constant throughout the cast.
    let radius = radius + std::mem::take(&mut filter.margin);
    let length = length3(direction);
    if length > MAX_SWEEP {
        return Err(err(format!("Attempt to shapecast with distance {length:.6}. The maximum distance is 1024.")));
    }
    sweep_sphere(lua, ctx, root, position, radius, direction, length, filter)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn sweep_sphere(
    lua: &Lua, ctx: &WorldRef, root: &str, position: V3, radius: f64,
    direction: V3, length: f64, filter: Filter,
) -> mlua::Result<MultiValue> {
    let diameter = 2. * radius;
    if diameter * (1. + filter.size_gradient).max(1.) > MAX_SIDE {
        return Err(err(
            "expanded Spherecast size must fit 0..512 studs per axis",
        ));
    }
    let frame = CFrameValue::new(position, IDENTITY_ROT);
    let source = Body::primitive(frame, [radius; 3], 0);
    sweep_world(
        lua,
        ctx,
        root,
        &source,
        None,
        direction,
        length,
        &filter,
        0,
    )
}

pub(super) fn install(ctx: &WorldRef) {
    for root in ["WorldRoot", "Workspace", "WorldModel"] {
        world::register_method(ctx, root, "GetPartsInPart", get_parts);
        world::register_method(ctx, root, "Shapecast", shapecast);
        world::register_method(ctx, root, "Blockcast", blockcast);
        world::register_method(ctx, root, "Spherecast", spherecast);
        world::register_method(ctx, root, "ArePartsTouchingOthers", are_parts_touching_others);
    }
}
