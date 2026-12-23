//! Bind-pose geometry with stable, typed IDs. Corner attributes belong to
//! faces, not vertices: distinct IDs permit sharp edges and texture seams.
use super::*;
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
};
mod batch;
mod packet;
pub(super) mod query;
mod rig;
pub(super) mod solids;
pub(in crate::rust_host) use solids::{replay_substitution, water_faces};
pub(super) mod wrap;
type Id = u32;
type Point = [f32; 3];
pub(super) type V = [f64; 3];
const VERT: usize = 0;
const NORM: usize = 1;
const COLOR: usize = 2;
const UV: usize = 3;
const FACE: usize = 4;
const BONE: usize = 5;
const MAX_VERTICES: usize = 60_000;
pub(in crate::rust_host) const MAX_TRIANGLES: usize = 20_000;
const MAX_ROWS: usize = MAX_VERTICES * 4 + MAX_TRIANGLES;
const HEADROOM: usize = 1024;
const VERT_COST: usize = 112;
const FACE_COST: usize = 192;
const ATTR_COST: usize = 48;
const NORM_COST: usize = 96;
const CORNER_COST: usize = 2 * ATTR_COST + NORM_COST;
const MAX_ATTRS: usize = MAX_VERTICES * 2;

pub(super) struct Mesh(pub(super) Object);
impl Handle for Mesh {
    fn asset(&self) -> &Object {
        &self.0
    }
}
#[derive(Clone, Default)]
struct Vertex {
    pos: Point,
    faces: Vec<Id>,
}
#[derive(Clone, Copy, Default)]
struct Corner([Id; 4]);
#[derive(Clone, Copy, Default)]
struct Face {
    corners: [Corner; 4],
    len: u8,
}
impl Face {
    fn slice(&self) -> &[Corner] {
        &self.corners[..self.len as usize]
    }
    fn corner(&self, id: Id) -> Option<usize> {
        self.slice().iter().position(|c| c.0[VERT] == id)
    }
    fn ids(&self, kind: usize) -> Vec<Id> {
        self.slice().iter().map(|c| c.0[kind]).collect()
    }
}
#[derive(Clone, Default)]
pub(super) struct Geometry {
    history: Option<Rc<solids::History>>,
    fixed: bool,
    rig: rig::Rig,
    // Low bits encode type; serial numbers never alias removed elements.
    last: Id,
    vertices: BTreeMap<Id, Vertex>,
    faces: BTreeMap<Id, Face>,
    triangles: usize,
    normals: BTreeMap<Id, Option<Point>>,
    colors: BTreeMap<Id, [f32; 4]>,
    uvs: BTreeMap<Id, [f32; 2]>,
    // Populate lazily on demand. Topology, position and normal binding
    // changes invalidate the derived channels, never a color or UV edit.
    bounds: OnceCell<(V, V)>,
    auto: OnceCell<HashMap<Id, Point>>,
    // Flat (attribute, face, vertex) indexes. Build only queried channels.
    // Immutable across position/value edits, shared by unedited copies.
    reverse: [OnceCell<Rc<Vec<(Id, Id, Id)>>>; 3],
    vertex_index: query::spatial::Cache,
    face_index: query::spatial::Cache,
}
fn id(v: Option<&Value>) -> Result<Id> {
    let n = number(v)?;
    if n < 1. || n > Id::MAX as f64 || n.fract() != 0. {
        return Err(err("Invalid mesh ID"));
    }
    Ok(n as Id)
}
fn kind(id: Id) -> usize {
    (id & 7) as usize
}
pub(super) fn point(v: Option<&Value>) -> Result<Point> {
    if let Some(Value::Vector(p)) = v {
        let a = [p.x(), p.y(), p.z()];
        if a.iter().all(|v| v.is_finite()) {
            return Ok(a);
        }
    }
    Err(err("Finite Vector3 expected"))
}
fn vector(p: Point) -> Value {
    Value::Vector(mlua::Vector::new(p[0], p[1], p[2]))
}
fn vector64(p: V) -> Value {
    vector(p.map(|v| v as f32))
}
fn uv(v: Option<&Value>) -> Result<[f32; 2]> {
    Ok(vec2(v)?.map(|n| n as f32))
}
fn rgb(v: Option<&Value>) -> Result<Point> {
    Ok(color(v)?.map(|n| n.clamp(0., 1.)))
}
fn alpha(v: Option<&Value>) -> Result<f32> {
    Ok(number(v)?.clamp(0., 1.) as f32)
}
fn color_value(lua: &Lua, c: [f32; 4]) -> Result<Value> {
    Ok(Value::UserData(lua.create_userdata(Color3 {
        r: c[0] as f64,
        g: c[1] as f64,
        b: c[2] as f64,
    })?))
}
fn table(v: Option<&Value>) -> Result<&Table> {
    if let Some(Value::Table(t)) = v {
        if t.raw_len() <= MAX_ROWS {
            return Ok(t);
        }
    }
    Err(err("Expected a bounded array"))
}
fn ids(v: Option<&Value>, max: usize) -> Result<Vec<Id>> {
    let t = table(v)?;
    if t.raw_len() > max {
        return Err(err("Too many mesh IDs"));
    }
    (1..=t.raw_len())
        .map(|i| id(Some(&t.raw_get(i)?)))
        .collect()
}
fn invalid() -> mlua::Error {
    err("Invalid mesh ID or incorrect element type")
}
fn mismatch() -> mlua::Error {
    err("Mesh arrays have mismatched lengths")
}
pub(super) fn create(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    options(args.front())?;
    result(
        lua,
        Object::new(ctx, "EditableMesh", HEADROOM, || {
            Payload::Mesh(Box::default())
        }),
    )
}
fn source(lua: &Lua, ctx: &WorldRef, value: Option<&Value>) -> Result<(Mesh, bool)> {
    if let Some(uri) = misc_values::content_uri(lua, value)? {
        let content = crate::rust_host::engine_methods::mesh_content(lua, ctx, uri)?;
        // A URI on the template itself is not geometry. Never recurse.
        return Ok((Mesh(misc_values::local_asset(Some(&content), ctx)?), true));
    }
    Ok((Mesh(misc_values::local_asset(value, ctx)?), false))
}

