# 主题编写说明（JSON 主题文件）

[English](themes.en.md) · [使用指南](guide.zh-CN.md) · [返回首页](../README.md)

泉涌（QuanY）内置 5 套主题（晴空蓝 `sky`［默认］、深夜黑 `night`、宣纸白 `paper`、薄雾灰 `mist`、松烟青纸 `sage`），同时支持把自定义主题写成纯数据 JSON 文件。
主题文件**只包含颜色与名称**，不含任何 CSS 或脚本；所有色值都会经过严格白名单校验，
因此一个主题文件永远无法注入样式或执行代码。

## 主题目录

自定义主题放在数据目录下的 `themes/` 文件夹里：

| 运行形态 | 主题目录 |
| --- | --- |
| 安装版 | `%LOCALAPPDATA%\cn.quany.writer\themes\` |
| 便携版 | `<EXE 所在目录>\QuanY-Data\themes\` |
| 开发版 | `<仓库根>\.quany-dev\data\themes\` |
| 独立稿本（`--workspace`） | `<工作目录>\themes\` |

最快的做法：打开 **设置中心 → 外观与排版**，点「导出当前主题模板」。
泉涌会以当前主题为蓝本写出一份带完整字段与说明的 `.json`，
文件名自动避让（如 `custom-sky.json` → `custom-sky-2.json` → `custom-sky-3.json`…），
**绝不覆盖你已有的文件**。

改完 JSON 后点「重新加载」，所有已打开的窗口（主编辑窗、独立大纲窗口、设置窗）
会当场同步换色，代码高亮、Mermaid 与 ECharts 一并刷新。
若某个文件损坏，设置页会温和地列出文件名与原因，其余主题不受影响。

## 完整字段表

`schema_version` 目前固定为 `1`。

| 字段 | 必填 | 类型 | 说明 |
| --- | --- | --- | --- |
| `schema_version` | 是 | `1` | 固定为 `1` |
| `id` | 是 | 字符串 | 安全标识符，正则 `^[a-z0-9][a-z0-9_-]{0,47}$`；不可与内置 `sky` / `night` / `paper` / `mist` / `sage` 重名 |
| `name` | 是 | 对象或字符串 | `{ "zh": "...", "en": "..." }`；写成单个字符串时中英文同名。1–64 字符，不含控制字符 |
| `mode` | 是 | `"light"` \| `"dark"` | 决定 `color-scheme`、阴影与 Mermaid 明暗 |
| `extends` | 否 | 内置主题 id | 继承哪一套基座；不填时 `light` 继承 `sky`，`dark` 继承 `night` |
| `colors` | 否 | 对象 | 界面与纸张语义 Token，见下表 |
| `syntax` | 否 | 对象 | 代码块语义高亮 Token，见下表 |
| `chart` | 否 | 字符串数组 | 最多 8 个颜色，依次映射到 `--chart-1` … `--chart-8`；未填满的槽位沿用基座 |

### `colors`

| Token | CSS 变量 | 含义 |
| --- | --- | --- |
| `canvas` | `--canvas` | 纸面底色 |
| `chrome` | `--chrome` | 标题栏、侧栏等界面底色 |
| `ink` | `--ink` | 正文文字 |
| `muted` | `--muted` | 次要文字 |
| `subtle` | `--subtle` | 更弱的文字与占位符 |
| `line` | `--line` | 细分隔线 |
| `border` | `--border` | 面板与控件描边 |
| `hover` | `--hover` | 悬停底色 |
| `tab` | `--tab` | 标签页底色 |
| `panel` | `--panel` | 浮层毛玻璃底色 |
| `accent` | `--accent` | 强调色 |
| `accent_soft` | `--accent-soft` | 强调色的淡底 |
| `draft` | `--draft` | 草稿标记 |
| `saved` | `--saved` | 已保存标记 |
| `error` | `--error` | 错误提示 |
| `format_md_ink` | `--format-md-ink` | Markdown 徽标文字 |
| `format_md_bg` | `--format-md-bg` | Markdown 徽标底色 |
| `format_txt_ink` | `--format-txt-ink` | TXT 徽标文字 |
| `format_txt_bg` | `--format-txt-bg` | TXT 徽标底色 |

### `syntax`

| Token | CSS 变量 |
| --- | --- |
| `keyword` | `--hl-keyword` |
| `keyword_decl` | `--hl-keyword-decl` |
| `string` | `--hl-string` |
| `number` | `--hl-number` |
| `function` | `--hl-function` |
| `type` | `--hl-type` |
| `variable` | `--hl-variable` |
| `tag` | `--hl-tag` |
| `meta` | `--hl-meta` |
| `comment` | `--hl-comment` |
| `addition` | `--hl-addition` |
| `deletion` | `--hl-deletion` |

## 增量继承示例

用户主题**只需要写想覆盖的少数字段**，其余全部自动继承基座：

```json
{
  "schema_version": 1,
  "id": "ink-blue",
  "name": { "zh": "墨蓝", "en": "Ink blue" },
  "mode": "light",
  "extends": "sage",
  "colors": {
    "accent": "#123456",
    "canvas": "#fbfbfb"
  },
  "syntax": {
    "keyword": "#0b5cad"
  },
  "chart": ["#123456", "#4e9061"]
}
```

上面这份主题的 `ink`、`muted`、`panel`、其余全部 `syntax` 颜色以及 `chart` 的后 6 个槽位，
都直接来自内置的 `sage`。

`extends` 只能指向 5 套内置主题之一（不支持自定义主题互相继承，避免循环）。
不写 `extends` 时按 `mode` 自动选择：`light` → `sky`，`dark` → `night`。

## 校验规则

泉涌会逐个文件校验，下列任一条不满足，该文件会被跳过并记录到「重新加载」下方的提示里：

1. **文件大小** 上限 64 KiB。
2. **必须是合法 JSON 对象**；`schema_version` 必须等于 `1`。
3. **`id`** 必须匹配 `^[a-z0-9][a-z0-9_-]{0,47}$`，且不能是内置主题 id，也不能与其他自定义主题重复。
4. **`mode`** 只能是 `"light"` 或 `"dark"`。
5. **`name`** 为 1–64 个字符，不含控制字符。
6. **`colors` / `syntax` 的键必须在上表白名单内**，写错键名（例如 `shadow`）会被拒绝。
7. **所有色值必须通过白名单**，只接受：
   - `#RGB`、`#RGBA`、`#RRGGBB`、`#RRGGBBAA`（十六进制，大小写均可）；
   - 严格数字格式的 `rgb(r,g,b)` 与 `rgba(r,g,b,a)`，通道为 0–255 的整数，alpha 为 0–1。
8. **拒绝任何包含分号、`url(`、CSS 表达式、注释或非法字符的值**，例如
   `red; background:url(...)`、`expression(alert(1))`、`var(--ink)`、`hsl(...)` 都会被判为非法。
9. **`chart`** 最多 8 个颜色字符串，且每个都必须是合法色值。
10. **合并后必须完整**：继承基座后，19 个 `colors`、12 个 `syntax` 与 8 个 `chart` 槽位都要有值。

校验只做「拒绝」，不做「修复」——泉涌不会替你改写文件，也不会因为某个主题损坏而崩溃。

## 字体偏好

主题只管颜色。三个区域的字体是独立偏好，放在同一页「外观与排版 → 字体」里：

- **界面字体**（`ui_font`）：空表示跟随系统默认；
- **正文字体**（`writing_font`）：空表示沿用「无衬线 / 宋体 / 等宽」预设；
- **代码字体**（`code_font`）：空表示使用内置的智能等宽栈。

下拉框会列出本机已安装的字体（中文与英文族名均可搜索），并按「等宽字体（推荐）」与
「其他本机字体」分组。切换后所有已打开窗口立即生效，无需重启。
