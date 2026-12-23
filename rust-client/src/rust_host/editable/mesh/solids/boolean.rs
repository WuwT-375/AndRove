//! Bounded polygon clipping in the first part's local frame. The plane
//! partition is iterative: even a deeply convex mesh uses no Rust recursion.
use super::*;
use crate::rust_host::values;
#[derive(Clone, Copy, PartialEq, Debug)]
enum Op {
    Union,
    Minus,
    Intersection,
}
#[derive(Clone, Copy)]
struct Plane {
    n: V,
    offset: f64,
}
impl Plane {
    fn new(p: &[V]) -> Option<Self> {
        if p.len() < 3 {
            return None;
        }
        let n = normal(p);
        (length(n) > 0.9).then(|| Self {
            n,
            offset: dot(n, p[0]),
        })
    }
    fn side(&self, v: V) -> f64 {
        dot(self.n, v) - self.offset
    }
    fn split(&self, p: Polygon, budget: &mut Budget) -> Result<Cut> {
        budget.spend(p.len())?;
        let mut front = false;
        let mut back = false;
        for &v in &p {
            let d = self.side(v);
            front |= d > EPS;
            back |= d < -EPS;
        }
        if !front && !back {
            return Ok(Cut::On(p));
        }
        if !front || !back {
            return Ok(Cut::One(p, usize::from(back)));
        }
        let mut parts = [Polygon::new(), Polygon::new()];
        let mut a = p[p.len() - 1];
        let mut d = self.side(a);
        for b in p {
            let e = self.side(b);
            if (d > EPS && e < -EPS) || (d < -EPS && e > EPS) {
                let at = add(a, mul(sub(b, a), d / (d - e)));
                parts[0].push(at);
                parts[1].push(at);
            }
            if e >= -EPS {
                parts[0].push(b);
            }
            if e <= EPS {
                parts[1].push(b);
            }
            a = b;
            d = e;
        }
        Ok(Cut::Both(parts))
    }
}
enum Cut {
    On(Polygon),
    One(Polygon, usize),
    Both([Polygon; 2]),
}
struct Budget(usize);
impl Budget {
    fn spend(&mut self, n: usize) -> Result<()> {
        self.0 = self
            .0
            .checked_sub(n)
            .ok_or_else(|| err("Solid modeling operation is too complex"))?;
        Ok(())
    }
}
struct Node {
    p: Plane,
    next: [Option<usize>; 2],
}
struct Tree(Vec<Node>);
impl Tree {
    fn insert(src: &Surface, budget: &mut Budget) -> Result<Self> {
        let mut nodes: Vec<Node> = Vec::new();
        let mut todo = Vec::new();
        for face in src {
            todo.push((face.clone(), None::<(usize, usize)>));
            while let Some((p, parent)) = todo.pop() {
                let Some(plane) = Plane::new(&p) else {
                    continue;
                };
                let child = match parent {
                    Some((i, j)) => nodes[i].next[j],
                    None => (!nodes.is_empty()).then_some(0),
                };
                let Some(i) = child else {
                    if nodes.len() >= MAX_TRIANGLES {
                        return Err(err("Too many clipping planes"));
                    }
                    if let Some((i, j)) = parent {
                        nodes[i].next[j] = Some(nodes.len());
                    }
                    nodes.push(Node {
                        p: plane,
                        next: [None; 2],
                    });
                    continue;
                };
                match nodes[i].p.split(p, budget)? {
                    Cut::On(_) => {}
                    Cut::One(p, j) => todo.push((p, Some((i, j)))),
                    Cut::Both(parts) => {
                        for (j, p) in parts.into_iter().enumerate() {
                            todo.push((p, Some((i, j))))
                        }
                    }
                }
            }
        }
        if nodes.is_empty() {
            return Err(err("Empty solid"));
        }
        Ok(Self(nodes))
    }

