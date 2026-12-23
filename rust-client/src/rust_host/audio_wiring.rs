//! Script-visible audio routing. Wires carry topology here, never audio samples.
//! Build only for a graph query or a change that a script can observe.
use super::{
    signals,
    world::{self, World, WorldRef},
};
use mlua::{Lua, MultiValue, Result, Value};
use serde_json::Value as Json;
use std::{
    cell::{OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::{Rc, Weak},
};

type Pins = &'static [&'static str];
const IN: Pins = &["Input"];
const OUT: Pins = &["Output"];
macro_rules! channels {
    ($first:literal) => {
        &[
            $first,
            "Left",
            "Right",
            "Center",
            "SurroundLeft",
            "SurroundRight",
            "BackLeft",
            "BackRight",
            "Sub",
            "TopLeft",
            "TopRight",
            "TopBackLeft",
            "TopBackRight",
        ]
    };
}
const PORTS: &[(&str, Pins, Pins)] = &[
    ("AudioDeviceInput", &[], OUT),
    ("AudioListener", &[], OUT),
    ("AudioPlayer", &[], OUT),
    ("AudioStreamWriter", &[], OUT),
    ("AudioStreamReader", IN, &[]),
    ("AudioWindSynthesizer", &[], OUT),
    ("VideoPlayer", &[], OUT),
    ("VideoDisplay", IN, &[]),
    ("AudioTextToSpeech", &[], OUT),
    ("AudioAnalyzer", IN, &[]),
    ("AudioDeviceOutput", IN, &[]),
    ("AudioEmitter", IN, &[]),
    ("AudioRecorder", IN, &[]),
    ("AudioSpeechToText", IN, &[]),
    ("AudioChorus", IN, OUT),
    ("AudioDistortion", IN, OUT),
    ("AudioEcho", IN, OUT),
    ("AudioEqualizer", IN, OUT),
    ("AudioFader", IN, OUT),
    ("AudioFilter", IN, OUT),
    ("AudioFlanger", IN, OUT),
    ("AudioGate", IN, OUT),
    ("AudioLimiter", IN, OUT),
    ("AudioPitchShifter", IN, OUT),
    ("AudioReverb", IN, OUT),
    ("AudioTremolo", IN, OUT),
    ("AudioCompressor", &["Input", "Sidechain"], OUT),
    ("AudioChannelMixer", channels!("Input"), OUT),
    ("AudioChannelSplitter", IN, channels!("Output")),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Edge {
    source: String,
    output: &'static str,
    target: String,
    input: &'static str,
}

fn endpoint(w: &World, wire: &str, source: bool) -> Option<(String, &'static str)> {
    let (prop, pin, default) = if source {
        ("SourceInstance", "SourceName", "Output")
    } else {
        ("TargetInstance", "TargetName", "Input")
    };
    let id = world::ref_id(&world::get_property_from_world(w, wire, prop).ok()?)?;
    if !w.nodes.is_live(&id) {
        return None;
    }
    let class = w.nodes.class_name(&id)?;
    let (_, ins, outs) = PORTS.iter().find(|p| p.0 == class)?;
    let name = world::get_property_from_world(w, wire, pin).ok();
    let name = name.as_ref().and_then(Json::as_str).unwrap_or(default);
    let options = if source { outs } else { ins };
    Some((id, options.iter().copied().find(|p| *p == name)?))
}

fn candidate(w: &World, wire: &str) -> Option<Edge> {
    if !w.nodes.is_live(wire) {
        return None;
    }
    let (source, output) = endpoint(w, wire, true)?;
    let (target, input) = endpoint(w, wire, false)?;
    // Only the video source supplies frames. Ordinary audio sources must
    // not turn a video input into a connected wire.
    if w.nodes.class_name(&target) == Some("VideoDisplay")
        && w.nodes.class_name(&source) != Some("VideoPlayer")
    {
        return None;
    }
    (source != target).then_some(Edge {
        source,
        output,
        target,
        input,
    })
}

// Immutable wire order keeps signal and mix ordering deterministic. Each
// direction costs four bytes per accepted wire, only when first queried.
struct Graph {
    wires: Box<[(String, Edge)]>,
    by_target: OnceCell<Box<[u32]>>,
    by_source: OnceCell<Box<[u32]>>,
}

impl FromIterator<(String, Edge)> for Graph {
    fn from_iter<T: IntoIterator<Item=(String, Edge)>>(iter: T) -> Self {
        let mut wires: Box<[_]> = iter.into_iter().collect();
        wires.sort_unstable_by(|a,b| a.0.cmp(&b.0));
        Self { wires, by_target: OnceCell::new(), by_source: OnceCell::new() }
    }
}

impl Graph {
    fn get(&self, id: &str) -> Option<&Edge> {
        self.wires.binary_search_by(|(wire,_)| wire.as_str().cmp(id))
            .ok().map(|i| &self.wires[i].1)
    }

    fn index(&self, source: bool) -> &[u32] {
        let slot = if source { &self.by_source } else { &self.by_target };
        slot.get_or_init(|| {
            #[cfg(test)]
            INDEX_BUILDS.with(|n| n.set(n.get()+1));
            // The world's node limit is well below u32::MAX.
            let mut order: Box<[_]> = (0..self.wires.len() as u32).collect();
            order.sort_unstable_by_key(|&i| (self.endpoint(i,source),i));
            order
        })
    }

    fn endpoint(&self, i: u32, source: bool) -> &str {
        let edge = &self.wires[i as usize].1;
        if source { &edge.source } else { &edge.target }
    }

    fn at(&self, id: &str, source: bool) -> impl Iterator<Item=&(String, Edge)> {
        let order = self.index(source);
        let start = order.partition_point(|&i| self.endpoint(i,source) < id);
        let rest = &order[start..];
        let count = rest.partition_point(|&i| self.endpoint(i,source) == id);
        rest[..count].iter().map(|&i| &self.wires[i as usize])
    }
}

pub(super) struct Snapshot(Rc<Graph>);

/// Snapshot only live input edges, including the graph's cycle rejection.
pub(super) fn audio_inputs(lua: &Lua, ctx: &WorldRef) -> Snapshot {
    Snapshot(graph(lua, ctx))
}
impl Snapshot {
    pub(super) fn inputs(&self, id: &str) -> impl Iterator<Item = (&str, &'static str, &'static str)> {
        self.0.at(id,false).map(|(_,edge)| (edge.source.as_str(), edge.input, edge.output))
    }

    pub(super) fn targets(&self) -> impl Iterator<Item=&str> {
        let mut previous = None;
        self.0.index(false).iter().filter_map(move |&i| {
            let id = self.0.endpoint(i,false);
            (previous.replace(id) != Some(id)).then_some(id)
        })
    }
}
struct Cache {
    owner: Weak<RefCell<World>>,
    epoch: u64,
    marks: Option<(world::SyncCursor, world::HeaderMark)>,
    edges: Rc<Graph>,
}

impl Cache {
    fn unchanged(&self, w: &World) -> bool {
        let Some((cursor, headers)) = self.marks else { return false };
        // Pins and endpoint references live on Wire. Endpoint volume,
        // motion and other property edits cannot change the graph.
        let mut wire_edit = false;
        let known = w.nodes.general_changes_since(cursor, |id| {
            if !wire_edit && w.nodes.class_name(id) == Some("Wire") {
                // Renames and attributes leave the selected pins unchanged.
                wire_edit = candidate(w, id).as_ref() != self.edges.get(id);
            }
        });
        // Include late endpoints and removals, even if the old node no
        // longer has a class. An expired journal always forces a rebuild.
        known && !wire_edit && w.nodes.header_changes_since(headers, |id| {
            match w.nodes.class_name(id) {
                None => true,
                Some("Wire") => self.edges.get(id).is_none(),
                Some(class) if affects(class) => true,
                // A create can reuse the ID of a wire or endpoint.
                Some(_) => self.edges.get(id).is_some()
                    || self.edges.at(id, true).next().is_some()
                    || self.edges.at(id, false).next().is_some(),
            }
        }) == Some(false)
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static INDEX_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Default)]
struct Junction<'a> {
    incoming: bool,
    outgoing: Vec<&'a str>,
}

