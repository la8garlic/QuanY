import { AlertTriangle, RotateCw, X } from "lucide-react";
import { Component, useEffect, type ErrorInfo, type ReactNode } from "react";
import { errorText, t } from "../i18n";
import { desktop, ipc, listen } from "../ipc";

export function formatErrorDetail(error: unknown, componentStack?: string | null): string {
  const base = error instanceof Error
    ? `${error.name}: ${error.message}${error.stack ? `\n${error.stack}` : ""}`
    : errorText(error);
  return componentStack ? `${base}\n\nComponent stack:${componentStack}` : base;
}

let hooksInstalled = false;

/**
 * Global diagnostic hooks for uncaught JS errors and unhandled promise rejections.
 * Records errors for diagnostics without tearing down the active workspace.
 */
export function installGlobalErrorHooks() {
  if (hooksInstalled) return;
  hooksInstalled = true;

  window.addEventListener("error", event => {
    const detail = event.error != null
      ? formatErrorDetail(event.error)
      : `${event.message || "Script error"} (${event.filename}:${event.lineno}:${event.colno})`;
    console.error("[QuanY window error]", detail);
    void ipc.logWindowError(`window.error: ${detail}`).catch(() => {});
  });

  window.addEventListener("unhandledrejection", event => {
    const detail = formatErrorDetail(event.reason);
    console.error("[QuanY unhandledrejection]", detail);
    void ipc.logWindowError(`unhandledrejection: ${detail}`).catch(() => {});
  });
}

export interface CrashFallbackProps {
  error: unknown;
  componentStack?: string | null;
  reported?: boolean;
}

/**
 * Self-contained recovery shell rendered when a window's React tree or entry chunk fails.
 * Keeps a draggable titlebar and direct force-close/quit paths so the window can never trap the user.
 */
export function CrashFallback({ error, componentStack, reported = false }: CrashFallbackProps) {
  const detail = formatErrorDetail(error, componentStack);

  useEffect(() => {
    // Ensure a window that crashed before its first frame still reveals itself to the user.
    void ipc.windowFirstFrame().catch(() => {});
    if (!reported) {
      void ipc.reportWindowCrash(detail).catch(() => {});
    }
    // Reply immediately if a flush request races with crash teardown so exit/merge never stalls.
    const stopFlush = listen("window-flush-request", request => {
      void ipc.flushDone({ request_id: request.request_id, error: "Window UI crashed" }).catch(() => {});
    });
    return () => {
      void stopFlush.then(unlisten => unlisten(), () => {});
    };
  }, [detail, reported]);

  const closeWindow = () => {
    void ipc.forceCloseWindow().catch(() => desktop.close().catch(() => {}));
  };

  const forceQuit = () => {
    void ipc.requestForceExit().catch(() => ipc.exit().catch(() => {}));
  };

  return (
    <main className="crash-shell" role="alert">
      <header className="crash-titlebar" data-tauri-drag-region>
        <span className="crash-title" data-tauri-drag-region>
          {t("泉涌 · 异常恢复", "QuanY · Recovery")}
        </span>
        <div className="window-controls" role="group" aria-label={t("窗口控制", "Window controls")}>
          <button
            type="button"
            className="window-close"
            title={t("关闭窗口", "Close window")}
            aria-label={t("关闭窗口", "Close window")}
            onClick={closeWindow}
          >
            <X />
          </button>
        </div>
      </header>
      <section className="crash-body">
        <div className="crash-card">
          <div className="crash-head">
            <span className="crash-icon" aria-hidden="true"><AlertTriangle /></span>
            <div>
              <h1>{t("界面遇到意外错误", "The interface encountered an unexpected error")}</h1>
              <p>
                {t(
                  "已同步到本地数据库的编辑内容仍安全保留。您可以重新加载界面，或直接关闭此窗口 / 退出程序。",
                  "Changes already synced to the local database remain safe. You can reload the interface, close this window, or quit the application.",
                )}
              </p>
            </div>
          </div>
          <details className="crash-details">
            <summary>{t("查看错误详情", "Error details")}</summary>
            <pre>{detail}</pre>
          </details>
          <div className="crash-actions">
            <button type="button" className="crash-btn primary" onClick={() => window.location.reload()}>
              <RotateCw />
              {t("重新加载", "Reload")}
            </button>
            <button type="button" className="crash-btn" onClick={closeWindow}>
              {t("关闭窗口", "Close window")}
            </button>
            <button type="button" className="crash-btn danger" onClick={forceQuit}>
              {t("退出程序", "Quit")}
            </button>
          </div>
        </div>
      </section>
    </main>
  );
}

interface ErrorBoundaryProps {
  children: ReactNode;
}

interface ErrorBoundaryState {
  hasError: boolean;
  error: unknown;
  componentStack: string | null;
}

export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  override state: ErrorBoundaryState = {
    hasError: false,
    error: null,
    componentStack: null,
  };

  static getDerivedStateFromError(error: unknown): Partial<ErrorBoundaryState> {
    return { hasError: true, error };
  }

  override componentDidCatch(error: unknown, info: ErrorInfo) {
    const componentStack = info.componentStack ?? null;
    this.setState({ componentStack });
    const detail = formatErrorDetail(error, componentStack);
    console.error("[QuanY ErrorBoundary]", detail);
    void ipc.reportWindowCrash(detail).catch(() => {});
  }

  override render() {
    if (this.state.hasError) {
      return <CrashFallback error={this.state.error} componentStack={this.state.componentStack} reported />;
    }
    return this.props.children;
  }
}
