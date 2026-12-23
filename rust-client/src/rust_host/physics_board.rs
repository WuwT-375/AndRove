//! Local wheel model for a motor-mounted skateboard. Use the solved
//! contact rather than a second raycast that could hit the rider.
use super::*;
use crate::rust_host::enums;
use crate::rust_host::seats;

pub(super) fn contacts(
    ctx: &world::WorldRef,
    pairs: &BTreeSet<PersistentPair>,
) -> Vec<(String, String)> {
    let w = ctx.borrow();
    let mut result = Vec::new();
    let Some(player) = w.snapshot.get("local_player").and_then(Json::as_str) else {
        return result;
    };
    let Some(character) = read_ref(ctx, player, "Character") else {
        return result;
    };
    for (a, b) in pairs {
        let (board, part) = if w.nodes.class_name(a) == Some("SkateboardPlatform") {
            (a, b)
        } else if w.nodes.class_name(b) == Some("SkateboardPlatform") {
            (b, a)
        } else {
            continue;
        };
        if w.nodes.server_owned(board) != Some(false) || w.nodes.server_owned(part) != Some(false) {
            continue;
        }
        if w.nodes.live_parent(part).as_ref() != Some(&character) {
            continue;
        }
        let Some(h) = seats::humanoid_of(ctx, part, &mut Vec::new()) else {
            continue;
        };
        if seats::is_local_humanoid(ctx, &h) {
            result.push((board.to_string(), h));
        }
    }
    result
}

pub(super) fn mount(
    lua: &Lua,
    ctx: &world::WorldRef,
    root: &str,
    contacts: Vec<(String, String)>,
) -> mlua::Result<()> {
    let released = seats::released_board(lua, ctx, |id, rider| {
        joint_graph::world_root(ctx, id).as_deref() != Some(root)
            || contacts.iter().any(|(b, h)| b == id && h == rider)
    });
    for (board, h) in contacts {
        if released
            .as_ref()
            .is_some_and(|(b, r)| b == &board && r == &h)
            || read_bool(ctx, &h, "Sit") == Some(true)
            || read_number(ctx, &h, "Health").is_some_and(|hp| hp <= 0.)
            || humanoid_state::observed(ctx, &h)? == Some(15)
            || read_ref(ctx, &board, "ControllingHumanoid").is_some()
            || ctx
                .borrow()
                .nodes
                .class_ids("SkateboardPlatform")
                .iter()
                .any(|id| read_ref(ctx, id, "ControllingHumanoid").as_ref() == Some(&h))
        {
            continue;
        }
        let Some(model) = ctx.borrow().nodes.live_parent(&h) else {
            continue;
        };
        let Some(part) = resolve_character_root(ctx, &model, Some(&h), None) else {
            continue;
        };
        if ctx.borrow().nodes.server_owned(&part) != Some(false)
            || read_bool(ctx, &part, "Anchored") == Some(true)
            || ctx.borrow().nodes.live_parent(&part).as_ref() != Some(&model)
            || joint_graph::world_root(ctx, &part).as_deref() != Some(root)
        {
            continue;
        }
        let (Some((p, r)), Some((q, s))) =
            (read_part_frame(ctx, &board), read_part_frame(ctx, &part))
        else {
            continue;
        };
        let (ip, ir) = invert_frame(p, r);
        let (pos, rot) = compose_frame(ip, ir, q, s);
        // Reject side and underside contacts. Preserve the rider's pose.
        let Some(size) = read_vec3_prop(ctx, &board, "Size") else {
            continue;
        };
        if pos[1] < size[1] * 0.5 || pos[0].abs() > size[0] * 0.5 || pos[2].abs() > size[2] * 0.5 {
            continue;
        }
        let props = [
            ("Part0".into(), json!({"$ref":board})),
            ("Part1".into(), json!({"$ref":part})),
            (
                "C0".into(),
                json!({"$cframe":{"position":pos,"rotation":rot}}),
            ),
        ]
        .into_iter()
        .collect();
        let motor = world::create_initialized_instance(
            lua,
            ctx,
            "Motor6D",
            Some(&board),
            Some(("SkateboardMotor", props)),
            None,
        )?;
        if let Some(id) = world::instance_id(&motor) {
            seats::board_mount(
                lua,
                ctx,
                seats::Mount {
                    board: board.clone(),
                    motor: id,
                    part,
                    rider: h,
                    root: root.to_owned(),
                },
            );
            seats::boards(lua, ctx, root, Some(&HashSet::from([board])))?;
        }
        break;
    }
    Ok(())
}

