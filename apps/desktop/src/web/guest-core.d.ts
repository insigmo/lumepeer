// What `crates/webguest` exports, as `wasm-bindgen` builds it (ADR 0203).
// Declared here because the module exists only after a build, and `tsc` checks
// the page without one.
declare module '#guest-core' {
  /** `[1 for a keyframe or 2 for any other, timestamp, bytes]`, or `[0]`. */
  export type Picture =
    | [kind: 0]
    | [kind: 1 | 2, timestampUs: number, data: Uint8Array<ArrayBuffer>];

  export interface Guest {
    next_event(): Promise<[json: string, bytes: Uint8Array<ArrayBuffer> | undefined] | undefined>;
    next_pictures(): Promise<Picture[] | undefined>;
    next_sound(): Promise<[timestampUs: number, packet: Uint8Array<ArrayBuffer>] | undefined>;
    send(json: string): Promise<void>;
    chat(message: string): Promise<void>;
    clipboard(content: string): Promise<void>;
    /** `remember` is for a guest that can keep a password: a browser cannot. */
    password(password: string, code?: string, remember?: boolean): Promise<void>;
    offer_file(file: File): Promise<number>;
    answer_file(kept?: (file: Blob) => void): Promise<void>;
    cancel_file(id: number, incoming: boolean): Promise<void>;
    leave(): Promise<void>;
  }

  /** Rejects with `ticket`, `relay` or `refused`. */
  export function connect(code: string, key: Uint8Array, features: string[]): Promise<Guest>;

  /** Loads the module; everything above needs it done. */
  export default function load(): Promise<unknown>;
}
