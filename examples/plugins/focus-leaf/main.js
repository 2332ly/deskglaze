/// <reference path="../../../sdk/deskglaze.d.ts" />
desk.i18n.register({
  zh:{title:'一刻专注',start:'点击开始',stop:'点击停止',done:'专注完成',rest:'起身活动一下，放松眼睛。',again:'再来一轮',ok:'休息一下',toggle:'开始或停止专注',preview:'预览到点提醒'},
  en:{title:'Focus Leaf',start:'Click to start',stop:'Click to stop',done:'Session complete',rest:'Stand up and rest your eyes.',again:'Repeat',ok:'Take a break',toggle:'Start or stop focus',preview:'Preview reminder'}
});
const t=desk.i18n.t, duration=25*60000;
let end=desk.storage.get('end',0),timer;
function draw(){
  clearTimeout(timer);
  const left=end?Math.max(0,end-Date.now()):duration;
  const label=String(Math.ceil(left/60000)).padStart(2,'0')+' min';
  desk.bar({text:end?label:t('title'),icon:'E916',act:'toggle'});
  desk.layer('focus',{x:88,y:104,w:264,h:128,hit:true,level:'desktop',draw:[
    'rect 4 4 256 120 24 #103E36','circle 218 40 18 #DDF788',
    'line 211 40 225 40 2 #103E36',...(end?[]:['line 218 33 218 47 2 #103E36']),
    'bold 26 19 160 22 13 l #DDF788 '+t('title'),
    'bold 24 43 138 44 32 l #FAFFF2 '+label,
    'text 142 57 93 22 12 r #D0E9DE '+t(end?'stop':'start'),
    'rect 26 97 210 5 3 #387063','rect 26 97 '+Math.max(5,210*left/duration)+' 5 3 #DDF788'
  ]});
  if(end&&left>0)timer=setTimeout(draw,(left%60000||60000)+15);
}
function reminder(){
  return desk.notify({id:'focus',title:t('done'),sub:t('rest'),actions:[{act:'toggle',text:t('again')},{act:'rest',text:t('ok')}]});
}
function finish(){
  end=0;desk.storage.remove('end');draw();
  desk.events.emit('focus.changed',{});
  reminder().then(shown=>{if(shown)desk.sound.beep();});
}
function toggle(){
  if(end){desk.schedule.cancel('focus');end=0;}
  else {end=Date.now()+duration;desk.schedule.at('focus',end,finish);}
  desk.storage.set('end',end);draw();
  desk.events.emit('focus.changed',{});
  desk.layer('focus',{scale:0.92});
  desk.layer.animate('focus',{scale:1},{duration:340,easing:'spring'});
}
desk.commands.register('toggle',{title:t('toggle')},toggle);
desk.commands.register('preview',{title:t('preview')},reminder);
desk.on('layer',e=>{if(e.name==='focus'&&e.type==='up'&&e.button===0)toggle();});
desk.plugins.expose('status',['focus-reader'],()=>({end}),1);
if(end&&!desk.schedule.restore('focus',finish))desk.schedule.at('focus',end,finish);
draw();
