/// <reference path="../../../sdk/deskglaze.d.ts" />
let revision=0;
async function refresh() {
  const rev=++revision;
  let text;
  try {
    const service=await desk.plugins.connect('status',1,'focus-leaf');
    const {end}=await service.call();
    text=end>Date.now()?(desk.lang==='zh'?'专注中':'In focus'):(desk.lang==='zh'?'空闲':'Free');
  } catch {
    text=desk.lang==='zh'?'专注服务离线':'Focus offline';
  }
  if(rev===revision)desk.bar({text,act:'refresh'});
}
desk.on('act',refresh);
desk.on('plugins.changed',refresh);
desk.events.on('focus.changed',refresh);
refresh();
