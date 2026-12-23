//! Publish one canonical transform and two velocities. Derived values
//! come from CFrame unless an independent received value would win.
use super::world;
use crate::rust_host::movement::{independent_part_alias, part_euler_angles};

#[derive(Clone, Copy)]
pub(super) struct Motion {
    pub position: [f64; 3],
    pub rotation: [f64; 9],
    pub linear: [f64; 3],
    pub angular: [f64; 3],
}

impl Motion {
    pub(super) fn publish(
        &self,
        ctx: &world::WorldRef,
        id: &str,
        cache: Option<&super::DynamicPart>,
    ) -> mlua::Result<()> {
        let mut w = ctx.borrow_mut();
        let mask = cache
            .and_then(|p| p.aliases.get().checked_sub(1))
            .unwrap_or_else(|| {
                let mask = explicit_aliases(&w, id);
                if let Some(p) = cache {
                    p.aliases.set(mask + 1);
                }
                mask
            });
        let data = w.nodes.pose_data_mut(id).ok_or_else(|| {
            mlua::Error::RuntimeError("engine update references an unknown instance".into())
        })?;
        let fields = &mut data.local_overrides;
        if mask == 0 && fields.update_motion((self.position, self.rotation), self.linear, self.angular) {
            return Ok(());
        }
        fields.write_frame(self.position, self.rotation);
        fields.mark_solver("CFrame");
        // A preceding script move may have left explicit, now stale aliases.
        for (i, key) in ALIASES.into_iter().enumerate() {
            if mask & (1 << i) == 0 {
                fields.remove(key);
            } else {
                fields.write_vector(
                    key,
                    if i == 0 {
                        self.position
                    } else {
                        part_euler_angles(self.rotation, i == 1)
                    },
                );
                fields.mark_solver(key);
            }
        }
        fields.write_vector("AssemblyLinearVelocity", self.linear);
        fields.write_vector("AssemblyAngularVelocity", self.angular);
        fields.mark_solver("AssemblyLinearVelocity");
        fields.mark_solver("AssemblyAngularVelocity");
        Ok(())
    }
}

const ALIASES: [&str; 3] = ["Position", "Orientation", "Rotation"];

fn explicit_aliases(w: &world::World, id: &str) -> u8 {
    let data = world::local_data(w, id);
    let projected = w.nodes.projected(id);
    let mut mask = 0;
    for (i, key) in ALIASES.into_iter().enumerate() {
        if independent_part_alias(data, projected, key) {
            mask |= 1 << i;
        }
    }
    mask
}
