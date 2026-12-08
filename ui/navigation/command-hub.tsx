/**
 * The one navigation surface.
 *
 * The title-bar folder icon and Ctrl+K both open this. With an empty field it is a plain folder
 * browser — the whole tree, already warm, with the document you are reading highlighted — so the
 * common case needs no keystroke at all. Typing turns the same field into a fuzzy finder over
 * files, drafts and commands, and the three prefixes narrow it further: `>` commands only,
 * `@` the headings of the open document, `:` a line number.
 */
import { ArrowRight, FilePlus, FileSearch, FileText, FolderOpen, FolderPlus, FolderSync, List, Search, Terminal, Unlink, X } from "lucide-react";
import { useDeferredValue, useEffect, useMemo, useRef, useState, useSyncExternalStore, type FormEvent, type KeyboardEvent as ReactKeyboardEvent } from "react";
import { fileName, suggestNextSequentialName, type OutlineItem } from "../formats";
import { t } from "../i18n";
import { ipc } from "../ipc";
import { Overlay } from "../overlay";
import type { PaletteCommand } from "../commands/registry";
import type { ActiveBody } from "../tabs";
import { FolderTree, type FolderTreeProps, type TreeFile, type TreeRow } from "./folder-tree";
import { plainOutlineTitle } from "./outline-markdown";
import type { OutlineState } from "./use-outline";

type Kind = "command" | "file" | "outline" | "line";
interface Item {
  id: string;
  kind: Kind;
  title: string;
  detail?: string;
  keywords?: string;
  shortcut?: string;
  prominent?: boolean;
  danger?: boolean;
  /** Only offered once the field has a search term, so an empty `>` list is not flooded. */
  searchOnly?: boolean;
  /** Present on a file hit, so the row can offer a new window. */
  file?: TreeFile;
  run(): void;
}

const icons = { command: Terminal, file: FileText, outline: List, line: ArrowRight };

/** Substring first, then a scattered-character fallback, so "夜渡" finds 第七章·夜渡.txt. */
function score(text: string, query: string) {
  const haystack = text.normalize("NFKC").toLocaleLowerCase();
  let points = 0;
  for (const word of query.normalize("NFKC").toLocaleLowerCase().split(/\s+/).filter(Boolean)) {
    const place = haystack.indexOf(word);
    if (place >= 0) { points += Math.max(35, 90 - place); continue; }
    let from = 0, first = -1;
    for (const character of word) {
      const at = haystack.indexOf(character, from);
      if (at < 0) return -1;
      if (first < 0) first = at;
      from = at + character.length;
    }
    points += Math.max(1, 28 - (from - first - word.length));
  }
  return points;
}

export interface CommandHubProps {
  /** Everything `FolderTree` needs, minus the row list and the keyboard highlight. */
  treeProps: Omit<FolderTreeProps, "rows" | "selected" | "onSelect">;
  rows: readonly TreeRow[];
  commands: PaletteCommand[];
  body: ActiveBody;
  outline: OutlineState;
  goto(line: number): void;
  jump(item: OutlineItem): void;
  chooseFolder(): void;
  unbindFolder(): void;
  openFolderSearch(): void;
  close(): void;
}