// A loop needs both a way out of the target and a way into the source.
// Check both ends so building a long chain is cheap in either direction.
fn closes_cycle<'a>(
    paths: &HashMap<&'a str, Junction<'a>>,
    edge: &'a Edge,
    todo: &mut Vec<&'a str>,
    seen: &mut HashSet<&'a str>,
) -> bool {
    if !paths.get(edge.source.as_str()).is_some_and(|n| n.incoming)
        || !paths
            .get(edge.target.as_str())
            .is_some_and(|n| !n.outgoing.is_empty())
    {
        return false;
    }
    todo.clear();
    seen.clear();
    todo.push(&edge.target);
    while let Some(next) = todo.pop() {
        #[cfg(test)]
        VISITS.with(|count| count.set(count.get() + 1));
        if next == edge.source {
            return true;
        }
        if seen.insert(next) {
            if let Some(node) = paths.get(next) {
                todo.extend(node.outgoing.iter().copied());
            }
        }
    }
    false
}

fn build(w: &World, previous: Option<&Graph>) -> Graph {
    let mut edges = w
        .nodes
        .class_ids_unordered(&["Wire"])
        .into_iter()
        .filter_map(|wire| {
            let edge = candidate(w, &wire)?;
            let new = previous.and_then(|old| old.get(&wire)) != Some(&edge);
            let rev = w.nodes.local_revision(&wire).unwrap_or_default();
            Some((new, rev, wire, edge))
        })
        .collect::<Vec<_>>();
    // A subset of the last accepted graph is acyclic, even after removals.
    if edges.iter().all(|e| !e.0) {
        return edges
            .into_iter()
            .map(|(_, _, wire, edge)| (wire, edge))
            .collect();
    }
    // Keep connected paths first, including after unrelated writes to a Wire.
    // For an initial graph, process received wires deterministically and
    // then local edits oldest first. Only reject the edge closing each cycle.
    edges.sort_unstable_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
    let mut paths = HashMap::<&str, Junction>::new();
    let mut todo = Vec::new();
    let mut seen = HashSet::new();
    let mut accepted = Vec::with_capacity(edges.len());
    for (new, _, _, edge) in &edges {
        let valid = !new || !closes_cycle(&paths, edge, &mut todo, &mut seen);
        if valid {
            paths
                .entry(&edge.source)
                .or_default()
                .outgoing
                .push(&edge.target);
            paths.entry(&edge.target).or_default().incoming = true;
        }
        accepted.push(valid);
    }
    edges
        .into_iter()
        .zip(accepted)
        .filter_map(|((_, _, wire, edge), ok)| ok.then_some((wire, edge)))
        .collect()
}

