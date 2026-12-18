//! Checking the password for the lock screen, with PAM.
//!
//! PAM runs in a helper process, meowm's own binary started again as
//! `meowm auth-helper`: PAM modules are other people's code, and one that
//! crashes or hangs must not take the compositor (and every window) down
//! with it. The helper reads the password on stdin, asks PAM, prints
//! PAM's messages on stdout and says how it went in its exit status. A
//! thread waits for it, and kills it if it takes too long.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    io::{Read, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Command, ExitCode, Stdio},
    time::{Duration, Instant},
};

use smithay::reexports::calloop::{LoopHandle, channel};
use tracing::warn;

use crate::state::State;

/// The PAM service the lock screen uses, `/etc/pam.d/meowm`.
const SERVICE: &str = "meowm";
/// Used when that file is missing: without a service file of its own PAM
/// would use `other`, which refuses everyone, and nobody could unlock.
const FALLBACK_SERVICE: &str = "login";
/// Longest password accepted, in bytes.
pub const MAX_PASSWORD: usize = 1024;
/// How long a check may take: PAM waits a few seconds after a wrong
/// password, and a module may wait on a device (a fingerprint reader).
const TIMEOUT: Duration = Duration::from_secs(60);

/// The helper's exit statuses.
const EXIT_OK: u8 = 0;
const EXIT_DENIED: u8 = 1;
const EXIT_ERROR: u8 = 2;

/// How a check went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Accepted,
    /// The password is wrong, with what PAM said about it, if anything
    /// ("account locked for 10 minutes").
    Denied(Option<String>),
    /// The password couldn't be checked.
    Failed(String),
}

/// A password in memory, wiped when dropped. It never grows past the
/// room it starts with, so no copy is left behind by a reallocation.
pub struct Secret(Vec<u8>);

impl Secret {
    pub fn new() -> Self {
        Self(Vec::with_capacity(MAX_PASSWORD))
    }

    /// Adds `c`, unless that would make the password too long.
    pub fn push(&mut self, c: char) -> bool {
        let mut buf = [0u8; 4];
        let bytes = c.encode_utf8(&mut buf).as_bytes();
        if self.0.len() + bytes.len() > MAX_PASSWORD {
            return false;
        }
        self.0.extend_from_slice(bytes);
        wipe(&mut buf);
        true
    }

    /// Removes the last character.
    pub fn pop(&mut self) {
        let text = String::from_utf8_lossy(&self.0);
        let keep = text.char_indices().last().map_or(0, |(i, _)| i);
        wipe(&mut self.0[keep..]);
        self.0.truncate(keep);
    }

    pub fn clear(&mut self) {
        wipe(&mut self.0);
        self.0.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many characters it holds.
    pub fn chars(&self) -> usize {
        String::from_utf8_lossy(&self.0).chars().count()
    }
}

impl Default for Secret {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// Overwrites `bytes` with zeros in a way the optimizer can't skip.
fn wipe(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // SAFETY: `b` is a valid, aligned, exclusive reference.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Sends finished checks back to the main loop.
pub struct Auth {
    sender: channel::Sender<(u64, Outcome)>,
}

impl Auth {
    pub fn new(handle: &LoopHandle<'static, State>) -> Self {
        let (sender, receiver) = channel::channel();
        if let Err(err) = handle.insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg((attempt, outcome)) = event {
                state.lock_checked(attempt, outcome);
            }
        }) {
            warn!("cannot listen for password checks: {err}");
        }
        Self { sender }
    }

