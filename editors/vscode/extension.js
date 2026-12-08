// The BLAST extension for VS Code.
//
// - Errors, hover and go to definition: `blast lsp`, the language server in
//   the `blast` command. It is the real compiler, and it sees your unsaved text.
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
  "if", "else", "for each", "in", "print", "set", "to", "add", "remove", "update", "log", "log warning", "log error", "log in", "log out", "from",
  "return", "stop", "repeat", "times", "try", "at the same time", "if it fails", "if nothing", "fail",
  "check", "is", "is not", "is a", "otherwise", "and", "or", "not", "new", "with",
  "of", "where", "sort by", "take", "skip", "select", "distinct", "find in",
  "first of", "last of", "next id of", "count of", "any in", "all in", "round of", "list",
  "empty list", "contains", "starts with", "ends with", "has no items", "is empty",
  "is more than", "is less than", "is at least", "is at most", "true", "false",
  "nothing", "optional", "readonly", "type", "choice", "class", "function",
  "input:", "keep:", "returns:", "can fail", "page", "part", "use", "about", "code", "show", "load", "reload",
  "server", "answer load", "answer post", "answer listen", "sends:", "send", "action", "run", "event",
  "announce", "when announced", "before every action", "after every action", "every", "every day at", "minutes", "hours",
  "settings", "secrets", "environments:", "secret", "azure", "contract", "api", "address:", "header:", "wait at most:", "put", "patch", "delete", "database", "acts as:", "uses:", "needs:", "at most:", "per second", "per minute", "per hour", "per day", "test", "arrange", "act", "assert", "it fails", "it fails with",
  "is not empty", "letters", "items", "fake", "gives", "fails with", "ran once", "ran with", "never ran",
  "one for everyone:", "one per request:", "new every time:",
  "post", "listen to", "when clicked", "when sent", "when typed", "a to z",
  "z to a", "newest first", "oldest first", "highest first", "lowest first",
];
const BUILT_IN_TYPES = ["Number", "Decimal", "Id", "Text", "Boolean", "Password", "Secret", "List of"];

let diagnostics;
let server;

