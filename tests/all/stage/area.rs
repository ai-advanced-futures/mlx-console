//! The closed area for the test programs.

use std::ffi::{CStr, c_char};
use std::sync::Once;

/// Puts this program, and all programs that it starts, in a closed area of macOS. From there, no signal
/// goes to another program, no window opens, and the clipboard does not change. Without this, an error
/// in a test can stop all programs of the user.
pub fn close() {
    unsafe extern "C" {
        fn sandbox_init(rules: *const c_char, flags: u64, problem: *mut *mut c_char) -> i32;
    }
    const RULES: &CStr = c"(version 1)(allow default)
        (deny signal)(allow signal (target same-sandbox))
        (deny process-exec (literal \"/usr/bin/open\") (literal \"/usr/bin/pbcopy\"))
        (allow process-exec (with no-sandbox) (literal \"/bin/ps\"))";
    static CLOSED: Once = Once::new();
    CLOSED.call_once(|| {
        let mut problem = std::ptr::null_mut();
        // SAFETY: the rules are a C text, and the call writes only to `problem`.
        unsafe { sandbox_init(RULES.as_ptr(), 0, &mut problem) };
        // SAFETY: the signal 0 does nothing. It only tells if a signal can go to the program that started this one.
        let can_leave = unsafe { libc::kill(libc::getppid(), 0) } == 0;
        assert!(!can_leave, "the area is not closed, so no test starts");
    });
}
