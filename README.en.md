<div align="center">

<p><img src="assets/banner.webp" width="100%" alt="DeskGlaze with a translucent top bar and floating Dock over an alpine lake"></p>

**Add a Dock and top bar to Windows 10 or 11, with or without the Windows taskbar.**

[Official website](https://deskglaze.perfree.org.cn) · [**Download DeskGlaze**](https://github.com/perfree/deskglaze/releases/latest) · [CNB mirror](https://cnb.cool/deskglaze/deskglaze/-/releases) · [▶ Watch the 2-minute demo on Bilibili](https://www.bilibili.com/video/BV1Fp2gzwEek/) · [简体中文](README.md)

[Getting started](#getting-started) · [Preview](#preview) · [Settings](#settings) · [Plugins](#plugins) · [Updates and backups](#updates-and-backups) · [Build from source](#build-from-source)

</div>

## Getting started

1. On **Windows 11 or Windows 10 22H2**, download DeskGlaze from [GitHub Releases](https://github.com/perfree/deskglaze/releases/latest) or the [CNB mirror](https://cnb.cool/deskglaze/deskglaze/-/releases). We recommend the `setup.exe` installer, which covers both x64 and ARM. Once it is installed, skip to step 3. For a portable copy, choose `x64.zip` for most PCs or `arm64.zip` for Windows on ARM.
2. For the portable copy, **extract the entire archive** and keep `恢复系统任务栏.cmd` next to `deskglaze.exe`. Double-click the executable.
3. On first launch, the Dock appears above the Windows taskbar. Quick start lets you preview layouts and styles and explore the desktop. **Start when I sign in** and **Allow control of administrator windows** are preselected under **Essentials** on first launch. You can turn either off before confirming on the last page. Skipping or closing discards pending choices. Language changes and edits made in full Settings take effect immediately.

Reopen Quick start or What's new in **DeskGlaze Settings → About**. Use the left and right arrow keys to move between steps or press `Esc` to skip. Select **Resume** after visiting Settings or the plugin store. In Settings, a curved arrow beside a changed option restores its default value.

| Task | How |
| --- | --- |
| Keep the Windows taskbar | Choose **Appearance → Layout → Windows taskbar** to place the Dock above it. If that preset is missing, turn off **Hide the Windows taskbar** under **System → General** |
| Find a setting | Press `Ctrl+F` in Settings. Switch between English and Simplified Chinese under **System → General** |
| Launch at login | Enable **Start when I sign in** under **System → General** |
| Animate elevated windows like Task Manager | Leave **Allow control of administrator windows** selected in Quick start or select **Start Admin Helper** under **System → Animations → Genie effect**. Approve the Windows prompt to install the helper. |
| Quit and restore the taskbar | Right-click an empty part of the Dock or top bar and select **Quit and restore the taskbar** |
| **Recover a missing taskbar** | Double-click `恢复系统任务栏.cmd` or run `.\deskglaze.exe --restore` in PowerShell from the program folder |

> This guide and the previews follow `main`. The Windows taskbar layout, the window switcher and WebDAV backups need [v0.2.6](https://github.com/perfree/deskglaze/releases/tag/v0.2.6) or later.

## Preview

Right-click an empty part of the Dock or top bar and open **DeskGlaze settings → Appearance**. The cards use your wallpaper and Dock icons. **Hover to preview, click to apply.**

### Layout

Choose macOS for a centered Dock, try Ubuntu’s left-side Dock for more vertical space, or use Classic taskbar to see window titles. Changing layouts keeps your apps pinned.

![The pointer moves across macOS, Windows, Ubuntu and other layout cards in light mode to preview the Dock and taskbar positions](assets/layout-en.gif)

### Themes

The Split tiles theme gives each app its own background. Shelf puts the same row of icons on a low glass ledge. Choose from **23 themes and 12 color palettes**. The eight themes starting with Floating island keep your current palette.

![The pointer moves across Split tiles, Shelf, Floating island and Neon in light mode as the Dock icons bounce in sequence](assets/style-en.gif)

Scroll down to **My setups** under **Appearance → Themes** to save up to three combinations of layout, theme, pinned apps and enabled plugins. Save your current setup before experimenting so you can switch back.

### Plugin store and desktop interactions

Want network speed in the top bar, album art in the Dock or sticky notes on your desktop? Select **Plugin center** at the top of the Settings sidebar to open the **Plugin store**. Browse the categories below the featured plugin or search at the top right. **After installation, select Installed and switch the plugin on.**

Try the **Fun** category to invite Youtuan onto the Dock, stack five capybaras or toss in some fish food and see who gets there first. Click a plugin’s top bar icon to open its panel. For Falling Seasons, right-click the icon and choose **Toss everything up** to send the leaves flying off the Dock.

## Window and bar interactions

- **Drag a file to a window.** Hover over an app with multiple windows on the Dock or bar. Pause over the desired preview for about 0.3 seconds, then drop the file inside the activated app. Disabling previews restores cycling.
- **Move a window.** Drag a preview card across displays. Release to place the window at the outline, or press `Esc` to cancel. Resizable windows snap to halves on the left and right edges and quarters at the corners.
- **Search apps.** Repeating a short query favors your previous app choice. Exact names stay first. Alphanumeric words of four or more characters tolerate one insertion, deletion, replacement or adjacent swap. The local `usage.txt` retains at most 400 hashed query and app pairs with usage counts and timestamps.
- **Switch windows.** With the experimental switcher enabled, hold `Alt` after opening the cards. Press `1` through `9` to pick directly, or type letters to filter titles, app names and Pinyin. Backspace edits the filter. Release `Alt` to switch or press `Esc` to cancel.
- **Customize the bar.** Choose Floating islands in Layout or enable independent modules in Appearance. When space runs out, plugins can switch to compact text, then icons, then the overflow menu. Right-click to give a plugin priority. Select a style in the system animation settings for a live preview. Natural adds a slight bounce, Lively gives the island a longer, springier transition, and Subtle fades panels in and out quickly.
- **Preview screenshots.** Enable the option in your island provider's settings. Finish a WeChat `Alt+A` or Windows `PrtSc` capture and copy it to the clipboard for a five-second preview. Copying a regular PNG or bitmap also works. Saving a file alone does not trigger a preview. Clicking or dragging saves a PNG under Pictures/DeskGlaze and adds it to the shelf. Untouched images stay in memory only.

## Settings

| Where | What you can do |
| --- | --- |
| Dock | Drag in apps, folders or web shortcuts to pin them. Hold one icon over another to make a group. Hover for window previews and playback controls for apps that support Windows media controls |
| Dock → Behavior | Adjust magnification, use the wheel to switch between an app’s windows, or hide the Dock when a window covers it, is maximized or goes full screen |
| Pinned Dock app → Launch settings | Right-click a pinned desktop app to set arguments and a working directory. Extra arguments follow the shortcut’s own arguments. Changes apply on the next launch. Clicking an existing window still switches to it. Arguments are stored as plain text, so leave out passwords and tokens |
| App context menu → New window placement | Right-click an app in the Dock or App panel to remember its size and position, center it on open, or follow the app (default). Restoring a minimized window keeps its position |
| Control center → Volume mixer | Expand to see the app count for the current output device, with active apps first. The list fits one to four rows. Scroll inside it to reach the rest. Mute apps individually or move a slider above zero to unmute. Sound and Volume mixer fold independently |
| App panel → Starred | Right-click apps to star them and drag to reorder. The first two rows sit above your groups. Choose Starred as the default tab and bind Win to open Grid, List, Full screen or Compact list to return to it every time |
| Appearance → Colors & font → macOS names for Chinese | Use macOS names for File Explorer, Recycle Bin and App panel in Simplified Chinese. Local translations take precedence |
| Top bar → Items | Drag Start, task icons, the tray, the clock and plugins to the left, center or right, or hide them |
| Top bar → Actions | Set **Double-click** to **Task Manager** to open it from an empty part of the DeskGlaze bar, at the top or bottom of the screen |
| Plugin center → Installed → Dynamic island | Turn off **Show timer and stopwatch** to hide the shortcuts. Active timers keep running |
| System → General | Enable double-clicking empty desktop space to show or hide icons. Turning this off or quitting restores the original state. The watchdog restores it after a crash |
| App panel | Choose Grid, List, Full screen, Start menu, Columns, Compact list or Spotlight. Search by name, pinyin or initials. Group apps, files and folders together |
| App panel → File search in Spotlight | Off by default. Type two or more characters to look up local files and folders by name. Auto tries a running Everything instance first, then Windows Search. Select a result with the arrow keys and press Enter to open it |
| Hotkeys → Win + number for Dock apps | Off by default. Win + 1 through Win + 0 select the first ten apps or groups on the pointer’s screen. Press again to cycle an app’s windows. The launcher, separators and plugins don’t count |
| Window switcher | Enable the experimental `Alt+Tab` preview cards and adjust their size, rows and columns. It’s off by default. You can keep the Windows switcher for full-screen apps |
| Appearance → Material & edges | Adjust glass, opacity, shadow direction and distance. Liquid glass uses system blur, highlights and wallpaper refraction along the Dock edges. |
| System → Animations | Adjust animation speed, toggle the Genie effect for minimizing and restoring windows, or make windows wobble as you drag them |
| System → Displays | With multiple monitors connected, toggle the Dock and top bar per display and choose where the tray, island and alerts appear |

**Using the Dock alone**? Turn off **Show top bar** under **Top bar**, then enable **Tray and plugins when there is no top bar** under **Dock → What to show**. You can also limit the Dock to windows on the current virtual desktop there.

**Control center** lets you manage Wi-Fi, Bluetooth, brightness, volume and audio output. Open Resource monitor to sort apps by CPU or memory usage and end a task after confirmation.

**Notification center** groups alerts by app. Reading Windows notifications requires permission in Windows privacy settings. When DeskGlaze shows its own banners, it temporarily disables the corresponding Windows banners and restores them when you turn the option off or quit.

**Chat previews**

- In QQ's message settings, choose Windows notifications and enable message details. Allow Windows to receive QQ notifications.
- Turn on Feishu (Lark) and DingTalk previews individually in DeskGlaze's notification settings. Both are off by default. Enable desktop banners and message details in each app. DeskGlaze uses Windows accessibility APIs to read visible message labels, leaves the original pop-up in place and keeps the latest preview per app in the notification center. You can also show previews on the island.
- If the app skips a banner, hides details or provides no accessible text, the full message is unavailable. Enable icon flash alerts to get a generic reminder when the app flashes.

<details>
<summary>Hotkeys, hot corners and config.ini examples</summary>

Under **Settings → Hotkeys**, assign a tap of `Win` to open the app panel. Combinations like `Win+D` still work. You can also double-tap `Ctrl`, `Alt` or `Shift` to open a particular panel style, or assign actions like Control center and Task View to screen corners.

Choose **System → General → Edit config file**, add these lines, save and click **Reload**.

```ini
hotkey=ctrl+alt+t|wt.exe
hotkey=ctrl+alt+f|:apps:6
hotkey=ctrl+alt+m|:monitor
```

These open Windows Terminal, Spotlight and Resource monitor respectively. `:apps:6` uses Spotlight for that invocation only. Other targets include `:settings`, `:control`, `:calendar`, `:notes` and `:plugin:<plugin-id>`.

</details>

## Plugins

Open **Settings → Plugin center** and search by name, description or author. Select **Source** to change the download source or enter a custom mirror URL. Check the source and requested permissions before installing. Plugins that run scripts have the same permissions as your user account.

The [AI assistant example](docs/assistant-status.md) displays local task progress, approvals, completions, errors and reported quotas. Bar plugins can declare a short label and priority with `desk.bar({text:'Building 42%', compactText:'42%', icon:'E916', priority:75})`. Lower priorities collapse first. The range is 0 to 100 with a default of 50.

Select **Installed** to switch a plugin on, adjust its settings with the gear button or check for updates. You can turn individual plugins off and back on without reinstalling them.

Install [Dynamic Island](https://github.com/perfree/deskglaze-island) or [Orbit](https://github.com/perfree/deskglaze-island-orbit) from the plugin store. Both leave a thin line when idle. Turn on **Always visible** in the plugin settings to keep the island visible. Each provider designs its compact view, tabs and context menu. Switching preserves other plugins’ activities, their order and your block list. Select “…” to reach activities that do not fit in the tab strip.

- **Dynamic island** shows music, lyrics, timers and downloads. Enable **Show several activities at once** to see them side by side even when the island is collapsed.
- Update DeskGlaze and your island plugin to adjust the indicator’s length, thickness, style and opacity. Select **Lyrics and artist (two lines)** to keep the artist below the current lyric or track title. Click the cover to return to the player.
- To keep the Windows taskbar dark while switching apps between light and dark mode, set **Dark mode button** to **Apps only** in the island plugin settings. The default is **System and apps**. You can also choose **System only**.
- **Desktop widgets** snap to one another as you drag. Hold `Alt` to skip snapping. Hold `Ctrl` and click multiple widgets, then right-click to align or space them evenly.
- **Widget appearance** — In Desktop widgets 1.1.0, right-click a widget and choose **Manage widgets** to change its material, background opacity and blur, or choose Paper or No background. Desktop liquid glass uses background blur and highlights so windows moving in front stay out of the reflection.

<details>
<summary>Build a top bar plugin that shows CPU and memory usage</summary>

Create `%APPDATA%\DeskGlaze\plugins\my-stats\plugin.ini` and save the following as UTF-8. Under **Settings → Plugin center → Installed**, click **Reload** and enable the plugin.

```ini
name=System monitor
icon=E9D9
text=CPU {cpu}%  RAM {mem}%
every=2
menu=Task Manager | open=taskmgr.exe
```

Explore the [desktop clock](examples/plugins/desk-clock), [app search](examples/plugins/js-search), [Dock icon interaction](examples/plugins/dock-paw), [theme](examples/plugins/theme-paper) and [icon pack](examples/plugins/icon-pack) examples.

</details>

Share your work in the [plugin repository](https://github.com/perfree/deskglaze-plugins).

[API 11 guide](https://github.com/perfree/deskglaze-plugins/blob/main/docs/writing.en.md#api-11) · [TypeScript definitions](sdk/deskglaze.d.ts)

**[Plugin developer handbook](https://github.com/perfree/deskglaze-plugins/blob/main/docs/writing.en.md)** · [简体中文](https://github.com/perfree/deskglaze-plugins/blob/main/docs/writing.md)

Build your first plugin, publish island activities and explore native APIs, desktop layers, tray integration, testing and publishing.

## Updates and backups

- **Updates** — Manage update checks for DeskGlaze and enabled plugins under **Settings → System → Updates**. DeskGlaze verifies [signed update manifests and plugin catalogs](docs/distribution.md) and waits for confirmation before installing. To update manually, quit and extract the new archive over the program folder.
- **Backups** — Export or import settings under **System → General**. Backups include plugins, plugin data and custom icons. Keep them private as they may contain plugin API keys. Importing replaces your current settings.
- **Moving to another PC** — Upload a backup to your WebDAV server or NAS, then restore it on the other computer. Uploads are manual and only the most recent backup is kept.
- **Reporting a problem** — Settings and logs live in `%APPDATA%\DeskGlaze\`. **System → Report a problem** collects version and system details, with optional logs. Review the GitHub form before submitting an [issue](https://github.com/perfree/deskglaze/issues).

## Build from source

DeskGlaze uses Rust and Win32. On Windows, install the [Rust](https://rustup.rs/) MSVC toolchain, Visual Studio C++ Build Tools and the Windows SDK.

```powershell
git clone https://github.com/perfree/deskglaze.git
cd deskglaze
cargo test --locked
cargo build --release --locked
```

Keep `target\release\deskglaze.exe` and [`dist\恢复系统任务栏.cmd`](dist/恢复系统任务栏.cmd) in the same folder. Translations are in [lang](lang). Override individual entries locally in files of the same name under `%APPDATA%\DeskGlaze\lang\`.

## Contributors

Thank you to everyone who contributed code, improved the documentation or reported issues.

[![DeskGlaze contributors](https://contrib.rocks/image?repo=perfree/deskglaze)](https://github.com/perfree/deskglaze/graphs/contributors)

[View all contributors on GitHub](https://github.com/perfree/deskglaze/graphs/contributors)

## Credits and license

The design draws on public ideas from MacDock, glassbar, WiMac, AetherShell, ManagedShell and RetroBar. No code was copied from those projects.

DeskGlaze supports the [LINUX DO](https://linux.do) community.

[MIT](LICENSE) © perfree
