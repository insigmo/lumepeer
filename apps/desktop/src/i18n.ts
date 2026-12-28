// Design doc §19 phase 6: consent screen must be localized in at least two
// languages and support RTL. Arabic is chosen for the second locale precisely
// because it is RTL, not just a second LTR translation — that is the only way
// the `dir` switch actually gets exercised.

import { ar } from './locales/ar';
import { de } from './locales/de';
import { en } from './locales/en';
import { es } from './locales/es';
import { fr } from './locales/fr';
import { it } from './locales/it';
import { ja } from './locales/ja';
import { pl } from './locales/pl';
import { pt } from './locales/pt';
import { ru } from './locales/ru';
import { tr } from './locales/tr';
import { uk } from './locales/uk';
import { zh } from './locales/zh';

export type Locale = 'en' | 'ar' | 'ru' | 'de' | 'fr' | 'es' | 'pt' | 'it' | 'tr' | 'uk' | 'pl' | 'zh' | 'ja';

export const SUPPORTED_LOCALES: readonly Locale[] = [
  'en',
  'ar',
  'ru',
  'de',
  'fr',
  'es',
  'pt',
  'it',
  'tr',
  'uk',
  'pl',
  'zh',
  'ja',
];
export const DEFAULT_LOCALE: Locale = 'en';

// Each language's own name for itself, for the manual picker in the settings
// panel — a menu of languages is only readable if a person who doesn't yet
// read the current UI language can still find their own in it.
export const LOCALE_NAMES: Record<Locale, string> = {
  en: 'English',
  ar: 'العربية',
  ru: 'Русский',
  de: 'Deutsch',
  fr: 'Français',
  es: 'Español',
  pt: 'Português',
  it: 'Italiano',
  tr: 'Türkçe',
  uk: 'Українська',
  pl: 'Polski',
  zh: '中文',
  ja: '日本語',
};