    fn clip(
        &self,
        src: Surface,
        op: Op,
        right: bool,
        budget: &mut Budget,
        out: &mut Surface,
    ) -> Result<()> {
        let inside = op == Op::Intersection || (right && op == Op::Minus);
        let mut todo = Vec::new();
        for face in src {
            let Some(plane) = Plane::new(&face) else {
                continue;
            };
            todo.push((face, 0));
            while let Some((p, index)) = todo.pop() {
                let node = &self.0[index];
                let mut side = |mut poly: Polygon, branch: usize| -> Result<()> {
                    if poly.len() < 3 {
                        return Ok(());
                    }
                    if let Some(next) = node.next[branch] {
                        todo.push((poly, next));
                    } else if (branch == 1) == inside && Plane::new(&poly).is_some() {
                        if out.len() >= MAX_TRIANGLES {
                            return Err(err("Excessive boolean output"));
                        }
                        if right && op == Op::Minus {
                            poly.reverse()
                        }
                        out.push(poly)
                    }
                    Ok(())
                };
                match node.p.split(p, budget)? {
                    Cut::One(p, j) => side(p, j)?,
                    Cut::Both([a, b]) => {
                        side(a, 0)?;
                        side(b, 1)?;
                    }
                    Cut::On(p) => {
                        // Coincident faces have one owner. Choose the side
                        // of this plane, then continue through the boundary
                        // planes so only the overlapping area is discarded.
                        let aligned = dot(node.p.n, plane.n) > 0.;
                        let keep = !right && (aligned != (op == Op::Minus));
                        side(p, usize::from(keep == inside))?;
                    }
                }
            }
        }
        Ok(())
    }
}
fn combine(a: Surface, b: Surface, op: Op, budget: &mut Budget) -> Result<Surface> {
    if a.is_empty() || b.is_empty() {
        return Ok(match op {
            Op::Union => {
                if a.is_empty() {
                    b
                } else {
                    a
                }
            }
            Op::Minus => a,
            Op::Intersection => vec![],
        });
    }
    let first = Tree::insert(&a, budget)?;
    let second = Tree::insert(&b, budget)?;
    let mut result = vec![];
    second.clip(a, op, false, budget, &mut result)?;
    first.clip(b, op, true, budget, &mut result)?;
    Ok(result)
}
fn volume(s: &Surface) -> f64 {
    // Closed shells are translation invariant. Tetrahedra relative to a
    // nearby vertex avoid subtracting large, almost equal world volumes.
    let Some(&origin) = s.first().and_then(|p| p.first()) else { return 0. };
    let mut total = 0.;
    for p in s {
        let a = sub(p[0], origin);
        for edge in p[1..].windows(2) {
            total += dot(a, cross(sub(edge[0], origin), sub(edge[1], origin)));
        }
    }
    total / 6.
}
pub(super) fn bounds(s: &Surface) -> (V, V) {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for p in s.iter().flatten() {
        for i in 0..3 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    (min, max)
}
// A closed shell subtends 4π steradians at an interior point and zero
// outside. Unlike a single ray, this doesn't double-count shared edges.
fn encloses(shell: &Surface, point: V, budget: &mut Budget) -> Result<bool> {
    let mut angle = 0.;
    for face in shell {
        budget.spend(face.len())?;
        let a = sub(face[0], point);
        let la = length(a);
        for edge in face[1..].windows(2) {
            let b = sub(edge[0], point);
            let c = sub(edge[1], point);
            let (lb, lc) = (length(b), length(c));
            let numerator = dot(a, cross(b, c));
            let denominator = la * lb * lc + dot(a, b) * lc + dot(b, c) * la + dot(c, a) * lb;
            angle += 2. * numerator.atan2(denominator);
        }
    }
    Ok(angle.abs() > std::f64::consts::TAU)
}

pub(super) fn connected(s: Surface, split: bool) -> Result<Vec<Surface>> {
    if s.is_empty() {
        return Ok(vec![]);
    }
    if !split {
        return Ok(vec![s]);
    }
    let mut shells = vec![];
    let mut cavities = vec![];
    for component in fracture::components(s) {
        let vol = volume(&component);
        if vol > EPS * EPS {
            shells.push((bounds(&component), vol, component))
        } else if vol < -EPS * EPS {
            cavities.push(component)
        }
    }
    if shells.len() > 256 {
        return Err(err("Too many disjoint results"));
    }
    let mut budget = Budget(6_000_000);
    let mut destinations = Vec::with_capacity(cavities.len());
    for hole in &cavities {
        let (lo, hi) = bounds(hole);
        let mut best = f64::INFINITY;
        let mut owner = None;
        for (index, ((a, b), vol, shell)) in shells.iter().enumerate() {
            if *vol >= best || (0..3).any(|i| a[i] > lo[i] + EPS || b[i] < hi[i] - EPS) {
                continue;
            }
            // Disjoint closed components cannot cross, so one boundary
            // point suffices, even for cavities with an exterior centroid.
            if encloses(shell, hole[0][0], &mut budget)? {
                best = *vol;
                owner = Some(index);
            }
        }
        destinations.push(owner.ok_or_else(|| err("Cannot assign an open or inverted surface"))?);
    }
    for (index, hole) in destinations.into_iter().zip(cavities) {
        shells[index].2.extend(hole);
    }
    Ok(shells.into_iter().map(|s| s.2).collect())
}
fn operate(lua: &Lua, ctx: &WorldRef, args: MultiValue, op: Op) -> Result<MultiValue> {
    let base = Input::from_arg(ctx, &args)?;
    let parts = table(args.get(1))?;
    if !(1..=128).contains(&parts.raw_len()) {
        return Err(err("Expected 1..128 parts"));
    }
    let opts = options(args.get(2))?;
    let split = match option(opts, "SplitApart")? {
        Value::Nil => true,
        Value::Boolean(v) => v,
        _ => return Err(err("Expected boolean SplitApart")),
    };
    let mut inputs = Vec::with_capacity(parts.raw_len() + 1);
    inputs.push(base);
    for i in 1..=parts.raw_len() {
        let id = world::instance_id_in(&parts.raw_get::<Value>(i)?, ctx)
            .ok_or_else(|| err("Expected part"))?;
        inputs.push(Input::new(ctx, &id)?);
    }
    // Keep the first positive part's coordinate frame and material. Every
    // cutter acts on the completed union, independent of selection order.
    let negative = |part: &Input| {
        op == Op::Union
            && (world::is_a(ctx, &part.id, "NegateOperation")
                || ctx.borrow().nodes.has_tag(&part.id, "rbxNegate"))
    };
    if op == Op::Union {
        inputs.sort_by_key(&negative);
    }
    let base = &inputs[0];
    if negative(base) {
        return Err(err("Union requires a positive part"));
    }
    let mut out = base.surface(ctx)?;
    let mut mesh = world::is_a(ctx, &base.id, "MeshPart");
    let mut budget = Budget(6_000_000);
    let inverse = movement::inverse(&base.cf);
    for next in &inputs[1..] {
        mesh |= world::is_a(ctx, &next.id, "MeshPart");
        let relative = movement::compose(&inverse, &next.cf);
        let mut b = next.surface(ctx)?;
        for p in b.iter_mut().flatten() {
            *p = transform(&relative, *p);
        }
        let operation = if negative(next) { Op::Minus } else { op };
        out = combine(out, b, operation, &mut budget)?;
    }
    let class = if mesh {
        "MeshPart"
    } else if op == Op::Intersection {
        "IntersectOperation"
    } else {
        "UnionOperation"
    };
    let groups = connected(out, split)?;
    let list = lua.create_table_with_capacity(groups.len(), 0)?;
    append_groups(lua, ctx, &inputs, groups, opts, class, &list)?;
    Ok(MultiValue::from_vec(vec![Value::Table(list)]))
}

fn append_groups(
    lua: &Lua,
    ctx: &WorldRef,
    inputs: &[Input],
    groups: Vec<Surface>,
    opts: Option<&Table>,
    class: &'static str,
    list: &Table,
) -> Result<()> {
    let result = (|| {
        let history = if class == "MeshPart" || groups.is_empty() {
            None
        } else {
            Some(History::capture(ctx, inputs)?)
        };
        for s in groups {
            let part = bake_as(lua, ctx, inputs.first(), s, opts, false, class, history.clone())?;
            if let Err(e) = list.raw_push(part.clone()) {
                if let Some(id) = world::instance_id(&part) {
                    let _ = world::destroy_instance(lua, ctx, &id);
                }
                return Err(e);
            }
        }
        Ok(())
    })();
    if result.is_err() {
        for item in list.sequence_values::<Value>().flatten() {
            if let Some(id) = world::instance_id(&item) {
                let _ = world::destroy_instance(lua, ctx, &id);
            }
        }
    }
    result
}

fn batch(lua: &Lua, ctx: &WorldRef, args: MultiValue, negate: bool) -> Result<Table> {
    let parts = table(args.front())?;
    let opts = if negate { None } else { options(args.get(1))? };
    if !(1..=128).contains(&parts.raw_len()) {
        return Err(err("Expected 1..128 parts"));
    }
    // Partition in each source's own scaled coordinates, never across
    // inputs. Validate the entire batch before creating any instances.
    let mut pending = Vec::with_capacity(parts.raw_len());
    let mut count = 0;
    let mut budget = Budget(6_000_000);
    for i in 1..=parts.raw_len() {
        let id = world::instance_id_in(&parts.raw_get::<Value>(i)?, ctx)
            .ok_or_else(|| err("Expected part"))?;
        let base = Input::new(ctx, &id)?;
        let class = if negate {
            "NegateOperation"
        } else if world::is_a(ctx, &id, "MeshPart") {
            "MeshPart"
        } else if world::is_a(ctx, &id, "NegateOperation") {
            "NegateOperation"
        } else if world::is_a(ctx, &id, "PartOperation") {
            "UnionOperation"
        } else {
            return Err(err("Expected MeshPart or PartOperation"));
        };
        let surface = base.surface(ctx)?;
        budget.spend(surface.iter().map(Vec::len).sum())?;
        let groups = connected(surface, !negate)?;
        count += groups.len();
        if count > 256 {
            return Err(err("Too many disjoint results"));
        }
        pending.push((base, groups, class));
    }
    let list = lua.create_table_with_capacity(count, 0)?;
    for (base, groups, class) in pending {
        append_groups(lua, ctx, &[base], groups, opts, class, &list)?;
    }
    Ok(list)
}

const ASYNC: &[&str] = &[
    "UnionAsync",
    "SubtractAsync",
    "IntersectAsync",
    "SweepPartAsync",
    "FragmentAsync",
    "BakeToMeshAsync",
    "SplitApartAsync",
    "NegateAsync",
    "SeparateAsync",
];

fn async_method(lua: &Lua, ctx: &WorldRef, _: &str, name: &str) -> Result<Option<Value>> {
    let Some(&method) = ASYNC.iter().find(|&&m| m == name) else {
        return Ok(None);
    };
    let key = format!("Rove.Geometry.{method}");
    if let Some(f) = lua.named_registry_value::<Option<mlua::Function>>(&key)? {
        return Ok(Some(Value::Function(f)));
    }
    let weak = std::rc::Rc::downgrade(ctx);
    let run = lua.create_function(move |lua, mut args: MultiValue| {
        let ctx = weak.upgrade().ok_or_else(|| err("world was released"))?;
        let id = args
            .pop_front()
            .and_then(|v| world::instance_id_in(&v, &ctx))
            .filter(|id| world::is_a(&ctx, id, SERVICE))
            .ok_or_else(|| err("Expected GeometryService"))?;
        let list = match method {
            "UnionAsync" => return operate(lua, &ctx, args, Op::Union),
            "SubtractAsync" => return operate(lua, &ctx, args, Op::Minus),
            "IntersectAsync" => return operate(lua, &ctx, args, Op::Intersection),
            "SweepPartAsync" => return sweep(lua, &ctx, &id, args),
            "BakeToMeshAsync" => return bake(lua, &ctx, &id, args),
            "FragmentAsync" => return fracture::fragment(lua, &ctx, &id, args),
            "SeparateAsync" => history::separate(lua, &ctx, args)?,
            "SplitApartAsync" | "NegateAsync" => batch(lua, &ctx, args, method == "NegateAsync")?,
            _ => unreachable!(),
        };
        Ok(MultiValue::from_vec(vec![Value::Table(list)]))
    })?;
    let factory = lua
        .load(
            r#"return function(run)
        local wait, canYield = task and task.wait, coroutine.isyieldable
        return function(self, ...)
            local parts = run(self, ...)
            if wait and canYield() then wait() end
            return parts
        end
    end"#,
        ).set_name("=[C]")
        .eval::<mlua::Function>()?;
    let f = factory.call::<mlua::Function>(run)?;
    lua.set_named_registry_value(&key, &f)?;
    Ok(Some(Value::Function(f)))
}

// Received collision pieces retain points but not face connectivity.
pub(in crate::rust_host) fn water_faces(
    pieces: &[Vec<V>],
    mut candidates: impl FnMut(V, V, f64, &mut Vec<usize>) -> Option<()>,
) -> Option<Box<[[V;3]]>> {
    let mut budget = Budget(250_000);
    let mut solids = Vec::new();
    for points in pieces {
        if points.len() > 4096 { return None; }
        let surface = hull(points, &mut budget).ok()?;
        solids.push((bounds(&surface), surface, std::cell::OnceCell::new()));
    }
    // Clip each convex skin against its neighbors. Opposing shared faces
    // disappear; coincident exterior patches belong to the earlier piece.
    // Keep disjoint pieces intact and never rebuild a growing union tree.
    let mut faces = Vec::new();
    let mut nearby = Vec::new();
    for (i, &((lo, hi), ref surface, _)) in solids.iter().enumerate() {
        candidates(lo, hi, EPS, &mut nearby)?;
        budget.spend(nearby.len()).ok()?;
        let mut skin = None;
        for &j in &nearby {
            let ((min, max), other, tree) = &solids[j];
            if i == j || (0..3).any(|k| hi[k] < min[k]-EPS || max[k] < lo[k]-EPS) {
                continue;
            }
            if tree.get().is_none() {
                tree.set(Tree::insert(other, &mut budget).ok()?).ok()?;
            }
            let mut visible = Vec::new();
            tree.get()?.clip(skin.take().unwrap_or_else(|| surface.clone()),
                Op::Union, i > j, &mut budget, &mut visible).ok()?;
            let hidden = visible.is_empty();
            skin = Some(visible);
            if hidden { break; }
        }
        for face in skin.as_ref().unwrap_or(surface) {
            for edge in face[1..].windows(2) {
                if faces.len() >= 16384 { return None; }
                faces.push([face[0],edge[0],edge[1]]);
            }
        }
    }
    Some(faces.into_boxed_slice())
}

// Convex hulls only select existing points. Reuse the collider's vertices.
pub(in crate::rust_host::editable::mesh) fn air_hull(points: &[V]) -> Option<Vec<[usize;3]>> {
    let faces = hull(points, &mut Budget(250_000)).ok()?;
    if faces.is_empty() || faces.len() > MAX_TRIANGLES { return None; }
    let indices: HashMap<_,_> = points.iter().enumerate()
        .map(|(i,p)| (p.map(f64::to_bits),i)).collect();
    let index = |v: V| indices.get(&v.map(f64::to_bits)).copied();
    faces.into_iter().map(|face| {
        let [a,b,c]: [V;3] = face.try_into().ok()?;
        Some([index(a)?,index(b)?,index(c)?])
    }).collect()
}

// Incremental convex envelope of two adjacent poses. Horizon edges are
// oriented by the interior seed point to keep all triangles outward.
fn hull(points: &[V], budget: &mut Budget) -> Result<Surface> {
    if points.len() < 4 {
        return Err(err("Insufficient points for a solid sweep"));
    }
    let far = |score: &dyn Fn(V) -> f64| {
        points
            .iter()
            .copied()
            .max_by(|a, b| score(*a).total_cmp(&score(*b)))
            .unwrap()
    };
    let a = points[0];
    let b = far(&|p| length(sub(p, a)));
    let c = far(&|p| length(cross(sub(p, a), sub(b, a))));
    let n = unit(cross(sub(b, a), sub(c, a)));
    let d = far(&|p| dot(n, sub(p, a)).abs());
    if dot(n, sub(d, a)).abs() < EPS {
        return Err(err("Sweep is flat"));
    }
    let center = mul(add(add(a, b), add(c, d)), 0.25);
    let make = |a: V, b: V, c: V| {
        let mut face = vec![a, b, c];
        if dot(normal(&face), sub(a, center)) < 0. {
            face.reverse();
        }
        face
    };
    let mut out = vec![make(a, b, c), make(a, b, d), make(a, c, d), make(b, c, d)];
    for &pt in points {
        budget.spend(out.len())?;
        let mut edges = BTreeMap::new();
        out.retain(|f| {
            if dot(normal(f), sub(pt, f[0])) <= EPS {
                return true;
            }
            for i in 0..3 {
                let (a, b) = (f[i], f[(i + 1) % 3]);
                if edges.remove(&(key(b), key(a))).is_none() {
                    edges.insert((key(a), key(b)), (a, b));
                }
            }
            false
        });
        for (a, b) in edges.into_values() {
            let f = make(a, b, pt);
            if Plane::new(&f).is_some() {
                out.push(f);
            }
        }
    }
    Ok(out)
}
// A connected run on a line covers the whole interval between its extrema,
// even if it reverses. The next segment starts at the actual last pose,
// which may be in the middle of that interval.
fn sweep_segments(path: &[CFrameValue]) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut start = 0;
    std::iter::from_fn(move || {
        let a = path.get(start)?;
        let b = path.get(start + 1)?;
        let (mut lo, mut hi) = (start, start + 1);
        start += 1;
        if a.rotation == b.rotation {
            let direction = sub(b.position, a.position);
            let axis = (0..3).max_by(|&i, &j| direction[i].abs().total_cmp(&direction[j].abs())).unwrap();
            let coordinate = |i: usize| path[i].position[axis];
            if coordinate(lo) > coordinate(hi) {
                std::mem::swap(&mut lo, &mut hi);
            }
            while let Some(next) = path.get(start + 1) {
                if next.rotation != a.rotation || cross(direction, sub(next.position, a.position)) != [0.; 3] {
                    break;
                }
                start += 1;
                if coordinate(start) < coordinate(lo) { lo = start; }
                if coordinate(start) > coordinate(hi) { hi = start; }
            }
            if lo > hi { std::mem::swap(&mut lo, &mut hi); }
        }
        Some((lo, hi))
    })
}

