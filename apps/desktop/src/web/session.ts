// The browser's stand-in for the Rust side of the desktop application (ADR
// 0203): the view window's commands, answered from the guest core running in
// this page. `view.ts` and everything it draws are the desktop's own; this is
// the one layer between them and `crates/webguest`.

import type { Guest, Picture } from '#guest-core';

import type { ChatRow } from '../chat';
import type { FileTransfers, TransferRow, TransferState } from '../file-transfers';
import type { HostDisplayModesDto, HostDisplayModeUnavailableReason, MonitorDto } from '../toolbar';
import {
  CHUNK_FRAME_HEADER_BYTES,
  CHUNK_RESPONSE_HEADER_BYTES,
  WireCodec,
} from '../view-decoder';
import type { MediaStats } from '../view-stats';
import { MODIFIER_CTRL, MODIFIER_META } from '../view-window';
import type { VirtualDisplayStatus } from '../virtual-display';

/** The one peer a page has: `peer` in the commands, which it ignores. */
export const PEER = '';

/** `Hello.features` for what the view window does itself. The codecs come on top. */
export const FEATURES: readonly string[] = [
  'cursor-shape',
  'stream-scale',
  'stream-size',
  'display-mode',
  'remote-sas',
  'reboot',
];

/** `Hello.features` where the only keyboard is on the screen (ADR 0211). */
export const TEXT_FIELD_FEATURE = 'text-field';

/** `Hello.features` for a codec this browser decodes. */
export const CODEC_FEATURE: Readonly<Partial<Record<WireCodec, string>>> = {
  [WireCodec.Av1]: 'codec-av1',
  [WireCodec.H265]: 'codec-h265',
};

/** The view statuses this side sets; the numbers are `ViewStatus::code`. */
enum Status {
  Waiting = 0,
  Live = 1,
  Reconnecting = 2,
}

/** What a host that has no picture says, as a view status. */
const UNAVAILABLE_STATUS: Readonly<Record<string, number>> = {
  NoCaptureBackend: 4,
  NoEncoder: 5,
  SecureDesktopActive: 6,
  CaptureDenied: 7,
  EncoderFailed: 8,
};

const FLAG_INPUT = 0b1;
const FLAG_RECORDING = 0b10;
const FLAG_DESYNC = 0b100;
const FLAG_AUDIO = 0b1000;

/** The protocol minors that brought the messages a page sends. */
const MINOR = {
  streamScale: 7,
  displayMode: 9,
  streamSize: 10,
  deviceInfo: 21,
  encoderSelect: 23,
  bitrateCeiling: 25,
  virtualDisplay: 27,
} as const;

/** `ENCODE_DEFAULT_BITRATE_KBPS`: a preset that asks for a sharp picture. */
const SHARP_BITRATE_KBPS = 8000;

/** How long a chunk request waits before it answers with the status alone. */
const CHUNK_WAIT_MS = 1000;

/** The period the statistics speak about. */
const STATS_WINDOW_MS = 2000;

/** `MAX_CONCURRENT_FILE_TRANSFERS`: offers beyond it are refused. */
const FILES_AT_ONCE = 3;

/** The V key's evdev code, which is what `input_press` carries. */
const KEY_V = 47;

/** Why there is no session any more: `End` of the guest core, in its words. */
export type EndReason =
  | 'left'
  | 'denied'
  | 'revoked'
  | 'ticket'
  | 'version'
  | 'free_limit'
  | 'refused'
  | 'lost';

/** Why the host did not take a password. */
export type PasswordProblem =
  | 'BadPassword'
  | 'BadCode'
  | 'Unavailable'
  | 'HostOutdated'
  | { lockedOutSecs: number };

