//! Scaling during BuildRigFromAttachments. OriginalSize and OriginalPosition
//! belong to the character, so a clone or a received rig keeps its baseline.
use super::super::{pivots::attachments, read_part_size};
use super::{
    cframe_from_json_lenient, child, encode_frame, err, json, put, world, Json, Lua, Map, Part,
    Result, WorldRef,
};
use std::collections::HashMap;
type Vec3 = [f64; 3];

fn number(ctx: &WorldRef, h: &str, name: &str, default: f64) -> Result<f64> {
    let Some(id) = child(ctx, h, name).filter(|id| world::is_a(ctx, id, "NumberValue")) else {
        return Ok(default);
    };
    world::get_property(ctx, &id, "Value")?
        .as_f64()
        .filter(|n| n.is_finite())
        .ok_or_else(|| err(format!("invalid {name}")))
}

pub(super) fn ready(ctx: &WorldRef, h: &str) -> bool {
    Scales::read(ctx, h).is_ok()
}

struct Scales {
    body: Vec3,
    head: f64,
    shape: f64,
    proportion: f64,
}
impl Scales {
    fn read(ctx: &WorldRef, h: &str) -> Result<Self> {
        let read = |name| {
            number(ctx, h, name, 1.).and_then(|v| {
                if v > 0. {
                    Ok(v)
                } else {
                    Err(err(format!("invalid {name}")))
                }
            })
        };
        Ok(Self {
            body: [
                read("BodyWidthScale")?,
                read("BodyHeightScale")?,
                read("BodyDepthScale")?,
            ],
            head: read("HeadScale")?,
            shape: number(ctx, h, "BodyTypeScale", 0.)?.clamp(0., 1.),
            proportion: number(ctx, h, "BodyProportionScale", 0.)?.clamp(0., 1.),
        })
    }

    fn factor(&self, ctx: &WorldRef, part: &Part) -> Option<Vec3> {
        // Approximate dimension ratios, symmetric for left/right limbs.
        // https://devforum.roblox.com/t/rthro-scaling-specification/199611
        // Columns: classic->normal, classic->slender, normal->classic, slender->classic.
        let (normal, slender, from_normal, from_slender) = match part.name.as_str() {
            "Head" => ([0.942; 3], [0.89629, 0.942, 0.89629], [1.6; 3], [1.6; 3]),
            "UpperTorso" => (
                [1.033, 1.309, 1.14],
                [0.90535, 1.20423, 1.01333],
                [1.014, 0.814, 0.924],
                [1.15697, 0.88482, 1.0395],
            ),
            "LowerTorso" => (
                [1.033, 1.309, 1.14],
                [0.98569, 1.00460, 1.01333],
                [1.014, 0.814, 0.924],
                [1.06267, 1.06064, 1.0395],
            ),
            "LeftUpperArm" | "LeftLowerArm" | "RightUpperArm" | "RightLowerArm" => (
                [1.129, 1.342, 1.132],
                [1.00356, 1.20792, 1.00622],
                [1.121, 0.681, 0.968],
                [1.26113, 0.75659, 1.089],
            ),
            "LeftHand" | "RightHand" => (
                [1.066, 1.174, 1.231],
                [0.94756, 1.174, 1.09422],
                [1.39, 0.967, 1.201],
                [1.56375, 0.967, 1.35113],
            ),
            "LeftUpperLeg" | "RightUpperLeg" => (
                [1.023, 1.506, 1.023],
                [0.97615, 1.40093, 0.90933],
                [0.978, 0.814, 1.056],
                [1.02494, 0.87505, 1.188],
            ),
            "LeftLowerLeg" | "RightLowerLeg" => (
                [1.023, 1.506, 1.023],
                [0.97615, 1.30052, 0.90933],
                [0.978, 0.814, 1.056],
                [1.02494, 0.94261, 1.188],
            ),
            "LeftFoot" | "RightFoot" => (
                [1.079, 1.267, 1.129],
                [1.02958, 1.13327, 1.00356],
                [1.404, 0.953, 0.931],
                [1.47139, 1.06545, 1.04737],
            ),
            "HumanoidRootPart" => return Some(self.body),
            _ => return None,
        };
        let base = if part.name == "Head" {
            [self.head; 3]
        } else {
            self.body
        };
        let source = child(ctx, &part.id, "AvatarPartScaleType")
            .and_then(|id| world::get_property(ctx, &id, "Value").ok());
        Some(std::array::from_fn(|i| {
            let (classic, n, s) = match source.as_ref().and_then(Json::as_str) {
                Some("ProportionsNormal") => (from_normal[i], 1., slender[i] / normal[i]),
                Some("ProportionsSlender") => (from_slender[i], normal[i] / slender[i], 1.),
                _ => (1., normal[i], slender[i]),
            };
            let shape = n + (s - n) * self.proportion;
            base[i] * (classic + (shape - classic) * self.shape)
        }))
    }
}

