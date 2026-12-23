export interface WorldRenderer {
  frame(frame: unknown): void;
  capture(guiRoot?: HTMLElement, fontCss?: string): Promise<string>;
  setMode(mode: string): void;
  direction(x: number, z: number): [number, number, number];
  dispose(): void;
  readonly backend: string;
  renderMetrics(extended?: boolean): WorldRenderer["stats"]["render"];
  readonly stats: { render: null | {
    backend: "webgl" | "software";
    cpuFrameMs?: number;
    gpuFrameMs?: number;
    drawCalls?: number;
    triangles?: number;
    shadowDrawCalls?: number;
    shadowTriangles?: number;
  } };
}

export function mount(
  container: HTMLElement,
  options?: {
    forceSoftware?: boolean;
    immutableFrames?: boolean;
    onBackendChange?: (backend: string) => void;
    loadAsset?: ((kind: string, reference: string) => Promise<unknown>) | null;
  },
): WorldRenderer;
