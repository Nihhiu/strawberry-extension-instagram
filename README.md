# Strawberry Extension: Instagram

Experimental, unofficial Strawberry extension that connects Instagram DMs (web `direct_v2` API, cookie login) to the Strawberry unified inbox.

Provenance: extracted from [Nihhiu/Strawberry](https://github.com/Nihhiu/Strawberry) (`bridges/instagram` + shared `bridges/common` harness). License: GPL-3.0 (see `LICENSE`).

## Status (EN)

- **Experimental and unofficial.** Meta may change endpoints, expire the session or ask for a checkpoint. Re-import a fresh cookie if `/auth/status` reports an error.
- **Login:** paste the `sessionid` cookie from instagram.com (DevTools -> Application -> Cookies). The cookie is stored only in the local session folder and is sent only to Instagram.
- **Capabilities:** `sendText` only. Edit and react return `501` (declared honestly). Received media is listed, not downloaded.
- **Polling:** inbox/threads sync every 60 s (`INSTAGRAM_POLL_MS`). History comes from the web API.
- **Account risk:** automation with a cookie can trigger a checkpoint or ban. Use a secondary account.
- Zero runtime dependencies: Node 20+ built-in `fetch`; the release bundle is a single self-contained `server.mjs`.

## Estado (PT)

- **Experimental e nao-oficial.** A Meta pode mudar endpoints, expirar a sessao ou pedir checkpoint. Reimporta um cookie novo se `/auth/status` mostrar erro.
- **Login:** cola o cookie `sessionid` de instagram.com (DevTools -> Application -> Cookies). O cookie fica apenas na pasta de sessao local e so e enviado para o Instagram.
- **Capacidades:** apenas `sendText`. Editar e reagir devolvem `501`. Media recebida e listada, nao descarregada.
- **Risco de conta:** automacao com cookie pode levar a checkpoint/ban. Usa uma conta secundaria.

## Install (Strawberry catalog)

In Strawberry: **Settings -> Extensions -> Add extension -> Catalog and packages**, add the catalog URL that lists this extension, then install the package (`.zip`). The package contains `manifest.json`, bundled `server.mjs` and `LICENSE` at its root. Requires Strawberry desktop (sidecar packages run locally).

## Local development

```powershell
npm install
npm test        # runs test.mjs against a local fake direct_v2 API
npm run bundle  # builds self-contained build/server.mjs (esbuild)
npm start       # HTTP bridge on http://127.0.0.1:8793
```

Smoke-test stdio mode (used by the desktop supervisor):

```powershell
'{"id":1,"method":"health","params":{}}' | node build/server.mjs
# with STRAWBERRY_TRANSPORT=stdio STRAWBERRY_ACCOUNT_ID=test
```

Environment variables: `PORT` (8793), `STRAWBERRY_TRANSPORT=stdio`, `STRAWBERRY_SESSION_DIR` / `INSTAGRAM_SESSION_DIR`, `INSTAGRAM_API_BASE`, `INSTAGRAM_POLL_MS`.

## Session and removal

The bridge keeps the cookie in `session/cookie.txt` next to `server.mjs` (or `STRAWBERRY_SESSION_DIR`). `POST /auth/logout` clears it. To remove completely: stop the bridge, delete the session folder, and remove the extension in Strawberry. Manifest `sessionDirHint` is `.strawberry-bridges/sessions/` (the core may inject `STRAWBERRY_SESSION_DIR` pointing there).

## Release and versioning

1. Bump the same version in `package.json` and `manifest.json`, update `package-lock.json` (`npm install`), commit.
2. Tag and push: `git tag vX.Y.Z && git push origin vX.Y.Z`.
3. GitHub Actions (`.github/workflows/release.yml`) runs `npm ci`, `npm test`, `npm run bundle`, verifies the tag matches `manifest.json`, builds `instagram-<version>.zip` (`manifest.json` + `server.mjs` + `LICENSE` at zip root, non-ZIP64) and publishes a GitHub Release.

## License

GPL-3.0. See `LICENSE`.
