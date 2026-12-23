//! Current rigid-assembly inertia. No persistent tensor or duplicate world cache.
use super::*;
type Matrix = [[f64; 3]; 3];
const MAX_MEMBERS: usize = 4096;

fn outer_add(matrix: &mut Matrix, v: [f64; 3], weight: f64) {
    for i in 0..3 {
        for j in 0..3 {
            matrix[i][j] += weight * v[i] * v[j];
        }
    }
}

// Shared with the sweep broad phase, which also needs the pivot for
// passive parts that don't have a force solver's inverse tensor.
pub(crate) fn primitive_center([x,y,z]: [f64;3], shape:i64) -> [f64;3] {
    match shape {
        3 => [0., -y / 6., z / 6.],
        4 => [x / 8., -y / 4., -z / 8.],
        _ => [0.;3],
    }
}

// Covariance of a uniform primitive about its mass center. The tensor is
// m * (trace(covariance) * identity - covariance).
fn primitive(size: [f64; 3], shape: i64) -> mlua::Result<([f64; 3], Matrix)> {
    if size.iter().any(|v| !v.is_finite() || *v <= 0.) {
        return Err(err("assembly inertia requires positive finite Size"));
    }
    let [x, y, z] = size;
    let mut c = [[0.; 3]; 3];
    let center = primitive_center(size,shape);
    match shape {
        0 => {
            let r = x.min(y).min(z) / 2.;
            for (i, row) in c.iter_mut().enumerate() {
                row[i] = r * r / 5.;
            }
        }
        1 => {
            c[0][0] = x * x / 12.;
            c[1][1] = y * y / 12.;
            c[2][2] = z * z / 12.;
        }
        2 => {
            let r = y.min(z) / 2.;
            c[0][0] = x * x / 12.;
            c[1][1] = r * r / 4.;
            c[2][2] = r * r / 4.;
        }
        3 => {
            c[0][0] = x * x / 12.;
            c[1][1] = y * y / 18.;
            c[2][2] = z * z / 18.;
            c[1][2] = y * z / 36.;
            c[2][1] = c[1][2];
        }
        4 => {
            // A corner wedge is a square-based pyramid. Split the base on its
            // diagonal; the resulting tetrahedra have equal volume.
            let vertices = [
                [-x / 2., -y / 2., -z / 2.],
                [x / 2., -y / 2., -z / 2.],
                [x / 2., -y / 2., z / 2.],
                [-x / 2., -y / 2., z / 2.],
                [x / 2., y / 2., -z / 2.],
            ];
            for indices in [[0, 1, 2, 4], [0, 2, 3, 4]] {
                let mut centroid = [0.; 3];
                for index in indices {
                    centroid = add3(centroid, scale3(vertices[index], 0.25));
                }
                for index in indices {
                    outer_add(&mut c, sub3(vertices[index], centroid), 1. / 40.);
                }
                outer_add(&mut c, sub3(centroid, center), 0.5);
            }
        }
        5 => {
            let (cap, half) = part_mass_properties::capsule_dimensions(size);
            // Common cross-sectional area cancels in the volume weights.
            let ends = 2. * cap / (3. * half + 2. * cap);
            let barrel = 1. - ends;
            let radial = barrel / 4. + ends / 5.;
            c[0][0] = x * x * radial / 4.;
            c[2][2] = z * z * radial / 4.;
            // Each half-ellipsoid's centroid is 3/8 of its cap height
            // from the join. Translate its second moment to the part center.
            c[1][1] = barrel * half * half / 3.
                + ends * (half * half + 0.75 * half * cap + cap * cap / 5.);
        }
        _ => return Err(err("assembly inertia geometry is unavailable")),
    }
    Ok((center, c))
}

pub(crate) fn unit_primitive(size:[f64;3], shape:i64) -> Option<([f64;3], Matrix)> {
    let (center,covariance) = primitive(size,shape).ok()?;
    let inertia = Accumulator { mass:1., center, covariance, ..Default::default() }.finish().ok()?;
    Some((center,inertia.tensor))
}

