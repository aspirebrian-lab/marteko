# chat

An app written in BLAST.

| Command | What it does |
| --- | --- |
| `blast dev` | Build, serve on http://localhost:3000, reload on every save |
| `blast build` | Build an optimised version into `dist/` |

- `app.blast`: your page. Other `.blast` files in this folder (types, classes, functions) are part of the app too.
- `public/`: `index.html`, `styles.css`, images and other files, served as they are
- `Blast.toml`: the port, and where `/api` requests go
- `.blast/`: the Rust code BLAST makes from your files. Do not edit it.
