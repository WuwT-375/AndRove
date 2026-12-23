//! Fold each authored path once in pin order, before rig binding.
use super::*;

// A blend space selects at most three clips. Keep their individual rotations
// until all weights are known so quaternion signs use the strongest input.
#[derive(Default)]
struct Mix {
    end: usize,
    joints: FrameMap<Vec<String>, [Option<(CFrameValue, f64)>; 3]>,
}

impl Mix {
    fn finish(&mut self, fold: &mut Fold) -> mlua::Result<()> {
        for (path, inputs) in self.joints.drain() {
            let sum = inputs.iter().flatten().map(|(_, w)| w).sum::<f64>();
            if sum <= 0. || !sum.is_finite() {
                continue;
            }
            let mut effective = [None; 3];
            for (slot, (frame, w)) in effective.iter_mut().zip(inputs.iter().flatten()) {
                *slot = Some((frame, w / sum));
            }
            let frame = match effective {
                [Some((frame, _)), None, None] => frame.clone(),
                [Some(a), Some(b), None] => blend_rotations(&[a, b])?,
                [Some(a), Some(b), Some(c)] => blend_rotations(&[a, b, c])?,
                _ => unreachable!(),
            };
            fold.joints.insert(path, (frame, sum.min(1.)));
        }
        fold.numbers.retain(|_, (value, sum)| {
            if *sum <= 0. || !sum.is_finite() {
                return false;
            }
            *value /= *sum;
            *sum = sum.min(1.);
            true
        });
        self.end = 0;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Fold {
    pub joints: FrameMap<Vec<String>, (CFrameValue, f64)>,
    pub numbers: FrameMap<Box<[Rc<str>]>, (f64, f64)>,
}

impl Fold {
    // Store the unattenuated pose and its coverage separately. Compositing
    // against identity here would hide lower layers at the next merge.
    fn weights(base: f64, amount: f64, sign: i8) -> (f64, f64, f64) {
        let retained = if sign == 0 {
            base * (1. - amount)
        } else {
            base
        };
        let coverage = if sign == 0 {
            base + (1. - base) * amount.clamp(0., 1.)
        } else {
            base.max(amount.abs().min(1.))
        };
        let coverage = if coverage == 0. { 1. } else { coverage };
        (retained / coverage, amount / coverage, coverage)
    }

    fn number(target: &mut (f64, f64), extra: f64, amount: f64, sign: i8) {
        let (base, top, coverage) = Self::weights(target.1, amount, sign);
        *target = (
            target.0 * base + extra * top * if sign < 0 { -1. } else { 1. },
            coverage,
        );
    }

    fn combine(
        target: &mut (CFrameValue, f64),
        extra: &CFrameValue,
        amount: f64,
        sign: i8,
    ) -> mlua::Result<()> {
        let (base, top, coverage) = Self::weights(target.1, amount, sign);
        let frame = &mut target.0;
        target.1 = coverage;
        if sign == 0 {
            *frame = CFrameValue::new(
                std::array::from_fn(|i| frame.position[i] * base + top * extra.position[i]),
                cframe::slerp(frame.rotation, extra.rotation, top)?,
            );
        } else {
            if base != 1. {
                let previous = std::mem::replace(frame, identity());
                Overlay::delta(frame, &previous, base)?;
            }
            Overlay::delta(frame, extra, top * f64::from(sign))?;
        }
        Ok(())
    }

    fn merge(
        &mut self,
        child: Self,
        gain: f64,
        op: &animation_parameters::Layer,
        graph: &animation_parameters::GraphSource,
        work: &mut usize,
    ) -> mlua::Result<()> {
        let sign = op.sign;
        let initial = if op.rest_base { 1. } else { 0. };
        *work += child.joints.len() + child.numbers.len();
        if *work > 65536 {
            return Err(err("animation composite exceeds channel limit"));
        }
        for (key, (extra, weight)) in child.joints {
            let gain = gain * weight * graph.branch_mask(op.mask, key.last().unwrap());
            if gain == 0. {
                continue;
            }
            Self::combine(
                self.joints
                    .entry(key)
                    .or_insert_with(|| (identity(), initial)),
                &extra,
                gain,
                sign,
            )?;
        }
        for (key, (extra, weight)) in child.numbers {
            let gain = gain * weight * graph.branch_mask(op.mask, &key[key.len() - 3]);
            if gain == 0. {
                continue;
            }
            let value = self.numbers.entry(key).or_insert((0., initial));
            Self::number(value, extra, gain, sign);
        }
        Ok(())
    }

    pub fn sample(
        store: &Store,
        graph: &animation_parameters::GraphSource,
        params: Option<&mlua::Table>,
        position: f64,
        length: f64,
        work: &mut usize,
        velocity: Option<(f64, usize)>,
    ) -> mlua::Result<Self> {
        let blend = graph.blend.as_ref().unwrap();
        let mut result = Self::default();
        let layers = blend.layers.as_ref().unwrap();
        let mut stack: Vec<(usize, Self, f64, &animation_parameters::Layer)> = Vec::new();
        let mut i = 0;
        let mut mix = Mix::default();
        'inputs: loop {
            if mix.end != 0 && i == mix.end {
                mix.finish(&mut result)?;
            }
            while stack.last().is_some_and(|s| s.0 == i) {
                let (_, mut parent, gain, op) = stack.pop().unwrap();
                parent.merge(result, gain, op, graph, work)?;
                result = parent;
            }
            if i == layers.len() {
                break;
            }
            let layer = &layers[i];
            let mut group = layer.group.as_deref();
            while let Some((size, op)) = group {
                let gain = op.weight(params);
                if gain == 0. {
                    i += size;
                    continue 'inputs;
                }
                stack.push((i + size, std::mem::take(&mut result), gain, op));
                group = op.group.as_deref();
            }
            if let Some(size) = layer.blend_size() {
                mix.end = i + size;
            }
            let (_, id, window) = &blend.stops[i];
            i += 1;
            let gain = layer.weight(params);
            if gain == 0. {
                continue;
            }
            let Some(clip) = store.animation_clips.get(id) else {
                continue;
            };
            clip.touch(store.clock);
            let full = clip["length"].as_f64().unwrap_or_default();
            let duration = window.duration(full);
            let time = match velocity {
                Some((span, k)) => graph.child_velocity_times(*window, position, length, duration, span)[k],
                None => graph.sample_time(*window, position, length, duration),
            };
            let time = window.time(time, full);
            let poses = clip.poses();
            let initial = if layer.rest_base { 1. } else { 0. };
            *work += poses.channels.len() + poses.numbers.len();
            if *work > 65536 {
                return Err(err("animation composite exceeds channel limit"));
            }
            for (channel_index,channel) in poses.channels.iter().enumerate() {
                let Some(name) = channel.path.last() else {
                    continue;
                };
                let (extra, weight) = clip.sample_joint(channel_index,channel,time)?;
                let amount = gain * weight * graph.overlay_mask(*window, name);
                if amount == 0. {
                    continue;
                }
                if mix.end != 0 {
                    let inputs = match mix.joints.get_mut(&channel.path) {
                        Some(inputs) => inputs,
                        None => mix.joints.entry(channel.path.clone()).or_default(),
                    };
                    let slot = inputs
                        .iter_mut()
                        .find(|s| s.is_none())
                        .ok_or_else(|| err("duplicate animation blend channel"))?;
                    *slot = Some((extra, amount));
                    continue;
                }
                let frame = match result.joints.get_mut(&channel.path) {
                    Some(frame) => frame,
                    None => result
                        .joints
                        .entry(channel.path.clone())
                        .or_insert_with(|| (identity(), initial)),
                };
                Self::combine(frame, &extra, amount, layer.sign)?;
            }
            if velocity.is_some() {
                continue;
            }
            for (channel_index,channel) in poses.numbers.iter().enumerate() {
                let name = &channel.path[channel.path.len() - 3];
                let (extra, weight) = clip.sample_number(channel_index,channel,time)?;
                let amount = gain * weight * graph.overlay_mask(*window, name);
                if amount == 0. {
                    continue;
                }
                let value = match result.numbers.get_mut(&channel.path) {
                    Some(value) => value,
                    None => result
                        .numbers
                        .entry(channel.path.clone())
                        .or_insert((0., initial)),
                };
                if mix.end != 0 {
                    value.0 += extra * amount;
                    value.1 += amount;
                } else {
                    Self::number(value, extra, amount, layer.sign);
                }
            }
        }
        Ok(result)
    }
}
