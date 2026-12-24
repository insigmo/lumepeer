// The key a browser is known to hosts by (ADR 0203). A new one for every
// visit, unless the person asked for this device to be remembered.

const DATABASE = 'lumepeer';
const STORE = 'keys';
const DEVICE = 'device';
const KEY_BYTES = 32;

function answer<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

async function store(mode: IDBTransactionMode): Promise<IDBObjectStore> {
  const opening = indexedDB.open(DATABASE, 1);
  opening.onupgradeneeded = () => opening.result.createObjectStore(STORE);
  return (await answer(opening)).transaction(STORE, mode).objectStore(STORE);
}

/** The key this browser was asked to keep, or `null`. */
export async function rememberedKey(): Promise<Uint8Array | null> {
  try {
    const kept: unknown = await answer((await store('readonly')).get(DEVICE));
    return kept instanceof Uint8Array && kept.length === KEY_BYTES ? kept : null;
  } catch {
    // A private window without storage: nothing was kept.
    return null;
  }
}

function newKey(): Uint8Array {
  return crypto.getRandomValues(new Uint8Array(KEY_BYTES));
}

/**
 * Holds the kept key for as long as this page is open; `false` if another tab
 * has it. Two connections with one key are one guest to a host, and the
 * second would push out the first.
 */
function claim(): Promise<boolean> {
  return new Promise((resolve) => {
    if (!navigator.locks) {
      resolve(true);
      return;
    }
    navigator.locks
      .request('lumepeer-device', { ifAvailable: true }, (lock) => {
        resolve(lock !== null);
        return lock ? new Promise<never>(() => {}) : undefined;
      })
      .catch(() => resolve(true));
  });
}

/** The key to connect with, kept or forgotten as `remember` says. */
export async function deviceKey(remember: boolean): Promise<Uint8Array> {
  if (!remember) {
    if (await rememberedKey()) {
      await answer((await store('readwrite')).delete(DEVICE)).catch(() => undefined);
    }
    return newKey();
  }
  if (!(await claim())) {
    return newKey();
  }
  const kept = await rememberedKey();
  if (kept) {
    return kept;
  }
  const key = newKey();
  try {
    await answer((await store('readwrite')).put(key, DEVICE));
  } catch {
    // Storage is off here: the session works, this browser is not remembered.
  }
  return key;
}
