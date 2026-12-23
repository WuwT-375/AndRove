//! Portable visual-only loading screens. Parent indices refer only to
//! earlier rows; no world IDs, executable nodes or object links cross over.
use super::*;
use crate::json_bounds;

const LIMIT: usize = 256;
const BYTES: usize = 128 * 1024;
const FIELDS: &str = "Enabled DisplayOrder IgnoreGuiInset ResetOnSpawn ZIndexBehavior ScreenInsets
    AnchorPoint Size Position SizeConstraint AutomaticSize Rotation Visible ZIndex LayoutOrder
    BackgroundColor3 BackgroundTransparency BorderColor3 BorderSizePixel BorderMode ClipsDescendants
    Text TextColor3 TextTransparency TextSize TextScaled TextWrapped TextTruncate RichText
    TextStrokeColor3 TextStrokeTransparency TextXAlignment TextYAlignment FontFace LineHeight
    Image ImageColor3 ImageTransparency ImageRectOffset ImageRectSize ScaleType SliceCenter TileSize
    CornerRadius Thickness Color Transparency ApplyStrokeMode LineJoinMode Offset Scale
    Padding PaddingTop PaddingRight PaddingBottom PaddingLeft FillDirection SortOrder
    HorizontalAlignment VerticalAlignment CellPadding CellSize AspectRatio MaxSize MinSize
    MaxTextSize MinTextSize GroupColor3 GroupTransparency CanvasSize CanvasPosition";

fn visual(class: &str) -> bool {
    matches!(
        class,
        "Folder"
            | "Frame"
            | "CanvasGroup"
            | "ScrollingFrame"
            | "TextLabel"
            | "TextButton"
            | "ImageLabel"
            | "ImageButton"
            | "UICorner"
            | "UIGradient"
            | "UIStroke"
            | "UIPadding"
            | "UIScale"
            | "UIListLayout"
            | "UIGridLayout"
            | "UIAspectRatioConstraint"
            | "UISizeConstraint"
            | "UITextSizeConstraint"
    )
}

fn portable(value: &Json) -> bool {
    match value {
        Json::Object(map) => !map.contains_key("$ref") && map.values().all(portable),
        Json::Array(list) => list.iter().all(portable),
        _ => true,
    }
}

pub(super) fn capture(ctx: &WorldRef, root: &str) -> Option<Box<[u8]>> {
    let mut pending = vec![(root.to_owned(), None::<usize>)];
    let mut rows = Vec::new();
    let mut bytes = 1;
    while let Some((id, parent)) = pending.pop() {
        let class = {
            let w = ctx.borrow();
            if !w.nodes.is_live(&id) {
                continue;
            }
            w.nodes.class_name(&id)?.to_owned()
        };
        if parent.is_none() && class != "ScreenGui" {
            return None;
        }
        if parent.is_some() && !visual(&class) {
            continue;
        }
        if world::get_property(ctx, &id, "Archivable").ok() == Some(Json::Bool(false)) {
            continue;
        }
        let name = world::get_property(ctx, &id, "Name").ok()?;
        let mut props = serde_json::Map::new();
        for key in FIELDS.split_whitespace() {
            if let Some(v) = world::stored_property(ctx, &id, key).filter(portable) {
                props.insert(key.into(), v);
            }
        }
        let row = json!({"class":class,"name":name,"parent":parent,"props":props});
        bytes += json_bounds::encoded_len(&row) + 1;
        if bytes > BYTES {
            return None;
        }
        let children = world::children(ctx, &id);
        if rows.len() + 1 + pending.len() + children.len() > LIMIT {
            return None;
        }
        pending.extend(
            children
                .into_iter()
                .rev()
                .map(|child| (child, Some(rows.len()))),
        );
        rows.push(row);
    }
    if rows.is_empty() {
        return None;
    }
    serde_json::to_vec(&rows).ok().map(Vec::into_boxed_slice)
}

pub(super) fn restore(lua: &Lua, ctx: &WorldRef, screen: &Json) -> Option<String> {
    let rows = screen.as_array()?;
    if rows.is_empty() || rows.len() > LIMIT || !json_bounds::encoded_within(screen, BYTES) {
        return None;
    }
    let mut ids: Vec<String> = Vec::with_capacity(rows.len());
    let result = (|| {
        for (i, row) in rows.iter().enumerate() {
            let class = row["class"].as_str()?;
            let parent = if i == 0 {
                if class != "ScreenGui" {
                    return None;
                }
                None
            } else {
                if !visual(class) {
                    return None;
                }
                Some(
                    ids.get(usize::try_from(row["parent"].as_u64()?).ok()?)?
                        .as_str(),
                )
            };
            let node = world::create_instance(lua, ctx, class, parent).ok()?;
            let id = world::instance_id(&node)?;
            ids.push(id.clone());
            world::set_engine_property(
                ctx,
                &id,
                "Name",
                Json::String(row["name"].as_str()?.into()),
                None,
            )
            .ok()?;
            let props = row["props"].as_object()?;
            for key in FIELDS.split_whitespace() {
                if let Some(v) = props.get(key).filter(|v| portable(v)) {
                    world::set_engine_property(ctx, &id, key, v.clone(), None).ok()?;
                }
            }
        }
        ids.first().cloned()
    })();
    if result.is_none() {
        if let Some(root) = ids.first() {
            let _ = world::destroy_instance(lua, ctx, root);
        }
    }
    result
}