/** What the page around the view is told. */
export interface SessionHooks {
  /** The host is there and its person is being asked. */
  reached(): void;
  /** The host let this guest in. Once, not again after a reconnect. */
  granted(): void;
  passwordAsked(codeRequired: boolean): void;
  passwordRefused(problem: PasswordProblem): void;
  ended(reason: EndReason): void;
  /** Offers, transfers or what the host takes changed. */
  filesChanged(): void;
  toggleFiles(): void;
  /** An accepted file is here, whole and checked. */
  save(name: string, file: Blob): void;
  /** One Opus packet; empty for a lost one. */
  sound(timestampUs: number, packet: Uint8Array<ArrayBuffer>): void;
  mute(muted: boolean): void;
  /** This browser cannot decode what the host sends. */
  cannotDecode(): void;
  /** Whether this guest's last click landed in a text field of the host. */
  textField(focused: boolean): void;
  /** The host said what it is called and what system it runs. */
  named(name: string, os: string): void;
}

/** The pieces of a browser the session uses, for tests to replace. */
export interface Surroundings {
  readClipboard(): Promise<string>;
  writeClipboard(text: string): Promise<void>;
  /** Takes the system's own key chords, or gives them back. */
  grabKeys(on: boolean): void;
  now(): number;
  device: { name: string; os: string };
  /** Whether everything goes through a relay; `null` where that is not known. */
  relay: boolean | null;
}

type Fields = Record<string, unknown>;

/** What `Said` in `crates/webguest/src/wire.rs` writes. */
type Said =
  | { type: 'reached'; minor: number }
  | { type: 'granted'; role: 'ViewOnly' | 'ControlLimited' | 'FullControl' }
  | { type: 'password_asked'; code_required: boolean }
  | { type: 'password_refused'; reason: string | { LockedOut: { remaining_secs: number } } }
  | { type: 'password_withheld' }
  | { type: 'chat'; text: string }
  | { type: 'clipboard'; text: string }
  | { type: 'file_offered'; name: string; size: number }
  | { type: 'file_progress'; id: number; incoming: boolean; moved: number }
  | { type: 'file_ended'; id: number; incoming: boolean; completed: boolean }
  | { type: 'reconnecting' }
  | { type: 'cursor'; width: number; height: number; hotspot_x: number; hotspot_y: number }
  | { type: 'message'; message: string | Fields }
  | { type: 'ended'; reason: EndReason };

/** A file in the panel, and what the guest core calls it. */
type Transfer = TransferRow & { id: number };

/** The id of a file the guest core has not been given yet. */
const UNOFFERED = -1;

interface Preset {
  scale_percent: number;
  fps: number;
  sharp: boolean;
  max_kbps: number | null;
}

/** `NotGranted` as the desktop's commands spell it: `not_granted`. */
function snake(name: string): string {
  return name.replace(/(?<=[a-z])(?=[A-Z])/g, '_').toLowerCase();
}

/** `crates/core`'s `VirtualDisplayStatus` as `host_virtual_display` answers it. */
function virtualDisplay(status: unknown): VirtualDisplayStatus {
  if (status === 'Offered' || status === 'Starting') {
    return { state: status === 'Offered' ? 'offered' : 'starting' };
  }
  const { Ready, Unavailable } = status as {
    Ready?: { monitor_id: number; width: number; height: number };
    Unavailable?: string;
  };
  return Ready
    ? { state: 'ready', ...Ready }
    : ({ state: 'unavailable', reason: snake(Unavailable ?? 'Refused') } as VirtualDisplayStatus);
}

/** The frames of the last {@link STATS_WINDOW_MS}, and all of them counted. */
class Reception {
  #recent: { at: number; bytes: number; keyframe: boolean }[] = [];
  #frames = 0;
  #keyframes = 0;

  arrived(at: number, bytes: number, keyframe: boolean): void {
    this.#recent.push({ at, bytes, keyframe });
    this.#frames += 1;
    this.#keyframes += keyframe ? 1 : 0;
    this.#forget(at);
  }

