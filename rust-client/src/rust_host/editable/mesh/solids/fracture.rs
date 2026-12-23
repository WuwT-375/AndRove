//! Voronoi cells are intersections of the original solid with half spaces.
//! Keep the bisector's neighbor on every cut face until groups are merged.
use super::*;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_SITES: usize = 256;
const MAX_VISITS: usize = 8_000_000;

fn seed() -> impl FnMut() -> f64 {
    static SERIAL: AtomicU64 = AtomicU64::new(1);
    let mut value = SERIAL
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_mul(0x9e3779b97f4a7c15);
    move || {
        value ^= value << 13;
        value ^= value >> 7;
        value ^= value << 17;
        ((value >> 11) as f64 / 9007199254740992.) - 0.5
    }
}
pub(super) fn sites(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let part = Input::from_arg(ctx, &args)?;
    let opts = options(args.get(1))?;
    let (world_origin, radius) = match (option(opts, "Origin")?, option(opts, "Radius")?) {
        (Value::Nil, Value::Nil) => ([0.; 3], None),
        (Value::Nil, _) | (_, Value::Nil) => {
            return Err(err("Origin and Radius must be supplied together"))
        }
        (v, r) => {
            let radius = number(Some(&r))?;
            if !(1e-5..=1e6).contains(&radius) {
                return Err(err("Invalid fragment radius"));
            }
            (point(Some(&v))?.map(f64::from), Some(radius))
        }
    };
    let half = mul(part.size, 0.5);
    let origin = transform(&movement::inverse(&part.cf), world_origin);
    // Classify exactly the Vector3 that FragmentAsync receives. At large
    // coordinates several distinct local candidates can round to one point.
    let rounded = |p| transform(&part.cf, p).map(|x| x as f32 as f64);
    let size = part.size;
    let mut spacing = match option(opts, "SiteSpacing")? {
        Value::Nil => radius.map_or_else(|| size.into_iter().fold(0., f64::max) / 4., |r| r * 0.55),
        n => number(Some(&n))?,
    };
    if spacing < 1e-6 || spacing > 1e7 {
        return Err(err("Invalid SiteSpacing"));
    }
    let mut low = mul(half, -1.);
    let mut high = half;
    if let Some(r) = radius {
        for i in 0..3 {
            low[i] = low[i].max(origin[i] - r - spacing);
            high[i] = high[i].min(origin[i] + r + spacing);
        }
    }
    let outer = lua.create_table()?;
    let result = lua.create_table()?;
    if radius.is_some() {
        result.raw_push(outer.clone())?;
    }
    let span = sub(high, low);
    if span.iter().any(|v| *v <= 0.) {
        outer.raw_push(vector64(part.cf.position))?;
        return Ok(MultiValue::from_vec(vec![Value::Table(result)]));
    }
    let counts = loop {
        let dims = span.map(|v| (v / spacing).round().clamp(1., 257.) as usize);
        if dims.iter().product::<usize>() <= MAX_SITES - 2 {
            break dims;
        }
        spacing *= 1.15;
    };
    let mut random = seed();
    let mut occupied = HashSet::new();
    let mut inner = 0;
    for i in 0..counts[0] {
        for j in 0..counts[1] {
            for k in 0..counts[2] {
                let pos = std::array::from_fn(|axis| {
                    let cell = span[axis] / counts[axis] as f64;
                    low[axis] + cell * ([i, j, k][axis] as f64 + 0.5 + 0.6 * random())
                });
                let wp = rounded(pos);
                if !occupied.insert(key(wp)) {
                    continue;
                }
                if radius.is_some_and(|r| length(sub(wp, world_origin)) > r) {
                    outer.raw_push(vector64(wp))?;
                } else {
                    result.raw_push(vector64(wp))?;
                    inner += 1;
                }
            }
        }
    }
    if let Some(radius) = radius {
        if inner == 0 {
            let nearest = std::array::from_fn(|i| origin[i].clamp(-half[i], half[i]));
            let wp = rounded(nearest);
            if length(sub(wp, world_origin)) <= radius && occupied.insert(key(wp)) {
                result.raw_push(vector64(wp))?;
            }
        }
        if outer.raw_len() == 0 {
            // A coarse grid or float rounding can miss all exterior sites.
            // Keep the unbroken region grouped when corners still lie outside.
            for bits in 0..8 {
                if occupied.len() >= MAX_SITES {
                    break;
                }
                let corner = std::array::from_fn(|i| {
                    if bits & (1 << i) == 0 {
                        -half[i]
                    } else {
                        half[i]
                    }
                });
                let wp = rounded(corner);
                if length(sub(wp, world_origin)) > radius && occupied.insert(key(wp)) {
                    outer.raw_push(vector64(wp))?;
                }
            }
            if outer.raw_len() == 0 {
                result.raw_remove(1)?;
            }
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(result)]))
}

