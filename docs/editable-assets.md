# Editable images and meshes in the offline host

[Tide](../examples/editable-tide.luau) is a self-contained LocalScript example.
One 160×96 sunset drives a pixelated ImageLabel and the texture on a rippling
12-quad MeshPart. The script draws 61 frames, animates the color and position of
the sun, and advances the caption from "First light" to "High tide" to "Afterglow".
It leaves the last frame visible. See [animation curves](animation-curves.md)
for the three timeline types used here.

## Share a live image

```lua
local assets = game:GetService("AssetService")
local image = assert(assets:CreateEditableImage({Size = Vector2.new(64, 64)}))
local content = Content.fromObject(image)
icon.ImageContent = content      -- an existing ImageLabel or ImageButton
part.TextureContent = content   -- an existing MeshPart
image:DrawCircle(Vector2.new(32, 32), 15, Color3.fromRGB(255, 145, 79), 0,
    Enum.ImageCombineType.Overwrite)
local snapshot = assert(assets:CreateEditableImageAsync(content))
```

[Content.fromObject](https://create.roblox.com/docs/reference/engine/datatypes/Content#fromObject)
keeps a reference, not a copy. Editing the source updates both views. Cloning
the GUI preserves the binding; changing its image property replaces it.
The snapshot has separate pixels. Explicitly destroying the source stops
further use of the source and its bindings, not the snapshot.

- [EditableImage](https://create.roblox.com/docs/reference/engine/classes/EditableImage):
  byte-buffer reads and writes, shapes, compositing, overlapping blits, transformed
  draws, and [UV projection and sampling](https://devforum.roblox.com/t/update-projecting-decals-to-editablemesh/3386639).
  Pixels are RGBA8. The script's drawing transparency is distinct from byte alpha.
- [EditableMesh](https://create.roblox.com/docs/reference/engine/classes/EditableMesh):
  stable IDs, triangles and quads, split UVs, normals and colors, topology and
  batch edits, spatial queries, bone data, weights and facial pose data.
  Copies made with CreateEditableMeshAsync default to fixed size; pass
  `{FixedSize = false}` to change topology on a copy.
- [AssetService](https://create.roblox.com/docs/reference/engine/classes/AssetService):
  CreateMeshPartAsync links the live appearance and bakes collision at creation.
  To refresh collision after an edit, build a new part and call
  `part:ApplyMesh(rebuilt)`. CreateSurfaceAppearanceAsync accepts image Content
  for ColorMap, NormalMap, RoughnessMap, MetalnessMap and EmissiveMask. The
  [emissive mask](https://create.roblox.com/docs/reference/engine/classes/SurfaceAppearance#EmissiveMaskContent)
  contributes light before the surface color is applied. For grayscale maps
  both viewers sample the red channel directly, sharing the original pixels.
- [Pixelated surfaces](https://create.roblox.com/docs/art/modeling/surface-appearance)
  and [decals](https://create.roblox.com/docs/reference/engine/classes/Decal#ResampleMode)
  select nearest filtering without changing other uses of the image.
  On SurfaceAppearance the color map sets the grid for other maps; this
  setting does not change MeshPart.TextureID. When multiple views need
  different filters or color spaces, only sampler state differs on the CPU.
  GPU uploads can still be separate.

## Constraints in this implementation

The editable factories accept local object-backed Content, not remote editable
imports. A missing or unsupported source fails instead of creating placeholder
pixels or geometry. These are offline implementations, not a claim of exact
Studio results. Anti-aliasing, blending at boundaries, UV projection, bone
deformation (data only) and collision (box or baked triangle geometry, not
Roblox hull generation) have limits. Decal and Texture previews use the color
map, not the full PBR stack. Software rendering approximates lighting and does
not reproduce every WebGL material effect or Studio's edge smoothing.

Each image axis is 1–1,024 pixels. A mesh can have up to 60,000 vertices
and 20,000 triangles. The host accounts for up to 4,096 objects and 32 MiB
of estimated editable storage per registry. This is not a process RAM cap.
Check factory returns before use.

The browser sends no request for a local image or mesh. Each visible object
has at most one payload per frame. Large meshes use indexed, quantized
corners, preserving seams. Preview payloads have a separate 448 KiB frame
budget, a 320 KiB encoded image limit and a 2 MiB cache budget. Large
images may be downsampled for **display only**. An oversized mesh can be
omitted from the preview even when its Luau geometry is usable. Edits
invalidate the cached version, including a prior failure to fit.

## Check it offline

From the repository root with Cargo dependencies cached:

```sh
CMAKE=/usr/bin/cmake cargo test --locked --offline --manifest-path rust-client/Cargo.toml \
  --test offline_roblox_api -- --test-threads=1
```

Optional pixel check: install playwright-core and its matching Chromium locally
beforehand, with WebGL available (software WebGL is fine). The test requires
both renderers and uses the checked-in viewer bundle. It blocks network
requests and checks changing mesh and GUI pixels, masks, cleanup and the
final Tide panel. The camera is set by the harness. Pass an unused PNG path
to save the last frame, or omit the path to only run assertions.

```sh
set -o pipefail
ROVE_TEST_EDITABLE_FRAMES=1 CMAKE=/usr/bin/cmake cargo test --offline --locked \
  --manifest-path rust-client/Cargo.toml --test offline_roblox_api \
  -- --test-threads=1 --nocapture | node tests/editable-preview.cjs tide.png
```
