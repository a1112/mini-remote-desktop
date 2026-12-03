#![cfg(target_os = "macos")]

use core_foundation::runloop::{kCFRunLoopDefaultMode, CFRunLoop};
use core_graphics::event::{
    CGEvent, CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use mrd_input::{InputButton, InputCapability, InputEvent, InputKey};
use std::{
    cell::Cell,
    sync::{mpsc, Arc, Mutex},
    time::{Duration, Instant},
};

/// Observe only MRD-tagged events and turn them into null events before they can
/// type/click into the user's applications. Requires the real Accessibility grant.
#[test]
#[ignore = "requires an unlocked macOS desktop and Accessibility permission"]
fn native_keyboard_pointer_drag_and_wheels_reach_the_macos_event_stream() {
    let input = mrd_kernel::BackendSource::Installed
        .capability::<InputCapability>("input", mrd_plugin_api::INPUT)
        .expect("install the signed input backend in the Cargo profile directory");
    let received = Arc::new(Mutex::new(Vec::new()));
    let observed = received.clone();
    let (first_frame, first_frame_seen) = mpsc::sync_channel(1);
    let test_pid = i64::from(std::process::id());
    let tap = CGEventTap::new(
        CGEventTapLocation::HID,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::Default,
        vec![
            CGEventType::MouseMoved,
            CGEventType::LeftMouseDown,
            CGEventType::LeftMouseUp,
            CGEventType::LeftMouseDragged,
            CGEventType::KeyDown,
            CGEventType::KeyUp,
            CGEventType::ScrollWheel,
        ],
        move |_, kind, event| {
            if event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == 0x4D524449
                && event.get_integer_value_field(EventField::EVENT_SOURCE_UNIX_PROCESS_ID)
                    == test_pid
            {
                observed.lock().unwrap().push((
                    kind as u32,
                    event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE),
                    event.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_1),
                    event.get_integer_value_field(EventField::SCROLL_WHEEL_EVENT_DELTA_AXIS_2),
                ));
                let _ = first_frame.try_send(());
                return CallbackResult::Drop;
            }
            CallbackResult::Keep
        },
    )
    .expect("create isolated MRD input event observer");
    let source = tap.mach_port().create_runloop_source(0).unwrap();
    let run_loop = CFRunLoop::get_current();
    unsafe {
        run_loop.add_source(&source, kCFRunLoopDefaultMode);
    }
    tap.enable();
    let worker = std::thread::spawn(move || {
        let mut injector = (input.open)();
        let event_source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).unwrap();
        let position = CGEvent::new(event_source).unwrap().location();
        injector
            .inject(&InputEvent::MouseMove {
                x: position.x as i32,
                y: position.y as i32,
            })
            .unwrap();
        // Confirm the observer can intercept the marker before sending clicks or keys.
        first_frame_seen
            .recv_timeout(Duration::from_secs(2))
            .expect("event tap did not intercept the tagged test motion");
        for event in [
            InputEvent::MouseButton {
                button: InputButton::Left,
                pressed: true,
            },
            InputEvent::MouseMove { x: 130, y: 150 },
            InputEvent::MouseButton {
                button: InputButton::Left,
                pressed: false,
            },
            InputEvent::Key {
                key: InputKey::VirtualKey(0x41),
                pressed: true,
            },
            InputEvent::Key {
                key: InputKey::VirtualKey(0x41),
                pressed: false,
            },
            InputEvent::MouseWheel { delta: 120 },
            InputEvent::MouseHorizontalWheel { delta: -120 },
        ] {
            injector.inject(&event).unwrap();
            std::thread::sleep(Duration::from_millis(30));
        }
    });
    let deadline = Instant::now() + Duration::from_secs(4);
    while received.lock().unwrap().len() < 8 && Instant::now() < deadline {
        unsafe {
            CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, Duration::from_millis(50), true);
        }
    }
    worker.join().unwrap();
    unsafe {
        run_loop.remove_source(&source, kCFRunLoopDefaultMode);
    }
    let events = received.lock().unwrap();
    assert_eq!(events.len(), 8, "observed native events: {events:?}");
    assert_eq!(events[2].0, CGEventType::LeftMouseDragged as u32);
    assert_eq!(events[4].1, 0, "wire A maps to macOS keycode 0");
    // Quartz scales wheel ticks for the active desktop. The platform unit
    // tests check exact deltas before posting, while the tap checks both axes.
    assert_eq!(events[6].0, CGEventType::ScrollWheel as u32);
    assert!(events[6].2 > 0 && events[6].3 == 0);
    assert_eq!(events[7].0, CGEventType::ScrollWheel as u32);
    assert!(events[7].2 == 0 && events[7].3 < 0);
    println!(
        "native input: move, click/release, drag, key down/up, vertical/horizontal wheel: 8/8"
    );
}

