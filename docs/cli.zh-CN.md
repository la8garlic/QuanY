# 泉涌 Agent CLI

[English](cli.en.md) · [MCP 接入说明](mcp.zh-CN.md) · [使用指南](guide.zh-CN.md) · [返回首页](../README.md)

Windows 安装版将 CLI 安装到安装目录的 bin\quany.exe，并加入当前用户的 PATH。安装后打开一个新的终端即可使用 quany。开发构建使用 cargo build -p quany-cli --release，产物为 target\release\quany-cli.exe。

CLI 优先连接同级或上一级目录的便携稿本，再查安装版。显式指定 --workspace DIR 或设置 QUANY_DATA_DIR 时，只连接指定稿本。从仓库内运行并指定 --dev 或设置 QUANY_ENV=dev 时，还可发现 .quany-dev/data。--timeout MS 默认是 5000。open 和 draft 可按需启动 GUI。使用 --help 或 --version 可直接查看终端帮助和构建版本。

全局选项：--json 输出机器可读结果；--workspace DIR 指定稿本；--timeout MS 设定单次请求上限；--dev 启用仓库发现；--help / -h 与 --version / -V 不需要连接稿本。

| 命令 | 用法 |
| --- | --- |
| status | 返回运行版本、运行形态、稿本目录、活跃窗口与文档摘要。 |
| list | 列出窗口与标签。标签包含 doc_id、doc_version、pending、read_only 和 conflict。 |
| read | 默认读取活跃文档，也可用 --active、--doc ID 或 --path FILE。--lines RANGE 分段读，--number 或 -n 加行号。 |
| open PATH... | 打开 TXT / Markdown 文件或文件夹。--line N 从 1 开始，另支持 --new-window、--read-only 和 --create。 |
| draft | 用 --text TEXT、--file FILE 或 --stdin 提供正文。可选 --new-window。 |
| write | 选择 --active 或 --doc ID，传入 --base-version V 和一种正文来源。--publish 会尝试同步到已关联的磁盘文件。--source ID 会标记改稿来源。 |
| patch | 在 --base-version V 的基础上做增量修改，--stdin 或 --file 传入 JSON 编辑数组。默认改活跃文档，也可用 --active 或 --doc ID。可选 --source ID、--dry-run 与 --publish。 |
| watch | 订阅只读事件流并把每条 NDJSON 事件实时打印到 stdout。--topics activity,document,status 可缩小范围，省略或传空串表示订阅全部主题。 |
| status-slot | 用 --source ID 指定槽位来源，--text TEXT 写入纯文本（可选 --ttl SEC，默认 30，范围 1–3600），--clear 清除。--text 与 --clear 必须二选一。 |
| outline | 解析文档的标题与章节，返回层级、标题与起始行号。默认活跃文档，也可用 --active、--doc ID 或 --path FILE。 |
| tree | 列出窗口所绑定文件夹的目录与文件，附文件元数据与逐项错误。--window ID 指定窗口，省略时取最近可见且有工作区文件夹的窗口。 |
| search | 检索正文。search TERM 必填且唯一；--active、--doc ID、--path FILE 检索单篇，--folder 检索绑定文件夹；--window ID 只作用于文件夹检索；--max-hits N 默认 100、服务端上限 200。 |
| revisions | 列出文档的版本快照；--seq N 读取某一版的正文。默认活跃文档，也可用 --active、--doc ID 或 --path FILE。 |
| focus | 把目标文档所在窗口与标签切到前台，可选 --line N 跳行。默认活跃文档，也可用 --active、--doc ID 或 --path FILE。 |
| publish | 把已暂存的待发布正文写回磁盘文件，必须显式给出 --active 或 --doc ID。 |
| mcp | 在当前进程内启动 stdio MCP Server，供 Claude Desktop、Cursor、Claude Code 等客户端接入。--source ID、--read-only、--allow-publish 控制来源与权限。 |

