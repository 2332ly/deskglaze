# 维护捐赠感谢榜

只改 [data/donors.json](../data/donors.json)。微信和支付宝仍用软件内置的个人收款码，名单由作者核对收款后更新。软件不读取收款消息或账单。

从设置侧栏或「关于软件」页顶部进入「支持作者」，可扫码捐赠、查看累计榜和最近捐赠。也可在设置中搜索「捐赠」或「收款码」。

## 加一笔捐赠

1. 在 `donations` 数组中追加记录，给它一个不重复的正整数 `id`。建议按顺序递增，同一天内编号越大表示越晚。
2. 把 `updated_at` 改成这次维护的日期，格式为 `YYYY-MM-DD`，不能早于任何一笔捐赠。当天可以多次更新。不要改变 `version`。
3. 在仓库根目录运行 `node tools/release/donors.mjs` 检查格式。提交并推送到 `main`，或合并到 `main` 后，GitHub Actions 自动同步，无需发版。

示例（金额单位为分，990 表示 ¥9.90）

```json
{
  "id": 4,
  "donor_id": "u001",
  "name": "小明",
  "github": "example",
  "amount": 990,
  "date": "2026-12-30",
  "message": "请喝杯奶茶"
}
```

| 字段 | 用法 |
| --- | --- |
| `id`、`amount`、`date` | 必填。每笔一个编号，金额为正整数，日期为收款日 |
| `name` | 展示名，最多 48 个字符。匿名时省略，也省略 `github` 和 `donor_id` |
| `donor_id` | 自定的稳定编号，最多 64 个字符。仅在确认是同一人时复用，否则省略。相同昵称不会自动合并 |
| `github` | 可选，只填 GitHub 用户名。用来显示头像和打开主页 |
| `message` | 可选，最多 160 个字符，单行。卡片只显示摘要 |

累计榜按总金额降序，同额按最近一笔在前，合并后使用最近一笔的展示信息。最近捐赠按日期及编号倒序逐笔展示。公开仓库和提交历史均可见，只填写获准公开的内容，不上传账单、交易号、联系方式或支付账户实名。软件包内也有构建时的名单副本。

## 同步和排错

[donors 工作流](../.github/workflows/donors.yml) 在 PR 中仅做检查。发布任务使用现有 `app-release` 环境的 `CNB_TOKEN` 和仓库变量 `CNB_REPO`，不需要主程序签名密钥。它把同一份 JSON 上传到固定预发布标签 `donors-v1`，并匿名下载核对，独立于软件版本和更新清单。配置见[分发说明](distribution.md)。

- 每次进入「支持作者」或「关于软件」，以及点击榜单旁的「刷新」时，都会请求最新名单。进行中的请求会复用。页面先显示缓存或内置名单，网络请求先访问 [CNB](https://cnb.cool/deskglaze/deskglaze/-/releases/download/donors-v1/donors.json)，失败、格式无效或日期倒退时再尝试 [GitHub](https://raw.githubusercontent.com/perfree/deskglaze/main/data/donors.json)。有效的空数组可清空旧名单。
- 如果两个来源都不可用，保留原名单。缓存位于 `%APPDATA%\DeskGlaze\donors`。
- 如果 CNB 同步失败，在 GitHub 的 Actions 中检查 `donors` 任务。修复权限或网络问题后，在 `main` 上手动运行该工作流补同步。