struct Patch {
    points: Polygon,
    opp: Option<usize>,
}
fn simplify(points: &mut Polygon) {
    points.dedup_by(|a, b| length(sub(*a, *b)) < EPS);
    if points.len() > 1 && length(sub(points[0], *points.last().unwrap())) < EPS {
        points.pop();
    }
    let mut i = 0;
    while i < points.len() && points.len() >= 3 {
        let before = points[(i + points.len() - 1) % points.len()];
        let p = points[i];
        let after = points[(i + 1) % points.len()];
        if length(cross(sub(before, p), sub(after, p))) < EPS * length(sub(after, before)) {
            points.remove(i);
        } else {
            i += 1;
        }
    }
}
// Trace the actual boundary of the clipped faces. Sorting *all* rim
// vertices around a centroid joins separate loops, and fills concavities.
#[derive(Default)]
struct Boundary {
    edges: BTreeMap<(Key, Key), (V, V)>,
}
impl Boundary {
    fn add(&mut self, face: &[V], axis: V, offset: f64) {
        let mut a = face[face.len() - 1];
        for &b in face {
            if (dot(a, axis) - offset).abs() <= EPS && (dot(b, axis) - offset).abs() <= EPS {
                let (ka, kb) = (key(a), key(b));
                // Cancel shared edges on the plane. Each cap runs opposite
                // to the open edge of the retained face.
                if ka != kb && self.edges.remove(&(ka, kb)).is_none() {
                    self.edges.insert((kb, ka), (b, a));
                }
            }
            a = b;
        }
    }

    fn close(
        mut self,
        cell: &mut Vec<Patch>,
        axis: V,
        other: usize,
        work: &mut usize,
    ) -> Result<()> {
        let mut outlines = Vec::new();
        let mut holes = Vec::new();
        while let Some(((first, mut last), (a, b))) = self.edges.pop_first() {
            let mut poly = vec![a, b];
            while first != last {
                let Some((&edge, _)) = self
                    .edges
                    .range((last, [i64::MIN; 3])..=(last, [i64::MAX; 3]))
                    .next()
                else {
                    return Err(err("Cannot close an open mesh cut"));
                };
                last = edge.1;
                let (_, p) = self.edges.remove(&edge).unwrap();
                if last != first {
                    poly.push(p)
                }
            }
            if poly.len() > 4096 {
                return Err(err("Too many edges on a cut"));
            }
            simplify(&mut poly);
            if poly.len() < 3 {
                continue;
            }
            if dot(normal(&poly), axis) < 0. {
                holes.push(poly);
            } else {
                outlines.push(poly);
            }
        }
        if !holes.is_empty() {
            bridge_holes(&mut outlines, holes, axis, work)?;
        }
        for poly in outlines {
            triangulate(poly, axis, other, cell, work)?;
        }
        Ok(())
    }
}