export type TranslationKey =
  // The session agent's own indicator (ADR 0085 §3b). One string, because
  // the window it is on says nothing else: a person walking up to a machine
  // a service is hosting has to learn that fact and no more.
  | 'agent.indicator'
  | 'consent.none.title'
  | 'consent.none.body'
  | 'consent.request.title'
  | 'consent.request.body'
  | 'consent.full.input'
  | 'consent.full.terminal'
  | 'consent.full.reboot'
  | 'consent.full.files'
  | 'consent.full.clipboard'
  | 'consent.full.recording'
  | 'consent.full.displayMode'
  | 'consent.full.virtualDisplay'
  | 'consent.action.deny'
  | 'consent.action.allowView'
  | 'consent.action.allowFull'
  // A guest that came for a shell alone (ADR 0131): what the dialog says
  // instead of the screen body, and the one way to let it in.
  | 'consent.action.allowTerminal'
  | 'consent.request.terminalBody'
  | 'invite.create'
  | 'invite.refresh'
  | 'invite.refresh.note'
  | 'invite.connectLabel'
  | 'invite.connect'
  | 'invite.connectPlaceholder'
  | 'invite.connecting.dialing'
  | 'invite.connecting.awaitingConsent'
  | 'invite.connecting.awaitingCredentials'
  | 'invite.cancel'
  | 'invite.denied'
  | 'invite.failed'
  | 'invite.sessionNotResumed'
  | 'invite.freeLimitHost'
  | 'invite.newGuestKey'
  | 'invite.unreachable'
  | 'invite.badTicket'
  | 'invite.offline'
  | 'invite.createFailed'
  | 'invite.versionMismatch'
  | 'status.inputOn'
  | 'status.inputOff'
  | 'status.revoke'
  | 'status.secureDesktop.active'
  | 'status.recording.start'
  | 'status.recording.stop'
  | 'status.recording.on'
  | 'status.recording.needsGrant'
  | 'status.recording.requested'
  | 'status.recording.allow'
  | 'status.recording.decline'
  | 'status.recording.banner'
  | 'recordings.heading'
  | 'recordings.empty'
  | 'recordings.export'
  | 'recordings.exportAgain'
  | 'recordings.exporting'
  | 'recordings.exportedTo'
  | 'recordings.exportedNothing'
  | 'recordings.exportFailed'
  | 'recordings.megabytes'
  | 'recordings.kilobytes'
  | 'audit.heading'
  | 'audit.empty'
  | 'audit.disabled'
  | 'audit.filterFrom'
  | 'audit.filterTo'
  | 'audit.filterKind'
  | 'audit.filterAll'
  | 'audit.apply'
  | 'audit.time'
  | 'audit.peer'
  | 'audit.event'
  | 'audit.detail'
  | 'audit.export'
  | 'audit.exported'
  | 'audit.exportFailed'
  | 'audit.clear'
  | 'audit.clearConfirm'
  | 'audit.clearYes'
  | 'audit.clearNo'
  | 'audit.cleared'
  | 'audit.clearFailed'
  | 'audit.loadFailed'
  | 'audit.kind.consent_requested'
  | 'audit.kind.consent_granted'
  | 'audit.kind.consent_revoked'
  | 'audit.kind.consent_rejected_queue_full'
  | 'audit.kind.input_toggled'
  | 'audit.kind.recording_toggled'
  | 'audit.kind.file_action'
  | 'audit.kind.protocol_violation'
  | 'audit.kind.grant_changed'
  | 'audit.kind.unattended_login'
  | 'audit.kind.device_trust_changed'
  | 'audit.kind.reboot'
  | 'audit.kind.session_resumed'
  | 'system.heading'
  | 'system.autostart'
  | 'system.autostartNote'
  | 'system.autostartFailed'
  | 'system.h265'
  | 'system.h265Note'
  | 'system.h265OffByChannel'
  | 'system.h265Failed'
  | 'system.checkUpdates'
  | 'system.checking'
  | 'system.upToDate'
  | 'system.available'
  | 'system.installUpdate'
  | 'system.installing'
  | 'system.installedRestart'
  | 'system.updateFailed'
  | 'system.language'
  | 'system.language.systemDefault'
  // Light and dark, the version this is, and the launch-time update check
  // (ADR 0117).
  | 'system.appearance'
  | 'system.theme'
  | 'system.theme.system'
  | 'system.theme.light'
  | 'system.theme.dark'
  | 'system.version'
  // The donate buttons of the About section (ADR 0186).
  | 'donate.heading'
  | 'donate.note'
  | 'donate.action'
  | 'donate.openFailed'
  | 'legal.heading'
  | 'legal.eula'
  | 'legal.privacy'
  | 'legal.notices'
  | 'legal.read'
  | 'legal.back'
  | 'legal.loading'
  | 'legal.unavailable'
  | 'legal.copyright'
  | 'system.updates'
  | 'system.autoCheck'
  | 'system.autoCheckNote'
  | 'system.installNote'
  | 'system.updateOff'
  // The Lumepeer service installs updates (ADR 0169 §8).
  | 'system.installNoteService'
  | 'system.installingByService'
  | 'status.clipboardSynced'
  | 'status.reconnect'
  // Opens a shell on a remembered host and nothing else (ADR 0101), plus the
  // reason the item is unreachable for a host that granted a lesser role:
  // the `terminal` grant rides `Role::FullControl` alone.
  | 'status.reconnectTerminal'
  | 'status.reconnectTerminal.needsFullControl'
  | 'history.remove'
  | 'history.remove.confirm'
  | 'history.forgetPassword'
  | 'history.forgetPassword.hint'
  | 'history.forgetPassword.confirm'
  // "Check connection" on a remembered host's card (ADR 0167): the menu item,
  // why it disturbs nobody, and the line it leaves on the card.
  | 'history.check'
  | 'history.check.hint'
  | 'history.check.running'
  | 'history.check.dialing'
  | 'history.check.failed'
  | 'status.lastSeenJustNow'
  | 'status.lastSeenMinutesAgo'
  | 'status.lastSeenHoursAgo'
  | 'status.lastSeenDaysAgo'
  | 'status.role.viewOnly'
  | 'status.role.controlLimited'
  | 'status.role.fullControl'
  // A terminal session's row (ADR 0131): its role is the one its invite
  // named, but it holds a shell and nothing else.
  | 'status.role.terminal'
  | 'status.ready'
  | 'status.notReady'
  | 'status.noCapture'
  | 'status.noCapture.chromeos'
  | 'status.noEncoder'
  | 'status.unreachable'
  | 'status.startService'
  | 'consent.answerInSystemWindow'
  | 'status.askHost.control'
  | 'status.askHost.secureDesktopInput'
  | 'status.askHost.trustDevice'
  | 'titlebar.minimize'
  | 'titlebar.maximize'
  | 'titlebar.close'
  | 'sidebar.inviteLabel'
  | 'sidebar.copyCode'
  | 'sidebar.copied'
  | 'sidebar.settings'
  | 'sidebar.updateAvailable'
  | 'settings.heading'
  | 'settings.close'
  | 'settings.tab.access'
  | 'settings.tab.recordings'
  | 'settings.tab.shortcuts'
  | 'settings.tab.system'
  | 'settings.tab.about'
  | 'settings.tabs.label'
  | 'panel.heading'
  | 'connections.header'
  | 'connections.actions'
  | 'connections.preview'
  | 'connections.live'
  | 'connections.idle'
  | 'connections.online'
  | 'connections.offline'
  | 'connections.emptyTitle'
  | 'connections.emptySubtext'
  // The tooltip on a peer shown by its machine name: the label it is still
  // known by to everything that decides anything (ADR 0121).
  | 'connections.peerId'
  | 'hostbar.expand'
  | 'hostbar.collapse'
  | 'hostbar.openApp'
  | 'view.canvasLabel'
  | 'view.waiting'
  | 'view.reconnecting'
  | 'view.failed.title'
  | 'view.failed.body'
  | 'view.failed.dismiss'
  | 'view.unavailable.title'
  | 'view.unavailable.noCapture'
  | 'view.unavailable.noEncoder'
  | 'view.unavailable.captureDenied'
  | 'view.unavailable.encoderFailed'
  | 'view.unavailable.dismiss'
  | 'view.recording'
  | 'chat.logLabel'
  | 'chat.inputLabel'
  | 'chat.inputPlaceholder'
  | 'chat.send'
  | 'chat.open'
  | 'chat.close'
  | 'files.heading'
  | 'files.sendHint'
  | 'files.fromClipboard'
  | 'files.directory'
  | 'files.accept'
  | 'files.decline'
  | 'files.cancel'
  | 'files.incoming'
  | 'files.outgoing'
  | 'files.state.completed'
  | 'files.state.cancelled'
  | 'files.state.failed'
  | 'fileManager.heading'
  | 'fileManager.local'
  | 'fileManager.remote'
  | 'fileManager.up'
  | 'fileManager.loading'
  | 'fileManager.empty'
  | 'fileManager.truncated'
  | 'fileManager.localUnreadable'
  | 'fileManager.download'
  | 'fileManager.upload'
  | 'fileManager.refused.notGranted'
  | 'fileManager.refused.badPath'
  | 'fileManager.refused.unreadable'
  | 'fileManager.download.notGranted'
  | 'fileManager.download.badPath'
  | 'fileManager.download.unreadable'
  | 'fileManager.download.tooMany'
  | 'fm.hint'
  | 'fm.disconnect'
  | 'fm.lost'
  | 'fm.back'
  | 'fm.refresh'
  | 'fm.drives'
  | 'fm.path'
  | 'fm.newFolder'
  | 'fm.rename'
  | 'fm.delete'
  | 'fm.open'
  | 'fm.copy'
  | 'fm.paste'
  | 'fm.cancel'
  | 'fm.col.name'
  | 'fm.col.size'
  | 'fm.col.modified'
  | 'fm.dropHere'
  | 'fm.items'
  | 'fm.selected'
  | 'fm.copied'
  | 'fm.pasteOther'
  | 'fm.dropLocal'
  | 'fm.transfers'
  | 'fm.clearFinished'
  | 'fm.noTransfers'
  | 'fm.incoming'
  | 'fm.queued'
  | 'fm.preparing'
  | 'fm.confirmDelete.title'
  | 'fm.confirmDelete.one'
  | 'fm.confirmDelete.many'
  | 'fm.error.notGranted'
  | 'fm.error.badPath'
  | 'fm.error.exists'
  | 'fm.error.notFound'
  | 'fm.error.busy'
  | 'fm.error.failed'
  | 'fm.error.tooOld'
  | 'fm.error.noAnswer'
  | 'fm.failure.declined'
  | 'toolbar.dragHandle'
  | 'toolbar.settings'
  | 'toolbar.monitors'
  | 'toolbar.monitors.empty'
  | 'toolbar.monitors.entry'
  | 'toolbar.chat'
  | 'toolbar.chat.unread'
  | 'terminal.heading'
  | 'terminal.close'
  | 'terminal.idle'
  | 'terminal.opening'
  | 'terminal.running'
  | 'terminal.ended'
  | 'terminal.refusedHeading'
  | 'terminal.refused.notGranted'
  | 'terminal.refused.tooMany'
  | 'terminal.refused.cannotDropPrivileges'
  | 'terminal.refused.unavailable'
  | 'terminal.menu.copy'
  | 'terminal.menu.paste'
  | 'terminal.menu.selectAll'
  | 'toolbar.terminal'
  | 'status.terminal.active'
  | 'toolbar.files'
  | 'toolbar.files.pending'
  | 'toolbar.mic'
  | 'toolbar.sound'
  | 'toolbar.cad'
  | 'toolbar.record'
  | 'toolbar.record.asked'
  | 'toolbar.collapse'
  | 'toolbar.expand'
  | 'toolbar.fullscreen'
  | 'toolbar.fullscreen.exit'
  | 'toolbar.settings.displayMode'
  | 'toolbar.settings.fitHost'
  | 'toolbar.fitHost.note'
  | 'toolbar.fitHost.starting'
  | 'toolbar.fitHost.tooOld'
  | 'toolbar.fitHost.notGranted'
  | 'toolbar.fitHost.platformUnsupported'
  | 'toolbar.fitHost.inUse'
  | 'toolbar.fitHost.refused'
  | 'toolbar.settings.localCursor'
  | 'toolbar.settings.cursorEmbedded'
  | 'toolbar.settings.quality'
  | 'toolbar.quality.economy'
  | 'toolbar.touch.trackpad'
  | 'toolbar.touch.direct'
  | 'toolbar.keys'
  | 'keys.keyboard'
  | 'keys.more'
  | 'toolbar.quality.performance'
  | 'toolbar.quality.balance'
  | 'toolbar.quality.quality'
  | 'toolbar.settings.zoom'
  | 'toolbar.zoom.in'
  | 'toolbar.zoom.out'
  | 'macPermissions.heading'
  | 'macPermissions.lead'
  | 'macPermissions.screen.title'
  | 'macPermissions.screen.body'
  | 'macPermissions.accessibility.title'
  | 'macPermissions.accessibility.body'
  | 'macPermissions.microphone.title'
  | 'macPermissions.microphone.body'
  | 'macPermissions.state.granted'
  | 'macPermissions.state.notGranted'
  | 'macPermissions.state.denied'
  | 'macPermissions.allow'
  | 'macPermissions.openSettings'
  | 'macPermissions.restartNote'
  | 'macPermissions.later'
  | 'macPermissions.done'
  | 'macPermissions.settingsNote'
  | 'macPermissions.settingsOpen'
  | 'toolbar.settings.hostResolution'
  | 'toolbar.settings.hostResolutionWarning'
  | 'toolbar.hostResolution.empty.notGranted'
  | 'toolbar.hostResolution.empty.platformUnsupported'
  | 'toolbar.hostResolution.empty.noModesReported'
  | 'toolbar.display.fit'
  | 'toolbar.display.actual'
  | 'toolbar.display.scaled'
  | 'toolbar.hotkeys'
  | 'toolbar.hotkey.toggle-fullscreen'
  | 'toolbar.hotkey.cycle-display-mode'
  | 'toolbar.hotkey.reset-view'
  | 'toolbar.hotkey.toggle-chat'
  | 'toolbar.hotkey.send-cad'
  | 'toolbar.hotkey.toggle-toolbar'
  | 'toolbar.hotkey.toggle-keyboard-grab'
  // The statistics overlay of a view window (Ctrl+Alt+S by default).
  | 'stats.title'
  | 'stats.picture'
  | 'stats.fps'
  | 'stats.bitrate'
  | 'stats.frameSize'
  | 'stats.keyframes'
  | 'stats.queue'
  | 'stats.decode'
  | 'stats.rtt'
  | 'stats.path'
  | 'stats.loss'
  | 'stats.cwnd'
  | 'stats.unit.ms'
  | 'stats.unit.kb'
  | 'stats.unit.kbps'
  | 'toolbar.hotkey.toggle-stats'
  | 'shortcuts.lead'
  | 'shortcuts.press'
  | 'shortcuts.change'
  | 'shortcuts.reset'
  | 'shortcuts.error.modifier'
  | 'shortcuts.error.modifierMac'
  | 'shortcuts.error.key'
  | 'shortcuts.error.reserved'
  | 'shortcuts.error.taken'
  | 'unattended.heading'
  | 'unattended.explain'
  | 'unattended.indicator'
  | 'unattended.indicator.title'
  | 'unattended.state.on'
  | 'unattended.state.off'
  | 'unattended.password.label'
  | 'unattended.password.placeholder'
  | 'unattended.password.set'
  | 'unattended.password.change'
  | 'unattended.password.saved'
  | 'unattended.disable'
  | 'unattended.disable.confirm'
  | 'unattended.totp.label'
  | 'unattended.totp.on'
  | 'unattended.totp.off'
  | 'unattended.totp.secretHeading'
  | 'unattended.totp.secretBody'
  | 'unattended.totp.uriLabel'
  | 'unattended.totp.done'
  | 'unattended.role.label'
  | 'unattended.role.controlLimitedCurrent'
  | 'unattended.needsTrust'
  | 'unattended.logonScreen.label'
  | 'unattended.logonScreen.note'
  | 'unattended.managedByService'
  | 'unattended.openAccessSettings'
  | 'unattended.acceptAfterSignIn.label'
  | 'unattended.acceptAfterSignIn.note'
  | 'unattended.acceptAfterSignIn.on'
  | 'unattended.acceptAfterSignIn.off'
  | 'unattended.acceptAfterSignIn.turnOff'
  | 'access.heading'
  | 'access.explain'
  | 'book.heading'
  | 'book.explain'
  | 'book.empty'
  | 'book.remove'
  | 'book.remove.confirm'
  | 'book.trusted'
  | 'book.untrusted'
  | 'book.trust.confirmTitle'
  | 'book.trust.confirmBody'
  | 'book.trust.confirmAction'
  | 'book.trust.cancel'
  | 'book.untrust.confirm'
  | 'book.connected'
  | 'book.addFromSession'
  | 'creds.heading'
  | 'creds.body'
  | 'creds.password.label'
  | 'creds.password.placeholder'
  | 'creds.code.label'
  | 'creds.code.placeholder'
  | 'creds.submit'
  | 'creds.close'
  | 'creds.checking'
  | 'creds.remember'
  | 'creds.badPassword'
  | 'creds.badCode'
  | 'creds.lockedOut'
  | 'creds.unavailable'
  | 'creds.hostOutdated'
  | 'quality.path.direct'
  | 'quality.path.relay'
  | 'quality.path.mixed'
  | 'quality.path.unknown'
  | 'quality.path.obfuscated'
  | 'quality.transport.iroh'
  | 'quality.transport.obfuscated'
  | 'quality.fallbackLabel'
  | 'quality.fallback.noAnswer'
  | 'quality.fallback.lost'
  | 'quality.fallback.failed'
  | 'quality.rttLabel'
  | 'quality.lossLabel'
  | 'quality.goodputLabel'
  | 'quality.bitrateLabel'
  | 'quality.fpsLabel'
  | 'quality.relayLabel'
  | 'quality.codecLabel'
  | 'quality.ms'
  | 'quality.percent'
  | 'quality.kbps'
  | 'quality.fpsValue'
  | 'quality.unknown'
  // Restarting the host (ADR 0084). The host's own banner first, then what
  // the guest sees: the ask, the warning that a shutdown is one-way, and the
  // wait for a machine that is on its way back.
  | 'reboot.banner.reboot'
  | 'reboot.banner.shutdown'
  | 'reboot.banner.countdown'
  | 'reboot.banner.cancel'
  | 'reboot.ask.reboot'
  | 'reboot.ask.shutdown'
  | 'reboot.ask.shutdownWarning'
  | 'reboot.waiting.title'
  | 'reboot.waiting.body'
  | 'reboot.waiting.cancel'
  | 'resume.waiting.title'
  | 'resume.waiting.body'
  | 'resume.waiting.cancel'
  | 'history.autoReconnect'
  | 'history.autoReconnect.hint'
  // The invite as a link and a QR code (ADR 0192).
  | 'invite.qr.show'
  | 'invite.qr.title'
  | 'invite.qr.body'
  | 'invite.qr.expires'
  | 'invite.qr.copyLink'
  | 'invite.qr.failed'
  | 'invite.link.filled'
  // Waking a sleeping host over the network (ADR 0193)
  | 'history.wake'
  | 'history.wake.hint'
  | 'history.wake.running'
  | 'history.wake.woke'
  | 'history.wake.silent'
  | 'history.wake.unsent'
  | 'system.wake'
  | 'system.wakeReady'
  | 'system.wakeOffWindows'
  | 'system.wakeOffLinux'
  | 'system.wakeOffMacos'
  | 'system.wakeUnknown'
  | 'system.wakeNone'
  | 'system.wakeFastStartup'
  // L
  // A
  // N
  // /
  // V
  // P
  // N
  // -
  // o
  // n
  // l
  // y
  //  
  // m
  // o
  // d
  // e
  //  
  // (
  // A
  // D
  // R
  //  
  // 0
  // 1
  // 9
  // 5
  // )
  | 'status.readyLan'
  | 'status.notReadyLan'
  | 'quality.path.lan'
  | 'invite.lanUnreachable'
  | 'system.lanOnly'
  | 'system.lanOnlyNote'
  | 'system.lanOnlyFailed'
  | 'web.lead'
  | 'web.remember'
  | 'web.openApp'
  | 'web.ended.left'
  | 'web.ended.revoked'
  | 'web.noRelay'
  | 'web.noDecoder'
  | 'web.noSound'
  | 'web.files.choose'
  // The application for phones (ADR 0202).
  | 'mobile.lead'
  | 'mobile.scan'
  | 'mobile.scan.aim'
  | 'mobile.scan.denied'
  | 'mobile.noDecoder'
  | 'mobile.noSound'
  | 'share.offer'
  | 'share.lead'
  | 'share.heading'
  | 'share.preparing'
  | 'share.hint'
  | 'share.send'
  | 'share.copy'
  | 'share.copied'
  | 'share.renew'
  | 'share.somebody'
  | 'share.watching'
  | 'share.controlling'
  | 'share.disconnect'
  | 'share.stop'
  | 'share.touch.off'
  | 'share.touch.none'
  | 'share.touch.open'
  | 'share.touch.restricted'
  | 'share.touch.app'
  | 'share.failed'
  | 'share.asked'
  | 'share.noEncoder'
  | 'share.ended'
  | 'share.locked'
  | 'toolbar.phone.back'
  | 'toolbar.phone.home'
  | 'toolbar.phone.recents'
  | 'view.watchOnly.phone'
  | 'view.watchOnly.computer'
  | 'view.noPicture';

