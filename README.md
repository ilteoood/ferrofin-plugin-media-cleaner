# Media Cleaner for Ferrofin

Ferrofin port of [jellyfin-plugin-media-cleaner](https://github.com/shemanaev/jellyfin-plugin-media-cleaner).

Automatically deletes played, not-played and old media using configurable rules, and provides
Leaving Soon warnings with a collection, per-user "keep until watched" protections and admin review.

## Build

```sh
./build.sh
```

The artifact is written to `dist/ferrofin_plugin_media_cleaner.wasm`. Copy it into
`{ferrofin_data_dir}/plugins/` and restart Ferrofin.

## Configuration

Open the plugin settings in the Ferrofin dashboard:

- **Rules** — cleanup rules (played / not played / added age, media kinds, users, favorites,
  locations, tags, series handling).
- **Advanced** — Ferrofin server URL and an administrator API key used for server requests,
  plus Leaving Soon and tag maintenance settings.
- **Leaving Soon keeps** — review and remove user protections.
- **Troubleshooting** — generate and download a dry-run report of item-level decisions.

Scheduled tasks:

- `MediaCleanup` — deletes matching media and refreshes Leaving Soon.
- `LeavingSoonRefresh` — refreshes leaving-soon warnings, the collection and protections state.

## Notes

- The API key needs administrator access to the configured Ferrofin server URL.
- Cleanup and Leaving Soon runs can outlast Ferrofin's 30-second default WASM call deadline, so
  raise `FERROFIN_WASM_CALL_TIMEOUT_SECS` (or `wasm_call_timeout_secs` in `{ferrofin_data_dir}/config.toml`)
  to a larger value, e.g. `600`.
- Protections and Leaving Soon notice history are stored in plugin state and are not part of the
  configuration backup XML.