pub(super) fn copy(lua: &Lua, ctx: &WorldRef, _: &str, args: MultiValue) -> Result<MultiValue> {
    let (src, _) = source(lua, ctx, args.front())?;
    let fixed = match option(options(args.get(1))?, "FixedSize")? {
        Value::Nil => true,
        Value::Boolean(f) => f,
        _ => return Err(err("FixedSize must be a boolean")),
    };
    result(lua, duplicate(ctx, &src, fixed)?)
}

fn duplicate(ctx: &WorldRef, src: &Mesh, fixed: bool) -> Result<Option<Object>> {
    src.read(|g| {
        Ok(Object::new(ctx, "EditableMesh", g.cost(), || {
            let mut out = g.clone();
            out.fixed = fixed;
            Payload::Mesh(Box::new(out))
        }))
    })
}
impl Mesh {
    pub(super) fn each_triangle(
        &self,
        mut f: impl FnMut([V; 3], [[f64; 2]; 3]) -> Result<()>,
    ) -> Result<()> {
        self.read(|g| {
            for face in g.faces.values() {
                for cs in g.triangles_of(face) {
                    let p = cs.map(|c| g.vertex_pos(c.0[VERT]));
                    let uv = cs.map(|c| g.uvs[&c.0[UV]].map(f64::from));
                    f(p, uv)?
                }
            }
            Ok(())
        })
    }
    fn read<R>(&self, f: impl FnOnce(&Geometry) -> Result<R>) -> Result<R> {
        let data = self
            .0
            .core()
            .payload
            .try_borrow()
            .map_err(|_| err("Mesh is busy"))?;
        let Some(Payload::Mesh(g)) = data.as_ref() else {
            return Err(err("Expected live EditableMesh"));
        };
        f(g)
    }
    fn write<R>(&self, f: impl FnOnce(&mut Geometry, &Core) -> Result<R>) -> Result<R> {
        let core = self.0.core();
        let mut data = core
            .payload
            .try_borrow_mut()
            .map_err(|_| err("Mesh is busy"))?;
        let Some(Payload::Mesh(g)) = data.as_mut() else {
            return Err(err("Expected live EditableMesh"));
        };
        let result = f(g, core);
        core.invalidate();
        let ok = core.reserve(g.cost());
        debug_assert!(ok);
        result
    }
}
impl Geometry {
    // Count live B-tree keys and values (not allocator/node padding),
    // plus reserved buffers. Never populate a lazy index to measure it.
    pub(super) fn storage_bytes(&self, shared: &mut std::collections::HashSet<*const ()>) -> usize {
        use std::mem::size_of;
        let mut bytes = size_of::<Self>()
            + self.vertices.len() * size_of::<(Id, Vertex)>()
            + self.faces.len() * size_of::<(Id, Face)>()
            + self.normals.len() * size_of::<(Id, Option<Point>)>()
            + self.colors.len() * size_of::<(Id, [f32; 4])>()
            + self.uvs.len() * size_of::<(Id, [f32; 2])>()
            + self.rig.storage_bytes()
            + self.vertex_index.storage_bytes(shared)
            + self.face_index.storage_bytes(shared);
        bytes += self.vertices.values().map(|v| v.faces.capacity()).sum::<usize>() * size_of::<Id>();
        if let Some(auto) = self.auto.get() {
            bytes += auto.capacity() * size_of::<(Id, Point)>();
        }
        for index in self.reverse.iter().filter_map(OnceCell::get) {
            if shared.insert(Rc::as_ptr(index).cast()) {
                bytes += size_of::<Vec<(Id, Id, Id)>>() + index.capacity() * size_of::<(Id, Id, Id)>();
            }
        }
        bytes
    }

