# 泉涌 Agent CLI

Windows 安装版将 CLI 安装到安装目录的 bin\quany.exe，并加入当前用户的 PATH。安装后打开一个新的终端即可使用 quany。开发构建使用 cargo build -p quany-cli --release，产物为 target\release\quany-cli.exe。

CLI 优先连接同级或上一级目录的便携稿本，再查安装版。显式指定 --workspace DIR 或设置 QUANY_DATA_DIR 时，只连接指定稿本。从仓库内运行并指定 --dev 或设置 QUANY_ENV=dev 时，还可发现 .quany-dev/data。--timeout MS 默认是 5000。open 和 draft 可按需启动 GUI。使用 --help 或 --version 可直接查看终端帮助和构建版本。

| 命令 | 用法 |
| --- | --- |
| status | 返回运行版本、运行形态、稿本目录、活跃窗口与文档摘要。 |
| list | 列出窗口、速记窗停放状态与标签。标签包含 doc_id、doc_version、pending、read_only 和 conflict。 |
| read | 默认读取活跃文档，也可用 --active、--doc ID、--quick 或 --path FILE。 |
| open PATH... | 打开 TXT 或文件夹。--line N 从 1 开始，另支持 --new-window、--read-only 和 --create。 |
| draft | 用 --text TEXT、--file FILE 或 --stdin 提供正文。可选 --quick 或 --new-window。 |
| write | 选择 --active、--doc ID 或 --quick，传入 --base-version V 和一种正文来源。--publish 会尝试同步到已关联的磁盘文件。 |

--json 将成功结果输出到 stdout，错误对象输出到 stderr。read 的 JSON 包含 body、doc_version、encoding、pending、place、line_count 和 char_count。普通 read 只输出原始 UTF-8 正文。open 返回 window_id、doc_ids 和逐路径的 opened 列表，draft 返回 doc_id、doc_version 和 window_id，write 返回 doc_id、doc_version、pending 和 published。正文上限为 4 MiB。Agent 写入默认留在稿本的恢复稿中，手动保存、继续编辑或使用 --publish 后可同步到磁盘。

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
