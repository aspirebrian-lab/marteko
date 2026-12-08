# The site of Marteko

Made in Marteko. The compiler checks every example on it.

```powershell
marteko dev      # on http://localhost:3000
marteko build    # makes dist/, with an HTML file for every page
```

- `pages/`: every page, with its address on the first line
- `parts/`: the menu with the search field, the top, the foot, and what moves on the front page
- `public/`: the styles, the icon, the graphs of `benchmarks/`, and `staticwebapp.config.json` for Azure Static Web Apps

A new page also needs a line in `parts/menu.mko`: in the menu, and in the list to search.
