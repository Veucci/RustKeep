Programmatic access to everything in a RustKeep account: notes, projects and boards, files and folders, sites, reminders and the calendar.

## Authentication

Create an API key on the account page and send it with every request:

```
Authorization: Bearer rk_...
```

- **Read only** keys can call `GET` endpoints. **Read and write** keys can call every documented endpoint.
- Keys never unlock the vault or secret notes, and cannot change the password, PIN, email, or other API keys.
- A revoked or expired key returns `401`. A read-only key used for a write returns `403`.

## Conventions

- All paths below are relative to the server URL shown above.
- Ids are UUID strings. Timestamps are Unix seconds unless a field says otherwise. Due dates are `YYYY-MM-DD` strings.
- Request and response bodies are JSON unless an endpoint says it takes `multipart/form-data` or returns a file.
- Errors use a non-2xx status and a body like `{ "error": "message" }`.
- Many write endpoints return `{ "ok": true }` or `{ "id": "..." }` instead of the updated object; read it again with the matching `GET` when you need the new state.