pub(super) struct Drive {
    pub body: usize,
    board: String,
    controller: String,
    rotation: [f64; 9],
    throttle: f64,
    steer: f64,
    scripted: [f64; 2],
    sticky: bool,
    state: i32,
    transitions: Vec<(i32, i32)>,
}

const STATE: &str = "__BoardMoveState";

pub(super) fn bind(
    ctx: &world::WorldRef,
    boards: Vec<String>,
    bodies: &mut [SimulatedAssembly],
    lookup: &MemberLookup<'_>,
) -> Vec<Drive> {
    let mut drives = Vec::new();
    for board in boards {
        let Some(&(body, member)) = lookup.get(board.as_str()) else {
            continue;
        };
        let Some(controller) = read_ref(ctx, &board, "Controller") else {
            continue;
        };
        let b = &mut bodies[body];
        b.walk = None;
        b.humanoid_walk_vel = None;
        let scripted =
            ["Throttle", "Steer"].map(|key| read_number(ctx, &board, key).unwrap_or_default());
        let axis = |key, script: f64| {
            let value = if script != 0. {
                script
            } else {
                read_number(ctx, &controller, key).unwrap_or_default()
            };
            value.clamp(-1., 1.)
        };
        let state = ctx
            .borrow()
            .nodes
            .peek(&controller)
            .and_then(|n| n.local_overrides.get(STATE)?.as_i64())
            .unwrap_or(0) as i32;
        // Neutral boards can sleep. The frame hook watches for input.
        let throttle = axis("Throttle", scripted[0]);
        b.controller_driven |= throttle != 0.;
        drives.push(Drive {
            body,
            rotation: b.members.get(member).map_or(IDENTITY_ROT, |m| m.rel_rot),
            throttle,
            steer: axis("Steer", scripted[1]),
            scripted,
            sticky: read_bool(ctx, &board, "StickyWheels") != Some(false),
            state,
            transitions: Vec::new(),
            board,
            controller,
        });
    }
    drives
}

impl Drive {
    fn transition(&mut self, next: i32) {
        if self.state != next {
            self.transitions.push((next, self.state));
            self.state = next;
        }
    }

    pub fn step(
        &mut self,
        ctx: &world::WorldRef,
        bodies: &mut [SimulatedAssembly],
        cols: Colliders<'_>,
        h: f64,
    ) {
        if !bodies[self.body].grounded {
            self.transition(4);
            return;
        }
        if let Some((i, _)) = bodies[self.body].resting_on {
            bodies[i].ensure_inertia(ctx);
            bodies[self.body].ensure_inertia(ctx);
        }
        let b = &bodies[self.body];
        // lin_vel is measured at the assembly center, not the root part.
        // Sample both kinds of support at the same point to avoid slip
        // when a rider or welded load shifts the center off the axle.
        let center = b.center();
        let (base, floor_spin) = if let Some((i, _)) = b.resting_on {
            let floor = &bodies[i];
            (
                add3(floor.lin_vel, cross3(floor.ang_vel, sub3(center, floor.center()))),
                floor.ang_vel,
            )
        } else if let Some(index) = b.floor_index {
            let id = &cols.get(index).id;
            support_point_motion(ctx, id, center, || {
                read_part_frame(ctx, id).map_or(center, |(pos, _)| pos)
            })
        } else {
            ([0.; 3], [0.; 3])
        };
        let b = &mut bodies[self.body];
        let rot = mul_mat(&b.rot, &self.rotation);
        let forward = [-rot[2], 0., -rot[8]];
        if len3(forward) < 1e-6 || rot[4] <= 0. {
            return;
        }
        let forward = normalize3(forward);
        let right = [-forward[2], 0., forward[0]];
        let relative = sub3(b.lin_vel, base);
        let speed = dot3(relative, forward);
        let slip = dot3(relative, right);
        // Bounded acceleration in studs/s². Never reverse a moving board
        // in the same substep as braking it to a stop.
        let braking = speed * self.throttle < 0. || (self.sticky && self.throttle == 0.);
        let (target, rate) = if braking {
            (0., 48.)
        } else if self.throttle != 0. {
            (32. * self.throttle, 24.)
        } else {
            (0., 1.5)
        };
        let delta = (target - speed).clamp(-rate * h, rate * h);
        let grip = (-slip).clamp(-60. * h, 60. * h);
        let change = add3(scale3(forward, delta), scale3(right, grip));
        // Steering, like traction, targets motion relative to the support.
        let yaw = floor_spin[1] - self.steer * ((speed + delta) / 8.).clamp(-2.5, 2.5);
        let turn = (yaw - b.ang_vel[1]).clamp(-12. * h, 12. * h);
        if let Some((i, _)) = b.resting_on {
            if change != [0.; 3] || turn != 0. {
                traction(bodies, self.body, i, change, turn);
            }
        } else {
            b.lin_vel = add3(b.lin_vel, change);
            b.ang_vel[1] += turn;
        }
        self.transition(
            if (speed + delta).abs() < 1e-5 && (slip + grip).abs() < 1e-5 {
                0
            } else if braking {
                3
            } else if self.throttle != 0. {
                2
            } else {
                1
            },
        );
    }

