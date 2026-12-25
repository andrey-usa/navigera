# Electron apps

Drive a desktop app built with Electron. Its windows become tabs, and the same commands read them and click in them.

## Start the app

Run this in the app's folder, where you would run `electron .`:

```console
$ navigera -s app start --electron .
{"electron":{"main_process":true,"version":"45.2.1"},"session":"app"}
$ navigera -s app ax
page "Orders" file:///home/you/orders/index.html
- heading "Orders" [level=1]
- form:
  - paragraph: textbox "Customer" [ref=25]
  - paragraph: spinbutton "Quantity" [ref=31] value="1"
  - paragraph:
    - button "Save order" [ref=34]
    - button "Settings" [ref=37]
- contentinfo: Electron 45.2.1
```

`start` returns once a window has something in it to read. `quit` ends the app.

`--electron` takes any of these:

| What you give it | What runs |
|---|---|
| The app's folder, or its main script | The Electron in the app's `node_modules`, with your app |
| A packaged app or an Electron binary | That file |
| A macOS `.app` | The program inside it |
| A name, such as `code` | That command on your `PATH` |

Arguments for the app go in `--electron-arg`, once for each: `--electron-arg=--dev`.

## Windows are tabs

The session starts in the largest window the app shows. A window the app opens after that becomes the active tab, and when it closes you are back in the one before.

`tab-list` shows them all, including windows the app keeps hidden. A page inside a `<webview>` is a tab too, marked `"webview": true`. Pick it with `tab-select` to work in it.

## Run code in the main process

`eval` runs in the window. With `--main` it runs in the app's main process, and a function gets the `electron` module:

```console
$ navigera -s app eval --main "({ app }) => app.getName()"
orders
$ navigera -s app eval --main "({ BrowserWindow }) => BrowserWindow.getAllWindows().length"
1
```

## An app that is already running

If the app was started with `--remote-debugging-port=9222`, attach to it:

```sh
navigera -s app start --attach 9222
```

`quit` then leaves the app running, and `quit --close-browser` ends it. `eval --main` isn't available, because it needs navigera to start the app.

## On a server

On Linux an app needs a display. Without one, run the whole session inside a single `xvfb-run`:

```sh
xvfb-run -a sh -c '
  navigera -s app start --electron .
  navigera -s app ax
  navigera -s app quit
'
```

One `xvfb-run` for each command doesn't work: the display would go away after the first, and the app with it.

## What an app can't do

The app decides about its own windows and storage, so four commands say no:

- `tab-new`: click what opens a window in the app;
- `reset`: quit and start again;
- `show` and `hide`: the app is on the screen already.

## If the app doesn't start

- *Only one copy can run.* Some apps hand over to a copy that is already open, and exit. Close that copy first.
- *The app removes `--remote-debugging-port`.* navigera can't reach it. The error shows the app's last messages.
- *`eval --main` isn't available.* The app was built with Node's inspector turned off. The other commands still work.