  #forget(now: number): void {
    const old = this.#recent.findIndex((frame) => now - frame.at <= STATS_WINDOW_MS);
    this.#recent.splice(0, old < 0 ? this.#recent.length : old);
  }

  read(now: number, relay: boolean | null): MediaStats {
    this.#forget(now);
    const sizes = this.#recent.map((frame) => frame.bytes);
    const total = sizes.reduce((sum, size) => sum + size, 0);
    const seconds = STATS_WINDOW_MS / 1000;
    return {
      fps: sizes.length / seconds,
      kbps: Math.round((total * 8) / 1000 / seconds),
      frame_bytes_avg: sizes.length === 0 ? 0 : Math.round(total / sizes.length),
      frame_bytes_max: Math.max(0, ...sizes),
      keyframes_recent: this.#recent.filter((frame) => frame.keyframe).length,
      frames: this.#frames,
      keyframes: this.#keyframes,
      // What only the desktop's own receiver measures.
      queue_ms: null,
      queue_max_ms: null,
      rtt_ms: null,
      cwnd_bytes: null,
      lost_packets: null,
      congestion_events: null,
      relay,
    };
  }
}

export class WebSession {
  readonly #guest: Guest;
  readonly #hooks: SessionHooks;
  readonly #around: Surroundings;

  #over = false;
  #minor = 0;
  #granted = false;
  #input = false;
  #recording = false;
  #heard = false;
  #status: number = Status.Waiting;
  #codec: WireCodec = WireCodec.H264;
  #desync = false;
  #hostOs: string | null = null;
  #monitors: MonitorDto[] = [];
  #modes: HostDisplayModesDto = { modes: [], reason: null };
  #virtual: VirtualDisplayStatus | null = null;
  #encoders: string[] = [];
  #cursor: { seq: number; response: Uint8Array<ArrayBuffer> } | null = null;
  #chat: ChatRow[] = [];
  #reception = new Reception();

  // What this guest asked of the picture, said again to a resumed session,
  // which starts from the host's defaults.
  #preset: Preset | null = null;
  #size: { width: number; height: number } | null = null;
  #encoder: string | null = null;
  #display: Fields | null = null;

  /** The one read of the picture queue under way, kept over chunk requests. */
  #pictures: Promise<Picture[] | undefined> | null = null;
  /** Wakes a chunk request that waits. */
  #wake: () => void = () => {};
  /** The state the last chunk answer carried. */
  #told = -1;
  /** Whether the host has yet to take this guest back after a lost link. */
  #resuming = false;

  #offers: { name: string; size: number }[] = [];
  /** Files accepted that the guest core has not named yet, oldest first. */
  #accepted: { name: string; size: number }[] = [];
  #transfers: Transfer[] = [];
  /** Sends the next file that waits for one of the others to be over. */
  #freed: () => void = () => {};
  #filesTaken = true;
  #clipboardTaken = true;

  /** Text from the host this page could not put on the clipboard yet. */
  #unwritten: string | null = null;
  /** Whether the host's clipboard arrived since the toolbar last asked. */
  #pulled: string | null = null;
  #clipboardRefused = false;
  #clipboardSaid: string | null = null;
  /** Set while a paste reads the clipboard: keys wait behind it, in order. */
  #pasting: Promise<void> | null = null;
  #grab = true;

  constructor(guest: Guest, hooks: SessionHooks, around: Surroundings) {
    this.#guest = guest;
    this.#hooks = hooks;
    this.#around = around;
    void this.#readEvents();
    void this.#readSound();
  }

