// Reads the invite code out of the fragment and offers it to the installed
// app. The code goes nowhere else: no request carries it, nothing is stored.
'use strict';

// The same shape `crates/net/src/ticket.rs` accepts: the prefix and base32.
const CODE = /^lumepeer1:[A-Z2-7]+$/;

const TEXT = {
  ru: {
    title: 'Подключение через Lumepeer',
    lead: 'Вас приглашают подключиться к компьютеру.',
    missing: 'В этой ссылке нет кода приглашения. Попросите новую.',
    open: 'Открыть в Lumepeer',
    note: 'Прежде чем вы что-то увидите, второго человека спросят.',
    noApp: 'Ещё нет Lumepeer?',
    download: 'Скачать',
    again: 'После установки вернитесь на эту страницу и нажмите кнопку.',
  },
};

function show() {
  const language = (navigator.language || 'en').slice(0, 2);
  const words = TEXT[language];
  if (words) {
    document.documentElement.lang = language;
    for (const node of document.querySelectorAll('[data-text]')) {
      node.textContent = words[node.dataset.text];
    }
  }
  let code = '';
  try {
    code = decodeURIComponent(location.hash.slice(1));
  } catch {
    // A mangled fragment is a link without a code.
  }
  const good = CODE.test(code);
  const open = document.getElementById('open');
  // Only a code of the known shape reaches the link, so the page cannot be
  // made to open anything but Lumepeer's own form.
  if (good) {
    open.href = `lumepeer://c#${code}`;
  } else {
    open.removeAttribute('href');
  }
  open.hidden = !good;
  document.getElementById('note').hidden = !good;
  document.getElementById('lead').hidden = !good;
  document.getElementById('missing').hidden = good;
}

addEventListener('hashchange', show);
show();
