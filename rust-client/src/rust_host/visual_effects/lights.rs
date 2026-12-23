//! Preview lights: transform part faces and attachments into world-space
//! sources. All dimensions are studs. No allocation on a heartbeat.
use super::*;

const CLASSES: &[&str] = &["PointLight", "SpotLight", "SurfaceLight"];
const LIMIT: usize = 16;

fn light(p: &Props, class: &str) -> Option<(Json, V, f32)> {
    if !p.b("Enabled", true) {
        return None;
    }
    let point = class == "PointLight";
    let range = p.n("Range", if point { 8. } else { 16. }).clamp(0., 1e5);
    let brightness = p.n("Brightness", 1.).clamp(0., 100.);
    if range <= 0. || brightness <= 0. {
        return None;
    }
    let parent = p.parent()?;
    if !p.under_workspace(&parent) {
        return None;
    }
    let part = world::is_a(p.ctx, &parent, "BasePart");
    if !part && !world::is_a(p.ctx, &parent, "Attachment") {
        return None;
    }
    let pose = Pose::world(p.ctx, &parent)?;
    let color = p.get("Color");
    let color: V = std::array::from_fn(|i| num(&color["$color3"][i]).unwrap_or(1.).clamp(0., 1.));
    let mut at = pose.origin;
    let mut item = json!({"kind":"point","range":range,"brightness":brightness,"color":color});
    if !point {
        let face = p.en("Face", 5).min(5) as usize;
        let index = face % 3;
        let normal = unit(
            mul(pose.axes[index], if face < 3 { 1. } else { -1. }),
            [0., 0., -1.],
        );
        let angle = p.n("Angle", 90.).clamp(0., 180.);
        if angle == 0. {
            return None;
        }
        item["angle"] = json!(angle);
        item["direction"] = json!(normal);
        item["kind"] = json!("spot");
        if part {
            let size = Props {
                ctx: p.ctx,
                id: &parent,
            }
            .v("Size", 3);
            if !valid(size) {
                return None;
            }
            at = add(at, mul(normal, size[index] * 0.5));
            if class == "SurfaceLight" {
                // Actual rectangular extent, not just a cone at its center.
                let axis = (index + 1) % 3;
                item["kind"] = json!("surface");
                item["axis"] = json!(unit(pose.axes[axis], [1., 0., 0.]));
                item["half"] = json!([size[axis] * 0.5, size[(index + 2) % 3] * 0.5]);
            }
        }
    }
    if !valid(at) {
        return None;
    }
    item["at"] = json!(at);
    Some((item, at, range))
}

pub(super) fn project(ctx: &WorldRef, frame: &mut Json) {
    let world = ctx.borrow();
    if world.nodes.class_count(CLASSES) == 0 {
        return;
    }
    let eye = vector(&frame["focus"], 3);
    let eye = if frame["focus"].is_object() {
        eye
    } else {
        let p = &frame["camera"]["frame"]["$cframe"]["position"];
        std::array::from_fn(|i| num(&p[i]).unwrap_or(0.))
    };
    let (ids, mut omitted) = world
        .nodes
        .live_class_subset(CLASSES, MAX_CANDIDATES, |_| false);
    let mut best = Vec::new();
    for id in ids {
        let Some(class) = world.nodes.class_name(id) else {
            continue;
        };
        if let Some((item, at, range)) = light(&Props { ctx, id }, class) {
            let distance = (len(sub(at, eye)) - range).max(0.);
            let slot = best.partition_point(|(d, _, _): &(f32, &str, Json)| *d <= distance);
            if slot < LIMIT {
                if best.len() == LIMIT {
                    best.pop();
                    omitted += 1;
                }
                best.insert(slot, (distance, id, item));
            } else {
                omitted += 1;
            }
        }
    }
    if !best.is_empty() {
        best.sort_unstable_by_key(|(_, id, _)| *id);
        frame["lights"] = Json::Array(best.into_iter().map(|(_, _, item)| item).collect())
    }
    if omitted != 0 {
        frame["omittedLights"] = json!(omitted)
    }
}
