// A Firefox profile as Puppeteer makes one for its launch (its default
// preferences and the one FirefoxLauncher adds), in the directory given.
// Run from bench/ladder, where @puppeteer/browsers is installed.
import { createRequire } from 'node:module';
import path from 'node:path';
const require = createRequire(path.join(process.cwd(), 'package.json'));
const { createProfile, Browser } = await import(require.resolve('@puppeteer/browsers'));
await createProfile(Browser.FIREFOX, { path: process.argv[2], preferences: { 'fission.webContentIsolationStrategy': 0 } });
