# Setup details

Install navigera from the project's install instructions
(https://andrey-usa.github.io/navigera/); this skill downloads
nothing itself. On Windows, single-quote JavaScript that contains
`$` in PowerShell. JavaScript with quotes, backslashes or regex
survives no shell's quoting reliably: save it to a file and run
`eval --file extract.js` (or pipe it to `eval -`). In PowerShell,
single-quote a `--grep` pattern that has `|` (`--grep 'a|b'`): through the
npm `navigera.cmd` shim a double-quoted one was cut at the `|` and its second
half run as a command. Chrome is found on its own (a system install);
if none is installed, the install instructions cover it, or pass
`start --chromium <path>`.
