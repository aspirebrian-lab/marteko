# The site of Marteko

Made in Marteko. The compiler checks every example on it.

```powershell
marteko dev      # on http://localhost:3000
marteko build    # makes dist/, with an HTML file for every page
```

- `pages/`: every page, with its address on the first line
- `parts/`: the menu with the search field, the top, the foot, and what moves on the front page
- `public/`: the styles, the icon, and the graphs of `benchmarks/`

A new page also needs a line in `parts/menu.mko`: in the menu, and in the list to search.

## Live on Azure

`marteko build` writes `dist/staticwebapp.config.json` with the WebAssembly MIME type, security
headers, and a rewrite to `404.html` if that page exists. Put your own `staticwebapp.config.json`
in `public/` to replace the defaults.

```powershell
winget install Microsoft.AzureCLI
winget install OpenJS.NodeJS.LTS
azure\live.cmd      # in a new window; run it again for a new version
```

`azure/main.bicep` makes one thing: a site on the free plan of Azure Static Web Apps, with HTTPS. It
costs nothing. The plan sends at most 100 GB a month, and you cannot buy more on it, so there is no bill
for a busy month. To take it away: `az group delete --name marteko-site`.
