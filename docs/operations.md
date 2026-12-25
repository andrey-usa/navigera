# Time per call

This page shows how long one call takes once the browser is open: a click, a fill, a look at the page. Every tool makes the same call on the same page.

All times are in milliseconds, the median of 10 calls, from [run 51485704073](https://github.com/andrey-usa/navigera/actions/runs/51485704073) of 2026-12-24. In each row the fastest is bold, and so is any other within 2% of it.

## On Chrome

| Call, in ms | navigera | agent-browser | playwright-cli | Playwright MCP | Chrome DevTools MCP | browser-use |
|---|---:|---:|---:|---:|---:|---:|
| Open a page | **35.0** | 51.0 | 521 | 130 | 138 | 214 |
| Fill a field | **4.6** | 11.3 | 385 | 11.2 | 230 | 201 |
| Click a button | 8.1 | **7.8** | 940 | 566 | 247 | 297 |
| Submit a form | **6.2** | 6.4 | 941 | 555 | 241 | 224 |
| Read one text | **1.9** | 3.3 | 880 | 503 | 205 | 167 |
| Read the whole page | **5.0** | 41.1 | 418 | 33.2 | 35.5 | 221 |
| Take a screenshot | **21.7** | 38.4 | 424 | 43.1 | 28.5 | 211 |
| Fill in and submit a form | **13.7** | 26.0 | 2,608 | 1,094 | 881 | 260 |

The form at the end is one call with navigera, agent-browser and browser-use. It takes playwright-cli, Playwright MCP and Chrome DevTools MCP four.

The same calls at harder moments, such as the first one on a new page:

| Call, in ms | navigera | agent-browser | playwright-cli | Playwright MCP | Chrome DevTools MCP | browser-use |
|---|---:|---:|---:|---:|---:|---:|
| Open a page right after the start | **32.0** | 58.4 | 523 | 141 | 144 | 493 |
| First click on a new page | **11.0** | 11.5 | 954 | 574 | 238 | 303 |
| Click after reading the page | 9.9 | **7.2** | 951 | 572 | 235 | 291 |
| Click another button after reading | 9.5 | **7.4** | 957 | 566 | 238 | 293 |
| First read of a new page | **18.8** | 77.6 | 447 | 56.1 | 76.6 | 305 |
| Read the page again | **5.1** | 76.2 | 435 | 46.6 | 71.0 | 303 |
| Click on a very large page | **69.5** | 102 | 2,717 | 2,321 | 340 | 22,540 |
| First click on a very large page | **90.0** | 106 | 2,983 | 2,460 | 362 | 23,104 |

navigera and Chrome DevTools MCP use Chrome's faster way to write a PNG, and the file is larger for it: 49 KB here, against 32 KB from agent-browser, playwright-cli, Playwright MCP and browser-use.

## On Firefox 162

The other tools here are libraries: one program stays open and makes every call. navigera starts a new process for each command, as it does on Chrome.

| Call, in ms | navigera | Puppeteer | WebdriverIO | Playwright (Node) | Playwright (Bun) |
|---|---:|---:|---:|---:|---:|
| Open a page | 28.7 | 30.9 | **24.5** | 32.0 | 30.1 |
| Fill a field | **3.9** | 47.5 | 16.5 | 10.7 | 10.1 |
| Click a button | **10.5** | 42.1 | 65.3 | 46.9 | 39.3 |
| Submit a form | **8.4** | 22.6 | 60.8 | 34.9 | 36.6 |
| Read one text | 2.4 | 1.4 | 2.4 | 1.3 | **1.2** |
| Read the whole page | **15.5** | — | — | 107 | 104 |
| Take a screenshot | 16.9 | **16.1** | 17.9 | 30.1 | 29.6 |
| Fill in and submit a form | **12.1** | 64.6 | 91.8 | 81.1 | 70.2 |
| Open a page right after the start | 81.8 | **40.0** | 48.9 | 45.6 | 52.9 |
| First click on a new page | **11.7** | 26.3 | 64.4 | 41.3 | 42.8 |
| Click after reading the page | **7.9** | — | — | 28.5 | 27.9 |
| Click another button after reading | **8.0** | — | — | 30.0 | 28.9 |
| First read of a new page | **24.9** | — | — | 202 | 198 |
| Read the page again | **16.8** | — | — | 182 | 182 |
| Click on a very large page | **10.6** | 24.7 | 66.2 | 99.2 | 95.6 |
| First click on a very large page | **13.0** | 44.1 | 70.7 | 178 | 174 |

Puppeteer and WebdriverIO can't read a page as an outline, so those rows have a dash.

Playwright uses its own patched build of Firefox.

## On Vibium's Firefox 159

Vibium brings a Firefox of its own, so navigera is timed on that one too.

| Call, in ms | navigera | Vibium |
|---|---:|---:|
| Open a page | 33.9 | **23.6** |
| Fill a field | **5.2** | 14.2 |
| Click a button | **10.8** | 64.8 |
| Submit a form | **8.1** | 61.3 |
| Read one text | 2.2 | **1.7** |
| Read the whole page | **15.2** | **15.3** |
| Take a screenshot | **16.8** | 20.3 |
| Fill in and submit a form | **11.5** | 74.0 |
| Open a page right after the start | 54.3 | **37.0** |
| First click on a new page | **12.2** | 64.2 |
| Click after reading the page | **8.3** | 61.4 |
| Click another button after reading | **8.7** | 61.2 |
| First read of a new page | 23.6 | **16.4** |
| Read the page again | 17.8 | **13.9** |
| Click on a very large page | **12.9** | 65.2 |
| First click on a very large page | **15.3** | 67.5 |

## What each call does

| Call | What is timed |
|---|---|
| Open a page | Goes to the list of 500 products again, late in the session. |
| Fill a field | Types a word into the search field. |
| Click a button | Clicks Search. A script filters the list; the page stays. |
| Submit a form | Clicks the order form's button. A script takes the order; the page stays. |
| Read one text | Reads the page's heading. |
| Read the whole page | The tool's own outline of the 500 products, after one line on the page changed. |
| Take a screenshot | A PNG of 1280×720. This one is the average, not the median. |
| Fill in and submit a form | Fills two fields, submits, and reads the answer. |
| Open a page right after the start | The first page a new browser opens. |
| First click on a new page | The click on Search, on a page that has just loaded. |
| Click after reading the page | Submits the form after the tool has read the page, as an agent does. |
| Click another button after reading | After reading the page, clicks a different button from the last one. |
| First read of a new page | The outline of a page that has just loaded. |
| Read the page again | A second read, with nothing done in between. |
| Click on a very large page | A button on a page of about 60,000 elements. |
| First click on a very large page | The same button, as the first click on that page. |

## How it's timed

A command-line tool starts a new process for each call, and that start is in its time. An MCP server keeps running and answers over a pipe.

The calls come in two rounds of five, with the tools in reverse order in the second. Afterwards the page is checked, outside the timed part: a call only counts if it did its work.

Chrome sends a screenshot with its next frame, so the time depends on when the request arrives. The pauses between calls vary for that reason, in the same way for every tool.

Each tool prints its own kind of outline, so the rows about reading compare time, not the amount of text. The versions are on the [results](benchmarks.md) page.