    /// Checks `password` for the user running meowm; the outcome comes
    /// back to [`State::lock_checked`] with `attempt`.
    pub fn check(&self, attempt: u64, password: Secret) {
        let sender = self.sender.clone();
        let spawned = std::thread::Builder::new()
            .name("auth".into())
            .spawn(move || {
                let outcome = run_helper(password);
                let _ = sender.send((attempt, outcome));
            });
        if let Err(err) = spawned {
            let _ = self.sender.send((
                attempt,
                Outcome::Failed(format!("cannot start the password check: {err}")),
            ));
        }
    }
}

/// Runs `meowm auth-helper` on `password` and waits for its answer.
fn run_helper(password: Secret) -> Outcome {
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg("auth-helper")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    // SAFETY: only sigprocmask, which is async-signal-safe, runs between
    // fork and exec.
    unsafe {
        cmd.pre_exec(|| {
            // meowm blocks the signals it handles; PAM modules may need them.
            let mut none: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut none);
            libc::sigprocmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
            Ok(())
        });
    }
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return Outcome::Failed(format!("cannot start the password check: {err}")),
    };
    if let Some(mut stdin) = child.stdin.take() {
        // Closing stdin ends the password.
        let _ = stdin.write_all(&password.0);
    }
    drop(password);

    // PAM's messages, read as they come so the pipe never fills.
    let reader = child.stdout.take().map(|mut out| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let _ = out.read_to_string(&mut text);
            text
        })
    });
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() < TIMEOUT => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(err) => return Outcome::Failed(format!("the password check failed: {err}")),
        }
    };
    let messages = reader.and_then(|r| r.join().ok()).unwrap_or_default();
    let last = messages
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(str::to_owned);
    match status.and_then(|s| s.code()) {
        Some(c) if c == i32::from(EXIT_OK) => Outcome::Accepted,
        Some(c) if c == i32::from(EXIT_DENIED) => Outcome::Denied(last),
        _ if status.is_none() => Outcome::Failed("the password check took too long".into()),
        _ => Outcome::Failed(last.unwrap_or_else(|| "the password couldn't be checked".into())),
    }
}

// ------------------------------------------------------------ the helper --

/// `meowm auth-helper`: checks the password on stdin for the current user.
/// Exit status 0: right, 1: wrong, 2: couldn't check.
pub fn helper_main() -> ExitCode {
    let mut password = Vec::with_capacity(MAX_PASSWORD + 1);
    let read = std::io::stdin()
        .take(MAX_PASSWORD as u64 + 1)
        .read_to_end(&mut password);
    let code = match read {
        Ok(_) if password.len() <= MAX_PASSWORD => check(&password),
        Ok(_) => {
            println!("The password is too long");
            EXIT_DENIED
        }
        Err(err) => {
            eprintln!("meowm auth-helper: cannot read the password: {err}");
            EXIT_ERROR
        }
    };
    wipe(&mut password);
    ExitCode::from(code)
}

fn check(password: &[u8]) -> u8 {
    let Some(user) = current_user() else {
        eprintln!("meowm auth-helper: who is running meowm?");
        return EXIT_ERROR;
    };
    let Ok(password) = CString::new(password) else {
        // A NUL can't be typed; whatever this is, it's not the password.
        return EXIT_DENIED;
    };
    let service = service();
    let mut conv_data = ConvData {
        password,
        messages: Vec::new(),
    };
    let code = pam::authenticate(service, &user, &mut conv_data);
    for m in &conv_data.messages {
        println!("{m}");
    }
    let mut bytes = std::mem::take(&mut conv_data.password).into_bytes_with_nul();
    wipe(&mut bytes);
    code
}

/// `meowm` if the system has a PAM service file for it, else `login`.
fn service() -> &'static str {
    let has_own = ["/etc/pam.d", "/usr/lib/pam.d", "/usr/share/pam.d"]
        .iter()
        .any(|dir| Path::new(dir).join(SERVICE).exists());
    if has_own {
        SERVICE
    } else {
        eprintln!(
            "meowm auth-helper: no /etc/pam.d/{SERVICE}, using `{FALLBACK_SERVICE}`'s rules \
             (on NixOS: security.pam.services.{SERVICE} = {{}};)"
        );
        FALLBACK_SERVICE
    }
}

/// The user running meowm, from the password database.
fn current_user() -> Option<CString> {
    let mut buf = vec![0 as c_char; 4096];
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: every pointer is valid for the call, and `buf` is as long as
    // said; `pw_name` points into `buf` when the call succeeds.
    let rc = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_name.is_null() {
        return None;
    }
    // SAFETY: checked non-null above; NUL-terminated by getpwuid_r.
    Some(unsafe { CStr::from_ptr(pwd.pw_name) }.to_owned())
}

