# Your first session

Open a page, fill in a form and place an order, all from the terminal. It takes about five minutes, and you need only [navigera](install.md) and a browser on your computer.

You'll work on a [practice shop](https://navigera.dev/practice/) made for this page. Nothing there is for sale, and nothing you type leaves your browser.

## 1. Open the shop

Start a session and give it a name. The name goes after `-s` in every command, so that navigera knows which browser you mean.

<!-- run -->
```console
$ navigera -s first start
{"session":"first"}
$ navigera -s first goto https://navigera.dev/practice/
{"title":"Practice shop"}
```

There is no window. The browser runs in the background and waits for your next command.

## 2. See what is on the page

`ax` prints the page as an outline:

```console
$ navigera -s first ax --selector main
page "Practice shop" https://navigera.dev/practice/
- main:
  - heading "Practice shop" [level=1]
  - paragraph: A page to try navigera on. Nothing here is for sale, and nothing you type leaves your browser.
  - status: Your cart is empty
  - list:
    - listitem:
      - text: Blue mug $14
      - button "Add to cart: Blue mug" [ref=64]
    - listitem:
      - text: Desk lamp $39
      - button "Add to cart: Desk lamp" [ref=74]
    - listitem:
      - text: Wool blanket $62
      - button "Add to cart: Wool blanket" [ref=84]
  - heading "Your order" [level=2]
  - form:
    - textbox "Name" [required, ref=5]
    - combobox "Delivery" [ref=6] value="Standard" options: "Standard", "Express"
    - checkbox "Wrap it as a gift" [ref=7]
    - button "Place order" [ref=106]
```

Each line is something on the page. The ones you can click or fill in have a number, such as `[ref=74]`. Yours may differ.

## 3. Put something in the cart

Click the button for the desk lamp. You can give its number, as in `click 74`, or say what it's called:

```console
$ navigera -s first click --text "Add to cart: Desk lamp"
+ status: In your cart: 1 item
- status: Your cart is empty
```

navigera shows only what the click changed. The line with `+` is new on the page, and the one with `-` is gone.

## 4. Fill in the order

Name each field by its label:

```console
$ navigera -s first fill --label Name "Ada Lovelace"
ok
$ navigera -s first select --label Delivery Express
~ combobox "Delivery" [ref=6] value="Express"
$ navigera -s first check --label "Wrap it as a gift"
~ checkbox "Wrap it as a gift" [checked, ref=7]
```

A line with `~` is something that was there before and now reads differently. A plain `ok` means it's done, with nothing more to show.

## 5. Place it

```console
$ navigera -s first click --text "Place order"
+ status: Thank you, Ada Lovelace. Your practice order is placed.
```

The page says thank you. In a script, you'd wait for that before you go on:

```console
$ navigera -s first wait --text "order is placed"
{"waited_ms":1.0}
```

## 6. Take a picture, and close

```console
$ navigera -s first screenshot order.png
{"bytes":78346,"path":"/home/you/project/order.png"}
$ navigera -s first quit
{"bye":true}
```

Open `order.png` to see what the browser saw.

> [!TIP]
> Tired of typing `-s first`? Run `export NAVIGERA_SESSION=first` once. Every command in that terminal then uses the session.

## Where to go next

- [Sign in once, stay signed in](guides/sign-in.md), or [hand the agent your browser](guides/your-browser.md).
- [Check a page](guides/check-a-page.md) on a phone, in dark mode and on a slow network.
- [Give your agent the guide](agents/overview.md), so it knows all this too.
- `navigera help <command>` explains any command in your terminal, and [Commands](reference/commands.md) lists them all.
