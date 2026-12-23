//! Bounded selector evaluation shared by QueryDescendants and live collections.
use super::{get_property, instance, WorldRef};
use crate::rust_host::joint_graph;
use mlua::{Lua, Table};
use serde_json::{json, Value as Json};

#[derive(Clone)]
enum Filter {
    All,
    Class(String),
    Name(String),
    Tag(String),
    Property(String, Comparison),
    Attribute(String, Comparison),
    Not(Vec<Vec<Step>>),
    Has(Vec<Vec<Step>>),
    InRadius(f64, Vec<Vec<Step>>),
}

#[derive(Clone)]
enum Comparison {
    Present,
    Equal(Json),
    Numeric {
        limit: f64,
        greater: bool,
        inclusive: bool,
    },
}

impl Comparison {
    fn matches(&self, value: &Json) -> bool {
        match self {
            Self::Present => true,
            Self::Equal(expected) => json_equal(value, expected),
            Self::Numeric {
                limit,
                greater,
                inclusive,
            } => value.as_f64().or_else(|| match value.get("$number")?.as_str()? {
                "inf" => Some(f64::INFINITY),
                "-inf" => Some(f64::NEG_INFINITY),
                _ => None,
            }).is_some_and(|v| {
                *inclusive && v == *limit || if *greater { v > *limit } else { v < *limit }
            }),
        }
    }
}
#[derive(Clone)]
struct Step {
    direct: bool,
    filters: Vec<Filter>,
}

