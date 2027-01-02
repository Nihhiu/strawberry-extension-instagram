# Strawberry Extension: Instagram

Experimental, unofficial Strawberry extension that connects Instagram DMs (web `direct_v2` API, cookie login) to the Strawberry unified inbox.

Provenance: extracted from [Nihhiu/Strawberry](https://github.com/Nihhiu/Strawberry) (`bridges/instagram` + shared `bridges/common` harness). License: GPL-3.0 (see `LICENSE`).

Implemented in **Rust** as a standalone sidecar binary (`server.exe` on Windows) speaking Bridge v1.7 over **stdio (NDJSON)** and **HTTP/SSE** — same contract as the previous Node bridge, far lower memory: ~2,4 MB private idle vs ~30 MB (Node), binary ~2,4 MB.

## Status (EN)

- **Experimental and unofficial.** Meta may change endpoints, expire the session or ask for a checkpoint. Re-import a fresh cookie if `/auth/status` reports an error.
- **Login:** click **Sign in on the web** in Strawberry (1.3.0 or newer) to log in at instagram.com and capture the `sessionid` and `csrftoken` cookies, or paste the `sessionid` cookie manually (DevTools -> Application -> Cookies). The cookie is stored only in the local session folder (`cookie.txt`, written atomically) and is sent only to Instagram.
- **Capabilities:** `sendText`, `readReceipts`. Edit, react and typing return `501` (declared honestly). Received media is listed, not downloaded.
- **Polling:** inbox/threads sync every 60 s (`INSTAGRAM_POLL_MS`); new incoming messages are emitted as `message.created` events.
- **Platforms:** per-OS packages — Windows x64 (`server.exe`), Linux x64, macOS Intel and macOS Apple Silicon (`server`) — each `.zip` with `manifest.json` + binary + `LICENSE` at its root. The catalog selects the package for your platform (the core restores the executable bit on Unix).
- **Account risk:** automation with a cookie can trigger a checkpoint or ban. Use a secondary account.

## Estado (PT)

- **Experimental e nao-oficial.** A Meta pode mudar endpoints, expirar a sessao ou pedir checkpoint. Reimporta um cookie novo se `/auth/status` mostrar erro.
- **Login:** clica em **Entrar na web** no Strawberry (1.3.0 ou mais recente) para iniciar sessao em instagram.com e obter os cookies `sessionid` e `csrftoken`, ou cola manualmente o cookie `sessionid` (DevTools -> Application -> Cookies). O cookie fica apenas na pasta de sessao local (`cookie.txt`, escrita atomica) e so e enviado para o Instagram.
- **Capacidades:** `sendText`, `readReceipts`. Editar, reagir e typing devolvem `501` honesto. Media recebida e listada, nao descarregada.
- **Plataformas:** pacotes por SO - Windows x64 (`server.exe`), Linux x64, macOS Intel e macOS Apple Silicon (`server`) - cada `.zip` com `manifest.json` + binario + `LICENSE` na raiz. O catalogo escolhe o pacote da tua plataforma (o core repoe o bit executavel em Unix).
- **Risco de conta:** automacao com cookie pode levar a checkpoint/ban. Usa uma conta secundaria.

## Install (Strawberry catalog)

In Strawberry: **Settings -> Extensions -> Add extension** and install Instagram from the official catalog (Strawberry desktop 1.2.0 or newer). The app picks the package for your platform automatically (Windows x64, Linux x64, macOS Intel or Apple Silicon); a per-platform `.zip` can also be imported manually under advanced options. Each package contains `manifest.json`, the binary (`server.exe` on Windows, `server` on Linux/macOS) and `LICENSE` at its root. Requires Strawberry desktop (sidecar packages run locally); the core launches the binary over stdio.

## Local development

Requires a Rust toolchain (`cargo`).

```powershell
cargo test            # unit (incl. Node golden parity) + HTTP/stdio integration vs a fake direct_v2 API
cargo build --release # target/release/server.exe (~2,4 MB)
cargo run             # HTTP bridge on http://127.0.0.1:8793
```

Smoke-test stdio mode (used by the desktop supervisor):

```powershell
$env:STRAWBERRY_TRANSPORT = "stdio"
'{"id":1,"method":"health","params":{}}' | cargo run --release
```

Environment variables: `PORT` (8793), `STRAWBERRY_TRANSPORT=stdio`, `STRAWBERRY_BRIDGE_TOKEN`, `STRAWBERRY_SESSION_DIR` / `INSTAGRAM_SESSION_DIR`, `INSTAGRAM_API_BASE`, `INSTAGRAM_POLL_MS` (60000).

## Session and removal

The bridge keeps the cookie in `cookie.txt` inside the session folder (`STRAWBERRY_SESSION_DIR`, else `INSTAGRAM_SESSION_DIR`, else `session/` next to the binary). `POST /auth/logout` clears the in-memory state and deletes **only** `cookie.txt` (the old Node bridge removed the whole session folder recursively; this is a deliberate, safer deviation). To remove completely: stop the bridge, delete the session folder, and remove the extension in Strawberry. Manifest `sessionDirHint` is `.strawberry-bridges/sessions/` (the core injects `STRAWBERRY_SESSION_DIR` pointing there).

## Release and versioning

1. Bump the same version in `Cargo.toml` and `manifest.json`, commit.
2. Tag and push: `git tag vX.Y.Z && git push origin vX.Y.Z`.
3. GitHub Actions (`.github/workflows/release.yml`) verifies the tag matches both `manifest.json` and `Cargo.toml`, then a matrix job per platform (Windows x64, Linux x64, macOS Intel, macOS Apple Silicon) runs `cargo test`, builds the release binary for its target and uploads `instagram-<version>-<platform>.zip` (`manifest.json` + binary + `LICENSE` at zip root, non-ZIP64). A final job publishes the four packages in one GitHub Release.

Rollback: tag `v0.2.1` still holds the Node implementation.

## License

GPL-3.0. See `LICENSE`.
