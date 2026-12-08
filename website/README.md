# The site of BLAST

Made in BLAST. The compiler checks every example on it.

```powershell
blast dev      # on http://localhost:3000
blast build    # makes dist/, with an HTML file for every page
```

- `pages/`: every page, with its address on the first line
- `parts/`: the menu with the search field, the top, the foot, and what moves on the front page
- `public/`: the styles, the icon, the graphs of `benchmarks/`, and `staticwebapp.config.json` for Azure Static Web Apps

A new page also needs a line in `parts/menu.blast`: in the menu, and in the list to search.
