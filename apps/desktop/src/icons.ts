// The app's icons: one set, one stroke (ui-minimalist-designer skill, §4).
//
// Every glyph is drawn from Lucide (https://lucide.dev) — copied in as path
// data, never loaded at run time: no icon font, no package, nothing fetched.
// Lucide is ISC-licensed:
//
//   ISC License. Copyright (c) for portions of Lucide are held by Cole Bemis
//   2013-2022 as part of Feather (MIT). All other copyright (c) for Lucide are
//   held by Lucide Contributors 2022. Permission to use, copy, modify, and/or
//   distribute this software for any purpose with or without fee is hereby
//   granted, provided that the above copyright notice and this permission
//   notice appear in all copies.
//
// One geometry for all of them: a 24-unit box, a 2-unit round stroke in
// `currentColor`. The size comes from the stylesheet of the place an icon sits
// in (16 px in lists and settings, ~18 px on the view toolbar), so at every
// size the line is the same weight as the faceplate's own thin rules. Brand
// marks (the Lumepeer logo, the OS logos on peer cards) and the window's own
// minimise/maximise/close glyphs are not icons and are not drawn here.

import { html, nothing, svg, type SVGTemplateResult, type TemplateResult } from 'lit-html';

/**
 * Wraps Lucide path data in the shared geometry. `size` sets the rendered
 * width and height where no stylesheet does; `className` goes on the <svg>.
 */
export function lucide(body: SVGTemplateResult, className?: string, size?: number): TemplateResult {
  return html`<svg
    class=${className ?? nothing}
    width=${size ?? nothing}
    height=${size ?? nothing}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    stroke-width="2"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >${body}</svg>`;
}

/**
 * The amber "something new" dot in an icon's top corner (an unread message,
 * a file waiting). The token keeps it right in both themes.
 */
export const DOT = svg`<circle class="icon-dot" cx="19" cy="5" r="4.5" style="fill: var(--amber-dot); stroke: none" />`;