    fn cost(&self) -> usize {
        // Shared CSG history owns its reservation independently of the mesh.
        HEADROOM
            + self.rig.cost()
            + self.vertices.len() * VERT_COST
            + self.faces.len() * FACE_COST
            + (self.uvs.len() + self.colors.len()) * ATTR_COST
            + self.normals.len() * NORM_COST
    }
    fn flexible(&self) -> Result<()> {
        if self.fixed {
            Err(err("Cannot change topology of a fixed-size EditableMesh"))
        } else {
            Ok(())
        }
    }
    fn room(&self, core: &Core, extra: usize, count: usize) -> Result<()> {
        self.flexible()?;
        if (self.last as usize) + count > (Id::MAX >> 3) as usize
            || !core.reserve(self.cost() + extra)
        {
            return Err(err("EditableMesh memory budget exceeded"));
        }
        Ok(())
    }
    fn allocate(&mut self, kind: usize) -> Id {
        self.last += 1;
        (self.last << 3) | kind as Id
    }
    fn valid(&self, k: usize, id: Id) -> bool {
        match k {
            VERT => self.vertices.contains_key(&id),
            NORM => self.normals.contains_key(&id),
            COLOR => self.colors.contains_key(&id),
            UV => self.uvs.contains_key(&id),
            FACE => self.faces.contains_key(&id),
            BONE => self.rig.has_bone(id),
            _ => false,
        }
    }
    fn vertex(&self, v: Id) -> Result<&Vertex> {
        self.vertices.get(&v).ok_or_else(invalid)
    }
    fn face(&self, f: Id) -> Result<&Face> {
        self.faces.get(&f).ok_or_else(invalid)
    }
    fn vertex_pos(&self, v: Id) -> V {
        self.vertices[&v].pos.map(f64::from)
    }
    fn changed(&mut self) {
        self.vertex_index.invalidate();
        self.face_index.invalidate();
        self.bounds.take();
        self.auto.take();
    }
    fn set_position(&mut self, v: Id, pos: Point) -> Result<()> {
        let vertex = self.vertices.get_mut(&v).ok_or_else(invalid)?;
        if vertex.pos != pos {
            vertex.pos = pos;
            self.changed()
        }
        Ok(())
    }
    fn add_element(
        &mut self,
        core: &Core,
        k: usize,
        v: Option<&Value>,
        a: Option<&Value>,
    ) -> Result<Id> {
        let (len, bytes) = match k {
            VERT => (self.vertices.len(), VERT_COST),
            NORM => (self.normals.len(), NORM_COST),
            COLOR => (self.colors.len(), ATTR_COST),
            UV => (self.uvs.len(), ATTR_COST),
            _ => return Err(invalid()),
        };
        if len >= if k == VERT { MAX_VERTICES } else { MAX_ATTRS } {
            return Err(err("EditableMesh element limit reached"));
        }
        self.room(core, bytes, 1)?;
        let i = self.allocate(k);
        match k {
            VERT => {
                self.vertices.insert(
                    i,
                    Vertex {
                        pos: point(v)?,
                        faces: vec![],
                    },
                );
                self.changed();
            }
            NORM => {
                self.normals.insert(
                    i,
                    match v {
                        None | Some(Value::Nil) => None,
                        _ => Some(point(v)?),
                    },
                );
            }
            COLOR => {
                let [r, g, b] = rgb(v)?;
                self.colors.insert(i, [r, g, b, alpha(a)?]);
            }
            UV => {
                self.uvs.insert(i, uv(v)?);
            }
            _ => unreachable!(),
        };
        Ok(i)
    }
    fn all_ids(&self, k: usize) -> Vec<Id> {
        match k {
            VERT => self.vertices.keys().copied().collect(),
            NORM => self.normals.keys().copied().collect(),
            COLOR => self.colors.keys().copied().collect(),
            UV => self.uvs.keys().copied().collect(),
            FACE => self.faces.keys().copied().collect(),
            _ => vec![],
        }
    }
    fn get_value(&self, lua: &Lua, k: usize, i: Id) -> Result<Value> {
        match k {
            VERT => Ok(vector(self.vertex(i)?.pos)),
            COLOR => self
                .colors
                .get(&i)
                .map_or(Ok(Value::Nil), |c| color_value(lua, *c)),
            UV => self.uvs.get(&i).map_or(Ok(Value::Nil), |uv| {
                Ok(Value::UserData(lua.create_userdata(Vector2::new(
                    uv[0] as f64,
                    uv[1] as f64,
                ))?))
            }),
            NORM => Ok(match self.normals.get(&i) {
                Some(Some(p)) => vector(*p),
                Some(None) => vector(self.auto_normal(i)),
                None => Value::Nil,
            }),
            _ => Err(invalid()),
        }
    }
    fn set_value(&mut self, k: usize, i: Id, v: Option<&Value>) -> Result<()> {
        match k {
            VERT => self.set_position(i, point(v)?)?,
            NORM => {
                *self.normals.get_mut(&i).ok_or_else(invalid)? = Some(point(v)?);
            }
            UV => {
                *self.uvs.get_mut(&i).ok_or_else(invalid)? = uv(v)?;
            }
            COLOR => {
                self.colors.get_mut(&i).ok_or_else(invalid)?[..3].copy_from_slice(&rgb(v)?);
            }
            _ => return Err(invalid()),
        }
        Ok(())
    }
    fn fresh_corner(&mut self, v: Id) -> Corner {
        let n = self.allocate(NORM);
        self.normals.insert(n, None);
        let c = self.allocate(COLOR);
        self.colors.insert(c, [1.; 4]);
        let uv = self.allocate(UV);
        self.uvs.insert(uv, [0.; 2]);
        Corner([v, n, c, uv])
    }
    fn existing_corner(&self, v: Id) -> Option<Corner> {
        let f = self.faces.get(self.vertices.get(&v)?.faces.first()?)?;
        Some(f.corners[f.corner(v)?])
    }
    fn topology_changed(&mut self) {
        self.face_index.invalidate();
        for channel in &mut self.reverse {
            channel.take();
        }
        self.auto.take();
    }
    fn attach(&mut self, id: Id, face: Face) {
        for c in face.slice() {
            self.vertices.get_mut(&c.0[0]).unwrap().faces.push(id);
        }
        self.triangles += face.len as usize - 2;
        self.faces.insert(id, face);
        self.topology_changed();
    }
    fn detach(&mut self, id: Id) -> Result<Face> {
        let face = self.faces.remove(&id).ok_or_else(invalid)?;
        for c in face.slice() {
            self.vertices
                .get_mut(&c.0[0])
                .unwrap()
                .faces
                .retain(|f| *f != id);
        }
        self.triangles -= face.len as usize - 2;
        self.topology_changed();
        Ok(face)
    }
    // The caller has already validated and sorted the unique face IDs.
    // Retain each adjacency list once; removing one face at a time would
    // repeatedly walk the same hub vertex for fans of thousands of faces.
    fn detach_many(&mut self, ids: &[Id]) {
        if ids.is_empty() {
            return;
        }
        if ids.len() == self.faces.len() {
            self.faces.clear();
            self.triangles = 0;
            for vertex in self.vertices.values_mut() {
                vertex.faces = Vec::new();
            }
        } else if ids.len() <= 8 {
            for &id in ids {
                self.detach(id).expect("validated face");
            }
            return;
        } else {
            let mut touched = Vec::with_capacity(ids.len() * 3);
            for id in ids {
                let face = self.faces.remove(id).expect("validated face");
                self.triangles -= face.len as usize - 2;
                touched.extend(face.slice().iter().map(|c| c.0[VERT]));
            }
            touched.sort_unstable();
            touched.dedup();
            for id in touched {
                let adjacent = &mut self.vertices.get_mut(&id).unwrap().faces;
                adjacent.retain(|f| ids.binary_search(f).is_err());
                if adjacent.capacity() > 32 && adjacent.len() * 4 < adjacent.capacity() {
                    adjacent.shrink_to_fit();
                }
            }
        }
        self.topology_changed();
    }
    fn put_face(&mut self, core: &Core, old: Option<Id>, vs: &[Id]) -> Result<Id> {
        if !(3..=4).contains(&vs.len()) {
            return Err(err("A face takes three or four vertex IDs"));
        }
        let previous = old.map(|i| self.face(i).copied()).transpose()?;
        let prior = previous.map_or(0, |p| p.len as usize);
        if self.triangles + vs.len() - 2 - prior.saturating_sub(2) > MAX_TRIANGLES {
            return Err(err("Triangle limit reached"));
        }
        let mut face = previous.unwrap_or_default();
        face.len = vs.len() as u8;
        let mut fresh = 0;
        for (i, &v) in vs.iter().enumerate() {
            self.vertex(v)?;
            if vs[..i].contains(&v) {
                return Err(err("A face requires distinct vertices"));
            }
            if i >= prior {
                face.corners[i] = match self.existing_corner(v) {
                    Some(c) => c,
                    None => {
                        fresh += 1;
                        Corner::default()
                    }
                }
            }
            face.corners[i].0[VERT] = v;
        }
        if self
            .normals
            .len()
            .max(self.uvs.len())
            .max(self.colors.len())
            + fresh
            > MAX_ATTRS
        {
            return Err(err("Too many face attributes"));
        }
        let added = usize::from(old.is_none());
        self.room(
            core,
            added * FACE_COST + fresh * CORNER_COST,
            added + fresh * 3,
        )?;
        for (c, &v) in face.corners.iter_mut().zip(vs) {
            if c.0[NORM] == 0 {
                *c = self.fresh_corner(v)
            }
        }
        let i = if let Some(i) = old {
            self.detach(i)?;
            i
        } else {
            self.allocate(FACE)
        };
        self.attach(i, face);
        Ok(i)
    }
    fn set_face(&mut self, core: &Core, face: Id, k: usize, values: &[Id]) -> Result<()> {
        if k == VERT {
            return self.put_face(core, Some(face), values).map(|_| ());
        }
        if self.face(face)?.len as usize != values.len() {
            return Err(mismatch());
        }
        if !(NORM..=UV).contains(&k) || values.iter().any(|&i| !self.valid(k, i)) {
            return Err(invalid());
        }
        for (c, &value) in self
            .faces
            .get_mut(&face)
            .unwrap()
            .corners
            .iter_mut()
            .zip(values)
        {
            c.0[k] = value;
        }
        self.reverse[k - NORM].take();
        if k == NORM {
            self.auto.take();
        }
        Ok(())
    }
    fn set_corner(&mut self, v: Id, f: Id, k: usize, i: Id) -> Result<()> {
        if !(NORM..=UV).contains(&k) || !self.valid(k, i) {
            return Err(invalid());
        }
        let face = self.faces.get_mut(&f).ok_or_else(invalid)?;
        let ix = face.corner(v).ok_or_else(invalid)?;
        face.corners[ix].0[k] = i;
        self.reverse[k - NORM].take();
        if k == NORM {
            self.auto.take();
        }
        Ok(())
    }
    fn get_corner(&self, v: Id, f: Id, k: usize) -> Result<Id> {
        let face = self.face(f)?;
        Ok(face.corners[face.corner(v).ok_or_else(invalid)?].0[k])
    }
    fn vertex_attrs(&self, id: Id, k: usize) -> Result<Vec<Id>> {
        let adjacent = &self.vertex(id)?.faces;
        if k == FACE {
            return Ok(adjacent.clone());
        }
        let mut out = Vec::with_capacity(adjacent.len());
        for &f in adjacent {
            out.push(self.get_corner(id, f, k)?)
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }
    fn using(&self, k: usize, attr: Id, want_vertices: bool) -> Result<Vec<Id>> {
        if !self.valid(k, attr) {
            return Err(invalid());
        }
        match (k, want_vertices) {
            (FACE, true) => return Ok(self.face(attr)?.ids(VERT)),
            (VERT, false) => return self.vertex_attrs(attr, FACE),
            (NORM..=UV, _) => {}
            _ => return Err(invalid()),
        }
        let index = self.reverse[k - NORM].get_or_init(|| {
            let mut entries = Vec::with_capacity(2 * self.faces.len() + self.triangles);
            for (&id, face) in &self.faces {
                entries.extend(face.slice().iter().map(|c| (c.0[k], id, c.0[VERT])));
            }
            entries.sort_unstable();
            Rc::new(entries)
        });
        let start = index.partition_point(|&(i, _, _)| i < attr);
        let end = index.partition_point(|&(i, _, _)| i <= attr);
        let mut ids = index[start..end]
            .iter()
            .map(|&(_, f, v)| if want_vertices { v } else { f })
            .collect::<Vec<_>>();
        if want_vertices {
            ids.sort_unstable();
        }
        ids.dedup();
        Ok(ids)
    }
    fn cleanup(&mut self) -> Result<Vec<Id>> {
        self.flexible()?;
        let mut used = std::collections::HashSet::with_capacity(self.triangles * 3);
        for face in self.faces.values() {
            for c in face.slice() {
                used.extend(c.0);
            }
        }
        let mut removed = Vec::new();
        let mut keep = |id: &Id| {
            if used.contains(id) {
                true
            } else {
                removed.push(*id);
                false
            }
        };
        self.vertices.retain(|i, _| keep(i));
        self.rig.prune(&self.vertices);
        self.normals.retain(|i, _| keep(i));
        self.colors.retain(|i, _| keep(i));
        self.uvs.retain(|i, _| keep(i));
        if !removed.is_empty() {
            self.changed()
        }
        Ok(removed)
    }
    fn adjacent_vertices(&self, v: Id) -> Result<Vec<Id>> {
        let mut out = BTreeSet::new();
        for &f in &self.vertex(v)?.faces {
            let face = self.face(f)?;
            let i = face.corner(v).ok_or_else(invalid)?;
            let n = face.len as usize;
            for corner in [(i + 1) % n, (i + n - 1) % n] {
                out.insert(face.corners[corner].0[VERT]);
            }
        }
        Ok(out.into_iter().collect())
    }
    fn adjacent_faces(&self, f: Id) -> Result<Vec<Id>> {
        let mut out = BTreeSet::new();
        let face = self.face(f)?;
        for (i, c) in face.slice().iter().enumerate() {
            let a = c.0[VERT];
            let b = face.corners[(i + 1) % face.len as usize].0[VERT];
            let smaller = if self.vertices[&a].faces.len() < self.vertices[&b].faces.len() {
                a
            } else {
                b
            };
            for &other in &self.vertices[&smaller].faces {
                if f == other {
                    continue;
                }
                let o = self.faces[&other];
                if let (Some(i), Some(j)) = (o.corner(a), o.corner(b)) {
                    let diff = i.abs_diff(j);
                    if diff == 1 || diff == o.len as usize - 1 {
                        out.insert(other);
                    }
                }
            }
        }
        Ok(out.into_iter().collect())
    }
}
impl UserData for Mesh {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        Self::fields(f);
        f.add_field_method_get("FixedSize", |_, m| m.read(|g| Ok(g.fixed)));
    }
    fn add_methods<M: UserDataMethods<Self>>(m: &mut M) {
        Self::methods(m);
        for (k, add, get, set) in [
            (VERT, "AddVertex", "GetPosition", "SetPosition"),
            (NORM, "AddNormal", "GetNormal", "SetNormal"),
            (UV, "AddUV", "GetUV", "SetUV"),
            (COLOR, "AddColor", "GetColor", "SetColor"),
        ] {
            m.add_method(add, move |_, m, a: MultiValue| {
                m.write(|g, core| g.add_element(core, k, a.front(), a.get(1)))
            });
            m.add_method(get, move |lua, m, i: Value| {
                m.read(|g| g.get_value(lua, k, id(Some(&i))?))
            });
            m.add_method(set, move |_, m, a: MultiValue| {
                m.write(|g, _| g.set_value(k, id(a.front())?, a.get(1)))
            });
        }
        m.add_method("GetColorAlpha", |_, m, i: Value| {
            m.read(|g| Ok(g.colors.get(&id(Some(&i))?).map(|x| x[3])))
        });
        m.add_method("SetColorAlpha", |_, m, a: MultiValue| {
            m.write(|g, _| {
                g.colors.get_mut(&id(a.front())?).ok_or_else(invalid)?[3] = alpha(a.get(1))?;
                Ok(())
            })
        });
        m.add_method("ResetNormal", |_, m, i: Value| {
            m.write(|g, _| {
                *g.normals.get_mut(&id(Some(&i))?).ok_or_else(invalid)? = None;
                Ok(())
            })
        });
        for (k, all) in [
            (VERT, "GetVertices"),
            (FACE, "GetFaces"),
            (NORM, "GetNormals"),
            (COLOR, "GetColors"),
            (UV, "GetUVs"),
        ] {
            m.add_method(all, move |_, m, ()| m.read(|g| Ok(g.all_ids(k))));
        }
        for name in ["AddFace", "AddTriangle"] {
            m.add_method(name, move |_, m, a: MultiValue| {
                if !(3..=4).contains(&a.len()) || (name == "AddTriangle" && a.len() != 3) {
                    return Err(mismatch());
                }
                let mut v = [0; 4];
                for (i, x) in a.iter().enumerate() {
                    v[i] = id(Some(x))?
                }
                m.write(|g, core| g.put_face(core, None, &v[..a.len()]))
            });
        }
        for (k, get, set) in [
            (VERT, "GetFaceVertices", "SetFaceVertices"),
            (NORM, "GetFaceNormals", "SetFaceNormals"),
            (COLOR, "GetFaceColors", "SetFaceColors"),
            (UV, "GetFaceUVs", "SetFaceUVs"),
        ] {
            m.add_method(get, move |_, m, i: Value| {
                m.read(|g| Ok(g.face(id(Some(&i))?)?.ids(k)))
            });
            m.add_method(set, move |_, m, a: MultiValue| {
                let values = ids(a.get(1), 4)?;
                m.write(|g, core| g.set_face(core, id(a.front())?, k, &values))
            });
        }
        for (k, get, set, vertex, faces, vertices) in [
            (
                NORM,
                "GetVertexFaceNormal",
                "SetVertexFaceNormal",
                "GetVertexNormals",
                "GetFacesWithNormal",
                "GetVerticesWithNormal",
            ),
            (
                UV,
                "GetVertexFaceUV",
                "SetVertexFaceUV",
                "GetVertexUVs",
                "GetFacesWithUV",
                "GetVerticesWithUV",
            ),
            (
                COLOR,
                "GetVertexFaceColor",
                "SetVertexFaceColor",
                "GetVertexColors",
                "GetFacesWithColor",
                "GetVerticesWithColor",
            ),
        ] {
            m.add_method(get, move |_, m, a: MultiValue| {
                m.read(|g| g.get_corner(id(a.front())?, id(a.get(1))?, k))
            });
            m.add_method(set, move |_, m, a: MultiValue| {
                m.write(|g, _| g.set_corner(id(a.front())?, id(a.get(1))?, k, id(a.get(2))?))
            });
            m.add_method(vertex, move |_, m, i: Value| {
                m.read(|g| g.vertex_attrs(id(Some(&i))?, k))
            });
            m.add_method(faces, move |_, m, i: Value| {
                m.read(|g| g.using(k, id(Some(&i))?, false))
            });
            m.add_method(vertices, move |_, m, i: Value| {
                m.read(|g| g.using(k, id(Some(&i))?, true))
            });
        }
        for (name, vertices) in [
            ("GetVerticesWithAttribute", true),
            ("GetFacesWithAttribute", false),
        ] {
            m.add_method(name, move |_, m, i: Value| {
                m.read(|g| {
                    let v = id(Some(&i))?;
                    g.using(kind(v), v, vertices)
                })
            });
        }
        m.add_method("GetVertexFaces", |_, m, i: Value| {
            m.read(|g| g.vertex_attrs(id(Some(&i))?, FACE))
        });
        m.add_method("GetAdjacentFaces", |_, m, i: Value| {
            m.read(|g| g.adjacent_faces(id(Some(&i))?))
        });
        m.add_method("GetAdjacentVertices", |_, m, i: Value| {
            m.read(|g| g.adjacent_vertices(id(Some(&i))?))
        });
        m.add_method("RemoveFace", |_, m, i: Value| {
            m.write(|g, _| {
                g.flexible()?;
                g.detach(id(Some(&i))?)?;
                Ok(())
            })
        });
        m.add_method("RemoveUnused", |_, m, ()| m.write(|g, _| g.cleanup()));
        m.add_method("Clear", |_, m, ()| {
            m.write(|g, _| {
                g.flexible()?;
                *g = Geometry {
                    last: g.last,
                    ..Default::default()
                };
                Ok(())
            })
        });
        m.add_method("IdDebugString", |_, m, i: Value| {
            m.read(|g| {
                let i = id(Some(&i))?;
                if !g.valid(kind(i), i) {
                    return Err(invalid());
                }
                Ok(format!(
                    "{}{}",
                    ["v", "n", "c", "uv", "f", "b"][kind(i)],
                    i >> 3
                ))
            })
        });
        query::install(m);
        batch::install(m);
        rig::install(m);
    }
}

