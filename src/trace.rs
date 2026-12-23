//! Per-call trace, off by default.
//!
//! `AURELIAWORKS_TRACE=1` wraps vtable slots.
//! Thunks log the call, then its result.
//! Arguments and stack stay untouched.

use std::cell::RefCell;
use std::ffi::{CStr, c_char};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, RwLock};

use aureliaworks_abi::{Ret, Slot};

use crate::log;

/// Env switch; `1` turns it on.
pub const TRACE_ENV: &str = "AURELIAWORKS_TRACE";

/// Thunks in the static table.
const ENTRIES: usize = 4096;
/// Bytes per thunk.
const ENTRY: usize = 16;
/// Calls always logged per method.
const FIRST: u64 = 20;
/// Afterwards every this many.
const EVERY: u64 = 1000;

/// One traced method.
struct Record {
    original: usize,
    version: &'static str,
    method: &'static str,
    slot: usize,
    ret: Ret,
    calls: AtomicU64,
}

static RECORDS: RwLock<Vec<&'static Record>> = RwLock::new(Vec::new());

static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os(TRACE_ENV).is_some_and(|v| !v.is_empty() && v != "0"));

/// A call waiting to return.
struct Open {
    ret_addr: usize,
    record: &'static Record,
    /// Call number when logged.
    number: Option<u64>,
}

thread_local! {
    /// No destructor: usable until exit.
    static OPEN: RefCell<ManuallyDrop<Vec<Open>>> =
        const { RefCell::new(ManuallyDrop::new(Vec::new())) };
}

pub fn enabled() -> bool {
    *ENABLED
}

/// Whether call `n` is logged.
fn logged(n: u64) -> bool {
    n <= FIRST || n.is_multiple_of(EVERY)
}

/// The slot itself: no macOS thunks yet.
#[cfg(target_os = "macos")]
pub fn wrap(_: &'static str, _: usize, _: &'static str, original: Slot) -> Slot {
    log::once("trace:macos", "trace: not available on macOS");
    original
}

/// Thunk for a slot; itself if full.
#[cfg(not(target_os = "macos"))]
pub fn wrap(version: &'static str, slot: usize, method: &'static str, original: Slot) -> Slot {
    let mut records = RECORDS.write().unwrap_or_else(|e| e.into_inner());
    let index = records.len();
    if index >= ENTRIES {
        log::once(
            "trace:full",
            "trace: too many methods, the rest is untraced",
        );
        return original;
    }
    records.push(Box::leak(Box::new(Record {
        original: original as usize,
        version,
        method,
        slot,
        ret: aureliaworks_abi::return_kind(version, method),
        calls: AtomicU64::new(0),
    })));
    entry(index)
}

/// Logs the call; returns the target.
extern "C" fn enter(index: usize, ret_addr: usize) -> usize {
    let record = {
        let records = RECORDS.read().unwrap_or_else(|e| e.into_inner());
        records[index]
    };
    let n = record.calls.fetch_add(1, Ordering::Relaxed) + 1;
    let number = logged(n).then_some(n);
    if number.is_some() {
        let Record {
            version,
            method,
            slot,
            ..
        } = record;
        log::line(&format!("call #{n} {version}::{method} (slot {slot})"));
    }
    OPEN.with_borrow_mut(|open| {
        open.push(Open {
            ret_addr,
            record,
            number,
        });
    });
    record.original
}

/// Logs the result; returns home.
extern "C" fn leave(value: usize) -> usize {
    let Some(open) = OPEN.with_borrow_mut(|open| open.pop()) else {
        // Unreachable: each enter pushes one.
        std::process::abort();
    };
    if let Some(n) = open.number {
        let shown = shown(open.record.ret, value);
        let Record {
            version, method, ..
        } = open.record;
        log::line(&format!("ret  #{n} {version}::{method} = {shown}"));
    }
    open.ret_addr
}

/// Return register as text.
fn shown(ret: Ret, value: usize) -> String {
    match ret {
        Ret::Int => format!("{value:#x}"),
        Ret::Float => "(float)".into(),
        Ret::SteamId if cfg!(all(target_arch = "x86_64", not(windows))) => format!("{value}"),
        Ret::SteamId => "(SteamID)".into(),
        Ret::Str if value == 0 => "NULL".into(),
        Ret::Str => {
            // SAFETY: string slots return C strings.
            let text = unsafe { CStr::from_ptr(value as *const c_char) };
            format!("{:?}", text.to_string_lossy())
        }
    }
}

fn entry(index: usize) -> Slot {
    unsafe extern "C" {
        static aureliaworks_trace_table: u8;
    }
    let base = &raw const aureliaworks_trace_table;
    base.wrapping_add(index * ENTRY).cast()
}

