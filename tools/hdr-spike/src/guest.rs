//! The page in a `WebView2` window, and what of it reaches the desktop.
//!
//! The page says `hold <way>` once a way of drawing shows the clip's still
//! picture, and `flash <way>` once it has begun swapping the lower half between
//! two brightnesses. It writes the wall time it had each swap in hand, and this
//! side the wall time Windows presented it.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tao::dpi::{PhysicalPosition, PhysicalSize};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::WebViewBuilder;
use wry::http::{Response, header::CONTENT_TYPE};

use crate::Res;
use crate::grab::{Grab, Way};

/// Where the window is, and the clip's size: one of its pixels is one of the
/// display's.
const AT: (i32, i32) = (200, 200);
const SIZE: (i32, i32) = (1920, 1080);
/// The still fields along the top, left to right (`clip.py`).
const NITS: [u32; 5] = [100, 203, 400, 1000, 0];

enum Do {
    Next,
    Quit,
}

pub fn run(dir: PathBuf) -> Res<()> {
    let mut events = EventLoopBuilder::<Do>::with_user_event().build();
    let proxy = events.create_proxy();
    let window = WindowBuilder::new()
        .with_title("hdr-spike")
        .with_decorations(false)
        .with_always_on_top(true)
        .with_position(PhysicalPosition::new(AT.0, AT.1))
        .with_inner_size(PhysicalSize::new(SIZE.0, SIZE.1))
        .build(&events)?;
    let (said, heard) = channel::<String>();
    let webview = WebViewBuilder::new()
        .with_custom_protocol("spike".into(), move |_, request| {
            let name = request.uri().path().trim_start_matches('/').to_owned();
            let name = if name.is_empty() {
                "page.html".to_owned()
            } else {
                name
            };
            let kind = match name.rsplit('.').next() {
                Some("html") => "text/html",
                Some("json") => "application/json",
                Some("mp4") => "video/mp4",
                _ => "application/octet-stream",
            };
            let (status, body) =
                std::fs::read(dir.join(&name)).map_or((404, Vec::new()), |body| (200, body));
            Response::builder()
                .status(status)
                .header(CONTENT_TYPE, kind)
                .body(body.into())
                .unwrap_or_default()
        })
        .with_ipc_handler(move |request| {
            let _ = said.send(request.body().clone());
        })
        .with_url("spike://localhost/")
        .build(&window)?;

    let worker = std::thread::spawn(move || {
        let out = watch(&heard, &proxy).map_err(|e| e.to_string());
        let _ = proxy.send_event(Do::Quit);
        out
    });
    events.run_return(|event, _, flow| {
        if matches!(event, Event::NewEvents(StartCause::Init)) {
            *flow = ControlFlow::Wait;
        }
        match event {
            Event::UserEvent(Do::Next) => {
                let _ = webview.evaluate_script("next()");
            }
            Event::UserEvent(Do::Quit) => *flow = ControlFlow::Exit,
            _ => {}
        }
    });
    worker
        .join()
        .map_err(|_| "the watching thread panicked")?
        .map_err(Into::into)
}

fn watch(heard: &Receiver<String>, proxy: &EventLoopProxy<Do>) -> Res<()> {
    let half = i32::try_from(SIZE.0 / 5 / 2)?;
    let fields: Vec<_> = (0..5)
        .map(|i| (AT.0 + half * (2 * i + 1), AT.1 + 270))
        .collect();
    let flashing = (AT.0 + 960, AT.1 + 810);
    let mut grab = Grab::open(Way::New)?;
    println!("desktop: {}", grab.describe());
    loop {
        let said = heard.recv_timeout(Duration::from_secs(12))?;
        let (word, rest) = said.split_once(' ').unwrap_or((&said, ""));
        match word {
            "hold" => {
                std::thread::sleep(Duration::from_millis(500));
                match grab.read(&fields) {
                    Ok(spots) => {
                        let shown: Vec<_> = spots
                            .iter()
                            .zip(NITS)
                            .map(|(s, n)| {
                                let [r, g, b] = s.rgb().map(|v| v * 80.0);
                                format!("{n}->{r:.0}/{g:.0}/{b:.0}")
                            })
                            .collect();
                        println!(
                            "{rest:<12} nits in the clip -> on the desktop: {}",
                            shown.join("  ")
                        );
                    }
                    Err(e) => println!("{rest:<12} nothing to read: {e}"),
                }
                let _ = proxy.send_event(Do::Next);
            }
            "flash" => {
                let seen = flips(&mut grab, flashing)?;
                let _ = proxy.send_event(Do::Next);
                let times = heard.recv_timeout(Duration::from_secs(5))?;
                let drawn: Vec<f64> = times
                    .trim_start_matches("times ")
                    .split(',')
                    .filter_map(|t| t.parse().ok())
                    .collect();
                println!("{rest:<12} {}", delay(&drawn, &seen));
            }
            "done" => return Ok(()),
            _ => println!("  page: {said}"),
        }
    }
}

/// The wall times, in milliseconds, at which the flashing half changed.
fn flips(grab: &mut Grab, at: (i32, i32)) -> Res<Vec<f64>> {
    let (mut seen, mut last) = (Vec::new(), None);
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_millis(3500) {
        let Some((present, spots)) = grab.next(50, &[at])? else {
            continue;
        };
        let Some(level) = spots.first().map(|s| s.level()) else {
            continue;
        };
        if present != 0 {
            if last.is_some_and(|l: f32| (l - level).abs() > 0.15 * l.max(level)) {
                seen.push(wall(present)?);
            }
            last = Some(level);
        }
    }
    Ok(seen)
}

/// The wall time of a moment of the performance counter.
fn wall(count: i64) -> Res<f64> {
    use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
    let (mut now, mut per_second) = (0, 0);
    // SAFETY: both write one integer into a local.
    unsafe {
        QueryPerformanceCounter(&raw mut now)?;
        QueryPerformanceFrequency(&raw mut per_second)?;
    }
    let unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64() * 1000.0;
    #[allow(clippy::cast_precision_loss)]
    Ok(unix - (now - count) as f64 / per_second as f64 * 1000.0)
}

/// From the page having the decoded frame to Windows presenting it.
fn delay(drawn: &[f64], seen: &[f64]) -> String {
    let mut each: Vec<f64> = seen
        .iter()
        .filter_map(|s| {
            let before = drawn
                .iter()
                .copied()
                .filter(|d| d <= s)
                .fold(f64::NAN, f64::max);
            (s - before < 150.0).then_some(s - before)
        })
        .collect();
    each.sort_by(f64::total_cmp);
    if each.len() < 5 {
        return format!(
            "delay: too few swaps seen ({} of {})",
            each.len(),
            drawn.len()
        );
    }
    let at = |part: usize| each[(each.len() - 1) * part / 100];
    format!(
        "delay ms: median {:.1}, 90% {:.1}, worst {:.1} ({} of {} swaps)",
        at(50),
        at(90),
        at(100),
        each.len(),
        drawn.len()
    )
}
