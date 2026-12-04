
import { ArrowRight, FileText, List, Search, Terminal, X } from "lucide-react";
import { useDeferredValue, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { DrawerFile } from "./drawer";
import { fileName, joinPath, parseOutline, pathKey, stripExtension } from "./formats";
import { errorText, t } from "./i18n";
import { ipc, type DocumentSummary, type FolderView, type WindowSession } from "./ipc";
import { Overlay } from "./overlay";
import type { ActiveBody } from "./tabs";

export interface PaletteCommand {
  id: string;
  title: string;
  keywords?: string;
  shortcut?: string;
  prominent?: boolean;
  quick?: boolean;
  danger?: boolean;
  run(): void;
}

interface Props {
  layout: WindowSession;
  windows: WindowSession[];
  documents: ReadonlyMap<number, DocumentSummary>;
  recent: number[];
  body: ActiveBody;
  commands: PaletteCommand[];
  open(file: DrawerFile): void;
  goto(line: number): void;
  close(): void;
}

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
  run(): void;
}

const icons = { command: Terminal, file: FileText, outline: List, line: ArrowRight };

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

export function Palette({ layout, windows, documents, recent, body: source, commands, open, goto, close }: Props) {
  const body = useSyncExternalStore(source.subscribeBody, source.getBody);
  const [query, setQuery] = useState("");
  const deferred = useDeferredValue(query);
  const [selected, setSelected] = useState(0);
  const [folder, setFolder] = useState<FolderView | null>(null);
  const [failure, setFailure] = useState("");
  const results = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => { input.current!.focus(); }, []);
  useEffect(() => {
    if (!layout.folder) return;
    let active = true;
    void ipc.scanFolder().then(listing => { if (active) setFolder(listing); })
      .catch(error => { if (active) setFailure(errorText(error)); });
    return () => { active = false; };
  }, [layout.folder]);

  const known = useMemo(() => new Map([...documents.values()].flatMap(doc => doc.path
    ? [[pathKey(doc.path), doc] as const] : [])), [documents]);
  const items = useMemo<Item[]>(() => {
    const busy = new Set(windows.flatMap(window => window.tabs.map(tab => tab.doc_id)));
    function fileItem(file: DrawerFile): Item {
      const id = file.document?.id;
      const elsewhere = id !== undefined && !layout.tabs.some(tab => tab.doc_id === id) &&
        windows.some(window => window.id !== layout.id && window.tabs.some(tab => tab.doc_id === id));
      return {
        id: "file:" + (id ?? pathKey(file.path!)), kind: "file",
        title: file.path ? stripExtension(file.name) : file.name,
        detail: elsewhere ? t("已在别窗 · 回车唤醒", "Open in another window · Enter to focus")
          : file.relative ?? file.path ?? t("临时草稿", "Draft"),
        keywords: file.path ?? undefined, run: () => open(file),
      };
    }
    const fromDoc = (doc: DocumentSummary) => fileItem({
      document: doc, name: doc.name ?? t("未命名草稿", "Untitled draft"), path: doc.path, relative: null,
    });
    const commandItems: Item[] = commands.map(command => ({ ...command, kind: "command" }));
    const term = deferred.trim();
    if (!term) {
      const last = recent.filter(id => id !== layout.active_doc && documents.has(id)).slice(0, 3)
        .map(id => fromDoc(documents.get(id)!));
      return [...last, ...commands.filter(command => command.quick).slice(0, 4).map(command => ({ ...command, kind: "command" as const }))];
    }
    const prefix = term[0];
    if (prefix === ":") {
      const number = term.slice(1).trim();
      const line = /^\d+$/.test(number) ? Number(number) : 0;
      return body && line >= 1 && line <= body.lines
        ? [{ id: "line:" + line, kind: "line" as const, title: t("跳到第 " + line + " 行", "Go to line " + line), run: () => goto(line) }]
        : [];
    }
    let candidates: Item[];
    if (prefix === "@") {
      const doc = layout.active_doc === null ? undefined : documents.get(layout.active_doc);
      candidates = body ? parseOutline(body, doc?.path ?? null).map(item => ({
        id: "outline:" + item.pos, kind: "outline", title: item.title,
        detail: t("第 " + item.line + " 行", "Line " + item.line), run: () => goto(item.line),
      })) : [];
    } else if (prefix === ">") {
      candidates = commandItems;
    } else {
      const matches = new Map<string, Item>();
      if (folder && layout.folder && pathKey(folder.root) === pathKey(layout.folder)) {
        for (const relative of folder.files) {
          const path = joinPath(folder.root, relative);
          const item = fileItem({ name: fileName(relative), path, relative, document: known.get(pathKey(path)) });
          matches.set(item.id, item);
        }
      }
      for (const doc of documents.values()) {
        if (!doc.is_draft && !busy.has(doc.id)) continue;
        const item = fromDoc(doc);
        if (!matches.has(item.id)) matches.set(item.id, item);
      }
      candidates = [...matches.values(), ...commandItems];
    }
    const needles = prefix === ">" || prefix === "@" ? term.slice(1).trim() : term;
    return candidates.flatMap(item => {
      const points = score([item.title, item.keywords, item.detail, item.shortcut].filter(Boolean).join(" "), needles);
      return points < 0 ? [] : [{ item, points: points + (item.prominent ? 1000 : 0) }];
    }).sort((a, b) => b.points - a.points).slice(0, 100).map(result => result.item);
  }, [body, commands, deferred, documents, folder, goto, known, layout, open, recent, windows]);

  const index = Math.min(selected, Math.max(0, items.length - 1));
  useEffect(() => { results.current?.children[index]?.scrollIntoView({ block: "nearest" }); }, [index, items]);
  const name = t("总控面板", "Command palette");
  const instruction = deferred.trim().startsWith(":") && body
    ? t("请输入 1–" + body.lines + " 的行号", "Enter a line number from 1 to " + body.lines)
    : t("没有匹配的文件或命令", "No matching files or commands");

  function execute(item: Item) { close(); item.run(); }

  return (
    <Overlay label={name} variant="spotlight" close={close}>
      <div className="spotlight-input"><Search />
        <input ref={input} value={query} aria-label={name} role="combobox" aria-autocomplete="list"
          aria-expanded="true" aria-controls="palette-results" aria-activedescendant={items.length ? "palette-item-" + index : undefined}
          placeholder={t("搜索文件、章节或命令…", "Find files, headings, or commands…")}
          onChange={event => { setQuery(event.target.value); setSelected(0); }}
          onKeyDown={event => {
            if (event.nativeEvent.isComposing || !items.length) return;
            if (event.key === "ArrowDown" || event.key === "ArrowUp") {
              event.preventDefault();
              setSelected((index + items.length + (event.key === "ArrowDown" ? 1 : -1)) % items.length);
            } else if (event.key === "Enter" && query === deferred) {
              event.preventDefault();
              execute(items[index]!);
            }
          }} />
        <button type="button" className="icon-button" aria-label={t("关闭", "Close")} title="Esc" onClick={close}><X /></button>
      </div>
      <div className="spotlight-results" role="listbox" id="palette-results" ref={results}>
        {items.map((item, at) => {
          const Icon = icons[item.kind];
          return <div id={"palette-item-" + at} key={item.id} role="option" aria-selected={at === index}
            className={"spotlight-result" + (item.danger ? " danger-text" : "")}
            onMouseEnter={() => setSelected(at)} onMouseDown={event => event.preventDefault()}
            onClick={() => execute(item)}>
            <Icon /><span><strong>{item.title}</strong>{item.detail && <small>{item.detail}</small>}</span>
            {item.shortcut && <kbd>{item.shortcut}</kbd>}
          </div>;
        })}
      </div>
      {!items.length && <p className="overlay-empty">{instruction}</p>}
      {failure && <p className="overlay-error" role="alert">{failure}</p>}
      <footer className="spotlight-footer"><span>↑ ↓ · Enter</span><span>{t("> 命令　@ 大纲　:行号", "> Commands　@ Outline　:Line")}</span></footer>
    </Overlay>
  );
}