// Entry N loads N, jumps common.
// Common swaps the return address.
#[cfg(all(target_arch = "x86_64", not(any(windows, target_os = "macos"))))]
std::arch::global_asm!(
    ".pushsection .text.aurelia_trace,\"ax\",@progbits",
    ".globl aureliaworks_trace_table",
    ".hidden aureliaworks_trace_table",
    ".balign 16",
    "aureliaworks_trace_table:",
    ".set .Ltrace_slot, 0",
    ".rept 4096",
    ".balign 16",
    "movl $.Ltrace_slot, %r11d",
    "jmp .Ltrace_common",
    ".set .Ltrace_slot, .Ltrace_slot + 1",
    ".endr",
    ".Ltrace_common:",
    "pushq %rdi",
    "pushq %rsi",
    "pushq %rdx",
    "pushq %rcx",
    "pushq %r8",
    "pushq %r9",
    "subq $136, %rsp",
    "movdqu %xmm0, 0(%rsp)",
    "movdqu %xmm1, 16(%rsp)",
    "movdqu %xmm2, 32(%rsp)",
    "movdqu %xmm3, 48(%rsp)",
    "movdqu %xmm4, 64(%rsp)",
    "movdqu %xmm5, 80(%rsp)",
    "movdqu %xmm6, 96(%rsp)",
    "movdqu %xmm7, 112(%rsp)",
    "movl %r11d, %edi",
    "movq 184(%rsp), %rsi",
    "call {enter}",
    "movq %rax, %r11",
    "leaq .Ltrace_after(%rip), %rax",
    "movq %rax, 184(%rsp)",
    "movdqu 0(%rsp), %xmm0",
    "movdqu 16(%rsp), %xmm1",
    "movdqu 32(%rsp), %xmm2",
    "movdqu 48(%rsp), %xmm3",
    "movdqu 64(%rsp), %xmm4",
    "movdqu 80(%rsp), %xmm5",
    "movdqu 96(%rsp), %xmm6",
    "movdqu 112(%rsp), %xmm7",
    "addq $136, %rsp",
    "popq %r9",
    "popq %r8",
    "popq %rcx",
    "popq %rdx",
    "popq %rsi",
    "popq %rdi",
    "jmpq *%r11",
    ".Ltrace_after:",
    "subq $8, %rsp",
    "pushq %rax",
    "pushq %rdx",
    "subq $40, %rsp",
    "movdqu %xmm0, 0(%rsp)",
    "movdqu %xmm1, 16(%rsp)",
    "movq %rax, %rdi",
    "call {leave}",
    "movq %rax, 56(%rsp)",
    "movdqu 0(%rsp), %xmm0",
    "movdqu 16(%rsp), %xmm1",
    "addq $40, %rsp",
    "popq %rdx",
    "popq %rax",
    "ret",
    ".popsection",
    enter = sym enter,
    leave = sym leave,
    options(att_syntax)
);

// Microsoft x64: four registers, shadow space.
#[cfg(all(target_arch = "x86_64", windows))]
std::arch::global_asm!(
    ".text",
    ".globl aureliaworks_trace_table",
    ".balign 16",
    "aureliaworks_trace_table:",
    ".set .Ltrace_slot, 0",
    ".rept 4096",
    ".balign 16",
    "movl $.Ltrace_slot, %r11d",
    "jmp .Ltrace_common",
    ".set .Ltrace_slot, .Ltrace_slot + 1",
    ".endr",
    ".Ltrace_common:",
    "pushq %rcx",
    "pushq %rdx",
    "pushq %r8",
    "pushq %r9",
    "subq $104, %rsp",
    "movdqu %xmm0, 32(%rsp)",
    "movdqu %xmm1, 48(%rsp)",
    "movdqu %xmm2, 64(%rsp)",
    "movdqu %xmm3, 80(%rsp)",
    "movl %r11d, %ecx",
    "movq 136(%rsp), %rdx",
    "call {enter}",
    "movq %rax, %r11",
    "leaq .Ltrace_after(%rip), %rax",
    "movq %rax, 136(%rsp)",
    "movdqu 32(%rsp), %xmm0",
    "movdqu 48(%rsp), %xmm1",
    "movdqu 64(%rsp), %xmm2",
    "movdqu 80(%rsp), %xmm3",
    "addq $104, %rsp",
    "popq %r9",
    "popq %r8",
    "popq %rdx",
    "popq %rcx",
    "jmpq *%r11",
    ".Ltrace_after:",
    "subq $8, %rsp",
    "pushq %rax",
    "subq $48, %rsp",
    "movdqu %xmm0, 32(%rsp)",
    "movq %rax, %rcx",
    "call {leave}",
    "movq %rax, 56(%rsp)",
    "movdqu 32(%rsp), %xmm0",
    "addq $48, %rsp",
    "popq %rax",
    "ret",
    enter = sym enter,
    leave = sym leave,
    options(att_syntax)
);

