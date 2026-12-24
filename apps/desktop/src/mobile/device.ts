/** What a host shows for this device, as its WebView names it. */
export function deviceOf(agent: string): { name: string; os: string } {
  if (/iPhone|iPad|Macintosh/.test(agent)) {
    // An iPad calls itself a Mac unless a page asks for the phone's version.
    return { name: /iPhone/.test(agent) ? 'iPhone' : 'iPad', os: 'ios' };
  }
  // `Linux; Android 14; Pixel 7 Build/UQ1A.240205.002; wv`. `K` is what every
  // phone is called where the model is held back.
  const model = /Android [^;]+; ([^;)]+?)(?: Build\/[^;)]*)?[;)]/.exec(agent)?.[1];
  return { name: model === undefined || model === 'K' ? 'Android' : model, os: 'android' };
}
