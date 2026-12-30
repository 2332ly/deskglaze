# 灵动岛的可选布局和交互

API 10 的 `provides=island-host` 插件可以在 `plugin.ini` 中声明以下选项。沿用 `opt_scene=1` 和 `island` 权限。未声明时沿用原有布局，旧宿主会忽略不认识的选项。提供者最多可声明 48 项设置，面向旧宿主时请把必须保留的设置放在前 32 项。

| 选项 | 取值和行为 |
| --- | --- |
| `opt_context` | 设为 1 时接收 `surface.context`。包含预览状态、最大化、遮挡、穿透和应用文件名，文件名需要 `window` 权限。 |
| `opt_press` | 0 悬停展开，1 点击展开，2 悬停细线预览、点击展开。旧提供者的点击模式仍可悬停细线展开。 |
| `opt_avoid` | 0 保持原样，1 在灵动岛所在屏幕全屏或前台窗口与岛重叠时收为细线，2 同时让鼠标穿透，按住 Shift 一秒可恢复交互。普通最大化本身不触发避让。全屏时两种模式的细线均不拦截输入。 |
| `opt_avoid_apps` | 逗号分隔的可执行文件名，匹配时也收为细线。需要 `window` 权限。 |
| `opt_slots` | 空闲信息数量，1 至 4，默认 2。按顺序读取 `opt_left`、`opt_right`、`opt_third`、`opt_fourth`。0 留空，1 时钟，2 日期，3 天气，4 CPU，5 内存，6 电量。 |
| `opt_min_width` | 空闲胶囊最小宽度，0 自适应，上限 600。 |
| `opt_width` | 展开宽度，0 使用预设，非零限制在 440 到 720 之间。 |
| `opt_parts`、`opt_span` | 用户开启活动并排后，分别限制展示数量（1 至 4）和总宽度（240 至 860）。主活动始终保留。 |
| `opt_overview` | 设为 1 时，仅在展开的首页提供 `surface.overview`。 |

首页可以用 `surface.pages` 配合 `activities` 和 `surface.overview` 组织摘要。后者提供 CPU、内存百分比、计时秒数，以及权限允许的任务数、媒体标题、音量比例、文件和剪贴板条数。没有相应权限的字段会省略。首页的 `controls` 支持绑定 `page.N`，其中 N 取当前快照的 `page.index`。切换页面后由宿主重新按权限提供详情。

展开音乐页时，如果有 `media` 权限且 `surface.motion === 1`、`surface.data.wordLine` 为真，可在 `frame.layers` 中为当前行放置 `source:'media.words'` 图层。宿主按原始时间高亮这一行，其他行仍由插件绘制。没有逐字时间时，使用 `data.lyrics` 和 `data.line` 绘制普通歌词。

## API 11 的耳机电量与通知

配套的官方灵动岛与环轨灵动岛依赖以下扩展，DeskGlaze 0.2.7 仅支持 API 10。发布插件前先确认相应的主程序已发布。

| 清单项 | 含义 |
| --- | --- |
| `flash_headset=1` | 需要 `island`、`audio`、`devices` 权限。允许显示蓝牙耳机电量，连接提示另外受 `flash_device` 控制。 |
| `opt_note_mode` | 需要 `flash_note=1`、`island` 和 `notifications` 权限。`sequence` 按到达顺序展示，`merge` 保持会话顺序并更新内容，`stack` 把最近的会话提到最前，最多露出三层。省略时沿用原有通知逻辑。 |
| `opt_note_time` | `banner` 跟随横幅，1 至 180 为独立秒数，`manual` 为手动关闭。 |
| `flash_note_hover`、`flash_note_count`、`flash_note_glow` | 设为 1 分别启用悬停暂停、待看消息计数和边缘辉光。 |

通知正文、关闭和点击动作由主程序处理。绘制 `frame.alert` 时，从宽度减去 `surface.alert.reserve`，从收起高度减去 `surface.alert.stack`，缺省均为 0。关闭只收起当前预览，数量按钮打开最近通知。队列最多保留 32 项，定时模式下排队超过 30 秒的消息不再补播。全屏、勿扰或切换提供者时清空预览。

音量页的 `surface.data.headset` 含 `name` 和 `battery`。后者的 `left`、`right`、`case`、`single` 分别为左右耳、充电盒及设备整体电量。每项为 `{level,charging}` 或 `null`，电量单位为百分比。连接提示的 `surface.alert.headset` 仅提供左右耳中的较低值或整体电量。未上报时不要画成 0%。

AirPods 和 Beats 的分项读数来自近距离的 BLE 被动广播，精度为 10% 一档。超过 30 秒没有新读数时退回 Windows 的设备电量。广播地址会轮换，附近的同系列耳机可能影响匹配。多副苹果耳机同时连接时不使用广播读数。插件不会收到蓝牙地址、设备容器标识或原始广播。

## 本机验证

使用独立的 `APPDATA` 目录启用官方岛，设置 `idle=0`、`press=2`、`hist=1`、`avoid=0`。运行 `cargo build --features shot`，随后执行 `target\debug\deskglaze.exe --shot islepeek isleaudit`。在该目录的 `DeskGlaze` 下检查 `peek-island.bmp`、`panel-island.bmp` 和 `log.txt`。测试模拟鼠标位置，不移动系统指针。

在独立配置中分别启用官方岛或环轨岛并设置 `note=1`、`note_time=manual`、`note_mode=stack` 和 `note_count=1`。执行 `target\debug\deskglaze.exe --shot islealerts`，检查日志中的 `islealerts ok` 和通知堆叠、通知页、耳机提示、音量页截图。此场景使用模拟消息和电量，真机仍需验证开盖、单耳使用、断连和重新连接。

在同一份测试配置中启用 `isle_shots=1`，执行 `target\debug\deskglaze.exe --shot islealerts:shot`。测试用合成图片打断一条手动关闭的通知，等待预览结束，再检查原来的通知能否关闭、通知页能否打开。`stack-shot-island.bmp` 和 `stack-resumed-island.bmp` 分别记录截图预览和恢复后的消息。