// Path data, by Lucide name.
export const P = {
  settings: svg`<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z" /><circle cx="12" cy="12" r="3" />`,
  gripVertical: svg`<circle cx="9" cy="12" r="1" /><circle cx="9" cy="5" r="1" /><circle cx="9" cy="19" r="1" /><circle cx="15" cy="12" r="1" /><circle cx="15" cy="5" r="1" /><circle cx="15" cy="19" r="1" />`,
  monitor: svg`<rect width="20" height="14" x="2" y="3" rx="2" /><line x1="8" x2="16" y1="21" y2="21" /><line x1="12" x2="12" y1="17" y2="21" />`,
  folder: svg`<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" />`,
  folderPlus: svg`<path d="M12 10v6" /><path d="M9 13h6" /><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z" />`,
  file: svg`<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z" /><path d="M14 2v4a2 2 0 0 0 2 2h4" />`,
  squareTerminal: svg`<path d="m7 11 2-2-2-2" /><path d="M11 13h4" /><rect width="18" height="18" x="3" y="3" rx="2" ry="2" />`,
  messageSquare: svg`<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z" />`,
  mic: svg`<path d="M12 2a3 3 0 0 0-3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0-3-3Z" /><path d="M19 10v2a7 7 0 0 1-14 0v-2" /><line x1="12" x2="12" y1="19" y2="22" />`,
  micOff: svg`<line x1="2" x2="22" y1="2" y2="22" /><path d="M18.89 13.23A7.12 7.12 0 0 0 19 12v-2" /><path d="M5 10v2a7 7 0 0 0 12 5" /><path d="M15 9.34V5a3 3 0 0 0-5.68-1.33" /><path d="M9 9v3a3 3 0 0 0 5.12 2.12" /><line x1="12" x2="12" y1="19" y2="22" />`,
  volume2: svg`<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5" /><path d="M15.54 8.46a5 5 0 0 1 0 7.07" /><path d="M19.07 4.93a10 10 0 0 1 0 14.14" />`,
  volumeX: svg`<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5" /><line x1="22" x2="16" y1="9" y2="15" /><line x1="16" x2="22" y1="9" y2="15" />`,
  // Lucide's circle-dot with the dot filled: the record mark every recorder
  // wears.
  record: svg`<circle cx="12" cy="12" r="10" /><circle cx="12" cy="12" r="4" fill="currentColor" stroke="none" />`,
  keyboard: svg`<path d="M10 8h.01" /><path d="M12 12h.01" /><path d="M14 8h.01" /><path d="M16 12h.01" /><path d="M18 8h.01" /><path d="M6 8h.01" /><path d="M7 16h10" /><path d="M8 12h.01" /><rect width="20" height="16" x="2" y="4" rx="2" />`,
  // Two of the three buttons of a phone (ADR 0212); the third is arrowLeft.
  house: svg`<path d="M15 21v-8a1 1 0 0 0-1-1h-4a1 1 0 0 0-1 1v8"/><path d="M3 10a2 2 0 0 1 .709-1.528l7-6a2 2 0 0 1 2.582 0l7 6A2 2 0 0 1 21 10v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"/>`,
  squareStack: svg`<path d="M4 10c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h4c1.1 0 2 .9 2 2"/><path d="M10 16c-1.1 0-2-.9-2-2v-4c0-1.1.9-2 2-2h4c1.1 0 2 .9 2 2"/><rect width="8" height="8" x="14" y="14" rx="2"/>`,
  touchpad: svg`<path d="M2 14h20" /><path d="M12 20v-6" /><rect width="20" height="16" x="2" y="4" rx="2" />`,
  pointer: svg`<path d="M22 14a8 8 0 0 1-8 8" /><path d="M18 11v-1a2 2 0 0 0-2-2a2 2 0 0 0-2 2" /><path d="M14 10V9a2 2 0 0 0-2-2a2 2 0 0 0-2 2v1" /><path d="M10 9.5V4a2 2 0 0 0-2-2a2 2 0 0 0-2 2v10" /><path d="M18 11a2 2 0 1 1 4 0v3a8 8 0 0 1-8 8h-2c-2.8 0-4.5-.86-5.99-2.34l-3.6-3.6a2 2 0 0 1 2.83-2.82L7 15" />`,
  command: svg`<path d="M15 6v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3V6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3" />`,
  maximize: svg`<path d="M8 3H5a2 2 0 0 0-2 2v3" /><path d="M21 8V5a2 2 0 0 0-2-2h-3" /><path d="M3 16v3a2 2 0 0 0 2 2h3" /><path d="M16 21h3a2 2 0 0 0 2-2v-3" />`,
  minimize: svg`<path d="M8 3v3a2 2 0 0 1-2 2H3" /><path d="M21 8h-3a2 2 0 0 1-2-2V3" /><path d="M3 16h3a2 2 0 0 1 2 2v3" /><path d="M16 21v-3a2 2 0 0 1 2-2h3" />`,
  chevronUp: svg`<path d="m18 15-6-6-6 6" />`,
  chevronDown: svg`<path d="m6 9 6 6 6-6" />`,
  chevronLeft: svg`<path d="m15 18-6-6 6-6" />`,
  chevronRight: svg`<path d="m9 18 6-6-6-6" />`,
  x: svg`<path d="M18 6 6 18" /><path d="m6 6 12 12" />`,
  download: svg`<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" /><polyline points="7 10 12 15 17 10" /><line x1="12" x2="12" y1="15" y2="3" />`,
  qrCode: svg`<rect width="5" height="5" x="3" y="3" rx="1" /><rect width="5" height="5" x="16" y="3" rx="1" /><rect width="5" height="5" x="3" y="16" rx="1" /><path d="M21 16h-3a2 2 0 0 0-2 2v3" /><path d="M21 21v.01" /><path d="M12 7v3a2 2 0 0 1-2 2H7" /><path d="M3 12h.01" /><path d="M12 3h.01" /><path d="M12 16v.01" /><path d="M16 12h1" /><path d="M21 12v.01" /><path d="M12 21v-1" />`,
  copy: svg`<rect width="14" height="14" x="8" y="8" rx="2" ry="2" /><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2" />`,
  ellipsisVertical: svg`<circle cx="12" cy="12" r="1" /><circle cx="12" cy="5" r="1" /><circle cx="12" cy="19" r="1" />`,
  arrowUp: svg`<path d="m5 12 7-7 7 7" /><path d="M12 19V5" />`,
  arrowLeft: svg`<path d="m12 19-7-7 7-7" /><path d="M19 12H5" />`,
  arrowDown: svg`<path d="M12 5v14" /><path d="m19 12-7 7-7-7" />`,
  globe: svg`<circle cx="12" cy="12" r="10" /><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20" /><path d="M2 12h20" />`,
  arrowRight: svg`<path d="M5 12h14" /><path d="m12 5 7 7-7 7" />`,
  refreshCw: svg`<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" /><path d="M21 3v5h-5" /><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" /><path d="M8 16H3v5" />`,
  pencil: svg`<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z" /><path d="m15 5 4 4" />`,
  trash2: svg`<path d="M3 6h18" /><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6" /><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2" /><line x1="10" x2="10" y1="11" y2="17" /><line x1="14" x2="14" y1="11" y2="17" />`,
  lock: svg`<rect width="18" height="11" x="3" y="11" rx="2" ry="2" /><path d="M7 11V7a5 5 0 0 1 10 0v4" />`,
  sun: svg`<circle cx="12" cy="12" r="4" /><path d="M12 2v2" /><path d="M12 20v2" /><path d="m4.93 4.93 1.41 1.41" /><path d="m17.66 17.66 1.41 1.41" /><path d="M2 12h2" /><path d="M20 12h2" /><path d="m6.34 17.66-1.41 1.41" /><path d="m19.07 4.93-1.41 1.41" />`,
  moon: svg`<path d="M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z" />`,
  slidersHorizontal: svg`<line x1="21" x2="14" y1="4" y2="4" /><line x1="10" x2="3" y1="4" y2="4" /><line x1="21" x2="12" y1="12" y2="12" /><line x1="8" x2="3" y1="12" y2="12" /><line x1="21" x2="16" y1="20" y2="20" /><line x1="12" x2="3" y1="20" y2="20" /><line x1="14" x2="14" y1="2" y2="6" /><line x1="8" x2="8" y1="10" y2="14" /><line x1="16" x2="16" y1="18" y2="22" />`,
  shieldCheck: svg`<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z" /><path d="m9 12 2 2 4-4" />`,
  video: svg`<path d="m16 13 5.223 3.482a.5.5 0 0 0 .777-.416V7.87a.5.5 0 0 0-.752-.432L16 10.5" /><rect x="2" y="6" width="14" height="12" rx="2" />`,
  info: svg`<circle cx="12" cy="12" r="10" /><path d="M12 16v-4" /><path d="M12 8h.01" />`,
};

