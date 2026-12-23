const MAX_ELEMENTS=10000;
const MAX_STYLE_BYTES=64*1024*1024;

function inlineComputedStyles(root,clone){
    let count=0;
    const visit=(original,copy)=>{
        if(original.nodeType!==1)return;
        if(++count>MAX_ELEMENTS)throw Error('Screenshot DOM is too large');
        const computed=getComputedStyle(original).cssText;
        if(computed)copy.style.cssText=computed;
        if(original.tagName==='TEXTAREA')copy.value=original.value;
        for(let index=0;index<original.children.length;index++)visit(original.children[index],copy.children[index]);
    };
    visit(root,clone);
}

export async function compositeScreenCapture({worldCanvas,guiRoot,fontCss=''}){
    if(!worldCanvas?.width||!worldCanvas?.height)throw Error('The renderer has no image to capture');
    if(fontCss.length>MAX_STYLE_BYTES)throw Error('Screenshot fonts exceed the size limit');
    const output=document.createElement('canvas');
    output.width=worldCanvas.width;output.height=worldCanvas.height;
    const context=output.getContext('2d',{alpha:false});
    if(!context)throw Error('Screenshot canvas is unavailable');
    context.drawImage(worldCanvas,0,0,output.width,output.height);
    if(!guiRoot)return output.toDataURL('image/png');
    const clone=guiRoot.cloneNode(true);
    clone.setAttribute('xmlns','http://www.w3.org/1999/xhtml');
    inlineComputedStyles(guiRoot,clone);
    // GUI coordinates are CSS pixels, but the renderer can use a high-DPI
    // backing store or a reduced software buffer. Ignore preview zoom.
    const width=worldCanvas.clientWidth||output.width,height=worldCanvas.clientHeight||output.height;
    const sx=output.width/width,sy=output.height/height;
    clone.style.left='0px';clone.style.top='0px';clone.style.transformOrigin='0 0';
    clone.style.transform=sx===sy?'scale('+sx+')':'scale('+sx+','+sy+')';
    clone.style.width=width+'px';clone.style.height=height+'px';
    const style=document.createElement('style');style.textContent=fontCss;
    clone.prepend(style);
    const serialized=new XMLSerializer().serializeToString(clone);
    const svg='<svg xmlns="http://www.w3.org/2000/svg" width="'+output.width+'" height="'+output.height+'"><foreignObject width="100%" height="100%">'+serialized+'</foreignObject></svg>';
    const image=new Image();
    await new Promise((resolve,reject)=>{
        image.onload=()=>{context.drawImage(image,0,0,output.width,output.height);resolve();};
        image.onerror=()=>reject(Error('The GUI could not be rasterized'));
        image.src='data:image/svg+xml;charset=utf-8,'+encodeURIComponent(svg);
    });
    return output.toDataURL('image/png');
}
