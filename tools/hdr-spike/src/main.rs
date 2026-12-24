//! The measurement in front of HDR10 (docs/tailremote-parity/16-hdr10-windows.md).
//!
//! `state`            what Windows says about HDR on the first display
//! `set on|off`       switches HDR on that display; `run.sh` always puts it back
//! `white <nits>`     how bright ordinary white is while HDR is on
//! `host`             what the desktop duplication gives for fields of known
//!                    brightness and for an ordinary white window, through the
//!                    call the product makes and through `DuplicateOutput1`
//! `show <seconds>`   only those fields, for something else to capture
//! `guest <dir>`      plays a Main10 PQ clip in `WebView2` by every way a page
//!                    has, and reads off the composed desktop how bright each
//!                    field came out and how long a frame took to get there

mod display;
mod grab;
mod guest;
mod pattern;

use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    SetThreadDpiAwarenessContext,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn main() -> Res<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["state"] => display::print_state(),
        ["set", "on"] => display::set_hdr(true),
        ["set", "off"] => display::set_hdr(false),
        ["white", nits] => display::set_white(nits.parse()?),
        ["host"] => host(),
        ["show", seconds] => {
            pattern::show()?;
            std::thread::sleep(std::time::Duration::from_secs(seconds.parse()?));
            Ok(())
        }
        ["guest", dir] => guest::run(dir.into()),
        _ => Err("usage: hdr-spike state | set on|off | white <nits> | host | show <seconds> | guest <dir>".into()),
    }
}

fn host() -> Res<()> {
    // Asked before the process says anything about DPI, because the question is
    // whether the call needs it to.
    match grab::Grab::open(grab::Way::New) {
        Ok(g) => println!("DuplicateOutput1 without DPI awareness: {}", g.describe()),
        Err(e) => println!("DuplicateOutput1 without DPI awareness: refused, {e}"),
    }
    // SAFETY: the setting of this thread alone, put back right after.
    let one = unsafe {
        let was = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let one = grab::Grab::open(grab::Way::New);
        SetThreadDpiAwarenessContext(was);
        one
    };
    println!(
        "DuplicateOutput1 with the thread aware for the call: {}",
        one.map_or_else(|e| format!("refused, {e}"), |g| g.describe())
    );
    // SAFETY: a process-wide switch, made before this process has a window.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)? };
    display::print_state()?;

    let shown = pattern::show()?;
    std::thread::sleep(std::time::Duration::from_millis(700));
    for way in [grab::Way::Old, grab::Way::New] {
        match grab::Grab::open(way) {
            Ok(mut g) => {
                println!("{way:?}: {}", g.describe());
                let points: Vec<_> = shown.iter().map(|(_, at)| *at).collect();
                for ((name, _), value) in shown.iter().zip(g.read(&points)?) {
                    println!("  {name:<18} {}", value.describe());
                }
            }
            Err(e) => println!("{way:?}: refused, {e}"),
        }
    }
    Ok(())
}
