# Marteko for VS Code

Colours, errors while you type, hover, go to definition, completion and snippets for `.mko` files, `app.settings` and `app.local.settings`.

## Install

Install the Marteko CLI from [Begin here](https://martekolang.com/begin/) to enable live diagnostics, hover, and the run commands.

Download [VS Code extension 0.1.3](https://marketplace.visualstudio.com/_apis/public/gallery/publishers/marteko/vsextensions/marteko-lang/0.1.3/vspackage). Its version is separate from the Marteko CLI version. On Windows, Linux, and macOS, install it with **Extensions → Install from VSIX…**, or run `code --install-extension marteko-lang-0.1.3.vsix`. Open a `.mko` file to get started.

![A Marteko page with syntax highlighting in the Marteko Dark palette](https://raw.githubusercontent.com/aspirebrian-lab/marteko/main/editors/vscode/icons/preview.png)

## What it does

| Feature | How |
| --- | --- |
| Colours | `syntaxes/marteko.tmLanguage.json`, a TextMate grammar (also works with Shiki) |
| Indentation | Vertical guides show block depth. In Marteko Dark, guides cycle through three muted colours and the current block uses a lighter shade of its guide colour. Tab inserts four spaces by default. |
| Errors | The real compiler, through `marteko lsp`. The error and its fix appear under the line, while you type |
| Hover | Put the mouse on a name: its type, or how a function or type is described, with the comment above it |
| Go to definition | `Ctrl`+click or `F12` on a name: jumps to where it was made, also in another file |
| Completion | Marteko words, built-in types, and the types, cases, functions and names in the files of the folder |
| Snippets | `type`, `choice`, `check`, `function`, `class`, `for each`, `if`, `find`, `from`, `try`, `at the same time`, `repeat`, `page`, `server`, `contract`, `api`, `database`, `settings`, `acts as`, `answer load`, `answer post`, `answer listen`, `action`, `event`, `when announced`, `test`, `fake` |
| Commands | "Marteko: Run this program", "Marteko: Run the tests", "Marteko: Check this file" |
| Theme | "Marteko Dark", in the colours of the Marteko design system (`themes/make.js` makes it) |

Settings: `marteko.path` (the `marteko` command) and `marteko.checkOnType`.

## Files

- `package.json`: what the extension adds to VS Code
- `extension.js`: talks to `marteko lsp`, completion and commands (plain JavaScript, nothing to build)
- `language-configuration.json`: comments, quotes, indentation and folding
- `snippets/marteko.json`: the snippets

Other editors can use `marteko lsp` too: it speaks the Language Server Protocol over
stdin and stdout.

After updating the CLI, reload the VS Code window.