// cdecl: every argument is on the stack.
// `ret $4` callees land fine too.
#[cfg(target_arch = "x86")]
std::arch::global_asm!(
    ".pushsection .text.aurelia_trace,\"ax\",@progbits",
    ".globl aureliaworks_trace_table",
    ".hidden aureliaworks_trace_table",
    ".balign 16",
    "aureliaworks_trace_table:",
    ".set .Ltrace_slot, 0",
    ".rept 4096",
    ".balign 16",
    "movl $.Ltrace_slot, %ecx",
    "jmp .Ltrace_common",
    ".set .Ltrace_slot, .Ltrace_slot + 1",
    ".endr",
    ".Ltrace_common:",
    "subl $4, %esp",
    "pushl 4(%esp)",
    "pushl %ecx",
    "call {enter}",
    "addl $12, %esp",
    "call .Ltrace_here",
    ".Ltrace_here:",
    "popl %ecx",
    "leal .Ltrace_after-.Ltrace_here(%ecx), %ecx",
    "movl %ecx, (%esp)",
    "jmpl *%eax",
    ".Ltrace_after:",
    "subl $4, %esp",
    "pushl %eax",
    "pushl %edx",
    "pushl %ebp",
    "movl %esp, %ebp",
    "andl $-16, %esp",
    "subl $12, %esp",
    "pushl %eax",
    "call {leave}",
    "movl %eax, 12(%ebp)",
    "movl %ebp, %esp",
    "popl %ebp",
    "popl %edx",
    "popl %eax",
    "ret",
    ".popsection",
    enter = sym enter,
    leave = sym leave,
    options(att_syntax)
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stubs::SteamIdRet;

    /// Ten arguments: registers, floats, stack.
    #[allow(clippy::too_many_arguments)]
    extern "C" fn many(
        a: usize,
        b: u32,
        c: f64,
        d: usize,
        e: u32,
        f: u32,
        g: f32,
        h: usize,
        i: u32,
        j: f64,
    ) -> u64 {
        a as u64
            + u64::from(b) * 2
            + c as u64 * 3
            + d as u64 * 5
            + u64::from(e) * 7
            + u64::from(f) * 11
            + g as u64 * 13
            + h as u64 * 17
            + u64::from(i) * 19
            + j as u64 * 23
    }

    type Many = extern "C" fn(usize, u32, f64, usize, u32, u32, f32, usize, u32, f64) -> u64;

    extern "C" fn half(_this: usize, v: f32) -> f64 {
        f64::from(v) / 2.0
    }

    extern "C" fn id(_this: usize, v: u32) -> SteamIdRet {
        SteamIdRet([v as u8; 8])
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn thunk_keeps_arguments_and_result() {
        let slot = wrap("SteamUser023", 900, "BLoggedOn", many as Slot);
        assert_ne!(slot, many as Slot);
        // SAFETY: same signature as `many`.
        let f: Many = unsafe { std::mem::transmute(slot) };
        let want = many(1, 2, 3.0, 4, 5, 6, 7.0, 8, 9, 10.0);
        for _ in 0..FIRST + 5 {
            assert_eq!(f(1, 2, 3.0, 4, 5, 6, 7.0, 8, 9, 10.0), want);
        }
    }

    #[test]
    fn thunk_keeps_float_and_struct_results() {
        let slot = wrap("SteamMatchMaking001", 901, "GetLobbyDistance", half as Slot);
        // SAFETY: same signature as `half`.
        let f: extern "C" fn(usize, f32) -> f64 = unsafe { std::mem::transmute(slot) };
        assert_eq!(f(0, 5.0), 2.5);
        let slot = wrap("SteamUser023", 902, "GetSteamID", id as Slot);
        // SAFETY: same signature as `id`.
        let f: extern "C" fn(usize, u32) -> SteamIdRet = unsafe { std::mem::transmute(slot) };
        assert_eq!(f(0, 7), SteamIdRet([7; 8]));
    }

    #[test]
    fn nested_calls_unwind_in_order() {
        static INNER: AtomicU64 = AtomicU64::new(0);
        extern "C" fn inner(v: usize) -> usize {
            v + 1
        }
        extern "C" fn outer(v: usize) -> usize {
            let slot = INNER.load(Ordering::SeqCst) as usize;
            // SAFETY: traced `inner`.
            let f: extern "C" fn(usize) -> usize = unsafe { std::mem::transmute(slot) };
            f(v) * 10 + f(v + 1)
        }
        let slot = wrap("SteamUser023", 903, "Inner", inner as Slot) as usize;
        INNER.store(slot as u64, Ordering::SeqCst);
        let f: extern "C" fn(usize) -> usize =
            unsafe { std::mem::transmute(wrap("SteamUser023", 904, "Outer", outer as Slot)) };
        assert_eq!(f(4), 56);
        OPEN.with_borrow(|open| assert!(open.is_empty()));
    }

    #[test]
    fn rate_limit_thins_out() {
        assert!(logged(1) && logged(FIRST) && logged(EVERY));
        assert!(!logged(FIRST + 1) && !logged(EVERY + 1));
    }

    #[test]
    fn results_read_well() {
        assert_eq!(shown(Ret::Int, 1), "0x1");
        assert_eq!(shown(Ret::Str, 0), "NULL");
        assert_eq!(shown(Ret::Str, c"hi".as_ptr() as usize), "\"hi\"");
    }
}