fn mesh_covariance(ctx: &WorldRef, id: &str, size: [f64; 3]) -> Option<Matrix> {
    let Some(raw) = world::stored_property(ctx, id, "__MeshCovariance").filter(|v| !v.is_null()) else {
        return part_mass_properties::received_mesh_covariance(size, |key| world::get_property(ctx,id,key).ok())
            .or_else(|| part_mass_properties::hull_moments(ctx,id,size).map(|m|m.2));
    };
    let [xx, yy, zz, xy, xz, yz] = serde_json::from_value::<[f64; 6]>(raw).ok()?;
    let unit = [[xx, xy, xz], [xy, yy, yz], [xz, yz, zz]];
    Some(std::array::from_fn(|i| std::array::from_fn(|j| unit[i][j]*size[i]*size[j])))
}

pub(crate) fn unit_mesh(ctx: &WorldRef, id: &str, size: [f64; 3]) -> Option<Matrix> {
    let covariance = mesh_covariance(ctx, id, size)?;
    unit_tensor(covariance)
}

pub(crate) fn unit_tensor(covariance: Matrix) -> Option<Matrix> {
    Some(Accumulator { mass: 1., covariance, ..Default::default() }.finish().ok()?.tensor)
}

fn rotate(c: Matrix, r: [f64; 9]) -> Matrix {
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            (0..3)
                .flat_map(|a| (0..3).map(move |b| r[3 * i + a] * c[a][b] * r[3 * j + b]))
                .sum()
        })
    })
}
fn transform(r: [f64; 9], v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| (0..3).map(|j| r[3 * i + j] * v[j]).sum())
}
fn boolean(ctx: &WorldRef, id: &str, key: &str) -> mlua::Result<bool> {
    world::get_property(ctx, id, key)?
        .as_bool()
        .ok_or_else(|| err(format!("assembly {key} is unavailable")))
}

fn tensor(ctx: &WorldRef, id: &str) -> mlua::Result<Option<Matrix>> {
    if !ctx.borrow().nodes.is_live(id) || !world::is_a(ctx, id, "BasePart") {
        return Err(err("angular conversion requires a live BasePart"));
    }
    let Some(container) = super::super::joint_graph::container(ctx, id, false)? else {
        return Ok(None);
    };
    if !world::is_a(ctx, &container, "Workspace") {
        return Ok(None);
    }
    let members = mass_assembly_members(ctx, id)?;
    if members.len() >= MAX_MEMBERS {
        return Err(err("assembly inertia member limit exceeded"));
    }
    for part in members
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(id))
    {
        if boolean(ctx, part, "Anchored")? {
            return Ok(None);
        }
    }
    Ok(Some(component_inertia(ctx, id, &members, None)?.1.tensor))
}

// Subtract the origins before adding local offsets: a world-space centroid
// can round to its pivot even when the offset contributes substantial spin.
#[derive(Clone, Copy, Default)]
pub(super) struct MotionCenter {
    pub origin: [f64; 3],
    pub offset: [f64; 3],
}

impl MotionCenter {
    pub(super) fn delta(self, other: Self) -> [f64; 3] {
        add3(sub3(self.origin, other.origin), sub3(self.offset, other.offset))
    }
}

pub(in crate::rust_host) struct ComponentInertia {
    pub(super) center: MotionCenter,
    pub tensor: Matrix,
}

pub(in crate::rust_host) fn component(ctx: &WorldRef, id: &str, members: &[String], root: &str) -> mlua::Result<(f64, ComponentInertia)> {
    component_inertia(ctx, id, members, Some(root))
}

fn component_inertia(ctx: &WorldRef, id: &str, members: &[String], root: Option<&str>) -> mlua::Result<(f64, ComponentInertia)> {
    let mut combined = Accumulator::default();
    for_each_mass_contributor(ctx, id, members, root, |part| {
        let size = part_mass_properties::size(ctx, part)?;
        let shape = part_mass_properties::shape(ctx, part)?;
        let mass = part_mass_properties::read(ctx, part)?;
        if mass == 0. {
            return Ok(());
        }
        let frame = mass_frame(ctx, part, true)?;
        if frame
            .position
            .iter()
            .chain(frame.rotation.iter())
            .any(|v| !v.is_finite())
        {
            return Err(err("assembly inertia requires a finite CFrame"));
        }
        combined.add((ctx, part), mass, size, shape, frame.position, frame.rotation)
    })?;
    let center = MotionCenter { origin: combined.origin, offset: combined.center };
    Ok((combined.mass, ComponentInertia { center, tensor: combined.finish()?.tensor }))
}

/// Incremental parallel-axis accumulation in any single reference frame.
/// Used for public mass conversions, instantaneous impulses and simulation.
#[derive(Default)]
pub(in crate::rust_host) struct Accumulator {
    mass: f64,
    origin: [f64; 3],
    center: [f64; 3],
    covariance: Matrix,
}

