// Run against the single-file output, never a dev server.
const assert=require('node:assert/strict');
const {pathToFileURL}=require('node:url');
const {chromium}=require('playwright-core');
const fs=require('node:fs');
const [file,screenshot]=process.argv.slice(2);
async function main(){
    assert.ok(file?.endsWith('.html'));
    if(screenshot)assert.ok(screenshot.endsWith('.png')&&!fs.existsSync(screenshot));
    const browser=await chromium.launch({headless:true});
    const source=pathToFileURL(file).href;
    try{
        for(const [width,height] of [[1024,820],[365,670]]){
            const page=await browser.newPage({viewport:{width,height}});
            const errors=[];
            page.on('pageerror',e=>errors.push(e.message));
            page.on('console',m=>{if(m.type()==='error')errors.push(m.text().slice(0,140));});
            await page.route('**/*',route=>{
                if(route.request().url()===source)return route.continue();
                errors.push('external request');return route.abort();
            });
            if(width<500)await page.addInitScript(()=>{
                const get=HTMLCanvasElement.prototype.getContext;
                HTMLCanvasElement.prototype.getContext=function(kind,...args){
                    return kind==='webgl2'?null:get.call(this,kind,...args);
                };
            });
            await page.goto(source);
            assert.deepEqual(errors,[]);
            await page.waitForSelector('#sky canvas',{timeout:5000});
            const stats=await page.evaluate(async()=>{
                for(let i=0;i<10;i++)await new Promise(requestAnimationFrame);
                const rect=k=>document.getElementById(k).getBoundingClientRect();
                const view=rect('viewport'),stage=rect('stage');
                return {backend:document.getElementById('backend').textContent,view:view.width,
                    stage:stage.width,height:stage.height,
                    overflow:document.documentElement.scrollWidth>innerWidth,
                    bottom:document.querySelector('footer').getBoundingClientRect().bottom,
                    count:document.querySelectorAll('canvas').length};
            });
            assert.equal(stats.backend,width<500?'Software':'WebGL');
            assert.ok(!stats.overflow&&stats.bottom<=height);
            assert.ok(Math.abs(stats.stage-stats.view)<1.5&&Math.abs(stats.height*4/3-stats.stage)<1);
            assert.equal(stats.count,2);
            if(screenshot&&width>500)await page.screenshot({path:screenshot});
            const screen=page.locator('#viewport');
            const before=await screen.screenshot();
            const toggle=page.locator('#toggle'),timeline=page.locator('#timeline');
            assert.equal(await timeline.inputValue(),'89');
            await page.selectOption('#speed','.5');
            await toggle.click();
            await page.evaluate(async()=>{
                const track=document.getElementById('timeline');
                const end=performance.now()+5000;
                while(Number(track.value)<=5||Number(track.value)>=70){
                    if(performance.now()>end)throw Error('playback did not advance');
                    await new Promise(requestAnimationFrame);
                }
            });
            await toggle.click();
            const paused=await timeline.inputValue();
            assert.equal(await toggle.textContent(),'Play');
            assert.ok(!before.equals(await screen.screenshot()));
            assert.equal(await timeline.inputValue(),paused);
            await page.focus('#timeline');
            await page.keyboard.press('Home');
            assert.equal(await timeline.inputValue(),'0');
            await page.keyboard.press('ArrowRight');
            assert.equal(await timeline.inputValue(),'1');
            await page.selectOption('#speed','2');
            await page.click('#restart');
            await page.getByRole('button',{name:'Replay'}).waitFor({timeout:7000});
            assert.equal(await timeline.inputValue(),'89');
            assert.deepEqual(errors,[]);
            console.log(JSON.stringify({width,...stats,paused}));
            await page.close();
        }
    }finally{await browser.close();}
}
main().catch(e=>{console.error(e);process.exitCode=1;});
