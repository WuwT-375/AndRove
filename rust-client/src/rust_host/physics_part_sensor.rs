//! On-read controller sensors use the same world geometry as raycasts.
use super::*;
use crate::rust_host::values;

const KEYS: [&str; 4] = ["SensedPart", "HitFrame", "HitNormal", "SensedMaterial"];
type Point = [f64; 3];
pub(super) type Hit = (geometry::RayPick<i64>, Point);

fn reach(ctx: &world::WorldRef, id: &str) -> f64 {
    read_number(ctx, id, "SearchDistance")
        .unwrap_or_default()
        .clamp(0., geometry::MAX_DISTANCE)
}

fn ladder(ctx: &world::WorldRef, id: &str, rot: [f64; 9]) -> Option<(Point, f64, f64)> {
    if !matches!(read_enum_val(ctx, id, "SensorMode"), Some(1 | 3)) {
        return None;
    }
    let offset = read_number(ctx, id, "LadderSearchOffset")
        .unwrap_or(5.)
        .max(0.);
    let height = read_number(ctx, id, "LadderSearchHeight")
        .unwrap_or(6.)
        .max(0.);
    Some(([-rot[2], -rot[5], -rot[8]], offset, height))
}

fn floor_offsets(ctx: &world::WorldRef, part: &str, rot: [f64; 9], size: Point)
    -> (f64, impl Iterator<Item = Point>) {
    let shape = geometry::simulation_shape(&ctx.borrow(), part);
    let half = geometry::collision_half(scale3(size, 0.5), shape.into());
    let axis = col0(&rot);
    let horizontal = axis[0].hypot(axis[2]);
    let disk = shape == 0 || (shape == 2 && horizontal < 1e-7);
    let mut footprint = [[0.; 3]; 6];
    let mut count = 0;
    let bottom = match shape {
        0 => half[0],
        2 => half[0] * axis[1].abs() + half[1] * horizontal,
        3 | 4 => {
            let mut depth = 0_f64;
            let eps = 1e-7 * half.into_iter().fold(1., f64::max);
            for v in poly::wedge_vertices(shape, rot, half) {
                depth = depth.max(-v[1]);
                let p = scale3(v, 0.9);
                if !footprint[..count].iter().any(|q: &Point|
                    (p[0]-q[0]).abs() <= eps && (p[2]-q[2]).abs() <= eps)
                {
                    footprint[count] = p;
                    count += 1;
                }
            }
            depth
        }
        _ => world_extents(&rot, half)[1],
    };
    let radial = 0.9 * half[1];
    let diagonal = radial * std::f64::consts::FRAC_1_SQRT_2;
    // Project the box onto the horizontal plane. A vertical local axis
    // contributes no footprint, so upright and quarter-turned parts keep
    // four distinct rays even with float32 rotation noise.
    let span = std::array::from_fn::<_, 3, _>(|i| {
        if rot[i].abs() < 1e-7 && rot[6+i].abs() < 1e-7 { 0. } else { size[i] * 0.45 }
    });
    let offsets = (0..8).filter_map(move |bits| {
        if count != 0 {
            return footprint[..count].get(bits).copied();
        }
        if disk {
            let (x,z) = match bits / 2 {
                0 => (radial, 0.),
                1 => (0., radial),
                2 => (diagonal, diagonal),
                _ => (diagonal, -diagonal),
            };
            return Some(if bits % 2 == 0 { [x,0.,z] } else { [-x,0.,-z] });
        }
        if shape == 2 {
            // Project each cap onto the floor. Sample both sides of the
            // axle and the world X/Z extrema, independent of axial spin.
            let sign = if bits % 2 == 0 { 1. } else { -1. };
            let cap = scale3(axis, sign * 0.9 * half[0]);
            if bits < 4 {
                let side = if bits < 2 { radial } else { -radial };
                return Some(add3(cap, scale3([-axis[2],0.,axis[0]], side / horizontal)));
            }
            let i = if bits < 6 { 0 } else { 2 };
            if axis[i].abs() < 1e-7 { return None; }
            let mut rim = scale3(axis, -axis[i]);
            rim[i] += 1.;
            let length = len3(rim);
            if length < 1e-7 { return None; }
            return Some(add3(cap, scale3(rim, sign * axis[i].signum() * radial / length)));
        }
        let mut corner = span;
        for (i, value) in corner.iter_mut().enumerate() {
            if bits & (1 << (2-i)) != 0 {
                if *value == 0. { return None; }
                *value = -*value;
            }
        }
        Some(mul_mat_vec(&rot, corner))
    });
    (bottom, offsets)
}

// Only when a closer support is still possible. These points lie inside
// the existing search envelope, even for a quarter-turned block.
fn edge_midpoints(shape: u8, rot: [f64;9], size: Point) -> impl Iterator<Item=Point> {
    let mut axes = [[0.;3];2];
    if shape == 1 {
        if let Some(vertical) = (0..3).find(|&i| rot[i].abs()<1e-7 && rot[6+i].abs()<1e-7) {
            for (j,axis) in axes.iter_mut().enumerate() {
                let i = (vertical+j+1)%3;
                *axis = scale3([rot[i],0.,rot[6+i]],size[i]*0.45);
            }
        }
    } else if shape == 2 && rot[3].abs()<1e-7 {
        // Use the axle and its horizontal perpendicular, not the local
        // Y/Z directions, so the rays do not move with barrel spin.
        axes[0] = scale3([rot[0],0.,rot[6]],size[0]*0.45);
        axes[1] = scale3([-rot[6],0.,rot[0]],size[1].min(size[2])*0.45);
    }
    axes.into_iter().filter(|v| *v != [0.;3]).flat_map(|v| [v,scale3(v,-1.)])
}

struct MeshFootprint {
    center: bool,
    bottom: f64,
    points: [Point; 16],
    count: usize,
}

fn load_mesh(ctx: &world::WorldRef, part: &str) -> Option<geometry::FixedGeometry> {
    #[cfg(test)]
    MESH_LOADS.with(|n| n.set(n.get()+1));
    geometry::FixedGeometry::local(ctx, part)
}

pub(super) struct StepProbe {
    filter: geometry::SensorFilter,
    mesh: Option<Box<StepMesh>>,
}

#[derive(Default)]
struct StepMesh {
    fallback: std::cell::OnceCell<Option<geometry::FixedGeometry>>,
    projected: Option<([f64; 9], Option<MeshFootprint>)>,
}

fn project_mesh(mesh: &geometry::FixedGeometry, rot: [f64; 9]) -> Option<MeshFootprint> {
    let mut out = MeshFootprint { center: false, bottom: 0., points: [[0.; 3];16], count: 0 };
    let mut height = 0_f64;
    // Reserve eight slots for the outer silhouette even if the first
    // component alone would fill the whole ray budget.
    let mut extreme = [[0.;3];8];
    let mut scores = [f64::NEG_INFINITY;8];
    let insert = |out: &mut MeshFootprint, p: Point| {
        if !out.points[..out.count].iter().any(|q|
            (q[0]-p[0]).abs() < 1e-6 && (q[2]-p[2]).abs() < 1e-6)
        {
            out.points[out.count] = p;
            out.count += 1;
        }
    };
    mesh.visit_collision_vertices(|v| {
        let p = mul_mat_vec(&rot, v);
        let [x,y,z] = p;
        height = height.max(y);
        out.bottom = out.bottom.max(-y);
        if out.count < 8 { insert(&mut out, p); }
        for (i, score) in [x,-x,z,-z,x+z,x-z,-x+z,-x-z].into_iter().enumerate() {
            if score > scores[i] {
                scores[i] = score;
                extreme[i] = p;
            }
        }
    });
    if out.count == 0 { return None; }
    for p in extreme { insert(&mut out, p); }
    // Trace the world vertical through the local collider, not its box.
    let up = [rot[3], rot[4], rot[5]];
    out.center = mesh.camera_distance(scale3(up, -out.bottom-1.), up,
        height + out.bottom + 2., &mut 0).ok()?.is_some();
    Some(out)
}

// World-space search envelope, independent of whether a ray has a hit.
fn extents(ctx: &world::WorldRef, id: &str) -> Option<Aabb3> {
    let part = ctx.borrow().nodes.live_parent(id)?;
    if !world::is_a(ctx, &part, "BasePart") {
        return None;
    }
    let (p, rot) = read_part_frame(ctx, &part)?;
    let reach = reach(ctx, id);
    let mut bounds = Aabb3 { min: p, max: p };
    if reach <= 0. {
        return Some(bounds);
    }
    if let Some((dir, offset, height)) = ladder(ctx, id, rot) {
        if height > 0. {
            bounds.min[1] -= offset;
            bounds.max[1] = bounds.min[1] + height;
            bounds = bounds.swept(scale3(dir, reach));
        }
    } else {
        let include = |offset: Point| {
            for i in [0, 2] {
                bounds.min[i] = bounds.min[i].min(p[i] + offset[i]);
                bounds.max[i] = bounds.max[i].max(p[i] + offset[i]);
            }
        };
        if let Some(mesh) = geometry::moving_mesh(&ctx.borrow(), &part)
            .then(|| load_mesh(ctx, &part)).flatten().and_then(|m| project_mesh(&m, rot)) {
            mesh.points[..mesh.count].iter().copied().for_each(include);
        } else if let Some(size) = read_part_size(ctx, &part) {
            floor_offsets(ctx, &part, rot, size).1.for_each(include);
        }
        bounds.min[1] -= reach;
    }
    Some(bounds)
}

