// The BLAST extension for VS Code.
//
// - Errors: runs `blast check --json` (the real compiler) and shows its error,
//   with the fix, under the line. While you type, it checks a copy of the
//   folder with your unsaved text, so you see mistakes before you save.
// - Completion: BLAST words, plus the types, cases, functions and names
//   written in the .blast files of the folder.
// - Commands: "BLAST: Run this program" and "BLAST: Check this file".
//
// Plain JavaScript with no dependencies, so there is nothing to build.

const vscode = require("vscode");
const cp = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");

const WORDS = [
  "if", "else", "for each", "in", "print", "set", "to", "add", "remove", "from",
  "return", "stop", "repeat", "times", "try", "if it fails", "if nothing", "fail",
  "check", "is", "is not", "is a", "otherwise", "and", "or", "not", "new", "with",
  "of", "where", "sort by", "take", "skip", "select", "distinct", "find in",
  "first of", "last of", "count of", "any in", "all in", "round of", "list",
  "empty list", "contains", "starts with", "ends with", "has no items", "is empty",
  "is more than", "is less than", "is at least", "is at most", "true", "false",
  "nothing", "optional", "readonly", "type", "choice", "class", "function",
  "input:", "keep:", "returns:", "can fail", "page", "show", "load", "reload",
  "post", "listen to", "when clicked", "when sent", "when typed", "a to z",
  "z to a", "newest first", "oldest first", "highest first", "lowest first",
];
const BUILT_IN_TYPES = ["Number", "Decimal", "Id", "Text", "Boolean", "List of"];

let diagnostics;
let timers = new Map();
let warnedMissing = false;

function activate(context) {
  diagnostics = vscode.languages.createDiagnosticCollection("blast");
  context.subscriptions.push(diagnostics);

  context.subscriptions.push(
    vscode.workspace.onDidOpenTextDocument((doc) => check(doc)),
    vscode.workspace.onDidSaveTextDocument((doc) => check(doc)),
    vscode.workspace.onDidChangeTextDocument((e) => {
      if (!setting("checkOnType")) return;
      const doc = e.document;
      if (doc.languageId !== "blast") return;
      clearTimeout(timers.get(doc.uri.toString()));
      timers.set(doc.uri.toString(), setTimeout(() => check(doc), 400));
    }),
    vscode.languages.registerCompletionItemProvider("blast", { provideCompletionItems: complete }, " "),
    vscode.commands.registerCommand("blast.check", () => {
      const doc = vscode.window.activeTextEditor?.document;
      if (doc) check(doc, true);
    }),
    vscode.commands.registerCommand("blast.run", runProgram),
  );
  vscode.workspace.textDocuments.forEach((doc) => check(doc));
}

function setting(name) {
  return vscode.workspace.getConfiguration("blast").get(name);
}

/// The `blast` command: the setting, or where `cargo install` puts it when
/// VS Code's PATH does not have that folder (yet).
function blastCommand() {
  const configured = setting("path");
  if (configured !== "blast") return configured;
  const exe = process.platform === "win32" ? "blast.exe" : "blast";
  const cargo = path.join(process.env.CARGO_HOME || path.join(os.homedir(), ".cargo"), "bin", exe);
  return fs.existsSync(cargo) ? cargo : "blast";
}

// ---------------------------------------------------------------- errors

/// Checks the program `doc` belongs to, and shows the error (if any).
function check(doc, tellWhenFine = false) {
  if (doc.languageId !== "blast" || doc.uri.scheme !== "file") return;
  const dir = path.dirname(doc.uri.fsPath);
  // A copy of the folder, with the unsaved text of open files.
  const copy = fs.mkdtempSync(path.join(os.tmpdir(), "blast-check-"));
  try {
    for (const name of blastFiles(dir).concat(["Blast.toml"])) {
      const from = path.join(dir, name);
      if (!fs.existsSync(from)) continue;
      if (name.endsWith(".blast")) {
        const open = vscode.workspace.textDocuments.find((d) => d.uri.fsPath === from);
        fs.writeFileSync(path.join(copy, name), open ? open.getText() : fs.readFileSync(from));
      } else if (name === "Blast.toml") {
        fs.copyFileSync(from, path.join(copy, name));
      }
    }
  } catch (e) {
    fs.rmSync(copy, { recursive: true, force: true });
    log(`Could not copy ${dir} to check it: ${e.message}`);
    return;
  }
  const file = path.join(copy, path.basename(doc.uri.fsPath));
  cp.execFile(blastCommand(), ["check", "--json", file], { timeout: 15000 }, (err, stdout) => {
    fs.rmSync(copy, { recursive: true, force: true });
    if (err && err.code === "ENOENT") {
      if (!warnedMissing) {
        warnedMissing = true;
        vscode.window.showWarningMessage(
          "BLAST: the `blast` command was not found. Run `cargo install --path blast-cli` in the BLAST repo, or set `blast.path`.",
        );
      }
      return;
    }
    let result;
    try {
      result = JSON.parse(stdout.trim().split("\n").pop());
    } catch {
      log(`\`blast check --json\` gave no JSON (an old \`blast\`? run \`cargo install --path blast-cli\`): ${stdout}${err ? err.message : ""}`);
      return;
    }
    // Clear every .blast file of this folder, then mark the one with the error.
    for (const [uri] of collectionEntries()) {
      if (path.dirname(uri.fsPath) === dir) diagnostics.delete(uri);
    }
    if (result.ok) {
      if (tellWhenFine) vscode.window.showInformationMessage("BLAST: no problems found.");
      return;
    }
    const target = vscode.Uri.file(path.join(dir, result.file || path.basename(doc.uri.fsPath)));
    const line = Math.max(0, result.line - 1);
    const col = Math.max(0, result.col - 1);
    const range = new vscode.Range(line, col, line, col + Math.max(1, result.len));
    const message = result.help ? `${result.message}\nhelp: ${result.help}` : result.message;
    const d = new vscode.Diagnostic(range, message, vscode.DiagnosticSeverity.Error);
    d.source = "blast";
    diagnostics.set(target, [d]);
  });
}

