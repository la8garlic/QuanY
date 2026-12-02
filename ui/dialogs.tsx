import { locale, setLanguage, t, type Language } from "./i18n";
import { Check, Folder, Keyboard, Minus, Paintbrush, Plus, X } from "lucide-react";
import { runtimeInfo, standby, updater, type RuntimeInfo, type UpdateCheck } from "./ipc";
import { useEffect, useRef, useState } from "react";
const sections = [
  ["system", "待命与快捷键", Keyboard],
  ["files", "文件与保存", Folder],
  ["writing", "写作外观", Paintbrush],
] as const;
const edition = { dev: "开发版", portable: "便携版", installed: "安装版", workspace: "独立稿本" } as const;
type ChoiceProps = {
  name: "theme" | "leading" | "width";
  label: string;
  initial: string;
  options: [string, string][];
};

function WritingChoice({ name, label, initial, options }: ChoiceProps) {
  return (
    <fieldset className={name === "theme" ? "paper-field" : "choice-field"}>
      <legend>{label}</legend>
      <div className={name === "theme" ? "paper-choices" : "segments"}>
        {options.map(([value, text]) => (
          <label key={value}>
            <input type="radio" name={name} value={value} defaultChecked={initial === value} />
            {name === "theme" && <span className="paper-sample" data-paper={value} aria-hidden="true"><i /></span>}
            <span>{text}</span>
            {name === "theme" && <Check className="choice-check" aria-hidden="true" />}
          </label>
        ))}
      </div>
    </fieldset>
  );
}

function FontSizeControl({ heading = false }: { heading?: boolean }) {
  const prefix = heading ? "title-" : "";
  const label = t(heading ? "标题字号" : "正文字号");
  return <div className="setting">
    <span>{label}</span>
    <div className="stepper" role="group" aria-label={label}>
      <button id={prefix + "smaller"} aria-label={t(heading ? "减小标题字号" : "减小正文字号")}><Minus aria-hidden="true" /></button>
      <output id={prefix + "size"} aria-label={label}></output>
      <button id={prefix + "larger"} aria-label={t(heading ? "增大标题字号" : "增大正文字号")}><Plus aria-hidden="true" /></button>
    </div>
  </div>;
}