    pub fn publish(self, lua: &Lua, ctx: &world::WorldRef) -> mlua::Result<()> {
        if !ctx.borrow().nodes.is_live(&self.controller) || !ctx.borrow().nodes.is_live(&self.board)
        {
            return Ok(());
        }
        // Script input lasts for one outer step, not one solver substep.
        for (key, value) in ["Throttle", "Steer"].into_iter().zip(self.scripted) {
            if value != 0. && read_number(ctx, &self.board, key) == Some(value) {
                world::set_engine_property(ctx, &self.board, key, json!(0), None)?;
                world::emit_property_changed(lua, ctx, &self.board, key)?;
            }
        }
        if self.transitions.is_empty() {
            return Ok(());
        }
        world::set_engine_property(ctx, &self.controller, STATE, json!(self.state), None)?;
        if signals::has_receivers(lua, ctx, &self.board, "MoveStateChanged")? {
            for (new, old) in self.transitions {
                let item = |n| {
                    enums::enum_item_by_value(lua, "MoveState", n)
                        .map(|v| v.map_or(Value::Nil, Value::UserData))
                };
                let args = MultiValue::from_vec(vec![item(new)?, item(old)?]);
                signals::fire(lua, ctx, &self.board, "MoveStateChanged", args)?;
            }
        }
        Ok(())
    }
}

// Solve horizontal grip and yaw together. A push away from the support's
// center also turns it, changing the velocity under the wheels.
fn traction(bodies: &mut [SimulatedAssembly], board: usize, floor: usize, change: [f64; 3], turn: f64) {
    let a = &bodies[board];
    let b = &bodies[floor];
    let arm = sub3(a.center(), b.center());
    let inv_mass = a.mass.recip() + b.mass.recip();
    let up = [0., 1., 0.];
    let response = [[1.,0.,0.], [0.,0.,1.], up].map(|[x, yaw, z]| {
        let force = [x, 0., z];
        let torque = scale3(up, yaw);
        let spin = b.spin(add3(cross3(arm, force), torque));
        let velocity = add3(scale3(force, inv_mass), cross3(spin, arm));
        [velocity[0], velocity[2], a.spin(torque)[1] + spin[1]]
    });
    let [x, z, yaw] = geometry::assembly_inertia::solve(response, [change[0], change[2], turn])
        .unwrap_or([change[0] / inv_mass, change[2] / inv_mass, 0.]);
    let impulse = [x, 0., z];
    let torque = scale3(up, yaw);
    let a = &mut bodies[board];
    a.lin_vel = add3(a.lin_vel, scale3(impulse, a.mass.recip()));
    a.ang_vel = add3(a.ang_vel, a.spin(torque));
    let b = &mut bodies[floor];
    b.lin_vel = sub3(b.lin_vel, scale3(impulse, b.mass.recip()));
    b.ang_vel = sub3(b.ang_vel, b.spin(add3(cross3(arm, impulse), torque)));
}
