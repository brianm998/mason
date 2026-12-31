// SPDX-License-Identifier: GPL-3.0-or-later

//! The event loop's thread priority (#4815). On a machine that compiles and tests at full load
//! the loop must be ranked above those, so on macOS its thread is in the user-interactive class.
//! Threads and processes started from it do not take the class, so builds and tests are as
//! before. Other systems are left alone.

use std::sync::OnceLock;

static LOOP_CLASS: OnceLock<&'static str> = OnceLock::new();

const RAISED: &str = "user-interactive";
const NOT_RAISED: &str = "default";

/// Raise the calling thread, which is about to run the event loop (and with it the writes to
/// the monitors). A refusal is one warning; the daemon carries on at the default class.
pub fn raise_loop_thread() {
    LOOP_CLASS.get_or_init(|| match raise_current_thread() {
        Ok(true) => RAISED,
        Ok(false) => NOT_RAISED,
        Err(e) => {
            tracing::warn!("cannot raise the event loop's thread class: error {e}");
            NOT_RAISED
        }
    });
}

/// The class the loop's thread is in, as the `late` health row records it.
pub fn loop_class() -> &'static str {
    LOOP_CLASS.get().copied().unwrap_or(NOT_RAISED)
}

/// `Ok(true)` when the calling thread is now user-interactive, `Ok(false)` where there are no
/// classes, `Err` with the error number when the call fails.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn raise_current_thread() -> Result<bool, i32> {
    use nix::libc;
    // SAFETY: changes only the calling thread; a constant class and a relative priority of 0.
    let e = unsafe {
        libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE, 0)
    };
    if e == 0 {
        Ok(true)
    } else {
        Err(e)
    }
}

#[cfg(not(target_os = "macos"))]
fn raise_current_thread() -> Result<bool, i32> {
    Ok(false)
}

#[cfg(test)]
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod tests {
    use super::*;
    use nix::libc;

    // Set by the child test on the copy of this test binary it starts, to mark it as the child.
    const CHILD: &str = "MASON_LOOP_PRIORITY_CHILD";
    const USER_INTERACTIVE: u32 = libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE as u32;

    extern "C" {
        fn pthread_main_thread_np() -> libc::pthread_t;
    }

    fn class_of(thread: libc::pthread_t) -> u32 {
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut relative = 0;
        // SAFETY: a live thread of this process and two live out-values.
        let e = unsafe { libc::pthread_get_qos_class_np(thread, &mut class, &mut relative) };
        assert_eq!(e, 0);
        class as u32
    }

    fn own_class() -> u32 {
        // SAFETY: no arguments; names the calling thread.
        class_of(unsafe { libc::pthread_self() })
    }

    #[test]
    fn a_raised_thread_reads_back_as_user_interactive() {
        std::thread::spawn(|| {
            assert_ne!(own_class(), USER_INTERACTIVE);
            assert_eq!(raise_current_thread(), Ok(true));
            assert_eq!(own_class(), USER_INTERACTIVE);
            // The blocking pool, where builds are started from, does not take the class.
            let inner = std::thread::spawn(own_class).join().unwrap();
            assert_ne!(inner, USER_INTERACTIVE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_child_of_a_raised_thread_does_not_take_the_class() {
        if std::env::var_os(CHILD).is_some() {
            // The harness runs a test off the main thread; the main thread is what carries
            // the class the process was started with.
            // SAFETY: no arguments; the main thread lives as long as the process.
            let main = class_of(unsafe { pthread_main_thread_np() });
            println!("child-main-class={main}");
            return;
        }
        let out = std::thread::spawn(|| {
            assert_eq!(raise_current_thread(), Ok(true));
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "loop_priority::tests::a_child_of_a_raised_thread_does_not_take_the_class",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .output()
                .unwrap()
        })
        .join()
        .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let class: u32 = text
            .split("child-main-class=")
            .nth(1)
            .and_then(|r| r.split_whitespace().next())
            .and_then(|v| v.parse().ok())
            .unwrap_or_else(|| panic!("no class from the child: {text}"));
        assert_ne!(class, USER_INTERACTIVE);
    }
}
