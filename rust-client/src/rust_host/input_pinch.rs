//! Track the first two slots independently of any extra touches.
use super::*;

#[derive(Default)]
pub(super) struct Tracker {
    points: [Option<[f64; 2]>; 2],
    start: Option<f64>,
    previous: f64,
    axis: Option<[f64; 2]>,
    rotation: f64,
    processed: [bool; 2],
}

pub(super) struct Sample {
    points: [[f64; 2]; 2],
    phase: &'static str,
    scale: f64,
    pub velocity: f64,
    rotation: f64,
    angular_velocity: f64,
    processed: bool,
}

impl Tracker {
    pub(super) fn update(&mut self, index: usize, event: &Json, dt: f64) -> Option<Sample> {
        let point = self.points.get_mut(index)?;
        let end = matches!(event["phase"].as_str(), Some("end" | "cancel"));
        if event["phase"] == "begin" {
            self.processed[index] = false;
        }
        self.processed[index] |= event["processed"] == true;
        if let (Some(x), Some(y)) = (event["position"][0].as_f64(), event["position"][1].as_f64()) {
            *point = Some([x, y]);
        }
        let points = self.points;
        if end {
            self.points[index] = None;
        }
        let [Some(a), Some(b)] = points else {
            return None;
        };
        let distance = (a[0] - b[0]).hypot(a[1] - b[1]);
        let (phase, scale, velocity) = if end {
            let origin = self.start.take()?;
            (
                if event["phase"] == "cancel" {
                    "Cancel"
                } else {
                    "End"
                },
                distance / origin,
                0.,
            )
        } else if let Some(origin) = self.start {
            ("Change", distance / origin, (distance - self.previous) / dt)
        } else {
            if distance <= 1e-6 {
                return None;
            }
            self.start = Some(distance);
            ("Begin", 1., 0.)
        };
        self.previous = distance;
        // Measure the signed shortest change rather than subtracting two
        // headings. A collapsed pair has no heading; rebase on separation.
        let axis = (distance > 1e-6).then_some([b[0] - a[0], b[1] - a[1]]);
        if phase == "Begin" {
            self.rotation = 0.;
        }
        let delta = match (self.axis, axis) {
            (Some([x, y]), Some([u, v])) if phase != "Begin" && event["phase"] != "cancel" => {
                (x * v - y * u).atan2(x * u + y * v).to_degrees()
            }
            _ => 0.,
        };
        self.rotation += delta;
        self.axis = if end { None } else { axis };
        Some(Sample {
            points: [a, b],
            phase,
            scale,
            velocity,
            rotation: self.rotation,
            angular_velocity: if end { 0. } else { delta / dt },
            processed: self.processed.contains(&true),
        })
    }
}

impl Sample {
    pub(super) fn emit(&self, lua: &Lua, ctx: &WorldRef, service: &str) -> mlua::Result<()> {
        use crate::rust_host::{enums, numeric, signals};
        for (name, amount, speed) in [
            ("TouchPinch", self.scale, self.velocity),
            ("TouchRotate", self.rotation, self.angular_velocity),
        ] {
            if !signals::has_listeners(lua, ctx, service, name)? {
                continue;
            }
            let positions = lua.create_table_with_capacity(2, 0)?;
            for [x, y] in self.points {
                positions.raw_push(numeric::push_vector2(lua, x, y)?)?;
            }
            signals::fire(
                lua,
                ctx,
                service,
                name,
                MultiValue::from_vec(vec![
                    Value::Table(positions),
                    Value::Number(amount),
                    Value::Number(speed),
                    Value::UserData(enums::enum_item(lua, "UserInputState", self.phase)?),
                    Value::Boolean(self.processed),
                ]),
            )?;
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Pan {
    points: BTreeMap<usize, [f64; 2]>,
    translation: [f64; 2],
    processed: bool,
    started: bool,
}

impl Pan {
    pub(super) fn update(&mut self, index: usize, event: &Json, dt: f64) -> Option<PanSample> {
        let phase = event["phase"].as_str()?;
        let end = matches!(phase, "end" | "cancel");
        let previous = self.points.get(&index).copied();
        let current = match (event["position"][0].as_f64(), event["position"][1].as_f64()) {
            (Some(x), Some(y)) => [x, y],
            _ => previous?,
        };
        self.processed |= event["processed"] == true;
        self.points.insert(index, current);
        let count = self.points.len();
        // Only the moving finger contributes to the centroid displacement.
        // Joining and leaving fingers change the origin, not the translation.
        let delta = previous.map_or([0.; 2], |p| {
            [0, 1].map(|i| (current[i] - p[i]) / count as f64)
        });
        let last = end && count == 1;
        let state = if last && self.started {
            Some(if phase == "cancel" { "Cancel" } else { "End" })
        } else if !end && delta != [0.; 2] {
            let was_started = std::mem::replace(&mut self.started, true);
            Some(if was_started { "Change" } else { "Begin" })
        } else {
            None
        };
        if phase != "cancel" {
            for (n, d) in self.translation.iter_mut().zip(delta) {
                *n += d;
            }
        }
        let sample = state.map(|state| PanSample {
            points: self.points.values().copied().collect(),
            translation: self.translation,
            velocity: if last { [0.; 2] } else { delta.map(|x| x / dt) },
            state,
            processed: self.processed,
        });
        if end {
            self.points.remove(&index);
        }
        if last {
            *self = Self::default();
        }
        sample
    }
}

pub(super) struct PanSample {
    points: Vec<[f64; 2]>,
    translation: [f64; 2],
    velocity: [f64; 2],
    state: &'static str,
    processed: bool,
}

impl PanSample {
    pub(super) fn emit(self, lua: &Lua, ctx: &WorldRef, service: &str) -> mlua::Result<()> {
        use crate::rust_host::{enums, numeric, signals};
        let points = lua.create_table_with_capacity(self.points.len(), 0)?;
        for [x, y] in self.points {
            points.raw_push(numeric::push_vector2(lua, x, y)?)?;
        }
        let vector = |[x, y]: [f64; 2]| numeric::push_vector2(lua, x, y).map(Value::UserData);
        signals::fire(
            lua,
            ctx,
            service,
            "TouchPan",
            MultiValue::from_vec(vec![
                Value::Table(points),
                vector(self.translation)?,
                vector(self.velocity)?,
                Value::UserData(enums::enum_item(lua, "UserInputState", self.state)?),
                Value::Boolean(self.processed),
            ]),
        )
    }
}
