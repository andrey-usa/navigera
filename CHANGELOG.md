# Changelog

What changed in each release of navigera, newest first. A speed links to the benchmark run it comes from, unless it was measured on one computer. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.23.11] - 2027-01-02

Fixes for lists read only by half on a busy machine, and for drags: faster, right in frames, and no second drag on a page that has its own.

### Fixed

- `ax`, `text` and the other reads could bring only the first half of a list that loads in two parts when the browser stood still around that time for a third of a second or more, as on a very busy machine: it sends no request then, and navigera took that for the end of loading. Such a gap doesn't count as silence now.
- `drag` of a draggable element took over 0.4 seconds, most of it waiting to see whether the browser had begun a drag. The page says so at once now, and it takes less than a tenth of a second.
- `drag` of an element whose page cancels the browser's drag to follow the mouse itself took over 5 seconds, and the page then got a second drag from navigera, with a drop that no user could have caused. It gets the mouse alone now, on every engine.
- `drag` inside a frame said `dropped: false` although the page had taken the drop.

## [0.23.10] - 2027-01-02

Fixes for pages whose clock stands still, for drags on Lightpanda, and for browsers that are slow to close.

### Fixed

- On a page whose clock stands still from the start, as in a test with `@sinonjs/fake-timers` or Playwright's `clock`, `click`, `dblclick`, `hover` and `screenshot --annotate` failed after 35 seconds, and a `wait` for something that never came took longer than its time. They work there as on any other page now. With Obscura a wait on such a page can still run over, because that engine makes its own timers of the page's.
- With Lightpanda each `drag` of a draggable element took over 5 seconds: navigera waited for a report of the drag, which that engine never sends. It takes less than a tenth of a second now.
- `quit --close-browser`, `show` and `hide` wait up to 30 seconds for a `--profile` browser to close, not 15, and when it still holds its profile then, the answer says what is left of it: its process, its DevTools port or its lock. A browser that crashed on its way out counts as closed at once on Linux and macOS; the lock it left behind was waited for before.

## [0.23.9] - 2027-01-02

Fixes for held keys, for buttons that exist twice, and for pages with timers of their own.

### Fixed

- A key held with `keydown` goes with everything until its `keyup`: clicks, double clicks, hovers, drags, the wheel and other keys, in every tab of the session. The page saw a click without Shift before, so selecting a range or adding to a selection could not be done. A second `keydown` of a key that is down counts as a repeat, and the `keydown` of Shift, Control, Alt or Meta itself says that the key is down, as on a keyboard. `reset` lets go of all keys.
- A click with Control (Command on a Mac) or Shift held, or with the middle button, opens a link in a new tab, and that tab is now one of the session's, as with any other link that opens one. With the middle button navigera said that nothing had changed.
- When a hidden element matched first and a visible one came later, `click`, `dblclick`, `hover`, `drag` and `fill` waited for the hidden one until their time was up. They take the visible one as soon as it shows.
- `wait --text` takes a line break, an indent or a no-break space on the page for a space, as `click --text` does. It did not find "Memory 416 GiB" where the page shows that on two lines.
- Of two elements that fit a role, a label or a text, the one in an open dialog is taken, not the one behind it that nobody can click. `--nth` counts as before.
- A page that replaced `setTimeout`, `setInterval` or their `clear` functions after navigera's first action on it lost its own with the next action, and the browser's were back. It keeps them now.
- With Lightpanda 1.0.12, each click still took about half a second longer where a page had replaced `setTimeout` with a bound function or a proxy. 0.23.8 fixed this for plain functions only.
- `start` could fail with "the connection to the browser closed" when the browser that sessions share crashed or was killed just then. It starts a new browser and goes on.

## [0.23.8] - 2027-01-01

Fixes for starts and crashes on a busy machine, and for `screenshot` right after a reload.

### Fixed

