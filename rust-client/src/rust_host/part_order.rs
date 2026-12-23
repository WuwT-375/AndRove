//! Keep only receipt-order positions, never instances, geometry or properties.
//! A typical chunk of adjacent parts takes a single range. The two lists
//! provide a stable local-character-first partition without sorting.
use super::{world, MAX_DEPTH};
use std::ops::Range;

#[derive(Default)]
struct Runs(Vec<Range<usize>>);

impl Runs {
    fn append(&mut self, index: usize) {
        if let Some(last) = self.0.last_mut().filter(|last| last.end == index) {
            last.end += 1;
        } else {
            self.0.push(index..index + 1);
        }
    }

    fn ids<'a>(&'a self, w: &'a world::World) -> impl Iterator<Item = &'a str> {
        self.0
            .iter()
            .flat_map(move |range| w.header_order_from(range.start).take(range.len()))
    }
}

pub(in crate::rust_host) struct PartOrder {
    header: u64,
    order: u64,
    len: usize,
    workspace: Box<str>,
    character: Option<Box<str>>,
    own: Runs,
    rest: Runs,
    pub(super) count: usize,
}

impl PartOrder {
    pub(super) fn get<'a>(
        slot: &'a mut Option<Box<Self>>,
        w: &world::World,
        workspace: &str,
        character: Option<&str>,
    ) -> &'a Self {
        let header = w.nodes.header_epoch();
        if !slot.as_ref().is_some_and(|x| {
            x.header == header
                && x.order == w.order_epoch
                && x.len == w.order_len()
                && x.workspace.as_ref() == workspace
                && x.character.as_deref() == character
        }) {
            *slot = None;
            let mut next = Box::new(Self {
                header,
                order: w.order_epoch,
                len: w.order_len(),
                workspace: workspace.into(),
                character: character.map(Into::into),
                own: Runs::default(),
                rest: Runs::default(),
                count: 0,
            });
            for (index, id) in w.header_order().enumerate() {
                let Some((class, true, mut parent)) = w.nodes.ancestry_header(id) else {
                    continue;
                };
                // Terrain is a BasePart but its extents are not a solid block.
                if class == "Terrain" || !world::class_is_a_pub(class, "BasePart") {
                    continue;
                }
                let mut own = character == Some(id);
                for _ in 0..MAX_DEPTH {
                    let Some(ancestor) = parent else { break };
                    let key = ancestor.as_ref();
                    own |= character == Some(key);
                    if key == workspace {
                        if own {
                            next.own.append(index)
                        } else {
                            next.rest.append(index)
                        }
                        next.count += 1;
                        break;
                    }
                    parent = w.nodes.live_parent_str(key);
                }
            }
            *slot = Some(next);
        }
        slot.as_deref().unwrap()
    }

    pub(super) fn parts<'a>(
        &'a self,
        w: &'a world::World,
    ) -> impl Iterator<Item = (&'a str, bool)> {
        self.own
            .ids(w)
            .map(|id| (id, true))
            .chain(self.rest.ids(w).map(|id| (id, false)))
    }
    pub(super) fn cacheable(&self) -> bool {
        // Never retain an unbounded list for a fragmented hierarchy.
        self.own.0.capacity() + self.rest.0.capacity() <= 2048
            && self.workspace.len() <= 256
            && self.character.as_ref().is_none_or(|id| id.len() <= 256)
    }
}

#[cfg(test)]
mod tests {
    use super::super::render;
    use crate::rust_host::editable_tests::setup;
    use serde_json::json;

    #[test]
    fn preview_order_tracks_reparents_character_swaps_and_edits() -> mlua::Result<()> {
        let (lua, w) = setup()?;
        lua.load(
            r#"
            a=Instance.new("Model",workspace)
            b=Instance.new("Model",workspace)
            x=Instance.new("Part",a);x.Name="first"
            grouped=Instance.new("Folder",b)
            y=Instance.new("Part",grouped);y.Name="HumanoidRootPart"
            y.Anchored=true
            game.Players.LocalPlayer.Character=b
        "#,
        )
        .exec()?;
        let first = render(&w)?;
        assert_eq!(first["parts"][0]["name"], "HumanoidRootPart");
        assert_eq!(first["parts"][0]["own"], true);
        lua.load("y.CFrame=CFrame.new(4,7,1); y.Transparency=0.5")
            .exec()?;
        let moved = render(&w)?;
        assert_eq!(moved["parts"][0]["transparency"], 0.5);
        assert_eq!(moved["focus"]["$vector3"], json!([4., 7., 1.]));
        lua.load("game.Players.LocalPlayer.Character=a").exec()?;
        let swapped = render(&w)?;
        assert_eq!(swapped["parts"][0]["name"], "first");
        assert_eq!(swapped["parts"][0]["own"], true);
        assert_eq!(swapped["parts"][1]["own"], false);
        assert!(swapped.get("focus").is_none());
        lua.load("grouped.Parent=nil").exec()?;
        assert_eq!(render(&w)?["parts"].as_array().unwrap().len(), 1);
        lua.load("grouped.Parent=a; x:Destroy()").exec()?;
        let final_frame = render(&w)?;
        assert_eq!(final_frame["parts"].as_array().unwrap().len(), 1);
        assert_eq!(final_frame["parts"][0]["id"], first["parts"][0]["id"]);
        assert_eq!(final_frame["focus"], moved["focus"]);
        Ok(())
    }
}