pub(in crate::rust_host) struct Inertia {
    pub center: [f64; 3],
    pub tensor: Matrix,
}

pub(in crate::rust_host) fn is_mesh(ctx: &WorldRef, id: &str) -> bool {
    ctx.borrow().nodes.class_name(id)
        .is_some_and(|class| matches!(part_class_info(class), PartClass::TriangleMesh))
}

impl Accumulator {
    pub(in crate::rust_host) fn add(
        &mut self,
        (ctx, id): (&WorldRef, &str),
        mass: f64,
        size: [f64; 3],
        shape: i64,
        pos: [f64; 3],
        rot: [f64; 9],
    ) -> mlua::Result<()> {
        let (mut local, mut c) = primitive(size, shape)?;
        if shape == 1 && is_mesh(ctx, id) {
            local = mass_local_center(ctx, id)?;
            if let Some(mesh) = mesh_covariance(ctx, id, size) {
                c = mesh;
            }
        }
        // Subtract the first pivot before adding the local centroid. At
        // distant origins even f64 can round away the entire local offset.
        if self.mass == 0. { self.origin = pos; }
        let position = add3(sub3(pos,self.origin), transform(rot, local));
        let rotated = rotate(c, rot);
        let next = self.mass + mass;
        let delta = sub3(position, self.center);
        outer_add(&mut self.covariance, delta, mass * (self.mass / next));
        for (row, other) in self.covariance.iter_mut().zip(rotated) {
            for (v, d) in row.iter_mut().zip(other) {
                *v += mass * d;
            }
        }
        self.center = add3(self.center, scale3(delta, mass / next));
        self.mass = next;
        Ok(())
    }

    pub(in crate::rust_host) fn finish(self) -> mlua::Result<Inertia> {
        let Self {
            mass,
            origin,
            center,
            covariance,
        } = self;
        if !mass.is_finite() || mass <= 0. {
            return Err(err("assembly inertia requires positive finite mass"));
        }
        let tensor: Matrix = std::array::from_fn(|i| {
            std::array::from_fn(|j| {
                if i == j {
                    (0..3).filter(|k| *k != i).map(|k| covariance[k][k]).sum()
                } else {
                    -covariance[i][j]
                }
            })
        });
        if tensor.iter().flatten().any(|v| !v.is_finite()) {
            return Err(err("assembly inertia exceeds finite range"));
        }
        Ok(Inertia { center:add3(origin,center), tensor })
    }
}

pub(in crate::rust_host) fn multiply(m: Matrix, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| dot3(m[i], v))
}
pub(in crate::rust_host) fn solve(m: Matrix, rhs: [f64; 3]) -> mlua::Result<[f64; 3]> {
    let scale = m.iter().flatten().fold(0f64, |a, v| a.max(v.abs()));
    if scale == 0. {
        return Err(err("assembly inertia is singular"));
    }
    let mut l = [[0.; 3]; 3];
    for i in 0..3 {
        for j in 0..=i {
            let v = m[i][j] / scale - (0..j).map(|k| l[i][k] * l[j][k]).sum::<f64>();
            l[i][j] = if i == j {
                if v <= 0. || !v.is_finite() {
                    return Err(err("assembly inertia is not positive definite"));
                }
                v.sqrt()
            } else {
                v / l[j][j]
            };
        }
    }
    let mut y = [0.; 3];
    for i in 0..3 {
        y[i] = (rhs[i] / scale - (0..i).map(|j| l[i][j] * y[j]).sum::<f64>()) / l[i][i];
    }
    let mut x = [0.; 3];
    for i in (0..3).rev() {
        x[i] = (y[i] - (i + 1..3).map(|j| l[j][i] * x[j]).sum::<f64>()) / l[i][i];
    }
    Ok(x)
}