/// What the PAM conversation needs: the answer to give, and what PAM said.
struct ConvData {
    password: CString,
    messages: Vec<String>,
}

/// Linux-PAM, the few calls the helper makes.
mod pam {
    use super::*;

    const PAM_SUCCESS: c_int = 0;
    const PAM_BUF_ERR: c_int = 5;
    const PAM_AUTH_ERR: c_int = 7;
    const PAM_CRED_INSUFFICIENT: c_int = 8;
    const PAM_USER_UNKNOWN: c_int = 10;
    const PAM_MAXTRIES: c_int = 11;
    const PAM_CONV_ERR: c_int = 19;
    const PAM_REFRESH_CRED: c_int = 0x0010;

    const PAM_PROMPT_ECHO_OFF: c_int = 1;
    const PAM_PROMPT_ECHO_ON: c_int = 2;
    const PAM_ERROR_MSG: c_int = 3;
    const PAM_TEXT_INFO: c_int = 4;

    #[repr(C)]
    struct PamMessage {
        msg_style: c_int,
        msg: *const c_char,
    }

    #[repr(C)]
    struct PamResponse {
        resp: *mut c_char,
        resp_retcode: c_int,
    }

    type ConvFn = unsafe extern "C" fn(
        num_msg: c_int,
        msg: *mut *const PamMessage,
        resp: *mut *mut PamResponse,
        appdata: *mut c_void,
    ) -> c_int;

    #[repr(C)]
    struct PamConv {
        conv: ConvFn,
        appdata_ptr: *mut c_void,
    }

    #[link(name = "pam")]
    unsafe extern "C" {
        fn pam_start(
            service: *const c_char,
            user: *const c_char,
            conv: *const PamConv,
            pamh: *mut *mut c_void,
        ) -> c_int;
        fn pam_authenticate(pamh: *mut c_void, flags: c_int) -> c_int;
        fn pam_setcred(pamh: *mut c_void, flags: c_int) -> c_int;
        fn pam_end(pamh: *mut c_void, status: c_int) -> c_int;
        fn pam_strerror(pamh: *mut c_void, errnum: c_int) -> *const c_char;
    }

    /// Answers PAM's prompts with the password and keeps its messages.
    /// Like swaylock, every prompt gets the password: one that asks for
    /// something else (a second factor) can't be answered here.
    unsafe extern "C" fn converse(
        num_msg: c_int,
        msg: *mut *const PamMessage,
        resp: *mut *mut PamResponse,
        appdata: *mut c_void,
    ) -> c_int {
        let Ok(n) = usize::try_from(num_msg) else {
            return PAM_CONV_ERR;
        };
        if n == 0 || msg.is_null() || resp.is_null() || appdata.is_null() {
            return PAM_CONV_ERR;
        }
        // SAFETY: PAM passes back the pointer given to pam_start, which
        // outlives the call.
        let data = unsafe { &mut *appdata.cast::<ConvData>() };
        // PAM frees the responses with free(): they must come from calloc.
        // SAFETY: plain allocation; checked below.
        let out =
            unsafe { libc::calloc(n, std::mem::size_of::<PamResponse>()) }.cast::<PamResponse>();
        if out.is_null() {
            return PAM_BUF_ERR;
        }
        for i in 0..n {
            // SAFETY: Linux-PAM passes an array of `n` message pointers.
            let m = unsafe { *msg.add(i) };
            if m.is_null() {
                continue;
            }
            // SAFETY: non-null, from PAM.
            let (style, text) = unsafe { ((*m).msg_style, (*m).msg) };
            match style {
                PAM_PROMPT_ECHO_OFF | PAM_PROMPT_ECHO_ON => {
                    // SAFETY: a valid C string; the copy is PAM's to free.
                    let answer = unsafe { libc::strdup(data.password.as_ptr()) };
                    if answer.is_null() {
                        free_responses(out, i);
                        return PAM_BUF_ERR;
                    }
                    // SAFETY: `i < n`, within the calloc'd array.
                    unsafe { (*out.add(i)).resp = answer };
                }
                PAM_ERROR_MSG | PAM_TEXT_INFO if !text.is_null() => {
                    // SAFETY: a C string from PAM.
                    let s = unsafe { CStr::from_ptr(text) }.to_string_lossy();
                    data.messages.push(s.trim().to_owned());
                }
                _ => {}
            }
        }
        // SAFETY: `resp` is PAM's out-pointer.
        unsafe { *resp = out };
        PAM_SUCCESS
    }

