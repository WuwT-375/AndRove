//! One local state per controller actually reported by the host. Capabilities
//! alone do not tell us which slots or keys are available.
use super::*;
use crate::rust_host::{arg_cast, enums};
use mlua::Result;

pub(super) struct Sample {
    pub id: String,
    pub position: [f32;3],
}

// Compare the samples actually delivered to the VM, not intermediate
// browser polls or a script's edits to the public InputObject.
pub(super) fn sample(event: &mut Json, previous: Option<&Sample>, phase: &str, stick: bool) -> [f32;3] {
    let old = previous.map_or([0.;3], |s| s.position);
    let position = if matches!(phase,"End"|"Cancel") {
        [0.;3]
    } else if let Some(v) = event.get("position") {
        [0,1,2].map(|i| v[i].as_f64().unwrap_or_default() as f32)
    } else if phase == "Begin" && !stick {
        [0.,0.,1.]
    } else {
        old
    };
    if event.get("position").is_none() || matches!(phase,"End"|"Cancel") {
        event["position"] = json!(position);
    }
    if event.get("delta").is_none() {
        let delta = [0,1,2].map(|i| (position[i]-old[i]).clamp(f32::MIN,f32::MAX));
        event["delta"] = json!(delta);
    }
    position
}

#[derive(Default)]
pub(super) struct Pad {
    pub inputs: BTreeMap<i32, Sample>,
    // Cached idle InputObjects don't constitute evidence of a real input.
    pub observed: u32,
    pub sticks: [[f64;2];2],
    pub playback_sticks: [bool; 2],
    pub driving: bool,
    motors: [f32;6],
    dual_rumble: bool,
    stick: Option<&'static str>,
}

const MOTORS: [&str;6] = ["Large","Small","LeftTrigger","RightTrigger","LeftHand","RightHand"];

fn supported(ctx: &WorldRef, slot: u8) -> u8 {
    let w = ctx.borrow();
    let Some(devices) = w.snapshot["client_api"].get("haptics") else { return 0 };
    let key = format!("Gamepad{}",slot+1);
    let Some(names) = devices.get(&key).and_then(Json::as_array).filter(|a| a.len()<=6)
        else { return 0 };
    names.iter().fold(0,|bits,name| {
        MOTORS.iter().position(|&motor| name.as_str()==Some(motor))
            .map_or(bits,|i| bits | (1<<i))
    })
}

// At most one final level per slot and motor per frame. Explicit zeroes
// stop a previously active motor even when the controller goes away.
fn set_level(ctx: &WorldRef, slot: u8, pad: &mut Pad, motor: usize, level: f32) {
    if pad.motors[motor]==level { return; }
    pad.motors[motor]=level;
    let mut w=ctx.borrow_mut();
    let output=w.effects.entry("haptic_motors").or_insert_with(|| json!({}));
    output[format!("Gamepad{}",slot+1)][MOTORS[motor]]=json!(level);
}

pub(super) fn stop(ctx: &WorldRef, slot: u8, pad: &mut Pad, keep: u8) {
    for i in 0..MOTORS.len() {
        if keep & (1<<i)==0 { set_level(ctx,slot,pad,i,0.); }
    }
}

pub(super) fn refresh(lua: &Lua,ctx: &WorldRef) {
    let Ok(data)=state(lua) else { return };
    for (&slot,pad) in &mut data.borrow_mut().gamepads {
        let keep=supported(ctx,slot) | if pad.dual_rumble { 3 } else { 0 };
        stop(ctx,slot,pad,keep);
    }
}

