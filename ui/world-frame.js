// The VM sample number advances even if only text/GUI changed. Compare
// immutable display inputs directly rather than stringify and retain a
// second copy (or trust a hash for visible equality).
function equal(a,b,depth=0) {
    if(a===b)return true;
    if(!a||!b||typeof a!=='object'||typeof b!=='object'||depth>=16)return false;
    if(Array.isArray(a)){
        if(!Array.isArray(b)||a.length!==b.length)return false;
        for(let i=0;i<a.length;i++)if(!equal(a[i],b[i],depth+1))return false;
        return true;
    }
    if(Array.isArray(b))return false;
    for(const key in a)if(!Object.hasOwn(b,key)||!equal(a[key],b[key],depth+1))return false;
    for(const key in b)if(!Object.hasOwn(a,key))return false;
    return true;
}

function sameEffects(a=[],b=[]) {
    if(a===b)return true;
    if(!Array.isArray(a)||!Array.isArray(b))return false;
    let i=0,j=0;
    for(;;){
        while(a[i]?.kind==='gui')i++;
        while(b[j]?.kind==='gui')j++;
        if(i>=a.length||j>=b.length)return i>=a.length&&j>=b.length;
        if(!equal(a[i++],b[j++]))return false;
    }
}

export function sameScene(a,b,mode){
    return (mode!=='script'||equal(a.camera,b.camera))
        &&equal(a.focus,b.focus)&&equal(a.lighting,b.lighting)
        &&equal(a.lights,b.lights)&&sameEffects(a.effects,b.effects)
        &&equal(a.parts,b.parts)&&equal(a.localMeshes,b.localMeshes)
        &&equal(a.localImages,b.localImages);
}
