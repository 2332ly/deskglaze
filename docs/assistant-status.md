# AI 助手示例 · AI assistant

把 [ai-assistant](../examples/plugins/ai-assistant) 文件夹复制到 `%APPDATA%\DeskGlaze\plugins\ai-assistant`，保留目录名。在插件中心的「已安装」页重新载入、启用并确认文件和通知权限。需要岛上提醒时，另行启用灵动岛。插件本身使用 API 10，无需额外运行时。命令行上报工具需要 Python 3.10 或更新版。

Copy the example directory to `%APPDATA%\DeskGlaze\plugins\ai-assistant`. Keep the directory name. Reload and enable it in Plugin center → Installed and grant files and notifications. Enable an island provider for island alerts. The optional reporter requires Python 3.10+.

## 从仓库根目录试用 · Try from the repository root

```powershell
python tools/assistant_status.py codex running --label "Build" --progress 42 --used 12 --limit 50 --reset "18:00"
python tools/assistant_status.py claude waiting --label "Review"
python tools/assistant_status.py codex done --label "Build"
python tools/assistant_status.py local error --label "Tests"
python tools/assistant_status.py local clear
```

每次执行一条，等待约 4 秒。打开插件面板可查看其他来源、额度及标记已读。每个来源只保留最后一条上报，超过 24 小时不显示。待确认与失败优先，最近 60 秒的新提醒只通知一次。标记已读只收起提醒，不会替你批准任务。用 `clear` 删除对应来源的文件。

Run one command at a time and allow four seconds for refresh. The panel lists each source's latest report from the last 24 hours and its optional usage. Waiting and failed tasks take priority. New alerts within 60 seconds are notified once. Dismiss only clears the reminder. Use `clear` to remove the local file.

## 接入本地任务 · Local integration

在任务开始、等待、完成或失败时调用上面的命令。也可以通过标准输入或 `--event` 传入 JSON。适配器只识别下表中的事件名，忽略其他字段。建议使用标准输入，避免把事件内容写进命令行。下表给出适配器接受的格式，具体事件由调用方提供。

Call the reporter on state changes, or supply JSON via stdin or `--event`. Prefer stdin to keep event data out of command lines. Only these event names are used. The adapter discards all other fields.

| JSON field | Value | State |
| --- | --- | --- |
| `hook_event_name` | `UserPromptSubmit` | `running` |
| `hook_event_name` | `PermissionRequest`, `Notification` | `waiting` |
| `hook_event_name` | `Stop` | `done` |
| `type` | `agent-turn-complete` | `done` |

```powershell
'{"hook_event_name":"PermissionRequest"}' | python tools/assistant_status.py claude
'{"type":"agent-turn-complete"}' | python tools/assistant_status.py codex
```

也可以直接将 UTF-8 JSON 原子替换到 `%APPDATA%\DeskGlaze\plugins-data\ai-assistant\files\` 下的 `codex.json`、`claude.json` 或 `local.json`。下例中 `at` 要换成当前 Unix 毫秒时间戳。每次更新要带上仍需显示的额度字段。插件只使用上报的数字，不查询账号。标签与额度会出现在桌面，避免填写敏感信息。

A custom producer can atomically replace `codex.json`, `claude.json` or `local.json` in the plugin data directory above. Replace `at` with the current Unix time in milliseconds. Include any usage values on each update. The plugin uses only reported figures and never queries accounts. Labels are visible on the desktop.

```json
{"state":"running","at":0,"label":"Build","progress":42,"used":12,"limit":50,"reset":"18:00"}
```
