# chat

An app written in Marteko.

| Command | What it does |
| --- | --- |
| `marteko dev` | Build, serve on http://localhost:3000, reload on every save |
| `marteko build` | Build an optimised version into `dist/` |

- `app.mko`: your page. Other `.mko` files in this folder (types, classes, functions) are part of the app too.
- `public/`: `index.html`, `styles.css`, images and other files, served as they are
- `Marteko.toml`: the port, and where `/api` requests go
- `.marteko/`: the Rust code Marteko makes from your files. Do not edit it.