struct Parser {
    chars: Vec<char>,
    at: usize,
    filters: usize,
    steps: usize,
}
impl Parser {
    fn new(text: &str) -> Result<Self, String> {
        if text.is_empty() || text.len() > 4096 || text.contains('\0') {
            return Err("selector must be nonempty UTF-8 of at most 4096 bytes without NUL".into());
        }
        Ok(Self {
            chars: text.chars().collect(),
            at: 0,
            filters: 0,
            steps: 0,
        })
    }
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }
    fn ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.at += 1;
        }
    }
    fn err<T>(&self) -> Result<T, String> {
        Err(format!(
            "invalid or unsupported selector near byte {}",
            self.at + 1
        ))
    }
    fn ident_char(c: char) -> bool {
        c.is_alphanumeric() || matches!(c, '_' | '-') || !c.is_ascii()
    }
    fn identifier(&mut self) -> Result<String, String> {
        let start = self.at;
        while self.peek().is_some_and(Self::ident_char) {
            self.at += 1;
        }
        if start == self.at {
            return self.err();
        }
        Ok(self.chars[start..self.at].iter().collect())
    }
    fn quoted(&mut self) -> Result<String, String> {
        let q = self
            .peek()
            .ok_or_else(|| format!("invalid selector near byte {}", self.at + 1))?;
        self.at += 1;
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.at += 1;
            if c == q {
                return Ok(out);
            }
            if c == '\\' {
                let Some(e) = self.peek() else {
                    return self.err();
                };
                self.at += 1;
                out.push(match e {
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    '\\' | '\'' | '"' => e,
                    _ => return self.err(),
                });
            } else {
                out.push(c)
            }
        }
        self.err()
    }
    fn literal(&mut self) -> Result<Json, String> {
        match self.peek() {
            Some('\'' | '"') => return self.quoted().map(Json::String),
            Some(_) => {}
            None => return self.err(),
        };
        let start = self.at;
        while self
            .peek()
            .is_some_and(|c| !c.is_whitespace() && c != ']' && c != ')' && c != ',')
        {
            self.at += 1;
        }
        let t: String = self.chars[start..self.at].iter().collect();
        if t == "true" {
            return Ok(json!(true));
        }
        if t == "false" {
            return Ok(json!(false));
        }
        if t == "nil" || t.is_empty() {
            return self.err();
        }
        if let Ok(n) = t.parse::<f64>() {
            if n.is_finite() {
                return Ok(json!(n));
            }
            return self.err();
        }
        if t.chars().all(Self::ident_char) {
            Ok(json!(t))
        } else {
            self.err()
        }
    }
    fn filter(&mut self, depth: usize) -> Result<Filter, String> {
        self.filters += 1;
        if self.filters > 128 {
            return Err("selector filter limit exceeded".into());
        }
        match self.peek() {
            Some('*') => {
                self.at += 1;
                Ok(Filter::All)
            }
            Some('.') | Some('#') => {
                let ch = self.peek().unwrap();
                self.at += 1;
                let name = self.identifier()?;
                Ok(if ch == '.' {
                    Filter::Tag(name)
                } else {
                    Filter::Name(name)
                })
            }
            Some('[') => {
                self.at += 1;
                self.ws();
                let attr = if self.peek() == Some('$') {
                    self.at += 1;
                    true
                } else {
                    false
                };
                let name = self.identifier()?;
                self.ws();
                let val = match self.peek() {
                    Some('=') => {
                        self.at += 1;
                        self.ws();
                        Comparison::Equal(self.literal()?)
                    }
                    Some(op @ ('>' | '<')) => {
                        self.at += 1;
                        let inclusive = self.peek() == Some('=');
                        self.at += usize::from(inclusive);
                        self.ws();
                        let Some(limit) = self.literal()?.as_f64() else {
                            return self.err();
                        };
                        Comparison::Numeric {
                            limit,
                            greater: op == '>',
                            inclusive,
                        }
                    }
                    _ if attr => Comparison::Present,
                    _ => return self.err(),
                };
                self.ws();
                if self.peek() != Some(']') {
                    return self.err();
                }
                self.at += 1;
                Ok(if attr {
                    Filter::Attribute(name, val)
                } else {
                    Filter::Property(name, val)
                })
            }
            Some(':') => {
                self.at += 1;
                let name = self.identifier()?;
                if !matches!(name.as_str(), "not" | "has" | "in-radius") || self.peek() != Some('(')
                {
                    return self.err();
                }
                self.at += 1;
                let radius = if name == "in-radius" {
                    self.ws();
                    let Some(r) = self.literal()?.as_f64() else {
                        return self.err();
                    };
                    self.ws();
                    if !(0.0..=f64::from(f32::MAX)).contains(&r) || self.peek() != Some(',') {
                        return self.err();
                    }
                    self.at += 1;
                    Some(r)
                } else {
                    None
                };
                let nested = self.list(depth + 1, Some(')'))?;
                if self.peek() != Some(')') {
                    return self.err();
                }
                self.at += 1;
                Ok(if let Some(r) = radius {
                    Filter::InRadius(r, nested)
                } else if name == "not" {
                    Filter::Not(nested)
                } else {
                    Filter::Has(nested)
                })
            }
            _ => self.identifier().map(Filter::Class),
        }
    }
    fn chain(&mut self, depth: usize) -> Result<Vec<Step>, String> {
        let mut out = Vec::new();
        let mut direct = false;
        if self.peek() == Some('>') {
            self.at += 1;
            if self.peek() == Some('>') {
                self.at += 1;
                direct = false
            } else {
                direct = true
            }
            self.ws()
        }
        loop {
            self.steps += 1;
            if self.steps > 64 {
                return Err("selector step limit exceeded".into());
            }
            if self.peek().is_none() || matches!(self.peek(), Some(',' | ')' | '>')) {
                return self.err();
            }
            let mut step = Step {
                direct,
                filters: vec![self.filter(depth)?],
            };
            while matches!(self.peek(), Some('.' | '#' | '[' | ':')) {
                step.filters.push(self.filter(depth)?)
            }
            out.push(step);
            self.ws();
            if self.peek() != Some('>') {
                break;
            }
            self.at += 1;
            direct = true;
            if self.peek() == Some('>') {
                self.at += 1;
                direct = false
            }
            self.ws()
        }
        Ok(out)
    }
    fn list(&mut self, depth: usize, stop: Option<char>) -> Result<Vec<Vec<Step>>, String> {
        if depth > 8 {
            return Err("selector nesting limit exceeded".into());
        }
        let mut out = Vec::new();
        self.ws();
        loop {
            out.push(self.chain(depth)?);
            self.ws();
            if self.peek() == Some(',') {
                self.at += 1;
                self.ws();
                continue;
            }
            if stop.is_some() && self.peek() != stop {
                return self.err();
            }
            break;
        }
        Ok(out)
    }
    fn parse(mut self) -> Result<Vec<Vec<Step>>, String> {
        let list = self.list(0, None)?;
        if self.at != self.chars.len() {
            return self.err();
        }
        Ok(list)
    }
}

