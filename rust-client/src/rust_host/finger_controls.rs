//! The public hand controls. Only a hand that has been posed needs state.
//! Rotation limits and the one-based index order follow DigitsRigDescription.
use super::{err, world, HashMap, Lua, MultiValue, Value, WorldRef};
use crate::rust_host::{
    cframe::{self, CFrameValue as Frame},
    movement::{self, compose as mul, inverse as inv},
};
use mlua::{Result, Vector};
use std::f64::consts::PI;
type Vec3 = [f64; 3];
const MAP: [&str; 5] = ["Thumb", "Index", "Middle", "Ring", "Pinky"];
const LIMIT: f64 = 50. * PI / 180.;
const OPEN: Vec3 = [1., 0., 0.];
type Hand = [Vec3; 5];
#[derive(Default, Clone)]
pub(in crate::rust_host) struct State(Option<Box<HashMap<String, Hand>>>);
impl State {
    pub(in crate::rust_host) fn copy(&mut self, ids: &HashMap<String, String>) {
        let Some(m) = self.0.as_mut() else { return };
        for (old, new) in ids {
            if let Some(v) = m.get(old).copied() {
                m.insert(new.clone(), v);
            }
        }
    }
    pub(in crate::rust_host) fn remove(&mut self, id: &str) {
        if let Some(m) = self.0.as_mut() {
            m.remove(id);
            if m.is_empty() {
                self.0 = None;
            }
        }
    }
    fn get(&self, id: &str, n: usize) -> Vec3 {
        self.0
            .as_ref()
            .and_then(|m| m.get(id))
            .map_or(OPEN, |v| v[n])
    }
    fn set(&mut self, id: &str, n: usize, v: Vec3) {
        if self.get(id, n) == v {
            return;
        }
        let hand = self
            .0
            .get_or_insert_with(Default::default)
            .entry(id.into())
            .or_insert([OPEN; 5]);
        hand[n] = v;
        if *hand == [OPEN; 5] {
            self.remove(id)
        }
    }
}
fn index(a: &MultiValue) -> Result<usize> {
    let n = match a.front() {
        Some(Value::Integer(n)) => *n as f64,
        Some(Value::Number(n)) => *n,
        _ => 0.,
    };
    if !(1.0..=5.0).contains(&n) || n.fract() != 0.0 {
        return Err(err("finger index must be an integer between 1 and 5"));
    }
    Ok(n as usize - 1)
}
fn input(a: &MultiValue) -> Result<Vec3> {
    let Some(Value::Vector(v)) = a.get(1) else {
        return Err(err("expected a Vector3 as argument 2"));
    };
    let vec = [v.x(), v.y(), v.z()].map(f64::from);
    if !vec.iter().all(|x| x.is_finite()) {
        return Err(err("expected a finite Vector3"));
    }
    Ok(vec)
}
fn send(v: Vec3) -> Result<MultiValue> {
    let [x, y, z] = v.map(|x| x as f32);
    Ok(MultiValue::from_vec(vec![Value::Vector(Vector::new(
        x, y, z,
    ))]))
}
fn frame(ctx: &WorldRef, id: &str, key: &str) -> Option<Frame> {
    let f = movement::cframe_from_json_lenient(&world::get_property(ctx, id, key).ok()?).ok()?;
    (f.rotation_known
        && f.position
            .into_iter()
            .chain(f.rotation)
            .all(|c| c.is_finite() && c.abs() < 1e8))
    .then_some(f)
}
fn reference(ctx: &WorldRef, id: &str, key: &str) -> Option<String> {
    let name = world::ref_id(&world::get_property(ctx, id, key).ok()?)?;
    ctx.borrow().nodes.is_live(&name).then_some(name)
}
fn identity() -> Frame {
    Frame::new([0.; 3], [1., 0., 0., 0., 1., 0., 0., 0., 1.])
}
fn length(p: Vec3) -> f64 {
    p[0].hypot(p[1]).hypot(p[2])
}

