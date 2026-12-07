# BLAST for VS Code

Colours, errors while you type, hover, go to definition, completion and snippets for `.blast` files, `app.settings` and `app.local.settings`.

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
| Errors | The real compiler, through `blast lsp`. The error and its fix appear under the line, while you type |
| Hover | Put the mouse on a name: its type, or how a function or type is described, with the comment above it |
| Go to definition | `Ctrl`+click or `F12` on a name: jumps to where it was made, also in another file |
| Completion | BLAST words, built-in types, and the types, cases, functions and names in the files of the folder |
| Snippets | `type`, `choice`, `check`, `function`, `class`, `for each`, `if`, `find`, `from`, `try`, `at the same time`, `repeat`, `page`, `server`, `contract`, `api`, `database`, `settings`, `acts as`, `answer load`, `answer post`, `answer listen`, `action`, `event`, `when announced`, `test`, `fake` |
| Commands | "BLAST: Run this program", "BLAST: Run the tests", "BLAST: Check this file" |
| Theme | "BLAST Dark", in the colours of the BLAST design system (`themes/make.js` makes it) |

Settings: `blast.path` (the `blast` command) and `blast.checkOnType`.

## Files

- `package.json`: what the extension adds to VS Code
- `extension.js`: talks to `blast lsp`, completion and commands (plain JavaScript, nothing to build)
- `language-configuration.json`: comments, quotes, indentation and folding
- `snippets/blast.json`: the snippets

Other editors can use `blast lsp` too: it speaks the Language Server Protocol over
stdin and stdout.

After `cargo install --path blast-cli`, reload the VS Code window to use the new `blast`.