- A session with Lightpanda, Obscura or Moli could fail to start with "address already in use" when another program had the browser's port for just a moment, a connection of its own for example. The browser is started again on another port now, as it already was when the port stayed taken.
- `screenshot` right after a click that reloads the page could fail with "Not attached to an active page". It asks again a moment later now, as `goto` and `reload` always did.
- After the browser that sessions share had crashed or was killed, the next command could take over ten seconds on a busy Windows machine. Its session had joined the old browser's host, which waits for the browser to end and gave no answer until then. The host now says at once that its browser is gone, and the session starts a new one.
- On Windows `show`, `hide` or the start of a session could fail with "could not connect to the browser ... within 15 s" when Chrome had started and then stood still for a while, on a busy machine. It is waited for up to 30 s now.
- With Lightpanda 1.0.12, on a page that has replaced `setTimeout` (a test's fake clock for example), each click took up to a second longer. That version keeps the browser's own timer in another place, so navigera waited for the page's. (A bound function or a proxy in its place still took half a second: fixed in 0.23.9.)

## [0.23.7] - 2026-12-31

Fixes for Firefox and for sessions that start at the same moment.

### Fixed

- With Firefox 162.0, and several versions before it, on Windows a command could get no answer for 20 to 50 seconds, or fail, when other programs used the disk while Firefox started. It wrote a cache for its next start and did nothing else until that was done ([Mozilla's bug 2095840](https://bugzilla.mozilla.org/show_bug.cgi?id=2095840)). The profile navigera gives it has no next start, so it writes none now. That also makes each start of Firefox shorter, on every system.
- When Firefox takes over five seconds to start, the session's log says which step took the time, as it does for Chrome.
- On Linux, a session with Firefox or `--webdriver --bidi` ended with "the browser is gone" when navigera was paused while a command ran, with Ctrl+Z and `fg` for example. It goes on now, as a session with Chrome always did.
- Two sessions that start at the same moment with Lightpanda, Obscura, Moli or Safari could end up in one browser, without a word, when both were given the same port. The second one then lost its page as soon as the first one ended. A port now belongs to one session until its browser listens, and a browser whose port another program took gets a new one.
- When a `--webdriver` server had closed a connection it no longer needed, the next command could fail with "Connection reset by peer" (on Windows: "An existing connection was forcibly closed"). navigera looks at the connection first now, and makes a new one. A request that a server took and never answered isn't sent a second time.

## [0.23.6] - 2026-12-30

A tab behind another one, or in a minimized window, now works like one in front. `vitals` waits for what the page is still loading.

### Added

- When a browser takes over five seconds to start, or to come back after a crash, the session's log says which step took the time.

### Fixed

- In a tab that nobody sees, `hover` and `mouse move` took five seconds, and whatever a page does with its next frame never came: pictures that load as you scroll to them, the end of a fade, a counter that a click starts. All of it works there now, about as fast as in front, and the page still sees that it is hidden.
- `screenshot` of an element or of the full page often got no answer in such a tab. It takes about 0.07 seconds now, like a plain `screenshot`, which took 0.43.
- `vitals` right after `goto` measured too early. On a page whose largest picture took 1.5 seconds it said `"lcp": 20`, that of the line of text above it. It waits for the page's data, and then for its pictures and fonts, up to three seconds each. A note names what is still on its way.
- A list that a page loads in two parts was read half when its first answer took over a second. `ax` waits for the second part now, as it always did after a quicker answer.
- On a `data:` page with a space in its address, each action read the page twice.
- A click on a button that the page wires up a moment later is sent again. On a machine that stood still for part of a second, that second click never came.

## [0.23.5] - 2026-12-30

After a slow answer, each click says what it changed or what is still open. `vitals` and `set viewport` wait for the page.

### Fixed

- `vitals` right after `goto` could say `"fcp": null, "lcp": null`, because a page is loaded a moment before the browser has painted it. It waits for the first paint now, up to a second.
- When a page stops coming halfway, Chrome sometimes shows nothing of it, though the message promised a part. The message now says "a part of it at most".
- Over classic WebDriver, `set viewport` could fail on macOS with "the browser's window gave a viewport of 800x800, not 800x600", because it measured the page while the window was still changing. It waits for the window now, and sizes it once, not twice. `set viewport off` waits for the page too, so the next command finds it at its own size.
- On a page whose answers take three seconds or longer, a click right after the last answer could say neither what it changed nor that a request was still open. From the third such click on, no command there said so. Each click and each read has the data now, or names the request, if the page sends it right after the click.

## [0.23.4] - 2026-12-29

One `click` is one click, also on a page that keeps the mouse to itself.

### Fixed

- A page that keeps all mouse events to itself, such as a drawing board or a focus trap, got three clicks for one `click`. It gets one now.
- On a busy machine, the first command after `start` could be told that another command was running on the session, when none was.

## [0.23.3] - 2026-12-28

A page opens when a part of it is behind a login, and a command ends at its own limit when a site or a page doesn't answer.

### Fixed

- A page got stuck when a part of it was behind a name and a password: a picture, a frame, a script or a `fetch`, often from another site. Chrome opened a window for the login, which nobody sees in a headless browser. `goto` failed after 35 seconds, and no click or key reached the page. The page goes on without that part now, after about half a second, and a note names the request and the command that gives the login. The same when a proxy asks. Chrome's headless shell opens no such window, but said nothing of the missing part. The note comes there too.
- Some servers never ask the same way twice, as is usual with Digest logins. There Chrome keeps its window the first time. `goto` says so after two seconds, and works when you run it again.
- After a page whose site asked for a login, Chrome could load the next page twice. A link that is good for one visit was used up by then. The next page is asked for once now.
- A click that opened a new tab could take five seconds when the page wrote that tab's content itself (`window.open()` and `document.write`). It takes no longer than any other click now. A new tab whose server doesn't answer was lost after 30 seconds, and nothing said so. It is there now, the answer names the site, and the click's `--timeout-ms` counts. When a new tab doesn't open, the note gives the reason.
- `back` and `forward` right after a page that failed to load ended with `Not attached to an active page`. They work now.
- After a click on a link to a site that doesn't answer, a command with its own limit could take far longer than that. `get text --timeout-ms 300` took 70 seconds, and so did `is`, and `wait` took 35. They end at their limit now, and a `wait` says which site it waits for. `url` and `title` answer at once then, with the page that the tab still shows, where `url` took 35 seconds and gave an empty address.
- The same with a page whose own script never ends. A command that reads the page ends 5 seconds after its own limit at the latest, not after the session's 35 seconds. `url` still gives the address, and a note says that the page doesn't answer and how to end the script. A `wait --ms` takes the time you gave it.
- A `screenshot` taken while the tab waits for a site shows the page before it. The answer says so now.
- Over chromedriver with WebDriver BiDi, `network --har` and `network <n>` could wait 30 seconds for a body that never came, and a HAR waited that long for each. It happened with an answer sent as `Cache-Control: no-store` that the page doesn't read. navigera now gives a body one second from its request on. One that takes longer is left out of the HAR, and `network <n>` says why.

## [0.23.2] - 2026-12-27

Over chromedriver, `network` lists the page that a redirect led to.

### Fixed

- Over chromedriver with WebDriver BiDi, `network` could leave out the page that a redirect led to, and show the redirect itself with that page's status. On Chrome 159 and later the driver often reports nothing at all about such a request. navigera takes it from Chrome's own event now. That costs a page about 0.1 ms a request, from the session's first `network` on. The browser keeps no body of such a request. `network <n>` says so at once, where it used to wait 30 seconds first.
- Installed from npm in the first minutes after a release, navigera could be missing its binary, and every command said `no prebuilt binary`. npm had served `navigera` before the package for your system. `navigera` is published last now, once npm serves the others.

## [0.23.1] - 2026-12-27

The first click after you typed waits for what it does.

### Fixed

- The first click after you typed took the field's own `change` event for its effect and answered too early. A result that the page shows a moment later, such as "Saved" after a tenth of a second, was missing from the answer every time, and a button that does nothing got an `ok`. The click waits for its own effect now, as it does without typing.
- `errors` and `console` could leave out an error that the page threw just before, when the page was busy. They wait for it now, a second at most. When the page is too busy to answer by then, a note says that something may be missing.
- After `errors` had listed an error, the next command announced the same one again. Each is told once now.

## [0.23.0] - 2026-12-26

Slow data is waited for every time, and a request that is still open is named. navigera works behind a proxy that wants a login, and `--allow-domains` holds there too. Files go to and from a browser on another machine.

### Security

- A key in the path of a cloud browser's address, as in `wss://browser.example.com/KEY/session`, was printed by `start`, `status` and errors, and kept in the session's files. It no longer is. Neither is a key in an address with a slip in it, such as a missing `wss://`.
- A hostile browser that you attached to could name a download so that another file of yours was moved into your download folder. No such name leads out of the folder now.
- On Linux, a session that you started with a proxy in the environment could go out without it, and nothing said so. That happened when another session had started its browser without that proxy. The same went for a network of its own (`ip netns exec`), a time zone in `TZ` and a language in `LANG`. Sessions share a browser now only when all of these are the same.
- `--allow-domains` covers everything a page sends behind a proxy too, as in some sandboxes for agents. Until now it covered only the pages and what they load there. On Linux navigera finds the proxy by itself, elsewhere [you name it](https://navigera.dev/guides/allow-domains.html#behind-a-proxy).

### Added

- `upload` works in a browser that can't read your disk: one in the cloud, on another machine or in a container. navigera sends it what is in the files, up to 50 MB. Until now a page in Chrome got an empty file, and `upload` reported success.
- `wait --download` brings the file here when the browser saved it on another machine, up to 50 MB.
- For Rust programs that use navigera as a library, `Driver::run_op_until` ends a command at the time you give, whatever its own limit is.

### Fixed

- Behind a proxy that wants a login, no page opened, and the error said that the site asked for it. navigera now gives the proxy the name and password in its address, as in `https_proxy=http://ada:secret@proxy.example.com:3128`. When a proxy wants a login or refuses a site, the error says so.
- One request that took over 3 seconds made navigera ignore its address for the rest of the session. A site that gets all its data from one address, as with GraphQL, was then read before the data came, and nothing said so. Slow data is waited for each time now.
- A click or `ax` could show a page without its data and not say so: when the data came just as the wait ended, when one slow request followed another, and on the second read. The output now names the request that is still open each time.
- Only the first save to an address was waited for when the server answers saves with no content. Every `PUT`, `PATCH` and `DELETE` is now, and every `POST` that a click sends to the page's own site.
- `wait --download` and `downloads` gave no path for a file that your own browser saved. They do now.
- A time below zero, as in `--timeout-ms -1`, ended the session. Now it is an error that says which times are taken: 0 to a day.
- `downloads --dir` made every download fail in a browser that couldn't write to that folder. It saves in one of its own now, and `wait --download` brings the file into yours.
- On Lightpanda, a click whose script opens another page could return the page being left: 7 of 10 times when navigera and the browser shared one processor core. It returns the new page now.
- `set locale` changed number and date formats only. A site now also hears that you want the page in that language, through `navigator.language` and the `Accept-Language` header.
- `errors`, right after you typed and clicked, could say `(no errors)` although the click's script had failed: Chrome tells of it some milliseconds later. `errors` and `console` wait for that now.
- A session whose folder was deleted while it ran, as happens with a test's temp folder, never ended and kept its browser open. If a new session was started at the same path, the old one's time limit ended that one instead. Now the old one ends by itself.
- When one session hung, the others that share its browser could wait up to 5 seconds, and the hung one lost its pages. The others go on at once now, and it finds its pages as they were.
- A `screencast` that you stopped right after a click left out what the click had done, and a tab that a click opened wasn't recorded at all. Both are in now, and every recording begins with what the page showed at the start. A hidden tab, behind another one or in a minimized window, is recorded too.
- `fill` on a button or a checkbox did nothing and said `ok`. It is an error now, and for a checkbox it names `check`.
- `type`, `press`, `insert-text` and `screenshot` took their options only after the text, the key or the file. `type --label Name Ada` works now.
- On Lightpanda 1.0.10, `ax` listed what a web component holds twice.
- When a page broke off halfway, `goto` waited its whole limit, 35 seconds by default, and suspected a slow part of the page. It says at once now that the page stopped coming.
- When a page never came, for example because its server had stopped, `reload`, `back` and a click on a link said `ok` on the browser's error page. `reload`, `back` and `forward` are errors now, and after a click a note names the page and the reason.
- When a site took the connection and sent nothing, the messages blamed the browser. They name the site now. After a `reload` or `back` that gives up, the tab answers again at once: before, each later command waited for that site too.
- `reload`, `back`, `forward` and `tab-new` paid no attention to `--timeout-ms`. It is how long they wait for the page now, as with `goto`.
- `show` with a Chrome build that has no window (`chrome-headless-shell`) restarted the browser and said `visible: true`. It says now that there is no window, and leaves the session as it is.
- A command without its element, such as a bare `click`, ends with exit code 2 and its usage, as other incomplete commands do.
- `state save` kept the localStorage of the sites in open tabs only. If you were signed in to two sites through localStorage, the file lost one of them, and nothing said so. It keeps every site the session has been on now. So do `show` and `hide`.
- With no locale set, as in many containers, Chrome lost a file whose name has an accent or isn't in Latin letters, and `upload` reported success.
- `upload` reported success for two files in a field that takes one, and for a folder in a field that takes files. Both are errors now.
- `upload` gives a link its own name, not that of the file it leads to.

## [0.22.0] - 2026-12-25

Passwords stay out of what navigera prints, `--allow-domains` covers what a page could still send, and clicks say more of what changed. The docs are written anew.

### Security

- `--allow-domains` now covers every way a page has to reach another site: WebSocket, WebRTC, WebTransport, shared and service workers, and pages that Chrome loads ahead of time. Until now it checked only what a page opened and loaded, and Chrome still looked up the names of refused sites. [Where it covers less](https://navigera.dev/guides/allow-domains.html#where-it-covers-less), `start` and `status` say so.
- `show`, `hide` and a browser crash dropped the list, so the session could then go anywhere. It keeps the list now.
- `history` printed the passwords you had typed into a page. It shows `***` for a password or a one-time code, however you named the field. The error of a failed `batch` step no longer quotes the text the step was to type.
- A password in an address, as in `https://ada:secret@staging.example.com`, was printed by `goto`, `url`, `ax`, `tab-list`, `network`, `history` and errors, and written to HAR files. It no longer is. `NAVIGERA_CDP_TRACE` leaves out passwords and typed text too.
- A site behind basic auth that refused your password got it some 20 times, enough to lock an account. It gets it once now, and navigera says that it was refused.

### Added

- `set credentials <user> <password> <site>` signs in to one site behind basic auth, and no other site gets the login. Until now every site that asked got it, as it still does when you name none.

### Changed

- The docs have a short page for each task, and every example is a command that was run, with what it printed. New pages show how to sign in, run several agents, see a page as its users do, mock an API and keep a session to some sites. The reference explains [every error message](https://navigera.dev/reference/errors.html).
- The docs look like the start page, light or dark with your system.
- The README and the docs say what Chrome, Lightpanda and Moli are each good for. "Experimental" means navigera's support for a browser, not the browser.
- The benchmark pages open with a summary and list [every measure that another tool won](https://navigera.dev/benchmarks/losses.html). They compare tools on the same browser only.
- `--engine lightpanda`, `moli` and `obscura` start sooner. A cold start on Lightpanda takes 0.03 s ([run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073)), from 0.11 ([run 51202741128](https://github.com/andrey-usa/navigera/actions/runs/51202741128)).
- The npm, PyPI, Homebrew and Scoop packages point to [navigera.dev](https://navigera.dev/).
- This changelog is shorter: what changed for you, in a sentence or two. The [long version](https://github.com/andrey-usa/navigera/blob/v0.21.0/CHANGELOG.md) stays with release 0.21.0.

### Fixed

- A click that brings the same page back, as a failed sign-in does or a cart after you remove an item, prints what changed. It printed `ok`. A note says that [the page loaded again](https://navigera.dev/reference/output.html#when-the-page-loads-again), and the refs from the last `ax` go on working.
- An action whose answer comes before its page does, such as an order that is saved and then confirmed on the next page, prints where it led. It could print every line of the old page as gone.
- After a link within the page, a download, or a script that changes only the address, the next action printed `ok` whatever it changed.
- `click --until-gone` goes on when each batch changes the address. It stopped after the second click.
- A ref names an element only on the page it was printed for. After you went on to another site, an old ref could press whatever had that number there.
- `screenshot --annotate` draws the ref of each element. It left out those with a state: a ticked box, an open menu, a disabled button.
- A read after a click waits up to 3 s for what the click asked for. It gave up after 1 s, and could print "Loading...", or `ok` as if nothing had changed ([run 51518579984](https://github.com/andrey-usa/navigera/actions/runs/51518579984)). When the click opens a request that the server holds open, one read takes 3 s, once for each address.
- A page that says it is loading is waited for, up to 3 s, on every visit.
- A read that stops waiting says for which request: `still open after 3.0 s: GET /api/orders`.
- `a11y` and `pdf` wait for the page's data, as `ax` and `screenshot` do. `a11y` could report no problems because it had checked a page that was still loading.
- A tab that a link or a script opens has your settings from its first request: headers, user agent, device, language, time zone, dark mode, mocks, a login, init scripts, the clock. They came after its first page had loaded. On Moli, `--allow-domains` now covers these tabs too.
- After a click that opens a tab which closes at once, as one for a file does, the output says where the session is. It could name the tab that was gone.
- A page that sent hundreds of events at once could leave a request, a dialog or a new tab waiting for navigera for good.
- `url` and `get url` always print the address. They said `ok` when the page hadn't moved.
- An answer read just as one page took the place of another could have an empty address and title. It has the new page's now.
- `wait --gone` that gives up says what is still there.
- `show` and `hide` keep the session's settings: mocks, device, time zone, dark mode, init scripts, the page's clock, the answer to dialogs, and `set credentials`. A browser crash keeps them all too. It lost the mocks, the answer to dialogs and the credentials.
- After `state load`, a sign-out didn't hold: the next page had the token in `localStorage` again. Values from the file are put back once now, and win over older ones in the session, as its cookies do. They no longer come back after `reset`, or replace a newer value after a crash.
- A page opened with a login in its address couldn't load its own data, because Chrome refuses a script's requests there. navigera signs in and then opens the plain address, on Lightpanda, Moli and chromedriver as well. Obscura signs in too, but not for a script's requests.
- After a second `set credentials` for the same site, the browser stayed signed in as the first user.
- `http` sends the login you set for a site. It got a 401 from a site the page was signed in to. It also takes an address without the beginning, such as `localhost:3000/api`, as `goto` does.
- A page behind basic auth says so, and which command signs you in.
- `route` did nothing on Obscura, though it said that the rule was set.
- `init-script` listed the `localStorage` values that `state load` had put back, sign-in tokens included.
- Stopping navigera stops the browser it started. Lightpanda, Moli, Obscura, and Chrome with `--transport ws` kept running after Ctrl-C or when an MCP client killed its server, and so did one whose start was refused. On macOS, `kill -9` still leaves it.
- A browser leaves nothing in the temp folder. Moli's cookies and saved pages stayed there after every session. So did a lock folder from Chrome, a log from Lightpanda, Moli and Obscura, and an empty folder for downloads. What a killed session left goes at the next start, on macOS and Windows too.
- The error after a crash of Lightpanda, Moli or Obscura quotes the last lines the browser printed, as it does for Chrome. `NAVIGERA_CHROME_LOG` keeps all of them.
- `network` says `not on --allow-domains` for a request the list refused. It said `route`.
- `network` over chromedriver's BiDi with Chrome 159 could leave out a request that had just been answered.
- On Obscura 0.2.9, `ax` printed a page with a frame inside itself, again and again.
- The docs were wrong on four points: where navigera looks for a browser, how long a read waited (1 s, not 5), `Runtime.enable`, which navigera does send, to hear a page's console and errors, and what `--allow-domains` stopped.
- The privacy policy said that navigera never takes a password from the command line. It does, and the policy now says how to keep it out of your shell's history.

## [0.21.0] - 2026-12-23

Shorter output for agents, faster steps after a read, and the docs at [navigera.dev](https://navigera.dev/).

### Security

- On Lightpanda 1.0.9 and later, a link that opens a new tab can send its first request before `--allow-domains` has checked it ([Lightpanda issue 5209](https://github.com/lightpanda-io/browser/issues/5209)). On 1.0.10 navigera closes such a page at once and tells you that the request may have gone out. Where nothing may leave the list, use Chrome or Lightpanda 1.0.8.

### Changed

- The default output says the same in fewer words. A table row, a paragraph with links and a box with one line in it take one line each. `start` prints only the session's name, and `goto` leaves out the address you gave it. Together with the shorter skill, an agent on seven tasks read 18% fewer input tokens and took 12% fewer turns ([before](https://github.com/andrey-usa/navigera/actions/runs/51185324678), [after](https://github.com/andrey-usa/navigera/actions/runs/51185328941)).
- The skill is shorter, closes a consent banner first, and no longer asks for `quit`: an idle session ends by itself. That saved another 6% of the turns ([before](https://github.com/andrey-usa/navigera/actions/runs/51194778704), [after](https://github.com/andrey-usa/navigera/actions/runs/51194839601)).
- A command that needs an open page, such as `fill`, `click` or `ax`, is refused when you name no session, and the error says how to start one. It used to run in a blank browser of its own.
- A change in a table is told row by row, each with all its cells.
- After a read, the next click takes 8.8 ms, from 9.4, and the next read 4.7 ms, from 5.3 ([run 51075354828](https://github.com/andrey-usa/navigera/actions/runs/51075354828)).
- The docs moved to [navigera.dev](https://navigera.dev/), which also serves `install.sh` and `install.ps1`.

### Fixed

- A click reports an error that the page threw after the server's answer, such as a sign-up form answered with 400. A dialog or a new tab that opens that late is reported too.
- `wait --text` finds a control by its name, as `click --text` does.
- An element no longer turns `clickable` because navigera clicked it. Clicking another button after that is faster too: 8.5 ms, from 19.8 ([run 50920818904](https://github.com/andrey-usa/navigera/actions/runs/50920818904)).
- When a menu opens under the mouse, the output no longer says that nothing changed.
- On Lightpanda 1.0.10, links that open a new tab work again ([run 50495300424](https://github.com/andrey-usa/navigera/actions/runs/50495300424)).

## [0.20.0] - 2026-12-19

Faster reads and clicks, mostly on a page that was read before.

### Changed

- A click right after typing doesn't wait for Chrome's next frame any more: 14.2 ms, from 23.4. Filling in and sending a form in one call takes 17.5 ms, from 24.8 ([run 49573905588](https://github.com/andrey-usa/navigera/actions/runs/49573905588)).
- After a change, navigera prints only the changed parts of the page anew. Reading a page again takes 5.2 ms, from 7.1 ([run 49700606643](https://github.com/andrey-usa/navigera/actions/runs/49700606643)).
- A second `ax` on a large page with a submit button reads only what changed: 6.5 ms, from 15.2 ([run 49202099061](https://github.com/andrey-usa/navigera/actions/runs/49202099061)).
- Pages of up to 800 nodes are read from Chrome's snapshot, as larger ones were. An article of 400 nodes took 6.6 ms, from 23.7, on one computer ([how it was measured](bench/profile/README.md#small-pages-read-from-the-snapshot)).
- The first `ax` of a page does a third less work ([how it was measured](bench/profile/README.md#ax-on-a-chrome-page)).
- On Firefox, Safari and other WebDriver servers, reading an unchanged page again is about 3 ms faster ([run 50198674494](https://github.com/andrey-usa/navigera/actions/runs/50198674494)).
- `fill` takes one round trip less, and so does a `fill` before another step of a `batch`.

### Fixed

- On Linux and macOS, a program that read the output of `start` to its end could hang for up to 10 minutes, because the session kept the pipe open.
- After an action, the output names the right element when several read the same, such as two "Delete" buttons. It could say that a ref was gone when it was still there.
- After a browser crash, a session gets back the localStorage of a tab that was too busy to be read at the last snapshot. `status` counts such tabs in `storage_snapshot_missed_tabs`.
- Lightpanda 1.0.9 and 1.0.10 don't tell navigera about a page that a link opens in a new tab, so it can't be followed there. The docs say so now.
- serde 1.0.230 replaces 1.0.229, which its authors withdrew.

## [0.19.1] - 2026-12-07

### Security

- A page could end the session: an `eval` that returned a crafted object of 1.7 MB overflowed navigera's stack (RUSTSEC-2026-0649 and RUSTSEC-2026-0650, fixed in serde_json 1.0.157). The `eval` now fails with an error, and the session goes on.

## [0.19.0] - 2026-12-05

Error pages and bot checks are called by name, web components are read in every browser, and large pages are read much faster.

### Added

- When the page you get isn't the one you asked for, the answer says so: `status` for an error page (404, 500) and `challenge` for a bot check (Cloudflare, Vercel, AWS WAF), with a note on what to do. `goto` used to answer as if all was well.
- A plugin for the Claude plugin directory, in `plugin/`. It teaches navigera's own browser only, and downloads nothing.

### Changed

- On Linux and macOS, navigera and Chrome exchange binary messages (CBOR) in place of JSON. The first `ax` of a page with 60,000 elements takes 527 ms, from 790, and of a product listing 21 ms, from 25 ([run 47196876508](https://github.com/andrey-usa/navigera/actions/runs/47196876508)).
- `ax --selector` reads only the part you ask for. It used to read the whole page first.
- `ax` stops at its line limit on a page that is one long list of rows. Reading a very large one again takes 49 ms, from 87 ([run 47026860922](https://github.com/andrey-usa/navigera/actions/runs/47026860922)).
- A click makes fewer trips to the page, and sends its script only once. The first click after a `fill` takes 7.4 ms, from 8.9 ([run 46640250314](https://github.com/andrey-usa/navigera/actions/runs/46640250314)). A later click on a page of 60,000 elements takes 50.9 ms, from 57.7 ([run 45942016287](https://github.com/andrey-usa/navigera/actions/runs/45942016287)).
- On Firefox the first `ax` of a page takes 26.1 ms, from 28.7 ([run 46711016503](https://github.com/andrey-usa/navigera/actions/runs/46711016503)). Safari and other WebDriver servers use the same code.
- A screenshot of the window uses Chrome's fast PNG encoding: 17.4 ms ([run 45918635350](https://github.com/andrey-usa/navigera/actions/runs/45918635350)), from 28.7 ([run 45916330375](https://github.com/andrey-usa/navigera/actions/runs/45916330375)). The files are 1.2 to 1.4 times larger, and more than that on gradients. A picture of the full page or of one element keeps the smaller encoding.
- The Linux program reserves less memory when it starts, which some machines charge for: an `eval` on GitHub's runner takes 1.1 ms, from 1.6 ([run 45911059272](https://github.com/andrey-usa/navigera/actions/runs/45911059272)).
- Moli 1.1.28 and later start with `--realtime`, so navigera needs no screenshot to learn where things are. `text` of a page with 4,509 nodes takes 12.6 ms, from 125.9. `goto` of a small page got slower: 13.7 ms, from 5.6 ([run 45954451657](https://github.com/andrey-usa/navigera/actions/runs/45954451657)).
- When Moli, Obscura or Lightpanda exits while it starts, the command fails at once and shows its last output. It used to wait 60 s.
- When `start` gives up on a session, it shows the last 20 lines of the session's log.

### Fixed

- `text` includes what open shadow roots show, such as the buttons in a web component. So does `ax` on Firefox, Safari and WebDriver servers.
- A very large answer from the browser ended the session when it came over a WebSocket. The limit is now 256 MiB, from 16, and the log says how large the message was. Chrome's pipe had no limit, and now has the same one.
- `quit --close-browser` waits until the browser has written its profile. A copy made right after it could lack the cookies. If the browser is still open after 15 s, `quit` says so.
- A shared browser closes when the folder with its socket is gone. It used to run until it was killed.
- `network` over chromedriver 158's BiDi could show a redirect's status on the page it led to.
- A screencast's length is never shorter than the time of its last frame.
- When a browser refuses an address, the error names that browser. On Lightpanda it said "Chrome".

## [0.18.0] - 2026-11-25

Two more browsers, Moli and Obscura, and a click that tells you when a form wasn't sent.

### Added

- When the browser holds a form back because a field fails its checks, the click says so in `not_submitted`, with the first three fields and the browser's message for each. It used to answer `ok`. Enter in a field does the same.
- `--engine moli` and `--engine obscura` (experimental): two headless browsers that open tabs and lay pages out. navigera works around what they answer differently from Chrome, and [their page](https://navigera.dev/concepts/obscura-moli.html) says what remains.
- CI tests Lightpanda's newest stable release again. Lightpanda 1.0.5 fixed the layout bug that had kept it out.

### Changed

- `--engine` refuses a name it doesn't know. A misspelled one used to start Chrome without a word. Capitals don't matter any more.
- Enter in a form's field doesn't wait for a new page when none can come, as in a single-page app. That saves 150 ms.
- Over MCP, each tool says whether it only reads or can change something, so your app can ask you before the second kind. `browser_navigate` and `browser_scroll` say that they destroy nothing, so an app may stop asking before those.
- Seven MCP tool descriptions say when to use which tool, and `browser_more` names all the tools it lists.

### Fixed

- A screenshot of an element or a full page that took Chrome over 400 ms could leave later screenshots blank ([run 45213089403](https://github.com/andrey-usa/navigera/actions/runs/45213089403)).
- On Lightpanda, `click --until-gone` waits for a button that is disabled for the moment, and stops at a click that changes nothing. It could go on for 50 clicks.

## [0.17.0] - 2026-11-21

`network` and `screencast` on Firefox.

### Added

- `network` works on Firefox and other WebDriver BiDi servers, with the same list and options as on Chrome. It starts to listen at the session's first `network`, because listening slows pages down: one with 300 images took 582 ms with it and 191 without ([run 44921449861](https://github.com/andrey-usa/navigera/actions/runs/44921449861)).
- `screencast` works there too. These browsers send no pictures by themselves, so navigera takes them: ten a second while the page changes, down to one a second while it stands still.

### Fixed

- `network` keeps at most 16 KiB of an address, a body or a set of headers, and says what it cut. A page could make it keep and print megabytes.
- A request that was redirected no longer shows the body of the page it led to.
- On Firefox and over BiDi, requests held by a `route` rule and open dialogs are answered during a `wait` too.
- In a Firefox you attached to, `route` rules cover tabs that open after the first rule.

## [0.16.0] - 2026-11-20

Emulation and downloads on Firefox, and clicks that wait for single-page apps.

### Added

- On Firefox: `set locale`, `set timezone`, `set media dark|light`, `set ua`, `set offline`, `set geo` and `set device`. A device there has the phone's screen and user agent, but no touch. In a Firefox you attached to, these change only navigera's own tabs.
- On Firefox: `downloads` and `wait --download`.

### Changed

- `check` and `uncheck` answer `ok`, or `{"changed":false}` when the box was already so. A link to a part of the same page shows only that part: `url=#/active`.
- Chrome needs one process less on Linux and Windows, because its network service runs inside the browser process. It stays apart on macOS, and where an administrator turned on the sandbox for it.
- `text --grep` on 2.8 MB of text with accents takes 74.6 ms, from 115.5 ([run 44362320763](https://github.com/andrey-usa/navigera/actions/runs/44362320763)).

### Fixed

- `set geo` in your own Chrome doesn't grant the location permission any more. Chrome's grant covered every site in your own tabs until navigera quit. A page now asks you, as usual, and `set permissions grant geolocation` grants it when you want that.
- A click or Enter on a link to a part of the same page, such as `#/completed` in a single-page app, answers once the page has shown it. A read right after it could see the old view.
- A click that came just before the page's code was ready is sent again in more cases.
- A button under a loading overlay was reported as covered on a second visit to the page.
- `wait --download` takes the next download that no earlier wait took. It could answer at once with an old file.
- Half an emoji in a page, as a script that cuts text can leave it, made `ax`, `text` and `eval` time out. It now comes back as `�`.
- `set device off` and `set viewport off` answer once the page has its own size again. They also give back the user agent you had set, and over classic WebDriver the size of each window.
- Over WebDriver BiDi, `set viewport` and `set device` size every tab of the session.
- A shell script that reads an answer with `out=$(navigera …)` was taken for two programs in one session.
- `serve` takes `{"op":"reset"}`. Only `Reset` worked.

## [0.15.0] - 2026-11-17

Firefox and Safari learn most of the commands Chrome has, and navigera can work in a Firefox you have open.

### Security

- `--allow-domains` is refused with Firefox, Safari and `--webdriver`, because the list had no effect there.
- The Firefox that navigera starts checks a site's certificate, as Chrome does. It used to accept any. For a test site without a valid one, add `--capabilities '{"acceptInsecureCerts":true}'`.
- A WebDriver server can no longer make navigera use hundreds of megabytes with one crafted answer.

### Added

- `--attach firefox` (experimental): navigera works in your running Firefox, in a window of its own. Start that Firefox with `--remote-debugging-port`.
- `--attach`, `--auto-connect` and `--from` know Vivaldi, Opera and, on macOS, Arc.
- On Firefox, Safari and other WebDriver servers: `upload`, `drag`, `mouse`, `keydown`, `keyup`, `storage`, `set viewport`, `pdf` (not in Safari) and `ax --grep`. Over BiDi also `init-script`, `route` and `unroute`.
- `scroll down`, `scroll up`, `scroll top` and `scroll bottom`, the way agents write them.
- A [privacy policy](https://navigera.dev/project/privacy.html) and [terms of use](https://navigera.dev/project/terms.html). navigera collects nothing.

### Changed

- On Firefox a click that stays on the page takes 8 ms, from 52, and `ax` of a page with 500 cards 22 ms, from 37 ([run 44142518208](https://github.com/andrey-usa/navigera/actions/runs/44142518208)).
- `ax --grep` prints a match together with what it belongs to: the other cells of its row, or the title above a search result's text.
- `ax` shows where a search result leads, not the search engine's redirect. This works for Google, Bing and DuckDuckGo.
- `ax` prints a name or a text whole when it is at most a fifth over the limit.
- On Firefox, Safari and WebDriver servers, `wait` gives up after 5 s, as on Chrome (it was 35 s). `scroll` moves 800 pixels (it was 600) and says where the page is.
- When Safari is slow to start, or its driver exits, navigera tries again.

### Fixed

- `eval` reports the error your code threw. A bad selector or bad JSON was taken for a mistake in how the code was written, and the code could run twice.
- On WebDriver servers, `eval` takes arrow functions, `await` and several statements, as on Chrome.
- `ax --grep` searches long names and texts to their end. It also finds `nodejs\.org`, written as a regular expression, and no longer crashes on a word that starts with an emoji or a Chinese character.
- With chromedriver, a click after the page had opened a tab took 5 s. It takes 32 ms ([run 44142518208](https://github.com/andrey-usa/navigera/actions/runs/44142518208)).
- `screenshot --annotate` checks that its labels are in the picture, and fails if they still aren't after three more tries. On macOS one picture in 100 came without them ([run 43971629669](https://github.com/andrey-usa/navigera/actions/runs/43971629669)).
- A command was sometimes told that another one was running when none was.
- `--attach` gives up on an address that is no browser after 30 s or 16 MB. A slow WebDriver server is given up on when the time you set is over.
- `navigera profiles` lists Chrome Dev once on Linux.

## [0.14.1] - 2026-11-15

Small things that agents stumbled over.

### Changed

- `ax --grep` and `text --grep` take grep's own options (`-i`, `-E`, `-F`, `-n`, `-A`, `-B`, `-C`) and `a|b` for either word.
- `ax --grep` works together with `--selector`.
- `--selector banner` finds the part that `ax` prints as `banner`, and so do other role names that are no HTML element. It used to wait 5 s and fail.
- When a `fetch` in `eval` fails, the error says why. For another site's API it points to `http`, which isn't held back by CORS.
- When something covers the element you click, the error gives the command for each button on the cover.
- The Claude Code plugin has a version and an icon, and changes only with a release.
- The agent benchmark can run Claude Code, with each tool installed the way its users get it.

### Fixed

- `install.sh` in Git Bash, MSYS2 and Cygwin installs the Windows program. It used to ask for a Rust toolchain.
- When the install folder isn't on your `PATH`, `install.sh` also shows the full path to run.

## [0.14.0] - 2026-11-14

Firefox and Safari, as an experiment, and any DevTools command.

### Added

- `--engine firefox`, `--engine safari` and `--webdriver <url>` (experimental). `ax` prints the same outline as on Chrome, and a command that only Chrome has says so.
- `cdp` sends any command of the Chrome DevTools Protocol, for what no navigera command covers. `--listen` collects events, and `--list` shows what your browser knows. It is refused in a session with `--allow-domains`, and over MCP unless `NAVIGERA_MCP_ALLOW_CDP=1` is set.

### Security

- navigera limits how much a WebDriver server can send, and never shows the key in the server's address.

## [0.13.1] - 2026-11-13

### Changed

- A browser that navigera starts sends Google two requests less: one for on-device AI models, one for the address bar's AI mode. No setting of Chrome 153 turns off the last two, for the account list and for the messaging service.

### Fixed

- `sessions` on Windows could count another session's browser in a session's memory.

## [0.13.0] - 2026-11-13

A Claude Code plugin, and fewer trips to the browser for each action.

### Added

- A Claude Code plugin: `/plugin install navigera --marketplace andrey-usa/navigera`.

### Changed

- An action makes fewer round trips and sends its script only once, and a `batch` repeats less between its steps.
- A click on a page that stands still doesn't wait for another frame, except on macOS.
- Two fills, a click and a read in one call got faster three times, each time measured against the build before on the same machine: 46.4 ms, from 53.2 ([run 43369682011](https://github.com/andrey-usa/navigera/actions/runs/43369682011)), 44.1 ms, from 60.6 ([run 43393635223](https://github.com/andrey-usa/navigera/actions/runs/43393635223)), and 26.3 ms, from 39.4 ([run 43491069940](https://github.com/andrey-usa/navigera/actions/runs/43491069940)).
- `fill` takes 6.2 ms, from 7.3 ([run 43383430698](https://github.com/andrey-usa/navigera/actions/runs/43383430698)).
- A browser that navigera starts no longer asks Google for the time or connects to the search engine at its start.
- A visible window doesn't open with Chrome's search engine choice or its "restore pages?" bubble.

### Fixed

- On Chrome 159, `webmcp-call` calls the very tool that `webmcp-list` showed, not one that has taken its name since.

## [0.12.0] - 2026-11-12

Search a page for words, call an API as the user who is signed in, and no second AI model.

### Added

- `ax --grep` and `text --grep` print only the parts of a page that mention your words. An agent that looked for one fact in a large docs index took 6 turns, from 10.5, and 57% less time ([before](https://github.com/andrey-usa/navigera/actions/runs/42978179657), [after](https://github.com/andrey-usa/navigera/actions/runs/42978184533)). Tasks on small pages stayed the same.
- `http` sends a request with the browser's cookies, for an API that the page itself can't call. The cookies are never printed.
- `click --until-gone` presses a "Load more" button until it is gone, at most 50 times.
- `--attach wss://…` connects to a browser in the cloud, through your proxy if you have one (`HTTPS_PROXY`, `NO_PROXY`).

### Changed

- Actions that follow each other in a `batch` report once, together, at the last of them.
- `text --selector` puts each item of a list on a line of its own, as people see it.

### Fixed

- On Chrome 159, an `eval` that only reads doesn't count as an action any more.
- `click <ref> --until-gone` on a button that removes itself never came back.
- After a crash of the shared browser, cookies and localStorage come back even when a slow tab had stopped the last snapshot.
- When the shell takes `#items` for a comment, the error says to put the selector in quotes.
- `--attach` with an address that is no browser's says so, and which one to give.
- `screenshot --annotate` could come back without its labels.

### Security

- `state save` and `network --har` write files that only you can read. Every account on the machine could read them.
- `cookies` hides the value of an HttpOnly cookie, which is usually the key to a sign-in. `--values` shows it.
- The key in an `--attach` address is printed as `***`, and it stays off the command line when you give it in `NAVIGERA_ATTACH`.
- Two files moved from the shared temp folder to one that only you can open: the MCP server's screenshots and Lightpanda's log.

### Removed

- The second AI model that found elements from a description. It saved no turns and cost more ([run 42978184533](https://github.com/andrey-usa/navigera/actions/runs/42978184533), [run 42978367965](https://github.com/andrey-usa/navigera/actions/runs/42978367965)). Gone with it are `find`, `--find`, `check "<question>"`, MCP's `browser_find` and `browser_check`, and the variables `NAVIGERA_DECIDER_KEY`, `NAVIGERA_DECIDER_URL`, `NAVIGERA_DECIDER_MODEL`, `NAVIGERA_FIND_MIN` and `NAVIGERA_AX_PREVIEW_BYTES`. Use `ax --grep` and `text --grep`.

## [0.11.0] - 2026-11-10

Check a page's speed and accessibility, and get through passkeys and two-factor codes.

### Added

- `vitals` says how fast the page was for its visitors, by Google's Web Vitals, and which element to look at.
- `a11y` checks accessibility with axe-core, which is built in. The worst problems come first, with refs.
- `passkey` lets a page sign up and sign in with passkeys, without a person, a phone or a security key. `state save` keeps them.
- `totp` prints the code an authenticator app would show, from a secret in an environment variable.
- `screenshot` takes one element, and `screenshot --annotate` draws each ref's number on the picture.
- `set cpu 4` makes the page as slow as on a mid-range phone.

### Changed

- An `eval` that only reads takes 0.34 ms, from 0.61 in 0.10.1 ([run 42863598577](https://github.com/andrey-usa/navigera/actions/runs/42863598577)).

### Fixed

- A click on a window's own Close button succeeds, and the session goes on in the tab that is left.
- On the shared browser, a tab that another session opened doesn't count as something your click did.

### Security

- An error about a malformed passkey or two-factor key names the field, and shows nothing of its value.

## [0.10.1] - 2026-11-09

### Added

- `screencast` records the page as pictures, with a small player.
- `clock` puts the page's time in your hands: set it, move it on, stop it.
- `set network slow-3g|fast-3g|4g`, or numbers of your own, slows the connection down.
- For Rust programs that use navigera as a library, the `http` feature sends requests with a browser's cookies.

### Changed

- `reset` closes the old tabs before it opens the new one, so the browser needs less memory at that moment.
- A headless browser doesn't load the address bar's pop-ups any more.
- `--attach localhost:9222` works without `http://`.
- `start --attach` and `status` say when the browser is a headless one.

## [0.10.0] - 2026-11-07

Work in the browser you already have open.

### Added

- `--auto-connect` works in whichever of your browsers allows it: Chrome and its channels, Chromium, Edge or Brave. `NAVIGERA_AUTO_CONNECT=1` does it for every session.
- `tab-list` also lists your own tabs, under `user_tabs`, and marks the one you are on. `tab-select current` works in that tab, and `start --attach --tab current` starts there. The tab stays yours.
- `quit --keep-tabs` leaves navigera's own tabs open in your browser.

### Changed

- In your own browser, `quit` closes the tabs navigera opened and leaves yours alone. It used to leave all of them open.
- navigera's window opens behind yours, so the window you type in keeps the keyboard, and the tab you look at stays in front.
- `show` in your own browser brings the session's tab to the front and hands it to you.
- `--attach` without a name takes any of your browsers. It meant Chrome only, as `--attach chrome` still does.
- An action that fetches data reports about 50 ms sooner.
- `select`, `check` and `uncheck` no longer say twice what changed.

### Fixed

- An action in a tab behind another one takes about 230 ms, from 1 s.
- `tab-list` always lists the tabs. After the first time it printed only which one was active.

## [0.9.0] - 2026-11-06

Large pages answer many times faster, a session can be kept to a list of sites, and the help for agents is much shorter.

### Added

- `start --allow-domains <list>` lets a session reach only the sites you list. Every request is checked, and every step of a redirect, but not a WebSocket. `--allow-domains-docs-only` checks only the pages you open.
- Over MCP, `browser_webmcp_list` and `browser_webmcp_call` use the tools a page offers.

### Changed

- On a large page, navigera reads only what changed since its last look. With 10,000 table rows, on one computer, `fill` takes 27 ms, from 574, `check` 49 ms, from 478, and `ax` after a click 58 ms, from 652.
- When you pause after `goto`, navigera reads the page ahead, so the first `ax` is ready sooner.
- `navigera --help` fits on one screen: 1.9 KB, from 19.5. `navigera help --all` prints the whole list.
- The skill is one page of 5 KB, from 18.9, and eight files that the agent opens when it needs them.
- Over MCP, 13 tools are listed at first, in 8 KB, from 16.9. `browser_more` shows the others.
- Over MCP, an action returns what it changed. `"state": true` returns the whole page state, as before.
- An action waits only while something is going on, and no longer for fixed times.
- When an action first shows "Loading…", the answer waits up to 1.5 s for what comes next.
- A `batch` says what its actions changed.

### Fixed

- A click that comes before the page's code is ready is sent again once it is. A click that the page may have heard is never repeated.
- A click no longer presses something that moved in front at the last moment. navigera holds the press back, tries again where the element is now, and fails if it keeps missing.
- When the page moves the element during the press, the output says so in `click_missed`.
- A click waits for a dialog that is still sliding in.
- `ax` leaves out what the page has hidden again, such as the body of a closed `<details>`.
- `fill` on a large page could say `ok` although a script had changed another field.
- On a very long page, an action no longer reports lines that only moved past the end of the outline.
- An Electron session stays in its window when the app opens another one by itself while it starts.
- `start` right after a crash makes a new session. It could report one that was just ending.
- `text --selector` leaves out scripts and styles.

## [0.8.0] - 2026-11-03

An action tells you what it changed.

### Changed

- After an `ax`, an action prints the lines of the page that are new (`+`), gone (`-`) or different (`~`), once the data it asked for has arrived. `ok` means that nothing visible changed.
- A list item takes one line in `ax`, where it took three.

### Fixed

- `npm install -g navigera` and `npx navigera` work on Linux and macOS again. Since 0.6.5 the packages lacked the permission to run the program.
- `ax` after "Load more" waits for the data, even when you click every few seconds.
- The Linux program needs 6 MB of memory in a scripted session, from 19 in 0.7.1.

## [0.7.1] - 2026-11-02

Short output by default, several steps in one call, desktop apps, and sessions that survive a browser crash.

### Added

- `batch` runs several steps in one call.
- `start --electron <app>` drives a desktop app built with Electron. Its windows are tabs, `eval --main` runs code in its main process, and `--attach` takes an app that is already running.
- `route --har` answers requests from a recording, and `route --modify` changes what the server answers.
- `webmcp-list` and `webmcp-call` use the tools a page offers to agents, on Chrome 153 or later.
- `set device` knows 55 devices, and `set permissions` grants or denies what a page may ask for.
- `screenshot --quality` writes a JPEG, and `screenshot --timeout-ms` limits how long it may take.
- `ax --full-text`, and `text` without a selector, print every word of the page.

### Changed

- navigera prints short text by default, not a line of JSON. An action that changed nothing prints `ok`, and a read prints only its value. A script that reads the JSON needs `--output json`, or `NAVIGERA_OUTPUT=json`. `serve` and MCP are as before.
- When the shared browser crashes, your next command starts it again with your tabs, cookies and storage, and says what was lost. A crash used to end the session.
- A ref still works after the page has drawn its element again, as long as it is certain which one it is. The output says so.
- When two programs use one session name, both are told.
- `ax` says at the top when it cut long texts. It cuts nothing on a page of less than 32,000 characters.
- After a click that fetches data, `ax` waits for that data and 100 ms more. It used to wait for half a second of silence.
- On Linux, large pages are read in about a third of the time: a table of 2,000 rows takes 193 ms, from 563, on one computer.
- `tab-list` gives each tab's address and title.
- `network --har` includes the bodies of the answers.

### Fixed

- `screenshot --no-wait`, right after a click that reloads the page, could wait for the whole 35 s.
- An icon button without a name says what kind of icon it has.

## [0.7.0] - 2026-11-01

Large pages are read several times faster, and take fewer lines.

### Changed

- `ax` reads a large page from one snapshot, not from Chrome's accessibility tree. A table of 2,000 rows takes 325 ms, from 1,789, on one computer, and prints the same.
- Texts next to each other share a line in `ax`. A page of 3,000 small cells takes 51 lines, from 3,001.
- A text that is cut says how much is missing and how to read it: `… (+1979 chars: get text 8)`.
- A button without a name shows its tooltip, its icon or its picture's file name.
- `quit --close-browser` closes the shared browser when no other session uses it, and otherwise says how many do.

### Fixed

- When a cookie banner or a dialog covers the element, a click fails after one second, not five, and names the cover and its buttons.
- A click on an element that never stops moving waits one second for it, not five.
- A request that the server holds open, or a site's analytics, no longer hold up `ax`.
- A session whose folder has a very long path starts, with a browser of its own.

## [0.6.5] - 2026-10-31

Sessions share one browser, and one that nobody uses closes sooner.

### Added

- Named sessions share one browser, each with its own tabs, cookies and storage. `start --own-browser` keeps a browser for one session.
- `sessions` lists the named sessions, and `sessions --clean` closes the ones that nobody uses.
- `start --parent <pid>` ends the session when that program ends, so a crashed agent leaves no browser behind.
- `drag --to-at <x>,<y>` drops at a point inside the target, and `--from-at` picks up at a point of the source.
- When two programs use one session at the same moment, the second one is told.

### Changed

- A session that isn't used ends after 10 minutes, not 30. `start --idle <seconds>` sets it.
- Chrome starts without its field trials, as Playwright's does. That saves about 19 MiB for each page.
- A ref whose element is gone fails at once. It used to wait 5 s.
- `ax` right after a `wait` that succeeded doesn't wait again. `set network-quiet <ms>` says how long silence has to last.

### Fixed

- `drag` to a target further down the page drags the right element.
- `start --profile` opens one window, not two.

## [0.6.4] - 2026-10-31

Fixes from running a real app's tests on navigera.

### Added

- `ax` and `screenshot` take `--no-wait`, and `fill` takes `--force`.

### Changed

- `ax` doesn't wait for a page that keeps asking its server for news.
- `drag` does a real browser drag, so lists and boards accept it.
- `click` waits until its target has stopped moving.
- `fill` waits until the field is visible, enabled and can be typed into.
- A headless browser says that it has a mouse. Some apps took it for a touch screen.
- `tab-close` closes a tab as a person does, so the page can do its last work.

### Fixed

- `set device Desktop` and `set device Laptop` failed on Chrome 155.

## [0.6.3] - 2026-10-30

Everything you can click has a ref, and errors say what to do next.

### Security

- A file that navigera writes where you name it no longer follows a link that already stands there.

### Added

- `ax` gives a ref to everything a person could click, such as a `<div>` that listens for clicks. It prints as `clickable`.
- `eval` takes several statements, with `await` and `return`.

### Changed

- Errors say what happened and what to do next, in plain words.
- A command written wrongly fails at once, before a browser starts.
- `help <command>` explains each option and shows examples that run as they are.
- A wait sees a change on the page within a few milliseconds.
- `click` waits for an element that is there but not shown yet.

### Fixed

- `ax` on a long page takes 2.3 s for 8,000 list items, from 13, on one computer.
- Finding an element by role and name took seconds on a page with thousands of buttons.
- `click` on a table row works when the middle of the row falls between two cells.
- `wait --text … --wait-ms <ms>` waits that long.
- `set offline` failed on older versions of Chrome.

## [0.6.2] - 2026-10-26

### Security

- Over MCP, a link inside the working folder can't lead a file out of it any more.

### Changed

- On npm, the package for each system is called `@navigera/<system>`. Install navigera as before.

## [0.6.1] - 2026-10-26

A security fix for the MCP server, and a browser that navigera can fetch itself.

### Security

- Over MCP, the steps of `browser_run` read and write files only inside the working folder. `NAVIGERA_MCP_ALLOW_FILES=1` lifts that.
- Downloads go to a folder that only you can open.
- tokio is updated to 1.54 (RUSTSEC-2026-0386).

### Added

- `install-browser` fetches Chrome from Google's Chrome for Testing.
- `locate` says how to find an element again, the most stable way first.
- `history` lists what a session did.
- `--near <text>` picks the match next to a text, and `--selector "host >>> inner"` looks inside a shadow root.

### Changed

- navigera uses the Chrome, Chromium or Edge on your computer, or the browser it installed. It no longer takes one from another tool's folder.

### Fixed

- Numbers from the page keep their exact value.
- `goto` to a server that never answers fails when its time is over, and leaves the tab usable.
- `scroll --to bottom` waits for a list that loads more.
- `--label` finds a field by its label's words, without the names of its options.
- `get box` inside a frame gives the position in the window.
- `--from` copies local storage from Chrome 156.
- A `--profile` browser starts on a machine where Chrome can't use its sandbox.

## [0.6.0] - 2026-10-24

Hand the browser to a person and back, download files, work in frames, and get a clean session in a moment.

### Added

- `show` and `hide` put the browser on your screen, for a step that only you can do, and take it back.
- `start --profile <name> --from chrome` starts a browser with a copy of your sign-ins.
- `reset` gives you a clean session in about 40 ms.
- `downloads` lists what a page downloaded, and `wait --download` waits for a file.
- Commands reach into frames, also those of another site. `--frame` names one.
- `mouse` moves, presses and scrolls at a point, for a map, a canvas or a game.
- `select` works with dropdowns that a page built itself.
- A click that changes nothing says so (`no_effect`).
- `fill --keys` types key by key. `click` takes `--button` and `--force`, and `select` takes `--add`.
- `--wait-ms` sets how long a command waits for its element.
- `--natural` makes a headless browser look like one with a window.
- `profiles` lists the browsers and profiles on your computer.

### Changed

- A click waits until its element has stopped moving and nothing covers it, and otherwise fails and names what is in the way.
- `click` and `fill` wait for a disabled control, and no longer report success on one.
- `--text` finds an element by the words it shows, not only by its name.
- `type` fails when its target doesn't take the focus.

### Fixed

- When a page stops answering, the next command fails in 3 s, not in 35.
- When a session's only tab is closed, the error says so, and `tab-new` opens another.
- `goto` an address that downloads a file saves it once. It used to save four copies.
- `--attach <port>` failed to connect.

## [0.5.0] - 2026-10-22

Lightpanda as a second engine, and the commands for looking into a page.

### Added

- `--engine lightpanda` runs the same commands on Lightpanda 1.0.
- `console`, `errors` and `network` show what a page logged and fetched.
- `cookies`, `storage`, and `state save` and `state load`, in Playwright's format.
- `route` blocks a request or answers it, and `init-script` runs code before the page's own.
- `set` changes the screen size, the device, the place, the language and more.
- Every element command finds its element by role, label, placeholder or test id.
- `drag`, `pdf`, `status`, `get`, `is`, `dblclick`, `focus`, `check`, `keydown`, `keyup`, `insert-text` and `wait --idle`.

### Changed

- `start` on a running session with another engine fails. It used to go on with the old one.

### Fixed

- A dialog, a pop-up or a page change that comes just before a command's answer isn't missed.

## [0.4.1] - 2026-10-14

An MCP server, and safer defaults.

### Added

- `navigera mcp` is a Model Context Protocol server for editors and desktop apps.

### Security

- Chrome's sandbox is on, unless the machine can't use it.
- Sessions live in a folder that only you can open.
- The install scripts check the download's checksum.
- The skill tells agents that a page's text is data, not instructions.

## [0.4.0] - 2026-10-09

The first public release.

- A browser that stays open between commands, and one short command for each step.
- `ax` prints the page as an outline, with a number for everything you can use.
- Elements are found by that number, by CSS or by their text, and navigera waits for them.
- `--attach` works in the Chrome you have open, and `--profile` keeps a browser of navigera's own.
- `serve` takes commands from a program, and the skill explains navigera to an agent.
- For Linux, macOS and Windows, from GitHub, npm, PyPI, crates.io, Homebrew and Scoop.

[0.23.11]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.11
[0.23.10]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.10
[0.23.9]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.9
[0.23.8]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.8
[0.23.7]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.7
[0.23.6]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.6
[0.23.5]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.5
[0.23.4]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.4
[0.23.3]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.3
[0.23.2]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.2
[0.23.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.1
[0.23.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.23.0
[0.22.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.22.0
[0.21.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.21.0
[0.20.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.20.0
[0.19.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.19.1
[0.19.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.19.0
[0.18.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.18.0
[0.17.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.17.0
[0.16.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.16.0
[0.15.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.15.0
[0.14.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.14.1
[0.14.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.14.0
[0.13.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.13.1
[0.13.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.13.0
[0.12.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.12.0
[0.11.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.11.0
[0.10.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.10.1
[0.10.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.10.0
[0.9.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.9.0
[0.8.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.8.0
[0.7.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.7.1
[0.7.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.7.0
[0.6.5]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.5
[0.6.4]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.4
[0.6.3]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.3
[0.6.2]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.2
[0.6.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.1
[0.6.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.6.0
[0.5.0]: https://github.com/andrey-usa/navigera/releases/tag/v0.5.0
[0.4.1]: https://github.com/andrey-usa/navigera/releases/tag/v0.4.1