function Settings() {
  const licenses = useRef<HTMLDialogElement>(null);
  const [notices, setNotices] = useState("");
  const [switching, setSwitching] = useState(false);
  const [languageError, setLanguageError] = useState("");
  const [associationError, setAssociationError] = useState("");
  const [page, setPage] = useState<string>("system");
  const [runtime, setRuntime] = useState<RuntimeInfo | null>(null);
  const [runtimeError, setRuntimeError] = useState("");
  const [updateResult, setUpdateResult] = useState<UpdateCheck | null>(null);
  const [updateBusy, setUpdateBusy] = useState<"idle" | "checking" | "downloading" | "installing">("idle");
  const [updateError, setUpdateError] = useState("");
  useEffect(() => {
    void runtimeInfo().then(setRuntime).catch(error => setRuntimeError(String(error)));
  }, []);
  async function checkUpdates() {
    setUpdateBusy("checking");
    setUpdateError("");
    try {
      setUpdateResult(await updater.check());
    } catch (error) {
      setUpdateResult(null);
      setUpdateError(String(error));
    } finally {
      setUpdateBusy("idle");
    }
  }
  async function applyUpdate() {
    setUpdateBusy("downloading");
    setUpdateError("");
    try {
      await updater.download();
      setUpdateBusy("installing");
      const { installPreparedUpdate } = await import("./editor");
      const saved = await installPreparedUpdate(() => updater.install());
      if (!saved) setUpdateError(t("稿件尚未保存，已取消安装更新。"));
    } catch (error) {
      setUpdateError(String(error));
    } finally {
      setUpdateBusy("idle");
    }
  }
  const capabilities = runtime?.capabilities;
  const updateStatusText =
    updateBusy === "checking" ? t("正在检查更新…")
    : updateBusy === "downloading" ? t("正在下载并校验签名…")
    : updateBusy === "installing" ? t("正在保存稿件并启动安装…")
    : updateResult?.status === "up-to-date" ? t("当前已是最新版本（v{version}）。").replace("{version}", updateResult.version)
    : updateResult?.status === "available"
      ? t(capabilities?.in_app_update ? "发现新版本 v{version}。" : "发现新版本 v{version}。请前往发行页下载更新。").replace("{version}", updateResult.version)
    : t("仅在点击检查时访问 GitHub Releases 获取新版本。");
  return (
    <><dialog id="panel" aria-labelledby="settings-title">
      <header>
        <h2 id="settings-title">{t("设置")}</h2>
        <form method="dialog">
          <button className="control-close" aria-label={t("关闭设置")} title={t("关闭设置")}>
            <X aria-hidden="true" />
          </button>
        </form>
      </header>
      <div className="settings-tabs" role="group" aria-label={t("设置分类")}>
        {sections.map(([key, label, Icon]) => (
          <button key={key} data-page={key} aria-pressed={page === key} onClick={() => setPage(key)}>
            <Icon aria-hidden="true" />
            {t(label)}
          </button>
        ))}
      </div>
      <section data-settings="system" hidden={page !== "system"}>
        <label className="setting">
          {t("界面语言")}
          <select id="language" value={locale} disabled={switching} onChange={async event => {
            const next = event.target.value as Language;
            setSwitching(true);
            try {
              await standby.setLanguage(next === "en");
              setLanguage(next);
              setLanguageError("");
            } catch (error) { setLanguageError(String(error)); }
            finally { setSwitching(false); }
          }}>
            <option value="zh-CN" lang="zh-CN">简体中文</option>
            <option value="en" lang="en">English</option>
          </select>
        </label>
        {languageError && <p role="alert">{languageError}</p>}
        <h3>{t("随时待命")}</h3>
        <label className="setting">
          {t("关闭窗口后保留在托盘")}
          <input id="resident" type="checkbox" role="switch" />
        </label>
        <label className="setting">
          {t("登录 Windows 后在托盘启动")}
          <input id="autostart" type="checkbox" role="switch" disabled={!capabilities?.autostart}
            aria-describedby={capabilities?.autostart === false ? "autostart-edition" : undefined} />
        </label>
        {capabilities?.autostart === false && <p id="autostart-edition">{t("仅安装版支持登录启动。")}</p>}
        <div className="setting">
          <span>{t("全局打开主窗口")}</span>
          <button id="main-key" className="keycap"></button>
        </div>
        <div className="setting">
          <span>{t("全局唤出速记窗")}</span>
          <button id="summon-key" className="keycap"></button>
        </div>
        <p id="standby-info" role="status"></p>
        <details id="key-list">
          <summary>{t("编辑器快捷键")}</summary>
          <div id="bindings"></div>
          <button id="reset-keys">{t("恢复编辑器默认键位")}</button>
        </details>
        <h3>{t("软件更新")}</h3>
        <div className="setting">
          <span>{runtime ? `v${runtime.version} · ${t(edition[runtime.mode])}` : t("软件更新")}</span>
          <button id="check-update" disabled={!runtime || updateBusy !== "idle"} onClick={() => void checkUpdates()}>
            {t("检查更新")}
          </button>
        </div>
        {runtime && <p style={{ overflowWrap: "anywhere" }}>{t("数据目录")}{" "}<bdi dir="auto">{runtime.data_dir}</bdi></p>}
        {runtimeError && <p role="alert">{runtimeError}</p>}
        <p className="update-status" role="status">{updateStatusText}</p>
        {updateResult?.status === "available" && updateResult.notes && (
          <pre className="update-notes">{updateResult.notes}</pre>
        )}
        {updateResult?.status === "available" && (
          <div className="update-actions">
            {capabilities?.in_app_update ? (
              <button className="control-primary" disabled={updateBusy !== "idle"} onClick={() => void applyUpdate()}>
                {t("下载并更新")}
              </button>
            ) : (
              <button
                className="control-primary"
                disabled={updateBusy !== "idle"}
                onClick={() => void updater.openReleases().catch(error => setUpdateError(String(error)))}
              >
                {t("打开发行页")}
              </button>
            )}
          </div>
        )}
        {updateError && <p role="alert">{updateError}</p>}
        <button id="show-licenses" onClick={async () => {
          if (!notices) {
            const response = await fetch("./licenses.txt");
            if (!response.ok) throw new Error("licenses.txt: " + response.status);
            setNotices(await response.text());
          }
          licenses.current!.showModal();
        }}>{t("许可证与第三方声明")}</button>
      </section>
      <section data-settings="files" hidden={page !== "files"}>
        <h3>{t("文件与保存")}</h3>
        <div className="setting">
          <span>{t("TXT 默认打开方式")}</span>
          <button disabled={!capabilities?.file_association}
            aria-describedby={capabilities?.file_association === false ? "association-edition" : undefined}
            onClick={async () => {
            setAssociationError("");
            try { await standby.openDefaultApps(); }
            catch (error) { setAssociationError(String(error)); }
          }}>{t("在 Windows 中设置…")}</button>
        </div>
        {capabilities?.file_association === false && <p id="association-edition">{t("仅安装版支持设置 TXT 默认打开方式。")}</p>}
        {associationError && <p role="alert">{associationError}</p>}
        <label htmlFor="folder">{t("新稿默认保存目录")}</label>
        <div className="folder-row">
          <input id="folder" spellCheck={false} />
          <button id="browse">{t("浏览…")}</button>
          <button className="control-primary" id="apply-folder">
            {t("应用")}
          </button>
        </div>
        <p id="folder-info" role="status"></p>
        <label className="setting">
          {t("停笔后自动保存")}
          <select id="delay">
            <option value="650">{t("0.65 秒")}</option>
            <option value="2000">{t("2 秒")}</option>
            <option value="5000">{t("5 秒")}</option>
          </select>
        </label>
      </section>
      <section data-settings="writing" hidden={page !== "writing"}>
        <WritingChoice name="theme" label={t("纸张")} initial="paper" options={[["paper", t("米白")], ["night", t("夜色")]]} />
        <div className="settings-grid">
          <label className="setting">
            {t("字体")}
            <select id="font">
              <option value="serif">{t("宋体")}</option>
              <option value="sans">{t("微软雅黑")}</option>
              <option value="mono">{t("等宽")}</option>
            </select>
          </label>
          <WritingChoice name="leading" label={t("行距")} initial="1.75" options={[["1.5", t("紧凑")], ["1.75", t("标准")], ["1.95", t("宽松")]]} />
          <FontSizeControl />
          <FontSizeControl heading />
          <WritingChoice name="width" label={t("正文宽度")} initial="reading" options={[["reading", t("阅读宽度")], ["full", t("铺满窗口")]]} />
          <label className="setting wrap-row">
            {t("自动换行")}
            <input id="wrap" type="checkbox" role="switch" />
          </label>
        </div>
        <div className="writing-preview" role="group" aria-label={t("排版预览")}>
          <strong id="preview-title"></strong>
          <p id="preview-body"></p>
        </div>
      </section>
    </dialog>
    <dialog ref={licenses} id="licenses" aria-labelledby="licenses-title">
      <header><h2 id="licenses-title">{t("许可证与第三方声明")}</h2>
        <form method="dialog"><button className="control-close" aria-label={t("关闭")}><X /></button></form>
      </header>
      <textarea readOnly aria-labelledby="licenses-title" value={notices} />
    </dialog></>
  );
}
export function Dialogs() {
  return (
    <>
      <dialog id="line-dialog" aria-labelledby="line-heading">
        <h2 id="line-heading">{t("转到行…")}</h2>
        <form id="line-form" method="dialog">
          <label>{t("行号")}
            <input id="line-number" type="number" min="1" step="1" required aria-describedby="line-range" />
          </label>
          <p id="line-range"></p>
          <div className="dialog-actions">
            <button type="button" onClick={() => document.querySelector<HTMLDialogElement>("#line-dialog")!.close()}>{t("取消")}</button>
            <button className="control-primary">{t("跳转")}</button>
          </div>
        </form>
      </dialog>
      <dialog id="history" className="work-dialog">
        <header>
          <h2>{t("版本历史")}</h2>
          <button className="control-close" id="history-close" aria-label={t("关闭历史")}>
            <X aria-hidden="true" />
          </button>
        </header>
        <div className="history-tools">
          <select id="version-list" aria-label={t("选择历史版本")}></select>
          <button id="checkpoint">{t("保存当前版本")}</button>
        </div>
        <p id="version-state" role="status"></p>
        <div id="changes" aria-label={t("历史版与当前稿的逐行差异")}></div>
        <form method="dialog">
          <button id="restore" type="button">
            {t("恢复此版")}
          </button>
        </form>
      </dialog>
      <dialog id="memo-list" className="work-dialog">
        <header>
          <h2>{t("独立便笺")}</h2>
          <form method="dialog">
            <button className="control-close" aria-label={t("关闭便笺列表")}>
              <X aria-hidden="true" />
            </button>
          </form>
        </header>
        <div id="memo-items"></div>
        <button id="create-memo">{t("＋ 新建置顶便笺")}</button>
      </dialog>
      <dialog id="confirm" aria-labelledby="confirm-heading" aria-describedby="confirm-text confirm-path">
        <h2 id="confirm-heading"></h2>
        <p id="confirm-text"></p>
        <p id="confirm-path" dir="auto"></p>
        <label id="confirm-proof" hidden>
          <span>{t("输入“删除”以确认")}</span>
          <input id="confirm-word" autoComplete="off" spellCheck={false} />
        </label>
        <form method="dialog">
          <button value="cancel" autoFocus>
            {t("取消")}
          </button>
          <button id="confirm-accept" value="accept"></button>
        </form>
      </dialog>
      <Settings />
    </>
  );
}