fn sweep(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let mut part = Input::from_arg(ctx, &args)?;
    let frames = table(args.get(1))?;
    let opts = options(args.get(2))?;
    if !(1..=256).contains(&frames.raw_len()) {
        return Err(err("Expected 1..256 CFrames"));
    }
    let mut path = Vec::new();
    for i in 1..=frames.raw_len() {
        let raw = values::to_json(lua, &frames.raw_get::<Value>(i)?)?;
        let pose = movement::cframe_from_json(&raw)?;
        if path.last() != Some(&pose) {
            path.push(pose);
        }
    }
    let mut vertices = BTreeMap::new();
    for p in part.surface(ctx)?.into_iter().flatten() {
        vertices.insert(key(p), p);
    }
    if vertices.len() > 4096 {
        return Err(err("Too many vertices for a convex sweep"));
    }
    let mut budget = Budget(6_000_000);
    part.cf = path[0].clone();
    let inverse = movement::inverse(&part.cf);
    let source = vertices.into_values().collect::<Vec<_>>();
    let mut out = Surface::new();
    if path.len() == 1 {
        out = hull(&source, &mut budget)?;
    }
    // The endpoint hull is independent of traversal direction. Identify
    // exact poses by their first occurrence (at most 256 frames), so no
    // vertex buffers or approximate transforms are kept in the seen set.
    let mut seen = std::collections::HashSet::new();
    let mut ids = [None; 256];
    let mut pose_id = |i: usize| {
        *ids[i].get_or_insert_with(|| {
            path[..i].iter().position(|p| p == &path[i]).unwrap_or(i)
        })
    };
    let mut points = Vec::with_capacity(source.len() * 2);
    let mut last = None;
    for (from, to) in sweep_segments(&path) {
        if path.len() > 2 {
            let (a, b) = (pose_id(from), pose_id(to));
            if !seen.insert((a.min(b), a.max(b))) {
                continue;
            }
        }
        if last == Some(from) {
            points.copy_within(source.len().., 0);
            points.truncate(source.len());
        } else {
            points.clear();
            if from == 0 {
                points.extend_from_slice(&source);
            } else {
                let relative = movement::compose(&inverse, &path[from]);
                points.extend(source.iter().map(|&p| transform(&relative, p)));
            }
        }
        let relative = movement::compose(&inverse, &path[to]);
        points.extend(source.iter().map(|&p| transform(&relative, p)));
        let segment = hull(&points, &mut budget)?;
        out = combine(out, segment, Op::Union, &mut budget)?;
        last = Some(to);
    }
    let result = bake_surface(lua, ctx, Some(&part), out, opts, false)?;
    Ok(MultiValue::from_vec(vec![result]))
}

