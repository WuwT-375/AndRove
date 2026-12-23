//! VehicleSeat drives legacy surface hinges on its rigid chassis, never
//! modern HingeConstraints or wheels beyond a second flexible link.
use super::*;

// A capsule's barrel runs along local Y. With no straight section it
// becomes an ellipsoid, which can also be round about another axle.
fn capsule_rim(half: [f64;3], axis: [f64;3]) -> Option<f64> {
    let round = |a:f64,b:f64| (a-b).abs() <= a.max(b)*1e-6;
    if round(half[0],half[2]) && (round(half[0],half[1]) || axis[0].hypot(axis[2]) <= 1e-4) {
        return Some(half[0]);
    }
    if half[1] <= half[0].min(half[2]) {
        if round(half[1],half[2]) && axis[1].hypot(axis[2]) <= 1e-4 { return Some(half[1]); }
        if round(half[0],half[1]) && axis[0].hypot(axis[1]) <= 1e-4 { return Some(half[1]); }
    }
    None
}

#[derive(Clone, Copy)]
struct Control {
    center: [f64; 3],
    right: [f64; 3],
    travel: f64,
    turn: f64,
    limit: f64,
    torque: f64,
}

#[derive(Default)]
pub(super) struct Vehicles {
    chassis: HashMap<String, usize, foldhash::fast::RandomState>,
    controls: Vec<Control>,
}

impl Vehicles {
    pub(super) fn read(ctx: &world::WorldRef, root: &str) -> Self {
        let mut result = Self::default();
        let seats = ctx.borrow().nodes.class_ids("VehicleSeat");
        for seat in seats {
            if result.chassis.contains_key(&seat)
                || !in_world_root(&ctx.borrow(), &seat, root)
                || read_bool(ctx, &seat, "Disabled") == Some(true)
            {
                continue;
            }
            let input = |key: &str| read_number(ctx, &seat, key).unwrap_or(0.).clamp(-1., 1.);
            let throttle = input("ThrottleFloat");
            let steer = input("SteerFloat");
            if throttle == 0. && steer == 0. {
                continue;
            }
            let torque = read_number(ctx, &seat, "Torque").unwrap_or(10.).max(0.);
            if torque == 0. {
                continue;
            }
            let Some((center, frame)) = read_part_frame(ctx, &seat) else {
                continue;
            };
            let Ok(graph) = joint_graph::Graph::build(ctx, joint_graph::Scope::Rigid) else {
                continue;
            };
            let Ok(parts) = graph.connected(&seat, true) else {
                continue;
            };
            let limit = read_number(ctx, &seat, "MaxSpeed").unwrap_or(25.).max(0.);
            let turn = steer * read_number(ctx, &seat, "TurnSpeed").unwrap_or(1.);
            let index = result.controls.len();
            result.controls.push(Control {
                center,
                right: col0(&frame),
                travel: throttle * limit,
                turn,
                limit,
                torque,
            });
            for part in parts.into_iter().chain(std::iter::once(seat)) {
                result.chassis.entry(part).or_insert(index);
            }
        }
        result
    }

    pub(super) fn motor(
        &self,
        ctx: &world::WorldRef,
        joint: &str,
        a: &str,
        b: &str,
        bodies: Option<(&MemberLookup<'_>, &[SimulatedAssembly])>,
    ) -> cylinder::Spin {
        let passive = cylinder::Spin::passive_hinge;
        let (index, wheel, sign) = match (self.chassis.get(a), self.chassis.get(b)) {
            (Some(i), None) => (*i, b, -1.),
            (None, Some(i)) => (*i, a, 1.),
            _ => return passive(),
        };
        let control = self.controls[index];
        let Some((frame_a, frame_b)) = physics_joints::rotate_frames(ctx, joint, a, b) else {
            return passive();
        };
        // Before the hinge settles its two frames can disagree. Steering
        // follows the chassis mount; tire geometry follows the moving hub.
        let ((pivot, axle), (hub, spindle)) = if wheel == b {
            (frame_a, frame_b)
        } else {
            (frame_b, frame_a)
        };
        let alignment = dot3(col0(&axle), control.right);
        if alignment.abs() < 1e-5 {
            return passive();
        }
        let Some(size) = read_part_size(ctx, wheel) else {
            return passive();
        };
        let Some((_, local)) =
            physics_joints::rotate_offset(ctx, joint, if wheel == b { "C1" } else { "C0" })
        else {
            return passive();
        };
        // Drive the physical rim, not the visual bounds of a stretched
        // sphere or cylinder. Axle thickness does not set rolling speed.
        let shape = geometry::simulation_shape(&ctx.borrow(), wheel);
        let half = geometry::collision_half(scale3(size, 0.5), shape.into());
        let axis = col0(&local);
        let projected = || (0..3)
            .map(|i| half[i] * axis[(i+1)%3].hypot(axis[(i+2)%3]))
            .fold(0., f64::max);
        let mut radius = match shape {
            0 => half[0],
            2 => half[1].max(half[0] * axis[1].hypot(axis[2])),
            5 => capsule_rim(half,axis).unwrap_or_else(projected),
            _ => projected(),
        };
        // The Rotate endpoint can be a small hub. Use the solver's rigid
        // component so suspension links and adjacent wheels stay separate.
        // The wake check has no bodies yet and only needs a nonzero drive.
        if let Some(body) = bodies.and_then(|(lookup, bodies)| {
            lookup.get(wheel).map(|&(i, _)| &bodies[i])
        }).filter(|body| !body.members.is_empty()) {
            let direction = col0(&spindle);
            // Keep the endpoint as a fallback for visual-only wheels, but
            // don't let a decorative hub override a smaller physical tire.
            let mut physical_radius = 0_f64;
            for part in body.parts() {
                if !part.can_collide {
                    continue;
                }
                if part.id == wheel {
                    physical_radius = physical_radius.max(radius);
                    continue;
                }
                if !matches!(part.shape, 0 | 2 | 5) {
                    continue;
                }
                let center = add3(body.pos, mul_mat_vec(&body.rot, *part.rel_pos));
                let half = geometry::collision_half(part.half_size, part.shape.into());
                // Only coaxial round members are tires. Ignore counterweights,
                // crossbars and decorative parts attached to the wheel.
                let rim = if part.shape == 5 {
                    let local_axis = mul_mat_vec(&transpose_mat(part.rel_rot),
                        mul_mat_vec(&transpose_mat(&body.rot), direction));
                    let Some(r) = capsule_rim(half,local_axis) else {continue};
                    r
                } else {half[1]};
                if len3(cross3(sub3(center, hub), direction)) > rim * 1e-4 {
                    continue;
                }
                if part.shape == 2 {
                    let axis = mul_mat_vec(&body.rot, col0(part.rel_rot));
                    if len3(cross3(axis, direction)) > 1e-4 { continue; }
                }
                physical_radius = physical_radius.max(rim);
            }
            if physical_radius > 0. {
                radius = physical_radius;
            }
        }
        if radius < 1e-5 {
            return passive();
        }
        // Differential steering: a positive turn slows the right wheel.
        let side = dot3(sub3(pivot, control.center), control.right);
        let speed = (control.travel - control.turn * side).clamp(-control.limit, control.limit);
        cylinder::Spin::wheel(sign * alignment * speed / radius, control.torque)
    }
}
