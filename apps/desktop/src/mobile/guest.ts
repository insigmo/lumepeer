// The guest core of the phone application (ADR 0202), behind the interface the
// browser's has: the same names, answered by `apps/mobile/src-tauri` instead
// of a WebAssembly module.

import type { Guest, Picture } from '#guest-core';

/** The two things this needs of `@tauri-apps/api/core`. */
export interface Bridge {
  invoke<T>(command: string, args?: Record<string, unknown>): Promise<T>;
  /** Something Rust can call `hear` through. */
  channel(hear: (wanted: Wanted) => void): unknown;
}

/** `Wanted` of `files.rs`: the part of a file Rust asks for. */
export interface Wanted {
  ticket: number;
  offset: number;
  max: number;
}

const TIME_BYTES = 8;
const LENGTH_BYTES = 4;

/** `next_pictures` of `guest.rs`, taken apart. */
export function readPictures(answer: ArrayBuffer): Picture[] {
  const view = new DataView(answer);
  const pictures: Picture[] = [];
  let at = 0;
  while (at < answer.byteLength) {
    const kind = view.getUint8(at) as 0 | 1 | 2;
    at += 1;
    if (kind === 0) {
      pictures.push([0]);
      continue;
    }
    const time = Number(view.getBigUint64(at, true));
    const length = view.getUint32(at + TIME_BYTES, true);
    at += TIME_BYTES + LENGTH_BYTES;
    pictures.push([kind, time, new Uint8Array(answer, at, length)]);
    at += length;
  }
  return pictures;
}

/** `next_event` of `guest.rs`, taken apart. */
export function readEvent(
  answer: ArrayBuffer,
): [json: string, bytes: Uint8Array<ArrayBuffer> | undefined] {
  const end = LENGTH_BYTES + new DataView(answer).getUint32(0, true);
  const json = new TextDecoder().decode(new Uint8Array(answer, LENGTH_BYTES, end - LENGTH_BYTES));
  return [json, end === answer.byteLength ? undefined : new Uint8Array(answer, end)];
}

/** A part of a file in base64, or `null` if it cannot be read. */
function base64(part: Blob): Promise<string | null> {
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => {
      const url = reader.result as string;
      // An empty part has no comma in some browsers, and no base64 in any.
      resolve(part.size === 0 ? '' : url.slice(url.indexOf(',') + 1));
    };
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(part);
  });
}

/** Starts a session. Rejects with a word, as the browser's `connect` does. */
export async function connect(
  bridge: Bridge,
  code: string,
  features: readonly string[],
): Promise<Guest> {
  const { invoke } = bridge;
  await invoke('connect', { code, features });
  /** An empty answer means the session is over. */
  const next = async <T>(command: string, read: (answer: ArrayBuffer) => T) => {
    const answer = await invoke<ArrayBuffer>(command);
    return answer.byteLength === 0 ? undefined : read(answer);
  };
  return {
    next_event: () => next('next_event', readEvent),
    next_pictures: () => next('next_pictures', readPictures),
    next_sound: () =>
      next('next_sound', (answer) => [
        Number(new DataView(answer).getBigUint64(0, true)),
        new Uint8Array(answer, TIME_BYTES),
      ]),
    send: (json) => invoke('send', { json }),
    chat: (message) => invoke('chat', { message }),
    clipboard: (content) => invoke('clipboard', { content }),
    password: (password, code) => invoke('password', { password, code }),
    offer_file: (file) =>
      invoke('offer_file', {
        name: file.name,
        size: file.size,
        parts: bridge.channel(({ ticket, offset, max }) => {
          void base64(file.slice(offset, offset + max)).then((part) =>
            invoke('file_part', { ticket, part }),
          );
        }),
      }),
    // Rust puts the file among the downloads itself: no bytes come here.
    answer_file: (kept) => invoke('answer_file', { accept: kept !== undefined }),
    cancel_file: (id, incoming) => invoke('cancel_file', { id, incoming }),
    leave: () => invoke('leave'),
  };
}