fn substitute(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let source = Input::from_arg(ctx, &args)?;
    if !world::is_a(ctx, &source.id, "PartOperation") {
        return Err(err("PartOperation expected"));
    }
    if id == source.id {
        return Ok(MultiValue::new());
    }
    if !ctx.borrow().nodes.is_live(id) {
        return Err(err("SubstituteGeometry target is destroyed"));
    }
    let fields = substitution_fields(ctx, id, &source.id)?;
    if fields.is_empty() {
        return Ok(MultiValue::new());
    }
    let changes = substitution_changes(&fields);
    world::commit_mesh_from(ctx, id, fields, Some(world::MeshSource::Solid(&source.id)))?;
    geometry::apply_mesh::notify(lua, ctx, id, changes)?;
    Ok(MultiValue::new())
}

fn substitution_changes(fields: &serde_json::Map<String, Json>) -> Vec<&'static str> {
    if fields.contains_key("TriangleCount") { vec!["TriangleCount"] } else { Vec::new() }
}

fn substitution_fields(
    ctx: &WorldRef, id: &str, source: &str,
) -> Result<serde_json::Map<String, Json>> {
    let mut fields = serde_json::Map::new();
    let mut has_geometry = false;
    for name in [
        "CollisionGeometry",
        "MeshContent",
        "MeshSize",
        "InitialSize",
        "VertexCount",
        "TriangleCount",
        "__EditableMeshCenter",
        "__SolidOrigin",
        "__MeshCovariance",
        "__AeroGeometry",
        "__AeroHull",
        "PhysicsData",
        "PhysicalConfigData",
        "UnscaledVolume",
        "UnscaledCofm",
        "UnscaledVolInertiaDiags",
        "UnscaledVolInertiaOffDiags",
    ] {
        let mut value = world::stored_property(ctx, source, name).unwrap_or_default();
        if name == "CollisionGeometry" {
            // Received triangles are in the source's original world frame.
            // Validate and normalize before comparing or publishing any field.
            geometry::apply_mesh::local_geometry(ctx, source, id, &mut value)?;
            if let Some(data) = value.as_object_mut() {
                data.remove("material");
            }
        }
        // A populated destination is not evidence of usable source geometry.
        if matches!(name, "CollisionGeometry" | "MeshContent" | "PhysicsData")
            && !value.is_null() && value != "" && value["$content"]["source_type"] != 0
        {
            has_geometry = true;
        }
        if name == "TriangleCount" && value.is_null() {
            value = json!(0);
        }
        let same = world::local_part_data(&ctx.borrow(), id, true)
            .and_then(|(data, _)| data.local_overrides.matches(name, &value))
            .unwrap_or_else(|| world::stored_property(ctx, id, name).unwrap_or_default() == value);
        if !same {
            fields.insert(name.into(), value);
        }
    }
    if !has_geometry {
        return Err(err("No geometry available to substitute"));
    }
    Ok(fields)
}