fn cross([x, y, z]: Vec3, [a, b, c]: Vec3) -> Vec3 {
    [y * c - z * b, z * a - x * c, x * b - y * a]
}
fn dot(a: Vec3, b: Vec3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn unit(v: Vec3, fallback: Vec3) -> Vec3 {
    let m = length(v);
    if m > 1e-7 {
        v.map(|x| x / m)
    } else {
        fallback
    }
}
fn mat(r: &Frame, v: Vec3) -> Vec3 {
    std::array::from_fn(|i| {
        r.rotation[i * 3] * v[0] + r.rotation[i * 3 + 1] * v[1] + r.rotation[i * 3 + 2] * v[2]
    })
}
fn axis(v: Vec3, angle: f64) -> Frame {
    let (s, c) = (angle * 0.5).sin_cos();
    Frame::new(
        [0.; 3],
        cframe::quat_matrix([v[0] * s, v[1] * s, v[2] * s, c]),
    )
}

// Both ends must be in part space: successive joints share the part,
// but their sockets can be on different animated bones within it.
fn socket(ctx: &WorldRef, joint: &str, key: &str) -> Option<Frame> {
    let mut offset = identity();
    let attachment = reference(ctx, joint, key)?;
    super::animation_poses::socket_endpoint(ctx, attachment, false, |node, bone| {
        let mut local = frame(ctx, node, "CFrame")?;
        if bone {
            local = mul(&local, &frame(ctx, node, "Transform")?);
        }
        offset = mul(&local, &offset);
        Some(())
    })?;
    Some(offset)
}

struct Joint {
    id: String,
    /// Base of this segment in its parent, and socket in its child.
    sockets: Option<(Frame, Frame)>,
    adjustment: Option<Frame>,
}
impl Joint {
    fn read(ctx: &WorldRef, rig: &str, key: &str) -> Option<Self> {
        let id = reference(ctx, rig, key)?;
        let sockets = match ctx.borrow().nodes.class_name(&id)? {
            "Bone" => frame(ctx, &id, "CFrame").map(|v| (v, identity())),
            "Motor6D" => frame(ctx, &id, "C0").zip(frame(ctx, &id, "C1")),
            "AnimationConstraint" => socket(ctx, &id, "Attachment0")
                .zip(socket(ctx, &id, "Attachment1")),
            _ => return None,
        };
        let mut adjustment = frame(ctx, rig, &format!("{key}TposeAdjustment"));
        if let Some(f) = &mut adjustment {
            f.position = [0.; 3];
        }
        Some(Self {
            id,
            sockets,
            adjustment,
        })
    }
    fn base(&self, ctx: &WorldRef) -> Option<Frame> {
        let root = if world::is_a(ctx, &self.id, "Bone") {
            ctx.borrow().nodes.live_parent(&self.id)?
        } else {
            reference(ctx, &self.id, "Part0")?
        };
        let cf = if world::is_a(ctx, &root, "Attachment") {
            movement::animated_frame(ctx, &root, |id| frame(ctx, id, "Transform"))?
        } else {
            movement::spatial_frame(ctx, &root)?
        };
        Some(mul(&cf, &self.sockets.as_ref()?.0))
    }
    fn to_next(&self, next: &Self) -> Option<Frame> {
        Some(mul(
            &inv(&self.sockets.as_ref()?.1),
            &next.sockets.as_ref()?.0,
        ))
    }
}

struct Digit {
    joints: [Option<Joint>; 3],
    directions: [Frame; 3],
    links: Vec3,
    forward: Vec3,
    bend: Vec3,
    side: Vec3,
}
impl Digit {
    fn read(ctx: &WorldRef, rig: &str, n: usize) -> Self {
        let joints: [Option<Joint>; 3] =
            std::array::from_fn(|i| Joint::read(ctx, rig, &format!("{}{}", MAP[n], i + 1)));
        let segment = |i: usize| joints[i].as_ref()?.to_next(joints[i + 1].as_ref()?);
        let first = segment(0).unwrap_or_else(identity);
        let second = segment(1).unwrap_or_else(identity);
        let first_len = length(first.position);
        let second_len = length(second.position);
        let a = if first_len > 1e-6 {
            first_len
        } else {
            second_len.max(1.)
        };
        let b = if second_len > 1e-6 {
            second_len
        } else {
            a * 0.8
        };
        let size = world::get_property(ctx, rig, &format!("{}Size", MAP[n]))
            .ok()
            .and_then(|x| x.as_f64())
            .filter(|v| v.is_finite() && *v > 0. && *v < 1e6);
        // A third joint has no child socket on most rigs. Use the end
        // marker when provided; otherwise use the preceding link as scale.
        let terminal = joints[2].as_ref().and_then(|j| {
            let socket = &j.sockets.as_ref()?.1;
            if world::is_a(ctx, &j.id, "Bone") {
                let child = world::children(ctx, &j.id)
                    .into_iter()
                    .find(|c| world::is_a(ctx, c, "Attachment"))?;
                Some(length(frame(ctx, &child, "CFrame")?.position))
            } else {
                Some(2. * length(socket.position))
            }
        });
        let c = terminal
            .filter(|v| *v > 1e-6)
            .or_else(|| size.map(|v| v - a - b).filter(|v| *v > 1e-6))
            .unwrap_or(b * 0.8);
        let forward = unit(
            first.position,
            unit(mat(&first, second.position), [0., -1., 0.]),
        );
        let adjustment = joints[0]
            .as_ref()
            .and_then(|j| j.adjustment.clone())
            .unwrap_or_else(identity);
        let normal = mat(&adjustment, [0., 0., -1.]);
        let backup = if forward[1].abs() < 0.9 {
            [0., 1., 0.]
        } else {
            [1., 0., 0.]
        };
        let side = unit(
            cross(forward, normal),
            unit(cross(forward, backup), [1., 0., 0.]),
        );
        let bend = cross(side, forward);
        let directions = [identity(), first.clone(), mul(&first, &second)];
        Self {
            joints,
            directions,
            links: [a, b, c],
            forward,
            bend,
            side,
        }
    }

    fn curls(&self, x: f64) -> Vec3 {
        if x >= 1. {
            return [0.; 3];
        }
        let [a, b, c] = self.links;
        let span = a + b + c;
        // Four sides of a cyclic quadrilateral: three phalanges and
        // the distance from the knuckle to the tip. Ptolemy gives the
        // product of its two diagonals; the cosine law gives the bends.
        let shortest = (2. * a.max(b).max(c) - span).max(0.12 * span);
        let d = shortest + (span - shortest) * x;
        let product = a * c + b * d;
        let ratio = (a * d + b * c) / (a * b + c * d);
        let bend = |a: f64, b: f64, diag2: f64| {
            ((diag2 - a * a - b * b) / (2. * a * b))
                .clamp(-1., 1.)
                .acos()
        };
        let middle = bend(a, b, product * ratio);
        let end = bend(b, c, product / ratio);
        [middle * 0.5, middle, end]
    }

    fn aim(&self, ctx: &WorldRef, point: Vec3) -> Option<Vec3> {
        let base = self.joints[0].as_ref()?.base(ctx)?;
        let delta = std::array::from_fn(|i| point[i] - base.position[i]);
        let target = mat(&inv(&base), delta);
        let distance = length(target);
        let [a, b, c] = self.links;
        let span = a + b + c;
        let shortest = (2. * a.max(b).max(c) - span).max(0.12 * span);
        // A world-space Vector3 target is rounded to f32. Near full
        // extension acos magnifies even a one-ulp shortfall into a curl.
        let precision = point.into_iter().chain(base.position)
            .map(f64::abs).fold(span, f64::max) * f32::EPSILON as f64;
        let x = if span - distance <= precision.min(span * 1e-5) {
            1.
        } else {
            ((distance - shortest) / (span - shortest)).clamp(0., 1.)
        };
        if distance < 1e-7 {
            return Some([0.; 3]);
        }
        // Solve twist and splay from the direction of the bent chain.
        // Refine the two bounded angles on the measured span. Never walk
        // the world from a solver iteration.
        let [u, v, w] = self.curls(x);
        let f = a * u.cos() + b * (u + v).cos() + c * (u + v + w).cos();
        let g = a * u.sin() + b * (u + v).sin() + c * (u + v + w).sin();
        let ahead = dot(target, self.forward);
        let lateral = dot(target, self.side);
        let normal = dot(target, self.bend);
        let mut z = if g.abs() < 1e-7 {
            0.
        } else {
            (-lateral).atan2(normal).clamp(-LIMIT, LIMIT)
        };
        let mut y = 0.;
        // Project exactly onto the lateral plane, then onto the twist
        // plane. Alternating four times covers ordinary finger ranges.
        for _ in 0..4 {
            let s = -g * z.sin();
            y = (lateral * f - ahead * s)
                .atan2(ahead * f + lateral * s)
                .clamp(-LIMIT, LIMIT);
            if g.abs() > 1e-7 {
                z = (ahead * y.sin() - lateral * y.cos())
                    .atan2(normal)
                    .clamp(-LIMIT, LIMIT);
            }
        }
        Some([x, y / LIMIT, z / LIMIT])
    }
    fn pose(&self, lua: &Lua, ctx: &WorldRef, rig: &str, control: Vec3) -> Result<()> {
        let [x, y, z] = control;
        let curls = self.curls(x);
        let yaw = axis(self.bend, -y * LIMIT);
        let twist = axis(self.forward, -z * LIMIT);
        let mut targets = Vec::with_capacity(3);
        for (i, joint) in self.joints.iter().enumerate() {
            let Some(joint) = joint else { continue };
            let local_axis = mat(&inv(&self.directions[i]), self.side);
            let curl = axis(unit(local_axis, self.side), curls[i]);
            let mut pose = if i == 0 {
                mul(&mul(&yaw, &twist), &curl)
            } else {
                curl
            };
            if i > 0 {
                if let Some(adj) = &joint.adjustment {
                    pose = mul(&mul(adj, &pose), &inv(adj));
                }
            }
            targets.push((joint.id.clone(), pose.to_f32()));
        }
        if !targets.is_empty() {
            movement::apply_animation_poses(lua, ctx, &targets, &[rig.into()])?;
        }
        Ok(())
    }
}

fn assign(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue, tip: bool) -> Result<MultiValue> {
    let n = index(&args)?;
    let value = input(&args)?;
    let digit = Digit::read(ctx, id, n);
    let [x, y, z] = if tip {
        let Some(control) = digit.aim(ctx, value) else {
            return Ok(MultiValue::new());
        };
        control
    } else {
        value
    };
    let control = [x.clamp(0., 1.), y.clamp(-1., 1.), z.clamp(-1., 1.)];
    digit.pose(lua, ctx, id, control)?;
    let mut world = ctx.borrow_mut();
    if world.nodes.is_live(id) {
        world.fingers.set(id, n, control);
    }
    Ok(MultiValue::new())
}
pub(super) fn install(ctx: &WorldRef) {
    const C: &str = "DigitsRigDescription";
    world::register_method(ctx, C, "GetFingerControl", |_, ctx, id, a| {
        send(ctx.borrow().fingers.get(id, index(&a)?))
    });
    // GetFingerTip currently returns zero according to the public API;
    // SetFingerTip is a solver input, not a backing field for this getter.
    world::register_method(ctx, C, "GetFingerTip", |_, _, _, a| {
        index(&a)?;
        send([0.; 3])
    });
    world::register_method(ctx, C, "SetFingerControl", |l, c, id, a| {
        assign(l, c, id, a, false)
    });
    world::register_method(ctx, C, "SetFingerTip", |l, c, id, a| {
        assign(l, c, id, a, true)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_host::editable_tests::setup;
    #[test]
    fn finger_controls_are_clamped_isolated_and_cloned() -> Result<()> {
        let (lua, ctx) = setup()?;
        lua.load(
            r#"
            local d=Instance.new("DigitsRigDescription")
            assert(not pcall(d.GetFingerControl,d,0))
            assert(not pcall(d.SetFingerControl,d,6,Vector3.zero))
            assert(not pcall(d.SetFingerControl,d,3,Vector3.new(0,0/0,1)))
            assert(not pcall(d.SetFingerTip,d,3,Vector2.zero))
            for i=1,5 do
                d:SetFingerControl(i,Vector3.new(i/4,1-i,2))
            end
            assert(d:GetFingerControl(1)==Vector3.new(.25,0,1))
            assert(d:GetFingerControl(5)==Vector3.new(1,-1,1))
            local copy=d:Clone()
            d:SetFingerControl(2,Vector3.new(-1,3,-2))
            assert(d:GetFingerControl(2)==Vector3.new(0,1,-1))
            assert(copy:GetFingerControl(2)==Vector3.new(.5,-1,1))
            copy:Destroy();d:Destroy()
        "#,
        )
        .exec()?;
        assert!(ctx.borrow().fingers.0.is_none());
        Ok(())
    }

    const BONES: &str = r#"
        d=Instance.new("DigitsRigDescription")
        hand=Instance.new("Part",workspace)
        hand.Anchored=true
        hand.CFrame=CFrame.new(12,8,1)*CFrame.Angles(0,.7,.3)
        local parent=hand
        for i=1,3 do
            local bone=Instance.new("Bone",parent)
            bone.CFrame=CFrame.new(i==1 and 0 or i==2 and 1.25 or 1,0,0)
            d["Index"..i]=bone
            parent=bone
        end
        tip=Instance.new("Attachment",d.Index3)
        tip.CFrame=CFrame.new(.75,0,0)
    "#;

    #[test]
    fn finger_bends_preserve_span_reopen_and_follow_world_targets() -> Result<()> {
        let (lua, _ctx) = setup()?;
        lua.load(BONES).exec()?;
        lua.load(
            r#"
            function point()
                return (d.Index3.TransformedWorldCFrame*tip.CFrame).Position
            end
            local initial=point()
            assert(math.abs((initial-hand.Position).Magnitude-3)<1e-4)
            d:SetFingerControl(2,Vector3.new(.5,0,0))
            assert(d.Index1.Transform~=CFrame.identity)
            assert(d.Index2.Transform~=CFrame.identity and d.Index3.Transform~=CFrame.identity)
            local bent=point()
            assert(math.abs((bent-hand.Position).Magnitude-1.68)<.001,tostring(bent))
            d:SetFingerControl(2,Vector3.xAxis)
            assert((point()-initial).Magnitude<1e-4)
            local target=hand.CFrame:PointToWorldSpace(Vector3.new(math.sqrt(8),1,0))
            d:SetFingerTip(2,target)
            assert((point()-target).Magnitude<.002,tostring(point()).." vs "..tostring(target))
            assert(d:GetFingerTip(2)==Vector3.zero)
            d:SetFingerTip(2,bent)
            assert((point()-bent).Magnitude<.003)
        "#,
        )
        .exec()
    }
    #[test]
    fn constraint_fingertip_follows_animated_knuckle_and_nested_sockets() -> Result<()> {
        let (lua, ctx) = setup()?;
        lua.load(r#"
            d=Instance.new("DigitsRigDescription")
            hand=Instance.new("Part",workspace)
            hand.Anchored=true
            hand.CFrame=CFrame.new(12,8,1)*CFrame.Angles(0,.7,.3)
            palm=Instance.new("Bone",hand)
            palm.CFrame=CFrame.new(0,.5,0)
            palm.Transform=CFrame.Angles(0,0,.4)
            local parent=palm
            for i=1,3 do
                local part=Instance.new("Part",workspace)
                local j=Instance.new("AnimationConstraint",part)
                j.IsKinematic=true
                local outer=Instance.new("Attachment",parent)
                outer.Position=Vector3.xAxis*(i==1 and .25 or .5)
                j.Attachment0=Instance.new("Attachment",outer)
                local inner=Instance.new("Attachment",part)
                inner.Position=-Vector3.xAxis*.5
                j.Attachment1=Instance.new("Attachment",inner)
                d["Index"..i]=j
                parent=part
            end
            last=parent
            function reach()
                local base=palm.TransformedWorldCFrame*CFrame.new(.25,0,0)
                goal=base:PointToWorldSpace(Vector3.new(math.sqrt(8),1,0))
                d:SetFingerTip(2,goal)
                assert(d:GetFingerControl(2).X==1)
            end
            reach()
        "#).exec()?;
        for _ in 0..2 {
            movement::flush_joint_poses(&lua, &ctx)?;
            lua.load(r#"
                local point=last.CFrame:PointToWorldSpace(Vector3.xAxis*.5)
                assert((point-goal).Magnitude<.002,tostring(point).." vs "..tostring(goal))
                palm.Transform=CFrame.Angles(.2,0,-.5)
                reach()
            "#).exec()?;
        }
        Ok(())
    }

    #[test]
    fn mapped_motors_and_animation_constraints_drive_their_transforms() -> Result<()> {
        let (lua, _ctx) = setup()?;
        lua.load(
            r#"
            local d=Instance.new("DigitsRigDescription")
            d.Pinky1=Instance.new("Motor6D",d)
            d.Pinky2=Instance.new("AnimationConstraint",d)
            d.Pinky3=Instance.new("Motor6D",d)
            d:SetFingerControl(5,Vector3.new(0,.25,.5))
            assert(d.Pinky1.Transform~=CFrame.identity)
            assert(d.Pinky2.Transform~=CFrame.identity)
            assert(d.Pinky3.Transform~=CFrame.identity)
            d:SetFingerControl(5,Vector3.xAxis)
            assert(d.Pinky2.Transform==CFrame.identity)
        "#,
        )
        .exec()
    }
}