// Balanced spatial partition, stored in the point array. Each median
// splits on the widest axis of its subtree, so flat levels and vertical
// stacks don't degenerate into a full scan. Small leaves stay unsorted.
struct RadiusIndex {
    points: Vec<[f64; 3]>,
    axes: Vec<u8>,
}

impl RadiusIndex {
    const LEAF: usize = 12;

    fn new(mut points: Vec<[f64; 3]>) -> Self {
        let mut axes = vec![0; points.len()];
        Self::partition(&mut points, &mut axes);
        Self { points, axes }
    }

    fn partition(points: &mut [[f64; 3]], axes: &mut [u8]) {
        if points.len() <= Self::LEAF {
            return;
        }
        let mut lo = points[0];
        let mut hi = lo;
        for p in &points[1..] {
            for i in 0..3 {
                lo[i] = lo[i].min(p[i]);
                hi[i] = hi[i].max(p[i]);
            }
        }
        let mut axis = 0;
        for i in 1..3 {
            if hi[i] - lo[i] > hi[axis] - lo[axis] {
                axis = i;
            }
        }
        let mid = points.len() / 2;
        let (left, _, right) = points.select_nth_unstable_by(mid, |a, b| a[axis].total_cmp(&b[axis]));
        axes[mid] = axis as u8;
        Self::partition(left, &mut axes[..mid]);
        Self::partition(right, &mut axes[mid + 1..]);
    }

