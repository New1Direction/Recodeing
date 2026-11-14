# Recodeing documentation site

This is the local Fumadocs site for Recodeing. It provides searchable guides, an interactive
field guide, illustrations, and the CLI reference. The repository's `docs/*.md`,
`docs/explorer.html`, and `docs/assets/` are the source of truth.

## Run locally

You need Node.js 22 or newer and npm. From the repository root:

```sh
cd docs-site
npm ci
npm run dev
```

Open <http://localhost:3000>. Use Ctrl-C to stop the server. To check a production build, run
`npm run build`; `npm run start` serves that build.

## Update content

Edit the original files under `../docs/`, not the generated copies under `content/docs/` or
`public/`. The `sync` script runs automatically before `dev`, `build`, and `types:check`; you can
also run `npm run sync` yourself. `content/docs/meta.json` controls the navigation order.

The interactive field guide is a simulation, not a live agent dashboard. The site is not deployed
by these commands; sharing it publicly requires a hosting setup. Model calls, permissions, and the
limitations of the agent are described in the safety guide and CLI reference.
