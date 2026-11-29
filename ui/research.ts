import { locale, t } from "./i18n";
import { EditorState } from "@codemirror/state";
import { standardKeymap } from "@codemirror/commands";
import { EditorView, keymap } from "@codemirror/view";
/** 逐行比较两版正文；长稿先剔除共同首尾，限制对照矩阵的内存。 */
import { library, type Entry, type Written } from "./ipc.js";
import { writing } from "./writing";
import { el, title, untitled } from "./view.js";
type Change = { kind: "add" | "del" | "same"; line: string };

function* changes(oldText: string, newText: string): Generator<Change> {
  const a = oldText.split("\n"),
    b = newText.split("\n");
  let start = 0,
    endA = a.length,
    endB = b.length;
  while (start < endA && start < endB && a[start] === b[start]) start++;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--;
    endB--;
  }
  const n = endA - start, m = endB - start;
  if (!n && !m) return;
  if (start) yield { kind: "same", line: a[start - 1]! };
  if ((n + 1) * (m + 1) > 450000) {
    for (let i = start; i < endA; i++) yield { kind: "del", line: a[i]! };
    for (let j = start; j < endB; j++) yield { kind: "add", line: b[j]! };
  } else {
    const cols = m + 1,
      lcs = new Uint32Array((n + 1) * cols);
    for (let i = n - 1; i >= 0; i--)
      for (let j = m - 1; j >= 0; j--) {
        const k = i * cols + j;
        lcs[k] =
          a[start + i] === b[start + j] ? 1 + lcs[k + cols + 1]! : Math.max(lcs[k + cols]!, lcs[k + 1]!);
      }
    let i = 0,
      j = 0;
    while (i < n || j < m) {
      const k = i * cols + j;
      if (i < n && j < m && a[start + i] === b[start + j]) {
        yield { kind: "same", line: a[start + i++]! };
        j++;
      } else if (i < n && (j === m || lcs[k + cols]! >= lcs[k + 1]!))
        yield { kind: "del", line: a[start + i++]! };
      else yield { kind: "add", line: b[start + j++]! };
    }
  }
  if (endA < a.length) yield { kind: "same", line: a[endA]! };
}

// 保留每组差异前后一行上下文，预览读取第 501 行后就会关闭迭代器。
function* withContext(lines: Iterable<Change>) {
  let previous: Change["kind"] | undefined, current: Change | undefined;
  for (const next of lines) {
    if (current && (current.kind !== "same" || previous !== "same" || next.kind !== "same")) yield current;
    previous = current?.kind;
    current = next;
  }
  if (current) yield current;
}

const history = el<HTMLDialogElement>("history"),
  versions = el<HTMLSelectElement>("version-list");
const ref = el("reference"),
  choice = el<HTMLSelectElement>("ref-choice"),
  refBody = el("ref-body");
let referenceView: EditorView | undefined;
const restoreButton = el<HTMLButtonElement>("restore");
let selected: Written | null = null,
  confirming = false,
  historyToken = 0,
  refToken = 0;
