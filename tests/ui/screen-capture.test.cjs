const {test}=require('node:test');
const assert=require('node:assert/strict');
const path=require('node:path');
const Module=require('node:module');
const esbuild=require('../../ui/node_modules/esbuild');

function loadCapture(){
    const result=esbuild.buildSync({entryPoints:[path.join(__dirname,'../../ui/screen-capture.js')],bundle:true,platform:'node',format:'cjs',write:false,logLevel:'silent'});
    const module=new Module('screen-capture-test.cjs');
    module.filename=path.join(__dirname,'screen-capture-test.cjs');
    module._compile(result.outputFiles[0].text,module.filename);
    return module.exports;
}

function element(tag='div'){
    return {
        nodeType:1,tagName:tag.toUpperCase(),style:{},children:[],attributes:{},
        setAttribute(name,value){this.attributes[name]=value;},
        prepend(child){this.first=child;},
        cloneNode(){
            const copy=element(tag);
            copy.attributes={...this.attributes};
            copy.children=this.children.map(child=>child.cloneNode());
            return copy;
        },
    };
}

test('world and GUI compose in order with real font CSS and unscaled computed styles',async()=>{
    const draws=[];
    const output={width:0,height:0,draws,toDataURL:mime=>'data:image/png;base64,captured'};
    output.getContext=()=>({drawImage:image=>draws.push(image)});
    global.document={createElement:tag=>tag==='canvas'?output:element(tag)};
    global.getComputedStyle=original=>({cssText:'color:'+original.color});
    global.XMLSerializer=class{serializeToString(root){return root.first.textContent+'|'+root.style.cssText+'|'+root.style.transform;}};
    global.Image=class{set src(value){this.value=value;queueMicrotask(()=>this.onload());}};
    const {compositeScreenCapture}=loadCapture();
    const world={width:640,height:360,toDataURL:()=> 'data:image/png;base64,world'};
    const gui=element();gui.color='red';
    const result=await compositeScreenCapture({worldCanvas:world,guiRoot:gui,fontCss:'@font-face{font-family:"RoveFont1"}'});
    assert.equal(result,'data:image/png;base64,captured');
    assert.equal(draws[0],world);
    const svg=decodeURIComponent(draws[1].value.split(',')[1]);
    assert.match(svg,/@font-face\{font-family:"RoveFont1"\}/);
    assert.match(svg,/color:red/);
    assert.match(svg,/scale\(1\)/);
    const fast=await compositeScreenCapture({worldCanvas:world});
    assert.equal(fast,'data:image/png;base64,captured');
});