本 CLI 是给 Agent 与脚本用的进程外接口，与编辑器里的「外部管道」不是同一件事：外部管道由你在数据目录的 `pipes.json` 中配置，把选区交给本机命令行工具处理后写回稿件，写法与限制见[使用指南](guide.zh-CN.md#外部管道)。

--json 将成功结果输出到 stdout，错误对象输出到 stderr。open 返回 window_id、doc_ids 和逐路径的 opened 列表，draft 返回 doc_id、doc_version 和 window_id，write 返回 doc_id、doc_version、snapshot_seq、pending 和 published，patch 返回 doc_id、doc_version、applied_edits、snapshot_seq、pending 和 published。正文上限为 4 MiB。Agent 写入默认留在稿本的恢复稿中，手动保存、继续编辑或使用 --publish 后可同步到磁盘。

## 分段读取 read

read 的响应字段（--json 时）：doc_id、doc_version、name、path、is_draft、pending、encoding、place、line_count、char_count、start_line、end_line、truncated、cursor_line、selection_end_line 和 body。不带 --number 时只输出原始 UTF-8 正文；带 --number 或 -n 时逐行输出 `行号 | 内容`（格式为 `{:>4} | {}`），空行也保留行号，因此缩进与文件里的行号始终对得上。

--lines 的四个边界写法都是 1 起算、首尾都含：

| 写法 | 含义 |
| --- | --- |
| `--lines 10` | 只读第 10 行。 |
| `--lines 10:50` | 读第 10 至 50 行。 |
| `--lines 10:` | 从第 10 行读到文末。 |
| `--lines :50` | 从第 1 行读到第 50 行。 |

~~~bash
# 先看大纲，再只读第 10 行
quany --json outline --doc 12
quany read --doc 12 --lines 10 --number

# 读第 10 至 50 行，带行号，方便随后按行 patch
quany read --doc 12 --lines 10:50 -n

# 从第 120 行读到文末
quany read --doc 12 --lines 120:

# 只读前 30 行
quany read --doc 12 --lines :30
~~~

## 增量修改 patch

patch 把一批「行区间」或「UTF-16 偏移区间」编辑发给定稿进程，由它一次性套用到 base_version 对应的正文上。它适合长文里的远距离小改：改第 5 行和第 2900 行不必重传整篇正文，编辑器也只会在这些位置落笔，光标和其他段落不受打扰。

行区间写法与编辑器里看到的行号一致，均为 1 起算：

| JSON | 含义 |
| --- | --- |
| `{"start_line":5,"end_line":5,"insert":"改写后的第五行"}` | 替换第 5 行（不含该行末尾的换行）。 |
| `{"start_line":8,"end_line":7,"insert":"新的一行"}` | 在第 8 行之前插入一行；`start_line` 等于行数加 1 时追加到文末。 |
| `{"start_line":2,"end_line":3}` | 删除第 2 至 3 行，连同它们的换行。省略 insert 即表示删除。 |
| `{"from":120,"to":124,"insert":"替换文本"}` | 按 UTF-16 码元区间 `[from, to)` 修改，与 CodeMirror 的内部坐标一致。 |

一次 patch 最多 256 段编辑。行号必须在文档范围内，偏移不得切开 UTF-16 代理对，各段之间不得重叠，也不允许在同一位置插入两次；任何一条不满足都会整批拒绝，正文保持原样。

编辑数组二选一：`--stdin` 从标准输入读，`--file FILE` 从文件读。`--dry-run` 只做校验，不写稿本、不生成快照、不通知视口，因此可以放心用来试探一次修改是否合法；它与 `--publish` 互斥，同时给出会直接报用法错误（退出码 2）。

`--dry-run` 的响应为 doc_id、base_version、dry_run、valid、applied_edits 和 edits（`[{from,to,insert}]`，即每段编辑换算后的偏移与插入文本）。正常响应为 doc_id、doc_version、applied_edits、snapshot_seq、pending 和 published。

~~~bash
# 取回实时正文与版本号
quany --json read --doc 12 | jq -r '.doc_version'

# 一次修改第 5 行与第 2900 行，并在文末追加一行
printf '[{"start_line":5,"end_line":5,"insert":"新的第五行"},
         {"start_line":2900,"end_line":2900,"insert":"新的末尾行"},
         {"start_line":2901,"end_line":2900,"insert":"附记"}]' \
  | quany --json patch --doc 12 --base-version 41 --stdin --source my-agent

# 同一批修改先试运行：只校验，不落盘
quany --json patch --doc 12 --base-version 41 --file edits.json --dry-run

# 校验通过后真正写入
quany --json patch --doc 12 --base-version 41 --file edits.json --source my-agent
~~~