/// Snapshot collision at part creation. Visual edits stay linked to the
/// Content object; collision changes only when the script rebuilds a part.
pub(super) fn make_part(lua: &Lua, ctx: &WorldRef, _: &str, a: MultiValue) -> Result<MultiValue> {
    let (mesh, from_uri) = source(lua, ctx, a.front())?;
    let opts = options(a.get(1))?;
    let mesh = if from_uri {
        Mesh(duplicate(ctx, &mesh, true)?.ok_or_else(|| err("Mesh memory budget exceeded"))?)
    } else {
        mesh
    };
    part_from_geometry(lua,ctx,mesh,opts,serde_json::Map::new())
}

fn part_from_geometry(
    lua: &Lua, ctx: &WorldRef, mesh: Mesh, opts: Option<&Table>,
    fields: serde_json::Map<String, Json>,
) -> Result<MultiValue> {
    solid_from_geometry(lua, ctx, mesh, opts, fields, "MeshPart")
}

type MeshEndpoint = [u64; 3];

// BSP cuts can split a shared edge on only one of its faces. An oriented
// segment contributes +1 at its start and -1 at its end along its line.
// Balancing these events at every vertex cancels arbitrary subdivisions,
// without comparing every unmatched edge to every other edge.
fn closed_edges(edges: HashMap<(MeshEndpoint, MeshEndpoint), (i32, i32)>) -> bool {
    let mut events = HashMap::<(MeshEndpoint, [i64; 3]), i32>::new();
    for ((a, b), counts) in edges {
        let sign = match counts {
            (2, 0) => continue,
            (1, sign) => sign,
            _ => return false,
        };
        let delta = query::sub(b.map(f64::from_bits), a.map(f64::from_bits));
        let length = query::dot(delta, delta).sqrt();
        if length <= 1e-12 {
            return false;
        }
        // Normalize the undirected line, retaining winding in the count.
        let mut axis = delta.map(|x| (x / length * 1e6).round() as i64);
        if axis < [0; 3] {
            axis = axis.map(|x| -x);
        }
        *events.entry((a, axis)).or_default() += sign;
        *events.entry((b, axis)).or_default() -= sign;
    }
    events.values().all(|&count| count == 0)
}

