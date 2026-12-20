const {chromium}=require('playwright-core');
const {readFileSync}=require('fs'),{join}=require('path'),assert=require('node:assert/strict');
const load=name=>readFileSync(join(__dirname,'..','ui',name),'utf8');
const data = {
sources:[{id:"w:7",name:"Тестовое окно",pid:7,monitor:false,exe:"test.exe"},{id:"w:8",name:"Второе окно",pid:8,monitor:false,exe:"test2.exe"},{id:"m:1",name:"Монитор 1",pid:0,monitor:true}],
  mics:[{id:"a", name:"Имитация микрофона"}],active:false,replay:false,recording:false,paused:false,seconds:0,elapsed:0,peaks:[0,0,0],message:"",drops:0,
  clips:[],recoverable:0,shareOverlayActive:false,captureMonitor:false,clipCooldownMs:0,
  settings:{shareOverlay:false,notifications:true,source:"",audio:"game",mic:"",chat:0,separate:false,volumes:[100,100,100],bitrates:[320,128,192],width:1920,height:1080,fps:60,mbps:20,before:30,dir:"C:\\Video",keys:["PgDn","F9","Shift+F9","F10","Ctrl+Alt+V"],global:false,theme:"void",layout:"compact",accent:"violet",position:"right",primary:"replay",order:["replay","clip","record","pause","mark"],auto:false}
};
Object.assign(data.settings,{source:'w:7',mic:'a',separate:true,fastNvenc:true,mbps:25});
data.sources[0].name='Deadlock'; data.sources[0].exe='deadlock.exe';
data.clips=[30,20,30].map((duration,i)=>({id:"t"+i,game:"Deadlock",name:"Deadlock "+i+".mp4",size:111111,duration,marks:[],date:"2026-12-20T15:"+(51-4*i)+":15Z"}));
Object.assign(data,{overlay:true,replay:true,recording:false,active:true,freeBytes:211749355520,seconds:30,peaks:[60,33,0],memory:288013019,runningSettings:{...data.settings}});
(async()=>{
const browser=await chromium.launch({executablePath:"C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",headless:true,args:["--disable-gpu","--disable-background-networking","--no-first-run"]});
try{
const errors=[];
async function surface(kind,initial) {
const page=await browser.newPage({viewport:{width:1920,height:1080}});
page.setDefaultTimeout(2500);page.on("pageerror",err=>{errors.push(err.message);console.log("Error",err)});
await page.route("**/*",route=>route.abort());
await page.setContent(load("index.html").replace('<html lang="ru">','<html lang="ru" data-surface="'+kind+'">').replace('<link rel="stylesheet" href="style.css">',()=>"<style>"+load("style.css")+"</style>").replace('<script src="app.js"></script>',()=>"<script>"+load("app.js")+"</script>"));
await page.evaluate(data=>{window.log=[];window.mock=data;window.ipc={postMessage:s=>{const command=JSON.parse(s);log.push(command);if(command.settings) mock.settings=command.settings;}};update(mock)},initial);
return page;
}
const page=await surface('overlay',data);
for (const layout of [{},{capture:{x:0.03,y:0},audio:{x:0.02,y:0.45},clips:{x:0.9,y:0}},
  {capture:{x:0.5,y:0.5,locked:true},audio:{x:0.5,y:0.5},clips:{x:0.5,y:0.5},quality:{x:0.5,y:0.5}},{}]) {
await page.evaluate(layout=>{mock.settings.overlayLayout=layout;update(mock)},layout);
for(const [width,height] of [[1920,1080],[1366,768],[1024,640],[960,540],[1280,720]]){
await page.setViewportSize({width,height});await page.waitForTimeout(100);

const r=await page.evaluate(()=>[...document.querySelectorAll('.floating-panel')].map(e=>{let b=e.getBoundingClientRect();return [e.id,...[b.left,b.top,b.right,b.bottom].map(Math.round)]}));
assert.equal(r.length,5);assert(await page.isVisible('#overlay'));assert(!await page.isVisible('#open-overlay'));
for(let [i,[name,x,y,w,h]] of r.entries()){
if(x<0||y<0||w>width||h>height||x>=w||y>=h)errors.push([width,'bounds',name,[x,y,w,h]]);
for(let [n2,x2,y2,w2,h2] of r.slice(i+1))if(Math.min(w,w2)>Math.max(x,x2)&&Math.min(h,h2)>Math.max(y,y2))errors.push([width,'intersects',name,n2]);
}console.log(width,JSON.stringify(r.map(e=>e.slice(1))));
}
assert.deepEqual(await page.evaluate(()=>mock.settings.overlayLayout),layout);
}
console.log('layout',JSON.stringify(errors));
const grip=await page.locator('[data-drag="capture"]').boundingBox();
const initial=await page.locator('#widget-capture').boundingBox();
await page.mouse.move(grip.x+12,grip.y+12);await page.mouse.down();
await page.mouse.move(grip.x+265,grip.y+12,{steps:10});await page.mouse.up();
assert((await page.locator('#widget-capture').boundingBox()).x>initial.x+100);
await page.click('#overlay-style');await page.click('#overlay-reset');await page.keyboard.press('Escape');
await page.waitForTimeout(100);
for(const [idx,id] of ['capture','audio','clips','quality'].entries()){
await page.click('[data-edit-widget="'+id+'"]');
assert.equal(await page.inputValue("#edit-target"),id);
await page.click('button[data-material="matte"]');await page.locator('#edit-swatches button').nth(idx+1).click();
await page.locator('#edit-opacity').focus();await page.keyboard.press('Home');await page.keyboard.press('Escape');
await page.click('[data-pin="'+id+'"]');await page.waitForTimeout(100);
const st=await page.evaluate(id=>mock.settings.overlayLayout[id],id);console.log(id,st);assert.equal(st.opacity,35);assert.equal(st.material,"matte");assert(st.locked);
await page.click('[data-widget-toggle="'+id+'"]');assert(!(await page.isVisible('#widget-'+id)));await page.click('[data-widget-toggle="'+id+'"]');assert(await page.isVisible('#widget-'+id));
}
await page.click('#overlay-style');await page.selectOption('#edit-position','bottom');await page.keyboard.press('Escape');await page.waitForTimeout(100);
assert((await page.locator('#overlay-toolbar').boundingBox()).y>500);
for(const id of ['audio','quality','gallery']){await page.click('.widget [data-sheet="'+id+'"]');assert(await page.isVisible('#overlay-sheet'));await page.keyboard.press('Escape')}
// Each document gets the same saved preference, independently from the
// currently effective display affinity reported by the host.
const sync = (doc,changes) => doc.evaluate(patch=>update(Object.assign(mock,patch)),changes);
async function checkSharing(doc,suffix,checked,status,detail) {
  const input='#share-overlay'+suffix, label='#share-status'+suffix;
  assert(await doc.isVisible(input));
  assert.equal(await doc.isChecked(input),checked);
  assert.equal(await doc.innerText(label+' strong'),status);
  assert.match(await doc.innerText(label+' span'),detail);
}
async function setSharing(doc,suffix,enabled) {
  const before=await doc.evaluate(()=>log.length);
  await doc.locator('#share-overlay'+suffix).setChecked(enabled);
  const commands=await doc.evaluate(n=>log.slice(n),before);
  assert.deepEqual(commands.map(c=>c.cmd),['settings']);
  assert.equal(commands[0].settings.shareOverlay,enabled);
}
const saved = doc => doc.evaluate(()=>mock.settings);
async function checkClip(doc,overlay) {
  const selector=overlay?'[data-overlay-cmd=clip]':'[data-cmd=clip]';
  const button=doc.locator(selector);
  assert(await button.isEnabled());
  assert.equal(await button.locator('kbd').textContent(),'PgDn');
  const box=await button.boundingBox();
  const start=await doc.evaluate(()=>log.length);
  await button.evaluate(b=>{b.click(); b.click()});
  assert.deepEqual(await doc.evaluate(n=>log.slice(n),start),[{cmd:'clip'}]);
  for (const [ms,sec] of [[3000,3],[1900,2],[50,1]]) {
    await sync(doc,{clipCooldownMs:ms});
    assert(await button.isDisabled());
    assert.equal(await button.getAttribute('data-cooldown'),'Клип через '+sec+' с');
    assert.deepEqual(await button.boundingBox(),box);
    await button.evaluate(b=>b.click());
  }
  assert.equal(await doc.evaluate(n=>log.length-n,start),1);
  await sync(doc,{clipCooldownMs:0});
  assert(await button.isEnabled());
  assert.equal(await button.getAttribute('data-cooldown'),null);
  assert.deepEqual(await button.boundingBox(),box);
  for (const n of [1,90]) {
    await sync(doc,{seconds:95,runningSettings:{...data.settings,before:n}});
    const stamp=n===1?'00:01':'01:30';
    if(overlay) assert.equal(await doc.innerText('#overlay-buffer'),stamp+' / '+stamp);
    else {
      assert.equal(await doc.innerText('#seconds'),stamp);
      assert.equal(await doc.getAttribute('#meter','aria-valuemax'),String(n));
    }
  }
  await sync(doc,{seconds:0,runningSettings:data.runningSettings});
  assert(await button.isDisabled());
  await sync(doc,{seconds:data.seconds});
  assert(await button.isEnabled());
}
async function checkNotices(doc,suffix) {
  const toggle=doc.locator('#notifications'+suffix), preview=doc.locator('#test-notice'+suffix);
  const original=await saved(doc);
  assert(await toggle.isVisible() && await toggle.isChecked());
  assert(await preview.isEnabled());
  const start=await doc.evaluate(()=>log.length);
  await preview.click();
  await toggle.uncheck();
  assert(await preview.isDisabled());
  await preview.evaluate(b=>b.click());
  assert.deepEqual(await saved(doc),{...original,notifications:false});
  await toggle.check();
  assert(await preview.isEnabled());
  assert.deepEqual(await saved(doc),original);
  assert.deepEqual(await doc.evaluate(n=>log.slice(n).map(c=>c.cmd),start),['test-notice','settings','settings']);
}
await checkClip(page,true);
await page.click('#overlay-style');
await checkSharing(page,'-editor',false,'Скрыт.',/весь экран/);
await setSharing(page,'-editor',true);
await checkSharing(page,'-editor',true,'Скрыт.',/ещё не применено/);
await sync(page,{shareOverlayActive:true});
await checkSharing(page,'-editor',true,'Виден.',/клипы и записи/);
await checkNotices(page,'-editor');
await page.selectOption('#edit-target','audio');
assert(!await page.isVisible('#share-overlay-editor'));
assert(!await page.isVisible('#notifications-editor'));
await page.selectOption('#edit-target','toolbar');
const monitor={...data.settings,source:'m:1'};
const panel=await surface('panel',{...data,settings:await saved(page),overlay:false,shareOverlayActive:true});
await checkClip(panel,false);
assert.deepEqual(await panel.locator('#replay-buttons button,#record-buttons button').evaluateAll(bs=>bs.map(b=>b.dataset.cmd)),data.settings.order);
assert.equal(await panel.locator('#bindings button').count(),5);
assert.equal(await panel.getAttribute('#open-overlay','title'),'Оверлей · Ctrl+Alt+V');
assert.equal(await panel.innerText('[data-cmd=record] kbd'),'F9');
for(const [cmd,key] of [['pause','Shift+F9'],['mark','F10']])
  assert((await panel.getAttribute('[data-cmd='+cmd+']','title')).endsWith(key));
await panel.click('[data-nav=hotkeys]');
for(const [i,key] of data.settings.keys.entries()) {
  await panel.click('#key'+i);
  assert.equal(await panel.inputValue('#key-name'),key.split('+').at(-1));
  await panel.keyboard.press('Escape');
}
await panel.click('[data-nav=quality]');
assert.equal(await panel.getAttribute('#before','min'),'1');
assert.equal(await panel.getAttribute('#before','max'),'90');
await panel.click('#apply-profile');
assert.equal((await saved(panel)).before,30);
assert.deepEqual((await saved(panel)).keys,data.settings.keys);
await panel.click('[data-nav=style]');
await checkNotices(panel,'');
console.log('PASS single clip, hotkeys, cooldown and notification controls in both documents');
await checkSharing(panel,'',true,'Виден.',/весь экран/);
const monitorReplay={captureMonitor:true,shareOverlayActive:false,runningSettings:monitor};
const monitorRecording={...monitorReplay,replay:false,recording:true};
const stopped={captureMonitor:false,shareOverlayActive:true,active:false,replay:false,recording:false,runningSettings:null};
for (const [doc,suffix] of [[panel,''],[page,'-editor']]) {
  const initial=await saved(doc);
  for (const capture of [monitorReplay,monitorRecording]) {
    // Newer Windows can exclude just the overlay from VOID's monitor capture.
    await sync(doc,{...capture,shareOverlayActive:true});
    await checkSharing(doc,suffix,true,'Виден.',/весь экран/);
    // Fallback temporarily excludes it from all captures, preserving the choice.
    await sync(doc,capture);
    await checkSharing(doc,suffix,true,'Временно скрыт.',/остановки записи и повтора/);
  }
  await sync(doc,stopped);
  await checkSharing(doc,suffix,true,'Виден.',/весь экран/);
  assert.deepEqual(await saved(doc),initial);
}
await sync(panel,{...monitorRecording,active:true});
await setSharing(panel,'',false);
await checkSharing(panel,'',false,'Скрыт.',/весь экран/);
await setSharing(panel,'',true);
await checkSharing(panel,'',true,'Временно скрыт.',/возобновится/);
await setSharing(panel,'',false);
await sync(page,{settings:await saved(panel),shareOverlayActive:false});
await checkSharing(page,'-editor',false,'Скрыт.',/весь экран/);
await page.keyboard.press('Escape');
console.log('PASS sharing preferences, effective state, selective exclusion and fallback in both documents');
assert(!await page.evaluate(()=>log.some(c=>c.cmd==='show-panel')));assert.deepEqual(errors,[]);console.log("PASS");
}finally{await browser.close()}
})().catch(err=>{console.error(err);process.exitCode=1});