#[test]
#[ignore = "measures intercepted macOS input; requires MRD_PERF=1 and Accessibility"]
fn signed_input_delivery_performance() {
    if std::env::var("MRD_PERF").as_deref() != Ok("1") {
        return;
    }
    let input = mrd_kernel::BackendSource::Installed
        .capability::<InputCapability>("input", mrd_plugin_api::INPUT)
        .expect("install the signed input backend in the Cargo profile directory");
    if !(input.is_available)() {
        eprintln!(
            "MRD_PERF_SKIP input.macos.native: Accessibility posting permission is unavailable"
        );
        return;
    }

    let duration = std::env::var("MRD_PERF_SAMPLE_SECS").map_or(5, |value| {
        value
            .parse::<u64>()
            .expect("MRD_PERF_SAMPLE_SECS must be an integer")
    });
    assert!(
        (1..=30).contains(&duration),
        "sample duration must be 1–30 seconds"
    );
    let source =
        CGEventSource::new(CGEventSourceStateID::HIDSystemState).expect("desktop event source");
    let position = CGEvent::new(source)
        .expect("initial pointer location")
        .location();
    let Some(origin_x) = (position.x as i32).checked_add(1) else {
        panic!("invalid pointer origin");
    };
    let origin_y = position.y as i32;
    let test_pid = i64::from(std::process::id());
    let received = Cell::new(None::<Instant>);
    let mut injector = (input.open)();
    let measurement = CGEventTap::with_enabled(
        CGEventTapLocation::HID,
        CGEventTapPlacement::HeadInsertEventTap,
        CGEventTapOptions::Default,
        vec![CGEventType::MouseMoved],
        |_, _, event| {
            if event.get_integer_value_field(EventField::EVENT_SOURCE_USER_DATA) == 0x4D524449
                && event.get_integer_value_field(EventField::EVENT_SOURCE_UNIX_PROCESS_ID)
                    == test_pid
            {
                received.set(Some(Instant::now()));
                CallbackResult::Drop
            } else {
                CallbackResult::Keep
            }
        },
        || {
            let mut post = |index: usize| {
                received.set(None);
                // If an observer stops intercepting, no click or keystroke can escape.
                let x = origin_x - (index % 2) as i32;
                let event = InputEvent::MouseMove { x, y: origin_y };
                let sent = Instant::now();
                injector
                    .inject(&event)
                    .expect("post pointer motion via signed backend");
                while received.get().is_none() && sent.elapsed() < Duration::from_millis(200) {
                    unsafe {
                        CFRunLoop::run_in_mode(
                            kCFRunLoopDefaultMode,
                            Duration::from_millis(10),
                            true,
                        );
                    }
                }
                received
                    .get()
                    .map(|observed| observed.duration_since(sent).as_secs_f64() * 1000.0)
            };
            if post(0).is_none() {
                return None;
            }
            let period = Duration::from_millis(8);
            for index in 1..=25 {
                assert!(
                    post(index).is_some(),
                    "lost intercepted motion during warm-up"
                );
                std::thread::sleep(period);
            }
            let started = Instant::now();
            let span = Duration::from_secs(duration);
            let mut samples = Vec::with_capacity((duration * 125) as usize);
            while started.elapsed() < span {
                let due = Instant::now() + period;
                let latency =
                    post(samples.len()).expect("lost intercepted motion during measurement");
                samples.push(latency);
                if let Some(remaining) = due.checked_duration_since(Instant::now()) {
                    std::thread::sleep(remaining);
                }
            }
            Some((samples, started.elapsed().as_secs_f64()))
        },
    );
    let (mut samples, elapsed) = match measurement {
        Ok(Some(value)) => value,
        Ok(None) => {
            eprintln!("MRD_PERF_SKIP input.macos.native: event tap did not intercept the test pointer movement");
            return;
        }
        Err(()) => {
            eprintln!("MRD_PERF_SKIP input.macos.native: unable to create an exclusive same-process event observer");
            return;
        }
    };
    assert!(!samples.is_empty(), "no input latency samples");
    let count = samples.len();
    samples.sort_by(f64::total_cmp);
    let percentile = |p: f64| samples[(count as f64 * p).ceil() as usize - 1];
    println!(
        concat!(
            "MRD_PERF_RESULT {{\"scenario\":\"input.macos.native\",\"metrics\":[",
            "{{\"name\":\"delivery_latency_p50\",\"value\":{:.6},\"unit\":\"ms\",\"direction\":\"lower\"}},",
            "{{\"name\":\"delivery_latency_p95\",\"value\":{:.6},\"unit\":\"ms\",\"direction\":\"lower\"}},",
            "{{\"name\":\"delivery_latency_p99\",\"value\":{:.6},\"unit\":\"ms\",\"direction\":\"lower\"}},",
            "{{\"name\":\"observed_events\",\"value\":{},\"unit\":\"events\"}},",
            "{{\"name\":\"observed_rate\",\"value\":{:.6},\"unit\":\"events/s\",\"direction\":\"higher\"}},",
            "{{\"name\":\"measurement_duration\",\"value\":{:.6},\"unit\":\"s\"}}],",
            "\"context\":{{\"workload\":\"same-process intercepted pointer movement\",\"target_pace_hz\":125}}}}"
        ),
        percentile(0.5), percentile(0.95), percentile(0.99), count, count as f64 / elapsed, elapsed,
    );
}
