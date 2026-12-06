/**
 * Appearance & layout: language, interface size, the paper theme and every typographic knob.
 *
 * Fonts are the only slow part — enumerating the machine walks every installed family — so the
 * font list is loaded lazily by the shell and simply rendered here.
 */
import { FolderOpen, RefreshCw } from "lucide-react";
import { useMemo } from "react";
import { FontPicker, type FontGroup } from "../font-picker";
import { interfaceSizeName, t } from "../i18n";
import { ipc, type SystemFont, type ThemeListing } from "../ipc";
import { defaultPrefs, type CaretGuide } from "../preferences";
import { Options, Row, Switch, ThemeGrid, interfaceSizes, type SectionProps } from "./controls";

export interface AppearanceProps extends SectionProps {
  themes: ThemeListing | null;
  setThemes(listing: ThemeListing): void;
  themeNotice: string;
  setThemeNotice(message: string): void;
  fonts: SystemFont[];
  fontsLoading: boolean;
  readFonts(refresh?: boolean): void;
  run(action: () => Promise<unknown>, block?: boolean): void;
}

export function AppearanceSection(props: AppearanceProps) {
  const { prefs, change, busy, themes, setThemes, themeNotice, setThemeNotice, fonts, fontsLoading, readFonts, run } = props;
  const skin = t("纸张主题", "Paper theme"), font = t("正文默认预设", "Default writing preset");
  const fontHelp = t("未指定本机正文字体时使用；点击会切回该预设。", "Used when no installed writing font is chosen; clicking switches back to this preset.");
  const size = t("正文字号", "Text size"), wrap = t("自动换行", "Wrap lines"), width = t("正文宽度", "Text width");
  const typewriter = t("打字机居中滚动", "Typewriter scrolling");
  const mdMode = t("Markdown 默认编辑方式", "Default Markdown editing");
  const caretGuide = t("光标行提示", "Caret line guide");
  const marginOutline = t("纸边大纲刻度", "Paper-edge outline ruler");
  const interfaceSize = t("界面尺寸", "Interface size");
  const leading = t("行距", "Line spacing"), paragraphs = t("视觉段间距", "Paragraph spacing");
  const uiFontLabel = t("界面字体", "Interface font");
  const writingFontLabel = t("正文字体", "Writing font");
  const codeFontLabel = t("代码字体", "Code font");
  const followSystem = t("跟随系统默认", "Follow the system default");
  const followPreset = t("跟随预设", "Follow the preset");
  const smartDefault = t("智能默认", "Smart default");

  const fontGroups = useMemo<FontGroup[]>(() => {
    const sorted = [...fonts].sort((left, right) => left.family.localeCompare(right.family, "zh-Hans-CN"));
    const mono = sorted.filter(font => font.monospace);
    const rest = sorted.filter(font => !font.monospace);
    return [
      { label: t("等宽字体（推荐）", "Monospace (recommended)"), fonts: mono },
      { label: t("其他本机字体", "Other installed fonts"), fonts: rest },
    ];
  }, [fonts, prefs.language]);
  const flatFontGroups = useMemo<FontGroup[]>(() => [{ label: t("本机字体", "Installed fonts"), fonts: fontGroups.flatMap(group => group.fonts) }], [fontGroups, prefs.language]);
  const tight = t("紧凑", "Compact"), loose = t("宽松", "Loose");

  return <>
    <Row label={t("界面语言", "Interface language")}>
      <Options label={t("界面语言", "Interface language")} value={prefs.language}
        choices={[["zh", "简体中文"], ["en", "English"]]} select={value => change("language", value)} />
    </Row>
    <Row label={interfaceSize}><Options label={interfaceSize} value={prefs.ui_scale}
      choices={interfaceSizes.map(value => [value, interfaceSizeName(value)])} select={value => change("ui_scale", value)} /></Row>
    <Row label={skin} help={t("内置主题之外，可把 JSON 主题文件放进主题目录后重新加载。", "Beyond the built-ins, drop JSON theme files into the theme folder and reload.")}>
      <div className="theme-actions">
        <button type="button" className="panel-button" disabled={busy} onClick={() => run(ipc.openThemesDir)}>
          <FolderOpen />{t("打开主题目录", "Open theme folder")}
        </button>
        <button type="button" className="panel-button" disabled={busy} onClick={() => run(async () => {
          const path = await ipc.exportThemeTemplate(prefs.theme);
          setThemeNotice(t("已生成模板：", "Template written to: ") + path);
        })}>{t("导出当前主题模板", "Export current theme as template")}</button>
        <button type="button" className="panel-button" disabled={busy} onClick={() => run(async () => {
          setThemeNotice("");
          setThemes(await ipc.reloadThemes());
        })}><RefreshCw />{t("重新加载", "Reload")}</button>
      </div>
    </Row>
    <div className="settings-block">
      <ThemeGrid themes={themes?.themes ?? []} value={prefs.theme} select={value => change("theme", value)} />
      {themeNotice && <p className="settings-help" role="status">{themeNotice}</p>}
      {themes?.issues.map(issue => <p className="settings-help theme-issue" role="status" key={issue.file}>
        <strong>{issue.file}</strong>{issue.message}
      </p>)}
      {themes && <p className="settings-help">{themes.dir}</p>}
    </div>
    <h3 className="settings-heading">{t("字体", "Fonts")}</h3>
    <Row label={uiFontLabel} help={t("软件界面与按钮、标签栏等全部文字。", "Every label in the app chrome, tabs and buttons.")}>
      <FontPicker label={uiFontLabel} value={prefs.ui_font} fallbackLabel={followSystem}
        groups={flatFontGroups} loading={fontsLoading}
        select={value => change("ui_font", value)} refresh={() => readFonts(true)} />
    </Row>
    <Row label={writingFontLabel} help={t("非空时优先使用该本机字体，否则沿用下方预设。", "When set, this family wins over the preset below.")}>
      <FontPicker label={writingFontLabel} value={prefs.writing_font} fallbackLabel={followPreset}
        groups={flatFontGroups} loading={fontsLoading}
        select={value => change("writing_font", value)} refresh={() => readFonts(true)} />
    </Row>
    <Row label={font} help={fontHelp}><Options label={font} value={prefs.font}
      choices={[["sans", t("无衬线", "Sans")], ["serif", t("宋体", "Serif")], ["mono", t("等宽", "Mono")]]}
      select={value => {
        if (prefs.writing_font) change("writing_font", "");
        change("font", value);
      }} /></Row>
    <Row label={codeFontLabel} help={t("代码块与行内代码；推荐等宽字体。", "Code blocks and inline code; a monospace family is recommended.")}>
      <FontPicker label={codeFontLabel} value={prefs.code_font} fallbackLabel={smartDefault}
        groups={fontGroups} loading={fontsLoading}
        select={value => change("code_font", value)} refresh={() => readFonts(true)} />
    </Row>
    <h3 className="settings-heading">{t("排版与阅读", "Typography & reading")}</h3>
    <Row label={size}><div className="size-control">
      <input type="range" min={12} max={36} step={1} value={prefs.text_size} aria-label={size}
        onChange={event => change("text_size", event.currentTarget.valueAsNumber)} />
      <output>{prefs.text_size} px</output>
      <button type="button" className="panel-button" onClick={() => change("text_size", defaultPrefs.text_size)}>{t("重置", "Reset")}</button>
    </div></Row>
    <Row label={leading}><Options label={leading} value={prefs.leading}
      choices={[[1.6, tight], [1.88, t("标准", "Standard")], [2.15, loose]]} select={value => change("leading", value)} /></Row>
    <Row label={paragraphs}><Options label={paragraphs} value={prefs.paragraph_spacing}
      choices={[["compact", tight], ["comfortable", t("舒适", "Comfortable")], ["loose", loose]]}
      select={value => change("paragraph_spacing", value)} /></Row>
    <Row label={width}><Options label={width} value={prefs.width}
      choices={[["reading", t("阅读宽度", "Reading")], ["full", t("铺满", "Full width")]]} select={value => change("width", value)} /></Row>
    <Row label={mdMode} help={t("所见即所得即时渲染；左右对照左侧为诚实源码、右侧实时预览。Ctrl+E 纯净阅读始终可用。",
      "Live preview renders as you type; split view puts honest source beside a live preview. Ctrl+E stays available in both.")}>
      <Options label={mdMode} value={prefs.md_edit_mode}
        choices={[["live", t("所见即所得", "Live preview")], ["split", t("左右对照", "Split view")]]}
        select={value => change("md_edit_mode", value)} /></Row>
    <Row label={wrap}><Switch label={wrap} checked={prefs.wrap} select={value => change("wrap", value)} /></Row>
    <Row label={typewriter} help={t("光标保持在正文区域中部附近，鼠标滚轮翻看不受影响。", "Keep the caret near the middle of the page. Mouse wheel scrolling stays untouched.")}>
      <Switch label={typewriter} checked={prefs.typewriter} select={value => change("typewriter", value)} /></Row>
    <Row label={caretGuide} help={t("仅标示光标所在的当前视觉折行，双窗对照时失焦窗口保留淡态。", "Marks only the visual wrapped line of the caret; stays faintly visible when unfocused for side-by-side reference.")}>
      <Options<CaretGuide> label={caretGuide} value={prefs.caret_guide}
        choices={[["off", t("关闭", "Off")], ["rule", t("虚线标尺", "Dashed rule")], ["margin", t("两侧刻度", "Margin ticks")], ["line", t("行微光", "Line wash")]]}
        select={value => change("caret_guide", value)} /></Row>
    <Row label={marginOutline} help={t("正文右缘的刻度带，悬停即展开大纲浮卡；Ctrl+B 可随时开关独立大纲窗口。", "The sensing band on the right edge of the text; resting the pointer on it unfolds the outline card. Ctrl+B toggles the standalone outline window at any time.")}>
      <Switch label={marginOutline} checked={prefs.margin_outline} select={value => change("margin_outline", value)} /></Row>
  </>;
}
