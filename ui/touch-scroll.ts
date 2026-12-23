// One contact per local GUI. Derive release velocity here, in screen pixels
// and device timestamps, so IPC latency can't change the speed of a fling.
type Point = [number, number];
type Packet = {id:string; kind:"scroll"; delta:Point} | {id:string; kind:"scroll_release"; velocity:Point};
type Options = {
    surface: HTMLElement;
    enabled: () => boolean;
    send: (action:Packet) => Promise<unknown>;
    onError: (reason:unknown) => void;
    cancelButton: (pointerId:number) => void;
    toLocal?: (x:number,y:number) => Point;
};
interface Contact {
    id: string;
    pointer: number;
    point: Point;
    time: number;
    velocity: Point;
    moved: boolean;
}
const clamp = (n:number, limit:number) => Math.min(limit,Math.max(-limit,n));
const limit = (delta:Point): Point => [clamp(delta[0],4096),clamp(delta[1],4096)];
const sameSign = (a:Point,b:Point) => a[0]*b[0]>=0 && a[1]*b[1]>=0;

export class TouchScroll {
    private contact: Contact | null = null;
    private queue: Packet[] = [];
    private pending = false;
    private epoch = 0;
    private disposed = false;
    private win:Window;
    constructor(private o:Options) {
        this.win = o.surface.ownerDocument?.defaultView ?? window;
        o.surface.addEventListener("pointerdown",this.start,true);
    }
    update(element:HTMLElement, target:unknown) {
        const id = typeof target==="string" && element.tagName!=="TEXTAREA" ? target : "";
        if (!id && !element.dataset.scrollTarget) return;
        if (element.dataset.scrollTarget === id) return;
        element.dataset.scrollTarget = id;
        element.style.touchAction = id ? "none" : "";
    }
    private point(e:PointerEvent):Point | null {
        const p: Point = this.o.toLocal?.(e.clientX,e.clientY) ?? [e.clientX,e.clientY];
        return p.every(v=>Number.isFinite(v)&&Math.abs(v)<=32768) && Number.isFinite(e.timeStamp) ? p : null;
    }
    private start=(e:PointerEvent) => {
        if (this.disposed || this.contact || !e.isTrusted || e.pointerType!=="touch" ||
            !e.isPrimary || e.button!==0 || !this.o.enabled()) return;
        let element=e.target as HTMLElement | null;
        while(element && element!==this.o.surface && !element.dataset?.scrollTarget) {
            element=element.parentElement;
        }
        const point=this.point(e), id=element?.dataset?.scrollTarget;
        if(!id || !point || element?.tagName==="TEXTAREA" || element?.inert) return;
        this.contact={id,pointer:e.pointerId,point,time:e.timeStamp,velocity:[0,0],moved:false};
        this.win.addEventListener("pointermove",this.move,{capture:true,passive:false});
        this.win.addEventListener("pointerup",this.end,true);
        this.win.addEventListener("pointercancel",this.end,true);
        this.win.addEventListener("blur",this.cancel);
        // Touching a moving list should stop it even without a displacement.
        this.enqueue({id,kind:"scroll",delta:[0,0]});
    };
    private move=(e:PointerEvent) => {
        const c=this.contact;
        if (!c || !e.isTrusted || c.pointer!==e.pointerId) return;
        if (!this.o.enabled()) { this.reset(); return; }
        const point=this.point(e);
        if (!point) return;
        if (!c.moved) {
            if (Math.hypot(point[0]-c.point[0],point[1]-c.point[1])<6) return;
            c.moved=true;
            this.o.cancelButton(c.pointer);
            try { this.o.surface.setPointerCapture(c.pointer); } catch { /* window capture remains */ }
        }
        if(e.cancelable) e.preventDefault();
        const delta=limit([c.point[0]-point[0],c.point[1]-point[1]]);
        if (delta[0]===0 && delta[1]===0) return;
        const elapsed=Math.max(4,e.timeStamp-c.time);
        for (const i of [0,1]) {
            const v=clamp(1000*delta[i]/elapsed,8192);
            const previous=c.velocity[i];
            const mix=elapsed>90 || previous*v<=0 ? 1 : Math.min(1,elapsed/40);
            c.velocity[i]=previous+(v-previous)*mix;
        }
        c.point=point;
        c.time=e.timeStamp;
        this.enqueue({id:c.id,kind:"scroll",delta});
    };
    private end=(e:PointerEvent) => {
        const c=this.contact;
        if (!c || !e.isTrusted || c.pointer!==e.pointerId) return;
        if (e.type==="pointerup" && c.moved && this.o.enabled()) {
            this.move(e);
            // A deliberate pause before release shouldn't fling the list.
            const age=Math.max(0,e.timeStamp-c.time);
            if (age<95) {
                const gain=Math.min(1,(95-age)/65);
                const v=c.velocity.map(n=>Math.abs(n*gain)<35?0:clamp(n*gain,8192)) as Point;
                if (v[0] || v[1]) this.enqueue({id:c.id,kind:"scroll_release",velocity:v});
            }
        }
        this.cancel();
    };
    cancel=() => {
        const c=this.contact;
        if (!c) return;
        this.contact=null;
        this.win.removeEventListener("pointermove",this.move,true);
        this.win.removeEventListener("pointerup",this.end,true);
        this.win.removeEventListener("pointercancel",this.end,true);
        this.win.removeEventListener("blur",this.cancel);
        if (c.moved && this.o.surface.hasPointerCapture?.(c.pointer)) {
            try { this.o.surface.releasePointerCapture(c.pointer); } catch { /* pointer already ended */ }
        }
    };
    private enqueue(action:Packet) {
        const tail=this.queue[this.queue.length-1];
        if (tail?.kind==="scroll" && action.kind==="scroll" && action.id===tail.id &&
                sameSign(tail.delta,action.delta) && action.delta.some(Boolean)) {
            tail.delta=limit([tail.delta[0]+action.delta[0],tail.delta[1]+action.delta[1]]);
        } else {
            // Don't let a slow transport enqueue unbounded stale movement.
            if (this.queue.length>=32) this.queue.shift();
            this.queue.push(action);
        }
        void this.flush();
    }
    private async flush() {
        if (this.pending || this.disposed || !this.queue.length) return;
        if (!this.o.enabled()) { this.reset(); return; }
        const epoch=this.epoch;
        this.pending=true;
        try { await this.o.send(this.queue.shift()!); }
        catch (error) {
            if (this.epoch===epoch) { this.reset(); this.o.onError(error); }
        } finally {
            this.pending=false;
            void this.flush();
        }
    }
    reset() {
        this.cancel();
        this.epoch++;
        this.queue=[];
    }
    destroy() {
        this.disposed=true;
        this.reset();
        this.o.surface.removeEventListener("pointerdown",this.start,true);
    }
}
