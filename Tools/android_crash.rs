//! Android only. Says on stderr (the app shows those lines) that the worker got
//! to `main`, and where it died if it is killed by a fault.
//! Copied into rove's `terminal/src` by `Tools/PatchWorker.py`.

use std::mem::MaybeUninit;

const SIGNALS: [libc::c_int; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGABRT, libc::SIGILL, libc::SIGFPE];
static mut PREVIOUS: [MaybeUninit<libc::sigaction>; 5] = [const { MaybeUninit::uninit() }; 5];

/// One line without allocating: the heap may be what broke.
struct Line {
    bytes: [u8; 256],
    len: usize,
}

impl Line {
    fn text(&mut self, text: &[u8]) {
        for &byte in text {
            if self.len < self.bytes.len() {
                self.bytes[self.len] = byte;
                self.len += 1;
            }
        }
    }
    fn hex(&mut self, value: u64) {
        self.text(b"0x");
        let mut started = false;
        for shift in (0..16).rev() {
            let digit = ((value >> (shift * 4)) & 15) as usize;
            if digit != 0 || started || shift == 0 {
                started = true;
                self.text(&b"0123456789abcdef"[digit..digit + 1]);
            }
        }
    }
}

unsafe extern "C" fn report(signal: libc::c_int, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    unsafe {
        // The program headers follow the 64-byte ELF header.
        let base = (libc::getauxval(libc::AT_PHDR) as u64).wrapping_sub(64);
        let machine = &(*(context as *const libc::ucontext_t)).uc_mcontext;
        let mut name = [0u8; 16];
        libc::prctl(libc::PR_GET_NAME, name.as_mut_ptr());
        let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
        let mut line = Line { bytes: [0; 256], len: 0 };
        line.text(b"rove: crash signal=");
        line.hex(signal as u64);
        line.text(b" addr=");
        line.hex((*info).si_addr() as u64);
        line.text(b" pc=+");
        line.hex(machine.pc.wrapping_sub(base));
        line.text(b" lr=+");
        line.hex(machine.regs[30].wrapping_sub(base));
        line.text(b" sp=");
        line.hex(machine.sp);
        line.text(b" thread=");
        line.text(&name[..end]);
        line.text(b"\n");
        libc::write(2, line.bytes.as_ptr().cast(), line.len);
        // Hand the signal back to Android's own handler (logcat tombstone).
        if let Some(at) = SIGNALS.iter().position(|&s| s == signal) {
            let previous = (&raw const PREVIOUS).cast::<libc::sigaction>().add(at);
            libc::sigaction(signal, previous, std::ptr::null_mut());
        }
    }
}

pub fn install() {
    unsafe {
        // M_BIONIC_SET_HEAP_TAGGING_LEVEL = -204, NONE = 0: no tag in the top
        // byte of heap pointers (code that packs pointers does not expect one).
        // Looked up at run time: mallopt is newer than the API level linked against.
        let mallopt = libc::dlsym(libc::RTLD_DEFAULT, c"mallopt".as_ptr());
        if !mallopt.is_null() {
            let mallopt: unsafe extern "C" fn(libc::c_int, libc::c_int) -> libc::c_int = std::mem::transmute(mallopt);
            mallopt(-204, 0);
        }
        for (at, &signal) in SIGNALS.iter().enumerate() {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = report as *const () as usize;
            // bionic gives every thread an alternate signal stack, so this
            // also reports a stack overflow.
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            let previous = (&raw mut PREVIOUS).cast::<libc::sigaction>().add(at);
            libc::sigaction(signal, &action, previous);
        }
    }
    eprintln!("rove: worker started");
}
