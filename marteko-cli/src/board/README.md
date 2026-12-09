# %APP%

A project board with a Marteko page, a Marteko API and local MartekoDB storage.

From this folder, run `marteko run server/startup/app.mko` in one terminal and
`marteko dev` in another. Open http://localhost:3000 and add a project. The dev
server forwards `/api/projects` to port 8080. MartekoDB stores its data in a
folder next to `server/startup/app.mko` and reopens it when the API restarts.

- `marteko check app.mko` checks the page.
- `marteko test server` runs the backend tests with a fresh test database.
- `marteko build` writes the frontend to `dist/`. For production, route
  `/api/` on the frontend's origin to the separately running API.

The browser and server share a JSON shape for projects. The server's
`architecture.mko` defines the Clean layers. Presentation exposes the HTTP
routes, Application validates creation, Domain defines the project and store
contract, Infrastructure implements the store, and Startup binds the MartekoDB
implementation to the contract.
