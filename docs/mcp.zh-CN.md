# 泉涌 MCP 接入说明

[English](mcp.en.md) · [CLI 使用说明](cli.zh-CN.md) · [使用指南](guide.zh-CN.md) · [返回首页](../README.md)

`quany mcp` 在 CLI 同一个二进制里启动一个 stdio MCP Server，不需要额外的 Node、Python 或独立服务进程。它把泉涌的窗口、文档、大纲、修订快照和改稿能力，按 MCP（Model Context Protocol）的 Tool 与 Resource 两种形式暴露给支持该协议的客户端。

stdout 只输出 JSON-RPC 帧，日志与诊断一律走 stderr，因此任何按行解析的客户端都不会被日志打断。协议版本协商支持 `2025-03-26` 与 `2024-11-05`；客户端请求其他版本时回落到 `2025-03-26`。

## 概述与安全边界

- **默认不写盘。** `patch_document` 与 `write_document` 强制以 `publish: false` 提交，改动只进入编辑器内存与稿本的恢复稿；只有 `publish_document` 会真正改写磁盘文件，而它需要显式开启 `--allow-publish`。
- **每次改动前有前置快照。** 响应里的 `snapshot_seq` 指向改动前的正文，编辑器据此在改动行留下标记，并提供「对比」与「撤回」。
- **改动可被看见。** 编辑器在改动行显示暖琥珀色审阅胶囊，标明来源（`--source` 或客户端名称），与人工编辑、其他窗口的同步用不同配色区分。
- **不动你的文件格式。** 写回时保留原文件编码（UTF-8、UTF-8 BOM、带 BOM 的 UTF-16、GB18030）与原有换行风格。
- **不开放危险能力。** MCP 侧不暴露永久删除文档、外部命令管道、修改设置或读写任意路径的能力；能触达的只有已打开的文档与已绑定的工作区文件夹（`open_or_focus` 的 `paths` 严格限定在工作区文件夹内，拒绝 UNC 网络路径、目录与符号链接/联接，且 `create: true` 需要 `--allow-publish`）。

## 三档权限模式

| 模式 | 启动参数 | 注册工具数 | 能做什么 |
| --- | --- | --- | --- |
| 只读 | `--read-only` | 6 | 只查询：概览、读文档、大纲、目录树、检索、修订快照。 |
| 默认（审阅） | 不加参数 | 11 | 上述 6 个，加 5 个审阅写工具；所有写入强制 `publish: false`。 |
| 完整（写盘） | `--allow-publish` | 12 | 上述 11 个，加唯一能落盘的 `publish_document`。 |

`--read-only` 与 `--allow-publish` 互斥，同时给出是用法错误。不在当前档位内的工具既不会出现在 `tools/list` 里，直接调用也会得到可读的权限拒绝说明，而不是静默失败。

其余启动参数：