// Signed tetrahedra about the bounds center. Work in unit-box coordinates
// so the six central moments can be rescaled without revisiting triangles.
fn bake_mass(
    vertices: &[V],
    faces: &[[usize; 3]],
    size: Point,
    fields: &mut serde_json::Map<String, Json>,
) {
    if faces.len() < 4 {
        return;
    }
    let mut edges = HashMap::new();
    let mut volume = 0.;
    let mut first = [0.; 3];
    let mut second = [0.; 6];
    let axes = [(0, 0), (1, 1), (2, 2), (0, 1), (0, 2), (1, 2)];
    for &face in faces {
        let [a, b, c] = face.map(|i| vertices[i]);
        // Match coincident seams even if visual faces use separate vertex IDs.
        let [u, v, w] = [a, b, c].map(|p| p.map(|x| if x == 0. { 0 } else { x.to_bits() }));
        for (i, j) in [(u, v), (v, w), (w, u)] {
            let entry = edges.entry((i.min(j), i.max(j))).or_insert((0, 0));
            entry.0 += 1;
            entry.1 += if i < j { 1 } else { -1 };
        }
        let dv = query::dot(a, query::cross(b, c)) / 6.;
        volume += dv;
        let sum = query::add(query::add(a, b), c);
        first = query::add(first, query::mul(sum, dv / 4.));
        for (k, (i, j)) in axes.into_iter().enumerate() {
            second[k] += dv * (sum[i] * sum[j] + a[i] * a[j] + b[i] * b[j] + c[i] * c[j]) / 20.;
        }
    }
    if !(1e-12..=1.000001).contains(&volume.abs()) || !closed_edges(edges) {
        return;
    }
    let mean = query::mul(first, volume.recip());
    let center: V = std::array::from_fn(|i| mean[i] * size[i] as f64);
    for (k, (i, j)) in axes.into_iter().enumerate() {
        second[k] = second[k] / volume - mean[i] * mean[j];
    }
    // Inconsistent winding between shells can yield impossible moments.
    let [xx, yy, zz, xy, xz, yz] = second;
    let determinant = xx * yy * zz + 2. * xy * xz * yz - xx * yz * yz - yy * xz * xz - zz * xy * xy;
    if mean.iter().any(|x| x.abs() > 0.500001)
        || second[..3].iter().any(|&x| x <= 0. || x > 0.250001)
        || xx * yy <= xy * xy
        || determinant <= 0.
    {
        return;
    }
    fields.insert(
        "UnscaledVolume".into(),
        json!(volume.abs() * size.into_iter().map(f64::from).product::<f64>()),
    );
    fields.insert("UnscaledCofm".into(), json!({"$vector3":center}));
    fields.insert("__MeshCovariance".into(), json!(second));
}

