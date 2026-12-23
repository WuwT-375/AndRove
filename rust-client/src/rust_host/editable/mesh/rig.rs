//! Bind-pose bones, per-vertex skinning influences and sparse facial poses.
//! These are mesh metadata, distinct from the live Bone instances in a rig.
use super::*;
use crate::rust_host::cframe::{self, CFrameValue};
const MAX_BONES: usize = 1024;
const MAX_POSES: usize = 4096;
const BONE_BYTES: usize = 688;
const POSE_BYTES: usize = 288;
const INFLUENCE_BYTES: usize = 96;

#[derive(Clone)]
struct Bone {
    name: String,
    parent: Id,
    bind: CFrameValue,
    virtual_: bool,
}
type Key = Vec<i32>;
type Pose = Vec<(Id, CFrameValue)>;
#[derive(Default, Clone)]
pub(super) struct Rig {
    bones: BTreeMap<Id, Bone>,
    weights: BTreeMap<Id, Vec<(Id, f32)>>,
    poses: BTreeMap<Key, Pose>,
    frames: usize,
}
fn frame(v: Option<&Value>) -> Result<CFrameValue> {
    if let Some(Value::UserData(ud)) = v {
        if let Ok(cf) = cframe::userdata_value(ud) {
            if cf
                .position
                .iter()
                .chain(cf.rotation.iter())
                .all(|n| n.is_finite())
            {
                return Ok(CFrameValue::new(cf.position, cf.rotation));
            }
        }
    }
    Err(err("Bone CFrame expected"))
}
fn parent(v: Option<&Value>) -> Result<Id> {
    if number(v)? == 0. {
        Ok(0)
    } else {
        id(v)
    }
}
fn key(lua: &Lua, v: Option<&Value>, corrective: bool) -> Result<Key> {
    let item = |v: Option<&Value>| enums::cast_enum_arg(lua, "FacsActionUnit", v, 1);
    if !corrective {
        return Ok(vec![item(v)?]);
    }
    let t = table(v)?;
    if !(2..=3).contains(&t.raw_len()) {
        return Err(err("Expected two or three corrective actions"));
    }
    let mut key = (1..=t.raw_len())
        .map(|i| item(Some(&t.raw_get(i)?)))
        .collect::<Result<Vec<_>>>()?;
    key.sort_unstable();
    if key.windows(2).any(|w| w[0] == w[1]) {
        return Err(err("Duplicate corrective action"));
    }
    Ok(key)
}
fn action(lua: &Lua, i: i32) -> Result<AnyUserData> {
    enums::enum_item_by_value(lua, "FacsActionUnit", i)?.ok_or_else(invalid)
}
impl Rig {
    pub(super) fn storage_bytes(&self) -> usize {
        use std::mem::size_of;
        self.bones.len() * size_of::<(Id, Bone)>()
            + self.bones.values().map(|b| b.name.capacity()).sum::<usize>()
            + self.weights.len() * size_of::<(Id, Vec<(Id, f32)>)>()
            + self.weights.values().map(Vec::capacity).sum::<usize>() * size_of::<(Id, f32)>()
            + self.poses.len() * size_of::<(Key, Pose)>()
            + self.poses.iter().map(|(key, pose)| {
                key.capacity() * size_of::<i32>() + pose.capacity() * size_of::<(Id, CFrameValue)>()
            }).sum::<usize>()
    }

