<div align="center">

<img src="assets/quany.png" width="88" height="88" alt="泉涌 QuanY" />

# 泉涌 · QuanY

**Windows 下的本地 TXT / Markdown 编辑器与阅读器**
<br />
<sub>本地纯文本 · 同文多窗对照 · AI 改稿审阅 · 内置 MCP / CLI</sub>

<br />

[![Release](https://img.shields.io/badge/release-v3.2.1-0b57d0?style=flat-square)](https://github.com/la8garlic/QuanY/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-444746?style=flat-square)](https://github.com/la8garlic/QuanY/releases/latest)
[![Windows CI](https://img.shields.io/github/actions/workflow/status/la8garlic/QuanY/windows.yml?branch=main&label=Windows%20x64&style=flat-square)](https://github.com/la8garlic/QuanY/actions/workflows/windows.yml)
[![License](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20Commercial-146c2e?style=flat-square)](LICENSE)

[**下载安装包**](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) ·
[**便携版**](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe) ·
[**使用指南**](docs/guide.zh-CN.md) ·
[**CLI 文档**](docs/cli.zh-CN.md) ·
[**MCP 接入**](docs/mcp.zh-CN.md) ·
[**v3.2.1 说明**](docs/releases/v3.2.1.zh-CN.md) ·
[**English**](README.en.md)

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/main-window.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/images/main-window-light.png" />
  <img src="docs/images/main-window.png" alt="泉涌主编辑窗口（自动适配深浅主题）" width="100%" />
</picture>

<sub>主编辑窗口（自动适配深浅色），支持 Markdown 所见即所得、代码高亮、KaTeX 公式与纸边大纲</sub>

</div>

---

## 主要功能

- **直接读写本地文件**：稿件以标准 `.txt` / `.md` 存在你自己的文件夹里，未保存的草稿和快照存在本地 SQLite。`.txt` 无额外渲染负担，兼容 UTF-8 / UTF-16 / GB18030。
- **顺手的 Markdown 编辑与阅读**：支持所见即所得、左右对照和纯净阅读（`Ctrl+E`），按需渲染代码高亮、KaTeX 公式、Mermaid 与 ECharts 图表；支持 Frontmatter 元数据卡、Callout 提示卡、`==高亮==` 与脚注，`Ctrl+I` / `Ctrl+Alt+B` 等内联快捷键；可复制富文本、导出单文件 HTML 或打印渲染态 PDF。
- **多窗口与同文对照**：标签可自由拖出拆窗或合并。同一篇文档可以开到多个窗口同步编辑，各自独立滚动、切换只读和撤销，整套窗口排布支持一键保存与恢复。
- **快速查找与跳转**：`Ctrl+K` 搜文件、草稿、命令、章节和行号；页内查找支持大小写、全词、选区与序号高亮；`Ctrl+Shift+F` 跨文件夹搜索（正则 / 大小写 / 含未保存正文）并可安全批量替换；`Ctrl+B` 打开独立大纲窗，实时跟随当前文档。
- **AI 改稿先审阅再落盘**：AI 或外部脚本改稿时默认不直接覆盖磁盘文件，而是自动留好快照，在文里高亮标出差异，逐处对比、单处接受或撤回，并带磁盘冲突差异对比与可备注、置顶、带来源徽章的版本快照。内置零依赖 MCP Server（`quany mcp`）与 CLI（`quany`），同时支持只读事件流（`watch`）、状态栏回写（`status-slot`，示例见 [`examples/typing-speed.py`](examples/typing-speed.py)）和本地外部管道（`pipes.json`），设置中心「集成与扩展」页可直接生成接入配置。
- **主题与排版定制**：内置 5 套主题（晴空蓝、深夜黑、宣纸白、薄雾灰、松烟青纸），支持自定义 JSON 主题热重载、本机字体分区设置与打字机居中滚动。

<div align="center">
  <img src="docs/images/markdown-split.png" alt="泉涌 Markdown 左右对照与 Mermaid 图表渲染" width="100%" />
  <br />
  <sub>Markdown 左右对照，实时渲染 Mermaid 图表与表格</sub>
</div>

---

## MCP 与 CLI 接入

安装版会自动把 `quany` 加入用户 `PATH`，不需要额外装 Node 或 Python，可直接接入 **Claude Desktop、Cursor、Claude Code、Codex**（提供 12 个 Tool、7 个 Resource，默认只审阅不写盘，详见 [MCP 接入说明](docs/mcp.zh-CN.md) 与 [CLI 文档](docs/cli.zh-CN.md)）：

```json
{
  "mcpServers": {
    "quany": {
      "command": "quany",
      "args": ["mcp", "--source", "claude-code"]
    }
  }
}
```

---

## 下载与安装

| 版本 | 下载 | 说明 |
| --- | --- | --- |
| **Windows 安装版** | [QuanY-Setup.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) | 无需管理员权限，自动配置 `quany` CLI、`.txt`/`.md` 默认打开方式、托盘自启与离线验签更新 |
| **单文件便携版** | [QuanY.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe) | 免安装不写注册表，数据保存在同目录 `QuanY-Data`，即拷即用 |

> 适用于 **Windows x64**，依赖 [WebView2 Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)。从 v2.x 升级前建议先保存未落盘草稿，首次启动会自动备份旧数据库为 `quany.sqlite3.v1.bak`。

<details>
<summary><strong>常用快捷键与源码构建</strong></summary>

| 快捷键 | 操作 | 快捷键 | 操作 |
| --- | --- | --- | --- |
| `Ctrl+T` / `F2` | 新建草稿 / 重命名保存 | `Ctrl+K` | 搜文件与命令（`>` / `@` / `:行号`） |
| `Ctrl+O` / `Ctrl+N` | 打开文件 / 新建窗口 | `Ctrl+B` / `Ctrl+E` | 独立大纲窗 / 纯净阅读 |
| `Ctrl+S` / `Ctrl+Shift+S` | 保存 / 另存为 | `Ctrl+F` / `Ctrl+Shift+F` | 页内查找 / 搜文件夹 |
| `Ctrl+W` / `Ctrl+Shift+T` | 关闭标签 / 恢复关闭 | `Alt+1–9` / `Alt+← →` | 切标签 / 同目录上下篇 |
| `Ctrl+Shift+V` | 纯文本粘贴 | `Ctrl+1–6` / `Ctrl+0` / `Ctrl+Enter` | 标题 / 正文 / 勾选待办 |
| `F11` | 全屏 | `Ctrl+,` | 设置 |

从源码构建需要 64 位 Node.js、Rust MSVC、VS 2022 C++ Build Tools 和 Windows SDK（具体版本见 [参与开发](CONTRIBUTING.md)），产物输出在 `release/distribution/`：

```powershell
npm ci
npm run distribute
```

</details>

---

## 文档、社区与许可

- **文档**：[使用指南](docs/guide.zh-CN.md) · [自定义主题](docs/themes.zh-CN.md) · [CLI 文档](docs/cli.zh-CN.md) · [MCP 接入](docs/mcp.zh-CN.md) · [v3.2.1 更新说明](docs/releases/v3.2.1.zh-CN.md) · [参与开发](CONTRIBUTING.md) · [维护与发版](docs/maintaining.zh-CN.md) · [安全策略](SECURITY.md) · [行为准则](CODE_OF_CONDUCT.md)
- **社区友链**：[LINUX DO](https://linux.do/)
- **许可证**：源码采用 **[AGPL-3.0-only](LICENSE)** 与**商业双许可**（个人及开源使用免费；闭源集成或二次分发需联系作者 la8garlic 获取商业授权）。「泉涌」「QuanY」名称及 `assets/` 图标保留商标权；`themes/` 内置配色与模板采用 [MIT 许可](themes/LICENSE)。详见 [NOTICE](NOTICE)。