// Open each clockwise loop into its enclosing rim along a doubled seam.
// Rightmost first: an unprocessed hole cannot block a ray to the right.
// The two copies of the seam cancel when the resulting triangles are cut.
fn bridge_holes(
    outlines: &mut [Polygon],
    mut holes: Vec<Polygon>,
    axis: V,
    work: &mut usize,
) -> Result<()> {
    let seed = if axis[0].abs() < 0.8 {
        [1., 0., 0.]
    } else {
        [0., 1., 0.]
    };
    let right = unit(cross(seed, axis));
    let up = cross(axis, right);
    let x = |p: V| dot(right, p);
    for hole in &mut holes {
        let i = (0..hole.len())
            .max_by(|&i, &j| x(hole[i]).total_cmp(&x(hole[j])))
            .unwrap();
        hole.rotate_left(i);
    }
    holes.sort_by(|a, b| x(b[0]).total_cmp(&x(a[0])));
    for hole in holes {
        let start = hole[0];
        let y = dot(up, start);
        let mut nearest = f64::INFINITY;
        let mut hit = None;
        for (index, poly) in outlines.iter().enumerate() {
            *work += poly.len();
            if *work > MAX_VISITS {
                return Err(err("Fragment operation exceeds work budget"));
            }
            for i in 0..poly.len() {
                let a = poly[i];
                let b = poly[(i + 1) % poly.len()];
                let (ya, yb) = (dot(up, a), dot(up, b));
                if (ya > y) == (yb > y) {
                    continue;
                }
                let p = add(a, mul(sub(b, a), (y - ya) / (yb - ya)));
                let distance = x(p) - x(start);
                if distance > EPS && distance < nearest {
                    nearest = distance;
                    hit = Some((index, i, p, yb > ya));
                }
            }
        }
        let Some((index, i, p, true)) = hit else {
            return Err(err("Cannot enclose inverted mesh section"));
        };
        let poly = &mut outlines[index];
        let next = (i + 1) % poly.len();
        let at = if length(sub(p, poly[i])) < EPS {
            i
        } else if length(sub(p, poly[next])) < EPS {
            next
        } else {
            poly.insert(i + 1, p);
            i + 1
        };
        let end = poly[at];
        poly.splice(at + 1..at + 1, hole.into_iter().chain([start, end]));
    }
    Ok(())
}
// Every face passed to the next half-space must be convex. Keep the
// normal convex fast path and ear-clip only a concave cut.
fn triangulate(
    mut poly: Polygon,
    axis: V,
    other: usize,
    cell: &mut Vec<Patch>,
    work: &mut usize,
) -> Result<()> {
    let turn = |a: V, b: V, c: V| dot(cross(sub(b, a), sub(c, a)), axis);
    let mut emit = |points| {
        cell.push(Patch {
            points,
            opp: Some(other),
        })
    };
    while poly.len() > 3 {
        let n = poly.len();
        let corners = |i| (poly[(i + n - 1) % n], poly[i], poly[(i + 1) % n]);
        *work += n;
        if *work > MAX_VISITS {
            return Err(err("Fragment operation exceeds work budget"));
        }
        if (0..n).all(|i| {
            let (a, b, c) = corners(i);
            turn(a, b, c) >= -EPS * EPS
        }) {
            break;
        }
        let mut ear = None;
        for i in 0..n {
            let (a, b, c) = corners(i);
            if turn(a, b, c) <= EPS * EPS {
                continue;
            }
            *work += n;
            if *work > MAX_VISITS {
                return Err(err("Fragment operation exceeds work budget"));
            }
            let occupied = poly.iter().any(|&p| {
                p != a
                    && p != b
                    && p != c
                    && turn(a, b, p) >= -EPS * EPS
                    && turn(b, c, p) >= -EPS * EPS
                    && turn(c, a, p) >= -EPS * EPS
            });
            if !occupied {
                ear = Some(i);
                break;
            }
        }
        let i = ear.ok_or_else(|| err("Invalid cut polygon"))?;
        let (a, b, c) = corners(i);
        emit(vec![a, b, c]);
        poly.remove(i);
    }
    emit(poly);
    Ok(())
}
fn split(
    cell: &mut Vec<Patch>,
    axis: V,
    offset: f64,
    other: usize,
    work: &mut usize,
) -> Result<()> {
    let mut inside = false;
    let mut outside = false;
    for patch in cell.iter() {
        *work += patch.points.len();
        if *work > MAX_VISITS {
            return Err(err("Fragment operation exceeds work budget"));
        }
        for p in &patch.points {
            let d = dot(*p, axis) - offset;
            inside |= d < -EPS;
            outside |= d > EPS;
        }
    }
    if !outside {
        return Ok(());
    }
    if !inside {
        cell.clear();
        return Ok(());
    }

    let mut rim = Boundary::default();
    cell.retain_mut(|face| {
        let mut next = Vec::with_capacity(face.points.len() + 1);
        let mut a = *face.points.last().unwrap();
        let mut da = dot(a, axis) - offset;
        for &b in &face.points {
            let db = dot(b, axis) - offset;
            if (da > EPS && db < -EPS) || (da < -EPS && db > EPS) {
                let cut = add(a, mul(sub(b, a), da / (da - db)));
                next.push(cut);
            }
            if db <= EPS {
                next.push(b);
            }
            a = b;
            da = db;
        }
        simplify(&mut next);
        if next.len() >= 3 {
            rim.add(&next, axis, offset);
        }
        face.points = next;
        face.points.len() >= 3
    });
    rim.close(cell, axis, other, work)
}
fn cell(
    surface: &Surface,
    sites: &[(usize, V)],
    index: usize,
    work: &mut usize,
) -> Result<Vec<Patch>> {
    let center = sites[index].1;
    let mut patches = surface
        .iter()
        .filter(|poly| poly.len() >= 3)
        .map(|p| Patch {
            points: p.clone(),
            opp: None,
        })
        .collect::<Vec<_>>();
    let mut planes = Vec::new();
    for (i, (_, q)) in sites.iter().enumerate() {
        if i == index {
            continue;
        }
        let axis = sub(*q, center);
        let distance = length(axis);
        if distance < EPS {
            return Err(err("Fragment sites must be distinct"));
        }
        let n = mul(axis, 1. / distance);
        planes.push((i, n, dot(center, n) + distance * 0.5, distance));
    }
    planes.sort_by(|a, b| a.3.total_cmp(&b.3));
    for (i, axis, offset, _) in planes {
        split(&mut patches, axis, offset, i, work)?;
        if patches.is_empty() {
            break;
        }
    }
    Ok(patches)
}