pub(super) fn haptic(lua: &Lua,ctx: &WorldRef,args: &MultiValue,method: &str) -> Result<MultiValue> {
    let input=enums::cast_enum_arg(lua,"UserInputType",args.front(),1)?;
    let slot=if (12..=19).contains(&input) { (input-12) as u8 } else { 255 };
    let data=state(lua)?;
    let mut state=data.borrow_mut();
    let focused=state.window_focused;
    let pad=state.gamepads.get_mut(&slot);
    let mask=pad.as_ref().map_or(0,|p| supported(ctx,slot) | if p.dual_rumble { 3 } else { 0 });
    let ret=|value| Ok(MultiValue::from_vec(vec![value]));
    if method=="IsVibrationSupported" { return ret(Value::Boolean(mask!=0)); }
    let motor=enums::cast_enum_arg(lua,"VibrationMotor",args.get(1),2)? as usize;
    let enabled=motor<MOTORS.len() && mask & (1<<motor)!=0;
    match method {
        "IsMotorSupported" => ret(Value::Boolean(enabled)),
        "GetMotor" => ret(Value::Number(pad.filter(|_| enabled).map_or(0.,|p| p.motors[motor] as f64))),
        _ => {
            if let Some(pad)=pad.filter(|_| enabled && focused) {
                let level=arg_cast::check_number(lua,args,2,method)?;
                if !level.is_finite() { return Err(mlua::Error::runtime("Expected finite motor intensity")); }
                set_level(ctx,slot,pad,motor,level.clamp(0.,1.) as f32);
            }
            Ok(MultiValue::new())
        }
    }
}

impl Pad {
    /// Analog sticks send Change events directly. Use a dead zone and latch
    /// the direction until centered so frame rate does not control menu speed.
    pub(super) fn direction(&mut self, event: &Json, phase: &str) -> Option<&'static str> {
        let x = event["position"][0].as_f64().unwrap_or(0.);
        let y = event["position"][1].as_f64().unwrap_or(0.);
        if matches!(phase, "Cancel" | "End") || x.abs().max(y.abs()) < 0.35 {
            self.stick = None;
            return None;
        }
        if x.abs().max(y.abs()) < 0.6 {
            return None;
        }
        let key = if x.abs() > y.abs() {
            if x > 0. {
                "DPadRight"
            } else {
                "DPadLeft"
            }
        } else if y > 0. {
            "DPadUp"
        } else {
            "DPadDown"
        };
        (self.stick.replace(key) != Some(key)).then_some(key)
    }
}
pub(super) fn slot(name: &str) -> Option<u8> {
    match name.as_bytes() {
        [b'G', b'a', b'm', b'e', b'p', b'a', b'd', n @ b'1'..=b'8'] => Some(n - b'1'),
        _ => None,
    }
}

pub(super) fn slots(value: &Json) -> Result<u8> {
    if value.is_null() { return Ok(0); }
    let invalid = || mlua::Error::runtime("Expected distinct Gamepad1 through Gamepad8 slots");
    let names = value.as_array().filter(|a| a.len() <= 8).ok_or_else(invalid)?;
    let mut mask = 0;
    for name in names {
        let bit = 1 << name.as_str().and_then(slot).ok_or_else(invalid)?;
        if mask & bit != 0 { return Err(invalid()); }
        mask |= bit;
    }
    Ok(mask)
}

pub(super) fn reconcile(lua: &Lua, ctx: &WorldRef, mask: u8) -> Result<()> {
    let data = state(lua)?;
    let old = {
        let state = data.borrow();
        if state.capabilities.get("GamepadEnabled") != Some(&true) { return Ok(()); }
        state.gamepads.keys().fold(0u8, |bits, &slot| bits | (1 << slot))
    };
    if old == mask { return Ok(()); }
    let service = ctx.borrow().services.get("UserInputService").cloned();
    let service = match service {
        Some(id) => id,
        None => world::instance_id(&world::ensure_client_service(lua,ctx,"UserInputService")?)
            .ok_or_else(|| mlua::Error::runtime("input service unavailable"))?,
    };
    // Add first: swapping controllers must not reset PreferredInput as
    // though the last device had been unplugged without a replacement.
    for (changes, connected) in [(mask & !old, true), (old & !mask, false)] {
        for i in 0..8 {
            if changes & (1 << i) != 0 {
                connection(lua,ctx,&service,&format!("Gamepad{}",i+1),connected,None)?;
            }
        }
    }
    Ok(())
}
pub(super) fn code(lua: &Lua, key: &str) -> Result<i32> {
    let code = enums::enum_item_value(&enums::enum_item(lua, "KeyCode", key)?)?;
    if !(1000..=1017).contains(&code) {
        return Err(mlua::Error::RuntimeError(
            "gamepad input requires a controller KeyCode".into(),
        ));
    }
    Ok(code)
}

