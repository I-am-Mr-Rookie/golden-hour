# Golden Hour front end

Design and test the case desk locally without the Rust backend, database, API keys, or a real login.

## What you need

- Node 22 (or newer) and Git

## Start from a fresh clone

```bash
git clone https://github.com/I-am-Mr-Rookie/golden-hour
cd golden-hour
git checkout -b web/tonmoy origin/web/demo
cd web
npm ci
npm run demo
```

Open `http://localhost:5173` in your browser. Changes to `desk.ts` or `desk.css` rebuild automatically; refresh the page to see them.

Sign in with any password using one of the sample accounts:

- Admin: `admin@demo.local`
- BCB officer: `bcb@demo.local`
- NEON officer: `neon@demo.local`

Bank accounts only see the cases, steps, documents, and fields that the real backend lets that bank see.

## First task: redesign the case page

Read [CASE-PAGE.md](./CASE-PAGE.md) before making UI changes. It describes what the officer should see on the case page and in what order.

Note: the planned fields `talk` and `accounts` (plus `callers[].at`) exist only in the sample data (`demo/data.mjs`) until the backend sends them. Handle them as optional in `desk.ts` so the live build keeps working.

## Files in `web/`

- `CASE-PAGE.md`: design brief for the case page redesign.
- `index.html`: page shell that loads `/desk.css` and `/desk.js`.
- `desk.ts`: all UI screens, navigation, and `/api/...` calls.
- `desk.css`: layout, colors, and responsive styles. Keep the existing fonts (`Anek Latin`, `Anek Bangla`, `Sometype Mono`).
- `demo/server.mjs`: local demo server and esbuild watcher for `npm run demo`.
- `demo/data.mjs`: invented sample users, cases, notices, and documents.
- `package.json`: scripts (`demo`, `build`, `check`, `bundle`, `watch`).
- `check.mjs`: automated Playwright check used by the build machine.
- `dist/`: generated build output (ignored by Git).

## Check your work

Before you commit, run:

```bash
npm run build
```

This type-checks `desk.ts` and builds the production bundle in `dist/`. Do not put demo code in `desk.ts`.

## Team rules

- Work on your own branch, such as `web/tonmoy`.
- Never push to `main`. Pushing to `main` deploys live at once.
- Never commit passwords, tokens, or API keys to the repo.