    fn search(
        points: &[[f64; 3]], axes: &[u8], p: [f64; 3], squared: f64, work: &mut usize,
    ) -> Result<bool, String> {
        let mut inside = |q: &[f64; 3]| {
            *work += 1;
            if *work > 2_000_000 {
                return Err("selector work limit exceeded".to_owned());
            }
            Ok((0..3).map(|i| (p[i] - q[i]).powi(2)).sum::<f64>() <= squared)
        };
        if points.len() <= Self::LEAF {
            for q in points {
                if inside(q)? {
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        let mid = points.len() / 2;
        if inside(&points[mid])? {
            return Ok(true);
        }
        let axis = axes[mid] as usize;
        let delta = p[axis] - points[mid][axis];
        let left = (&points[..mid], &axes[..mid]);
        let right = (&points[mid + 1..], &axes[mid + 1..]);
        let (near, far) = if delta < 0.0 { (left, right) } else { (right, left) };
        Ok(Self::search(near.0, near.1, p, squared, work)?
            || delta * delta <= squared && Self::search(far.0, far.1, p, squared, work)?)
    }
}

#[cfg(test)]
#[test]
fn radius_index_matches_exhaustive_search() {
    let points: Vec<_> = (0..513).map(|i| [
        (i % 19) as f64 - 9.0,
        (i * 11 % 37) as f64 - 18.0,
        (i * 13 % 17) as f64 - 8.0,
    ]).collect();
    for sample in [vec![], vec![[0.0; 3]; 64], points] {
        let index = RadiusIndex::new(sample.clone());
        for i in 0..128 {
            let p = [(i % 15) as f64 - 7.0, (i % 31) as f64 - 15.0, (i % 13) as f64 - 6.0];
            for squared in [0.0, 0.25, 1.0, 2.0, 9.0, 25.0] {
                let expected = sample.iter().any(|q| {
                    (0..3).map(|j| (p[j] - q[j]).powi(2)).sum::<f64>() <= squared
                });
                let found = RadiusIndex::search(&index.points, &index.axes, p, squared, &mut 0).unwrap();
                assert_eq!(found, expected, "{p:?}, squared={squared}");
            }
        }
    }
}

/// Selector evaluation over the live hierarchy. Relations are read from the
/// world's child index as they are needed, instead of copying the parent and
/// children of every node in the world into maps for each query.
struct Eval<'a> {
    ctx: &'a WorldRef,
    // A live query may see a partially streamed instance. Treat an unknown
    // field as not yet matching, without failing an unrelated world edit.
    live: bool,
    work: usize,
    matches: std::collections::HashMap<(String, String, usize, usize), bool>,
    nearby: std::collections::HashMap<(String, usize), RadiusIndex>,
}
impl Eval<'_> {
    fn tick(&mut self) -> Result<(), String> {
        self.work += 1;
        if self.work > 2_000_000 {
            Err("selector work limit exceeded".into())
        } else {
            Ok(())
        }
    }
    /// A node's parent in the live hierarchy: neither may be destroyed.
    fn parent(&self, id: &str) -> Option<String> {
        let w = self.ctx.borrow();
        w.nodes.live_parent(id).filter(|p| w.nodes.is_live(p))
    }
    /// The live children of `id`, in world order.
    fn children(&self, id: &str) -> Vec<String> {
        let children = {
            let w = self.ctx.borrow();
            w.nodes.children(id, &w.node_order)
        };
        children
            .into_iter()
            .filter(|child| self.parent(child).as_deref() == Some(id))
            .collect()
    }
    fn descendants(&mut self, root: &str) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::from([root.to_owned()]);
        let mut pending = Vec::new();
        pending.extend(self.children(root).into_iter().rev());
        while let Some(id) = pending.pop() {
            self.tick()?;
            if !seen.insert(id.clone()) {
                continue;
            }
            pending.extend(self.children(&id).into_iter().rev());
            out.push(id);
            if out.len() > 100_000 {
                return Err("descendant limit exceeded".into());
            }
        }
        Ok(out)
    }
    // Position is meaningful for parts and models. Build a range index once
    // per inner selector and scope, not one subtree walk per candidate.
    fn point(&self, id: &str) -> Option<[f64; 3]> {
        if !super::is_a(self.ctx, id, "BasePart") && !super::is_a(self.ctx, id, "Model") {
            return None;
        }
        let p = super::super::movement::spatial_frame(self.ctx, id)?.position;
        p.iter().all(|v| v.is_finite()).then_some(p)
    }
    fn in_radius(
        &mut self,
        id: &str,
        radius: f64,
        list: &[Vec<Step>],
        scope: &str,
    ) -> Result<bool, String> {
        let Some(p) = self.point(id) else {
            return Ok(false);
        };
        let key = (scope.to_owned(), list.as_ptr() as usize);
        if !self.nearby.contains_key(&key) {
            let mut points = Vec::new();
            for other in self.descendants(scope)? {
                if self.match_list(&other, list, scope)? {
                    if let Some(q) = self.point(&other) {
                        points.push(q);
                    }
                }
            }
            self.nearby.insert(key.clone(), RadiusIndex::new(points));
        }
        let index = &self.nearby[&key];
        RadiusIndex::search(&index.points, &index.axes, p, radius * radius, &mut self.work)
    }
    fn match_filter(&mut self, id: &str, f: &Filter, scope: &str) -> Result<bool, String> {
        self.tick()?;
        match f {
            Filter::All => Ok(self.ctx.borrow().nodes.contains_key(id)),
            Filter::Class(c) => {
                let w = self.ctx.borrow();
                let Some(class) = w.nodes.class_name(id) else {
                    return Ok(false);
                };
                Ok(class == c
                    || c == "Instance"
                    || c == "Object"
                    || super::class_chain(class).iter().any(|p| p == c))
            }
            Filter::Name(n) => Ok(self.ctx.borrow().nodes.name_matches(id, n)),
            Filter::Tag(t) => Ok(self.ctx.borrow().nodes.has_tag(id, t)),
            Filter::Property(key, expected) => {
                let class = {
                    let w = self.ctx.borrow();
                    let Some(class) = w.nodes.class_name(id) else {
                        return Ok(false);
                    };
                    class.to_owned()
                };
                let key = super::canonical_member(&class, key);
                let value = if matches!(key, "Mass" | "AssemblyMass") && super::class_is_a(&class, "BasePart") {
                    crate::rust_host::geometry::query_mass(self.ctx, id, key, &mut self.work)
                } else if joint_graph::derived_property(self.ctx, id, key) {
                    joint_graph::derived_value(self.ctx, id, key, &mut self.work)
                } else {
                    get_property(self.ctx, id, key)
                };
                if self.work > 2_000_000 {
                    return Err("selector work limit exceeded".into());
                }
                match value {
                    Ok(value) => Ok(expected.matches(&value)),
                    Err(_) if !self.live && property_is_known(&class, &key) => {
                        Err("query property is unavailable in this snapshot".into())
                    }
                    Err(_) => Ok(false),
                }
            }
            Filter::Attribute(key, expected) => {
                let (attr_val, attrs_known) = {
                    let w = self.ctx.borrow();
                    let Some(known) = w.nodes.attributes_known(id) else {
                        return Ok(false);
                    };
                    (w.nodes.attribute(id, key), known)
                };
                match attr_val {
                    Some(v) if !v.is_null() => Ok(expected.matches(&v)),
                    Some(_) | None if !attrs_known && !self.live => {
                        Err("query attribute state is unavailable in this snapshot".into())
                    }
                    _ => Ok(false),
                }
            }
            Filter::InRadius(radius, list) => self.in_radius(id, *radius, list, scope),
            Filter::Not(list) => {
                if !self.ctx.borrow().nodes.contains_key(id) {
                    return Ok(false);
                }
                Ok(!self.match_list(id, list, scope)?)
            }
            Filter::Has(list) => {
                if !self.ctx.borrow().nodes.contains_key(id) {
                    return Ok(false);
                }
                let ids = self.descendants(id)?;
                let mut found = false;
                for child in ids {
                    if self.match_list(&child, list, id)? {
                        found = true;
                        break;
                    }
                }
                Ok(found)
            }
        }
    }
    fn match_chain(
        &mut self,
        id: &str,
        chain: &[Step],
        idx: usize,
        scope: &str,
    ) -> Result<bool, String> {
        self.tick()?;
        // Top-level candidates in a single-filter scan are visited once.
        // No need to allocate two strings per candidate to remember them.
        if idx == chain.len() - 1 {
            return self.evaluate_chain(id, chain, idx, scope);
        }
        let key = (
            id.to_owned(),
            scope.to_owned(),
            chain.as_ptr() as usize,
            idx,
        );
        if let Some(result) = self.matches.get(&key) {
            return Ok(*result);
        }
        let result = self.evaluate_chain(id, chain, idx, scope)?;
        if self.matches.len() < 131_072 {
            self.matches.insert(key, result);
        }
        Ok(result)
    }
    fn evaluate_chain(
        &mut self,
        id: &str,
        chain: &[Step],
        idx: usize,
        scope: &str,
    ) -> Result<bool, String> {
        if id == scope {
            return Ok(false);
        }
        for f in &chain[idx].filters {
            if !self.match_filter(id, f, scope)? {
                return Ok(false);
            }
        }
        let parent = self.parent(id);
        if idx == 0 {
            return Ok(!chain[0].direct || parent.as_deref() == Some(scope));
        }
        if chain[idx].direct {
            return match parent {
                Some(p) if p != scope => self.match_chain(&p, chain, idx - 1, scope),
                _ => Ok(false),
            };
        }
        let mut p = parent;
        let mut seen = std::collections::HashSet::new();
        while let Some(current) = p {
            if current == scope || !seen.insert(current.clone()) {
                break;
            }
            if self.match_chain(&current, chain, idx - 1, scope)? {
                return Ok(true);
            }
            p = self.parent(&current);
            self.tick()?
        }
        Ok(false)
    }
    fn match_list(&mut self, id: &str, list: &[Vec<Step>], scope: &str) -> Result<bool, String> {
        for chain in list {
            if self.match_chain(id, chain, chain.len() - 1, scope)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
fn json_equal(a: &Json, b: &Json) -> bool {
    if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) {
        (x - y).abs() <= f64::EPSILON
    } else {
        a == b
    }
}
fn property_is_known(class: &str, key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let mut current = Some(class);
    let mut seen = std::collections::HashSet::new();
    while let Some(c) = current {
        if !seen.insert(c.to_owned()) {
            break;
        }
        if let Some(desc) = super::constructor_class(c) {
            if desc
                .get("properties")
                .and_then(|p| p.get(key).or_else(|| p.get(&lower)))
                .is_some()
            {
                return true;
            }
            current = desc.get("parent").and_then(Json::as_str)
        } else {
            current = super::class_parents()
                .get(c)
                .and_then(|p| p.first())
                .map(String::as_str)
        }
    }
    false
}

pub(super) struct Selector(Vec<Vec<Step>>);

// Each level includes the changes of the previous level. Property
// comparisons can read computed values, so they need the complete journal.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Inputs {
    Hierarchy,
    Metadata,
    Spatial,
    Properties,
}

impl Inputs {
    pub(super) fn visit(self, world: &super::World, cursor: super::SyncCursor, mut visit: impl FnMut(&str)) -> bool {
        match self {
            Self::Hierarchy => true, // handled by the separate header log
            Self::Metadata => world.nodes.general_changes_since(cursor, visit),
            Self::Spatial => world.nodes.physics_changes_with_pose_since(cursor, |id, _| visit(id)),
            Self::Properties => world.nodes.changes_since(cursor, visit),
        }
    }
}

fn failed(e: String) -> mlua::Error {
    mlua::Error::RuntimeError(format!("QueryDescendants failed: {e}"))
}

impl Selector {
    pub(super) fn inputs(&self) -> Inputs {
        fn dependencies(list: &[Vec<Step>]) -> Inputs {
            list.iter().flatten().flat_map(|step| &step.filters).map(|filter| match filter {
                Filter::All | Filter::Name(_) | Filter::Class(_) => Inputs::Hierarchy,
                Filter::Tag(_) | Filter::Attribute(..) => Inputs::Metadata,
                Filter::Property(key, _) if matches!(key.as_str(), "Mass" | "AssemblyMass") => Inputs::Metadata,
                Filter::Property(..) => Inputs::Properties,
                Filter::Not(inner) | Filter::Has(inner) => dependencies(inner),
                Filter::InRadius(_, inner) => Inputs::Spatial.max(dependencies(inner)),
            }).max().unwrap_or(Inputs::Hierarchy)
        }
        dependencies(&self.0)
    }

