# Electron apps

```bash
# The app's directory or main script (run with the Electron in its
# node_modules), a packaged app's executable, or a .app bundle
navigera -s app start --electron ./my-app
# Read the window it opened first, like a page
navigera -s app ax
# Each window is a tab, and so is a <webview> ("webview": true). A window the
# app opens after an action becomes the active tab.
navigera -s app tab-list
# Run code in the app's main process. A function gets the electron module.
navigera -s app eval --main "({ app }) => app.getName()"
# End the app
navigera -s app quit
```

`--electron-arg <arg>` (repeatable) passes arguments to the app. Every other
command works as on a page. `tab-new`, `reset`, `show` and `hide` don't: the
app owns its windows and storage. `start` waits for a window the app shows to
have content and says `electron: {version, main_process}`; an app that is
still starting may need `wait --text <word>` before `ax`. On a Linux server,
run the whole session inside one `xvfb-run` (one per command kills the app).
An app already running with `--remote-debugging-port=9222`: `start --attach
9222` drives its windows the same way; `quit` leaves it running.
