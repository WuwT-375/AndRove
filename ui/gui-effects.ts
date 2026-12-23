import { bounded, effectPacket, isSpark, sparkAlpha, SPRITE, type Effect } from "./effect-data";

type Parent = {
  id: string;
  box: number[];
  clip?: number[] | null;
  clipPolygon?: number[][] | null;
  clipsDescendants?: boolean;
  paintOrder?: number;
  z?: number;
};
type Frame = {
  gui: Parent[];
  viewport?: number[];
  effects?: Effect[];
  localImages?: Record<string, string>;
};
type Sprite = { item: Effect; view: DataView; image?: HTMLImageElement | HTMLCanvasElement };
type Layer = { canvas: HTMLCanvasElement; sprites: Sprite[]; bounds: string };
type ImageEntry = { active: string; next: string; image?: HTMLImageElement; pending?: HTMLImageElement };
type Source = (ref: string) => string | null | Promise<string | null>;
const MAX_AREA = 2 * 1024 * 1024;

function clip(ctx: CanvasRenderingContext2D, parent: Parent) {
  const { clip, clipPolygon, clipsDescendants, box } = parent;
  if (clip && clip.length === 4) {
    ctx.beginPath();
    ctx.rect(clip[0], clip[1], clip[2], clip[3]);
    ctx.clip();
  }
  if (clipPolygon) {
    ctx.beginPath();
    for (const [x,y] of clipPolygon) ctx.lineTo(x,y);
    ctx.closePath();
    ctx.clip();
  }
  if (clipsDescendants) {
    const [x,y,w,h,a] = box;
    ctx.beginPath();
    ctx.save();
    ctx.translate(x+w/2,y+h/2);
    ctx.rotate(a*Math.PI/180);
    ctx.rect(-w/2,-h/2,w,h);
    ctx.restore();
    ctx.clip();
  }
}

// A layer belongs to a single parent, not to each particle. Crop the backing
// store to the visible particles; downsample giant layers to bound total RAM.
export class GuiEffects {
  private layers = new Map<string, Layer>();
  private images = new Map<string, ImageEntry>();
  private last?: Frame;
  private scratch?: HTMLCanvasElement;
  private mask?: HTMLCanvasElement;
  private spark?: HTMLCanvasElement;
  private repaint = 0;

  constructor(private root: HTMLElement, private resolve: Source) {}

  private redraw() {
    if (!this.repaint) this.repaint = requestAnimationFrame(() => {
      this.repaint = 0;
      if (this.last) this.update(this.last);
    });
  }

  // Decode only the latest pending version. Keep drawing the previous one
  // until it is ready, and do not revive retired layers on late completion.
  private load(key: string, record: ImageEntry, version: string) {
    record.active = version;
    const img = record.pending = new Image();
    const done = (ok: boolean) => {
      if (this.images.get(key) !== record || record.pending !== img) return;
      record.pending = undefined;
      if (ok) record.image = img;
      this.redraw();
      if (record.next !== version) this.load(key, record, record.next);
    };
    img.onload = () => done(true);
    img.onerror = () => done(false);
    const url = key.startsWith("local:") ? "data:image/png;base64," + version : this.resolve(key);
    Promise.resolve(url).then(src => {
      if (!src) done(false);
      else if (this.images.get(key) === record) img.src = src;
    }, () => done(false));
  }

