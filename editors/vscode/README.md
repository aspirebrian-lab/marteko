# BLAST for VS Code

Colours, errors while you type, completion and snippets for `.blast` files.

## Install

1. Install the `blast` command, from the root of this repo:
   `cargo install --path blast-cli`
2. Run `editors\vscode\install.cmd` (double-click it, or run it in a terminal).
3. Reload VS Code: `Ctrl+Shift+P`, then "Developer: Reload Window".

Run `install.cmd` again after changing the extension.

## What it does

| Feature | How |
| --- | --- |
| Colours | `syntaxes/blast.tmLanguage.json`, a TextMate grammar (also works with Shiki) |
| Errors | The real compiler: `blast check --json`. The error and its fix appear under the line, while you type |
| Completion | BLAST words, built-in types, and the types, cases, functions and names in the files of the folder |
| Snippets | `type`, `choice`, `check`, `function`, `class`, `for each`, `if`, `find`, `from`, `try`, `repeat`, `page` |
| Commands | "BLAST: Run this program", "BLAST: Check this file" |
| Theme | "BLAST Dark", in the colours of the BLAST design system (`themes/make.js` makes it) |

Settings: `blast.path` (the `blast` command) and `blast.checkOnType`.

## Files

- `package.json`: what the extension adds to VS Code
- `extension.js`: errors, completion and commands (plain JavaScript, nothing to build)
- `language-configuration.json`: comments, quotes, indentation and folding
- `snippets/blast.json`: the snippets

Next: `blast lsp`, a language server with hover, go to definition and smarter completion.