    /// Frees the first `filled` answers (wiped first) and the array.
    fn free_responses(out: *mut PamResponse, filled: usize) {
        for i in 0..filled {
            // SAFETY: entries below `filled` were set by `converse`.
            let r = unsafe { (*out.add(i)).resp };
            if !r.is_null() {
                // SAFETY: a NUL-terminated strdup'd string we own.
                unsafe {
                    let len = libc::strlen(r);
                    wipe(std::slice::from_raw_parts_mut(r.cast::<u8>(), len));
                    libc::free(r.cast());
                }
            }
        }
        // SAFETY: from calloc.
        unsafe { libc::free(out.cast()) };
    }

    /// Asks PAM whether `data.password` is `user`'s, using `service`'s
    /// rules. Returns the helper's exit status.
    pub fn authenticate(service: &str, user: &CStr, data: &mut ConvData) -> u8 {
        let service = CString::new(service).expect("no NUL in the service name");
        let conv = PamConv {
            conv: converse,
            appdata_ptr: std::ptr::from_mut(data).cast(),
        };
        let mut pamh = std::ptr::null_mut();
        // SAFETY: valid C strings; `conv` and `data` outlive the handle,
        // which is ended below.
        let rc = unsafe { pam_start(service.as_ptr(), user.as_ptr(), &conv, &mut pamh) };
        if rc != PAM_SUCCESS || pamh.is_null() {
            eprintln!("meowm auth-helper: pam_start failed ({rc})");
            return EXIT_ERROR;
        }
        // SAFETY: a live handle from pam_start.
        let rc = unsafe { pam_authenticate(pamh, 0) };
        let code = match rc {
            PAM_SUCCESS => {
                // Kerberos tickets and the like are renewed, as by logging
                // in again. Failing that doesn't keep anyone locked out.
                // SAFETY: a live handle.
                unsafe { pam_setcred(pamh, PAM_REFRESH_CRED) };
                EXIT_OK
            }
            PAM_AUTH_ERR | PAM_MAXTRIES | PAM_USER_UNKNOWN | PAM_CRED_INSUFFICIENT => EXIT_DENIED,
            _ => {
                // SAFETY: a live handle; the message is a static string.
                let why = unsafe { CStr::from_ptr(pam_strerror(pamh, rc)) };
                println!("{}", why.to_string_lossy());
                EXIT_ERROR
            }
        };
        // SAFETY: the handle from pam_start, ended once.
        unsafe { pam_end(pamh, rc) };
        code
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_edit_by_character() {
        let mut s = Secret::new();
        for c in "pä😺".chars() {
            assert!(s.push(c));
        }
        assert_eq!(s.chars(), 3);
        s.pop();
        assert_eq!(s.0, "pä".as_bytes());
        s.pop();
        s.pop();
        s.pop();
        assert!(s.is_empty());
    }

    #[test]
    fn secrets_never_reallocate() {
        let mut s = Secret::new();
        let room = s.0.capacity();
        while s.push('x') {}
        assert_eq!(s.0.len(), MAX_PASSWORD);
        assert_eq!(
            s.0.capacity(),
            room,
            "a reallocation would leave a copy behind"
        );
        // A character that doesn't fit is refused whole.
        s.pop();
        assert!(!s.push('😺'));
        assert!(s.push('y'));
    }
}
