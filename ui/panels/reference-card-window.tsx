/**
 * A reference card: the read-only note a reader tears out of a selection.
 *
 * It is deliberately the smallest window in the application — a source line, the excerpt, and
 * three buttons — because it exists to stay on top of the manuscript while the author keeps
 * writing. The excerpt itself never reaches this page through the URL or the session: the host
 * hands it over on the first frame, and closing the window is what releases it.
 */
import { Check, Copy } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { fileName, stripExtension } from "../formats";
import { errorText, t } from "../i18n";
import { desktop, ipc, type ReferenceCard } from "../ipc";
import { AuxShell, AuxTitlebar, useAuxChrome } from "./chrome";

/** The card id the host put in the hash query (`#ref-card?id=ref-card-1`). */
function cardIdFromHash() {
  const hash = window.location.hash;
  const query = hash.indexOf("?") < 0 ? "" : hash.slice(hash.indexOf("?") + 1);
  return new URLSearchParams(query).get("id") ?? desktop.label;
}

export function ReferenceCardWindow() {
  // Themes, preferences and the first-frame handshake; a card has no session of its own.
  useAuxChrome();
  const [card, setCard] = useState<ReferenceCard | null>(null);
  const [failure, setFailure] = useState("");
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let live = true;
    void ipc.getReferenceCard(cardIdFromHash())
      .then(next => { if (live) setCard(next); })
      .catch(error => { if (live) setFailure(errorText(error)); });
    return () => { live = false; };
  }, []);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1400);
    return () => clearTimeout(timer);
  }, [copied]);

  const copy = useCallback(() => {
    if (!card) return;
    void navigator.clipboard.writeText(card.excerpt)
      .then(() => setCopied(true))
      .catch(error => setFailure(errorText(error)));
  }, [card]);

  const close = useCallback(() => {
    void ipc.closeAuxWindow(desktop.label).catch(error => setFailure(errorText(error)));
  }, []);

  const source = card ? stripExtension(fileName(card.source_doc)) : t("参考卡", "Note");
  const title = card ? `${source} · L${card.line}` : t("正在读取…", "Loading…");

  return (
    <AuxShell>
      <AuxTitlebar title={title} close={close}>
        <button type="button" className="icon-button" title={copied ? t("已复制", "Copied") : t("复制摘录", "Copy the excerpt")}
          aria-label={copied ? t("已复制", "Copied") : t("复制摘录", "Copy the excerpt")}
          disabled={!card} onClick={copy}>{copied ? <Check /> : <Copy />}</button>
      </AuxTitlebar>
      <div className="aux-body card-body">
        {card ? <p className="card-excerpt">{card.excerpt}</p>
          : !failure && <p className="card-empty">{t("正在读取…", "Loading…")}</p>}
        {failure && <p className="aux-error" role="alert">{failure}</p>}
      </div>
    </AuxShell>
  );
}
