<p align="center"><img src="https://raw.githubusercontent.com/Veucci/RustKeep/master/web/public/favicon.svg" width="96" alt="RustKeep logo"></p>

# RustKeep

Self-hosted notes, files, API key vault, reminders and lightweight project boards.

- `./` - server: axum + libSQL (local SQLite file or Turso), single-threaded tokio runtime. Uploaded files are stored on local disk by default, or optionally in Amazon S3 or any S3 compatible storage such as Cloudflare R2 (see [Configuration](#configuration)).
- `web/` - client: Leptos CSR (stable Rust) with [rust-ui](https://github.com/rust-ui/ui) components and Tailwind v4.

## Screenshots

**Dashboard** - summary of notes, projects, files and reminders

![Dashboard](https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/dashboard.png)

**Dashboard in dark mode**

![Dashboard in dark mode](https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/dashboard-dark.png)

**Markdown editor** - split view with live preview, saved as you type

![Markdown editor](https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/editor.png)

**Project board** - custom columns, due dates and descriptions on every card

![Project board](https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/kanban.png)

<table>
  <tr>
    <td><b>Notes</b><br><img src="https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/notes.png" alt="Notes"></td>
    <td><b>Projects</b><br><img src="https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/projects.png" alt="Projects"></td>
  </tr>
  <tr>
    <td><b>Files</b><br><img src="https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/files.png" alt="Files"></td>
    <td><b>Vault (PIN protected)</b><br><img src="https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/vault.png" alt="Vault"></td>
  </tr>
  <tr>
    <td><b>Reminders</b><br><img src="https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/reminders.png" alt="Reminders"></td>
    <td><b>Sign in</b><br><img src="https://raw.githubusercontent.com/Veucci/RustKeep/master/assets/screenshots/login.png" alt="Sign in"></td>
  </tr>
</table>

## Memory usage

The server is built to stay small:

| Setup | Resident memory |
| --- | --- |
| Docker image (Alpine, musl), idle | ~1.5 MB |
| Native release build, idle | ~6.6 MB |
| Native release build, after 100 API requests | ~7.3 MB |

Signing in or unlocking the PIN briefly adds about 7 MB for password hashing (Argon2id), then drops back.

## Run with Docker

The image is published on [Docker Hub](https://hub.docker.com/r/veucci/rustkeep):

```bash
docker pull veucci/rustkeep
docker run -p 8080:8080 -v rustkeep-data:/data --env-file .env veucci/rustkeep
```

`latest` is the newest release. Every release is also kept as `veucci/rustkeep:<version>` (for example `0.2.1`) and `veucci/rustkeep:sha-<commit>`, and the image's `org.opencontainers.image.revision` label holds the full commit hash. Each version matches a `v<version>` git tag.

To build it yourself instead:

```bash
docker build -t rustkeep .
docker run -p 8080:8080 -v rustkeep-data:/data --env-file .env rustkeep
```

## Local development

Use dev builds while working. The release profiles use full LTO with one codegen unit, so even a one-line change takes minutes to rebuild (about 3 minutes for the server and 2 for the client), while a dev rebuild takes a few seconds.

```bash
cd web && npm install && trunk watch
```

In a second terminal:

```bash
cargo run
```

`trunk watch` rebuilds `web/dist` on every change and the server serves it from disk, so a browser reload picks up client changes. Restart `cargo run` after server changes.

To run an optimized build locally, as the Docker image does:

```bash
cd web && npm install && trunk build --release && cd ..
cargo run --release
```

## Releasing

```bash
./scripts/release.sh
```

Run it on a clean `master` that matches `origin/master`, after `docker login`. It bumps the patch version (`minor` or `major` as an argument bumps those instead), commits `chore: release <version>`, tags `v<version>`, builds the image with `<version>`, `sha-<commit>` and `latest` tags, pushes them to Docker Hub, and then pushes the commit and tag to GitHub. If the build or a push fails, the release commit and tag are undone.

## Configuration

Copy `.env.example` to `.env`. The server loads `.env` from the working directory on start; with Docker use `docker run --env-file .env ...`. Real environment variables override `.env`.

| Variable | Default | Purpose |
| --- | --- | --- |
| `BASE_PATH` | empty | Path prefix, e.g. `/rustkeep` |
| `PUBLIC_URL` | `http://localhost:8080` | External origin used in email links; `https://` enables secure cookies |
| `PORT` | `8080` | Listen port |
| `DATA_DIR` | `data` | Uploaded files, local database and generated `secret.key` |
| `STATIC_DIR` | `web/dist` | Built client |
| `TURSO_DATABASE_URL` | `$DATA_DIR/rustkeep.db` | `libsql://...` for Turso, otherwise a local file path |
| `TURSO_AUTH_TOKEN` | empty | Turso token |
| `SECRET_KEY` | generated file (required with Turso) | Encryption key for vault entries and secret notes |
| `RESEND_API_KEY` | empty | Resend key; without it emails are printed to stdout |
| `MAIL_FROM` | `RustKeep <noreply@efeozkan.com.tr>` | Sender address (must be a verified Resend domain) |
| `VERIFY_EMAIL` | `example@efeozkan.com.tr` | Receives new-user approval requests |
| `GOOGLE_CLIENT_ID` | empty | OAuth client for Google Calendar sync; leave empty to hide the integration |
| `GOOGLE_CLIENT_SECRET` | empty | Secret of the same OAuth client |
| `S3_BUCKET` | empty | Store uploads in this S3 bucket instead of `DATA_DIR/files` |
| `S3_ENDPOINT` | AWS | S3 compatible endpoint, e.g. `https://<account_id>.r2.cloudflarestorage.com` for Cloudflare R2 |
| `S3_REGION` | `us-east-1` | Bucket region (`auto` for R2) |
| `S3_ACCESS_KEY_ID` | empty | Access key (required with `S3_BUCKET`) |
| `S3_SECRET_ACCESS_KEY` | empty | Secret key (required with `S3_BUCKET`) |

Files uploaded before `S3_BUCKET` was set stay in `DATA_DIR/files` and are still served from there.

For Google Calendar, create an OAuth client of type "Web application" in Google Cloud, enable the Google Calendar API and add `PUBLIC_URL` + `BASE_PATH` + `/api/google/callback` as an authorized redirect URI.

Keep `SECRET_KEY` (or `DATA_DIR/secret.key`) safe: losing it makes vault entries and secret notes unreadable.

## API

Everything in an account can be read and changed over HTTP, for example by scripts or AI agents. Create an API key on the account page and send it as `Authorization: Bearer rk_...`. Keys are read-only or read and write, can expire, and never unlock the vault or secret notes.

The API reference is generated from the code: Scalar UI at `{PUBLIC_URL}{BASE_PATH}/api/docs`, OpenAPI 3.1 spec at `{PUBLIC_URL}{BASE_PATH}/api/openapi.json`. Point an agent at the spec URL to let it discover the endpoints.

## Database upgrades

There are no migration files. On start the server compares every table with the schema in `src/main.rs` and rebuilds the ones that changed inside a transaction, copying all rows and every column that still exists. With a local database a full copy is written to `DATA_DIR/rustkeep-backup-<timestamp>.db` first. All ids are UUIDs: rows that still carry an old numeric id get a new UUID, and every column declared with `REFERENCES` is updated with it in the same transaction. Just deploy the new version; existing data is kept.

## Author

Built by [Efe Ozkan](https://efeozkan.com.tr). For questions, ideas or collaboration, get in touch through [efeozkan.com.tr](https://efeozkan.com.tr).

## License

[MIT](https://github.com/Veucci/RustKeep/blob/master/LICENSE) - free to use, modify and distribute, including commercially.