`snapshot_seq` 指向这次修改之前的正文快照。编辑器会据此在改动的行上留下标记，悬浮胶囊提示「AI 修改 N 处」，并提供「对比」（打开版本快照）与「撤回」（优先按批次分块逆序精准撤回，保留用户在其他位置的独立编辑并跳过与用户编辑重叠的区间；仅在无追踪变更区间且之后无本地编辑时，才回退读取前置快照恢复）。同一篇文档在其他窗口里的改动走另一套配色，因此不会和 Agent 改稿混为一谈。--source 只接受 `^[a-z0-9][a-z0-9_-]{0,31}$`，用于在胶囊上标出是哪个 Agent 改的。

### Windows PowerShell 请用 --file 传中文 JSON

Windows PowerShell 5.1 把管道内容交给原生程序时使用本地代码页，中文会被替换成 `?`，JSON 里的中文正文因此会在到达 quany 之前就已经损坏。写文件再用 --file 读取可以完全绕开这一步：文件以 UTF-8 保存，quany 按字节读取，不经过管道编码。

~~~powershell
# 先用 UTF-8 写出编辑数组，再用 --file 传入
$edits = '[{"start_line":5,"end_line":5,"insert":"新的第五行"}]'
[System.IO.File]::WriteAllText("$env:TEMP\quany-edits.json", $edits, [System.Text.UTF8Encoding]::new($false))
quany --json patch --doc 12 --base-version 41 --file "$env:TEMP\quany-edits.json" --source my-agent
~~~

PowerShell 7 默认使用 UTF-8，管道问题较少，但 --file 同样更稳妥：它让编码成为显式事实，而不是终端状态的副作用。

## 大纲、目录树与检索

outline 返回 doc_id、doc_version、format（`"md"` 或 `"txt"`）、line_count 和 items（`[{level,title,line}]`）。长文先取大纲，再按章节行号分段读，通常比整篇读取省得多。

tree 返回 window_id、root、directories、files、file_meta 和 errors。所有相对路径统一用 `/` 分隔，便于在不同平台上直接拼接。省略 --window 时选择最近可见且已绑定工作区文件夹的窗口；若该窗口没有绑定文件夹，返回 no_workspace_folder。

search 的 TERM 必填且唯一。用 `--` 结束选项解析，就能搜索以 `-` 开头的词：

~~~bash
# 检索单篇文档
quany --json search "夜渡" --doc 12

# 检索活跃窗口绑定的整个文件夹，最多 50 条命中
quany --json search "夜渡" --folder --window editor-1 --max-hits 50

# 搜索以 - 开头的词
quany search -- -dash
~~~

单篇检索的响应为 scope（`"document"`）、doc_id、doc_version、hits（`[{line,snippet,matches}]`）和 truncated。文件夹检索的响应为 scope（`"folder"`）、window_id、root、hits（`[{relative,line,snippet,matches}]`）、truncated、skipped_large 和 errors；跳过过大文件的数量记在 skipped_large，读不动的文件列在 errors，都不会中断整次检索。--max-hits 必须不小于 1，服务端上限 200，默认 100；--folder 与文档选择器互斥，--window 与文档选择器互斥。

## 修订快照、聚焦与发布

revisions 不带 --seq 时返回 doc_id 和 revisions（`[{seq,written,created}]`）；带 --seq N（N 必须大于 0）时返回 doc_id、seq、line_count、char_count 和 body，且非 --json 时直接输出 body 原文，方便原样转存或对比。快照不存在时返回 revision_not_found。

focus 返回 window_id、doc_id 和 line（可能为 `null`，表示该文档当前没有可报告的行位置）。它也能聚焦尚未保存的草稿，适合把用户直接带到 Agent 刚改过的那一行。

publish 返回 doc_id、doc_version、path、pending 和 published。它必须显式给出 --active 或 --doc ID，不接受 --path，也不接受省略：写盘不能靠「当前恰好聚焦了哪一篇」来猜。未关联磁盘文件的草稿返回 unlinked_draft。

~~~bash
# 列出快照，再读某一版
quany --json revisions --doc 12
quany revisions --doc 12 --seq 41

# 把用户带到第 128 行
quany --json focus --doc 12 --line 128

# 用户明确要求落盘后才发布
quany --json publish --doc 12
~~~

## MCP 服务

mcp 在同一个二进制里启动 stdio MCP Server，不需要额外的 Node 或 Python 运行时。stdout 只输出 JSON-RPC 帧，日志一律不写 stdout。三档权限：--read-only 只注册 6 个只读工具；默认注册 11 个（含审阅写，但强制 `publish: false`）；--allow-publish 注册 12 个，多出唯一能写盘的 publish_document。--read-only 与 --allow-publish 互斥，--source 按 `^[a-z0-9][a-z0-9_-]{0,31}$` 校验。