pub(super) fn connection(
    lua: &Lua,
    ctx: &WorldRef,
    service: &str,
    name: &str,
    connected: bool,
    standard: Option<(usize,usize,bool)>,
) -> Result<()> {
    let Some(index) = slot(name) else { return Ok(()) };
    let data = state(lua)?;
    if connected {
        let mut state=data.borrow_mut();
        let existing=state.gamepads.contains_key(&index);
        // A newly connected pad may only be queried for idle samples and
        // never produce an input event that would normally trigger cleanup.
        if !existing { state.sweep_released(lua,ctx)?; }
        let pad=state.gamepads.entry(index).or_default();
        if let Some((buttons,sticks,rumble))=standard {
            for key in crate::input_bridge::pad_keys(buttons,sticks) {
                pad.observed |= 1 << (code(lua,key)?-1000);
            }
            pad.dual_rumble=rumble;
            if !rumble { stop(ctx,index,pad,supported(ctx,index)); }
        }
        if existing { return Ok(()); }
    } else {
        if !data.borrow().gamepads.contains_key(&index) { return Ok(()); }
        // Cancel while the pad is still present so releases keep their
        // InputObject identities and cannot reconnect a removed device.
        cancel_devices(lua, ctx, |cap| cap == "GamepadEnabled", Some(index), false)?;
        if data.borrow().gamepads.len() == 1 {
            disconnect_all(lua, ctx, service)?;
            return update_vehicle(lua, ctx);
        }
        let mut state=data.borrow_mut();
        if let Some(mut pad)=state.gamepads.remove(&index) {
            stop(ctx,index,&mut pad,0);
            state.released.extend(pad.inputs.into_values().map(|sample|sample.id));
        }
    }
    update_vehicle(lua, ctx)?;
    crate::rust_host::signals::fire(
        lua, ctx, service,
        if connected { "GamepadConnected" } else { "GamepadDisconnected" },
        MultiValue::from_vec(vec![Value::UserData(enums::enum_item(lua, "UserInputType", name)?)]),
    )
}

pub(super) fn disconnect_all(lua: &Lua, ctx: &WorldRef, service: &str) -> Result<()> {
    let data = state(lua)?;
    let (mut disconnected, preferred_changed) = {
        let mut state = data.borrow_mut();
        let changed = state.preferred == "Gamepad";
        if changed {
            state.preferred = if state.capabilities.get("TouchEnabled") == Some(&true)
                && state.capabilities.get("KeyboardEnabled") != Some(&true)
            {
                "Touch"
            } else {
                "KeyboardAndMouse"
            }
            .into();
        }
        (std::mem::take(&mut state.gamepads), changed)
    };
    {
        let mut state=data.borrow_mut();
        for (&slot,pad) in &mut disconnected {
            stop(ctx,slot,pad,0);
            let samples=std::mem::take(&mut pad.inputs);
            state.released.extend(samples.into_values().map(|sample|sample.id));
        }
    }
    if preferred_changed {
        crate::rust_host::styling::query::preferred(ctx, &data.borrow().preferred);
        world::emit_property_changed(lua, ctx, service, "PreferredInput")?;
    }
    for pad in disconnected.keys() {
        let item = enums::enum_item(lua, "UserInputType", &format!("Gamepad{}", pad + 1))?;
        crate::rust_host::signals::fire(
            lua,
            ctx,
            service,
            "GamepadDisconnected",
            MultiValue::from_vec(vec![Value::UserData(item)]),
        )?;
    }
    Ok(())
}

fn declared_keys(ctx: &WorldRef, slot: u8) -> u32 {
    let w=ctx.borrow();
    let Some(devices)=w.snapshot["client_api"].get("gamepadKeys") else { return 0 };
    const SLOTS: [&str;8]=["Gamepad1","Gamepad2","Gamepad3","Gamepad4",
        "Gamepad5","Gamepad6","Gamepad7","Gamepad8"];
    let Some(keys)=devices.get(SLOTS[slot as usize]).and_then(Json::as_array)
        .filter(|keys| keys.len()<=18) else { return 0 };
    let mut mask=0;
    static NAMES: std::sync::LazyLock<[Option<&'static str>;18]> = std::sync::LazyLock::new(||
        std::array::from_fn(|i| enums::catalog_name("KeyCode",1000+i as i64)));
    for name in keys.iter().filter_map(Json::as_str) {
        if let Some(i)=NAMES.iter().position(|&n| n==Some(name)) { mask |= 1<<i; }
    }
    mask
}

