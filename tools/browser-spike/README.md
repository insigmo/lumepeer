# browser-spike

A Lumepeer guest in a browser tab, and the rig that measures it. Written for plan
batch 10; what it showed is in
[ADR 0200](../../docs/adr/0200-the-browser-guest-is-iroh-in-wasm.md). Not part of
the product, the workspace or any release.

- `guest/` — the guest, compiled to WebAssembly.
- `web/` — the page around it: WebCodecs, a canvas, the measurements.
- `rig/` — the product's session runtime as a host with a synthetic screen, and
  as a native guest to compare with.
- `run.mjs` — opens the page in a headless Chrome and prints the result.
- `page.mjs` — the same for the real page of
  [ADR 0203](../../docs/adr/0203-the-browser-viewer-is-the-view-window-on-a-page.md):
  the way in, the picture, input, chat, the clipboard and a file each way.
- `chrome.mjs` — the browser both are run in.

**The rig's host lets every guest in without asking.** Its screen and pointer are
synthetic, so there is nothing to see or move, but `--screen` shows the real
screen: run that only with an invite nobody else has.

## Build

`ring` needs clang for wasm. On Windows, build the guest in WSL.

```sh
rustup target add wasm32-unknown-unknown
cd tools/browser-spike/guest
export CC_wasm32_unknown_unknown=clang AR_wasm32_unknown_unknown=llvm-ar
export RUSTFLAGS='--cfg getrandom_backend="wasm_js"'
cargo build --release --target wasm32-unknown-unknown
# wasm-bindgen's version must be the one in guest/Cargo.lock
wasm-bindgen --target web --out-dir ../web/pkg --out-name browser_spike_guest \
  target/wasm32-unknown-unknown/release/browser_spike_guest.wasm

cd ../rig && cargo build --release
```

## Run

```sh
cargo install iroh-relay --version 1.3.0 --locked --features server
iroh-relay --dev      # or skip both, and leave LUMEPEER_RELAY_URL unset

export LUMEPEER_RELAY_URL=http://127.0.0.1:3340 LUMEPEER_RELAY_ONLY=1
browser-spike-rig host --film 120        # prints an invite code
node ../run.mjs ../web "$CODE" 30        # the browser
browser-spike-rig guest "$CODE" 30       # the desktop guest, same relay
```

`iroh-relay --dev` listens on every interface; give it a config file with
`http_bind_addr = "127.0.0.1:3340"` to keep it on this machine.

For a host on another machine, forward the relay to it instead of opening a port:
`ssh -R 3340:127.0.0.1:3340 host browser-spike-rig host --film 120`.

The real page, after `ci/build-web.sh` in the repository's root:

```sh
browser-spike-rig host --phone 60        # a phone's upright screen, turned every 10 s
browser-spike-rig host --talk 60         # also writes, copies and takes files
browser-spike-rig drive "$CODE" out.h264 # a guest that does what stdin says (ADR 0212)
node page.mjs ../../apps/desktop/dist-web "$CODE" 10
```

`--phone` is only the picture. The host still names this machine's system, so the
view window treats it as a computer. To see what ADR 0214 does for a phone, have
`PeerDevice::local` in `crates/runtime` say `android` while the rig is built.

The fourth argument of `run.mjs` goes to the page: `av1=0&h265=0` leaves H.264,
`stream=1` keeps the picture off datagrams.
