# Local browser viewer

```sh
cargo run -- web
# Or a separate recording:
cargo run -- web --db /path/to/log.sqlite --port 8788
```

Open the printed loopback URL. The viewer uses the existing Rust `tui::App` stack,
catalog, cockpit model, trace reconstruction, report programs, and decision handlers.
It does not start a run. Approved actions, answers, notes, report marks, closing and
stopping have the same effects as their existing CLI/TUI counterparts.

For an isolated preview:

```sh
cargo run -- seed /tmp/commonkernel-preview.sqlite
cargo run -- web --db /tmp/commonkernel-preview.sqlite
```

Click rows to drill down. Waiting rows select the preview; Open enters the answer
page. Arrow keys, Enter, Escape and the TUI shortcuts work outside text inputs.
Shift+Enter adds a newline; Enter submits an open text input. Breadcrumbs preserve
the earlier screen's selection and browser scroll position.

The browser gets its own session and selection stack. The server binds only to
loopback, checks Host and Origin, and uses an HttpOnly/SameSite cookie. Nothing is
uploaded. There is no hosting or remote authentication layer.

Tables page at 200 rows; the full recording remains reachable. Raw previews show
up to 64 KiB and offer the complete captured bytes as a download. The browser
uses structured rows and text blocks, not terminal cells or terminal screenshots.

HTML, CSS, JavaScript and Inter are embedded in the binary; there is no Node build
step or external font request. Rebuild the binary after changing `web/`.
The font is from rsms/inter, under the included SIL Open Font License.
