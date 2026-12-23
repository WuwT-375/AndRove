//! Batch setters validate the array shapes and attribute types first. A
//! stale element stops a setter at that element. BatchRemove is distinct:
//! it must validate every face before changing anything.
use super::*;
fn attr(lua: &Lua, args: &MultiValue) -> Result<usize> {
    Ok(enums::cast_enum_arg(lua, "MeshAttribute", args.front(), 1)? as usize)
}
fn same_len(t: &Table, n: usize) -> Result<()> {
    if t.raw_len() == n {
        Ok(())
    } else {
        Err(mismatch())
    }
}
fn uniform(ids: &[Id], min: usize, max: usize) -> Result<usize> {
    let Some(first) = ids.first() else {
        return Ok(min);
    };
    let k = kind(*first);
    if (min..=max).contains(&k) && ids.iter().all(|i| kind(*i) == k) {
        Ok(k)
    } else {
        Err(invalid())
    }
}
fn parallel_ids(a: &MultiValue, start: usize) -> Result<(Vec<Id>, Vec<Id>)> {
    let vertices = ids(a.get(start), MAX_ROWS)?;
    let faces = ids(a.get(start + 1), MAX_ROWS)?;
    if vertices.len() != faces.len() {
        return Err(mismatch());
    }
    Ok((vertices, faces))
}
fn add(
    g: &mut Geometry,
    core: &Core,
    k: usize,
    t: &Table,
    alphas: Option<&Table>,
) -> Result<Vec<Id>> {
    g.flexible()?;
    let n = t.raw_len();
    let mut added = Vec::with_capacity(n);
    match k {
        FACE => {
            if n > MAX_TRIANGLES - g.triangles {
                return Err(err("Triangle limit reached"));
            }
            let mut tris = 0;
            for i in 1..=n {
                let face = table_owned(t.raw_get(i)?)?;
                if !(3..=4).contains(&face.raw_len()) {
                    return Err(mismatch());
                }
                tris += face.raw_len() - 2;
            }
            if tris > MAX_TRIANGLES - g.triangles {
                return Err(err("Triangle limit reached"));
            }
            for i in 1..=n {
                added.push(g.put_face(core, None, &ids(Some(&t.raw_get(i)?), 4)?)?);
            }
        }
        _ => {
            let (current, limit, bytes) = match k {
                VERT => (g.vertices.len(), MAX_VERTICES, VERT_COST),
                NORM => (g.normals.len(), MAX_ATTRS, NORM_COST),
                COLOR => (g.colors.len(), MAX_ATTRS, ATTR_COST),
                UV => (g.uvs.len(), MAX_ATTRS, ATTR_COST),
                _ => return Err(invalid()),
            };
            if current + n > limit {
                return Err(err("Too many mesh elements"));
            }
            g.room(core, n * bytes, n)?;
            // Validate before assigning any IDs, avoiding partial growth on type errors.
            for i in 1..=n {
                let v = t.raw_get(i)?;
                match k {
                    VERT | NORM => {
                        point(Some(&v))?;
                    }
                    COLOR => {
                        rgb(Some(&v))?;
                        alpha(Some(&alphas.unwrap().raw_get(i)?))?;
                    }
                    UV => {
                        uv(Some(&v))?;
                    }
                    _ => unreachable!(),
                }
            }
            for i in 1..=n {
                let a = alphas.map(|t| t.raw_get(i)).transpose()?;
                added.push(g.add_element(core, k, Some(&t.raw_get(i)?), a.as_ref())?);
            }
        }
    }
    Ok(added)
}
fn table_owned(v: Value) -> Result<Table> {
    if let Value::Table(t) = v {
        Ok(t)
    } else {
        Err(err("Expected an array of arrays"))
    }
}
pub(super) fn install<M: UserDataMethods<Mesh>>(m: &mut M) {
    m.add_method("BatchAdd", |lua, m, a: MultiValue| {
        let k = attr(lua, &a)?;
        let data = table(a.get(1))?;
        let alphas = if k == COLOR {
            let t = table(a.get(2))?;
            same_len(t, data.raw_len())?;
            Some(t)
        } else {
            None
        };
        m.write(|g, core| add(g, core, k, data, alphas))
    });
    m.add_method("BatchRemove", |_, m, t: Value| {
        let mut rows = ids(Some(&t), MAX_ROWS)?;
        rows.sort_unstable();
        rows.dedup();
        m.write(|g, _| {
            g.flexible()?;
            if rows.iter().any(|f| !g.faces.contains_key(f)) {
                return Err(invalid());
            }
            g.detach_many(&rows);
            Ok(())
        })
    });
    m.add_method("BatchGetValues", |lua, m, t: Value| {
        let keys = ids(Some(&t), MAX_ROWS)?;
        let k = uniform(&keys, VERT, UV)?;
        let values = lua.create_table_with_capacity(keys.len(), 0)?;
        let alphas = if k == COLOR {
            Some(lua.create_table_with_capacity(keys.len(), 0)?)
        } else {
            None
        };
        m.read(|g| {
            for (n, i) in keys.into_iter().enumerate() {
                let value = g.get_value(lua, k, i)?;
                if value == Value::Nil {
                    return Err(invalid());
                }
                values.raw_set(n + 1, value)?;
                if let Some(ref a) = alphas {
                    a.raw_set(n + 1, g.colors[&i][3])?;
                }
            }
            Ok((values, alphas))
        })
    });
    m.add_method("BatchSetValues", |_, m, a: MultiValue| {
        let keys = ids(a.front(), MAX_ROWS)?;
        let k = uniform(&keys, VERT, UV)?;
        let data = match a.get(1) {
            None | Some(Value::Nil) if k == NORM || keys.is_empty() => None,
            value => {
                let t = table(value)?;
                same_len(t, keys.len())?;
                Some(t)
            }
        };
        let mut alpha_only = None;
        if let Some(t) = data {
            for i in 1..=keys.len() {
                let v = t.raw_get(i)?;
                match k {
                    VERT | NORM => {
                        point(Some(&v))?;
                    }
                    COLOR => {
                        let is_num = matches!(v, Value::Number(_) | Value::Integer(_));
                        if alpha_only.replace(is_num).is_some_and(|old| old != is_num) {
                            return Err(err("Cannot mix color and alpha values"));
                        }
                        if is_num {
                            alpha(Some(&v))?;
                        } else {
                            rgb(Some(&v))?;
                        }
                    }
                    UV => {
                        uv(Some(&v))?;
                    }
                    _ => unreachable!(),
                }
            }
        }
        m.write(|g, _| {
            for (n, i) in keys.into_iter().enumerate() {
                if let Some(data) = data {
                    let v = data.raw_get(n + 1)?;
                    if alpha_only == Some(true) {
                        g.colors.get_mut(&i).ok_or_else(invalid)?[3] = alpha(Some(&v))?;
                    } else {
                        g.set_value(k, i, Some(&v))?;
                    }
                } else {
                    *g.normals.get_mut(&i).ok_or_else(invalid)? = None;
                }
            }
            Ok(())
        })
    });
    m.add_method("BatchGetFaceAttributes", |lua, m, a: MultiValue| {
        let k = attr(lua, &a)?;
        if k == FACE {
            return Err(invalid());
        }
        let faces = ids(a.get(1), MAX_ROWS)?;
        m.read(|g| {
            faces
                .iter()
                .map(|&f| Ok(g.face(f)?.ids(k)))
                .collect::<Result<Vec<_>>>()
        })
    });
    m.add_method("BatchGetVertexAttributes", |lua, m, a: MultiValue| {
        let k = attr(lua, &a)?;
        if k == VERT {
            return Err(invalid());
        }
        let vertices = ids(a.get(1), MAX_ROWS)?;
        m.read(|g| {
            let mut out = Vec::with_capacity(vertices.len());
            let mut total = 0;
            for v in vertices {
                // Bound fan-out, including repeated queries of a hub vertex.
                total += g.vertex(v)?.faces.len();
                if total > MAX_ROWS * 4 {
                    return Err(err("Too many returned mesh references"));
                }
                out.push(g.vertex_attrs(v, k)?)
            }
            Ok(out)
        })
    });
    m.add_method("BatchGetVertexFaceAttributes", |lua, m, a: MultiValue| {
        let k = attr(lua, &a)?;
        if !(NORM..=UV).contains(&k) {
            return Err(invalid());
        }
        let (vertices, faces) = parallel_ids(&a, 1)?;
        m.read(|g| {
            vertices
                .into_iter()
                .zip(faces)
                .map(|(v, f)| g.get_corner(v, f, k))
                .collect::<Result<Vec<_>>>()
        })
    });
    m.add_method("BatchSetVertexFaceAttributes", |_, m, a: MultiValue| {
        let (vertices, faces) = parallel_ids(&a, 0)?;
        let attrs = ids(a.get(2), MAX_ROWS)?;
        if vertices.len() != attrs.len() {
            return Err(mismatch());
        }
        let k = uniform(&attrs, NORM, UV)?;
        m.write(|g, _| {
            for ((v, f), i) in vertices.into_iter().zip(faces).zip(attrs) {
                g.set_corner(v, f, k, i)?
            }
            Ok(())
        })
    });
    m.add_method("BatchSetFaceAttributes", |_, m, a: MultiValue| {
        let faces = ids(a.front(), MAX_ROWS)?;
        let data = table(a.get(1))?;
        same_len(data, faces.len())?;
        let mut mode = None;
        let mut rows = Vec::with_capacity(faces.len());
        for i in 1..=faces.len() {
            let row = ids(Some(&data.raw_get(i)?), 4)?;
            if row.len() < 3 {
                return Err(mismatch());
            }
            let k = uniform(&row, VERT, UV)?;
            if mode.replace(k).is_some_and(|old| old != k) {
                return Err(invalid());
            }
            rows.push(row);
        }
        m.write(|g, core| {
            for (f, row) in faces.into_iter().zip(rows) {
                if g.face(f)?.len as usize != row.len() {
                    return Err(mismatch());
                }
                g.set_face(core, f, mode.unwrap(), &row)?;
            }
            Ok(())
        })
    });
}
