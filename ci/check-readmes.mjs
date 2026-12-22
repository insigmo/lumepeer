// Checks README.md and its translations in docs/readme (docs/tailremote-parity/05).
//
//     node ci/check-readmes.mjs
//
// - every relative link leads to a file or directory that exists;
// - every README links to every other one;
// - a translation has the same commands and the same outside links as the
//   English text, so a changed one cannot be forgotten in twelve places;
// - it calls things what the application calls them in that language.

import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, join } from 'node:path';

const DIRECTORY = 'docs/readme';
const LOCALES = 'apps/desktop/src/locales';

// Locale keys whose whole text has to be found in the translation, apart from
// its case. Languages that inflect are matched on `STEM` of each word.
const TERMS = [
  'chat.logLabel',
  'files.heading',
  'toolbar.terminal',
  'toolbar.sound',
  'toolbar.fullscreen',
  'legal.privacy',
  'settings.tab.about',
  'history.wake',
  'invite.connect',
  'book.trusted',
];
const STEM = 0.6;
// Said another way on purpose: the word of a button does not fit a sentence.
const ELSEWHERE = {
  de: ['settings.tab.about'], // "Über" is a preposition: "im Info-Bereich"
};

const problems = [];
const read = (path) => readFileSync(path, 'utf8').replace(/\r\n/g, '\n');
const links = (text) => [...text.matchAll(/\]\(([^)\s]+)\)/g)].map((match) => match[1]);
const outside = (text) => links(text).filter((link) => /^https?:/.test(link)).sort();
// Commands without their comments and without `<placeholders>`, which are
// translated.
const commands = (text) =>
  [...text.matchAll(/```\w+\n([\s\S]*?)```/g)]
    .flatMap((match) => match[1].split('\n'))
    .map((line) => line.replace(/(^|\s)#.*$/, '').replace(/<[^>]+>/g, '<>').trim())
    .filter(Boolean);

const translations = readdirSync(DIRECTORY).filter((name) => /^README\.\w+\.md$/.test(name));
const locales = readdirSync(LOCALES)
  .filter((name) => /^\w+\.ts$/.test(name) && name !== 'en.ts')
  .map((name) => `README.${name.replace('.ts', '.md')}`);
for (const name of locales.filter((name) => !translations.includes(name))) {
  problems.push(`${DIRECTORY}/${name} is missing`);
}

const english = read('README.md');
const files = ['README.md', ...translations.map((name) => `${DIRECTORY}/${name}`)];
for (const file of files) {
  const text = read(file);
  const targets = links(text)
    .filter((link) => !/^(https?:|mailto:|#)/.test(link))
    .map((link) => join(dirname(file), link.split('#')[0]));
  for (const target of targets) {
    if (!existsSync(target)) problems.push(`${file}: no such file: ${target}`);
  }
  for (const other of files) {
    if (other !== file && !targets.includes(join(other))) problems.push(`${file}: no link to ${other}`);
  }
  if (file === 'README.md') continue;
  if (commands(text).join('\n') !== commands(english).join('\n')) {
    problems.push(`${file}: its commands differ from README.md`);
  }
  if (outside(text).join('\n') !== outside(english).join('\n')) {
    problems.push(`${file}: its outside links differ from README.md`);
  }
  const language = file.match(/README\.(\w+)\.md$/)[1];
  const locale = read(`${LOCALES}/${language}.ts`);
  const lower = text.toLowerCase();
  for (const key of TERMS.filter((key) => !ELSEWHERE[language]?.includes(key))) {
    const value = locale.match(new RegExp(`^  '${key.replaceAll('.', '\\.')}': (['"])(.*)\\1,$`, 'm'))?.[2];
    if (!value) {
      problems.push(`${LOCALES}/${language}.ts: no plain text for ${key}`);
      continue;
    }
    const absent = value
      .toLowerCase()
      .split(/\s+/)
      .filter((word) => !lower.includes(word.slice(0, Math.max(2, Math.ceil(word.length * STEM)))));
    if (absent.length > 0) problems.push(`${file}: the application says "${value}" (${key})`);
  }
}

if (problems.length > 0) {
  console.error(problems.join('\n'));
  process.exit(1);
}
console.log(`${files.length} READMEs: links, commands and terms agree`);
