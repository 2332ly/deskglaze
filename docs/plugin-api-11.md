# DeskGlaze 插件 API 11

在 `plugin.ini` 声明 `api=11` 后，JS 宿主才会载入扩展。旧版插件继续使用原有运行时。新增权限在清单的 `permissions` 中按需声明，可在插件设置中管理。接口类型见 [deskglaze.d.ts](../sdk/deskglaze.d.ts)。

第一次写插件可先读[开发手册](https://github.com/perfree/deskglaze-plugins/blob/main/docs/writing.md)。清单的 `api` 是最低宿主版本，`desk.api` 是当前主程序支持的版本。旧清单即使运行在新主程序里，也要显式升级到 `api=11` 才能加载这些扩展。只用原有接口的插件可以保留原版本。

| 想做什么 | 需要的权限 | 入口 |
| --- | --- | --- |
| 响铃、播放音效、朗读 | `sound` | [声音和提醒](#声音和提醒) |
| 控制应用音量、订阅五段频谱 | 分别用 `audio`、`spectrum` | [服务与事件](#服务与事件) |
| 动画、拖入文件 | 分别用 `layer`、`files`，图层接收拖放需两者 | [画面、拖放与二进制](#画面拖放与二进制) |
| 查找和调用其他插件的服务 | 双方都要 `bus` | [服务与事件](#服务与事件) |
| 定时、存表、翻译、长连接 | 只有网络请求需要 `net` | [持久化、网络与翻译](#持久化网络与翻译) |

## 声音和提醒

在 `%APPDATA%\DeskGlaze\plugins\bell-check\` 新建以下两个 UTF-8 文件。在插件中心启用后，点击顶栏「试听」。这里用系统提示音，无需准备音频文件。

**plugin.ini**

```ini
name=提示音测试
version=1.0.0
api=11
js=main.js
permissions=sound
```

**main.js**

```js
desk.bar({text:'试听', act:'demo'});
desk.on('act', async ({act}) => {
  if (act !== 'demo') return;
  try {
    await desk.sound.beep('info');
  } catch (error) {
    console.error(String(error));
  }
});
```

要试听自己的文件，把 `bell.wav` 放在 `main.js` 同级，并把上例的 `await desk.sound.beep('info');` 替换为以下代码。发布时也将文件加入安装包的 `FILES` 列表。

```js
const sound = await desk.sound.play('bell.wav', {volume:0.35});
if (sound.id === 0) console.log('当前处于静音状态');
```

- `sound` 允许播放插件根目录的 WAV、MP3、OGG 文件，单文件最大 4 MiB。实际解码能力取决于 Windows 组件。播放返回的句柄支持暂停、继续、音量和停止，提交成功不保证设备实际发声。音量区间为 0 到 1，`loop` 控制循环。
- `desk.sound.beep('info')` 使用系统提示音。`desk.speech.speak(text, options)` 使用系统语音，最多 256 个字符，返回同类句柄。每实例并发最多 4 路，一秒最多启动 8 次。独立静音、勿扰和全屏策略会停止插件播放，静默期的新请求返回 0 号句柄。
- `desk.notify` 支持 `id`、`title`、`sub`、`icon`、`sound` 和最多 3 个 `actions`。点击发送 `act` 事件。带 `sound` 的通知在展示时才请求播放。每实例只保留最新一条等待展示的通知。用 `desk.notification.update(id, value)` 或 `dismiss(id)` 更新或撤回，返回值表示能否找到对应通知。更新时传入完整标题、正文和按钮。

## 画面、拖放与二进制

- 声明 `layer`，先创建图层，再调用 `desk.layer.animate(name, {x,y,scale,rotate,opacity}, {duration:300,easing:'spring',fps:60})`。旋转单位为度，透明度为 0 到 1。缓动可选 `smooth`、`linear`、`out`、`spring`。`desk.animation.sprite(name,{image:'frames.png',columns:6,rows:2,fps:12,loop:true})` 按行播放。相同图层的新动画替换旧动画，`desk.animation.cancel(name)` 停止。正常完成返回 true，被替换或取消返回 false。
- 动画共用一个定时器，按屏幕刷新率限帧，最高 120 fps，空闲或省电时最高 8 fps。全屏暂停绘制，恢复时按经过的时间定位。关闭图层用 `desk.layer(name,null)`。
- `desk.image.load('icon.png',128,128)` 在工作线程读取包内图片，按比例缩小，源文件最大 4 MiB，输出边长上限 512。返回宽、高、预乘透明度的 BGRA 像素和 `resize(w,h)`。缩放会重新读取源图。
- `files` 允许 `desk.files.readBytes(name)` 和 `writeBytes(name, bytes)` 在实例数据目录读写单个文件，上限 1 MiB。文件名不含路径。包内资源与可写数据目录分开。
- 订阅 `drop` 并声明 `files` 可从插件 Dock 项、面板和展开的灵动岛接收文件。图层还要设置 `acceptDrop:['files']`。事件只提供目标和至多 16 个文件的名称、临时编号，下一次拖放或卸载后旧编号失效。

```js
desk.on('drop', async ({files}) => {
  for (const f of files) {
    const bytes = await desk.files.readDropped(f.id);
    console.log(f.name, bytes.byteLength);
  }
});
```

## 服务与事件

双方声明 `bus`。服务提供者给出调用者实例 ID 白名单，服务名使用 1 到 48 位英文字母、数字、点、下划线或短横线。版本范围为 1 到 65535。每实例最多 32 项服务，每项最多允许 32 个调用者。

```js
// 提供者 weather-demo/main.js
const release = desk.plugins.expose('temperature', ['clock-demo'], () => 26, 2);
await release.ready;
// 停止提供时调用 await release()
```

```js
// 调用者 clock-demo/main.js
const providers = await desk.plugins.discover('temperature', 2);
if (providers.length) {
  const service = await desk.plugins.connect('temperature', 2, providers[0].id);
  console.log(await service.call());
}
```

示例中先启用提供者，再启用调用者。如果提供者后启动，订阅 `desk.on('plugins.changed', refresh)` 并在 `refresh` 中重试。服务名和实例 ID 要与提供者的声明完全一致。发现只返回允许当前实例调用的在线服务。连接会记住提供者和版本，版本更换后重新发现。每实例至多 16 个未完成调用，超时为 5 秒。监听 `plugins.changed` 处理上下线，业务状态变化用 `desk.events.emit` 和 `desk.events.on`，广播内容对其他获准使用总线的插件可见，避免广播敏感数据。

通过 `const off=desk.on(name,fn)` 订阅，调用 `off()` 释放。宿主按订阅启用监听。

| 事件或操作 | 权限 | 说明 |
| --- | --- | --- |
| `system.lock`、`system.unlock`、`system.suspend`、`system.resume` | 无 | Windows 会话和电源通知 |
| `fullscreen.changed`、`idle.changed` | 无 | 布尔值，空闲阈值为 5 分钟 |
| `app.started`、`app.closed` | window | 应用首个窗口出现或最后一个窗口关闭，提供 exe 和 id |
| `dock.itemHovered`、`dock.itemClicked` | layout | Dock 项编号 |
| `clipboard.changed` | clipboard | 变动信号，不附带剪贴板正文 |
| `device.connected`、`device.disconnected`、`desk.devices.brightness(value?)` | devices | 设备变化、读写亮度，设备支持程度取决于硬件 |
| `desk.audio.sessions()`、`setSession(id,{volume,mute})` | audio | 应用音量和静音，音量区间为 0 到 1 |
| `desk.media.onSpectrum(fn)` | spectrum | 共享系统回环采样，五段强度值，最高约每秒 15 次，全屏和省电时暂停 |
| `calendar.changed`、`desk.calendar.events(from,to)` | calendar | 只读已同步日历，Unix 毫秒，默认未来 7 天，最长 366 天，至多 128 条 |

## 持久化、网络与翻译

- `desk.schedule.at('remind', Date.now()+60000, fn)` 保存一次性任务。重启后在入口调用 `desk.schedule.restore('remind', fn)` 绑定回调。每日和每周任务用 `daily(id,'09:30',fn)` 或 `weekly(id,[1,3,5],'09:30',fn)`，本地时间，周日为 0。运行时每实例最多 64 项。插件未运行时不会唤醒主程序，恢复后默认补一次，末尾传 `{missed:'skip'}` 可跳过迟到一分钟以上的任务。用 `cancel(id)` 删除。
- `const table=desk.db.table('tasks')` 创建结构化表，支持 `put({id:1,done:false})`、`get(1)`、`query({done:false},100)`、`remove(1)`、`clear()`。主键是数字或字符串，查询为字段等值匹配。单表最多 4096 行，和计划、普通存储共享 1 MiB JSON 额度及合并写入机制。保留 `@table/` 和 `@alarm/` 键前缀。
- `net` 允许用 ArrayBuffer 或类型化数组作为 fetch 请求体，响应支持 `arrayBuffer()`。请求体上限 256 KiB，响应上限 1 MiB。
- `desk.net.webSocket(url,{open,message,close})` 的 `open` 回调收到连接，可用 `send(text)` 发送文本。接收文本或 ArrayBuffer。`desk.net.sse(url,{message,close})` 接收 SSE 的 data 字段并合并多行。使用 WSS、HTTPS 或本机地址。每实例合计最多两条连接，单消息上限 64 KiB。调用 `close()` 释放，重连由插件控制。
- `desk.i18n.register({zh:{hello:'你好，{name}'},en:{hello:'Hello, {name}'}})` 注册翻译，`desk.i18n.t('hello',{name:'Ada'})` 按当前语言、英文、键名依次回退。

## 资源管理

打开运行中 JS 插件的设置详情页可见资源卡片、已发布服务及有声音权限的插件的独立静音开关。CPU 采样仅在检查期间启用，首个样本没有时间差，显示横线。JS CPU 是回调期间的线程单核占用，JS 堆来自 QuickJS，网络统计累计的请求和响应内容字节数。原生解码、工作线程、GPU 和整个宿主进程的占用需要另用系统工具测量。插件卸载会清除订阅、服务和拖放授权，关闭连接并停止播放。

### 调试检查

- 启用前运行 `python tools/plugin.py check <插件目录>`。检查通过后重新加载插件，查看运行日志里的权限、文件名或解码错误。
- 没有声音时，依次检查 `api=11`、`permissions=sound`、插件详情的「允许播放声音」、勿扰和全屏状态。系统提示音还会受 Windows 声音方案影响。
- 只在面板展示期间需要频谱时，在 `show` 注册 `desk.media.onSpectrum`，在 `hide` 调用它返回的取消函数。用完的长连接调用 `close()`，循环播放调用 `stop()`，避免插件常驻时继续占用资源。
- 验证持久化任务时，先用稳定 ID 创建一次性任务，再重载插件并调用 `restore`。每次启动都用新的时间调用 `at` 会不断推迟触发时间。