  /** Answers one of the view window's commands. Rejects once the session is over. */
  async invoke(command: string, params: Fields = {}): Promise<unknown> {
    if (this.#over) {
      throw new Error('the session is over');
    }
    const args = (params['args'] ?? {}) as Fields;
    switch (command) {
      case 'input_pointer_move':
        return this.#sendInput(0, 0, args, { PointerMove: { x: args['x'], y: args['y'] } });
      case 'input_press':
        return this.#press(args);
      case 'input_wheel':
        return this.#sendInput(0, 0, args, { Wheel: { dx: args['dx'], dy: args['dy'] } });
      case 'view_next_chunk':
        return this.#nextChunk(args['need_keyframe'] === true);
      case 'view_next_frame':
        // Asked for only when the browser's own decoder is no use: there is
        // no worker behind this page to hand the picture to.
        this.#hooks.cannotDecode();
        throw new Error('this browser cannot decode the picture');
      case 'view_h265_failed':
        return this.#leaveH265();
      case 'view_cursor':
        return this.#cursorSince(args['since_seq'] as number);
      case 'view_media_stats':
        return this.#reception.read(this.#around.now(), this.#around.relay);
      case 'view_host_os':
        return this.#hostOs;
      case 'view_set_scale':
        this.#preset = args as unknown as Preset;
        return this.#sayPreset();
      case 'view_set_size':
        this.#size = { width: args['width'] as number, height: args['height'] as number };
        return this.#saySize();
      case 'view_audio_mute':
        this.#hooks.mute(args['muted'] === true);
        return null;
      case 'view_keyboard_grab':
        if (typeof args['on'] === 'boolean') {
          this.#grab = args['on'];
          this.#around.grabKeys(this.#grab);
        }
        return this.#grab;
      case 'monitors_list':
        return this.#monitors;
      case 'monitor_select':
        return this.#send({ MonitorSelect: { monitor_id: args['monitor_id'] } });
      case 'host_display_modes':
        return this.#modes;
      case 'host_display_set_mode':
        return this.#ask(MINOR.displayMode, { DisplaySetMode: { mode_id: args['mode_id'] } });
      case 'host_virtual_display':
        return this.#virtual;
      case 'host_virtual_display_request':
        this.#display = {
          VirtualDisplayRequest: {
            width: args['width'],
            height: args['height'],
            scale_percent: args['scale_percent'],
            refresh_hz: 60,
          },
        };
        return this.#ask(MINOR.virtualDisplay, this.#display);
      case 'host_virtual_display_remove':
        this.#display = null;
        return this.#ask(MINOR.virtualDisplay, 'VirtualDisplayRemove');
      case 'sas_request':
        return this.#send('SasRequest');
      case 'record_request':
        return this.#send('RecordRequest');
      case 'reboot_request':
        return this.#send({ RebootRequest: { mode: args['mode'] } });
      case 'clipboard_pull': {
        const text = this.#pulled;
        this.#pulled = null;
        return text;
      }
      case 'chat_transcript':
        return this.#chat;
      case 'chat_send':
        await this.#guest.chat(args['text'] as string);
        this.#said(true, args['text'] as string);
        return null;
      case 'files_window_open':
        this.#hooks.toggleFiles();
        return null;
      case 'file_transfers':
        return this.files();
      case 'file_accept':
        return this.#answerFile(args['accept'] === true);
      case 'file_abort':
        return this.#abortFile(args['transfer_id'] as number);
      case 'session_revoke':
        return this.leave();
      default:
        // The terminal and the microphone, which this page does not offer.
        throw new Error(`${command} is not available in a browser`);
    }
  }

  /** Whether the host takes files from this guest. */
  get filesTaken(): boolean {
    return this.#filesTaken;
  }

  /** The offers waiting for an answer, and every transfer of this session. */
  files(): FileTransfers {
    return {
      offers: this.#offers.map((offer) => ({
        peer_label: PEER,
        ...offer,
        from_clipboard: false,
      })),
      transfers: [...this.#transfers].reverse(),
    };
  }

  /** Offers the host files somebody picked or dropped, a few at a time. */
  async sendFiles(files: Iterable<File>): Promise<void> {
    const rows = [...files].map(
      (file) => [file, this.#addTransfer(UNOFFERED, false, file.name, file.size)] as const,
    );
    for (const [file, row] of rows) {
      while (this.#sending() >= FILES_AT_ONCE) {
        await new Promise<void>((resolve) => {
          this.#freed = resolve;
        });
      }
      if (row.state !== 'running') {
        continue;
      }
      try {
        // Named only once its hash is known, which reads the whole file.
        row.id = await this.#guest.offer_file(file);
        if (this.#transfers[row.transfer_id]?.state !== 'running') {
          await this.#guest.cancel_file(row.id, false);
        }
      } catch {
        // A name the protocol does not carry, a file that went away.
        this.#settle(row, 'failed');
      }
    }
  }

  #sending(): number {
    return this.#transfers.filter((row) => row.state === 'running' && row.id !== UNOFFERED).length;
  }

  #settle(row: Transfer, state: TransferState): void {
    row.state = state;
    this.#freed();
    this.#hooks.filesChanged();
  }

  async password(password: string, code: string, remember = false): Promise<void> {
    await this.#guest.password(password, code === '' ? undefined : code, remember);
  }

  async leave(): Promise<void> {
    await this.#guest.leave();
  }

  /**
   * Puts what the host copied onto this machine's clipboard, now that the
   * person did something: some browsers allow it at no other time.
   */
  async gesture(): Promise<void> {
    const text = this.#unwritten;
    if (text === null) {
      return;
    }
    this.#unwritten = null;
    try {
      await this.#around.writeClipboard(text);
      this.#clipboardSaid = text;
      this.#pulled = text;
    } catch {
      this.#unwritten ??= text;
    }
  }

  // --- to the host -------------------------------------------------------

  async #send(message: string | Fields): Promise<null> {
    await this.#guest.send(JSON.stringify(message));
    return null;
  }

  /** Sends what only a host of at least `minor` can read. */
  async #ask(minor: number, message: string | Fields): Promise<null> {
    if (this.#minor < minor) {
      throw new Error('the host is too old for this');
    }
    return this.#send(message);
  }

  async #sendInput(
    logical: number,
    scancode: number,
    args: Fields,
    detail: string | Fields,
  ): Promise<null> {
    if (this.#pasting) {
      await this.#pasting;
    }
    if (!this.#input) {
      return null;
    }
    return this.#send({
      InputEvent: { logical, scancode, modifiers: args['modifiers'], detail },
    });
  }

  async #press(args: Fields): Promise<null> {
    const modifiers = args['modifiers'] as number;
    if (
      args['pressed'] === true &&
      args['scancode'] === KEY_V &&
      (modifiers & (MODIFIER_CTRL | MODIFIER_META)) !== 0
    ) {
      const reading = this.#offerClipboard().finally(() => {
        if (this.#pasting === reading) {
          this.#pasting = null;
        }
      });
      this.#pasting = reading;
    }
    return this.#sendInput(
      args['logical'] as number,
      args['scancode'] as number,
      args,
      args['pressed'] === true ? 'Press' : 'Release',
    );
  }

  /** Tells the host what a paste is about to need. */
  async #offerClipboard(): Promise<void> {
    if (!this.#input || !this.#clipboardTaken || this.#clipboardRefused) {
      return;
    }
    let text: string;
    try {
      text = await this.#around.readClipboard();
    } catch {
      // Somebody said no, and asking at every paste would not change it.
      this.#clipboardRefused = true;
      return;
    }
    if (text === '' || text === this.#clipboardSaid) {
      return;
    }
    try {
      await this.#guest.clipboard(text);
      this.#clipboardSaid = text;
    } catch {
      // More than the protocol carries, or the session is over.
    }
  }

  async #sayPreset(): Promise<null> {
    const preset = this.#preset;
    if (!preset || !this.#granted || this.#minor < MINOR.streamScale) {
      return null;
    }
    await this.#send({ StreamScaleRequest: { scale_percent: preset.scale_percent } });
    if (this.#minor >= MINOR.bitrateCeiling) {
      await this.#send({ BitrateCeiling: { max_kbps: preset.max_kbps ?? 0 } });
    }
    return this.#send({
      QualityAdjust: {
        target_fps: preset.fps,
        target_bitrate_kbps: preset.sharp ? SHARP_BITRATE_KBPS : 0,
      },
    });
  }

  async #saySize(): Promise<null> {
    if (!this.#size || !this.#granted || this.#minor < MINOR.streamSize) {
      return null;
    }
    return this.#send({ StreamSizeRequest: this.#size });
  }

  async #leaveH265(): Promise<null> {
    const other = ['H264Hardware', 'Av1Hardware', 'Av1Software'].find((choice) =>
      this.#encoders.includes(choice),
    );
    if (other === undefined) {
      throw new Error('the host has not offered another codec');
    }
    this.#encoder = other;
    return this.#ask(MINOR.encoderSelect, { EncoderSelect: { choice: other } });
  }

  // --- the picture -------------------------------------------------------

  /** `view_next_chunk`: the frames that came, or the status when it changed. */
  async #nextChunk(needKeyframe: boolean): Promise<ArrayBuffer> {
    if (needKeyframe) {
      await this.#send('KeyframeRequest');
    }
    let timer: ReturnType<typeof setTimeout> | undefined;
    const woken = new Promise<null>((resolve) => {
      this.#wake = () => resolve(null);
      timer = setTimeout(() => resolve(null), CHUNK_WAIT_MS);
    });
    // Kept while nothing is taken from it: a frame this read has already
    // taken out of the queue would otherwise be lost with it.
    this.#pictures ??= this.#guest.next_pictures();
    const pictures =
      this.#state() === this.#told ? await Promise.race([this.#pictures, woken]) : null;
    clearTimeout(timer);
    if (pictures === undefined || this.#over) {
      throw new Error('the session is over');
    }
    if (pictures !== null) {
      this.#pictures = null;
    }
    return this.#chunk(pictures ?? []);
  }

  /** Status and flags together: what a waiting chunk request is woken for. */
  #state(): number {
    return (this.#status << 8) | this.#flags();
  }

  #flags(): number {
    return (
      (this.#input ? FLAG_INPUT : 0) |
      (this.#recording ? FLAG_RECORDING : 0) |
      (this.#heard ? FLAG_AUDIO : 0)
    );
  }

  #chunk(pictures: Picture[]): ArrayBuffer {
    const frames: [kind: number, timestampUs: number, data: Uint8Array][] = [];
    for (const picture of pictures) {
      if (picture[0] === 0) {
        // Nothing before this can be decoded with anything after it.
        frames.length = 0;
        this.#desync = true;
      } else {
        frames.push(picture);
      }
    }
    if (frames.length > 0) {
      this.#status = Status.Live;
    }
    const now = this.#around.now();
    const bytes = frames.reduce((sum, [, , data]) => sum + CHUNK_FRAME_HEADER_BYTES + data.length, 0);
    const response = new Uint8Array(CHUNK_RESPONSE_HEADER_BYTES + bytes);
    const view = new DataView(response.buffer);
    view.setUint8(0, this.#status);
    view.setUint8(1, this.#flags() | (this.#desync ? FLAG_DESYNC : 0));
    view.setUint16(2, frames.length, true);
    view.setUint8(8, this.#codec);
    let at = CHUNK_RESPONSE_HEADER_BYTES;
    for (const [kind, timestampUs, data] of frames) {
      view.setUint8(at, kind === 1 ? 1 : 0);
      view.setBigUint64(at + 1, BigInt(timestampUs), true);
      view.setUint32(at + 9, data.length, true);
      response.set(data, at + CHUNK_FRAME_HEADER_BYTES);
      at += CHUNK_FRAME_HEADER_BYTES + data.length;
      this.#reception.arrived(now, data.length, kind === 1);
    }
    this.#desync = false;
    this.#told = this.#state();
    return response.buffer;
  }

  /** `view_cursor`: the header, and the pixels only when they are new. */
  #cursorSince(seq: number): ArrayBuffer {
    if (!this.#cursor) {
      return new ArrayBuffer(12);
    }
    const { response } = this.#cursor;
    return (this.#cursor.seq === seq ? response.slice(0, 12) : response).buffer;
  }

  #cursorChanged(
    said: { width: number; height: number; hotspot_x: number; hotspot_y: number },
    rgba: Uint8Array,
  ): void {
    const seq = (this.#cursor?.seq ?? 0) + 1;
    const response = new Uint8Array(12 + rgba.length);
    const view = new DataView(response.buffer);
    view.setUint32(0, seq, true);
    view.setUint16(4, said.width, true);
    view.setUint16(6, said.height, true);
    view.setUint16(8, said.hotspot_x, true);
    view.setUint16(10, said.hotspot_y, true);
    response.set(rgba, 12);
    this.#cursor = { seq, response };
  }

  // --- files -------------------------------------------------------------

  #addTransfer(id: number, incoming: boolean, name: string, size: number): Transfer {
    const row: Transfer = {
      id,
      peer_label: PEER,
      // Not the id: the two directions number their files on their own.
      transfer_id: this.#transfers.length,
      name,
      size,
      moved: 0,
      incoming,
      state: 'running',
      from_clipboard: false,
      directory: false,
    };
    this.#transfers.push(row);
    this.#hooks.filesChanged();
    return row;
  }

  /** The row of a file the guest core speaks of, made if this is the first word. */
  #transfer(id: number, incoming: boolean): Transfer | undefined {
    const row = this.#transfers.find((row) => row.id === id && row.incoming === incoming);
    const file = !row && incoming ? this.#accepted.shift() : undefined;
    return file ? this.#addTransfer(id, true, file.name, file.size) : row;
  }

  async #answerFile(accept: boolean): Promise<null> {
    const offer = this.#offers.shift();
    if (!offer) {
      return null;
    }
    if (accept) {
      this.#accepted.push(offer);
    }
    this.#hooks.filesChanged();
    await this.#guest.answer_file(
      accept ? (file) => this.#hooks.save(offer.name, file) : undefined,
    );
    return null;
  }

  async #abortFile(transferId: number): Promise<null> {
    const row = this.#transfers[transferId];
    if (row?.state === 'running') {
      this.#settle(row, 'cancelled');
      if (row.id !== UNOFFERED) {
        await this.#guest.cancel_file(row.id, row.incoming);
      }
    }
    return null;
  }

  // --- from the host -----------------------------------------------------

  async #readEvents(): Promise<void> {
    try {
      for (let next = await this.#guest.next_event(); next; next = await this.#guest.next_event()) {
        this.#hear(JSON.parse(next[0]) as Said, next[1]);
      }
    } finally {
      this.#end('lost');
    }
  }

  async #readSound(): Promise<void> {
    for (let next = await this.#guest.next_sound(); next; next = await this.#guest.next_sound()) {
      if (!this.#heard) {
        this.#heard = true;
        this.#wake();
      }
      this.#hooks.sound(next[0], next[1]);
    }
  }

  #end(reason: EndReason): void {
    if (this.#over) {
      return;
    }
    this.#over = true;
    this.#input = false;
    this.#wake();
    this.#hooks.ended(reason);
  }

  #said(outgoing: boolean, text: string): void {
    this.#chat.push({ outgoing, text, atUnix: Math.floor(Date.now() / 1000) });
  }

  #hear(said: Said, bytes: Uint8Array | undefined): void {
    switch (said.type) {
      case 'reached':
        this.#minor = said.minor;
        if (said.minor >= MINOR.deviceInfo) {
          void this.#send({ DeviceInfo: this.#around.device }).catch(() => undefined);
        }
        this.#hooks.reached();
        break;
      case 'granted':
        this.#enter(said.role !== 'ViewOnly');
        break;
      case 'password_asked':
        this.#hooks.passwordAsked(said.code_required);
        break;
      case 'password_refused':
        this.#hooks.passwordRefused(
          typeof said.reason === 'string'
            ? (said.reason as PasswordProblem)
            : { lockedOutSecs: said.reason.LockedOut.remaining_secs },
        );
        break;
      case 'password_withheld':
        this.#hooks.passwordRefused('HostOutdated');
        break;
      case 'chat':
        this.#said(false, said.text);
        break;
      case 'clipboard':
        this.#unwritten = said.text;
        void this.gesture();
        break;
      case 'file_offered':
        this.#offers.push({ name: said.name, size: said.size });
        this.#hooks.filesChanged();
        break;
      case 'file_progress': {
        const row = this.#transfer(said.id, said.incoming);
        if (row) {
          row.moved = said.moved;
          this.#hooks.filesChanged();
        }
        break;
      }
      case 'file_ended': {
        const row = this.#transfer(said.id, said.incoming);
        if (row?.state === 'running') {
          row.moved = said.completed ? row.size : row.moved;
          this.#settle(row, said.completed ? 'completed' : 'failed');
        }
        break;
      }
      case 'reconnecting':
        this.#input = false;
        this.#resuming = true;
        this.#setStatus(Status.Reconnecting);
        break;
      case 'cursor':
        if (bytes) {
          this.#cursorChanged(said, bytes);
        }
        break;
      case 'message':
        this.#hearMessage(said.message);
        break;
      case 'ended':
        this.#end(said.reason);
        break;
    }
  }

  #setStatus(status: number): void {
    this.#status = status;
    this.#wake();
  }

  /** The host let this guest in, changed its role, or took it back. */
  #enter(input: boolean): void {
    this.#input = input;
    if (!this.#granted) {
      this.#granted = true;
      this.#hooks.granted();
    } else if (this.#resuming) {
      const again = async (): Promise<void> => {
        await this.#sayPreset();
        await this.#saySize();
        if (this.#encoder !== null) {
          await this.#send({ EncoderSelect: { choice: this.#encoder } });
        }
        if (this.#display) {
          await this.#send(this.#display);
        }
      };
      void again().catch(() => undefined);
    }
    this.#resuming = false;
    if (this.#status === Status.Reconnecting) {
      this.#status = Status.Waiting;
    }
    this.#wake();
  }

  #hearMessage(message: string | Fields): void {
    if (typeof message === 'string') {
      return;
    }
    const [name, body] = Object.entries(message)[0] ?? [];
    const fields = body as Fields;
    switch (name) {
      case 'MediaCodec':
        this.#codec = fields['codec'] as WireCodec;
        break;
      case 'MediaUnavailable':
        this.#setStatus(UNAVAILABLE_STATUS[body as string] ?? this.#status);
        break;
      case 'MonitorsList':
        this.#monitors = fields['monitors'] as MonitorDto[];
        break;
      case 'DisplayModesList':
        this.#modes = {
          modes: fields['modes'] as HostDisplayModesDto['modes'],
          reason:
            fields['reason'] === null
              ? null
              : (snake(fields['reason'] as string) as HostDisplayModeUnavailableReason),
        };
        break;
      case 'VirtualDisplayStatus':
        this.#virtual = virtualDisplay(body);
        break;
      case 'EncoderOptions':
        this.#encoders = fields['available'] as string[];
        break;
      case 'DeviceInfo':
        this.#hostOs = fields['os'] as string;
        this.#hooks.named(fields['name'] as string, this.#hostOs);
        break;
      case 'TextField':
        this.#hooks.textField(fields['focused'] === true);
        break;
      case 'RecordAck':
        this.#recording = body === true;
        this.#wake();
        break;
      case 'SessionGrants':
        this.#clipboardTaken = fields['clipboard_write'] === true;
        this.#filesTaken = fields['file_transfer'] === true;
        this.#hooks.filesChanged();
        break;
      default:
        break;
    }
  }
}