export type Dictionary = Record<TranslationKey, string | ((arg: string) => string)>;

const dictionaries: Record<Locale, Dictionary> = {
  en,
  ar,
  ru,
  de,
  fr,
  es,
  pt,
  it,
  tr,
  uk,
  pl,
  zh,
  ja,
};

export function dirOf(locale: Locale): 'ltr' | 'rtl' {
  return locale === 'ar' ? 'rtl' : 'ltr';
}

export function detectLocale(nav: Pick<Navigator, 'language' | 'languages'>): Locale {
  const candidates = nav.languages && nav.languages.length > 0 ? nav.languages : [nav.language];
  for (const raw of candidates) {
    const base = raw.split('-')[0]?.toLowerCase();
    if (base && (SUPPORTED_LOCALES as readonly string[]).includes(base)) {
      return base as Locale;
    }
  }
  return DEFAULT_LOCALE;
}

// The manual language picker (settings panel) is a single-window UI setting,
// not session state, so it lives in localStorage rather than behind an
// ActorStores path (which is for real on-disk stores shared across test
// actors) or the read-only config.rs.
const LOCALE_STORAGE_KEY = 'lumepeer.locale';

/** The language a person picked by hand, or null for "system default". */
export function getStoredLocaleChoice(): Locale | null {
  try {
    const raw = localStorage.getItem(LOCALE_STORAGE_KEY);
    return raw !== null && (SUPPORTED_LOCALES as readonly string[]).includes(raw)
      ? (raw as Locale)
      : null;
  } catch {
    // Storage can be unavailable (private browsing, disabled site data). The
    // picker still works for the running session, it just won't survive a
    // restart.
    return null;
  }
}

/** Saves a manual choice, or clears it when `choice` is null ("system default"). */
export function setStoredLocaleChoice(choice: Locale | null): void {
  try {
    if (choice === null) {
      localStorage.removeItem(LOCALE_STORAGE_KEY);
    } else {
      localStorage.setItem(LOCALE_STORAGE_KEY, choice);
    }
  } catch {
    // Nothing to recover: the choice still applies to this running session.
  }
}

/** Resolution order: saved choice, then the OS/webview locale, then the default. */
export function resolveLocale(nav: Pick<Navigator, 'language' | 'languages'>): Locale {
  return getStoredLocaleChoice() ?? detectLocale(nav);
}

export function t(locale: Locale, key: TranslationKey, arg?: string): string {
  const entry = dictionaries[locale][key];
  return typeof entry === 'function' ? entry(arg ?? '') : entry;
}
