# Pictures and files

Commands that take a picture of a page, and ones that move files in and out of it.

## screenshot

Takes a picture of what is on the screen, of the whole page, or of one element.

<!-- run -->
<!-- run: navigera -s shop start -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop screenshot shop.png
{"bytes":85937,"path":"/home/you/project/shop.png"}
$ navigera -s shop screenshot page.png --full-page
{"bytes":81835,"path":"/home/you/project/page.png"}
$ navigera -s shop screenshot button.png --text "Add to cart"
{"bytes":1550,"path":"/home/you/project/button.png"}
```

| Option | What it does |
|---|---|
| `--path <file>` | The file, if you'd rather name it this way |
| `--full-page` | The whole page, not only the part on screen |
| `--annotate` | Draws each element's ref on the picture, so an agent that looks at it can say `click 12` |
| `--quality <1-100>` | A JPEG of this quality, not a PNG. The file gets smaller |
| `--no-wait` | Takes it at once, without waiting for data to arrive |
| `--timeout-ms <n>` | Gives up after this long |

Without a file name, it goes to a temporary file, and the output says where.

## pdf

Saves the page as a PDF.

```console
$ navigera -s shop pdf shop.pdf
{"bytes":109824,"path":"/home/you/project/shop.pdf"}
```

| Option | What it does |
|---|---|
| `--path <file>` | The file |
| `--landscape` | Turns the paper sideways |
| `--background` | Prints background colors and pictures |

## screencast

Records the page while you work, and makes a small player for it.

<!-- run: navigera -s shop goto localhost:3000/shop -->
<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop screencast start rec
{"recording":"http://localhost:3000/shop","screencast":"/home/you/project/rec"}
$ navigera -s shop fill --label "Search products" "hinge"
ok
$ navigera -s shop press Enter
{"url":"http://localhost:3000/shop?q=hinge"}
$ navigera -s shop wait --text "Nickel Hinge"
{"waited_ms":357.0}
$ navigera -s shop screencast stop
{"frames":4,"ms":449,"player":"/home/you/project/rec/index.html","screencast":"/home/you/project/rec"}
```

Open `rec/index.html` to watch it. The space bar plays and pauses, and the arrow keys go from picture to picture.

| Option | What it does |
|---|---|
| `--size <w>x<h>` | The largest picture (1280x720) |
| `--quality <0-100>` | The pictures' quality (60) |

The first picture is what the page shows when you start. After that one is taken each time the page changes, so a page that stands still adds nothing.

What your last command did is in the recording too, even if you stop right after it. The recording follows you when you go to another tab, or when a click opens one.

A tab that nobody sees is recorded as well: one behind another tab, or in a minimized window. Until the recording ends, its page is told that it is visible.

## upload

Puts files into a file input, as the file picker would. A field that takes a folder gets one the same way.

```console
$ echo "Order 1042 arrived broken" > note.txt
$ navigera -s shop goto localhost:3000/support
{"title":"Support — Acme Supply"}
$ navigera -s shop upload --label "Attachment" note.txt
{"files":1}
```

With `--selector`, name the file with `--file <path>`.

A browser on another machine, or in a container, can't read your disk. navigera sends it what is in the files, up to 50 MB in all. A folder can't be sent.

## downloads

Lists the files the page downloaded, with their size and where they are. To wait for one, see [`wait --download`](commands-act.md#wait).

<!-- run: navigera -s shop goto localhost:3000/account -->
<!-- run: navigera -s shop eval "() => { const a = document.createElement('a'); a.href = 'data:text/csv,order,total%0A1042,34.19'; a.download = 'orders.csv'; a.textContent = 'Export as CSV'; document.querySelector('main').append(a) }" -->
```console
$ navigera -s shop click --text "Export as CSV"
ok
$ navigera -s shop wait --download "*.csv"
{"download":{"bytes":22,"file":"orders.csv","n":1,"path":"/tmp/navigera-0/downloads-7077/orders.csv","state":"completed","url":"data:text/csv,order,total%0A1042,34.19"},"waited_ms":0}
$ navigera -s shop downloads
#1 completed 22 B /tmp/navigera-0/downloads-7077/orders.csv  (data:text/csv,order,total%0A1042,34.19)
```

| Option | What it does |
|---|---|
| `--dir <path>` | Saves this session's downloads there from now on |
| `--clear` | Empties the list |
| `--json` | JSON, not lines |

In your own browser, files go to that browser's own download folder, unless you name one with `--dir`.

If the browser runs on another machine, or in a container, `wait --download` brings the file to this one, up to 50 MB.