pub(in crate::rust_host) fn replay_substitution(
    ctx: &WorldRef, id: &str, source: &str, expected: &Json,
) -> Result<Option<Vec<&'static str>>> {
    if id == source || !world::is_a(ctx, id, "PartOperation")
        || !world::is_a(ctx, source, "PartOperation") || Input::new(ctx, source).is_err()
    {
        return Ok(None);
    }
    // Replication can change geometry without advancing local revisions.
    let Ok(fields) = substitution_fields(ctx, id, source) else { return Ok(None) };
    if fields.is_empty() || Some(&fields) != expected.as_object() {
        return Ok(None);
    }
    let changes = substitution_changes(&fields);
    world::commit_mesh(ctx, id, fields)?;
    Ok(Some(changes))
}

pub(super) fn install(ctx: &WorldRef) {
    for &name in ASYNC {
        world::register_class_keyed_getter(ctx, SERVICE, name, async_method);
    }
    world::register_method(ctx, "PartOperation", "SubstituteGeometry", substitute);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn solid_triangle_count_tracks_render_geometry_across_reuse() -> Result<()> {
        let (lua, ctx) = crate::rust_host::editable_tests::setup()?;
        let union: Value = lua.load(r#"
            local g = game:GetService("GeometryService")
            local a = Instance.new("Part")
            a.Size = p(2,2,2)
            local b = a:Clone()
            b.Position = p(1,0,0)
            local u = g:UnionAsync(a,{b})[1]
            local count = u.TriangleCount
            assert(count > 0, count)
            assert(u:Clone().TriangleCount == count)
            local box = g:UnionAsync(a,{b},{CollisionFidelity=Enum.CollisionFidelity.Box})[1]
            assert(box.TriangleCount == count)
            local dest = Instance.new("UnionOperation")
            assert(dest.TriangleCount == 0)
            dest:SubstituteGeometry(box)
            assert(dest.TriangleCount == count)
            local neg = g:NegateAsync({u})[1]
            assert(g:SeparateAsync({neg})[1].TriangleCount == count)
            return u
        "#).eval()?;
        let id = world::instance_id(&union).unwrap();
        let geometry = world::stored_property(&ctx, &id, "CollisionGeometry").unwrap();
        let triangles = geometry["triangles"].as_array().unwrap().len();
        assert_eq!(world::get_property(&ctx, &id, "TriangleCount")?, json!(triangles));
        Ok(())
    }

    #[test]
    fn distant_small_solids_retain_volume_size_and_separation_frame() -> Result<()> {
        let mut cube = primitives::make(1, [0.025; 3], 0.)?;
        for v in cube.iter_mut().flatten() {
            *v = add(*v, [1e6, -2e6, 3e6]);
        }
        let expected = 0.025_f64.powi(3);
        assert!((volume(&cube) - expected).abs() < 1e-11, "{}", volume(&cube));
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(r#"
            local g=game:GetService("GeometryService")
            local a=Instance.new("Part")
            a.Size=p(.025,.025,.025)
            local b=a:Clone()
            b.Position=p(1e6,0,0)
            local pieces=g:UnionAsync(a,{b})
            assert(#pieces==2,#pieces)
            for _,piece in pieces do
                assert((piece.Size-a.Size).Magnitude<.00001,tostring(piece.Size))
                local sources=g:SeparateAsync({piece})
                assert(#sources==2)
                assert((sources[1].Position-a.Position).Magnitude<.001)
                assert((sources[2].Position-b.Position).Magnitude<.001)
            end
        "#).exec()
    }

    #[test]
    fn cavity_belongs_to_the_solid_not_a_smaller_overlapping_box() -> Result<()> {
        let mut diagonal = primitives::make(1, [14., 0.5, 1.5], 0.)?;
        for p in diagonal.iter_mut().flatten() {
            let [x, y, z] = *p;
            *p = [(x - y) / 2f64.sqrt(), (x + y) / 2f64.sqrt(), z];
        }
        let shifted = |size: f64| -> Result<Surface> {
            let mut s = primitives::make(1, [size; 3], 0.)?;
            for p in s.iter_mut().flatten() {
                p[0] -= 3.;
                p[1] += 3.;
            }
            Ok(s)
        };
        let mut hole = shifted(1.)?;
        for face in &mut hole { face.reverse(); }
        let mut input = diagonal;
        input.extend(shifted(3.)?);
        input.extend(hole);
        let pieces = connected(input, true)?;
        assert_eq!(pieces.len(), 2);
        let mut masses = pieces.iter().map(volume).collect::<Vec<_>>();
        masses.sort_by(f64::total_cmp);
        assert!((masses[0] - 10.5).abs() < EPS && (masses[1] - 26.).abs() < EPS, "{masses:?}");
        Ok(())
    }

    #[test]
    fn constructive_volumes_and_cavities() -> Result<()> {
        let a = primitives::make(1, [2.; 3], 0.)?;
        for (x, overlap) in [(0., 8.), (1., 4.), (2., 0.), (3., 0.)] {
            let mut b = a.clone();
            for v in b.iter_mut().flatten() {
                v[0] += x;
            }
            for (op, expected) in [
                (Op::Union, 16. - overlap),
                (Op::Intersection, overlap),
                (Op::Minus, 8. - overlap),
            ] {
                let s = combine(a.clone(), b.clone(), op, &mut Budget(200000))?;
                assert!(
                    (volume(&s) - expected).abs() < EPS,
                    "{x} {op:?}: {:?}",
                    volume(&s)
                );
            }
        }
        let hole = primitives::make(1, [1.; 3], 0.)?;
        let s = combine(a.clone(), hole, Op::Minus, &mut Budget(200000))?;
        assert!((volume(&s) - 7.).abs() < EPS);
        assert_eq!(connected(s, true)?.len(), 1);
        let cut = primitives::make(1, [0.5, 3., 3.], 0.)?;
        let s = combine(a, cut, Op::Minus, &mut Budget(200000))?;
        assert_eq!(connected(s, true)?.len(), 2);
        Ok(())
    }
    #[test]
    fn rotated_and_offset_solids_conserve_volume() -> Result<()> {
        let a = primitives::make(1, [2.; 3], 0.)?;
        for i in 1..=17 {
            let angle = i as f64 * 0.29;
            let (sin, cos) = angle.sin_cos();
            let mut b = primitives::make(1, [1., 1.5, 3.], 0.)?;
            for v in b.iter_mut().flatten() {
                let [x, y, z] = *v;
                let dx = x * cos - z * sin;
                *v = [
                    dx * cos - y * sin + angle * 0.45,
                    dx * sin + y * cos - 0.4,
                    x * sin + z * cos,
                ];
            }
            let run = |op| combine(a.clone(), b.clone(), op, &mut Budget(200000));
            let intersect = run(Op::Intersection)?;
            let minus = run(Op::Minus)?;
            let union = run(Op::Union)?;
            let n = volume(&intersect);
            assert!(n >= -EPS && n <= 4.5 + EPS);
            assert!((volume(&union) + n - 12.5).abs() < 1e-6, "union {i}");
            assert!((volume(&minus) + n - 8.).abs() < 1e-6, "minus {i}");
            let grouped = connected(union, true)?;
            assert!((grouped.iter().map(volume).sum::<f64>() + n - 12.5).abs() < 1e-6);
            let inside = combine(minus, b.clone(), Op::Intersection, &mut Budget(200000))?;
            assert!(volume(&inside).abs() < 1e-6, "reused {i}");
        }
        Ok(())
    }
    #[test]
    fn subtracted_solids_preserve_channel_mass_and_offset_cavity_inertia() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(
            r#"
            local gs=game:GetService("GeometryService")
            local block=Instance.new("Part")
            block.Size=p(6,4,4)
            block.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local tool=Instance.new("Part")
            tool.Size=p(2,2,6)
            tool.Position=p(1,0,0)
            local channel=gs:SubtractAsync(block,{tool})[1]
            channel.Parent=workspace
            assert(math.abs(channel.Mass-80)<.001,tostring(channel.Mass))
            assert(math.abs(channel.CenterOfMass.X+.2)<.001,tostring(channel.CenterOfMass))
            local torque=channel:AngularAccelerationToTorque(Vector3.xAxis)
            assert(math.abs(torque.X-(256-80/3))<.001,tostring(torque))
            tool.Size=p(2,2,2)
            local cavity=gs:SubtractAsync(block,{tool})[1]
            channel:SubstituteGeometry(cavity)
            assert(math.abs(channel.Mass-88)<.001,tostring(channel.Mass))
            assert(math.abs(channel.CenterOfMass.X+1/11)<.001,tostring(channel.CenterOfMass))
            channel.Size=p(12,4,4)
            assert(math.abs(channel.Mass-176)<.001,tostring(channel.Mass))
            assert(math.abs(channel.CenterOfMass.X+2/11)<.001,tostring(channel.CenterOfMass))
        "#,
        )
        .exec()
    }

    #[test]
    fn separated_pivots_follow_solid_scale_in_the_original_frame() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(r#"
            local g=game:GetService("GeometryService")
            local a,b=Instance.new("Part"),Instance.new("Part")
            a.Size,b.Size=p(4,4,4),p(2,2,2)
            a.CFrame=CFrame.new(6,8,-4)*CFrame.Angles(.2,.4,-.1)
            b.CFrame=a.CFrame*CFrame.new(1.75,0,0)*CFrame.Angles(0,0,.65)
            a.PivotOffset=CFrame.new(.1,1,-.5)*CFrame.Angles(.3,.1,0)
            b.PivotOffset=CFrame.new(.75,-.5,.25)*CFrame.Angles(0,.2,-.3)
            local u=g:UnionAsync(a,{b})[1]
            local initial,size=u.CFrame,u.Size
            local originals={a,b}
            for _,scale in {p(2,2,2),p(.5,3,1.5),Vector3.one} do
                u.Size=size*scale
                u.CFrame=CFrame.new(-3,7,5)*CFrame.Angles(-.2,.1,.4)
                local parts=g:SeparateAsync({u})
                assert(#parts==2)
                for i,part in parts do
                    local original=originals[i]
                    local point=initial:PointToObjectSpace(original:GetPivot().Position)
                    local expected=u.CFrame:PointToWorldSpace(point*scale)
                    assert((part:GetPivot().Position-expected).Magnitude<.0001,"pivot drift "..i)
                    assert((part.PivotOffset.LookVector-original.PivotOffset.LookVector).Magnitude<.0001)
                    assert((part.PivotOffset.UpVector-original.PivotOffset.UpVector).Magnitude<.0001)
                end
            end
        "#).exec()
    }

    #[test]
    fn separation_restores_authored_surface_drives_and_part_settings() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(r#"
            local g=game:GetService("GeometryService")
            local a,b=Instance.new("Part"),Instance.new("Part")
            a.Size,b.Size=p(2,2,2),p(2,2,2)
            b.Position=p(2,0,0)
            a.RightSurface=Enum.SurfaceType.Motor
            a.RightSurfaceInput=Enum.InputType.Constant
            a.RightParamA,a.RightParamB=-.25,.125
            a.Locked,a.EnableFluidForces,a.RootPriority=true,false,32
            b.RootPriority=-12
            b.BackSurface=Enum.SurfaceType.Glue
            local u=g:UnionAsync(a,{b})[1]
            a.RightSurface=Enum.SurfaceType.Smooth
            a:Destroy()
            b:Destroy()
            local parts=g:SeparateAsync({u})
            local first,second=parts[1],parts[2]
            assert(first.RightSurface==Enum.SurfaceType.Motor,"missing motor")
            assert(first.RightSurfaceInput==Enum.InputType.Constant)
            assert(first.RightParamA==-.25 and first.RightParamB==.125)
            assert(first.Locked and not first.EnableFluidForces and first.RootPriority==32)
            assert(second.RootPriority==-12 and second.BackSurface==Enum.SurfaceType.Glue)
            first.Parent,second.Parent=workspace,workspace
            first:MakeJoints({second})
            assert(first:GetJoints()[1]:IsA("RotateV"))
            local seat=Instance.new("VehicleSeat")
            seat.Disabled,seat.HeadsUpDisplay=true,false
            seat.Torque,seat.MaxSpeed,seat.TurnSpeed=22,80,3
            local spawn=Instance.new("SpawnLocation")
            spawn.Enabled,spawn.Duration,spawn.Neutral=false,19,false
            spawn.AllowTeamChangeOnTouch=true
            spawn.TeamColor=BrickColor.new("Bright red")
            local restored=g:SeparateAsync(g:NegateAsync({seat,spawn}))
            local v,s=restored[1],restored[2]
            assert(v.Disabled and not v.HeadsUpDisplay and v.Torque==22 and v.MaxSpeed==80 and v.TurnSpeed==3)
            assert(not s.Enabled and s.Duration==19 and not s.Neutral and s.AllowTeamChangeOnTouch)
            assert(s.TeamColor==spawn.TeamColor)
        "#).exec()
    }

    #[test]
    fn separate_restores_nested_inputs_relative_to_current_solid() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(
            r#"
            local g=game:GetService("GeometryService")
            local a=Instance.new("Part",workspace)
            a.Size=p(4,4,4)
            a.Name="Original"
            a.Material=Enum.Material.Glass
            local b=a:Clone()
            b.Name="Second"
            b.Position=p(2,0,0)
            local u=g:UnionAsync(a,{b})[1]
            local neg=g:NegateAsync({u})[1]
            a:Destroy()
            b:Destroy()
            u:Destroy()
            neg.Size=p(12,8,8)
            neg.CFrame=CFrame.new(5,6,7)*CFrame.Angles(0,math.pi/2,0)
            local restored=g:SeparateAsync({neg})[1]
            assert(restored.ClassName=="UnionOperation" and restored.Size==neg.Size)
            local list=g:SeparateAsync({restored})
            assert(#list==2 and list[1].Name=="Original" and list[2].Name=="Second")
            for i,part in list do
                assert(not part.Parent and part.Material==Enum.Material.Glass)
                assert(part.Size==p(8,8,8) and part.ClassName=="Part")
                assert((part.Position-neg.CFrame*p(i*4-6,0,0)).Magnitude<.0001)
            end
            list[1].Size=Vector3.one
            assert(g:SeparateAsync({restored})[1].Size==p(8,8,8))
            assert(not pcall(g.SeparateAsync,g,{restored,Instance.new("UnionOperation")}))
            local x,y=list[1],list[2]
            x.Size=p(8,8,8)
            local overlap=g:IntersectAsync(x,{y})[1]
            local both=g:SeparateAsync({overlap,restored})
            assert(#both==4 and (both[1].Position-x.Position).Magnitude<.001)
            y.Position+=p(50,0,0)
            local islands=g:UnionAsync(x,{y},{SplitApart=false})[1]
            local pieces=g:SplitApartAsync({islands})
            assert(#pieces==2)
            for _,piece in pieces do
                local previous=g:SeparateAsync({piece})[1]
                assert((previous.Position-islands.Position).Magnitude<.001)
                assert((previous.Size-islands.Size).Magnitude<.001)
            end
        "#,
        )
        .exec()
    }

    #[test]
    fn separated_tagged_cutter_rebuilds_the_same_cavity() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(
            r#"
            local g=game:GetService("GeometryService")
            local c=game:GetService("CollectionService")
            local a=Instance.new("Part")
            a.Size=p(6,4,4)
            a.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local b=a:Clone()
            b.Size=p(2,2,2)
            b.Position=p(1,0,0)
            b:AddTag("rbxNegate")
            b:AddTag("Carve")
            b:SetAttribute("Axis",Vector3.xAxis)
            local u=g:UnionAsync(a,{b})[1]
            b:RemoveTag("rbxNegate")
            b:SetAttribute("Axis",Vector3.yAxis)
            b:Destroy()
            local pieces=g:SeparateAsync({u})
            local rebuilt=g:UnionAsync(pieces[1],{pieces[2]})[1]
            assert(math.abs(rebuilt.Mass-88)<.001,tostring(rebuilt.Mass))
            assert((u.CenterOfMass-rebuilt.CenterOfMass).Magnitude<.0001)
            assert(pieces[2]:GetAttribute("Axis")==Vector3.xAxis)
            assert(pieces[2]:HasTag("Carve") and #c:GetTagged("Carve")==0)
            pieces[2].Parent=workspace
            assert(c:GetTagged("Carve")[1]==pieces[2])
            pieces[2]:RemoveTag("rbxNegate")
            assert(g:SeparateAsync({u})[2]:HasTag("rbxNegate"))
        "#,
        )
        .exec()
    }

    #[test]
    fn negative_operands_cut_after_all_positive_inputs() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(
            r#"
            local g=game:GetService("GeometryService")
            local a=Instance.new("Part",workspace)
            a.Size=p(4,4,4)
            a.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local b=a:Clone()
            b.Position=p(2,0,0)
            local cut=a:Clone()
            cut.Size=p(2,2,2)
            cut.Position=p(1,0,0)
            local function check(tool)
                local out=g:UnionAsync(a,{tool,b})
                assert(#out==1 and math.abs(out[1].Mass-88)<.001,tostring(out[1].Mass))
                local reverse=g:UnionAsync(tool,{b,a})
                assert(#reverse==1 and math.abs(reverse[1].Mass-88)<.001)
                assert(reverse[1].Position==p(1,0,0))
            end
            cut:AddTag("rbxNegate")
            check(cut)
            cut:RemoveTag("rbxNegate")
            local neg=g:NegateAsync({cut,b})
            assert(#neg==2 and neg[1]:IsA("NegateOperation") and not neg[1].Parent)
            assert(neg[1].CFrame==cut.CFrame and neg[2].Size==b.Size)
            cut.Position=p(30,0,0)
            check(neg[1])
            assert(a.Parent==workspace and cut.ClassName=="Part")
            assert(not pcall(g.NegateAsync,g,{cut,workspace}))
        "#,
        )
        .exec()
    }

    #[test]
    fn split_apart_keeps_world_pose_and_input_kind() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(
            r#"
            local gs=game:GetService("GeometryService")
            local a=Instance.new("Part")
            a.Size=p(2,2,2)
            a.Anchored=true
            local b=a:Clone()
            b.Position=p(8,0,0)
            local union=gs:UnionAsync(a,{b},{SplitApart=false})[1]
            union.Size=p(20,2,2)
            union.CFrame=CFrame.new(3,7,9)*CFrame.Angles(0,math.pi/2,0)
            union.Parent=workspace
            local mesh=gs:BakeToMeshAsync(union)
            local pieces=gs:SplitApartAsync({union,mesh})
            assert(#pieces==4,#pieces)
            local seen={}
            for _,piece in pieces do
                assert(not piece.Parent and piece.Anchored)
                assert((piece.Size-p(4,2,2)).Magnitude<.001,tostring(piece.Size))
                local pos=union.CFrame:PointToObjectSpace(piece.Position)
                assert(math.abs(math.abs(pos.X)-8)<.001 and math.abs(pos.Y)+math.abs(pos.Z)<.001)
                local key=piece.ClassName..math.sign(pos.X)
                assert(not seen[key])
                seen[key]=true
            end
            assert(seen.UnionOperation1 and seen.MeshPart1)
            assert(union.Parent==workspace and union.Size==p(20,2,2))
            assert(not pcall(gs.SplitApartAsync,gs,{union,workspace}))
            local outer=a:Clone()
            outer.Size=p(4,4,4)
            outer.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local shell=gs:SubtractAsync(outer,{a})[1]
            local result=gs:SplitApartAsync({shell})
            assert(#result==1 and math.abs(result[1].Mass-56)<.001)
        "#,
        )
        .exec()
    }

    #[test]
    fn repeated_rotating_sweeps_reuse_only_identical_pose_pairs() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(r#"
            local g=game:GetService("GeometryService")
            local part=Instance.new("Part")
            part.Shape=Enum.PartType.Cylinder
            part.Size=p(8,2,2)
            part.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local start=CFrame.new(4,2,-8)
            local up=start*CFrame.Angles(0,0,math.pi/2)
            local path={}
            for i=1,255 do path[i]=if i%2==1 then start else up end
            local once=g:SweepPartAsync(part,{start,up})
            local repeated=g:SweepPartAsync(part,path)
            assert((repeated.Size-once.Size).Magnitude<.001)
            assert(math.abs(repeated.Mass-once.Mass)<.001)
            -- The last leg has the same center but a new orientation.
            part.Shape=Enum.PartType.Block
            local forward=start*CFrame.Angles(0,math.pi/2,0)
            path[256]=forward
            local branched=g:SweepPartAsync(part,path)
            assert((branched.Size-p(8,8,8)).Magnitude<.001,tostring(branched.Size))
            branched.Parent=workspace
            assert(workspace:Raycast(p(4,6,-5),p(0,-8,0)),"missing last rotation")
            assert(not workspace:Raycast(p(3,4,-6),p(2,0,0)),"shortcut between rotations")
        "#).exec()
    }

    #[test]
    fn retraced_sweeps_keep_extrema_and_start_next_leg_at_actual_turn() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(r#"
            local g=game:GetService("GeometryService")
            local a=Instance.new("Part")
            a.Size=p(2,2,2)
            a.Shape=Enum.PartType.Ball
            a.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local path={CFrame.identity}
            for i=1,255 do
                path[i+1]=CFrame.new((if i%2==0 then -i else i)/16,0,0)
            end
            local dense=g:SweepPartAsync(a,path)
            local straight=g:SweepPartAsync(a,{path[255],path[256]})
            assert(dense.Size==straight.Size and dense.Position==straight.Position)
            assert(math.abs(dense.Mass-straight.Mass)<.001)
            a.Shape=Enum.PartType.Block
            local turn=CFrame.new(2,0,0)
            local tip=CFrame.new(2,0,6)
            local elbow=g:SweepPartAsync(a,{CFrame.identity,CFrame.new(8,0,0),turn,tip,turn,tip})
            elbow.Parent=workspace
            assert(math.abs(elbow.Mass-64)<.001,tostring(elbow.Mass))
            assert(not workspace:Raycast(p(5,4,3),p(0,-8,0)),"extra connector")
            assert(workspace:Raycast(p(2,4,5),p(0,-8,0)),"lost branch")
            assert(workspace:Raycast(p(8,4,0),p(0,-8,0)),"lost extremum")
        "#).exec()
    }

    #[test]
    fn dense_sweeps_keep_bends_and_reversals_without_rebuilding_straight_runs() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(r#"
            local gs=game:GetService("GeometryService")
            local a=Instance.new("Part")
            a.Size=p(2,2,2)
            a.CustomPhysicalProperties=PhysicalProperties.new(1,0,0)
            local origin=CFrame.new(10,5,-2)
            local elbow=gs:SweepPartAsync(a,{origin,origin*CFrame.new(6,0,0),origin*CFrame.new(6,0,6)})
            assert(math.abs(elbow.Mass-56)<.001,tostring(elbow.Mass))
            elbow.Parent=workspace
            assert(not workspace:Raycast(p(13,9,1),p(0,-8,0)),"filled inside corner")
            assert(workspace:Raycast(p(16,9,1),p(0,-8,0)),"missing leg")
            local reverse=gs:SweepPartAsync(a,{origin,origin*CFrame.new(6,0,0),origin*CFrame.new(2,0,0)})
            assert(reverse.Size==p(8,2,2),"lost turnaround")
            a.Shape=Enum.PartType.Ball
            local frames={}
            for i=0,255 do frames[i+1]=origin*CFrame.new(math.floor(i/2)/8,0,0) end
            local dense=gs:SweepPartAsync(a,frames)
            local short=gs:SweepPartAsync(a,{frames[1],frames[256]})
            assert(dense.Size==short.Size and dense.Position==short.Position)
            assert(math.abs(dense.Mass-short.Mass)<.001)
        "#).exec()
    }

    #[test]
    fn service_bakes_reusable_parts_and_pose_hulls() -> Result<()> {
        let (lua, _world) = crate::rust_host::editable_tests::setup()?;
        lua.load(
            r#"
            local gs=game:GetService("GeometryService")
            local a=Instance.new("Part",workspace)
            a.Size=p(2,2,2)
            local b=a:Clone()
            b.Position=p(1,0,0)
            local union=gs:UnionAsync(a,{b})[1]
            assert(union:IsA("PartOperation") and union.Parent==nil and union.Size==p(3,2,2))
            local common=gs:IntersectAsync(a,{b})[1]
            assert(common.Size==p(1,2,2) and common.Position==p(.5,0,0))
            local cut=gs:SubtractAsync(a,{b})[1]
            assert(cut.Position==p(-.5,0,0) and a.Parent==workspace)
            cut:SubstituteGeometry(union)
            local rebaked=gs:BakeToMeshAsync(cut)
            assert(rebaked.Size==p(1,2,2))
            for _,class in {"NegateOperation","PartOperation","UnionOperation","IntersectOperation"} do
                local dest=Instance.new(class)
                dest.Size=p(4,4,4)
                dest:SubstituteGeometry(union)
                assert(gs:BakeToMeshAsync(dest).Size==p(4,4,4),class)
                assert(not pcall(dest.SubstituteGeometry,dest,a))
            end
            b.Position=p(8,0,0)
            assert(#gs:UnionAsync(a,{b})==2 and #gs:UnionAsync(a,{b},{SplitApart=false})==1)
            local swept=gs:SweepPartAsync(a,{CFrame.new(3,0,0),CFrame.new(3,0,4)})
            assert(swept.Size==p(2,2,6) and swept.Position==p(3,0,2))
            assert(not pcall(gs.SweepPartAsync,gs,a,{}))
        "#,
        )
        .exec()
    }
}
