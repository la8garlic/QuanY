<div align="center">

<img src="assets/quany.png" width="88" height="88" alt="泉涌 QuanY" />

# 泉涌 · QuanY

**专注高效的 Windows 本地 TXT / Markdown 编辑阅读器**
<br />
<sub>同文多窗克隆同步 · 人机改稿审阅 · 双向数据管道 · 内置零依赖 MCP Server · 全链路性能优化</sub>

<br />

[![Release](https://img.shields.io/badge/release-v3.2.0-0b57d0?style=flat-square)](https://github.com/la8garlic/QuanY/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-444746?style=flat-square)](https://github.com/la8garlic/QuanY/releases/latest)
[![Windows CI](https://img.shields.io/github/actions/workflow/status/la8garlic/QuanY/windows.yml?branch=main&label=Windows%20x64&style=flat-square)](https://github.com/la8garlic/QuanY/actions/workflows/windows.yml)
[![License](https://img.shields.io/badge/license-AGPL--3.0%20%7C%20Commercial-146c2e?style=flat-square)](LICENSE)

[**下载安装包**](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) ·
[**便携版**](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe) ·
[**使用指南**](docs/guide.zh-CN.md) ·
[**CLI 文档**](docs/cli.zh-CN.md) ·
[**MCP 接入**](docs/mcp.zh-CN.md) ·
[**v3.2.0 说明**](docs/releases/v3.2.0.zh-CN.md) ·
[**English**](README.en.md)

<br />

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/main-window.png" />
  <source media="(prefers-color-scheme: light)" srcset="docs/images/main-window-light.png" />
  <img src="docs/images/main-window.png" alt="泉涌主编辑窗口（自动适配深浅主题）" width="100%" />
</picture>

<sub>晴空蓝 / 深夜黑 · Markdown 所见即所得 · Chrome Refresh 无缝标签栏 · 代码高亮与 KaTeX 公式 · 纸边大纲刻度 · 外部脚本状态栏</sub>

</div>

---

## 核心特性

- **纯粹的 TXT / Markdown 读写**：稿件直接以标准 `.txt` / `.md` 存放在本地目录，草稿与快照存于 SQLite 稿本。`.txt` 零渲染开销；`.md` 支持所见即所得、左右对照与纯净阅读（**Ctrl+E**），按需渲染代码高亮、KaTeX 公式、Mermaid 与 ECharts 图表，支持截屏直贴 `assets/`、选区贴链、纯净粘贴（**Ctrl+Shift+V**）、章节折叠、中文排版，以及 UTF-8 / UTF-16 / GB18030 无损兼容。
- **多窗口克隆与高效导航**：Chrome 风格标签可自由拆窗与合并；支持将同一文档克隆到多个编辑窗同步对照（各自保留独立滚动、只读状态与撤销栈），并可用**窗口布局快照**一键保存和还原整套窗口排布；**Ctrl+K** 混合检索目录/草稿/命令/章节/行号，**Ctrl+Shift+F** 全文搜文件夹，**Ctrl+B** 独立大纲窗实时跟随当前聚焦稿件。
- **人机同步改稿与双向数据管道**：外部工具与 AI 修改均以最小差异精准落笔，自动保留前置快照，并以暖琥珀色高亮与审阅胶囊支持逐处跳转、对比与一键撤回，配合 `base_version` 乐观并发防覆盖。提供内置零依赖 **MCP Server**（`quany mcp`）、完整 **Agent CLI**（`quany`）、不外泄正文的只读实时事件流（`watch`）与状态栏回写（`status-slot`，见 [`examples/typing-speed.py`](examples/typing-speed.py)），以及本机 `pipes.json` 外部管道。
- **全链路性能优化与外观定制**：编辑器与 React 外壳解耦减少打字重绘；大纲与查找按文本树节点缓存，公式与图表按内容哈希缓存且按需加载；长文增量传输、纯 LF 快速解码、目录与字体扫描去重、窗口锁与原生 Win32 调用解耦，后端启用 `#![forbid(unsafe_code)]` 与 `unwrap_used = "deny"`。采用清爽的 Chrome Refresh / Material 3 视觉体系，内置 5 套主题（晴空蓝［默认］ / 深夜黑 / 宣纸白 / 薄雾灰 / 松烟青纸）+ 纯 JSON 热重载主题、三区本机字体、打字机居中滚动与 4 档视觉折行光标提示。

<div align="center">
  <img src="docs/images/markdown-split.png" alt="泉涌 Markdown 左右对照模式与 Mermaid 流程图渲染" width="100%" />
  <br />
  <sub>晴空蓝主题 · Markdown 左右对照（Split View）· 实时 Mermaid 流程图与 GFM 表格</sub>
</div>

---

## 内置 MCP 与 CLI 接入

安装版自动将 `quany` 加入用户 `PATH`，无需额外 Node 或 Python 运行时即可接入 **Claude Desktop、Cursor、Claude Code、Codex**（12 个 Tool、7 个 Resource，默认审阅档强制不写盘，详见 [MCP 接入说明](docs/mcp.zh-CN.md) 与 [CLI 文档](docs/cli.zh-CN.md)）：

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

## 安装与构建

| 形态 | 下载 | 说明 |
| --- | --- | --- |
| **Windows 安装版** | [QuanY-Setup.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) | 用户级安装无需管理员权限，附带 `quany` CLI、`.txt`/`.md` 默认应用设置、开机托盘待命与离线验签更新 |
| **单文件便携版** | [QuanY.exe](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe) | 免安装不写注册表，数据独立存放在同级 `QuanY-Data`，即拷即用 |

> 面向 **Windows x64**，使用 [WebView2 Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)。从 v2.x 升级前请先保存未落盘草稿，首次启动会自动通过 `VACUUM INTO` 备份旧稿本为 `quany.sqlite3.v1.bak`。

<details>
<summary><strong>常用快捷键与源码构建（点击展开）</strong></summary>

| 快捷键 | 操作 | 快捷键 | 操作 |
| --- | --- | --- | --- |
| `Ctrl+T` / `F2` | 新建草稿 / 重命名保存 | `Ctrl+K` | 目录与命令（`>` / `@` / `:行号`） |
| `Ctrl+O` / `Ctrl+N` | 打开 TXT·MD / 新建独立窗 | `Ctrl+B` / `Ctrl+E` | 独立大纲窗 / Markdown 纯净阅读 |
| `Ctrl+S` / `Ctrl+Shift+S` | 保存 / 另存为 | `Ctrl+F` / `Ctrl+Shift+F` | 页内查找 / 文件夹全文检索 |
| `Ctrl+W` / `Ctrl+Shift+T` | 关闭标签 / 恢复最近关闭 | `Alt+1–9` / `Alt+← →` | 切换标签 / 同目录上下篇 |
| `Ctrl+Shift+V` | 纯净粘贴 | `Ctrl+1–6` / `Ctrl+0` / `Ctrl+Enter` | Markdown 标题 / 正文 / 待办勾选 |
| `F11` | 专注全屏 | `Ctrl+,` | 设置中心 |

从源码构建需 64 位 Node.js、Rust MSVC、VS 2022 C++ Build Tools 与 Windows SDK（精确版本见 [参与开发](CONTRIBUTING.md)），产物输出至 `release/distribution/`：

```powershell
npm ci
npm run distribute
```

</details>

---

## 文档与许可证

- **文档**：[使用指南与备份](docs/guide.zh-CN.md) · [JSON 主题编写](docs/themes.zh-CN.md) · [Agent CLI](docs/cli.zh-CN.md) · [MCP 接入](docs/mcp.zh-CN.md) · [v3.2.0 发行说明](docs/releases/v3.2.0.zh-CN.md) · [参与开发](CONTRIBUTING.md) · [维护与发版](docs/maintaining.zh-CN.md) · [安全策略](SECURITY.md) · [行为准则](CODE_OF_CONDUCT.md)
- **许可证**：源码采用 **[AGPL-3.0-only](LICENSE)** 与**商业双许可**（个人与开源使用免费；闭源集成或二次分发需联系作者 la8garlic 获取商业授权）。「泉涌」「QuanY」名称及 `assets/` 图标保留商标权；`themes/` 内置配色与模板采用 [MIT 许可](themes/LICENSE)。详见 [NOTICE](NOTICE)。