pub(super) fn query(
    lua: &Lua,
    ctx: &WorldRef,
    args: &MultiValue,
    method: &str,
) -> Result<MultiValue> {
    let data = state(lua)?;
    let state = &mut *data.borrow_mut();
    let ret = |v| Ok(MultiValue::from_vec(vec![v]));
    if matches!(method, "GetConnectedGamepads" | "GetNavigationGamepads") {
        let list = lua.create_table()?;
        // Navigation gamepads are listed whether or not they are connected.
        let slots: Vec<u8> = if method == "GetConnectedGamepads" {
            state.gamepads.keys().copied().collect()
        } else {
            (0..8).filter(|p| state.non_navigation_gamepads & (1 << p) == 0).collect()
        };
        for p in slots {
            list.raw_push(enums::enum_item(
                lua,
                "UserInputType",
                &format!("Gamepad{}", p + 1),
            )?)?;
        }
        return ret(Value::Table(list));
    }
    let input = enums::cast_enum_arg(lua, "UserInputType", args.front(), 1)?;
    let slot = if (12..=19).contains(&input) {
        (input - 12) as u8
    } else {
        u8::MAX
    };
    let bit = 1u8.checked_shl(slot.into()).unwrap_or(0);
    let pad = state.gamepads.get_mut(&slot);
    match method {
        "GetGamepadConnected" => ret(Value::Boolean(pad.is_some())),
        "IsNavigationGamepad" => ret(Value::Boolean(bit != 0 && state.non_navigation_gamepads & bit == 0)),
        "SetNavigationGamepad" => {
            if arg_cast::check_boolean(lua, args, 1, method)? {
                state.non_navigation_gamepads &= !bit;
            } else {
                state.non_navigation_gamepads |= bit;
            }
            Ok(MultiValue::new())
        }
        "IsGamepadButtonDown" | "GamepadSupports" => {
            let key = enums::cast_enum_arg(lua, "KeyCode", args.get(1), 2)?;
            if method=="GamepadSupports" {
                let yes=pad.is_some_and(|p| (1000..=1017).contains(&key)
                    && (p.observed | declared_keys(ctx,slot)) & (1 << (key-1000)) != 0);
                return ret(Value::Boolean(yes));
            }
            let yes = pad.and_then(|p| p.inputs.get(&key)).is_some_and(|sample|
                state.contacts.values().any(|contact| contact.id == sample.id));
            ret(Value::Boolean(yes))
        }
        _ => {
            let list = lua.create_table()?;
            if let Some(pad) = pad {
                let keys=pad.observed | declared_keys(ctx,slot);
                for key in 1000..=1017 {
                    if keys & (1 << (key-1000)) == 0 { continue; }
                    if method == "GetGamepadState" {
                        let sample=match pad.inputs.entry(key) {
                            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                            std::collections::btree_map::Entry::Vacant(e) => {
                                let Some(name)=enums::catalog_name("KeyCode",i64::from(key)) else { continue };
                                state.next_id=state.next_id.saturating_add(1);
                                let id=format!("__input_{}",state.next_id);
                                write_input_object(lua,ctx,&id,
                                    enum_json_lua(lua,"UserInputType",&format!("Gamepad{}",slot+1))?,
                                    enum_json_lua(lua,"KeyCode",name)?,"None",&Json::Null)?;
                                e.insert(Sample { id, position: [0.;3] })
                            }
                        };
                        list.raw_push(world::instance(lua, ctx, &sample.id)?)?;
                    } else if let Some(item) = enums::enum_item_by_value(lua, "KeyCode", key)? {
                        list.raw_push(item)?;
                    }
                }
            }
            ret(Value::Table(list))
        }
    }
}