| 参数 | 作用 |
| --- | --- |
| `--source ID` | 标记改稿与状态栏槽位的来源，须匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`。省略时取客户端 `clientInfo.name` 并规整为该格式，仍为空则用 `mcp-client`。 |
| `--workspace DIR` | 只连接指定稿本。同时运行多个稿本时必须给出。 |
| `--dev` | 允许发现仓库内的 `.quany-dev/data`，仅用于开发。 |
| `--timeout MS` | 单次桥接请求的超时，默认 5000。长文档检索可适当放大。 |

环境变量 `QUANY_DATA_DIR` 与 `--workspace` 等效，`QUANY_ENV=dev` 与 `--dev` 等效。

## 客户端配置示例

Windows 安装版会自动将 `bin\quany.exe` 加入当前用户的 `PATH`，因此大多数客户端可直接写 `"command": "quany"`；若客户端未继承最新的用户 `PATH`，请改为实际安装路径（用户级默认安装位于 `%LOCALAPPDATA%\泉涌\bin\quany.exe`，写进 JSON 时请展开为完整绝对路径，如 `C:\Users\<用户名>\AppData\Local\泉涌\bin\quany.exe`）。以下示例假定稿本目录为 `D:\稿本`，如仅使用默认安装版稿本也可省略 `--workspace`。

### Claude Desktop

配置文件为 `claude_desktop_config.json`（Windows 位于 `%APPDATA%\Claude\`）：

```json
{
  "mcpServers": {
    "quany": {
      "command": "quany",
      "args": ["mcp", "--workspace", "D:\\稿本", "--source", "claude-desktop"]
    }
  }
}
```

### Cursor

配置文件为项目内的 `.cursor/mcp.json`：

```json
{
  "mcpServers": {
    "quany": {
      "command": "quany",
      "args": ["mcp", "--workspace", "D:\\稿本", "--source", "cursor"]
    }
  }
}
```

### Claude Code / Codex

命令行注册：

```bash
claude mcp add quany -- quany mcp --workspace "D:\稿本" --source claude-code
```

等价的 `.mcp.json`：

```json
{
  "mcpServers": {
    "quany": {
      "command": "quany",
      "args": ["mcp", "--workspace", "D:\\稿本", "--source", "claude-code"]
    }
  }
}
```

### 独立稿本 + 只读模式

用 `--workspace` 打开独立稿本时，路径随文件夹走。同时运行多个稿本时，用 `--workspace` 明确指定，并可用 `--read-only` 把权限收到最小：

```json
{
  "mcpServers": {
    "quany-workspace": {
      "command": "D:\\Tools\\QuanY\\quany.exe",
      "args": ["mcp", "--workspace", "D:\\泉涌稿本", "--read-only", "--source", "workspace-readonly"]
    }
  }
}
```

注意：MCP Server 位于安装目录 `bin\quany.exe` 内，随安装版一起提供；单文件便携版已停止分发，如需在独立稿本中使用，请用 `--workspace` 指定目录。

## 12 个 Tool

工具名逐字如下，调用时请原样使用。所有写入都需要 `base_version`，即最近一次读取得到的 `doc_version`。

### 只读（6 个，始终注册）

| Tool | 说明 | 关键参数 |
| --- | --- | --- |
| `get_workspace_overview` | 一次拿到桥接状态与全部窗口，是每次会话的起点。 | 无 |
| `read_document` | 读文档正文，可指定 1 起算的闭区间行范围。无范围时超过 500 行的文档会自动截断到前 200 行。 | `doc_id`、`path`、`start_line`、`end_line`、`numbered`（默认 true） |
| `get_outline` | 返回标题/章节及其 1 起算行号，用于规划分段阅读或定点改稿。 | `doc_id`、`path` |
| `get_workspace_tree` | 返回窗口所绑定文件夹的目录、文件与文件元数据，含逐项错误。 | `window_id`（默认活跃窗口） |
| `search_documents` | 单篇正文的字面量检索；不给文档选择器时检索绑定文件夹。 | `term`（必填）、`doc_id`、`path`、`active_document`、`window_id`、`max_hits` |
| `get_revisions` | 列出版本快照；给 `seq` 时读取该版正文。 | `doc_id`、`path`、`seq` |

### 审阅写（5 个，默认档提供，强制 `publish: false`）

| Tool | 说明 | 关键参数 |
| --- | --- | --- |
| `patch_document` | 首选的改稿方式：在 `base_version` 上应用 1–256 段增量编辑，未触及的行不会重传。 | `doc_id`、`base_version`（必填）、`edits`（必填）、`dry_run` |
| `write_document` | 整篇替换，仅用于新建短内容或有意重写；优先用 `patch_document`。 | `doc_id`、`base_version`（必填）、`body`（必填，上限 4 MiB） |
| `create_draft` | 新建一份未落盘的草稿并写入给定正文。 | `body`（必填）、`new_window` |
| `open_or_focus` | 打开工作区文件夹内的文件，或按 `doc_id` 聚焦已有标签，可跳转到指定行；`create: true` 仅 `--allow-publish` 可用。 | `doc_id` 与 `paths` 二选一、`line`、`new_window`、`read_only`、`create` |
| `set_status_slot` | 在主窗状态栏显示一行纯文本，或清除该槽位，来源为本服务的 source id。 | `text`、`clear`、`ttl_secs`（仅与 `text` 同用） |

`edits` 的两种写法与 CLI 完全一致：`{"start_line":5,"end_line":5,"insert":"…"}`（省略 `insert` 即删除）或 `{"from":120,"to":124,"insert":"…"}`（UTF-16 码元区间）。`dry_run: true` 只校验版本、可写性与坐标，不写稿本、不生成快照。

### 写盘（1 个，仅 `--allow-publish` 档）

| Tool | 说明 | 关键参数 |
| --- | --- | --- |
| `publish_document` | 把待发布正文写回其关联的磁盘文件。这是唯一会真正写入磁盘文件的工具；遇磁盘冲突或原文件缺失时返回 `publish_conflict`。 | `doc_id`（默认活跃文档） |

## 7 个 Resource URI

客户端若更偏好 Resource 而非 Tool，可读取下列 URI，数据与对应 Tool 完全一致。

| URI | 类型 | MIME |
| --- | --- | --- |
| `quany://status` | 静态 | `application/json` |
| `quany://windows` | 静态 | `application/json` |
| `quany://doc/active` | 静态 | `text/plain` |
| `quany://workspace/tree` | 静态 | `application/json` |
| `quany://doc/{doc_id}` | 模板 | `text/plain` |
| `quany://doc/{doc_id}/outline` | 模板 | `application/json` |
| `quany://doc/{doc_id}/revisions` | 模板 | `application/json` |

