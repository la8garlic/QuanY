/**
 * Integrations: how outside tools reach QuanY.
 *
 * Three calm blocks, each read-only until the reader asks for something: an MCP client
 * configuration generator, the external pipe diagnostics, and the external status slots.
 *
 * A pipe's command and arguments never leave the host: `inspectExternalPipes` only carries a
 * name, an id, some format badges and the reasons a row was skipped, so nothing here can show
 * — or copy — how a local tool is executed.
 */
import { useEffect, useState } from "react";
import { Check, Copy, FilePlus2, FolderOpen, RefreshCw, Trash2 } from "lucide-react";
import { errorText, t } from "../i18n";
import { ipc, listen, type McpSetupInfo, type PipeListing, type StatusSlotItem } from "../ipc";
import { Options, Row } from "./controls";

export interface IntegrationsProps {
  busy: boolean;
  run(action: () => Promise<unknown>, block?: boolean): void;
}

type Client = "claude-desktop" | "cursor" | "claude-code" | "codex";
type Permission = "read-only" | "review" | "publish";

/** The source id each client stamps on its edits unless the reader chooses another. */
const clientSource: Record<Client, string> = {
  "claude-desktop": "claude-desktop",
  cursor: "cursor",
  "claude-code": "claude-code",
  codex: "codex",
};

/** Mirrors the host's own rule for `--source` and for status slot owners. */
const SOURCE_PATTERN = /^[a-z0-9][a-z0-9_-]{0,31}$/;

function mcpArgs(setup: McpSetupInfo, permission: Permission, source: string): string[] {
  const args = ["mcp"];
  if (setup.mode === "workspace") args.push("--workspace", setup.workspace_dir);
  else if (setup.mode === "dev") args.push("--dev");
  if (permission === "read-only") args.push("--read-only");
  if (permission === "publish") args.push("--allow-publish");
  args.push("--source", source);
  return args;
}

/**
 * JSON escaping is the serializer's job. A Windows path keeps its single backslashes in the
 * object but is written as `\\` in the text, which is exactly what a client reads back.
 */
function jsonConfig(setup: McpSetupInfo, permission: Permission, source: string): string {
  return JSON.stringify({
    mcpServers: {
      quany: { command: setup.cli_command, args: mcpArgs(setup, permission, source) },
    },
  }, null, 2);
}

/** One argument for a Windows command line: quoted only when it would otherwise split. */
function shellArg(value: string): string {
  if (/^[A-Za-z0-9_\-.:\\/]+$/.test(value)) return value;
  return `"${value.replace(/(\\*)"/g, '$1$1\\"').replace(/(\\*)$/, "$1$1")}"`;
}

function claudeCodeCommand(setup: McpSetupInfo, permission: Permission, source: string): string {
  const parts = [setup.cli_command, ...mcpArgs(setup, permission, source)].map(shellArg);
  return `claude mcp add quany -- ${parts.join(" ")}`;
}

