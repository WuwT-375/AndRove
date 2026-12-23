// Display packet shared by the 2D and 3D previews. The writer is
// rust-client/src/rust_host/visual_effects.rs. All numbers are little-endian.
export interface Effect {
  kind: "beam" | "trail" | "particles" | "gui";
  id: string;
  parent?: string;
  count: number;
  data: string;
  grid?: [number, number];
  z?: number;
  zOffset?: number;
  orientation?: number;
  faceCamera?: boolean;
  localTexture?: string;
  texture?: string;
  brightness?: number;
  blend?: number;
  influence?: number;
}

export const SPRITE = 44, EDGE = 32;
export function effectPacket(item: Effect): DataView | null {
  if (!item || typeof item.id !== "string" || typeof item.data !== "string") return null;
  const sprite = item.kind === "particles" || item.kind === "gui";
  const count = item.count, stride = sprite ? SPRITE : EDGE;
  if (!sprite && item.kind !== "beam" && item.kind !== "trail") return null;
  if (!Number.isInteger(count) || count < (sprite ? 1 : 2) || count > (sprite ? 256 : 128)) return null;
  if (item.data.length !== 4 * Math.ceil(count * stride / 3)) return null;
  if (item.grid && (!Array.isArray(item.grid) || item.grid.length !== 2 ||
    !item.grid.every(n => Number.isInteger(n) && n > 0 && n <= 16))) return null;
  let raw: string;
  try { raw = atob(item.data); } catch { return null; }
  if (raw.length !== count * stride) return null;
  const out = new Uint8Array(raw.length);
  for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
  const view = new DataView(out.buffer), cells = item.grid ? item.grid[0] * item.grid[1] : 1;
  for (let row = 0; row < out.length; row += stride) {
    for (let j = 0; j < (sprite ? 36 : 28); j += 4) {
      const f = view.getFloat32(row + j, true);
      if (!Number.isFinite(f) || Math.abs(f) > 1e8 || (sprite && (j === 24 || j === 28) && f < 0)) return null;
    }
    if (sprite && (out[row + 40] >= cells || out[row + 41] >= cells)) return null;
  }
  return view;
}

export function bounded(v: unknown, max = 1, fallback = 0) {
  return typeof v === "number" && Number.isFinite(v) ? Math.min(max, Math.max(0, v)) : fallback;
}

// Original analytic fallback for the default sprite. No packaged artwork.
export const isSpark = (uri?: string) => !!uri && /^rbxasset:\/\/textures\/particles\/sparkles_main\.dds$/i.test(uri);
export function sparkAlpha(col: number, row: number, size: number) {
  const x = Math.abs((col + .5) * 2 / size - 1), y = Math.abs((row + .5) * 2 / size - 1);
  const r = x * x + y * y;
  return Math.round(255 * Math.min(1, Math.max(0, 1 - r) *
    (Math.exp(-10 * r) + .7 * Math.exp(-80 * x * y - 3 * r))));
}