// A single grouped result may contain several disconnected shells. Split
// on geometry, not on site adjacency: one site can cross many islands.
pub(super) fn components(surface: Surface) -> Vec<Surface> {
    fn find(parents: &mut [usize], mut n: usize) -> usize {
        while parents[n] != n {
            parents[n] = parents[parents[n]];
            n = parents[n];
        }
        n
    }
    let mut roots = (0..surface.len()).collect::<Vec<_>>();
    let mut owners = HashMap::<Key, usize>::new();
    for (i, face) in surface.iter().enumerate() {
        for p in face {
            let j = *owners.entry(key(*p)).or_insert(i);
            let a = find(&mut roots, i);
            let b = find(&mut roots, j);
            roots[a.max(b)] = a.min(b);
        }
    }
    let mut groups = BTreeMap::<usize, Surface>::new();
    for (i, face) in surface.into_iter().enumerate() {
        groups.entry(find(&mut roots, i)).or_default().push(face);
    }
    groups.into_values().collect()
}

pub(super) fn pieces(
    surface: &Surface,
    sites: &[(usize, V)],
    split_apart: bool,
) -> Result<Vec<(usize, Surface)>> {
    if surface.len().saturating_mul(sites.len()) > 150000 {
        return Err(err("Too many faces for fragment count"));
    }
    let mut work = 0;
    let mut groups = BTreeMap::<usize, Surface>::new();
    for (i, &(group, _)) in sites.iter().enumerate() {
        let poly = cell(surface, sites, i, &mut work)?;
        let entry = groups.entry(group).or_default();
        for face in poly {
            if !face.opp.is_some_and(|j| sites[j].0 == group) {
                entry.push(face.points);
            }
        }
    }
    let mut result = Vec::new();
    for (group, surface) in groups {
        if surface.is_empty() {
            continue;
        }
        if split_apart {
            result.extend(
                boolean::connected(surface, true)?
                    .into_iter()
                    .map(|s| (group, s)),
            );
        } else {
            result.push((group, surface));
        }
        if result.len() > 1024 {
            return Err(err("Too many disconnected fragments"));
        }
    }
    Ok(result)
}

fn parse(sites: &Table, inverse: &CFrameValue) -> Result<(Vec<(usize, V)>, bool)> {
    let mut all = Vec::new();
    let mut jagged = false;
    if sites.raw_len() > MAX_SITES {
        return Err(err("Too many fragment sites"));
    }
    let mut add = |group: usize, v: Value| -> Result<()> {
        let position = transform(inverse, point(Some(&v))?.map(f64::from));
        if all.len() >= MAX_SITES || position.iter().any(|v| v.abs() > 1e9) {
            return Err(err("Fragment sites out of bounds"));
        }
        all.push((group, position));
        Ok(())
    };
    for i in 1..=sites.raw_len() {
        match sites.raw_get::<Value>(i)? {
            Value::Table(group) => {
                jagged = true;
                if group.raw_len() == 0 || group.raw_len() > MAX_SITES {
                    return Err(err("Expected non-empty fragment group"));
                }
                for row in group.sequence_values::<Value>() {
                    add(i, row?)?;
                }
            }
            v => add(i, v)?,
        }
    }
    if all.is_empty() {
        return Err(err("Expected at least one site"));
    }
    Ok((all, jagged))
}

pub(super) fn fragment(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let input = Input::from_arg(ctx, &args)?;
    let (sites, jagged) = parse(table(args.get(1))?, &movement::inverse(&input.cf))?;
    let opts = options(args.get(2))?;
    let split = match option(opts, "SplitApart")? {
        Value::Nil => true,
        Value::Boolean(v) => v,
        _ => return Err(err("Expected a boolean for SplitApart")),
    };
    let mut counts = BTreeMap::new();
    for &(id, _) in &sites {
        *counts.entry(id).or_insert(0usize) += 1;
    }
    let groups = pieces(&input.surface(ctx)?, &sites, split)?;
    let mut created = Vec::<String>::new();
    let result = (|| {
        let out = lua.create_table_with_capacity(groups.len(), 0)?;
        for (index, surface) in groups {
            let part = bake_surface(
                lua,
                ctx,
                Some(&input),
                surface,
                opts,
                jagged && counts[&index] == 1,
            )?;
            if let Some(id) = world::instance_id(&part) {
                created.push(id);
            }
            let row = lua.create_table_with_capacity(0, 2)?;
            row.raw_set("Instance", part)?;
            row.raw_set("Index", index)?;
            out.raw_push(row)?;
        }
        Ok(MultiValue::from_vec(vec![Value::Table(out)]))
    })();
    if result.is_err() {
        for id in created {
            let _ = world::destroy_instance(lua, ctx, &id);
        }
    }
    result
}
