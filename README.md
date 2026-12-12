# Daedalus API

An HTTP client on the Daedalus platform: native (Rust and egui), local-first, with the platform's theme and
the Labyrinth brand. Version 6.0.0-alpha.1.

## Features

- **Requests:** method, URL, query parameters, headers, body (JSON with Format and a validity hint,
  `x-www-form-urlencoded` form, or raw) and auth (Bearer token or Basic). Each row can be switched off.
- **Collections:** saved as one TOML file per collection, which you can read, diff and commit.
  Ctrl+S saves the open request back to its collection (or into a new "My requests" collection).
- **Environments:** `{{name}}` in the URL, parameters, headers, body or auth is replaced by the
  active environment's value. A value `$env:NAME` is read from the environment variable `NAME`
  when sending, so tokens need not be written to disk. Unknown variables stop the send and are listed.
- **Sending:** through the system `curl` (Ctrl+Enter). The response shows the status, time, size,
  redirects and headers, with the body pretty-printed and coloured when it is JSON, plus a Raw view.
- **History:** the last 100 sends, each with its status; click one to load it again.
- **curl:** Import a `curl …` command line (as browsers' "Copy as cURL" write it) and Copy as curl.

## Where things are stored

In the user's data folder, under `daedalus-api/` (`~/.local/share` on Linux,
`~/Library/Application Support` on macOS, `%LOCALAPPDATA%` on Windows; `DAEDALUS_DATA_DIR` overrides it):

```
collections/<name>.toml    one per collection
environments.toml          environments and the active one
history.toml               the last 100 sends
```

The files are plain TOML. A token or password typed into a request's Auth tab is saved in the
collection file: use `{{token}}` with `token = $env:MY_TOKEN` in an environment to keep it out.
History stores requests as written (before variables are filled in).

## How a request is sent

API runs `curl --silent --show-error --compressed --config -` through the platform's
`tool_command` and writes the request as a curl config on curl's stdin, so the URL, headers and
credentials never appear on a command line or in `ps`. Only `http://` and `https://` URLs are sent
(also for redirects), requests time out after 60 s, and bodies over 32 MB are cut. curl must be on
PATH: it ships with macOS, Windows 10 and later, and most Linux systems.

## Build

API uses the platform crates by path (`../../IDEs/DaedalusIDEA/platform/daedalus-{core,ui}`),
like Daedalus Pad and HUB. Build through the platform's memory-capped wrapper, one build at a time:

```sh
export CARGO_TARGET_DIR=../../.shared-target/v6
flock /tmp/daedalus-build.lock ../../IDEs/DaedalusIDEA/scripts/cargo-safe build --release --offline
flock /tmp/daedalus-build.lock ../../IDEs/DaedalusIDEA/scripts/cargo-safe test --offline
flock /tmp/daedalus-build.lock ../../IDEs/DaedalusIDEA/scripts/cargo-safe clippy --offline --all-targets -- -D warnings
```

Layout: `src/model.rs` (requests, collections, environments, substitution, the curl config,
response parsing, JSON pretty-printing, curl import and export), `src/store.rs` (TOML files),
`src/send.rs` (curl on a thread), `src/app.rs` (the window). The tests include a send through
curl to a one-shot server on localhost (skipped when curl is missing).

## License

MIT or Apache-2.0, at your option.
