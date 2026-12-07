
# 泉涌 QuanY

[English](README.en.md) · [下载 Windows x64 安装包](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY-Setup.exe) · [便携版](https://github.com/la8garlic/QuanY/releases/latest/download/QuanY.exe) · [使用指南](docs/guide.zh-CN.md)

泉涌是支持简体中文和英文的 Windows 纯文本编辑器。稿件以 TXT 保存，临时草稿、版本快照和窗口会话保存在本机稿本中。

![泉涌的纸面编辑器和浮动总控面板](docs/images/main-window.png)

## 开始使用

1. 运行 `QuanY-Setup.exe` 为当前用户安装，或直接运行便携版 `QuanY.exe`。
2. 按 **Ctrl+T** 新建草稿，按 **F2** 命名落盘，或按 **Ctrl+O** 打开现有 TXT。
3. 按 **Ctrl+K**（或点左上角文件夹图标）打开目录与命令：绑定文件夹后可浏览真实子目录，未绑定时列出已打开文件、草稿与最近使用。
4. 按 **Ctrl+B** 开关独立大纲窗口，按 **Ctrl+,** 打开设置，调整外观、默认保存目录、快捷键及待命行为。

应用面向 Windows x64，使用 [Microsoft Edge WebView2 Evergreen Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)。

| 场景 | 操作 |
| --- | --- |
| 并排写作 | 将标签拖出标题栏移出为新窗口，或拖到另一窗口顶栏合并 |
| 找稿与跳转 | 按 Ctrl+K 搜索文件或命令，用 `>` 筛命令、`@` 找章节、`:行号` 跳行 |
| 搜索正文 | 按 Ctrl+F 查当前稿件，按 Ctrl+Shift+F 查绑定文件夹内的正文 |
| 编辑区右键 | 无选区时给出粘贴、纯净粘贴、在此位置克隆到新窗口、只读阅读、查找与快照；有选区时给出剪贴板（含纯净粘贴）、格式 / 中文排版、直达查找与外部管道；只读视口自动裁掉全部写操作项 |
| 独立大纲窗口 | 按 Ctrl+B 开关独立大纲窗口，顶部显示当前跟随的文档名，主窗的纸边大纲刻度随之让位；多窗切换时大纲立刻跟随新聚焦的稿件 |
| 编辑旧稿 | 自动识别 UTF-8、UTF-8 BOM、带 BOM 的 UTF-16 和 GB18030（含 GBK），可从底栏转为 UTF-8 |
| 对比与恢复 | 从总控面板打开版本快照，查看行级差异或恢复后继续编辑 |

## 构建与项目资料

构建需要 Node.js、Rust MSVC 工具链、Visual Studio C++ Build Tools 和 Windows SDK。具体版本见贡献指南。

```powershell
npm ci
npm run distribute
```

发行包位于 `release/distribution/`，包含 `QuanY-Setup.exe`、`QuanY.exe` 和 `SHA256SUMS.txt`。在「设置 → 关于与更新」可查看数据目录、更新入口与第三方许可声明。

- [使用指南与数据备份](docs/guide.zh-CN.md)
- [参与开发](CONTRIBUTING.md) · [社区行为准则](CODE_OF_CONDUCT.md)
- [私密报告漏洞](SECURITY.md) · [仓库管理与发版](docs/maintaining.zh-CN.md)
- [发行记录](https://github.com/la8garlic/QuanY/releases)

[Agent CLI 使用说明](docs/cli.zh-CN.md) · [MCP 接入说明](docs/mcp.zh-CN.md)

## 许可证

泉涌源码采用 [AGPL-3.0-only](LICENSE) 与商业双许可。个人与开源使用免费。闭源或专有软件集成，或以闭源形式二次分发，需联系作者 la8garlic 获取商业授权。

「泉涌」「QuanY」名称及 `assets/` 内的应用与文档图标保留品牌和商标权。`themes/` 内的 JSON 主题模板与内置主题配色采用 [MIT 许可](themes/LICENSE)。详见 [NOTICE](NOTICE)。
