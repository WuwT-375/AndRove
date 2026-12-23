//! HumanoidRigDescription uses hierarchy order, not RigLabel enum order.
//! Read the mapped property each time: rig edits and cloned references
//! already go through the world's normal Instance properties.
use super::{world, Lua, MultiValue, Value, WorldRef};
use mlua::Result;

type Joint = (&'static str, &'static str, u8);
const ALL: u8 = 22;
const R15: u8 = 15;
const R6: u8 = 6;
// (joint name, equivalent R15 child part, smallest standard rig containing it)
const JOINTS: [Joint; 22] = [
    ("Root", "LowerTorso", R6),
    ("Waist", "UpperTorso", R15),
    ("Spine", "", ALL),
    ("Chest", "", ALL),
    ("Neck", "Head", R6),
    ("HeadBase", "", ALL),
    ("LeftClavicle", "", ALL),
    ("LeftShoulder", "LeftUpperArm", R6),
    ("LeftElbow", "LeftLowerArm", R15),
    ("LeftWrist", "LeftHand", R15),
    ("RightClavicle", "", ALL),
    ("RightShoulder", "RightUpperArm", R6),
    ("RightElbow", "RightLowerArm", R15),
    ("RightWrist", "RightHand", R15),
    ("LeftHip", "LeftUpperLeg", R6),
    ("LeftKnee", "LeftLowerLeg", R15),
    ("LeftAnkle", "LeftFoot", R15),
    ("LeftToeBase", "", ALL),
    ("RightHip", "RightUpperLeg", R6),
    ("RightKnee", "RightLowerLeg", R15),
    ("RightAnkle", "RightFoot", R15),
    ("RightToeBase", "", ALL),
];

fn by_name(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let Some(Value::String(raw)) = args.front() else {
        return Err(mlua::Error::RuntimeError(
            "GetJointFromName expects a joint name".into(),
        ));
    };
    let key = raw.as_bytes();
    let target = JOINTS
        .iter()
        .find(|(name, part, _)| {
            key.eq_ignore_ascii_case(name.as_bytes())
                || !part.is_empty() && key.eq_ignore_ascii_case(part.as_bytes())
        })
        .and_then(|(name, _, _)| world::get_property(ctx, id, name).ok())
        .and_then(|v| world::ref_id(&v))
        .filter(|joint| ctx.borrow().nodes.is_live(joint));
    let value = if let Some(joint) = target {
        world::instance(lua, ctx, &joint)?
    } else {
        Value::Nil
    };
    Ok(MultiValue::from_vec(vec![value]))
}

pub(super) fn install(ctx: &WorldRef) {
    const CLASS: &str = "HumanoidRigDescription";
    world::register_method(ctx, CLASS, "GetJointFromName", by_name);
    for (method, n) in [
        ("GetJointNames", ALL),
        ("GetR15JointNames", R15),
        ("GetR6JointNames", R6),
    ] {
        world::register_method_closure(ctx, CLASS, method, move |lua, _, _, _| {
            let names = lua.create_table_with_capacity(n as usize, 0)?;
            for &(name, _, smallest) in &JOINTS {
                if smallest <= n {
                    names.raw_push(name)?
                }
            }
            Ok(MultiValue::from_vec(vec![Value::Table(names)]))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rust_host::editable_tests::setup;

    #[test]
    fn rig_queries_return_independent_ordered_subsets() -> Result<()> {
        let (lua, _world) = setup()?;
        lua.load(r#"
            local d=Instance.new("HumanoidRigDescription")
            local all=d:GetJointNames()
            assert(#all==22 and all[1]=="Root" and all[3]=="Spine" and all[6]=="HeadBase" and all[22]=="RightToeBase")
            local r6=d:GetR6JointNames()
            assert(table.concat(r6,",")=="Root,Neck,LeftShoulder,RightShoulder,LeftHip,RightHip")
            local r15=d:GetR15JointNames()
            assert(#r15==15 and r15[2]=="Waist" and r15[5]=="LeftElbow" and r15[15]=="RightAnkle")
            all[1]="modified"
            table.clear(r15)
            assert(d:GetJointNames()[1]=="Root" and #d:GetR15JointNames()==15)
        "#).exec()
    }

    #[test]
    fn rig_joint_lookup_tracks_aliases_edits_and_cloned_joints() -> Result<()> {
        let (lua, _world) = setup()?;
        lua.load(
            r#"
            local d=Instance.new("HumanoidRigDescription")
            assert(d:GetJointFromName("LeftShoulder")==nil and d:GetJointFromName("missing")==nil)
            local a=Instance.new("Motor6D",d)
            local b=Instance.new("Bone",d)
            local c=Instance.new("AnimationConstraint",d)
            d.LeftKnee=a
            d.Neck=b
            d.LeftShoulder=c
            assert(d:GetJointFromName("leftKNEE")==a and d:GetJointFromName("LEFTLOWERLEG")==a)
            assert(d:GetJointFromName("head")==b and d:GetJointFromName("leftUpperArm")==c)
            d.Chest=b
            assert(d:GetJointFromName("")==nil and d:GetJointFromName("chest")==b)
            local copy=d:Clone()
            assert(copy:GetJointFromName("head")==copy.Bone and copy.Bone~=b)
            d.Neck=nil
            assert(d:GetJointFromName("Head")==nil)
            a:Destroy()
            assert(d:GetJointFromName("leftknee")==nil)
        "#,
        )
        .exec()
    }
}