function activate(context) {
  diagnostics = vscode.languages.createDiagnosticCollection("blast");
  server = new Server();
  context.subscriptions.push(
    diagnostics,
    { dispose: () => server.stop() },
    vscode.workspace.onDidOpenTextDocument((doc) => server.open(doc)),
    vscode.workspace.onDidSaveTextDocument((doc) => server.sync(doc)),
    vscode.workspace.onDidCloseTextDocument((doc) => server.close(doc)),
    vscode.workspace.onDidChangeTextDocument((e) => {
      if (setting("checkOnType")) server.syncSoon(e.document);
    }),
    vscode.languages.registerHoverProvider("blast", { provideHover: hover }),
    vscode.languages.registerDefinitionProvider("blast", { provideDefinition: definition }),
    vscode.languages.registerCompletionItemProvider("blast", { provideCompletionItems: complete }, " "),
    vscode.commands.registerCommand("blast.check", checkNow),
    vscode.commands.registerCommand("blast.run", () => inTerminal((file) => `run "${file}"`, ".blast")),
    vscode.commands.registerCommand("blast.test", () => inTerminal((file) => `test "${path.dirname(file)}"`)),
  );
  vscode.workspace.textDocuments.forEach((doc) => server.open(doc));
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

// ---------------------------------------------------------------- language server

/// Windows does not let `cargo install` replace a program that is running, so
/// the server runs from a copy of `blast`.
function serverCommand() {
  const blast = blastCommand();
  if (process.platform !== "win32" || !path.isAbsolute(blast)) return blast;
  try {
    const { mtimeMs, size } = fs.statSync(blast);
    const dir = path.join(os.tmpdir(), "blast-lsp");
    const copy = path.join(dir, `blast-${Math.round(mtimeMs)}-${size}.exe`);
    fs.mkdirSync(dir, { recursive: true });
    for (const old of fs.readdirSync(dir)) {
      try {
        if (path.join(dir, old) !== copy) fs.unlinkSync(path.join(dir, old));
      } catch {
        // Another window still uses it.
      }
    }
    if (!fs.existsSync(copy)) fs.copyFileSync(blast, copy);
    return copy;
  } catch (e) {
    log(`Could not copy ${blast}: ${e.message}`);
    return blast;
  }
}

/// Talks to `blast lsp` with the Language Server Protocol: only the few
/// messages it knows, so the extension needs no packages.
class Server {
  constructor() {
    this.restarts = 0;
    this.start();
  }

  start() {
    this.nextId = 1;
    this.waiting = new Map(); // id -> what to do with the answer
    this.sent = new Map(); // uri -> the version the server has
    this.timers = new Map();
    this.buffer = Buffer.alloc(0);
    const child = cp.spawn(serverCommand(), ["lsp"], { windowsHide: true });
    this.child = child;
    child.on("error", (e) => {
      log(`Could not start \`blast lsp\`: ${e.message}`);
      this.gone(child);
      vscode.window.showWarningMessage(
        "BLAST: the `blast` command was not found. Run `cargo install --path blast-cli` in the BLAST repo, or set `blast.path`. Then reload the window.",
      );
    });
    child.on("exit", (code) => {
      if (this.child !== child) return;
      this.gone(child);
      log(`\`blast lsp\` stopped (${code}). An old \`blast\`? Run \`cargo install --path blast-cli\`.`);
      if (this.restarts++ < 5) {
        // With the text that stopped it, it would stop again: wait for the
        // next change, see `open` and `sync`.
        this.stopped = true;
      }
    });
    child.stdin.on("error", () => {}); // it stopped: `exit` handles that
    child.stderr.on("data", (d) => log(d.toString().trimEnd()));
    child.stdout.on("data", (d) => this.receive(d));
    this.request("initialize", { processId: process.pid, rootUri: null, capabilities: {} });
    this.send({ method: "initialized", params: {} });
  }

  gone(child) {
    if (this.child !== child) return;
    this.child = null;
    for (const done of this.waiting.values()) done(null);
    this.waiting.clear();
  }

  stop() {
    const child = this.child;
    this.child = null;
    for (const t of this.timers.values()) clearTimeout(t);
    if (child) child.stdin.end(); // the server stops when its input ends
  }

  send(message) {
    if (!this.child) return;
    const body = Buffer.from(JSON.stringify({ jsonrpc: "2.0", ...message }));
    this.child.stdin.write(`Content-Length: ${body.length}\r\n\r\n`);
    this.child.stdin.write(body);
  }

  /// Sends a question. The answer is `null` when there is none.
  request(method, params) {
    if (!this.child) return Promise.resolve(null);
    const id = this.nextId++;
    return new Promise((done) => {
      this.waiting.set(id, done);
      this.send({ id, method, params });
    });
  }

  receive(data) {
    this.buffer = Buffer.concat([this.buffer, data]);
    for (;;) {
      const end = this.buffer.indexOf("\r\n\r\n");
      if (end < 0) return;
      const length = Number(/Content-Length: (\d+)/i.exec(this.buffer.toString("latin1", 0, end))?.[1]);
      const from = end + 4;
      if (this.buffer.length < from + length) return;
      const message = JSON.parse(this.buffer.toString("utf8", from, from + length));
      this.buffer = this.buffer.subarray(from + length);
      if (message.method === "textDocument/publishDiagnostics") {
        showErrors(message.params);
      } else if (this.waiting.has(message.id)) {
        this.waiting.get(message.id)(message.result ?? null);
        this.waiting.delete(message.id);
      }
    }
  }

  open(doc) {
    if (doc.languageId !== "blast" || doc.uri.scheme !== "file") return;
    if (!this.child) return;
    const uri = doc.uri.toString();
    this.sent.set(uri, doc.version);
    this.send({
      method: "textDocument/didOpen",
      params: { textDocument: { uri, languageId: "blast", version: doc.version, text: doc.getText() } },
    });
  }

  /// Makes sure the server has the text as it is now.
  sync(doc) {
    if (doc.languageId !== "blast" || doc.uri.scheme !== "file") return;
    const uri = doc.uri.toString();
    clearTimeout(this.timers.get(uri));
    if (this.stopped) {
      this.stopped = false;
      this.start();
      vscode.workspace.textDocuments.forEach((d) => this.open(d));
      return;
    }
    if (this.sent.get(uri) === doc.version) return;
    if (!this.sent.has(uri)) return this.open(doc);
    this.sent.set(uri, doc.version);
    this.send({
      method: "textDocument/didChange",
      params: { textDocument: { uri, version: doc.version }, contentChanges: [{ text: doc.getText() }] },
    });
  }

  /// A short moment after you stop typing, so a half word is not an error.
  syncSoon(doc) {
    if (doc.languageId !== "blast") return;
    const uri = doc.uri.toString();
    clearTimeout(this.timers.get(uri));
    this.timers.set(uri, setTimeout(() => this.sync(doc), 400));
  }

  close(doc) {
    const uri = doc.uri.toString();
    clearTimeout(this.timers.get(uri));
    if (!this.sent.delete(uri)) return;
    this.send({ method: "textDocument/didClose", params: { textDocument: { uri } } });
  }

  ask(method, doc, position) {
    this.sync(doc);
    return this.request(method, {
      textDocument: { uri: doc.uri.toString() },
      position: { line: position.line, character: position.character },
    });
  }
}

function rangeOf(r) {
  return new vscode.Range(r.start.line, r.start.character, r.end.line, r.end.character);
}

function showErrors({ uri, diagnostics: list }) {
  diagnostics.set(
    vscode.Uri.parse(uri),
    list.map((e) => {
      const d = new vscode.Diagnostic(rangeOf(e.range), e.message, vscode.DiagnosticSeverity.Error);
      d.source = e.source;
      return d;
    }),
  );
}

async function hover(doc, position) {
  const answer = await server.ask("textDocument/hover", doc, position);
  if (!answer) return null;
  return new vscode.Hover(new vscode.MarkdownString(answer.contents.value), rangeOf(answer.range));
}

async function definition(doc, position) {
  const answer = await server.ask("textDocument/definition", doc, position);
  if (!answer) return null;
  return new vscode.Location(vscode.Uri.parse(answer.uri), rangeOf(answer.range));
}

/// "BLAST: Check this file": says it when there is nothing wrong.
async function checkNow() {
  const doc = vscode.window.activeTextEditor?.document;
  if (!doc || doc.languageId !== "blast") return;
  // Errors are sent before the answer to a later question.
  await server.ask("textDocument/hover", doc, new vscode.Position(0, 0));
  if (!server.child) {
    vscode.window.showWarningMessage("BLAST: `blast lsp` is not running. See the BLAST output.");
    return;
  }
  const dir = path.dirname(doc.uri.fsPath);
  let wrong = false;
  diagnostics.forEach((uri, list) => {
    if (list.length && path.dirname(uri.fsPath) === dir) wrong = true;
  });
  if (wrong) vscode.commands.executeCommand("workbench.actions.view.problems");
  else vscode.window.showInformationMessage("BLAST: no problems found.");
}

/// The names of the .blast files in `dir` (not the generated `.blast` folder), and the
/// settings.
function blastFiles(dir) {
  return fs
    .readdirSync(dir, { withFileTypes: true })
    .filter((e) => e.isFile() && (e.name.endsWith(".blast") || e.name === "app.settings"))
    .map((e) => e.name);
}

let output;
function log(line) {
  output = output || vscode.window.createOutputChannel("BLAST");
  output.appendLine(line);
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
      if ((m = /^(type|class|settings)\s+([A-Z]\w*)/.exec(line))) {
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

/// `end`: only for a file that ends with this. Settings cannot run.
async function inTerminal(args, end = "") {
  const doc = vscode.window.activeTextEditor?.document;
  if (!doc || doc.languageId !== "blast" || !doc.uri.fsPath.endsWith(end)) {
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
  terminal.sendText(`${command} ${args(doc.uri.fsPath)}`);
}

function deactivate() {}

module.exports = { activate, deactivate };
