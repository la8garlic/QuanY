import type { DocId } from "../ipc";
import { assetDocument, ipc } from "../ipc";

const CACHE_LIMIT = 200;
const cache = new Map<string, string | null>();

function decodePath(src: string) {
  try { return decodeURIComponent(src).replace(/^\.\//, ""); }
  catch { return src.replace(/^\.\//, ""); }
}

function remember(key: string, value: string | null) {
  cache.delete(key);
  cache.set(key, value);
  if (cache.size > CACHE_LIMIT) cache.delete(cache.keys().next().value!);
}

export function invalidateImageSources(docId: DocId) {
  const prefix = docId + "\0";
  for (const key of cache.keys()) if (key.startsWith(prefix)) cache.delete(key);
}

export async function imageSource(docId: DocId | null, src: string): Promise<string | null> {
  if (/^data:/i.test(src)) return /^data:image\/(?:png|jpeg|webp|gif);base64,[a-z\d+/]+=*$/i.test(src) ? src : null;
  if (/^(?:https?:|blob:|#)/i.test(src) || src.startsWith("//")) return src;
  const id = docId ?? assetDocument();
  if (id === null || !src.trim()) return null;
  const key = id + "\0" + src;
  if (cache.has(key)) {
    const value = cache.get(key)!;
    cache.delete(key);
    cache.set(key, value);
    return value;
  }
  const resolved = await ipc.readDocumentAsset(id, decodePath(src)).catch(() => null);
  remember(key, resolved);
  return resolved;
}
