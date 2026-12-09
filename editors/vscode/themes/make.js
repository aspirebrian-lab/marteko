// Makes themes/marteko-dark.json from the Marteko design tokens (marteko/assets/marteko.css).
// Run: node themes/make.js themes/marteko-dark.json
function hex(L, C, h) {
  const a = C * Math.cos(h * Math.PI / 180), b = C * Math.sin(h * Math.PI / 180);
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.2914855480 * b) ** 3;
  const lin = [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s];
  return "#" + lin.map(x => { x = Math.min(1, Math.max(0, x)); const v = x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055; return Math.round(v * 255).toString(16).padStart(2, "0"); }).join("");
}
const c = {
  paper: hex(0.17, 0.012, 265), surface: hex(0.21, 0.014, 265), sunken: hex(0.145, 0.012, 265),
  line: hex(0.3, 0.014, 265), select: hex(0.32, 0.05, 266),
  ink: hex(0.965, 0.006, 96), ink2: hex(0.78, 0.012, 265), ink3: hex(0.62, 0.014, 265),
  // The six syntax hues: checked with the dataviz palette validator (dark
  // surface, all pairs): normal-vision ΔE >= 16, contrast >= 3:1. The closest
  // pair under colour blindness (violet / volt, ΔE 6.4) is split by weight:
  // control words are bold, types are not.
  spark: hex(0.92, 0.19, 104), fire: hex(0.70, 0.21, 38), volt: hex(0.66, 0.17, 255),
  good: hex(0.82, 0.18, 145), violet: hex(0.60, 0.23, 302), pink: hex(0.86, 0.13, 350),
  // Only for warnings in the editor chrome, not for code.
  amber: hex(0.82, 0.14, 75),
};
const rule = (scope, foreground, fontStyle) => ({ scope, settings: fontStyle ? { foreground, fontStyle } : { foreground } });
const indentGuideHues = [250, 295, 175];
const theme = {
  $schema: "vscode://schemas/color-theme",
  name: "Marteko Dark",
  type: "dark",
  semanticHighlighting: true,
  colors: {
    "editor.background": c.paper, "editor.foreground": c.ink,
    "editorLineNumber.foreground": c.ink3, "editorLineNumber.activeForeground": c.spark,
    "editor.lineHighlightBackground": c.surface, "editor.selectionBackground": c.select,
    "editorCursor.foreground": c.spark,
    "editorWhitespace.foreground": c.line,
    "editorError.foreground": c.fire, "editorWarning.foreground": c.amber,
    "editorBracketMatch.border": c.spark,
    "sideBar.background": c.sunken, "sideBar.foreground": c.ink2, "sideBarSectionHeader.background": c.sunken,
    "activityBar.background": c.sunken, "activityBar.foreground": c.spark, "activityBarBadge.background": c.spark, "activityBarBadge.foreground": "#1d2008",
    "titleBar.activeBackground": c.sunken, "titleBar.activeForeground": c.ink2,
    "statusBar.background": c.sunken, "statusBar.foreground": c.ink2, "statusBarItem.remoteBackground": c.spark, "statusBarItem.remoteForeground": "#1d2008",
    "tab.activeBackground": c.paper, "tab.inactiveBackground": c.sunken, "tab.activeBorderTop": c.spark, "tab.activeForeground": c.ink, "tab.inactiveForeground": c.ink3,
    "editorGroupHeader.tabsBackground": c.sunken, "panel.background": c.sunken, "panel.border": c.line,
    "terminal.background": c.sunken, "terminal.foreground": c.ink,
    "input.background": c.surface, "dropdown.background": c.surface, "focusBorder": c.volt,
    "list.activeSelectionBackground": c.select, "list.hoverBackground": c.surface, "list.highlightForeground": c.spark,
    "editorSuggestWidget.background": c.surface, "editorSuggestWidget.highlightForeground": c.spark, "editorSuggestWidget.selectedBackground": c.select,
    "button.background": c.spark, "button.foreground": "#1d2008", "badge.background": c.volt,
    "scrollbarSlider.background": c.line + "99",
  },
  tokenColors: [
    rule(["comment", "punctuation.definition.comment"], c.ink3, "italic"),
    // Values written in the code: texts, numbers, true, false, nothing.
    rule(["string", "string.quoted", "constant.numeric", "constant.language"], c.good),
    rule(["punctuation.section.interpolation", "punctuation.definition.template-expression"], c.spark),
    rule(["meta.embedded.expression", "meta.interpolation"], c.ink),
    // What a file declares: type, choice, function and their labels.
    rule(["keyword.declaration", "storage.type", "keyword.declaration.function", "entity.name.function"], c.spark, "bold"),
    rule(["keyword.other.label"], c.spark, "italic"),
    rule(["entity.name.type", "support.type", "entity.name.class", "support.type.builtin"], c.volt),
    rule(["keyword.control"], c.violet, "bold"),
    // Leaving a block and handling what went wrong.
    rule(["keyword.control.handler"], c.fire, "italic"),
    // The connecting words stay quiet, so names and values stand out.
    rule(["keyword.operator.word", "keyword.operator", "keyword.other", "keyword"], c.ink2),
    rule(["storage.modifier"], c.ink2, "italic"),
    rule(["variable", "meta.definition.variable"], c.ink),
    rule(["variable.other.property"], c.pink, "italic"),
    rule(["invalid"], c.fire),
  ],
};
for (const [index, hue] of indentGuideHues.entries()) {
  const level = index + 1;
  theme.colors[`editorIndentGuide.background${level}`] = hex(0.47, 0.045, hue);
  theme.colors[`editorIndentGuide.activeBackground${level}`] = hex(0.73, 0.055, hue);
}
require("fs").writeFileSync(process.argv[2], JSON.stringify(theme, null, 2) + "\n");
console.log(JSON.stringify(c));