/// The names of the .blast files in `dir` (not the generated `.blast` folder).
function blastFiles(dir) {
  return fs
    .readdirSync(dir, { withFileTypes: true })
    .filter((e) => e.isFile() && e.name.endsWith(".blast"))
    .map((e) => e.name);
}

let output;
function log(line) {
  output = output || vscode.window.createOutputChannel("BLAST");
  output.appendLine(line);
}

function collectionEntries() {
  const out = [];
  diagnostics.forEach((uri, list) => out.push([uri, list]));
  return out;
}

// ---------------------------------------------------------------- completion

/// BLAST words, plus what the files of this folder describe.
function complete(doc) {
  const items = [];
  const seen = new Set();
  const add = (label, kind, detail) => {
    if (seen.has(label)) return;
    seen.add(label);
    const item = new vscode.CompletionItem(label, kind);
    if (detail) item.detail = detail;
    items.push(item);
  };
  for (const w of WORDS) add(w, vscode.CompletionItemKind.Keyword);
  for (const t of BUILT_IN_TYPES) add(t, vscode.CompletionItemKind.TypeParameter, "built-in type");

  for (const text of folderTexts(doc)) {
    const lines = text.split(/\r?\n/);
    let choice = null;
    for (const line of lines) {
      let m;
      if ((m = /^(type|class)\s+([A-Z]\w*)/.exec(line))) {
        add(m[2], vscode.CompletionItemKind.Class, m[1]);
        choice = null;
      } else if ((m = /^choice\s+([A-Z]\w*)/.exec(line))) {
        add(m[1], vscode.CompletionItemKind.Enum, "choice");
        choice = m[1];
      } else if (choice && (m = /^ {4}([A-Z]\w*)\s*$/.exec(line))) {
        add(m[1], vscode.CompletionItemKind.EnumMember, `case of ${choice}`);
      } else if ((m = /^function\s+([a-z_]\w*)/.exec(line))) {
        add(m[1], vscode.CompletionItemKind.Function, "function");
        choice = null;
      } else if (/^\S/.test(line)) {
        choice = null;
      }
      // `type Pair of Left and Right`: the names that stand for any type.
      m = /^(?:type|choice|class|function)\s+\w+\s+of\s+([A-Z]\w*(?:\s+and\s+[A-Z]\w*)*)/.exec(line);
      for (const p of m ? m[1].split(/\s+and\s+/) : []) {
        add(p, vscode.CompletionItemKind.TypeParameter, "any type");
      }
      // `Text name`, `List of Channel channels`: a name with its type.
      // Texts and comments are left out: "You chose" is not a name.
      const code = line.replace(/"[^"]*"?/g, '""').replace(/\/\/.*$/, "");
      const named = /\b([A-Z]\w*)\s+([a-z_]\w*)\b/g;
      while ((m = named.exec(code))) {
        if (!WORDS.includes(m[2])) add(m[2], vscode.CompletionItemKind.Variable, m[1]);
      }
    }
  }
  return items;
}

function folderTexts(doc) {
  const texts = [doc.getText()];
  if (doc.uri.scheme !== "file") return texts;
  const dir = path.dirname(doc.uri.fsPath);
  try {
    for (const name of blastFiles(dir)) {
      const full = path.join(dir, name);
      if (full === doc.uri.fsPath) continue;
      const open = vscode.workspace.textDocuments.find((d) => d.uri.fsPath === full);
      texts.push(open ? open.getText() : fs.readFileSync(full, "utf8"));
    }
  } catch {
    // A folder we cannot read: complete from this file only.
  }
  return texts;
}

// ---------------------------------------------------------------- run

async function runProgram() {
  const doc = vscode.window.activeTextEditor?.document;
  if (!doc || doc.languageId !== "blast") {
    vscode.window.showWarningMessage("BLAST: open a .blast file first.");
    return;
  }
  await doc.save();
  const terminal =
    vscode.window.terminals.find((t) => t.name === "BLAST") ||
    vscode.window.createTerminal("BLAST");
  terminal.show();
  const blast = blastCommand();
  // A path with spaces needs PowerShell's `&`; the plain command works in every shell.
  const command = /\s/.test(blast) ? `& "${blast}"` : blast;
  terminal.sendText(`${command} run "${doc.uri.fsPath}"`);
}

function deactivate() {}

module.exports = { activate, deactivate };