  private texture(frame: Frame, item: Effect, used: Set<string>) {
    if (isSpark(item.texture) && !item.localTexture) {
      if (!this.spark) {
        const canvas = document.createElement("canvas");
        canvas.width = canvas.height = 64;
        const ctx = canvas.getContext("2d");
        if (!ctx) return;
        const data = ctx.createImageData(64,64);
        data.data.fill(255);
        for (let i=0;i<4096;i++) data.data[i*4+3] = sparkAlpha(i%64, Math.floor(i/64), 64);
        ctx.putImageData(data,0,0);
        this.spark = canvas;
      }
      return this.spark;
    }
    const key = item.localTexture || item.texture;
    if (typeof key !== "string" || !key || key.length > 1024) return;
    let version = key;
    if (item.localTexture) {
      if (!/^local:editable:\d+$/.test(key)) return;
      version = frame.localImages?.[key] || "";
      if (typeof version !== "string" || version.length > 327680 || !/^iVBORw0KGgo[A-Za-z0-9+/]*={0,2}$/.test(version)) return;
    } else if (!/^rbxassetid:\/\/\d+$|^https:\/\/[a-z0-9.-]+\.rbxcdn\.com\//i.test(key)) return;
    used.add(key);
    let entry = this.images.get(key);
    if (!entry) this.images.set(key, entry = { active: "", next: "" });
    entry.next = version;
    if (!entry.pending && entry.active !== version) this.load(key, entry, version);
    return entry.image;
  }

  private draw(ctx: CanvasRenderingContext2D, { item, view, image }: Sprite) {
    const [cols,rows] = item.grid || [1,1];
    const boost = bounded(item.brightness,100,1), blend = bounded(item.blend);
    const tw = (image?.width || 1)/cols, th = (image?.height || 1)/rows;
    const channel = (i: number) => Math.min(255, Math.round(boost * view.getUint8(i)));
    for (let i=0;i<item.count;i++) {
      const o=i*SPRITE, x=view.getFloat32(o,true), y=view.getFloat32(o+4,true);
      const w=view.getFloat32(o+24,true), h=view.getFloat32(o+28,true), alpha=view.getUint8(o+39)/255;
      if (!w || !h || !alpha) continue;
      const r=channel(o+36), g=channel(o+37), b=channel(o+38);
      const color="rgb("+r+","+g+","+b+")";
      const from=view.getUint8(o+40), to=view.getUint8(o+41), mix=view.getUint8(o+42)/255;
      let source=image, sx=(from%cols)*tw, sy=Math.floor(from/cols)*th, sw=tw, sh=th;
      if (image && (mix || r+g+b !== 765)) {
        const tmp=this.scratch??=document.createElement("canvas");
        // Bounded scratch shared by all particles, never a canvas per tint.
        if (tmp.width!==256 || tmp.height!==256) tmp.width=tmp.height=256;
        const c=tmp.getContext("2d");
        if (!c) continue;
        sw=Math.min(256,Math.ceil(tw),Math.ceil(w)); sh=Math.min(256,Math.ceil(th),Math.ceil(h));
        c.clearRect(0,0,sw,sh);
        const paint = () => {
          c.globalAlpha=1-mix;
          c.drawImage(image,sx,sy,tw,th,0,0,sw,sh);
          if (mix) {
            c.globalCompositeOperation="lighter";
            c.globalAlpha=mix;
            c.drawImage(image,(to%cols)*tw,Math.floor(to/cols)*th,tw,th,0,0,sw,sh);
          }
          c.globalAlpha=1;
        };
        c.globalCompositeOperation="source-over";
        paint();
        if (r+g+b !== 765) {
          const mask=this.mask??=document.createElement("canvas");
          if (mask.width!==256 || mask.height!==256) mask.width=mask.height=256;
          const mc=mask.getContext("2d");
          if (!mc) continue;
          mc.globalCompositeOperation="copy";
          mc.drawImage(tmp,0,0,sw,sh,0,0,sw,sh);
          c.globalCompositeOperation="multiply";
          c.fillStyle=color; c.fillRect(0,0,sw,sh);
          c.globalCompositeOperation="destination-in";
          c.drawImage(mask,0,0,sw,sh,0,0,sw,sh);
        }
        source=tmp; sx=sy=0;
      }
      ctx.save();
      ctx.translate(x,y);
      ctx.rotate(view.getFloat32(o+32,true));
      for (let pass=0;pass<2;pass++) {
        const strength=pass?blend:1-blend;
        if (!strength) continue;
        ctx.globalCompositeOperation=pass?"lighter":"source-over";
        ctx.globalAlpha=alpha*strength;
        if (source) ctx.drawImage(source,sx,sy,sw,sh,-w/2,-h/2,w,h);
        else { ctx.fillStyle=color; ctx.fillRect(-w/2,-h/2,w,h); }
      }
      ctx.restore();
    }
  }

  update(frame: Frame) {
    if (!Array.isArray(frame.effects) || !frame.effects.some(e=>e?.kind==="gui")) {
      this.clear();
      return;
    }
    const parents = new Map(frame.gui.map(g=>[g.id,g]));
    const groups = new Map<string,Sprite[]>(), used=new Set<string>();
    let particles=0, remaining=MAX_AREA;
    const vw=bounded(frame.viewport?.[0],16384,this.root.clientWidth);
    const vh=bounded(frame.viewport?.[1],16384,this.root.clientHeight);
    for (const item of frame.effects.slice(0,96)) {
      if (item?.kind!=="gui" || !item.parent || !parents.has(item.parent)) continue;
      const prev=this.layers.get(item.parent)?.sprites.find(s=>s.item.id===item.id);
      const view=prev && prev.item.data===item.data && prev.item.count===item.count &&
        prev.item.grid?.[0]===item.grid?.[0] && prev.item.grid?.[1]===item.grid?.[1]?prev.view:effectPacket(item);
      if (!view || (particles+=item.count)>1536) continue;
      const image=this.texture(frame,item,used);
      if (!image && (item.texture || item.localTexture)) continue;
      let list=groups.get(item.parent);
      if (!list) groups.set(item.parent,list=[]);
      list.push({item,view,image});
    }
    this.last=frame;
    const live=new Set<string>();
    for (const [id,sprites] of groups) {
      const parent=parents.get(id)!;
      if (parent.box?.length!==5 || !parent.box.every(Number.isFinite)) continue;
      let l=vw,t=vh,r=0,b=0;
      for (const {item,view} of sprites) for (let i=0;i<item.count;i++) {
        const o=i*SPRITE,x=view.getFloat32(o,true),y=view.getFloat32(o+4,true);
        const radius=Math.hypot(view.getFloat32(o+24,true),view.getFloat32(o+28,true))/2;
        l=Math.min(l,x-radius);r=Math.max(r,x+radius);
        t=Math.min(t,y-radius);b=Math.max(b,y+radius);
      }

      l=Math.max(0,Math.floor(l)); t=Math.max(0,Math.floor(t));
      const w=Math.ceil(Math.min(r,vw))-l,h=Math.ceil(Math.min(b,vh))-t;
      if (!(w>0 && h>0 && remaining>0)) continue;
      const scale=Math.min(1,4096/w,4096/h,Math.sqrt(remaining/(w*h)));
      const width=Math.max(1,Math.floor(w*scale)),height=Math.max(1,Math.floor(h*scale));
      if (width*height>remaining) continue;
      remaining-=width*height;
      sprites.sort((a,b)=>(a.item.z||0)-(b.item.z||0));
      let layer=this.layers.get(id);
      if (!layer) {
        const canvas=document.createElement("canvas");
        canvas.dataset.effectParent=id;
        canvas.style.position="absolute"; canvas.style.pointerEvents="none";
        canvas.setAttribute("aria-hidden","true");
        this.root.append(canvas);
        this.layers.set(id,layer={canvas,sprites:[],bounds:""});
      }
      live.add(id);
      const canvas=layer.canvas;
      const bounds=JSON.stringify([l,t,w,h,width,height,parent.clip,parent.clipPolygon,
        parent.clipsDescendants?parent.box:null,parent.paintOrder,parent.z]);
      if (layer.bounds===bounds && sprites.length===layer.sprites.length && sprites.every((s,i)=>{
        const old=layer.sprites[i];
        return s.view===old.view && s.image===old.image &&
          s.item.brightness===old.item.brightness && s.item.blend===old.item.blend;
      })) continue;
      if (canvas.width!==width) canvas.width=width;
      if (canvas.height!==height) canvas.height=height;
      Object.assign(canvas.style,{left:l+"px",top:t+"px",width:w+"px",height:h+"px",
        zIndex:String(parent.paintOrder??parent.z??1)});
      const ctx=canvas.getContext("2d");
      if (!ctx) continue;
      ctx.clearRect(0,0,width,height);
      ctx.save();
      ctx.scale(width/w,height/h);
      ctx.translate(-l,-t);
      clip(ctx,parent);
      for (const sprite of sprites) this.draw(ctx,sprite);
      ctx.restore();
      layer.sprites=sprites;
      layer.bounds=bounds;
    }
    for (const [id,layer] of this.layers) if (!live.has(id)) {
      layer.canvas.remove(); this.layers.delete(id);
    }
    for (const key of this.images.keys()) if (!used.has(key)) this.images.delete(key);
  }

  clear() {
    for (const layer of this.layers.values()) layer.canvas.remove();
    this.layers.clear(); this.images.clear();
    this.last=undefined;
    this.spark=this.scratch=this.mask=undefined;
    if (this.repaint) cancelAnimationFrame(this.repaint);
    this.repaint=0;
  }
}
