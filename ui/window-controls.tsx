
import { Copy, Minus, Square, X } from "lucide-react";
import { useEffect, useState } from "react";
import { t } from "./i18n";
import { desktop } from "./ipc";

export function WindowControls({ close, report }: { close: () => void; report: (error: unknown) => void }) {
  const [maximized, setMaximized] = useState(false);
  useEffect(() => {
    let active = true;
    const refresh = async () => {
      try {
        const value = await desktop.isMaximized();
        if (active) setMaximized(value);
      } catch (error) { if (active) report(error); }
    };
    const listening = desktop.listen("tauri://resize", () => void refresh());
    void listening.then(refresh).catch(report);
    return () => {
      active = false;
      void listening.then(unlisten => unlisten(), () => {});
    };
  }, [report]);

  const maximizeLabel = maximized ? t("还原", "Restore") : t("最大化", "Maximize");
  return (
    <div className="window-controls" role="group" aria-label={t("窗口控制", "Window controls")}>
      <button type="button" title={t("最小化", "Minimize")} aria-label={t("最小化", "Minimize")} onClick={() => void desktop.minimize().catch(report)}>
        <Minus />
      </button>
      <button type="button" title={maximizeLabel} aria-label={maximizeLabel} onClick={() => void desktop.toggleMaximize().catch(report)}>
        {maximized ? <Copy /> : <Square />}
      </button>
      <button type="button" className="window-close" title={t("关闭窗口", "Close window")} aria-label={t("关闭窗口", "Close window")} onClick={close}>
        <X />
      </button>
    </div>
  );
}