fn graph(lua: &Lua, ctx: &WorldRef) -> Rc<Graph> {
    let w = ctx.borrow();
    let epoch = w.nodes.epoch();
    let owner = Rc::downgrade(ctx);
    let old = lua
        .app_data_ref::<Cache>()
        .filter(|cache| cache.owner.ptr_eq(&owner));
    if let Some(cache) = old.as_ref().filter(|cache| cache.epoch == epoch) {
        return cache.edges.clone();
    }
    let edges = match old.as_ref() {
        Some(cache) if cache.unchanged(&w) => cache.edges.clone(),
        _ => Rc::new(build(&w, old.as_ref().map(|cache| cache.edges.as_ref()))),
    };
    // Don't start a mutation journal for worlds with no connected wires.
    let marks = (!edges.wires.is_empty()).then(|| (w.nodes.sync_cursor(),w.nodes.header_mark()));
    drop(old);
    lua.set_app_data(Cache {
        owner,
        epoch,
        marks,
        edges: edges.clone(),
    });
    edges
}

struct Observed;
pub(super) fn watch_signal(lua: &Lua, ctx: &WorldRef, id: &str, key: &str) {
    if key == "WiringChanged"
        || (matches!(key, "Changed" | "property:Connected")
            && ctx.borrow().nodes.class_name(id) == Some("Wire"))
    {
        lua.set_app_data(Observed);
    }
}

fn watched(lua: &Lua) -> bool {
    lua.app_data_ref::<Observed>().is_some()
}
fn affects(class: &str) -> bool {
    // Video endpoints use the same wire graph and disconnect signals.
    class == "Wire" || PORTS.iter().any(|p| p.0 == class)
}
pub(super) fn before_edit(
    lua: &Lua,
    ctx: &WorldRef,
    class: Option<&str>,
    key: &str,
) -> Option<Snapshot> {
    (class == Some("Wire")
        && matches!(
            key,
            "SourceName" | "SourceInstance" | "TargetName" | "TargetInstance"
        )
        && watched(lua))
    .then(|| Snapshot(graph(lua, ctx)))
}
pub(super) fn before_destroy(lua: &Lua, ctx: &WorldRef, ids: &[String]) -> Option<Snapshot> {
    if !watched(lua) {
        return None;
    }
    let w = ctx.borrow();
    ids.iter()
        .any(|id| w.nodes.class_name(id).is_some_and(affects))
        .then(|| Snapshot(graph(lua, ctx)))
}
// An Actor can refresh directly from the root without an action journal.
pub(super) fn before_actor_sync(lua: &Lua, ctx: &WorldRef) -> Option<Snapshot> {
    watched(lua).then(|| Snapshot(graph(lua, ctx)))
}

pub(super) fn before_delta(
    lua: &Lua,
    ctx: &WorldRef,
    actions: &[Json],
    seq: u64,
) -> Option<Snapshot> {
    if !watched(lua) {
        return None;
    }
    let w = ctx.borrow();
    actions
        .iter()
        .any(|a| {
            a["sequence"].as_u64().unwrap_or(0) > seq
                && match a["kind"].as_str() {
                    Some("remove" | "destroy") => true, // any subtree can contain a wire
                    Some("create") => a["node"]["class_name"].as_str().is_some_and(affects)
                        || a["node"]["id"].as_str().and_then(|id| w.nodes.class_name(id)).is_some_and(affects),
                    Some("set" | "set_property") => {
                        a["id"].as_str().and_then(|id| w.nodes.class_name(id)) == Some("Wire")
                    }
                    _ => false,
                }
        })
        .then(|| Snapshot(graph(lua, ctx)))
}