fn conversion(
    ctx: &WorldRef,
    id: &str,
    args: MultiValue,
    inverse: bool,
) -> mlua::Result<MultiValue> {
    if args.is_empty() || args.len() > 2 {
        return Err(err(
            "angular conversion expects a Vector3 and optional angular velocity",
        ));
    }
    let input = read_vec(&args[0])?;
    let omega = match args.get(1) {
        None | Some(Value::Nil) => [0.; 3],
        Some(v) => read_vec(v)?,
    };
    let Some(i) = tensor(ctx, id)? else {
        let n = if inverse { 0. } else { f32::INFINITY };
        return Ok(MultiValue::from_vec(vec![Value::Vector(Vector::new(
            n, n, n,
        ))]));
    };
    let momentum = multiply(i, omega);
    let gyro = [
        omega[1] * momentum[2] - omega[2] * momentum[1],
        omega[2] * momentum[0] - omega[0] * momentum[2],
        omega[0] * momentum[1] - omega[1] * momentum[0],
    ];
    let result = if inverse {
        solve(i, sub3(input, gyro))?
    } else {
        add3(multiply(i, input), gyro)
    };
    if result
        .iter()
        .any(|v| !v.is_finite() || v.abs() > f32::MAX as f64)
    {
        return Err(err("angular conversion exceeds finite Vector3 range"));
    }
    Ok(MultiValue::from_vec(vec![Value::Vector(Vector::new(
        result[0] as f32,
        result[1] as f32,
        result[2] as f32,
    ))]))
}
pub(super) fn install(ctx: &WorldRef) {
    world::register_method(
        ctx,
        "BasePart",
        "AngularAccelerationToTorque",
        |_, ctx, id, args| conversion(ctx, id, args, false),
    );
    world::register_method(
        ctx,
        "BasePart",
        "TorqueToAngularAcceleration",
        |_, ctx, id, args| conversion(ctx, id, args, true),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine_world_projection::ProjectionContext, engine_world_view::SharedWorldView};
    use rove_client_core::{schema::Schema, world::WorldStore};
    use std::collections::HashMap;
    #[test]
    fn inertia_query_keeps_unrelated_shared_parts_lazy() {
        let mut nodes = vec![
            json!({"id":"game","class_name":"DataModel","name":"game"}),
            json!({"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"}),
            json!({"id":"p","class_name":"Part","name":"Part","parent":"ws","properties":{
                "Size":{"$vector3":[2,2,2]},"Shape":{"$enum":{"type":"PartType","value":1}},"Anchored":false,"Mass":8,"CFrame":{"$cframe":{"position":[0,0,0],"rotation":[1,0,0,0,1,0,0,0,1]}}
            }}),
        ];
        for i in 0..1000 {
            nodes.push(json!({"id":format!("untouched{i}"),"class_name":"Part","name":"Part","parent":"ws"}));
        }
        let store =
            WorldStore::from_snapshot(&json!({"version":1,"sequence":0,"nodes":nodes})).unwrap();
        let schema = Schema {
            version: 3,
            flags: 0,
            enums: vec![],
            classes: vec![],
            properties: vec![],
            events: vec![],
            strings: vec![],
            names: vec![],
            lr_types: vec![],
            parent_property_id: 0,
            decoded_bytes: 0,
        };
        let view = SharedWorldView::projected(
            store.view(),
            ProjectionContext::new(&schema, HashMap::new()).unwrap(),
        );
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":[]}), Some(&view))
                .unwrap(),
        ));
        let result = tensor(&ctx, "p").unwrap().unwrap();
        assert!((result[0][0] - 16. / 3.).abs() < 1e-10);
        let world = ctx.borrow();
        for i in 0..1000 {
            assert!(world.nodes.peek(&format!("untouched{i}")).is_none());
        }
        assert!(world.effects.get("mutations").is_none());
    }

    #[test]
    fn inertia_member_bound_rejects_large_assemblies_before_mass_queries() {
        let mut nodes = vec![
            json!({"id":"game","class_name":"DataModel"}),
            json!({"id":"ws","class_name":"Workspace","parent":"game"}),
        ];
        for i in 0..=MAX_MEMBERS {
            nodes.push(json!({"id":format!("p{i}"),"class_name":"Part","parent":"ws","properties":{"Anchored":false}}));
            if i > 0 {
                nodes.push(json!({"id":format!("j{i}"),"class_name":"WeldConstraint","parent":"ws","properties":{
                    "Enabled":true,"Part0":{"$ref":format!("p{}",i-1)},"Part1":{"$ref":format!("p{i}")}}}));
            }
        }
        let ctx = Rc::new(RefCell::new(
            world::World::from_snapshot(&json!({"version":1,"sequence":0,"nodes":nodes}), None)
                .unwrap(),
        ));
        assert!(tensor(&ctx, "p0")
            .unwrap_err()
            .to_string()
            .contains("member limit"));
        assert!(ctx.borrow().effects.get("mutations").is_none());
    }
}
