/**
 * The workspace tree that outlives every panel that shows it.
 *
 * The old drawer scanned the folder when it opened and threw the result away when it closed, so
 * reopening it re-walked the disk and forgot which directories were folded. The scan and the
 * fold state now live above the panels — in this hook, cached per bound folder — so the Ctrl+K
 * hub, the title-bar trigger and the standalone directory window all read one tree that is
 * already warm, and a disk change refreshes it in the background whether or not a panel is open.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { pathKey } from "../formats";
import { errorText } from "../i18n";
import type { FolderView } from "../ipc";

export interface TreeNode {
  /** Relative path with `/` separators; `""` is the workspace root. */
  path: string;
  /** The exact string the host sent, so every IPC call round-trips unchanged. */
  relative: string | null;
  name: string;
  kind: "directory" | "file";
  children: TreeNode[];
}

export interface WorkspaceTreeSource {
  /** Absolute folder currently bound, or `null` when nothing is bound. */
  folder: string | null;
  scan(): Promise<FolderView>;
  wait(after: number | null): Promise<number | null>;
}

export interface WorkspaceTree {
  folder: string | null;
  /** The scan currently on screen, or `null` before the first one lands. */
  view: FolderView | null;
  tree: TreeNode[];
  /** Directories whose children are visible. Folders start fully unfolded. */
  expanded: ReadonlySet<string>;
  loading: boolean;
  error: string;
  toggle(path: string): void;
  refresh(): void;
}

interface CacheEntry {
  view: FolderView | null;
  expanded: Set<string>;
}

/** Survives the panel that reads it, keyed by the bound folder. */
const cache = new Map<string, CacheEntry>();
const CACHE_LIMIT = 16;

function entryFor(key: string): CacheEntry {
  const existing = cache.get(key);
  if (existing) {
    cache.delete(key);
    cache.set(key, existing);
    return existing;
  }
  const created: CacheEntry = { view: null, expanded: new Set() };
  cache.set(key, created);
  if (cache.size > CACHE_LIMIT) cache.delete(cache.keys().next().value!);
  return created;
}

/** Windows answers with `\` separators; the tree works in `/` and keeps the original alongside. */
function normalise(relative: string) {
  return relative.replaceAll("\\", "/").replace(/^\/+/, "");
}

/** Every directory of a scan, so a fresh folder starts fully unfolded. */
function allDirectories(nodes: readonly TreeNode[], into: Set<string>) {
  for (const node of nodes) {
    if (node.kind !== "directory") continue;
    into.add(node.path);
    allDirectories(node.children, into);
  }
  return into;
}

/**
 * Turn a flat scan into a real nested tree. Intermediate directories the scan did not list are
 * created anyway, so a file can never end up orphaned.
 */
export function buildTree(view: FolderView, collator: Intl.Collator): TreeNode[] {
  const root: TreeNode = { path: "", relative: null, name: "", kind: "directory", children: [] };
  const nodes = new Map<string, TreeNode>([["", root]]);
  const ensure = (path: string, kind: TreeNode["kind"], relative: string): TreeNode => {
    const existing = nodes.get(path);
    if (existing) return existing;
    const segments = path.split("/");
    const name = segments.at(-1)!;
    const parentPath = segments.slice(0, -1).join("/");
    const parent = ensure(parentPath, "directory", parentPath);
    const node: TreeNode = { path, relative, name, kind, children: [] };
    parent.children.push(node);
    nodes.set(path, node);
    return node;
  };
  for (const directory of view.directories) ensure(normalise(directory), "directory", directory);
  for (const file of view.files) ensure(normalise(file), "file", file);
  const sort = (node: TreeNode) => {
    node.children.sort((a, b) => {
      if (a.kind !== b.kind) return a.kind === "directory" ? -1 : 1;
      return collator.compare(a.name, b.name);
    });
    for (const child of node.children) sort(child);
  };
  sort(root);
  return root.children;
}

/**
 * Follow one bound folder: scan it, keep watching it, and remember the fold state.
 *
 * `source.scan` and `source.wait` are read through a ref, so a caller may pass fresh closures on
 * every render without restarting the watcher.
 */
export function useWorkspaceTree(source: WorkspaceTreeSource, locale: string): WorkspaceTree {
  const key = source.folder ? pathKey(source.folder) : "";
  const latest = useRef(source);
  latest.current = source;
  const [revision, setRevision] = useState(0);
  const [state, setState] = useState(() => {
    const entry = entryFor(key);
    return { key, view: entry.view, expanded: entry.expanded, tree: null as TreeNode[] | null, treeLocale: "", loading: false, error: "" };
  });
  const currentState = state.key === key ? state : (() => {
    const entry = entryFor(key);
    return { key, view: entry.view, expanded: entry.expanded, tree: null, treeLocale: "", loading: false, error: "" };
  })();

  const collator = useMemo(() => new Intl.Collator(locale, { numeric: true, sensitivity: "base" }), [locale]);
  const tree = useMemo(() => currentState.tree && currentState.treeLocale === locale
    ? currentState.tree
    : currentState.view ? buildTree(currentState.view, collator) : [], [currentState.tree, currentState.treeLocale, currentState.view, collator, locale]);

  useEffect(() => {
    if (state.key === key) return;
    const entry = entryFor(key);
    setState({ key, view: entry.view, expanded: entry.expanded, tree: null, treeLocale: "", loading: false, error: "" });
  }, [key, state.key]);

  useEffect(() => {
    const folder = latest.current.folder;
    if (!folder) return;
    const entry = entryFor(key);
    let current = true;
    const watch = async () => {
      let version = await latest.current.wait(null);
      while (current) {
        const listing = await latest.current.scan();
        if (!current) return;
        // A panel that follows the active editor may be answered with an unbound folder.
        if (listing.root && pathKey(listing.root) === pathKey(folder)) {
          const entry = entryFor(key);
          const first = entry.view === null;
          const builtTree = buildTree(listing, collator);
          entry.view = listing;
          if (first) allDirectories(builtTree, entry.expanded);
          setState({ key, view: listing, expanded: entry.expanded, tree: builtTree, treeLocale: locale, loading: false, error: "" });
        }
        if (version === null) return;
        version = await latest.current.wait(version);
      }
    };
    setState(previous => previous.key === key
      ? { ...previous, loading: entry.view === null, error: "" }
      : { key, view: entry.view, expanded: entry.expanded, tree: null, treeLocale: "", loading: entry.view === null, error: "" });
    void watch().catch(error => {
      if (current) setState(previous => previous.key === key
        ? { ...previous, loading: false, error: errorText(error) }
        : { key, view: entry.view, expanded: entry.expanded, tree: null, treeLocale: "", loading: false, error: errorText(error) });
    });
    return () => { current = false; };
  }, [key, revision, collator, locale]);

  const toggle = useCallback((path: string) => {
    const entry = entryFor(key);
    if (entry.expanded.has(path)) entry.expanded.delete(path);
    else entry.expanded.add(path);
    setState(previous => previous.key === key
      ? { ...previous, expanded: new Set(entry.expanded) }
      : { key, view: entry.view, expanded: new Set(entry.expanded), tree: null, treeLocale: "", loading: false, error: "" });
  }, [key]);

  const refresh = useCallback(() => setRevision(value => value + 1), []);

  return {
    folder: source.folder,
    view: currentState.view,
    tree,
    expanded: currentState.expanded,
    loading: currentState.loading,
    error: currentState.error,
    toggle,
    refresh,
  };
}