    pub(super) fn has_bone(&self, id: Id) -> bool {
        self.bones.contains_key(&id)
    }
    pub(super) fn cost(&self) -> usize {
        self.bones.len() * BONE_BYTES
            + self.weights.len() * INFLUENCE_BYTES
            + self.frames * POSE_BYTES
    }
    pub(super) fn prune(&mut self, vertices: &BTreeMap<Id, Vertex>) {
        self.weights.retain(|id, _| vertices.contains_key(id));
    }
    fn bone(&self, i: Id) -> Result<&Bone> {
        self.bones.get(&i).ok_or_else(invalid)
    }
    fn bone_mut(&mut self, i: Id) -> Result<&mut Bone> {
        self.bones.get_mut(&i).ok_or_else(invalid)
    }
    fn named(&self, name: &str) -> Option<Id> {
        self.bones
            .iter()
            .find_map(|(&id, b)| (b.name == name).then_some(id))
    }
    fn check_name(&self, v: Option<&Value>, renaming: Option<Id>) -> Result<String> {
        let Some(Value::String(s)) = v else {
            return Err(err("Bone name expected"));
        };
        if s.as_bytes().len() > 400 {
            return Err(err("Bone name too long"));
        }
        let name = s.to_str()?.to_string();
        if !(1..=100).contains(&name.chars().count())
            || self.named(&name).is_some_and(|i| Some(i) != renaming)
        {
            return Err(err("Invalid or duplicate bone name"));
        }
        Ok(name)
    }
    fn check_parent(&self, child: Id, mut id: Id) -> Result<()> {
        while id != 0 {
            if id == child {
                return Err(err("Cannot create a circular bone hierarchy"));
            }
            id = self.bone(id)?.parent;
        }
        Ok(())
    }
    fn clear_pose_refs(&mut self, id: Id) {
        self.frames = 0;
        self.poses.retain(|_, p| {
            p.retain(|(i, _)| *i != id);
            self.frames += p.len();
            !p.is_empty()
        });
    }
    fn remove(&mut self, id: Id) -> Result<()> {
        let bone = self.bones.remove(&id).ok_or_else(invalid)?;
        for b in self.bones.values_mut() {
            if b.parent == id {
                b.parent = bone.parent
            }
        }
        self.weights.retain(|_, influences| {
            influences.retain(|(i, _)| *i != id);
            !influences.is_empty()
        });
        self.clear_pose_refs(id);
        Ok(())
    }
    fn virtual_bone(&self, i: Id) -> Result<()> {
        if self.bone(i)?.virtual_ {
            Ok(())
        } else {
            Err(err("Facial poses require virtual bones"))
        }
    }
}
impl Geometry {
    fn skin(&self, v: Id) -> Result<&[(Id, f32)]> {
        self.vertex(v)?;
        Ok(self.rig.weights.get(&v).map_or(&[], Vec::as_slice))
    }
    fn set_pose(&mut self, core: &Core, key: Key, pose: Pose) -> Result<()> {
        let old = self.rig.poses.get(&key).map_or(0, Vec::len);
        if !pose.is_empty() && old == 0 && self.rig.poses.len() >= MAX_POSES {
            return Err(err("Too many facial poses"));
        }
        if !core.reserve(self.cost() - old * POSE_BYTES + pose.len() * POSE_BYTES) {
            return Err(err("EditableMesh memory budget exceeded"));
        }
        self.rig.frames = self.rig.frames - old + pose.len();
        if pose.is_empty() {
            self.rig.poses.remove(&key);
        } else {
            self.rig.poses.insert(key, pose);
        }
        Ok(())
    }
}
pub(super) fn install<M: UserDataMethods<Mesh>>(m: &mut M) {
    m.add_method("AddBone", |_, m, t: Table| {
        m.write(|g, core| {
            if g.rig.bones.len() >= MAX_BONES {
                return Err(err("Bone budget exceeded"));
            }
            g.room(core, BONE_BYTES, 1)?;
            let name = g.rig.check_name(Some(&t.raw_get("Name")?), None)?;
            let parent = match t.raw_get("ParentId")? {
                Value::Nil => 0,
                v => parent(Some(&v))?,
            };
            g.rig.check_parent(0, parent)?;
            let bind = match t.raw_get("CFrame")? {
                Value::Nil => CFrameValue::new([0.; 3], [1., 0., 0., 0., 1., 0., 0., 0., 1.]),
                v => frame(Some(&v))?,
            };
            let virtual_ = match t.raw_get("Virtual")? {
                Value::Nil => false,
                Value::Boolean(b) => b,
                _ => return Err(err("Virtual must be boolean")),
            };
            let i = g.allocate(BONE);
            g.rig.bones.insert(
                i,
                Bone {
                    name,
                    parent,
                    bind,
                    virtual_,
                },
            );
            Ok(i)
        })
    });
    m.add_method("GetBones", |_, m, ()| {
        m.read(|g| Ok(g.rig.bones.keys().copied().collect::<Vec<_>>()))
    });
    m.add_method("GetBoneByName", |_, m, name: String| {
        m.read(|g| g.rig.named(&name).ok_or_else(invalid))
    });
    m.add_method("GetBoneName", |_, m, v: Value| {
        m.read(|g| Ok(g.rig.bone(id(Some(&v))?)?.name.clone()))
    });
    m.add_method("GetBoneParent", |_, m, v: Value| {
        m.read(|g| Ok(g.rig.bone(id(Some(&v))?)?.parent))
    });
    m.add_method("GetBoneIsVirtual", |_, m, v: Value| {
        m.read(|g| Ok(g.rig.bone(id(Some(&v))?)?.virtual_))
    });
    m.add_method("GetBoneCFrame", |lua, m, v: Value| {
        m.read(|g| cframe::new_userdata(lua, g.rig.bone(id(Some(&v))?)?.bind.clone()))
    });
    m.add_method("SetBoneCFrame", |_, m, a: MultiValue| {
        m.write(|g, _| {
            g.rig.bone_mut(id(a.front())?)?.bind = frame(a.get(1))?;
            Ok(())
        })
    });
    m.add_method("SetBoneName", |_, m, a: MultiValue| {
        m.write(|g, _| {
            let i = id(a.front())?;
            let name = g.rig.check_name(a.get(1), Some(i))?;
            g.rig.bone_mut(i)?.name = name;
            Ok(())
        })
    });
    m.add_method("SetBoneIsVirtual", |_, m, a: MultiValue| {
        m.write(|g, _| {
            let i = id(a.front())?;
            let Some(Value::Boolean(b)) = a.get(1) else {
                return Err(err("Expected boolean"));
            };
            g.rig.bone_mut(i)?.virtual_ = *b;
            if !*b {
                g.rig.clear_pose_refs(i)
            }
            Ok(())
        })
    });
    m.add_method("SetBoneParent", |_, m, a: MultiValue| {
        m.write(|g, _| {
            let i = id(a.front())?;
            let p = parent(a.get(1))?;
            g.rig.check_parent(i, p)?;
            g.rig.bone_mut(i)?.parent = p;
            Ok(())
        })
    });
    m.add_method("RemoveBone", |_, m, v: Value| {
        m.write(|g, _| {
            g.flexible()?;
            g.rig.remove(id(Some(&v))?)
        })
    });
    m.add_method("GetVertexBones", |_, m, v: Value| {
        m.read(|g| {
            Ok(g.skin(id(Some(&v))?)?
                .iter()
                .map(|p| p.0)
                .collect::<Vec<_>>())
        })
    });
    m.add_method("GetVertexBoneWeights", |_, m, v: Value| {
        m.read(|g| {
            Ok(g.skin(id(Some(&v))?)?
                .iter()
                .map(|p| p.1)
                .collect::<Vec<_>>())
        })
    });
    m.add_method("SetVertexBones", |_, m, a: MultiValue| {
        m.write(|g, core| {
            let v = id(a.front())?;
            let bones = ids(a.get(1), 4)?;
            g.vertex(v)?;
            for (i, &b) in bones.iter().enumerate() {
                g.rig.bone(b)?;
                if bones[..i].contains(&b) {
                    return Err(err("Duplicate vertex bone"));
                }
            }
            if !bones.is_empty()
                && !g.rig.weights.contains_key(&v)
                && !core.reserve(g.cost() + INFLUENCE_BYTES)
            {
                return Err(err("Too many vertex influences"));
            }
            if bones.is_empty() {
                g.rig.weights.remove(&v);
            } else {
                let n = bones.len() as f32;
                g.rig
                    .weights
                    .insert(v, bones.into_iter().map(|i| (i, 1. / n)).collect());
            }
            Ok(())
        })
    });
    m.add_method("SetVertexBoneWeights", |_, m, a: MultiValue| {
        m.write(|g, _| {
            let v = id(a.front())?;
            let t = table(a.get(1))?;
            if t.raw_len() != g.skin(v)?.len() {
                return Err(mismatch());
            }
            let mut weights = [0.; 4];
            for i in 1..=t.raw_len() {
                let w = number(Some(&t.raw_get(i)?))?;
                if !(0.0..=1.).contains(&w) {
                    return Err(err("Invalid vertex weight"));
                }
                weights[i - 1] = w as f32;
            }
            if let Some(row) = g.rig.weights.get_mut(&v) {
                for (p, w) in row.iter_mut().zip(weights) {
                    p.1 = w
                }
            }
            Ok(())
        })
    });
    m.add_method("GetFacsPoses", |lua, m, ()| {
        m.read(|g| {
            g.rig
                .poses
                .keys()
                .filter(|k| k.len() == 1)
                .map(|k| action(lua, k[0]))
                .collect::<Result<Vec<_>>>()
        })
    });
    m.add_method("GetFacsCorrectivePoses", |lua, m, ()| {
        m.read(|g| {
            g.rig
                .poses
                .keys()
                .filter(|k| k.len() > 1)
                .map(|k| {
                    k.iter()
                        .map(|&i| action(lua, i))
                        .collect::<Result<Vec<_>>>()
                })
                .collect::<Result<Vec<_>>>()
        })
    });
    m.add_method("SetFacsBonePose", |lua, m, a: MultiValue| {
        let k = key(lua, a.front(), false)?;
        let i = id(a.get(1))?;
        let cf = frame(a.get(2))?;
        m.write(|g, core| {
            g.rig.virtual_bone(i)?;
            if let Some(existing) = g
                .rig
                .poses
                .get_mut(&k)
                .and_then(|p| p.iter_mut().find(|(bone, _)| *bone == i))
            {
                existing.1 = cf;
                return Ok(());
            }
            let mut p = g.rig.poses.get(&k).cloned().unwrap_or_default();
            p.push((i, cf));
            g.set_pose(core, k, p)
        })
    });
    for (get, set, corrective) in [
        ("GetFacsPose", "SetFacsPose", false),
        ("GetFacsCorrectivePose", "SetFacsCorrectivePose", true),
    ] {
        m.add_method(get, move |lua, m, a: Value| {
            let k = key(lua, Some(&a), corrective)?;
            m.read(|g| {
                let p = g.rig.poses.get(&k).map_or(&[][..], Vec::as_slice);
                let ids = p.iter().map(|(i, _)| *i).collect::<Vec<_>>();
                let frames = p
                    .iter()
                    .map(|(_, cf)| cframe::new_userdata(lua, cf.clone()))
                    .collect::<Result<Vec<_>>>()?;
                Ok((ids, frames))
            })
        });
        m.add_method(set, move |lua, m, a: MultiValue| {
            let k = key(lua, a.front(), corrective)?;
            let bones = ids(a.get(1), MAX_BONES)?;
            let frames = table(a.get(2))?;
            if frames.raw_len() != bones.len() {
                return Err(mismatch());
            }
            m.write(|g, core| {
                let mut pose = Pose::with_capacity(bones.len());
                let mut seen = BTreeSet::new();
                for (i, b) in bones.into_iter().enumerate() {
                    g.rig.virtual_bone(b)?;
                    if !seen.insert(b) {
                        return Err(err("Duplicate bone in pose"));
                    }
                    pose.push((b, frame(Some(&frames.raw_get(i + 1)?))?));
                }
                g.set_pose(core, k, pose)
            })
        });
    }
}