fn notify(lua: &Lua, ctx: &WorldRef, wire: &str, edge: &Edge, connected: bool) -> Result<()> {
    for (id, pin, other) in [
        (&edge.source, edge.output, &edge.target),
        (&edge.target, edge.input, &edge.source),
    ] {
        if ctx.borrow().nodes.is_live(id) && signals::has_receivers(lua, ctx, id, "WiringChanged")?
        {
            signals::fire(
                lua,
                ctx,
                id,
                "WiringChanged",
                MultiValue::from_vec(vec![
                    Value::Boolean(connected),
                    Value::String(lua.create_string(pin)?),
                    world::instance(lua, ctx, wire)?,
                    world::instance(lua, ctx, other)?,
                ]),
            )?;
        }
    }
    Ok(())
}

pub(super) fn publish(lua: &Lua, ctx: &WorldRef, old: Option<Snapshot>) -> Result<()> {
    let Some(Snapshot(before)) = old else {
        return Ok(());
    };
    let after = graph(lua, ctx);
    if Rc::ptr_eq(&before, &after) {
        return Ok(());
    }
    // Both snapshots are sorted by wire ID. Trim unchanged runs once,
    // then merge in each direction so all disconnects precede connects.
    let mut old = before.wires.as_ref();
    let mut new = after.wires.as_ref();
    let prefix = old.iter().zip(new).take_while(|(a,b)| a == b).count();
    old = &old[prefix..];
    new = &new[prefix..];
    let suffix = old.iter().rev().zip(new.iter().rev()).take_while(|(a,b)| a == b).count();
    old = &old[..old.len()-suffix];
    new = &new[..new.len()-suffix];
    for (connected, current, mut other) in [(false,old,new),(true,new,old)] {
        for (wire, edge) in current {
            while other.first().is_some_and(|(id,_)| id < wire) {
                other = &other[1..];
            }
            if let Some((_, peer)) = other.first().filter(|(id,_)| id == wire) {
                // Retargeting changes the peers but not Wire.Connected.
                if peer == edge { continue; }
            } else if connected || ctx.borrow().nodes.live_class_name(wire) == Some("Wire") {
                world::emit_property_changed_direct(lua, ctx, wire, "Connected")?;
            }
            notify(lua, ctx, wire, edge, connected)?;
        }
    }
    Ok(())
}

fn connected_wires(lua: &Lua, ctx: &WorldRef, id: &str, args: MultiValue) -> Result<MultiValue> {
    let Some(Value::String(pin)) = args.front() else {
        return Err(mlua::Error::RuntimeError(
            "GetConnectedWires expects a pin name".into(),
        ));
    };
    let pin = pin.as_bytes();
    let out = lua.create_table()?;
    let w = ctx.borrow();
    let class = w.nodes.class_name(id);
    let Some((_,inputs,outputs)) = PORTS.iter().find(|p| Some(p.0)==class) else {
        return Ok(MultiValue::from_vec(vec![Value::Table(out)]));
    };
    let source = outputs.iter().any(|p| p.as_bytes()==pin.as_ref());
    if !source && !inputs.iter().any(|p| p.as_bytes()==pin.as_ref()) {
        return Ok(MultiValue::from_vec(vec![Value::Table(out)]));
    }
    drop(w);
    for (wire, edge) in graph(lua, ctx).at(id,source) {
        let name = if source { edge.output } else { edge.input };
        if name.as_bytes() == pin.as_ref() {
            out.raw_push(world::instance(lua, ctx, wire)?)?;
        }
    }
    Ok(MultiValue::from_vec(vec![Value::Table(out)]))
}

pub(super) fn install(ctx: &WorldRef) {
    for &(class, inputs, outputs) in PORTS {
        for (name, pins) in [("GetInputPins", inputs), ("GetOutputPins", outputs)] {
            world::register_method_closure(ctx, class, name, move |lua, _, _, _| {
                let out = lua.create_sequence_from(pins.iter().copied())?;
                Ok(MultiValue::from_vec(vec![Value::Table(out)]))
            });
        }
        world::register_method(ctx, class, "GetConnectedWires", connected_wires);
    }
    world::register_class_keyed_getter(ctx, "Wire", "Connected", |lua, ctx, id, _| {
        Ok(Some(Value::Boolean(graph(lua, ctx).get(id).is_some())))
    });
}
