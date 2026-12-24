# Act on the page

Commands that do what a person does with a mouse, a keyboard and files, and the ones that take pictures.

Each command that acts on an element takes [any way to name it](targets.md): a ref, `--text`, `--label` and so on. The tables call it `<target>`.

## click

Clicks an element with a real mouse press: scrolls to it, waits until it holds still, and presses its center.

<!-- run -->
<!-- run: navigera -s shop start -->
<!-- run: navigera -s shop goto localhost:3000/shop -->
<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop ax --grep "Nickel Hinge to cart"
page "Shop — Acme Supply" http://localhost:3000/shop
1 line with "Nickel Hinge to cart", under their containers:
- main:
  - article: button "Add Nickel Hinge to cart" [ref=116]: Add to cart
$ navigera -s shop click 116
~ link "Cart 1" [ref=9] url=/cart
+ status: Added to cart
```

If something covers the element, or the click changes nothing, the output says so: see [clicks and waits](../concepts/clicks-and-waits.md).

| Option | What it does |
|---|---|
| `--button right` | Another button: `left`, `right` or `middle` |
| `--force` | Sends the click to the element even when something covers it |
| `--until-gone` | Clicks again until the element is gone. For a "Load more" button |
| `--max <n>` | With `--until-gone`: at most this many clicks (50) |
| `--frame <css>` | Looks only inside this frame |

## dblclick

Double-clicks an element: `dblclick 12`.

## fill

Replaces what a field holds. It waits until the field is visible and can be edited.

```console
$ navigera -s shop fill --label "Search products" "hinge"
ok
$ navigera -s shop press Enter
{"url":"http://localhost:3000/shop?q=hinge"}
```

With `--selector`, the text can go in `--value`: `fill --selector "#q" --value "hinge"`.

| Option | What it does |
|---|---|
| `--keys` | Clears the field and types key by key, for a page that ignores text set at once |
| `--force` | Doesn't check that the field can be edited |
| `--frame <css>` | Looks only inside this frame |

## type

Types text key by key, at the end of what is there. Without a target it types where the cursor is.

```sh
navigera -s shop type "hinge" --label "Search products"
```

## insert-text

Puts text in at the cursor in one go, as pasting does. The page sees no key presses.

```sh
navigera -s shop insert-text "hinge" --label "Search products"
```

## press

Presses a key, or several at once: `Enter`, `Tab`, `Escape`, `ArrowDown`, `Control+a`. With a target, it goes to that element first.

```console
$ navigera -s shop press Tab
ok
$ navigera -s shop press Control+a --label "Search products"
ok
```

## keydown and keyup

Holds a key down, and lets it go. What you press in between is pressed with it.

```sh
navigera -s shop keydown Shift
navigera -s shop click 128
navigera -s shop keyup Shift
```

## select

Chooses an option in a drop-down, by what it says or by its value.

```console
$ navigera -s shop select --label "Sort by" "Price: low to high"
{"selected":["Price: low to high"],"url":"http://localhost:3000/shop?q=hinge&sort=price-asc"}
```

It also works on drop-downs that a page builds itself, such as react-select: it opens the list, types to find the option when it isn't in sight, and clicks it.

| Option | What it does |
|---|---|
| `--value <option>` | The option, when you name the drop-down with `--selector`. Repeat it for several |
| `--add` | Keeps what is already chosen in a list that takes several |

## check and uncheck

Sets a checkbox, a radio button or a switch the way you want it. If it is that way already, nothing is clicked.

<!-- run: navigera -s shop goto localhost:3000/preferences -->
```console
$ navigera -s shop check --label "Price-drop alerts"
ok
$ navigera -s shop check --label "Price-drop alerts"
{"changed":false}
$ navigera -s shop uncheck --label "Price-drop alerts"
ok
```

## hover

Moves the mouse over an element, for a menu that opens on hover.

<!-- run: navigera -s shop ax -->
```console
$ navigera -s shop hover --text Account
ok
```

## focus

Puts the cursor in an element without clicking it: `focus --label Email`.

## drag

Drags one element to another. It works for elements the page made draggable, for sliders and for lists you sort by hand.

```sh
navigera -s board drag --from-text "Write docs" --to-text "Done"
navigera -s board drag 12 14 --to-at 20,5
```

| Option | What it does |
|---|---|
| `<from> <to>` | The two elements, each by ref or CSS |
| `--from-text`, `--to-text` | The two elements, by their text |
| `--from-at <x>,<y>` | Where to take hold, from the element's top left corner. The center if you leave it out |
| `--to-at <x>,<y>` | Where to let go |

## mouse

Moves and presses the mouse at a point, for a map, a canvas or a game.

```console
$ navigera -s shop mouse move 200 150
{"mouse":{"held":[],"x":200.0,"y":150.0}}
$ navigera -s shop mouse click 200 150
{"mouse":{"held":[],"x":200.0,"y":150.0}}
```

| Write | What it does |
|---|---|
| `mouse move <x> <y>` | Moves there. `--steps <n>` makes it several small moves |
| `mouse down`, `mouse up` | Presses and lets go, for a drag you steer yourself |
| `mouse click <x> <y>` | Clicks there. `--count 2` is a double click |
| `mouse wheel <dx> <dy>` | Turns the wheel |
| `--button right` | Another button, for `down`, `up` and `click` |

The numbers are pixels from the top left of the window. With a target, they are counted from that element's corner.

## scroll

Scrolls the page, or a list inside it.

<!-- run: navigera -s shop goto localhost:3000/shop -->
```console
$ navigera -s shop scroll --to bottom
{"scrollHeight":1279,"scrollY":466,"viewport":813}
```

| Write | What it does |
|---|---|
| `scroll down`, `scroll up` | 800 pixels. Add a number for more or less |
| `scroll --by <px>` | The same, by that many pixels |
| `scroll --to top`, `scroll --to bottom` | To the end. At the bottom it waits for more to load |
| `scroll <target>` | Until the element is in view |
| `scroll <target> --to bottom` | Inside that element |

## upload

Puts files into a file field.

```console
$ echo "Order 1042 arrived broken" > note.txt
$ navigera -s shop goto localhost:3000/support
{"title":"Support — Acme Supply"}
$ navigera -s shop upload --label "Attachment" note.txt
{"files":1}
```

With `--selector`, name the file with `--file <path>`.

## downloads

Lists the files the page downloaded, with their size and where they are. To wait for one, see [`wait --download`](#wait).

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

In your own browser, files go to that browser's own download folder.

## wait

Waits until something is true, and no longer. If you name several things, it waits for all of them.

```console
$ navigera -s shop goto localhost:3000/shop
{"title":"Shop — Acme Supply"}
$ navigera -s shop wait --text "Showing 12 of 60"
{"waited_ms":347.0}
```

| Option | It waits until |
|---|---|
| `--text <text>` | The page shows this text |
| `--selector <css>` | An element is there, and visible |
| `--gone <css>` | An element is gone |
| `--url <part>` | The address contains this |
| `--js <expression>` | This JavaScript is true |
| `--idle`, or `--load networkidle` | The page has fetched nothing for half a second |
| `--download <name>` | A download has finished. `*.csv` takes any CSV file; without a name, any file |
| `--ms <n>` | This many milliseconds have passed |
| `--frame <css>` | Look only inside this frame |

It gives up after 5 seconds, with an error. `--timeout-ms <n>` changes that.

## screenshot

Takes a picture of what is on the screen, of the whole page, or of one element.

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
{"frames":2,"ms":383,"player":"/home/you/project/rec/index.html","screencast":"/home/you/project/rec"}
```

Open `rec/index.html` to watch it. The space bar plays and pauses, and the arrow keys go from picture to picture.

| Option | What it does |
|---|---|
| `--size <w>x<h>` | The largest picture (1280x720) |
| `--quality <0-100>` | The pictures' quality (60) |

A picture is taken each time the page changes, so a page that stands still adds nothing. The recording follows you when you go to another tab.