#[derive(Default)]
pub(super) struct Plan {
    originals: Vec<(String, &'static str, Vec3)>,
    sizes: Vec<(String, Vec3)>,
    pub(super) leg_delta: f64,
}

impl Plan {
    fn scaled(
        &mut self,
        ctx: &WorldRef,
        id: &str,
        name: &'static str,
        current: Vec3,
        factor: Vec3,
    ) -> Result<Vec3> {
        let baseline = match child(ctx, id, name) {
            Some(value) if world::is_a(ctx, &value, "Vector3Value") => {
                attachments::vector_json(&world::get_property(ctx, &value, "Value")?)?
            }
            Some(_) => return Err(err(format!("{name} must be a Vector3Value"))),
            None => {
                self.originals.push((id.into(), name, current));
                current
            }
        };
        let scaled: Vec3 = std::array::from_fn(|i| (baseline[i] * factor[i]) as f32 as f64);
        if scaled
            .iter()
            .any(|n| !n.is_finite() || name == "OriginalSize" && *n <= 0.)
        {
            return Err(err("Invalid avatar scale"));
        }
        Ok(scaled)
    }

    pub(super) fn prepare(
        ctx: &WorldRef,
        h: &str,
        parts: &mut [Part],
        members: impl Iterator<Item = usize>,
        writes: &mut Vec<world::PoseWrite>,
    ) -> Result<Self> {
        let mut plan = Self::default();
        if world::get_property(ctx, h, "AutomaticScalingEnabled").ok() == Some(Json::Bool(false)) {
            return Ok(plan);
        }
        let scales = Scales::read(ctx, h)?;
        // Use the same leg as avatar.luau, but retain any authored height offset.
        // Only members connected to the root participate in automatic scaling.
        let mut leg = [None; 3];
        for i in members {
            let part = &mut parts[i];
            let Some(factor) = scales.factor(ctx, part) else {
                continue;
            };
            let old = read_part_size(ctx, &part.id)?;
            let size = plan.scaled(ctx, &part.id, "OriginalSize", old, factor)?;
            match part.name.as_str() {
                "LeftUpperLeg" => leg[0] = Some(size[1] - old[1]),
                "LeftLowerLeg" => leg[1] = Some(size[1] - old[1]),
                "LeftFoot" => leg[2] = Some(size[1] - old[1]),
                _ => {}
            }
            if size != old {
                plan.sizes.push((part.id.clone(), size));
            }
            let mut moved = HashMap::new();
            for att in world::children(ctx, &part.id) {
                if ctx.borrow().nodes.class_name(&att) != Some("Attachment") {
                    continue;
                }
                let mut frame =
                    cframe_from_json_lenient(&world::get_property(ctx, &att, "CFrame")?)?;
                let pos = plan.scaled(ctx, &att, "OriginalPosition", frame.position, factor)?;
                if pos != frame.position {
                    moved.insert(att.clone(), (frame.position, pos));
                    frame.position = pos;
                    let fields = attachments::local_fields(&encode_frame(&frame))?;
                    writes.push(world::PoseWrite { id: att, fields });
                }
            }
            // The pose batch has not been published yet. Scaling translates a
            // mount in part space without changing its children's local frames.
            for socket in &mut part.sockets {
                let mount = socket.mount.as_ref().unwrap_or(&socket.id);
                if let Some(&(old, new)) = moved.get(mount) {
                    socket.frame.position = if socket.mount.is_some() {
                        std::array::from_fn(|i| socket.frame.position[i] + (new[i] - old[i]))
                    } else {
                        new
                    };
                }
            }
        }
        if let [Some(upper), Some(lower), Some(foot)] = leg {
            plan.leg_delta = upper + lower + foot;
        }
        Ok(plan)
    }

    pub(super) fn publish(self, lua: &Lua, ctx: &WorldRef) -> Result<()> {
        for (id, name, value) in self.originals {
            if child(ctx, &id, name).is_none() {
                world::create_initialized_instance(
                    lua,
                    ctx,
                    "Vector3Value",
                    Some(&id),
                    Some((
                        name,
                        Map::from_iter([("Value".into(), json!({"$vector3":value}))]),
                    )),
                    None,
                )?;
            }
        }
        for (id, size) in self.sizes {
            put(lua, ctx, &id, "Size", json!({"$vector3":size}))?;
        }
        Ok(())
    }
}