export const SETTINGS_ICON = lucide(P.settings);
export const GRIP_ICON = lucide(P.gripVertical);
export const MONITOR_ICON = lucide(P.monitor);
/** A monitor with its number in the screen: the screen picker on the toolbar. */
export const monitorNumberIcon = (n: string): TemplateResult =>
  lucide(
    svg`${P.monitor}<text x="12" y="10.5" text-anchor="middle" dominant-baseline="middle" font-size="9" font-weight="700" fill="currentColor" stroke="none" font-family="system-ui">${n}</text>`,
  );
export const FOLDER_ICON = lucide(P.folder);
export const FOLDER_DOT_ICON = lucide(svg`${P.folder}${DOT}`);
export const FOLDER_PLUS_ICON = lucide(P.folderPlus);
export const TERMINAL_ICON = lucide(P.squareTerminal);
export const CHAT_ICON = lucide(P.messageSquare);
export const CHAT_DOT_ICON = lucide(svg`${P.messageSquare}${DOT}`);
export const MIC_ICON = lucide(P.mic);
export const MIC_OFF_ICON = lucide(P.micOff);
export const SOUND_ICON = lucide(P.volume2);
export const SOUND_OFF_ICON = lucide(P.volumeX);
export const RECORD_ICON = lucide(P.record);
export const KEYBOARD_ICON = lucide(P.keyboard);
export const TOUCHPAD_ICON = lucide(P.touchpad);
export const PHONE_BACK_ICON = lucide(P.arrowLeft);
export const PHONE_HOME_ICON = lucide(P.house);
export const PHONE_RECENTS_ICON = lucide(P.squareStack);
export const POINTER_ICON = lucide(P.pointer);
export const KEYS_ICON = lucide(P.command);
export const MAXIMIZE_ICON = lucide(P.maximize);
export const MINIMIZE_ICON = lucide(P.minimize);
export const CHEVRON_UP_ICON = lucide(P.chevronUp);
export const CHEVRON_DOWN_ICON = lucide(P.chevronDown);
export const CHEVRON_LEFT_ICON = lucide(P.chevronLeft);
export const CHEVRON_RIGHT_ICON = lucide(P.chevronRight);
export const CLOSE_ICON = lucide(P.x);
export const DOWNLOAD_ICON = lucide(P.download);
export const COPY_ICON = lucide(P.copy);
export const MORE_ICON = lucide(P.ellipsisVertical);
export const ARROW_UP_ICON = lucide(P.arrowUp);
export const ARROW_LEFT_ICON = lucide(P.arrowLeft);
export const ARROW_RIGHT_ICON = lucide(P.arrowRight);
export const REFRESH_ICON = lucide(P.refreshCw);
export const PENCIL_ICON = lucide(P.pencil);
export const TRASH_ICON = lucide(P.trash2);
export const LOCK_ICON = lucide(P.lock);
export const SUN_ICON = lucide(P.sun);
export const MOON_ICON = lucide(P.moon);
export const SLIDERS_ICON = lucide(P.slidersHorizontal);
export const SHIELD_CHECK_ICON = lucide(P.shieldCheck);
export const VIDEO_ICON = lucide(P.video);
export const INFO_ICON = lucide(P.info);
export const FOLDER_GLYPH = lucide(P.folder, 'fm-glyph is-folder');
export const FILE_GLYPH = lucide(P.file, 'fm-glyph is-file');