fn solid_from_geometry(
    lua: &Lua, ctx: &WorldRef, mesh: Mesh, opts: Option<&Table>,
    mut fields: serde_json::Map<String, Json>,
    class: &'static str,
) -> Result<MultiValue> {
    for name in ["CollisionFidelity", "RenderFidelity", "FluidFidelity"] {
        let default = fields.get(name).and_then(|v|v["$enum"]["value"].as_i64()).unwrap_or(0);
        let val = optional_enum(lua, name, Some(&option(opts, name)?), default as i32)?;
        fields.insert(name.into(), json!({"$enum":{"type":name,"value":val}}));
    }
    let is_box = fields["CollisionFidelity"]["$enum"]["value"] == 2;
    let precise_air = fields["FluidFidelity"]["$enum"]["value"] == 2;
    let hull_air = fields["FluidFidelity"]["$enum"]["value"] == 1
        && fields["CollisionFidelity"]["$enum"]["value"] == 1;
    let actor = world::uses_actor_namespace(ctx);
    mesh.read(|g| {
        if g.faces.is_empty() {
            return Err(err("Cannot create a MeshPart from an empty mesh"));
        }
        let (center, size) = g.aabb();
        let size = size.map(|a| a.max(0.001) as f32);
        if !size.iter().all(|s| s.is_finite()) {
            return Err(err("Mesh size is out of range"));
        }
        // Visual edits use the same origin/scale as the baked collision,
        // even when the linked vertices move outside the initial bounds.
        fields.insert("__EditableMeshCenter".into(), json!(center));
        {
            let mut positions = Vec::<[f64; 3]>::new();
            let mut indices = HashMap::new();
            let mut triangles = Vec::with_capacity(g.triangles);
            for face in g.faces.values() {
                for corners in g.triangles_of(face) {
                    let vertices = corners.map(|c| c.0[VERT]);
                    let [a, b, c] = vertices.map(|id| g.vertex_pos(id));
                    let normal = query::cross(query::sub(b, a), query::sub(c, a));
                    if query::dot(normal, normal) <= 1e-24 {
                        continue;
                    }
                    let tri = vertices.map(|id| {
                        *indices.entry(id).or_insert_with(|| {
                            let index = positions.len();
                            let p = query::sub(g.vertex_pos(id), center);
                            positions.push(std::array::from_fn(|i| p[i] / size[i] as f64));
                            index
                        })
                    });
                    triangles.push(tri);
                }
            }
            bake_mass(&positions, &triangles, size, &mut fields);
            if hull_air {
                if let Some(faces) = solids::air_hull(&positions) {
                    fields.insert("__AeroHull".into(), json!(faces));
                }
            }
            if !is_box && triangles.is_empty() {
                return Err(err("Cannot create collision for a degenerate mesh"));
            }
            if !is_box || (precise_air && fields.contains_key("__MeshCovariance")) {
                let collider = json!({
                    "kind": "triangle_mesh", "local_scaled": true,
                    "vertices": positions, "triangles": triangles,
                });
                // Keep box raycasts and buoyancy independent of the requested
                // aerodynamic surface. Other modes already retain the triangles.
                let key = if is_box { "__AeroGeometry" } else { "CollisionGeometry" };
                fields.insert(key.into(), collider);
            }
        }
        fields.insert("MeshContent".into(), mesh.0.content());
        fields.insert("VertexCount".into(), json!(g.vertices.len()));
        if class != "MeshPart" {
            // PartOperation reports rendered triangles even with box collision.
            fields.insert("TriangleCount".into(), json!(g.triangles));
        }
        for key in ["Size", "MeshSize", "InitialSize"] {
            fields.insert(key.into(), json!({"$vector3":size}));
        }
        Ok(())
    })?;
    if actor && !crate::json_bounds::exact_within(&fields, 960 * 1024) {
        return Err(err("MeshPart exceeds the Actor creation budget"));
    }
    let part = world::create_initialized_instance(
        lua,
        ctx,
        class,
        None,
        Some((class, fields)),
        None,
    )?;
    Ok(MultiValue::from_vec(vec![part]))
}