type Task = (task: () => Promise<void>, saveFirst?: boolean) => Promise<unknown>;
export function initResearch(
  noteId: () => number,
  entries: () => Entry[],
  run: Task,
  restore: (v: Written) => Promise<void>,
  report: (e: unknown) => void,
) {
  async function showVersion() {
    const token = ++historyToken;
    confirming = false;
    selected = null;
    restoreButton.disabled = true;
    restoreButton.textContent = t("恢复此版");
    const pane = el("changes");
    pane.replaceChildren();
    if (!versions.value) {
      el("version-state").textContent = t("暂无历史版本。可先保存当前版本，再继续修改。");
      return;
    }
    const version = await library.version(noteId(), Number(versions.value));
    if (token !== historyToken || !history.open) return;
    selected = version;
    const lines = changes(version.body, writing.state.doc.toString()),
      titleChanged = version.title !== title.value;
    const append = (kind: string, text: string) => {
      const line = document.createElement("div");
      line.className = "diff-" + kind;
      line.textContent = text;
      pane.append(line);
    };
    if (titleChanged) {
      append("del", t("− 标题：") + (version.title || untitled()));
      append("add", t("＋ 标题：") + (title.value || untitled()));
    }
    let shown = 0;
    for (const v of withContext(lines)) {
      if (++shown > 500) break;
      append(v.kind, { add: "＋ ", del: "− ", same: "　 " }[v.kind] + v.line);
    }
    restoreButton.disabled = !shown && !titleChanged;
    el("version-state").textContent = restoreButton.disabled
      ? t("与当前稿一致")
      : t("− 历史版　＋ 当前稿") + (shown > 500 ? t("　仅预览前 500 行差异") : "");
  }
  async function loadVersions() {
    const items = await library.revisions(noteId());
    versions.replaceChildren(
      ...items.map(
        (v) =>
          new Option(
            new Date(v.written).toLocaleString(locale) + " · " + (v.title || untitled()),
            String(v.seq),
          ),
      ),
    );
    await showVersion();
  }
  el("history-open").onclick = () =>
    run(async () => {
      history.showModal();
      await loadVersions();
    });
  el("history-close").onclick = () => history.close();
  versions.onchange = () => void showVersion().catch(report);
  el("checkpoint").onclick = () =>
    run(async () => {
      await library.mark(noteId());
      await loadVersions();
    });
  restoreButton.onclick = () => {
    if (!selected) return;
    if (!confirming) {
      confirming = true;
      restoreButton.textContent = t("确认恢复此版");
      return;
    }
    const version = selected;
    void run(async () => {
      await library.mark(noteId());
      history.close();
      await restore(version);
    });
  };
  function clearRef() {
    referenceView?.destroy();
    referenceView = undefined;
    refBody.replaceChildren();
  }
  async function readRef() {
    const token = ++refToken;
    clearRef();
    if (!choice.value) {
      refBody.textContent = t("稿本中还没有其他手稿。");
      return;
    }
    const text = await library.reference(Number(choice.value));
    if (token !== refToken) return;
    // 使用独立的只读视口；参考稿的选区、滚动和快捷键与写作窗口分离。
    referenceView = new EditorView({ parent: refBody, doc: text.body, extensions: [
      EditorState.readOnly.of(true), EditorView.editable.of(false), EditorView.lineWrapping,
      keymap.of(standardKeymap),
      EditorView.contentAttributes.of({ tabindex: "0", "aria-labelledby": "ref-label", "aria-readonly": "true" }),
    ] });
  }
  function refOptions() {
    const id = choice.value;
    const notes = entries().filter((e) => e.id !== noteId());
    choice.replaceChildren(...notes.map((e) => new Option(e.title || untitled(), String(e.id))));
    if (notes.some((n) => String(n.id) === id)) choice.value = id;
    choice.disabled = !notes.length;
    // 更新选项或切换语言时，仍在阅读同一份参考稿就保留视口与选区。
    if (!referenceView || choice.value !== id) void readRef().catch(report);
  }
  function showReference(visible: boolean) {
    ref.hidden = !visible;
    el("reference-open").setAttribute("aria-pressed", String(visible));
    if (visible) refOptions();
    else {
      ++refToken;
      clearRef();
    }
  }
  el("reference-open").onclick = () => showReference(ref.hidden);
  el("ref-close").onclick = () => {
    showReference(false);
    writing.focus();
  };
  choice.onchange = () => void readRef().catch(report);
  const memoList = el<HTMLDialogElement>("memo-list");
  el("memos").onclick = () =>
    run(async () => {
      const memos = await library.memos();
      const list = el("memo-items");
      list.replaceChildren();
      for (const memo of memos) {
        const b = document.createElement("button");
        b.textContent = memo.preview.trim() || t("空白便笺");
        b.onclick = () =>
          void run(async () => {
            await library.openMemo(memo.id);
            memoList.close();
          }, false);
        list.append(b);
      }
      if (!memos.length) list.textContent = t("尚无便笺。新建后可把提纲钉在桌面上。");
      memoList.showModal();
    });
  el("create-memo").onclick = () =>
    run(async () => {
      await library.openMemo(null);
      memoList.close();
    }, false);
  return () => {
    if (!ref.hidden) refOptions();
  };
}