模板里的 `{doc_id}` 必须是正整数，否则返回参数错误。静态资源与模板都只读，不会触发任何写入。

## 常见问题排查

| 现象 | 原因与处理 |
| --- | --- |
| `not_running` | 泉涌没有运行，或当前连的不是它的稿本。先启动应用；多稿本环境请用 `--workspace` 指向正确目录，确认 `status` 能看到窗口。 |
| `version_conflict` | 读取之后文档被改动（人或其他 Agent）。重新调用 `read_document` 拿最新 `doc_version`，基于新正文重做这次修改；错误里会带 `current_version` 与 `base_version`。 |
| `read_only` | 目标文档以只读方式打开。让用户以可写方式重新打开，或改用另一份文档；这是文档级限制，与 `--read-only` 档位无关。 |
| `no_workspace_folder` | 当前窗口没有绑定工作区文件夹。先在应用里绑定文件夹，再用 `get_workspace_tree` 或文件夹检索。 |
| `not_open` | 目标文档当前未在任何编辑窗口中打开（如已关闭的历史文档）。先调用 `open_or_focus` 打开后再读写或发布。 |
| `permission_denied` | 触及了 MCP 安全边界：例如 `open_or_focus` 传入了工作区外的路径、UNC 路径、目录或符号链接/联接，或在未加 `--allow-publish` 时传入 `create: true`。 |
| `publish_conflict` | 磁盘文件自打开后发生外部改动或原文件已缺失，为防止静默覆盖已中止落盘；待发布内容仍保留在应用中，请在泉涌内处理冲突后再发布。 |
| 工具列表少了几个 | 服务以 `--read-only` 启动时只注册 6 个工具；`publish_document` 需要 `--allow-publish`。改参数后需重启客户端连接。 |
| 多个稿本互相串味 | 每个 `QUANY_DATA_DIR` / `--workspace` 实例彼此独立，各自连自己的稿本与窗口。同时开多个时，给每个服务一个不同的 `--source`（如 `novel-agent`、`notes-agent`），审阅胶囊与状态栏槽位就能看出是谁改的。 |
| 中文变成 `?` | 这是 Windows PowerShell 5.1 的管道编码问题，不是 MCP 的问题。CLI 侧改用 `patch --file`；MCP 侧不走管道，`body` 与 `edits` 都是 JSON-RPC 帧内的 UTF-8 字符串，不受影响。 |