    // A local filter depends only on the candidate. Ancestry, children and
    // spatial joins can invalidate other candidates, so refresh those in full.
    pub(super) fn independent(&self) -> bool {
        fn local(list: &[Vec<Step>]) -> bool {
            list.iter().all(|chain| {
                chain.len() == 1 && chain[0].filters.iter().all(|filter| match filter {
                    Filter::Not(inner) => local(inner),
                    // A material variant, welded neighbor or joint can
                    // change the result without writing to the candidate.
                    Filter::Property(key, _) if ["Mass", "AssemblyMass", "Active", "AssemblyRootPart", "AreHingesDetected"]
                        .iter().any(|name| key.eq_ignore_ascii_case(name)) => false,
                    Filter::Has(_) | Filter::InRadius(..) => false,
                    _ => true,
                })
            })
        }
        local(&self.0)
    }

    pub(super) fn matches_one(&self, ctx: &WorldRef, root: &str, id: &str) -> mlua::Result<bool> {
        let under = {
            let w = ctx.borrow();
            let mut cursor = std::borrow::Cow::Borrowed(id);
            let mut found = false;
            for _ in 0..4096 {
                let Some(parent) = w.nodes.live_parent_str(&cursor) else {
                    break;
                };
                if parent == root {
                    found = true;
                    break;
                }
                cursor = parent;
            }
            found
        };
        if !under {
            return Ok(false);
        }
        let mut eval = Eval {
            ctx,
            live: true,
            work: 0,
            matches: Default::default(),
            nearby: Default::default(),
        };
        eval.match_list(id, &self.0, root).map_err(failed)
    }