/** TOML basic strings need every backslash doubled, which is what a Windows path is full of. */
function tomlString(value: string): string {
  return '"' + value.replace(/\\/g, "\\\\").replace(/"/g, '\\"') + '"';
}

function tomlConfig(setup: McpSetupInfo, permission: Permission, source: string): string {
  const args = mcpArgs(setup, permission, source).map(tomlString).join(", ");
  return [
    "[mcp_servers.quany]",
    `command = ${tomlString(setup.cli_command)}`,
    `args = [${args}]`,
  ].join("\n");
}

function configFor(client: Client, setup: McpSetupInfo, permission: Permission, source: string): string {
  if (client === "claude-code") return claudeCodeCommand(setup, permission, source);
  if (client === "codex") return tomlConfig(setup, permission, source);
  return jsonConfig(setup, permission, source);
}

export function IntegrationsSection({ busy, run }: IntegrationsProps) {
  const [setup, setSetup] = useState<McpSetupInfo | null>(null);
  const [listing, setListing] = useState<PipeListing | null>(null);
  const [slots, setSlots] = useState<StatusSlotItem[]>([]);
  const [client, setClient] = useState<Client>("claude-code");
  const [permission, setPermission] = useState<Permission>("review");
  const [source, setSource] = useState(clientSource["claude-code"]);
  const [problem, setProblem] = useState("");
  const [notice, setNotice] = useState("");
  const [copied, setCopied] = useState(false);
  const [copyToken, setCopyToken] = useState(0);

  useEffect(() => {
    let live = true;
    const report = (error: unknown) => { if (live) setProblem(errorText(error)); };
    void ipc.mcpSetupInfo().then(value => { if (live) setSetup(value); }).catch(report);
    void ipc.inspectExternalPipes().then(value => { if (live) setListing(value); }).catch(report);
    void ipc.listExternalStatus().then(value => { if (live) setSlots(value); }).catch(report);
    // The status bar's own event keeps this list honest while the window stays open.
    const unlisten = listen("external-status-changed", payload => { if (live) setSlots(payload); });
    return () => {
      live = false;
      void unlisten.then(stop => stop(), () => undefined);
    };
  }, []);

  // A short "Copied" confirmation that never sticks around after the next edit.
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1600);
    return () => window.clearTimeout(timer);
  }, [copied, copyToken]);

  function chooseClient(next: Client) {
    // Follow the new client's convention unless the reader typed a source of their own.
    if (source === clientSource[client] || source === "") setSource(clientSource[next]);
    setClient(next);
  }

  const clients: readonly (readonly [Client, string])[] = [
    ["claude-desktop", "Claude Desktop"],
    ["cursor", "Cursor"],
    ["claude-code", "Claude Code"],
    ["codex", "Codex"],
  ];
  const permissions: readonly (readonly [Permission, string])[] = [
    ["read-only", t("只读", "Read-only")],
    ["review", t("审阅写", "Review writes")],
    ["publish", t("完整写盘", "Full writes")],
  ];

  const validSource = SOURCE_PATTERN.test(source);
  const config = setup ? configFor(client, setup, permission, source) : "";
  const target = {
    "claude-desktop": t("粘贴到 %APPDATA%\\Claude\\claude_desktop_config.json",
      "Paste into %APPDATA%\\Claude\\claude_desktop_config.json"),
    cursor: t("粘贴到项目里的 .cursor/mcp.json", "Paste into the project's .cursor/mcp.json"),
    "claude-code": t("在项目目录运行以下命令", "Run this command in the project folder"),
    codex: t("粘贴到 ~/.codex/config.toml", "Paste into ~/.codex/config.toml"),
  }[client];

  async function copy() {
    try {
      await navigator.clipboard.writeText(config);
    } catch {
      // A webview without clipboard permission still has the old selection-based copy.
      const area = document.createElement("textarea");
      area.value = config;
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.appendChild(area);
      area.select();
      document.execCommand("copy");
      area.remove();
    }
    setCopied(true);
    setCopyToken(token => token + 1);
  }

  const reload = () => run(async () => { setProblem(""); setNotice(""); setListing(await ipc.inspectExternalPipes()); });
  const createTemplate = () => run(async () => {
    setProblem("");
    const path = await ipc.createPipesTemplate();
    setListing(await ipc.inspectExternalPipes());
    setNotice(t("已生成示例：", "Example written to: ") + path);
  });
  const clearSlot = (slotSource: string) => run(async () => {
    setProblem("");
    setNotice("");
    await ipc.clearExternalStatusSlot(slotSource);
    setSlots(await ipc.listExternalStatus());
  });

  return <div data-chrome>
    {problem && <p className="settings-help theme-issue" role="alert">{problem}</p>}
    {notice && <p className="settings-help" role="status">{notice}</p>}

    <h3 className="settings-heading">{t("MCP 接入", "MCP access")}</h3>
    <Row label={t("客户端", "Client")} help={t("生成与该客户端匹配的配置片段，路径已按 Windows 规则转义。",
      "Generate the snippet this client expects, with Windows paths escaped for it.")}>
      <Options<Client> label={t("客户端", "Client")} value={client} choices={clients} select={chooseClient} />
    </Row>
    <Row label={t("权限档位", "Permissions")}
      help={t("审阅写会把改动留在编辑器里等你确认；只读最简单，写盘最慎重。",
        "Review writes keep changes in the editor for you to confirm; read-only is the smallest, full writes the most careful choice.")}>
      <Options<Permission> label={t("权限档位", "Permissions")} value={permission} choices={permissions}
        select={setPermission} />
    </Row>
    {permission === "publish" && <p className="settings-help integration-warning" role="status">
      <strong>{t("完整写盘", "Full writes")}</strong>
      {t("：客户端可以直接改写磁盘上的文件。只在确实需要自动落盘时开启，其余时候保持审阅写即可。",
        ": the client may rewrite files on disk. Turn this on only when you truly need automatic saving; otherwise keep review writes.")}
    </p>}
    <Row label={t("来源标识", "Source id")}
      help={validSource
        ? t("改稿标记与状态栏槽位都用它标明来源。", "Edits and status slots are labelled with it.")
        : t("须匹配 ^[a-z0-9][a-z0-9_-]{0,31}$，例如 novel-agent。",
          "Must match ^[a-z0-9][a-z0-9_-]{0,31}$, for example novel-agent.")}>
      <div className="folder-setting">
        <input aria-label={t("来源标识", "Source id")} value={source}
          spellCheck={false} autoCapitalize="none" autoCorrect="off"
          onChange={event => setSource(event.target.value)} />
      </div>
    </Row>
    {setup && !setup.cli_found && <p className="settings-help" role="status">
      {t("本机没有找到 quany.exe。安装版会把它放在 %LOCALAPPDATA%\\泉涌\\bin\\quany.exe，可复制到程序目录旁的 bin 文件夹；若它已在 PATH 中，直接写 quany 也可以。",
        "No quany.exe was found. An installed build keeps it at %LOCALAPPDATA%\\泉涌\\bin\\quany.exe; copy it into a bin folder beside the app, or use the bare name quany when it is already on PATH.")}
    </p>}
    <div className="integration-config" data-chrome>
      <div className="integration-config-head">
        <span className="settings-help">{target}</span>
        <button className="panel-button" type="button" disabled={!validSource || !setup} onClick={() => void copy()}>
          {copied ? <><Check />{t("已复制", "Copied")}</> : <><Copy />{t("复制配置", "Copy")}</>}
        </button>
      </div>
      <pre tabIndex={0} aria-label={t("MCP 配置", "MCP configuration")}>
        {setup ? config : t("正在读取…", "Reading…")}
      </pre>
    </div>

    <h3 className="settings-heading">{t("外部管道（pipes.json）", "External pipes (pipes.json)")}</h3>
    <div className="theme-actions">
      <button className="panel-button" type="button" disabled={busy} onClick={() => run(ipc.openPipesConfigDir)}>
        <FolderOpen />{t("打开配置位置", "Open location")}
      </button>
      <button className="panel-button" type="button" disabled={busy} onClick={createTemplate}>
        <FilePlus2 />{t("生成示例模板", "Create example")}
      </button>
      <button className="panel-button" type="button" disabled={busy} onClick={reload}>
        <RefreshCw />{t("重新加载", "Reload")}
      </button>
    </div>
    <p className="settings-help">
      {listing ? listing.path : t("正在读取…", "Reading…")}
      {listing && !listing.exists ? t("（文件尚未创建）", " (not created yet)") : ""}
    </p>
    {listing && listing.pipes.length === 0 && <p className="settings-help">
      {t("还没有生效的管道。把命令写进上面的 pipes.json，编辑器就能把选中文本送进去。",
        "No pipe is loaded yet. Describe a command in pipes.json above and the editor can send a selection through it.")}
    </p>}
    {listing && listing.pipes.length > 0 && <ul className="integration-pipes" aria-label={t("生效的外部管道", "Loaded external pipes")}>
      {listing.pipes.map(pipe => <li key={pipe.id}>
        <span className="integration-pipe-name">{pipe.name}</span>
        <code>{pipe.id}</code>
        <span className="integration-badges">
          {pipe.formats.map(format => <span className="integration-badge" key={format}>{format.toUpperCase()}</span>)}
        </span>
      </li>)}
    </ul>}
    {listing?.issues.map((issue, index) => <p className="settings-help theme-issue" role="status"
      key={`${issue.index ?? "file"}-${index}`}>
      <strong>{issue.index === null ? t("文件", "File") : t(`第 ${issue.index + 1} 条`, `Entry ${issue.index + 1}`)}
        {issue.id ? " · " + issue.id : ""}</strong>
      {issue.message}
    </p>)}

    <h3 className="settings-heading">{t("状态栏外部槽位", "External status slots")}</h3>
    {slots.length === 0
      ? <p className="settings-help">{t("当前没有外部脚本占用状态栏。", "No external script is using the status bar right now.")}</p>
      : <ul className="integration-slots" aria-label={t("外部状态槽位", "External status slots")}>
        {slots.map(slot => <li key={slot.source}>
          <span className="integration-slot-text" title={slot.text}>{slot.text}</span>
          <code>{slot.source}</code>
          <button className="panel-button" type="button" disabled={busy} onClick={() => clearSlot(slot.source)}>
            <Trash2 />{t("清除", "Clear")}
          </button>
        </li>)}
      </ul>}
  </div>;
}
