// Makes themes/blast-dark.json from the BLAST design tokens (blast/assets/blast.css).
// Run: node themes/make.js themes/blast-dark.json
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
  spark: hex(0.9, 0.19, 104), fire: hex(0.7, 0.19, 29), volt: hex(0.74, 0.14, 266),
  good: hex(0.76, 0.15, 152), violet: hex(0.74, 0.15, 305), cyan: hex(0.8, 0.1, 215),
  amber: hex(0.82, 0.14, 75), pink: hex(0.76, 0.15, 355), teal: hex(0.78, 0.1, 185), peach: hex(0.83, 0.09, 50),
};
const rule = (scope, foreground, fontStyle) => ({ scope, settings: fontStyle ? { foreground, fontStyle } : { foreground } });
const theme = {
  $schema: "vscode://schemas/color-theme",
  name: "BLAST Dark",
  type: "dark",
  semanticHighlighting: true,
  colors: {
    "editor.background": c.paper, "editor.foreground": c.ink,
    "editorLineNumber.foreground": c.ink3, "editorLineNumber.activeForeground": c.spark,
    "editor.lineHighlightBackground": c.surface, "editor.selectionBackground": c.select,
    "editorCursor.foreground": c.spark, "editorIndentGuide.background1": c.line,
    "editorIndentGuide.activeBackground1": c.ink3, "editorWhitespace.foreground": c.line,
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
    rule(["string", "string.quoted"], c.good),
    rule(["punctuation.section.interpolation", "punctuation.definition.template-expression"], c.spark),
    rule(["meta.embedded.expression", "meta.interpolation"], c.ink),
    rule(["constant.numeric"], c.amber),
    rule(["constant.language"], c.pink),
    rule(["keyword.declaration", "storage.type", "keyword.declaration.function"], c.spark, "bold"),
    rule(["entity.name.function"], c.cyan, "bold"),
    rule(["entity.name.type", "support.type", "entity.name.class"], c.volt),
    rule(["support.type.builtin"], c.teal),
    rule(["keyword.control"], c.violet),
    rule(["keyword.control.handler", "keyword.control.handler.blast"], c.fire, "italic"),
    rule(["keyword.operator.word", "keyword.operator"], c.ink2),
    rule(["keyword.other", "keyword"], c.cyan),
    rule(["keyword.other.label"], c.teal, "italic"),
    rule(["storage.modifier"], c.pink, "italic"),
    rule(["variable", "meta.definition.variable"], c.ink),
    rule(["variable.other.property"], c.peach, "italic"),
    rule(["invalid"], c.fire),
  ],
};
require("fs").writeFileSync(process.argv[2], JSON.stringify(theme, null, 2) + "\n");
console.log(JSON.stringify(c));
