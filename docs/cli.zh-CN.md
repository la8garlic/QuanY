# 泉涌 Agent CLI

Windows 安装版将 CLI 安装到安装目录的 bin\quany.exe，并加入当前用户的 PATH。安装后打开一个新的终端即可使用 quany。开发构建使用 cargo build -p quany-cli --release，产物为 target\release\quany-cli.exe。

CLI 优先连接同级或上一级目录的便携稿本，再查安装版。显式指定 --workspace DIR 或设置 QUANY_DATA_DIR 时，只连接指定稿本。从仓库内运行并指定 --dev 或设置 QUANY_ENV=dev 时，还可发现 .quany-dev/data。--timeout MS 默认是 5000。open 和 draft 可按需启动 GUI。使用 --help 或 --version 可直接查看终端帮助和构建版本。

| 命令 | 用法 |
| --- | --- |
| status | 返回运行版本、运行形态、稿本目录、活跃窗口与文档摘要。 |
| list | 列出窗口与标签。标签包含 doc_id、doc_version、pending、read_only 和 conflict。 |
| read | 默认读取活跃文档，也可用 --active、--doc ID 或 --path FILE。 |
| open PATH... | 打开 TXT 或文件夹。--line N 从 1 开始，另支持 --new-window、--read-only 和 --create。 |
| draft | 用 --text TEXT、--file FILE 或 --stdin 提供正文。可选 --new-window。 |
| write | 选择 --active 或 --doc ID，传入 --base-version V 和一种正文来源。--publish 会尝试同步到已关联的磁盘文件。--source ID 会标记改稿来源。 |
| patch | 在 --base-version V 的基础上做增量修改，--stdin 传入 JSON 编辑数组。默认改活跃文档，也可用 --active 或 --doc ID。可选 --source ID 与 --publish。 |
| watch | 订阅只读事件流并把每条 NDJSON 事件实时打印到 stdout。--topics activity,document,status 可缩小范围，省略或传空串表示订阅全部主题。 |
| status-slot | 用 --source ID 指定槽位来源，--text TEXT 写入纯文本（可选 --ttl SEC，默认 30，范围 1–3600），--clear 清除。--text 与 --clear 必须二选一。 |

本 CLI 是给 Agent 与脚本用的进程外接口，与编辑器里的「外部管道」不是同一件事：外部管道由你在数据目录的 `pipes.json` 中配置，把选区交给本机命令行工具处理后写回稿件，写法与限制见[使用指南](guide.zh-CN.md#外部管道)。

--json 将成功结果输出到 stdout，错误对象输出到 stderr。read 的 JSON 包含 body、doc_version、encoding、pending、place、line_count 和 char_count。普通 read 只输出原始 UTF-8 正文。open 返回 window_id、doc_ids 和逐路径的 opened 列表，draft 返回 doc_id、doc_version 和 window_id，write 返回 doc_id、doc_version、snapshot_seq、pending 和 published，patch 返回 doc_id、doc_version、applied_edits、snapshot_seq、pending 和 published。正文上限为 4 MiB。Agent 写入默认留在稿本的恢复稿中，手动保存、继续编辑或使用 --publish 后可同步到磁盘。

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

~~~bash
# 取回实时正文与版本号
quany --json read --doc 12 | jq -r '.doc_version'

# 一次修改第 5 行与第 2900 行，并在文末追加一行
printf '[{"start_line":5,"end_line":5,"insert":"新的第五行"},
         {"start_line":2900,"end_line":2900,"insert":"新的末尾行"},
         {"start_line":2901,"end_line":2900,"insert":"附记"}]' \
  | quany --json patch --doc 12 --base-version 41 --stdin --source my-agent
~~~

`snapshot_seq` 指向这次修改之前的正文快照。编辑器会据此在改动的行上留下标记，悬浮胶囊提示「AI 修改 N 处」，并提供「对比」（打开版本快照）与「撤回」（把快照内容作为一次普通编辑写回正文）。同一篇文档在其他窗口里的改动走另一套配色，因此不会和 Agent 改稿混为一谈。--source 只接受 `^[a-z0-9][a-z0-9_-]{0,31}$`，用于在胶囊上标出是哪个 Agent 改的。

## 事件流与状态栏槽位

watch 把连接升级为长连接，首帧是订阅握手，之后持续推送换行分隔的 JSON 事件。Ctrl+C 即可退出。watch 不会拉起 GUI，目标稿本未运行时返回 not_running（退出码 3）。

| 事件 | 字段 | 含义 |
| --- | --- | --- |
| subscribed | protocol_version, topics | 订阅建立后的握手帧。 |
| activity | ts_ms, window_id, doc_id, inserted_chars, deleted_utf16, doc_version | 一次编辑落库后的字数增量。 |
| document_focus | ts_ms, window_id, doc_id | 窗口的激活文档发生切换。 |
| document_saved | ts_ms, doc_id, is_draft, pending | 文档保存落盘完成。 |
| lagged | dropped | 本订阅者落后过多，桥接已丢弃旧事件。 |

**隐私边界：事件流只携带元数据与字数增量，从不包含任何文档正文。** 外部程序无法据此读取未发布的稿件内容。字数增量在编辑器内由 patch 直接以 O(edits) 算出，不会重读全文。

订阅者按主题过滤；control 帧（subscribed 与 lagged）始终下发。桥接为订阅连接单独保留 16 个并发名额，与 8 个短连接 RPC 名额互不挤占。单个订阅者最多落后 256 条事件，超出后收到 lagged 而非拖慢编辑器；写出单帧超过 2 秒即断开该订阅者。事件流是纯推送，订阅者不会对编辑器写入或 IPC 造成任何反压。

status-slot 只能写入纯文本：source 必须匹配 `^[a-z0-9][a-z0-9_-]{0,31}$`，最多同时存在 4 个不同 source，text 上限 64 个字符且控制字符会被折叠为空格。不开放任何 HTML、CSS 或 DOM 注入，前端按纯文本转义渲染。槽位到期后自动清除，因此外部脚本异常崩溃也不会留下永久脏文本。

可运行的完整示例见 `examples/typing-speed.py`（仅用 Python 3 标准库）：订阅 activity 事件，实时统计本次会话净增字数、活跃码字时长与字速，每 2 秒回写状态栏，Ctrl+C 时自动清理槽位。运行前请先启动泉涌，并确保 quany 在 PATH 中或用 --cli 指定路径。

| 退出码 | 含义 |
| --- | --- |
| 0 | 成功。write 的 pending=true 表示正文已暂存，可用 list 查看是否存在磁盘冲突。 |
| 1 | 操作、桥接或 I/O 错误。 |
| 2 | 参数错误。 |
| 3 | 目标稿本未运行。 |
| 4 | 版本冲突。错误对象含 error="version_conflict"、current_version 和 base_version。 |
| 5 | 等待桥接请求超时。先读回文档核对状态，再决定是否重试写入。 |

## 可放入 Agent 提示词的示例

~~~text
始终使用 quany --workspace <稿本目录> --json。先执行 status 或 list，再执行 read --doc <ID> 取得实时正文和 doc_version。编辑后经标准输入调用 write --doc <ID> --base-version <刚读出的版本> --stdin。退出码为 4 时重新读取并根据新正文调整修改。用户明确要求保存到磁盘时才带 --publish。请人工审阅某一行时，调用 open <文件> --line <行号>。
~~~