fn probe(ctx: &world::WorldRef, id: &str) -> mlua::Result<Option<Hit>> {
    #[cfg(test)]
    PROBES.with(|n| n.set(n.get() + 1));
    let Some(part) = ctx.borrow().nodes.live_parent(id) else {
        return Ok(None);
    };
    if !world::is_a(ctx, &part, "BasePart") {
        return Ok(None);
    }
    let Some(root) = joint_graph::sensor_root(ctx, &part)? else {
        return Ok(None);
    };
    let Some((p, rot)) = read_part_frame(ctx, &part) else {
        return Ok(None);
    };
    probe_at(ctx, id, &root, &part, p, rot, None)
}

pub(super) fn probe_at(
    ctx: &world::WorldRef,
    id: &str,
    root: &str,
    part: &str,
    p: Point,
    rot: [f64; 9],
    step: Option<(&geometry::SensorScene<'_>, usize, &mut Option<Box<StepProbe>>, Option<&SimulatedAssembly>)>,
) -> mlua::Result<Option<Hit>> {
    let reach = reach(ctx, id);
    if reach <= 0. {
        return Ok(None);
    }
    // One-shot reads stay on the stack. Only allocate a reusable filter
    // if an automatic controller actually resamples during a long step.
    let local;
    let (filter, moving, cache) = if let Some((scene, owner, slot, body)) = step {
        if slot.is_none() {
            *slot = Some(Box::new(StepProbe {
                filter: geometry::sensor_filter(ctx, root, part)?,
                mesh: geometry::moving_mesh(&ctx.borrow(), part).then(Box::default),
            }));
        }
        let probe = slot.as_deref_mut().unwrap();
        (&probe.filter, Some((scene, owner)), probe.mesh.as_deref_mut().map(|m| (m, body)))
    } else {
        local = geometry::sensor_filter(ctx, root, part)?;
        (&local, None, None)
    };
    let mut ray = geometry::sensor_rays(ctx, root, filter, reach, moving)?;
    let mut cast = |origin, dir, corner| -> mlua::Result<Option<Hit>> {
        #[cfg(test)]
        FLOOR_RAYS.with(|n| n.set(n.get()+1));
        Ok(ray(origin, dir, corner)?.map(|hit| {
            let pos = add3(origin, scale3(dir, hit.distance));
            (hit, pos)
        }))
    };
    if let Some((dir, offset, height)) = ladder(ctx, id, rot) {
        use crate::humanoid_motion::LadderScan;
        if height == 0. {
            return Ok(None);
        }
        let count = (height / 0.25).ceil().clamp(1., 64.) as usize;
        let base = p[1] - offset;
        let mut cuts = [0.; 129];
        for (i, y) in cuts[..=count].iter_mut().enumerate() {
            *y = base + height * i as f64 / count as f64;
        }
        let (n, has_truss) = geometry::ladder_cuts(ctx, root, filter, [p[0],base,p[2]], dir, reach,
            moving, &mut cuts, count+1)?;
        let cuts = &cuts[..n];
        let mut scan = LadderScan::new(has_truss);
        for pair in cuts.windows(2) {
            let spacing = pair[1] - pair[0];
            if spacing <= 1e-9 { continue; }
            let y = pair[0] + spacing * 0.5;
            #[cfg(test)]
            LADDER_RAYS.with(|n| n.set(n.get()+1));
            let sample = cast([p[0], y, p[2]], dir, false)?
                .filter(|(h, _)| h.normal[1].abs() < 0.5)
                .map(|hit| {
                    let truss = has_truss && world::is_a(ctx, &hit.0.id, "TrussPart");
                    (hit, truss)
                });
            if let Some(hit) = scan.sample(spacing, sample) {
                return Ok(Some(hit));
            }
        }
        return Ok(scan.finish());
    }
    let down = [0., -1., 0.];
    // Geometry is fixed within a step. Translation moves only the ray
    // origins, while rotation also changes the projected support points.
    let single;
    let mesh = if let Some((cache, body)) = cache {
        if cache.projected.as_ref().is_none_or(|(r, _)| *r != rot) {
            let source = body.and_then(|b| b.local_geometry(ctx, part)).map(|(_, m)| m)
                .or_else(|| cache.fallback.get_or_init(|| {
                    #[cfg(test)]
                    STEP_LOADS.with(|n| n.set(n.get()+1));
                    load_mesh(ctx, part)
                }).as_ref());
            cache.projected = Some((rot, source.and_then(|m| project_mesh(m, rot))));
        }
        cache.projected.as_ref().and_then(|(_, m)| m.as_ref())
    } else if moving.is_none() && geometry::moving_mesh(&ctx.borrow(), part) {
        single = load_mesh(ctx, part).and_then(|m| project_mesh(&m, rot));
        single.as_ref()
    } else { None };
    let mut best = if mesh.is_none_or(|m| m.center) { cast(p, down, false)? } else { None };
    let Some(size) = read_part_size(ctx, &part) else {
        return Ok(best);
    };
    // A longer search must not hide a nearer ledge. Stop as soon as
    // the foot touches a floor: any higher corner hit is a side wall.
    let touching = |bottom: f64, best: &Option<Hit>| best.as_ref()
        .is_some_and(|b| b.0.distance <= bottom + 1e-7 * bottom.max(1.));
    // Include the exact search limit after a miss. Only a level
    // center hit can safely shorten the footprint query.
    let lower = |bottom: f64, best: &Option<Hit>| match best {
        None => Some(p[1]-reach),
        Some((hit,point)) if hit.normal == [0.,1.,0.] =>
            Some(point[1]+5e-8*bottom.max(1.)),
        _ => None,
    };
    let mut check = |bottom: f64, offset: Point, best: &mut Option<Hit>| -> mlua::Result<()> {
        if let Some(hit) = cast([p[0] + offset[0], p[1], p[2] + offset[2]], down, true)? {
            let eps = 1e-7 * bottom.max(1.);
            if hit.0.distance + eps >= bottom && best.as_ref().is_none_or(|b| {
                let n = b.0.normal;
                if n[1] > 1e-6 && n[1] < 1. - 1e-9 && dot3(hit.0.normal,n) > 1. - 1e-7 {
                    // Parallel ramps can be split across parts or terrain
                    // cells. Compare plane separation, not the rise between
                    // ray origins. Allow float32 pose error along the normal.
                    let scale = (0..3).map(|i| n[i].abs() * b.1[i].abs().max(hit.1[i].abs()))
                        .sum::<f64>();
                    dot3(sub3(hit.1,b.1),n) > eps.max(2. * f32::EPSILON as f64 * scale)
                } else {
                    hit.0.distance + eps < b.0.distance
                }
            }) {
                *best = Some(hit);
            }
        }
        Ok(())
    };
    if let Some(mesh) = mesh {
        if touching(mesh.bottom,&best) { return Ok(best); }
        if let Some(y) = lower(mesh.bottom,&best) {
            // Collision vertices can extend beyond the authored part size.
            // Bound exactly the rays we are about to cast.
            let mut low = [f64::INFINITY,y,f64::INFINITY];
            let mut high = [f64::NEG_INFINITY,p[1],f64::NEG_INFINITY];
            for offset in &mesh.points[..mesh.count] {
                for axis in [0,2] {
                    let x = p[axis] + offset[axis];
                    low[axis] = low[axis].min(x);
                    high[axis] = high[axis].max(x);
                }
            }
            if !filter.may_have_floor(ctx,low,high,moving) { return Ok(best); }
        }
        for &offset in &mesh.points[..mesh.count] {
            if touching(mesh.bottom,&best) { break; }
            check(mesh.bottom, offset, &mut best)?;
        }
    } else {
        let (bottom, offsets) = floor_offsets(ctx, part, rot, size);
        if touching(bottom,&best) { return Ok(best); }
        if let Some(y) = lower(bottom,&best) {
            let span = world_extents(&rot,scale3(size,0.5));
            let low = [p[0]-span[0],y,p[2]-span[2]];
            let high = [p[0]+span[0],p[1],p[2]+span[2]];
            if !filter.may_have_floor(ctx,low,high,moving) { return Ok(best); }
        }
        for offset in offsets {
            if touching(bottom,&best) { return Ok(best); }
            check(bottom, offset, &mut best)?;
        }
        if !touching(bottom,&best) {
            let shape = geometry::simulation_shape(&ctx.borrow(), part);
            for offset in edge_midpoints(shape,rot,size) {
                check(bottom, offset, &mut best)?;
                if touching(bottom,&best) { break; }
            }
        }
    }
    Ok(best)
}

#[cfg(test)]
thread_local! {
    pub(super) static STEP_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static MESH_LOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static LADDER_RAYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static FLOOR_RAYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn update(lua: &Lua, ctx: &world::WorldRef, id: &str) -> mlua::Result<()> {
    if SensorHistory::<()>::get(lua, ctx, id).is_some() {
        return Ok(());
    }
    if read_enum_val(ctx, id, "UpdateType") == Some(1) {
        return Ok(());
    }
    let (part, pos, normal, material) = match probe(ctx, id)? {
        Some((hit, pos)) => (Some(hit.id), pos, hit.normal, hit.material),
        None => (None, [0.; 3], [0., 1., 0.], 1792),
    };
    // Compare at script precision before allocating output dictionaries.
    // Constructor defaults and live probes can encode the same frame differently.
    let vector = |v: Point| v.map(|n| n as f32);
    let changed = [
        read_ref(ctx, id, "SensedPart") != part,
        read_cframe_prop(ctx, id, "HitFrame").is_none_or(|(p, r)| {
            vector(p) != vector(pos) || r.map(|n| n as f32) != IDENTITY_ROT.map(|n| n as f32)
        }),
        read_vec3_prop(ctx, id, "HitNormal").map(vector) != Some(vector(normal)),
        read_enum_val(ctx, id, "SensedMaterial") != Some(material),
    ];
    if changed[0] {
        let value = part.map_or(Json::Null, |part| json!({"$ref":part}));
        world::set_engine_property(ctx, id, "SensedPart", value, None)?;
    }
    if changed[1] {
        let frame = json!({"$cframe":{"position":pos,"rotation":IDENTITY_ROT}});
        world::set_engine_property(ctx, id, "HitFrame", frame, None)?;
    }
    if changed[2] {
        world::set_engine_property(ctx, id, "HitNormal", json!({"$vector3":normal}), None)?;
    }
    if changed[3] {
        let value = json!({"$enum":{"type":"Material","value":material}});
        world::set_engine_property(ctx, id, "SensedMaterial", value, None)?;
    }
    SensorHistory::record(lua, ctx, id, ());
    for (key, dirty) in KEYS.into_iter().zip(changed) {
        if dirty && ctx.borrow().nodes.is_live(id) {
            world::emit_property_changed_direct(lua, ctx, id, key)?;
        }
    }
    if changed.contains(&true) && ctx.borrow().nodes.is_live(id) {
        signals::fire(lua, ctx, id, "OnSensorOutputChanged", MultiValue::new())?;
    }
    Ok(())
}

fn get(lua: &Lua, ctx: &world::WorldRef, id: &str, key: &str) -> mlua::Result<Option<Value>> {
    update(lua, ctx, id)?;
    let value = world::get_property(ctx, id, key)?;
    if key == "SensedPart" {
        return Ok(Some(
            match world::ref_id(&value).filter(|p| ctx.borrow().nodes.is_live(p)) {
                Some(part) => world::instance(lua, ctx, &part)?,
                None => Value::Nil,
            },
        ));
    }
    Ok(Some(values::from_json(lua, &value)?))
}

pub(super) fn install(ctx: &world::WorldRef) {
    world::register_method(
        ctx,
        "ControllerPartSensor",
        "GetExtents",
        |lua, ctx, id, _| {
            let bounds = extents(ctx, id).unwrap_or(Aabb3 {
                min: [0.; 3],
                max: [0.; 3],
            });
            let mut out = MultiValue::new();
            for point in [bounds.min, bounds.max] {
                out.push_back(values::from_json(lua, &json!({"$vector3":point}))?);
            }
            Ok(out)
        },
    );
    for key in KEYS {
        world::register_class_keyed_getter(ctx, "ControllerPartSensor", key, get);
    }
    world::register_method(ctx, "ControllerPartSensor", "Sense", |lua, ctx, id, _| {
        update(lua, ctx, id)?;
        Ok(MultiValue::new())
    });
}

#[cfg(test)]
mod checks {
    use super::*;
    #[test]
    fn ladder_dimensions_clamp_before_readback_and_change_notifications() {
        let (lua, ctx, sched) = tests::setup_world(vec![]);
        lua.load(r#"
            local p=Instance.new("Part",workspace)
            p.Anchored=true
            p.Position=Vector3.new(0,20,0)
            local s=Instance.new("ControllerPartSensor",p)
            assert(s.LadderSearchHeight==6 and s.LadderSearchOffset==5)
            events={}
            for _,key in {"LadderSearchHeight","LadderSearchOffset"} do
                events[key]=0
                s:GetPropertyChangedSignal(key):Connect(function() events[key]+=1 end)
                s[key]=-3
                assert(s[key]==0,key.." read back "..tostring(s[key]))
                s[key]=-10
                assert(s[key]==0)
            end
            s.SensorMode=Enum.SensorMode.Ladder
            s.SearchDistance=4
            local lo,hi=s:GetExtents()
            assert(lo==p.Position and hi==p.Position)
            s.LadderSearchHeight=2.5
            lo,hi=s:GetExtents()
            assert(lo.Y==20 and hi.Y==22.5)
        "#).exec().unwrap();
        tests::pump_frames(&lua,&ctx,&sched,1,1./60.);
        lua.load("assert(events.LadderSearchHeight==2 and events.LadderSearchOffset==1)").exec().unwrap();
    }

    #[test]
    fn extents_follow_floor_and_ladder_search_geometry() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(
            r#"
            local v=Vector3.new
            local p=Instance.new("Part",workspace)
            p.Size=v(4,2,2)
            p.CFrame=CFrame.new(10,8,3)
            local s=Instance.new("ControllerPartSensor",p)
            s.SearchDistance=6
            local function check(a,b)
                local lo,hi=s:GetExtents()
                assert((lo-a).Magnitude<.0001,tostring(lo))
                assert((hi-b).Magnitude<.0001,tostring(hi))
            end
            check(v(8.2,2,2.1),v(11.8,8,3.9))
            s.SensorMode=Enum.SensorMode.Ladder
            s.LadderSearchOffset=2
            s.LadderSearchHeight=5
            check(v(10,6,-3),v(10,11,3))
            p.CFrame=CFrame.new(10,8,3)*CFrame.Angles(0,math.pi/2,0)
            s.SensorMode=Enum.SensorMode.ClassicLadder
            check(v(4,6,3),v(10,11,3))
            s.SensorMode=Enum.SensorMode.ClassicFloor
            check(v(9.1,2,1.2),v(10.9,8,4.8))
            s.SearchDistance=0
            check(p.Position,p.Position)
            s.Parent=nil
            check(Vector3.zero,Vector3.zero)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn alternating_reads_reuse_probes_until_a_listener_moves_the_floor() {
        let (lua, ctx, sched) = tests::hero_world();
        lua.load(r#"
            local root=workspace.Hero.HumanoidRootPart
            a=Instance.new("ControllerPartSensor",root)
            b=Instance.new("ControllerPartSensor",root)
            a.SearchDistance=5
            b.SearchDistance=5
            events=0
            a.OnSensorOutputChanged:Connect(function()
                events+=1
                if events==1 then
                    workspace.Baseplate.Position=Vector3.new(0,-30,0)
                    assert(b.SensedPart==nil and a.SensedPart==nil)
                    moved=true
                end
            end)
            a:Sense()
            b:Sense()
            a:Sense()
        "#).exec().unwrap();
        PROBES.with(|n| n.set(0));
        lua.load(r#"
            for i=1,32 do
                assert(a.SensedPart==workspace.Baseplate)
                assert(b.SensedPart==workspace.Baseplate)
            end
        "#).exec().unwrap();
        assert_eq!(PROBES.with(|n| n.get()), 0);
        tests::pump_frames(&lua, &ctx, &sched, 2, 1./60.);
        lua.load("assert(moved and events==2,tostring(events))").exec().unwrap();
    }

    #[test]
    fn controller_sensor_only_signals_changes_visible_to_luau() {
        let (lua, ctx, sched) = tests::hero_world();
        lua.load(r#"
            s=Instance.new("ControllerPartSensor",workspace.Hero.HumanoidRootPart)
            changes={}
            for _,key in {"HitNormal","HitFrame","SensedMaterial","SensedPart"} do
                s:GetPropertyChangedSignal(key):Connect(function()
                    changes[key]=(changes[key] or 0)+1
                end)
            end
            s.OnSensorOutputChanged:Connect(function() changes.events=(changes.events or 0)+1 end)
            s:Sense()
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
        lua.load(r#"
            assert(next(changes)==nil,"empty probe changed "..tostring(next(changes)))
            s.SearchDistance=5
            s:Sense()
            assert(s.SensedPart==workspace.Baseplate and s.HitFrame==CFrame.identity)
        "#).exec().unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 1, 1. / 60.);
        lua.load(r#"
            assert(changes.events==1 and changes.SensedPart==1 and changes.SensedMaterial==1)
            assert(not changes.HitNormal and not changes.HitFrame)
        "#).exec().unwrap();
    }

    #[test]
    fn controller_sensor_manual_and_automatic_changes_are_coherent() {
        let (lua, ctx, sched) = tests::hero_world();
        lua.load(
            r#"
            s=Instance.new("ControllerPartSensor",workspace.Hero.HumanoidRootPart)
            s.SearchDistance=5
            samples={}
            s.OnSensorOutputChanged:Connect(function()
                table.insert(samples,s.HitFrame.Position.Y)
            end)
            s:Sense()
            s:Sense()
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
        lua.load(
            r#"
            assert(#samples==1 and samples[1]==0,table.concat(samples,","))
            s.UpdateType=Enum.SensorUpdateType.Manual
            s.HitFrame=CFrame.new(0,7,0)
            s.HitFrame=CFrame.new(0,7,0)
            s:Sense()
            assert(s.HitFrame.Position.Y==7)
        "#,
        )
        .exec()
        .unwrap();
        tests::pump_frames(&lua, &ctx, &sched, 2, 1. / 60.);
        lua.load(
            r#"
            assert(#samples==2 and samples[2]==7,table.concat(samples,","))
            s.UpdateType=Enum.SensorUpdateType.OnRead
            assert(s.HitFrame.Position.Y==0)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn empty_ladder_skips_rays_until_a_truss_enters_range() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local root = Instance.new("Part",workspace)
            root.Anchored,root.Position = true,Vector3.new(0,30,0)
            sensor = Instance.new("ControllerPartSensor",root)
            sensor.SensorMode = Enum.SensorMode.Ladder
            sensor.LadderSearchOffset,sensor.SearchDistance,sensor.LadderSearchHeight = 2,5,5
        "#).exec().unwrap();
        LADDER_RAYS.with(|n| n.set(0));
        lua.load("assert(sensor.SensedPart == nil)").exec().unwrap();
        assert_eq!(LADDER_RAYS.with(|n| n.get()),0);
        lua.load(r#"
            truss = Instance.new("TrussPart",workspace)
            truss.Anchored,truss.Size,truss.Position = true,Vector3.new(2,8,2),Vector3.new(0,30,-3)
            assert(sensor.SensedPart == truss)
            truss.Position = Vector3.new(10,30,-3)
        "#).exec().unwrap();
        LADDER_RAYS.with(|n| n.set(0));
        lua.load("assert(sensor.SensedPart == nil)").exec().unwrap();
        assert_eq!(LADDER_RAYS.with(|n| n.get()),0);
    }

    #[test]
    fn ladder_scan_stops_at_rungs_when_truss_is_out_of_reach() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local root = Instance.new("Part",workspace)
            root.Position = v(0,20,0)
            local function rung(y)
                local p = Instance.new("Part",workspace)
                p.Anchored,p.Size,p.Position = true,v(2,.5,.5),v(0,y,-2)
                return p
            end
            lo,hi = rung(21),rung(22)
            sensor = Instance.new("ControllerPartSensor",root)
            sensor.SensorMode = Enum.SensorMode.Ladder
            sensor.LadderSearchOffset,sensor.SearchDistance,sensor.LadderSearchHeight = 0,5,64
            truss = Instance.new("TrussPart",workspace)
            truss.Position = v(500,24,-3)
        "#).exec().unwrap();
        LADDER_RAYS.with(|n| n.set(0));
        lua.load("assert(sensor.SensedPart == lo)").exec().unwrap();
        let rays = LADDER_RAYS.with(|n| n.get());
        assert!((1..=8).contains(&rays), "cast {rays} rays for a distant truss");
        lua.load("truss.Position=Vector3.new(0,40,-3); assert(sensor.SensedPart==truss)").exec().unwrap();
    }

    #[test]
    fn ladder_sensor_prioritizes_visible_truss_over_lower_rungs() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local function part(class, y, z, height)
                local p = Instance.new(class,workspace)
                p.Anchored,p.Size,p.Position = true,v(2,height,2),v(0,y,z)
                return p
            end
            local root = part("Part",20,0,2)
            local lo = part("Part",21,-3,.5)
            part("Part",22,-3,.5)
            local truss = part("TrussPart",25,-3,2)
            local sensor = Instance.new("ControllerPartSensor",root)
            sensor.SearchDistance,sensor.LadderSearchHeight,sensor.LadderSearchOffset = 5,6,0
            for _, mode in {Enum.SensorMode.Ladder,Enum.SensorMode.ClassicLadder} do
                sensor.SensorMode = mode
                assert(sensor.SensedPart == truss, "lower rungs masked visible truss")
                assert(sensor.HitFrame.Position.Y >= 24)
                local wall = part("Part",25,-2,2)
                assert(sensor.SensedPart == lo, "occluded truss won")
                wall:Destroy()
                truss.CanCollide = false
                assert(sensor.SensedPart == lo, "noncollidable truss won")
                truss.CanCollide = true
            end
        "#).exec().unwrap();
    }

    #[test]
    fn tapered_rungs_use_the_thin_end_at_the_sensor() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local root=Instance.new("Part",workspace)
            local s=Instance.new("ControllerPartSensor",root)
            s.SensorMode=Enum.SensorMode.Ladder
            s.SearchDistance,s.LadderSearchHeight,s.LadderSearchOffset=4,6,0
            for class,sign in {WedgePart=1,CornerWedgePart=-1} do
                local function rung(y)
                    local p=Instance.new(class,workspace)
                    p.Anchored,p.Size=true,Vector3.new(.25,1,2)
                    p.CFrame=CFrame.new(0,y,-2)*CFrame.Angles(0,sign*math.pi/2,0)
                    return p
                end
                local lo,hi=rung(21.5),rung(22.5)
                for _,x in {-.94,-.8,.94,-1.01} do
                    root.Position=Vector3.new(x,20,0)
                    local expected=if x>=-1 and x<0 then lo else nil
                    assert(s.SensedPart==expected,class.." at "..x)
                end
                lo:Destroy()
                hi:Destroy()
            end
        "#).exec().unwrap();
    }

    #[test]
    fn ball_ladder_tracks_pitch_lateral_offset_and_reach() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local function rung(y)
                local p=Instance.new("Part",workspace)
                p.Shape=Enum.PartType.Ball
                p.Anchored,p.Size,p.Position=true,Vector3.new(.125,.125,.125),Vector3.new(0,y,-2)
                return p
            end
            local lo,hi=rung(21),rung(22)
            local root=Instance.new("Part",workspace)
            local s=Instance.new("ControllerPartSensor",root)
            s.SensorMode=Enum.SensorMode.Ladder
            s.LadderSearchHeight,s.LadderSearchOffset=6,0
            for _,slope in {0,.25,-.25} do
                for _,x in {0,.04,-.06,.07} do
                    root.CFrame=CFrame.new(x,20,0)*CFrame.Angles(math.atan(slope),0,0)
                    s.SearchDistance=3
                    local expected=if math.abs(x)<.0625 then lo else nil
                    assert(s.SensedPart==expected,"slope "..slope.." x "..x)
                    s.SearchDistance=1.9
                    assert(not s.SensedPart)
                end
            end
        "#).exec().unwrap();
    }

    #[test]
    fn cylinder_ladder_does_not_depend_on_sample_grid_alignment() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local function rung(y)
                local p=Instance.new("Part",workspace)
                p.Shape=Enum.PartType.Cylinder
                p.Anchored,p.Size,p.Position=true,Vector3.new(4,.125,.125),Vector3.new(0,y,-2)
                return p
            end
            local lo,hi=rung(21),rung(22)
            local root=Instance.new("Part",workspace)
            local s=Instance.new("ControllerPartSensor",root)
            s.SensorMode=Enum.SensorMode.Ladder
            s.SearchDistance,s.LadderSearchHeight,s.LadderSearchOffset=4,6,0
            for i=-8,8 do
                root.Position=Vector3.new(0,20+i/128,0)
                assert(s.SensedPart==lo,"missed round rung at offset "..i)
            end
        "#).exec().unwrap();
    }

    #[test]
    fn ladder_sensor_tracks_thin_capsule_rungs_and_rounded_ends() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local function rung(y)
                local p=Instance.new("Part",workspace)
                p.Shape=Enum.PartType.Capsule
                p.Anchored,p.Size=true,Vector3.new(.0625,4,.0625)
                p.CFrame=CFrame.new(0,y,-2)*CFrame.Angles(0,0,.4-math.pi/2)
                return p
            end
            local lo,hi=rung(21),rung(22)
            local root=Instance.new("Part",workspace)
            local s=Instance.new("ControllerPartSensor",root)
            s.SensorMode=Enum.SensorMode.Ladder
            s.SearchDistance,s.LadderSearchHeight,s.LadderSearchOffset=4,6,0
            for _,x in {0,.5,-.5,1.82} do
                root.Position=Vector3.new(x,20,0)
                assert(s.SensedPart==lo,"missed capsule at "..x)
                assert(math.abs(s.HitFrame.Position.Y-21-math.tan(.4)*x)<.03)
            end
            root.Position=Vector3.new(1.86,20,0)
            assert(not s.SensedPart,"past the rounded tips")
            root.Position=Vector3.new(0,20,0)
            s.SearchDistance=1.9
            assert(not s.SensedPart,"beyond reach")
        "#).exec().unwrap();
    }

    #[test]
    fn ladder_sensor_tracks_slanted_cylinder_rungs() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local function rung(y)
                local p=Instance.new("Part",workspace)
                p.Shape=Enum.PartType.Cylinder
                p.Anchored,p.Size=true,Vector3.new(8,.0625,.0625)
                p.CFrame=CFrame.new(0,y,-2)*CFrame.Angles(0,0,.4)
                return p
            end
            local lo,hi=rung(21),rung(22)
            local root=Instance.new("Part",workspace)
            local s=Instance.new("ControllerPartSensor",root)
            s.SensorMode=Enum.SensorMode.Ladder
            s.SearchDistance,s.LadderSearchHeight,s.LadderSearchOffset=4,6,0
            for _,x in {0,.5,-.5} do
                root.Position=Vector3.new(x,20,0)
                assert(s.SensedPart==lo,"missed cylinder at "..x)
                assert(math.abs(s.HitFrame.Position.Y-21-math.tan(.4)*x)<.02)
            end
            hi.Position=Vector3.new(0,24,-2)
            assert(not s.SensedPart)
        "#).exec().unwrap();
    }

    #[test]
    fn slanted_rungs_use_the_height_at_the_sensor() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local function rung(y)
                local p = Instance.new("Part",workspace)
                p.Anchored,p.Size = true,Vector3.new(8,.0625,.5)
                p.CFrame = CFrame.new(0,y,-2)*CFrame.Angles(0,0,.4)
                return p
            end
            local lo,hi = rung(21),rung(22)
            local root = Instance.new("Part",workspace)
            local s = Instance.new("ControllerPartSensor",root)
            s.SearchDistance,s.LadderSearchHeight,s.LadderSearchOffset = 5,6,0
            s.SensorMode = Enum.SensorMode.Ladder
            for _,x in {-.5,0,.5} do
                root.CFrame = CFrame.new(x,20,0)
                assert(s.SensedPart==lo, "missed slanted rung at "..x)
                assert(math.abs(s.HitFrame.Position.Y-21-x*math.tan(.4))<.04)
            end
        "#).exec().unwrap();
    }

    #[test]
    fn pitched_ladder_sensor_samples_thin_rung_faces_at_their_depth() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local function rung(y)
                local p = Instance.new("Part",workspace)
                p.Anchored,p.Size,p.Position = true,v(4,.0625,.5),v(0,y,-2.25)
                return p
            end
            local root = Instance.new("Part",workspace)
            local low,high = rung(22),rung(23)
            local s = Instance.new("ControllerPartSensor",root)
            s.SearchDistance,s.LadderSearchHeight,s.LadderSearchOffset = 5,6,0
            for _, mode in {Enum.SensorMode.Ladder,Enum.SensorMode.ClassicLadder} do
                s.SensorMode = mode
                for _, slope in {0.25,-0.25} do
                    root.CFrame = CFrame.new(0,20,0)*CFrame.Angles(math.atan(slope),0,0)
                    for _,depth in {2,3} do
                        low.Position = v(0,22,-depth-.25)
                        high.Position = v(0,23,-depth-.25)
                        assert(s.SensedPart==low, "missed pitched ladder at "..slope)
                        assert(math.abs(s.HitFrame.Position.Z+depth)<.0001)
                        assert(s.HitNormal==Vector3.zAxis)
                        high.Position = v(0,24.25,-depth-.25)
                        assert(not s.SensedPart, "accepted oversized gap")
                    end
                end
            end
        "#).exec().unwrap();
    }

    #[test]
    fn ladder_sensor_resolves_thin_rungs_inside_a_single_mesh() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v=Vector3.new
            local model=Instance.new("Model")
            for _,y in {-0.5,0.5} do
                local p=Instance.new("Part",model)
                p.Anchored,p.Size,p.Position=true,v(4,.0625,.5),v(0,y,0)
            end
            local ladder=game:GetService("GeometryService"):BakeToMeshAsync(model)
            ladder.Anchored,ladder.Parent=true,workspace
            local root=Instance.new("Part",workspace)
            root.Anchored=true
            local s=Instance.new("ControllerPartSensor",root)
            s.LadderSearchHeight,s.LadderSearchOffset,s.SearchDistance=64,0,4
            for _,angle in {0,.65} do
                root.CFrame=CFrame.new(0,20,0)*CFrame.Angles(0,angle,0)
                ladder.CFrame=root.CFrame*CFrame.new(0,1.5,-2)
                for _,mode in {Enum.SensorMode.Ladder,Enum.SensorMode.ClassicLadder} do
                    s.SensorMode=mode
                    assert(s.SensedPart==ladder,"missed mesh rungs")
                    assert(math.abs(s.HitFrame.Position.Y-21)<.032)
                end
                ladder.CFrame=root.CFrame*CFrame.new(0,1.5,-6)
                assert(s.SensedPart==nil)
            end
        "#).exec().unwrap();
    }

    #[test]
    fn diagonal_ladder_scan_skips_side_clutter() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v=Vector3.new
            local function part(x,y,z)
                local p=Instance.new("Part",workspace)
                p.Anchored,p.Size,p.Position=true,v(1,.0625,.25),v(x,y,z)
                return p
            end
            local root=part(0,20,0)
            root.CFrame=CFrame.lookAt(root.Position,v(3,20,-4))
            for i=1,100 do part(2,26+i*.25,-.25) end
            local lower=part(1.5,21,-2)
            part(1.5,22,-2)
            local s=Instance.new("ControllerPartSensor",root)
            s.SensorMode=Enum.SensorMode.Ladder
            s.LadderSearchHeight,s.LadderSearchOffset,s.SearchDistance=64,0,4
            assert(s.SensedPart==lower,"off-axis blocks crowded out diagonal ladder")
        "#).exec().unwrap();
    }

    #[test]
    fn ladder_scan_ignores_decorations_and_repeated_edges_before_thin_rungs() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v=Vector3.new
            local function part(x,y,z)
                local p=Instance.new("Part",workspace)
                p.Anchored,p.Size,p.Position=true,v(3,.0625,.5),v(x,y,z)
                return p
            end
            for i,kind in {"ghost","stack"} do
                local x=i*20
                local root=part(x,20,0)
                for j=1,100 do
                    local p=part(x,if kind=="ghost" then 26+j*.25 else 35,-2)
                    p.CanCollide=kind=="stack"
                end
                local lower=part(x,21,-2)
                part(x,22,-2)
                local s=Instance.new("ControllerPartSensor",root)
                s.SensorMode=Enum.SensorMode.Ladder
                s.LadderSearchHeight,s.LadderSearchOffset,s.SearchDistance=64,0,4
                assert(s.SensedPart==lower,"missed thin rung: "..kind)
            end
        "#).exec().unwrap();
    }

    #[test]
    fn ladder_sensor_resolves_thin_rungs_and_exact_gaps() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local function part(y,z)
                local p=Instance.new("Part",workspace)
                p.Anchored,p.Size,p.Position=true,v(4,.0625,.5),v(0,y,z)
                return p
            end
            local root,lo,hi=part(20,0),part(21,-2),part(22,-2)
            local s=Instance.new("ControllerPartSensor",root)
            s.LadderSearchOffset,s.SearchDistance=0,4
            for _,mode in {Enum.SensorMode.Ladder, Enum.SensorMode.ClassicLadder} do
                s.SensorMode=mode
                for _,height in {6,64} do
                    s.LadderSearchHeight=height
                    for _,gap in {.25,.3125,1,2,2.0625} do
                        hi.Position=v(0,21.0625+gap,-2)
                        local expected=if gap>.3 and gap<=2 then lo else nil
                        assert(s.SensedPart==expected,"gap "..gap.." height "..height)
                    end
                end
            end
            hi.Position=v(0,22,-2)
            local wall=part(22,-1)
            wall.Size=v(4,6,.5)
            assert(not s.SensedPart,"saw ladder through wall")
            wall.CanCollide=false
            assert(s.SensedPart==lo)
        "#).exec().unwrap();
    }

    #[test]
    fn ladder_rung_spacing_is_independent_of_search_origin() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local function block(y,z)
                local p = Instance.new("Part",workspace)
                p.Size = v(4,.5,.5)
                p.Position = v(0,y,z)
                p.Anchored = true
                return p
            end
            local root, bottom, top = block(20,0), block(21,-2), block(22.5,-2)
            local s = Instance.new("ControllerPartSensor",root)
            s.SearchDistance = 4
            s.LadderSearchHeight = 6
            for _, mode in {Enum.SensorMode.Ladder, Enum.SensorMode.ClassicLadder} do
                s.SensorMode = mode
                for _, offset in {0,1,5,10} do
                    root.Position = v(0,20+offset,0)
                    s.LadderSearchOffset = offset
                    local lo, hi = s:GetExtents()
                    assert(lo.Y == 20 and hi.Y == 26)
                    top.Position = v(0,22.5,-2)
                    assert(s.SensedPart == bottom, "missed one-stud gap at offset " .. offset)
                    top.Position = v(0,23.5,-2)
                    assert(s.SensedPart == bottom, "missed two-stud gap")
                    top.Position = v(0,24.5,-2)
                    assert(s.SensedPart == nil, "accepted three-stud gap")
                    top.Position = v(0,21.75,-2)
                    assert(s.SensedPart == nil, "accepted a seam")
                end
            end
        "#).exec().unwrap();
    }

    #[test]
    fn controller_sensor_ignores_own_weld_and_recognizes_spaced_rungs() {
        let (lua, _, _) = tests::hero_world();
        lua.load(
            r#"
            local root=workspace.Hero.HumanoidRootPart
            local s=Instance.new("ControllerPartSensor",root)
            local function block(y,z,height)
                local p=Instance.new("Part",workspace)
                p.Size=Vector3.new(4,height,.5)
                p.Position=Vector3.new(0,y,z)
                p.Anchored=true
                return p
            end
            local shoe=block(1,0,.5)
            shoe.Anchored=false
            local w=Instance.new("WeldConstraint",root)
            w.Part0=root
            w.Part1=shoe
            s.SearchDistance=4
            assert(s.SensedPart==workspace.Baseplate,tostring(s.SensedPart))
            s.SensorMode=Enum.SensorMode.Ladder
            local wall=block(3,-2,12)
            assert(s.SensedPart==nil)
            wall:Destroy()
            local bottom=block(1,-2,.5)
            block(2.5,-2,.5)
            assert(s.SensedPart==bottom,tostring(s.SensedPart))
            s.LadderSearchHeight=1
            assert(s.SensedPart==nil)
        "#,
        )
        .exec()
        .unwrap();
    }

    #[test]
    fn split_mesh_foot_skips_empty_space_and_refreshes_without_a_center_ray() {
        let (lua, _, _) = tests::setup_world(vec![json!({
            "id":"feet","class_name":"UnionOperation","name":"Feet","parent":"ws",
            "properties":{"Anchored":true,"Size":{"$vector3":[24,2,8]},
                "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(1)}}
        })]);
        lua.load(r#"
            local foot=workspace.Feet
            foot.CFrame=CFrame.new(0,20,0)*CFrame.Angles(0,.4,0)
            sensor=Instance.new("ControllerPartSensor",foot)
            sensor.SearchDistance=5
        "#).exec().unwrap();
        FLOOR_RAYS.with(|n| n.set(0));
        lua.load("assert(sensor.SensedPart==nil)").exec().unwrap();
        assert_eq!(FLOOR_RAYS.with(|n| n.get()),0);
        lua.load(r#"
            local foot=workspace.Feet
            edge=Instance.new("Part",workspace)
            edge.Anchored=true
            edge.Size=Vector3.one
            edge.Position=foot.CFrame*Vector3.new(12,-5.5,4)
            assert(sensor.SensedPart==edge,"new support at reach boundary")
            edge.Position=Vector3.new(0,18,0)
            assert(sensor.SensedPart==nil,"gap")
            edge.Position=foot.CFrame*Vector3.new(-12,-2,-4)
            assert(sensor.SensedPart==edge,"moved support")
            edge:Destroy()
        "#).exec().unwrap();
        FLOOR_RAYS.with(|n| n.set(0));
        lua.load("assert(sensor.SensedPart==nil)").exec().unwrap();
        assert_eq!(FLOOR_RAYS.with(|n| n.get()),0);
    }

    #[test]
    fn mesh_floor_sensor_skips_gaps_and_tracks_rotated_feet() {
        let (lua, _, _) = tests::setup_world(vec![json!({
            "id":"feet","class_name":"UnionOperation","name":"Feet","parent":"ws",
            "properties":{"Anchored":true,"Size":{"$vector3":[24,2,8]},
                "PhysicalConfigData":{"$bytes_hex":crate::physical_config::tests::platform_hex(1)}}
        })]);
        lua.load(r#"
            local v = Vector3.new
            local model = Instance.new("Model")
            for _, x in {-8,8} do
                local p = Instance.new("Part", model)
                p.Size, p.Position, p.Anchored = v(8,2,8), v(x,0,0), true
            end
            local mesh = game:GetService("GeometryService"):BakeToMeshAsync(model)
            local edge = Instance.new("Part", workspace)
            edge.Anchored, edge.Size = true, v(1,1,1)
            for _, root in {workspace.Feet, mesh} do
                root.Anchored, root.Parent = true, workspace
                local s = Instance.new("ControllerPartSensor", root)
                s.SearchDistance = 5
                for _, angle in {0,math.pi/2} do
                    root.CFrame = CFrame.new(0,20,0)*CFrame.Angles(0,angle,0)
                    edge.Position = v(0,18,0)
                    assert(not s.SensedPart, "floor inside mesh gap")
                    edge.Position = root.CFrame * v(12,-2,4)
                    assert(s.SensedPart == edge, "missed projected mesh corner")
                end
                root.Size = v(12,2,4)
                assert(not s.SensedPart, "stale footprint after resize")
                local lo,hi = s:GetExtents()
                assert((lo-v(-2,15,-6)).Magnitude < .001 and (hi-v(2,20,6)).Magnitude < .001)
                edge.Position = root.CFrame * v(6,-2,2)
                assert(s.SensedPart == edge, "missed resized corner")
                root:Destroy()
            end
            local plain = Instance.new("MeshPart",workspace)
            plain.Anchored, plain.CFrame = true, CFrame.new(0,20,0)
            local sensor = Instance.new("ControllerPartSensor", plain)
            sensor.SearchDistance = 5
            edge.Position = v(0,18,0)
            assert(sensor.SensedPart == edge, "missing box fallback")
        "#).exec().unwrap();
    }

    #[test]
    fn wedge_floor_sensor_uses_projected_vertices_and_true_bottom() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local root = Instance.new("Part", workspace)
            local edge = Instance.new("Part", workspace)
            root.Anchored, edge.Anchored = true, true
            root.Size, edge.Size = v(4,4,4), v(.25,1,.25)
            local s = Instance.new("ControllerPartSensor", root)
            s.SearchDistance = 5
            for _, shape in {Enum.PartType.Wedge, Enum.PartType.CornerWedge} do
                root.Shape = shape
                root.CFrame = CFrame.new(0,20,0)*CFrame.Angles(0,0,math.pi/2)
                local z = if shape == Enum.PartType.Wedge then 1.8 else -1.8
                edge.Position = v(-1.8,17.5,-z)
                assert(not s.SensedPart, "support under missing vertex")
                edge.Position = v(-1.8,17.5,z)
                assert(s.SensedPart == edge, "missed wedge tip")
                root.CFrame = CFrame.new(0,20,0)
                edge.Position = v(-1.8,17.5,-z)
                assert(s.SensedPart == edge, "missed upright base")
            end
            root.Shape = Enum.PartType.Wedge
            root.CFrame = CFrame.new(0,20,0)*CFrame.Angles(-3*math.pi/4,0,0)
            edge.Position = v(1.8,18.5,1.8*math.sqrt(2))
            assert(s.SensedPart == edge, "used box depth below sloping face")
        "#).exec().unwrap();
    }

    #[test]
    fn round_floor_sensor_tracks_rim_without_box_corners_or_spin() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local root = Instance.new("Part", workspace)
            local edge = Instance.new("Part", workspace)
            root.Anchored, edge.Anchored = true, true
            root.Size, edge.Size = v(4,4,4), v(.25,1,.25)
            local s = Instance.new("ControllerPartSensor", root)
            s.SearchDistance = 5
            for _, shape in {Enum.PartType.Ball, Enum.PartType.Cylinder} do
                root.Shape = shape
                for _, spin in {0, .6, 1.1} do
                    root.CFrame = CFrame.new(0,20,0)*CFrame.Angles(0,0,math.pi/2)*CFrame.Angles(spin,0,0)
                    edge.Position = v(1.8,17.5,1.8)
                    assert(not s.SensedPart, "phantom support at box corner")
                    edge.Position = v(1.8,17.5,0)
                    assert(s.SensedPart == edge, "missed round rim")
                    local lo, hi = s:GetExtents()
                    assert((lo-v(-1.8,15,-1.8)).Magnitude < .0001)
                    assert((hi-v(1.8,20,1.8)).Magnitude < .0001)
                end
            end
            root.CFrame = CFrame.new(0,20,0)*CFrame.Angles(.6,0,0)
            edge.Position = v(1.8,17.5,1.8)
            assert(s.SensedPart == edge, "horizontal cylinder lost cap edge")
        "#).exec().unwrap();
    }

    #[test]
    fn airborne_sensor_skips_empty_space_but_keeps_reach_boundary_and_weld_filters() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local foot=Instance.new("Part",workspace)
            foot.Anchored=true
            foot.Size=Vector3.new(4,2,4)
            foot.Position=Vector3.new(0,20,0)
            sensor=Instance.new("ControllerPartSensor",foot)
            sensor.SearchDistance=5
            for i=1,12 do
                local child=Instance.new("Part",workspace)
                child.Size=Vector3.one*.2
                child.Position=foot.Position-Vector3.yAxis*(1+i*.25)
                local weld=Instance.new("WeldConstraint",child)
                weld.Part0,weld.Part1=foot,child
            end
        "#).exec().unwrap();
        FLOOR_RAYS.with(|n| n.set(0));
        lua.load("assert(sensor.SensedPart==nil)").exec().unwrap();
        assert_eq!(FLOOR_RAYS.with(|n| n.get()),1);
        lua.load(r#"
            local edge=Instance.new("Part",workspace)
            edge.Size=Vector3.new(.2,1,.2)
            edge.Anchored=true
            edge.Position=Vector3.new(1.8,14.5,0)
            assert(sensor.SensedPart==edge,"exact reach")
            edge.Position-=Vector3.yAxis*.01
            assert(sensor.SensedPart==nil,"beyond reach")
        "#).exec().unwrap();
    }

    #[test]
    fn flat_floor_uses_one_ray_until_a_moving_ledge_enters_the_footprint() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        lua.load(r#"
            foot=Instance.new("Part",workspace)
            foot.Anchored=true
            foot.Size=Vector3.new(4,2,4)
            foot.Position=Vector3.new(0,5,0)
            sensor=Instance.new("ControllerPartSensor",foot)
            sensor.SearchDistance=6
            tile=Instance.new("Part",workspace)
            tile.Size=Vector3.new(.2,1,.2)
            tile.Position=Vector3.new(80,3.5,0)
        "#).exec().unwrap();
        let id = |name: &str| world::instance_id(&lua.globals().get::<Value>(name).unwrap()).unwrap();
        let (sensor,foot,tile) = (id("sensor"),id("foot"),id("tile"));
        let mut scene = geometry::SensorScene::default();
        scene.displaced.insert(&tile);
        scene.poses.push(geometry::SensorPose {
            id:&tile, owner:1, member:0, pos:[80.,3.5,0.], rot:IDENTITY_ROT, radius:1.,
        });
        let mut cache = None;
        for x in [80.,1.8,80.] {
            scene.poses[0].pos[0]=x;
            FLOOR_RAYS.with(|n| n.set(0));
            let (hit,_) = probe_at(&ctx,&sensor,"ws",&foot,[0.,5.,0.],IDENTITY_ROT,
                Some((&scene,0,&mut cache,None))).unwrap().unwrap();
            if x==80. {
                assert_eq!(hit.id,"floor");
                assert_eq!(FLOOR_RAYS.with(|n| n.get()),1);
            } else {
                assert_eq!(hit.id,tile);
            }
        }
    }

    #[test]
    fn continuous_ramp_seams_keep_the_center_material_until_a_real_step() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v=Vector3.new
            local function block(size,material)
                local p=Instance.new("Part",workspace)
                p.Anchored=true
                p.Size=size
                p.Material=material
                return p
            end
            local foot=block(v(4,2,4),Enum.Material.Plastic)
            local a=block(v(8,1,10),Enum.Material.Slate)
            local b=block(a.Size,Enum.Material.Wood)
            local s=Instance.new("ControllerPartSensor",foot)
            s.SearchDistance=6
            for _,x in {0,1024} do
                for _,sign in {-1,1} do
                    local frame=CFrame.new(x,20,0)*CFrame.Angles(0,0,sign*.25)
                    foot.Position=v(x,24,0)
                    a.CFrame=frame*CFrame.new(-3*sign,-.5,0)
                    b.CFrame=frame*CFrame.new(5*sign,-.5,0)
                    assert(s.SensedPart==a and s.SensedMaterial==Enum.Material.Slate,"coplanar seam")
                    assert((s.HitFrame.Position-v(x,20,0)).Magnitude<.0002)
                    b.CFrame+=v(0,.02,0)
                    assert(s.SensedPart==b and s.SensedMaterial==Enum.Material.Wood,"raised seam")
                    b.CFrame-=v(0,.04,0)
                    assert(s.SensedPart==a,"downward step hidden by slope")
                    a.CFrame=frame*CFrame.new(3*sign,-.5,0)
                    b.CFrame=frame*CFrame.new(-5*sign,-.5,0)+v(0,.02,0)
                    assert(s.SensedPart==b,"upward step on downhill side")
                end
            end
        "#).exec().unwrap();
    }

    #[test]
    fn closer_foot_support_wins_over_lower_center_floor() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v=Vector3.new
            local foot=Instance.new("Part",workspace)
            foot.Anchored=true
            foot.Size=v(4,2,4)
            foot.Position=v(0,5,0)
            local sensor=Instance.new("ControllerPartSensor",foot)
            sensor.SearchDistance=6
            local function tile(x,y,z)
                local p=Instance.new("Part",workspace)
                p.Anchored=true
                p.Size=v(.25,1,.25)
                p.Position=v(x,y-.5,z)
                p.Material=Enum.Material.Slate
                return p
            end
            local corner=tile(1.8,2,1.8)
            assert(sensor.SensedPart==corner,"corner above center")
            local edge=tile(1.8,4,0)
            assert(sensor.SensedPart==edge,"edge above corner")
            assert(sensor.HitFrame.Position.Y==4 and sensor.SensedMaterial==Enum.Material.Slate)
            edge.CanCollide=false
            assert(sensor.SensedPart==corner)
            corner.Position=v(1.8,-.5,1.8)
            assert(sensor.SensedPart==workspace.Baseplate and sensor.HitFrame.Position==Vector3.zero)
            corner.Position=v(1.8,4,1.8)
            assert(sensor.SensedPart==workspace.Baseplate,"side wall")
        "#).exec().unwrap();
    }

    #[test]
    fn narrow_support_under_edge_midpoints_tracks_rotated_feet_and_weld_filters() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v=Vector3.new
            local foot=Instance.new("Part",workspace)
            local support=Instance.new("Part",workspace)
            foot.Anchored,support.Anchored=true,false
            support.Size=v(.2,1,.2)
            local sensor=Instance.new("ControllerPartSensor",foot)
            sensor.SearchDistance=4
            local weld=Instance.new("WeldConstraint",foot)
            weld.Enabled=false
            weld.Part0,weld.Part1=foot,support
            for _,mode in {Enum.SensorMode.Floor,Enum.SensorMode.ClassicFloor} do
                sensor.SensorMode=mode
                for _,shape in {Enum.PartType.Block,Enum.PartType.Cylinder} do
                    foot.Shape=shape
                    foot.Size=v(6,2,2)
                    for _,yaw in {0,.7} do
                        local pose=CFrame.new(0,20,0)*CFrame.Angles(0,yaw,0)
                        foot.CFrame=pose
                        for _,offset in {v(2.7,0,0),v(-2.7,0,0),v(0,0,.9),v(0,0,-.9)} do
                            support.Position=pose*offset-v(0,1.5,0)
                            assert(sensor.SensedPart==support,tostring(shape).." "..tostring(offset))
                            assert((sensor.HitFrame.Position-(pose*offset-v(0,1,0))).Magnitude<.001)
                            weld.Enabled=true
                            assert(support.AssemblyRootPart==foot,"weld not active")
                            assert(sensor.SensedPart==nil,"own assembly")
                            weld.Enabled=false
                            support.Position=pose*offset-v(0,1,0)
                            assert(sensor.SensedPart==nil,"side wall")
                        end
                    end
                end
            end
        "#).exec().unwrap();
    }

    #[test]
    fn tipped_floor_sensor_uses_world_down_and_the_supporting_face() {
        let (lua, _, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local root = Instance.new("Part",workspace)
            root.Anchored = true
            local edge = Instance.new("Part",workspace)
            edge.Anchored = true
            edge.Size = v(.4,1,.4)
            local s = Instance.new("ControllerPartSensor",root)
            s.SearchDistance = 5
            local function check(size, rotation)
                root.Size = size
                root.CFrame = CFrame.new(0,20,0)*rotation
                edge.Position = v(1.8,18.5,.9)
                local lo, hi = s:GetExtents()
                assert((lo-v(-1.8,15,-.9)).Magnitude < .0001, tostring(lo))
                assert((hi-v(1.8,20,.9)).Magnitude < .0001, tostring(hi))
                assert(s.SensedPart == edge, "missed edge under tipped root")
                edge.Position = v(1.8,19,.9)
                assert(s.SensedPart == nil, "side wall counted as floor")
            end
            for _, mode in {Enum.SensorMode.Floor,Enum.SensorMode.ClassicFloor} do
                s.SensorMode = mode
                check(v(4,2,2), CFrame.identity)
                check(v(2,4,2), CFrame.Angles(0,0,math.pi/2))
                check(v(4,2,2), CFrame.Angles(-math.pi/2,0,0))
            end
        "#).exec().unwrap();
    }

    #[test]
    fn moving_ladder_reuses_local_mesh_but_resamples_each_pose() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v=Vector3.new
            local model=Instance.new("Model")
            for _,y in {-.5,.5} do
                local p=Instance.new("Part",model)
                p.Size,p.Position=v(4,.0625,.5),v(0,y,0)
            end
            ladder=game:GetService("GeometryService"):BakeToMeshAsync(model)
            ladder.CFrame=CFrame.new(60,30,10)*CFrame.Angles(0,1,0)
            ladder.Parent=workspace
            root=Instance.new("Part",workspace)
            root.Position=v(0,20,0)
            sensor=Instance.new("ControllerPartSensor",root)
            sensor.SensorMode=Enum.SensorMode.Ladder
            sensor.LadderSearchHeight,sensor.LadderSearchOffset,sensor.SearchDistance=64,0,4
        "#).exec().unwrap();
        let id = |name: &str| world::instance_id(&lua.globals().get::<Value>(name).unwrap()).unwrap();
        let (sensor, root, ladder) = (id("sensor"), id("root"), id("ladder"));
        geometry::LADDER_DECODES.with(|n| n.set(0));
        for step in 1..=2 {
            let mut scene = geometry::SensorScene::default();
            scene.displaced.insert(&ladder);
            scene.poses.push(geometry::SensorPose {
                id: &ladder, owner: 1, member: 0, pos: [0.,21.5,-2.],
                rot: IDENTITY_ROT, radius: 2.2,
            });
            let mut filter = None;
            for x in [50.,0.,0.,50.,0.] {
                scene.poses[0].pos[0] = x;
                scene.poses[0].pos[1] += 1.;
                let hit = probe_at(&ctx, &sensor, "ws", &root, [0.,20.,0.], IDENTITY_ROT,
                    Some((&scene,0,&mut filter,None))).unwrap();
                if x != 0. {
                    assert!(hit.is_none());
                } else {
                    let (hit,point) = hit.expect("missed moving ladder");
                    assert_eq!(hit.id,ladder);
                    assert!((point[1]-scene.poses[0].pos[1]+0.5).abs()<0.032);
                }
                let expected = if scene.poses[0].pos[1] == 22.5 { step-1 } else { step };
                assert_eq!(geometry::LADDER_DECODES.with(|n| n.get()),expected);
            }
        }
    }

    #[test]
    fn moving_mesh_floor_maps_rays_and_normals_from_the_original_frame() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local v = Vector3.new
            local model = Instance.new("Model")
            for _, x in {-8,8} do
                local p = Instance.new("Part", model)
                p.Size, p.Position = v(8,2,8), v(x,0,0)
            end
            deck = game:GetService("GeometryService"):BakeToMeshAsync(model)
            deck.CFrame = CFrame.new(60,30,10)*CFrame.Angles(math.pi/2,0,0)
            deck.Parent = workspace
            root = Instance.new("Part", workspace)
            root.Size, root.Position = v(1,1,1), v(0,24,0)
            sensor = Instance.new("ControllerPartSensor", root)
            sensor.SearchDistance = 5
        "#).exec().unwrap();
        let id = |name: &str| world::instance_id(&lua.globals().get::<Value>(name).unwrap()).unwrap();
        let (sensor, root, deck) = (id("sensor"), id("root"), id("deck"));
        let mut scene = geometry::SensorScene::default();
        scene.displaced.insert(&deck);
        scene.poses.push(geometry::SensorPose {
            id: &deck, owner: 1, member: 0, pos: [0.,20.,0.],
            rot: [0.,0.,1., 0.,1.,0., -1.,0.,0.], radius: 13.,
        });
        let mut filter = None;
        for z in [0., -8., 8.] {
            let hit = probe_at(&ctx, &sensor, "ws", &root, [0.,24.,z], IDENTITY_ROT,
                Some((&scene, 0, &mut filter, None))).unwrap();
            if z == 0. {
                assert!(hit.is_none(), "gap became solid");
            } else {
                let (hit, point) = hit.expect("missed moving deck");
                assert_eq!(hit.id, deck);
                assert!(len3(sub3(point, [0.,21.,z])) < 1e-5);
                assert!(len3(sub3(hit.normal, [0.,1.,0.])) < 1e-5);
            }
        }
    }

    #[test]
    fn controller_corner_rejects_blocked_origins_across_static_and_moving_rows() {
        let (lua, ctx, _) = tests::setup_world(vec![]);
        lua.load(r#"
            local function part(x,y,z,w,h)
                local p=Instance.new("Part",workspace)
                p.Anchored=true
                p.Size=Vector3.new(w,h,w)
                p.Position=Vector3.new(x,y,z)
                return p
            end
            root=part(0,23,0,2,2)
            floor=part(.9,19.5,.9,.3,1)
            wall=part(.9,23,.9,.2,10)
            sensor=Instance.new("ControllerPartSensor",root)
            sensor.SearchDistance=4
            assert(sensor.SensedPart==nil,"embedded corner found floor")
            wall.Position=Vector3.new(20,23,0)
            assert(sensor.SensedPart==floor,"clear corner missed floor")
        "#).exec().unwrap();
        let id = |name: &str| world::instance_id(&lua.globals().get::<Value>(name).unwrap()).unwrap();
        let (sensor, root, wall, floor) = (id("sensor"), id("root"), id("wall"), id("floor"));
        let mut filter = None;
        let mut sense = |scene: &geometry::SensorScene<'_>| {
            probe_at(&ctx, &sensor, "ws", &root, [0.,23.,0.], IDENTITY_ROT,
                Some((scene, 0, &mut filter, None))).unwrap().map(|(h,_)| h.id)
        };
        let mut scene = geometry::SensorScene::default();
        scene.displaced.insert(&wall);
        scene.poses.push(geometry::SensorPose {
            id: &wall, owner: 1, member: 0, pos: [0.9,23.,0.9], rot: IDENTITY_ROT, radius: 6.,
        });
        assert_eq!(sense(&scene), None, "moving wall over static floor");
        scene.poses[0].pos[0] = 20.;
        assert_eq!(sense(&scene).as_deref(), Some(floor.as_str()));
        lua.load("wall.Position=Vector3.new(.9,23,.9)").exec().unwrap();
        scene.displaced.clear();
        scene.displaced.insert(&floor);
        scene.poses[0].id = &floor;
        scene.poses[0].pos = [0.9,19.5,0.9];
        assert_eq!(sense(&scene), None, "static wall over moving floor");
    }

    #[test]
    fn controller_sensor_tracks_floor_and_ladder() {
        let (lua, _, _) = tests::hero_world();
        lua.load(
            r#"
            local root=workspace.Hero.HumanoidRootPart
            local s=Instance.new("ControllerPartSensor",root)
            s.SearchDistance=4
            workspace.Baseplate.Material=Enum.Material.Slate
            s:Sense()
            assert(s.SensedPart==workspace.Baseplate,tostring(s.SensedPart))
            assert(s.SensedMaterial==Enum.Material.Slate,tostring(s.SensedMaterial))
            assert(s.HitFrame.Position==Vector3.zero)
            assert(s.HitNormal==Vector3.yAxis)
            s.SearchDistance=2
            assert(s.SensedPart==nil and s.SensedMaterial==Enum.Material.Air)
            s.SensorMode=Enum.SensorMode.Ladder
            local p=Instance.new("TrussPart",workspace)
            p.Anchored=true
            p.Size=Vector3.new(2,10,2)
            p.CFrame=CFrame.new(0,5,-2.5)
            assert(s.SensedPart==p,tostring(s.SensedPart))
            assert(s.HitNormal==Vector3.zAxis)
            p:Destroy()
            assert(s.SensedPart==nil)
        "#,
        )
        .exec()
        .unwrap();
    }
}
