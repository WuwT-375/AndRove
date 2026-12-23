// A single boundary listener pair for the overlay. Do not transmit a stream
// of mouse positions: moving over icon/text children is still the same GUI.
type Point=[number,number];
type Boundary={id:string;kind:"pointer_enter"|"pointer_leave";position:Point};
export class GuiHover {
    private current: {id:string;position:Point} | null=null;
    constructor(private root: HTMLElement,private enabled:()=>boolean,
                private send:(packet:Boundary)=>unknown,
                private local?:(x:number,y:number)=>Point){
        root.addEventListener("pointerover",this.onBoundary,true);
        root.addEventListener("pointerout",this.onBoundary,true);
    }
    private target(node:EventTarget|null){
        let e=node as HTMLElement | null;
        while (e && e!==this.root) {
            if (e.dataset?.instance) return e.inert ? "" : e.dataset.instance;
            e=e.parentElement;
        }
        return "";
    }
    private onBoundary=(e:PointerEvent)=>{
        if (!e.isTrusted || e.pointerType!=="mouse" || !this.enabled()) return;
        const id=this.target(e.target);
        if (!id || id===this.target(e.relatedTarget)) return;
        const entering=e.type==="pointerover";
        if (entering===(this.current?.id===id)) return;
        let point:Point;
        if (this.local) point=this.local(e.clientX,e.clientY);
        else {
            const box=this.root.getBoundingClientRect();
            point=[e.clientX-box.left,e.clientY-box.top];
        }
        if (!point.every(v=>Number.isFinite(v)&&Math.abs(v)<=32768)) return;
        const position:Point=[Math.round(point[0]),Math.round(point[1])];
        this.current=entering?{id,position}:null;
        this.send({id,kind:entering?"pointer_enter":"pointer_leave",position});
    };
    leave(id?:string){
        const active=this.current;
        if (!active || (id!==undefined && active.id!==id)) return;
        this.current=null;
        if(this.enabled()) this.send({...active,kind:"pointer_leave"});
    }
    reset(){this.current=null;}
    destroy(){
        this.reset();
        this.root.removeEventListener("pointerover",this.onBoundary,true);
        this.root.removeEventListener("pointerout",this.onBoundary,true);
    }
}