    pub(super) fn parse(text: &str) -> mlua::Result<Self> {
        Parser::new(text)
            .and_then(Parser::parse)
            .map(Self)
            .map_err(failed)
    }
    pub(super) fn select(
        &self,
        ctx: &WorldRef,
        root: &str,
        live: bool,
    ) -> mlua::Result<Vec<String>> {
        let (work, root_live) = {
            let w = ctx.borrow();
            let root_live = w.nodes.is_live(root);
            (w.node_order.len(), root_live)
        };
        if work > 2_000_000 {
            return Err(mlua::Error::RuntimeError(
                "QueryDescendants failed: selector work limit exceeded".into(),
            ));
        }
        let mut eval = Eval {
            ctx,
            live,
            work,
            matches: std::collections::HashMap::new(),
            nearby: std::collections::HashMap::new(),
        };
        let ids = if root_live {
            eval.descendants(root).map_err(failed)?
        } else {
            Vec::new()
        };
        let mut selected = Vec::new();
        for id in ids {
            if eval.match_list(&id, &self.0, root).map_err(failed)? {
                selected.push(id)
            }
        }
        Ok(selected)
    }
}

pub(super) fn query(lua: &Lua, ctx: &WorldRef, root: &str, selector: &str) -> mlua::Result<Table> {
    let selected = Selector::parse(selector)?.select(ctx, root, false)?;
    let table = lua.create_table_with_capacity(selected.len(), 0)?;
    for (i, id) in selected.iter().enumerate() {
        table.raw_set(i + 1, instance(lua, ctx, id)?)?
    }
    Ok(table)
}