~~~bash
# 默认审阅档：可读可改，但不写盘
quany mcp --workspace "D:\稿本" --source claude-code

# 只读档：仅 6 个查询工具
quany mcp --workspace "D:\稿本" --read-only

# 完整档：额外开放 publish_document
quany mcp --workspace "D:\稿本" --allow-publish
~~~

客户端配置、12 个工具与 7 个资源 URI 的完整清单见 [MCP 接入说明](mcp.zh-CN.md)。

## 事件流与状态栏槽位

watch 把连接升级为长连接，首帧是订阅握手，之后持续推送换行分隔的 JSON 事件。Ctrl+C 即可退出。watch 不会拉起 GUI，目标稿本未运行时返回 not_running（退出码 3）。

| 事件 | 字段 | 含义 |
| --- | --- | --- |
| subscribed | protocol_version, topics | 订阅建立后的握手帧。 |
| activity | ts_ms, window_id, doc_id, inserted_chars, deleted_utf16, doc_version | 一次编辑落库后的字数增量。 |
| document_focus | ts_ms, window_id, doc_id | 窗口的激活文档发生切换。 |
| document_saved | ts_ms, doc_id, is_draft, pending | 文档保存落盘完成。 |
| status_changed | ts_ms, slots | 状态栏槽位变化。 |
| lagged | dropped | 本订阅者落后过多，桥接已丢弃旧事件。 |

**隐私边界：事件流只携带元数据与字数增量，从不包含任何文档正文。** 外部程序无法据此读取未发布的稿件内容。字数增量在编辑器内由 patch 直接以 O(edits) 算出，不会重读全文。

订阅者按主题过滤；control 帧（subscribed 与 lagged）始终下发。桥接为订阅连接单独保留 16 个并发名额，与 8 个短连接 RPC 名额互不挤占。单个订阅者最多落后 256 条事件，超出后收到 lagged 而非拖慢编辑器；写出单帧超过 2 秒即断开该订阅者。事件流是纯推送，订阅者不会对编辑器写入或 IPC 造成任何反压。

status-slot 只能写入纯文本：source 必须匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`，最多同时存在 4 个不同 source，text 上限 64 个字符且控制字符会被折叠为空格。不开放任何 HTML、CSS 或 DOM 注入，前端按纯文本转义渲染。槽位到期后自动清除，因此外部脚本异常崩溃也不会留下永久脏文本。

可运行的完整示例见 `examples/typing-speed.py`（仅用 Python 3 标准库）：订阅 activity 事件，实时统计本次会话净增字数、活跃码字时长与字速，每 2 秒回写状态栏，Ctrl+C 时自动清理槽位。运行前请先启动泉涌，并确保 quany 在 PATH 中或用 --cli 指定路径。

## 错误码与退出码

统一业务错误码（错误对象的 `error` 字段）：invalid_request、document_not_found、read_only、version_conflict、window_not_found、no_workspace_folder、revision_not_found、body_too_large、not_open、unlinked_draft、permission_denied、not_running、timeout、operation_failed。

| 退出码 | 含义 |
| --- | --- |
| 0 | 成功。write 与 patch 的 pending=true 表示正文已暂存，可用 list 查看是否存在磁盘冲突。 |
| 1 | 通用失败：操作、桥接或 I/O 错误。 |
| 2 | 用法错误：参数缺失、互相冲突或取值越界。 |
| 3 | 目标稿本未运行。 |
| 4 | 版本冲突。错误对象含 error="version_conflict"、current_version 和 base_version。 |
| 5 | 等待桥接请求超时。先读回文档核对状态，再决定是否重试写入。 |

## 可放入 Agent 提示词的示例

~~~text
始终使用 quany --workspace <稿本目录> --json。先执行 status 或 list 确认窗口与文档，再用 outline 取大纲。不要整篇读取：按大纲的行号用 read --lines <起>:<止> --number 分段读，直到读完所需章节，并记住 doc_version。改动一律走 patch：把编辑数组写成 UTF-8 文件，用 patch --doc <ID> --base-version <刚读出的版本> --file <文件> 传入；先加 --dry-run 校验，通过后再正式应用。退出码为 4 时重新读取并根据新正文调整修改。用户明确要求保存到磁盘时才调用 publish --doc <ID> 或带 --publish。请人工审阅某一行时，调用 focus --doc <ID> --line <行号>。
~~~