export function CommandHub(props: CommandHubProps) {
  const { treeProps, rows, commands, body, outline, close } = props;
  const [query, setQuery] = useState("");
  const deferred = useDeferredValue(query);
  const [selected, setSelected] = useState(0);
  const [creating, setCreating] = useState<"file" | "directory" | null>(null);
  const [name, setName] = useState("");
  const input = useRef<HTMLInputElement>(null);
  const results = useRef<HTMLDivElement>(null);
  const createField = useRef<HTMLInputElement>(null);
  const doc = useSyncExternalStore(body.subscribeBody, body.getBody);
  const term = deferred.trim();

  useEffect(() => { input.current?.focus(); }, []);
  useEffect(() => { if (creating) createField.current?.focus(); }, [creating]);

  const browsable = useMemo(() => rows.filter(row => row.selectable), [rows]);

  const items = useMemo<Item[]>(() => {
    if (!term) return [];
    const commandItems: Item[] = commands.map(command => ({ ...command, kind: "command" }));
    const fileItems: Item[] = rows.filter(row => row.kind !== "directory" && row.kind !== "header").map(row => {
      const file: TreeFile = { name: row.name, path: row.path, relative: row.relative, document: row.document };
      return {
        id: row.key, kind: "file", title: row.title,
        detail: row.elsewhere ? t("已在别窗 · 回车唤醒", "Open in another window · Enter to focus")
          : row.relative ?? row.path ?? t("临时草稿", "Draft"),
        keywords: row.path ?? undefined, file,
        run: () => { close(); treeProps.open(file); },
      };
    });
    const prefix = term[0];
    if (prefix === ":") {
      const number = term.slice(1).trim();
      const line = /^\d+$/.test(number) ? Number(number) : 0;
      return doc && line >= 1 && line <= doc.lines
        ? [{ id: "line:" + line, kind: "line", title: t("跳到第 " + line + " 行", "Go to line " + line), run: () => { close(); props.goto(line); } }]
        : [];
    }
    const candidates: Item[] = prefix === ">" ? commandItems
      : prefix === "@" ? outline.items.map((item): Item => ({
        id: "outline:" + item.pos, kind: "outline", title: plainOutlineTitle(item.title),
        detail: t("第 " + item.line + " 行", "Line " + item.line),
        run: () => { close(); props.jump(item); },
      }))
      : [...fileItems, ...commandItems];
    const needles = prefix === ">" || prefix === "@" ? term.slice(1).trim() : term;
    if (!needles) {
      // An empty `>` must list the everyday commands, not every installed theme.
      return (prefix === ">" ? candidates.filter(item => !item.searchOnly) : candidates).slice(0, 100);
    }
    return candidates.flatMap(item => {
      const points = score([item.title, item.keywords, item.detail, item.shortcut].filter(Boolean).join(" "), needles);
      return points < 0 ? [] : [{ item, points: points + (item.prominent ? 1000 : 0) }];
    }).sort((a, b) => b.points - a.points).slice(0, 100).map(result => result.item);
  }, [term, commands, rows, doc, outline.items, close, treeProps, props]);

  useEffect(() => { setSelected(0); }, [term]);

  const index = Math.min(selected, Math.max(0, (term ? items.length : browsable.length) - 1));
  useEffect(() => {
    const list = results.current;
    if (!list) return;
    list.querySelector<HTMLElement>('[aria-selected="true"], .tree-row.current')?.scrollIntoView({ block: "nearest" });
  }, [index, items, browsable]);

  const browseRow = browsable[index];
  const execute = (item: Item) => item.run();

  function activateRow(row: TreeRow) {
    if (row.kind === "directory") { treeProps.tree.toggle(row.nodePath); return; }
    close();
    treeProps.open({ name: row.name, path: row.path, relative: row.relative, document: row.document });
  }

  function onKeyDown(event: ReactKeyboardEvent<HTMLInputElement>) {
    if (event.nativeEvent.isComposing) return;
    const total = term ? items.length : browsable.length;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      if (!total) return;
      event.preventDefault();
      setSelected((index + total + (event.key === "ArrowDown" ? 1 : -1)) % total);
      return;
    }
    if (event.key !== "Enter" || query !== deferred) return;
    event.preventDefault();
    if (term) { const item = items[index]; if (item) execute(item); return; }
    if (browseRow) activateRow(browseRow);
  }

  function submitCreate(event: FormEvent) {
    event.preventDefault();
    const value = name.trim();
    if (!value || !creating) return;
    const kind = creating;
    setCreating(null);
    setName("");
    const done = () => treeProps.tree.refresh();
    if (kind === "directory") {
      void ipc.createDirectoryInFolder(value, null).then(done).catch(treeProps.report);
      return;
    }
    void treeProps.createFile(value, null).then(done).catch(treeProps.report);
  }

  const folderName = treeProps.tree.folder ? fileName(treeProps.tree.folder) : "";
  const title = t("目录与命令", "Folders and commands");
  const instruction = term.startsWith(":") && doc
    ? t("请输入 1–" + doc.lines + " 的行号", "Enter a line number from 1 to " + doc.lines)
    : t("没有匹配的文件或命令", "No matching files or commands");
  /** The scope line only earns its place when it says something: a folder, or a search. */
  const showSubhead = Boolean(treeProps.tree.folder) || Boolean(term);

  return (
    <Overlay label={title} variant="spotlight" close={close}>
      <div className="spotlight-input"><Search />
        <input ref={input} value={query} aria-label={title} role="combobox" aria-autocomplete="list"
          aria-expanded="true" aria-controls="hub-results" aria-activedescendant={term && items.length ? "hub-item-" + index : undefined}
          placeholder={folderName
            ? t("搜索目录文件或命令…", "Search folder files or commands…")
            : t("搜索文件或命令…", "Search files or commands…")}
          onChange={event => { setQuery(event.target.value); setSelected(0); }}
          onKeyDown={onKeyDown} />
        <button type="button" className="icon-button" aria-label={t("关闭", "Close")} title="Esc" onClick={close}><X /></button>
      </div>
      {showSubhead && (
        <div className="hub-subhead">
          <span className="hub-scope" title={treeProps.tree.folder ?? undefined}>
            {term
              ? t("匹配结果", "Matches") + "（" + items.length + "）"
              : <><FolderOpen className="hub-scope-icon" />{folderName}</>}
          </span>
          <span className="hub-tools">
            {treeProps.tree.folder && (
              <>
                <button type="button" className="icon-button" title={t("在根目录新建文件", "New file in the root")}
                  aria-label={t("在根目录新建文件", "New file in the root")}
                  onClick={() => { setName(suggestNextSequentialName(browsable.filter(row => row.kind === "file" && row.depth === 0).map(row => row.name))); setCreating("file"); }}><FilePlus /></button>
                <button type="button" className="icon-button" title={t("在根目录新建子目录", "New subfolder in the root")}
                  aria-label={t("在根目录新建子目录", "New subfolder in the root")}
                  onClick={() => { setName(""); setCreating("directory"); }}><FolderPlus /></button>
                <button type="button" className="icon-button" title={t("在文件夹中全文搜索", "Full-text search in the folder")}
                  aria-label={t("在文件夹中全文搜索", "Full-text search in the folder")}
                  onClick={props.openFolderSearch}><FileSearch /></button>
                <button type="button" className="icon-button" title={t("切换文件夹", "Switch folder")}
                  aria-label={t("切换文件夹", "Switch folder")} onClick={props.chooseFolder}><FolderSync /></button>
                <button type="button" className="icon-button" title={t("解绑文件夹", "Unbind folder")}
                  aria-label={t("解绑文件夹", "Unbind folder")} onClick={props.unbindFolder}><Unlink /></button>
              </>
            )}
            {!treeProps.tree.folder && (
              <button type="button" className="icon-button" title={t("切换文件夹", "Switch folder")}
                aria-label={t("切换文件夹", "Switch folder")} onClick={props.chooseFolder}><FolderSync /></button>
            )}
          </span>
        </div>
      )}
      {creating && (
        <form className="hub-create" onSubmit={submitCreate}>
          <input ref={createField} value={name} aria-label={creating === "file" ? t("新文件名称", "New filename") : t("新目录名称", "New folder name")}
            placeholder={creating === "file" ? t("文件名，回车创建", "Filename, then Enter") : t("目录名，回车创建", "Folder name, then Enter")}
            onChange={event => setName(event.target.value)}
            onKeyDown={event => { if (event.key === "Escape") { event.stopPropagation(); setCreating(null); } }}
            onBlur={() => setCreating(null)} />
        </form>
      )}
      <div className="hub-results" id="hub-results" ref={results}>
        {term ? items.map((item, at) => {
          const Icon = icons[item.kind];
          return (
            <div id={"hub-item-" + at} key={item.id} role="option" aria-selected={at === index}
              className={"spotlight-result hub-result" + (item.danger ? " danger-text" : "")}
              onMouseEnter={() => setSelected(at)} onMouseDown={event => event.preventDefault()}
              onClick={() => execute(item)}>
              <Icon /><span><strong>{item.title}</strong>{item.detail && <small>{item.detail}</small>}</span>
              {item.file && (
                <button type="button" className="mini-chip" aria-label={t("在标准新窗口打开", "Open in a new window") + " " + item.title}
                  onClick={event => { event.stopPropagation(); close(); treeProps.openInNewWindow(item.file!, false); }}>{t("新窗", "New window")}</button>
              )}
              {item.shortcut && <kbd>{item.shortcut}</kbd>}
            </div>
          );
        }) : (
          <FolderTree {...treeProps} rows={rows} selected={browseRow?.key ?? null} onSelect={key => {
            const at = browsable.findIndex(row => row.key === key);
            if (at >= 0) setSelected(at);
          }} />
        )}
      </div>
      {term && !items.length && <p className="overlay-empty">{instruction}</p>}
      <footer className="spotlight-footer">
        <span><kbd>↑↓</kbd> {t("导航", "Navigate")} · <kbd>Enter</kbd> {t("打开", "Open")}</span>
        <span><kbd>&gt;</kbd> {t("命令", "Commands")} · <kbd>@</kbd> {t("章节", "Headings")} · <kbd>:</kbd> {t("行号", "Line")} · <kbd>Esc</kbd> {t("关闭", "Close")}</span>
      </footer>
    </Overlay>
  );
}
