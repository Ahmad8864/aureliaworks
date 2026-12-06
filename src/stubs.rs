//! Fail-closed stubs per return class.

use std::ffi::c_char;

use aureliaworks_abi::{Ret, Slot};

use crate::guard::guard;
use crate::iface::{self, Iface};

/// Slots each stub table covers.
pub const STUB_SLOTS: usize = 256;

/// `CSteamID` by value, align 1.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SteamIdRet(pub [u8; 8]);

#[cfg(not(target_arch = "x86"))]
type IntFn = extern "C" fn(*const Iface) -> u64;
type FloatFn = extern "C" fn(*const Iface) -> f64;
#[cfg(not(windows))]
type SteamIdFn = extern "C" fn(*const Iface) -> SteamIdRet;
#[cfg(windows)]
type SteamIdFn = extern "C" fn(*const Iface, *mut SteamIdRet) -> *mut SteamIdRet;
type StrFn = extern "C" fn(*const Iface) -> *const c_char;

#[cfg(not(target_arch = "x86"))]
extern "C" fn int_stub<const N: usize>(this: *const Iface) -> u64 {
    guard("stub", 0, || {
        iface::report_stub(this, N, "returns 0");
        0
    })
}

/// Pushes 0.0 on x87 for i386.
extern "C" fn float_stub<const N: usize>(this: *const Iface) -> f64 {
    guard("stub", 0.0, || {
        iface::report_stub(this, N, "returns 0.0");
        0.0
    })
}

/// Zeroes the caller's `CSteamID`.
#[cfg(not(windows))]
extern "C" fn steam_id_stub<const N: usize>(this: *const Iface) -> SteamIdRet {
    guard("stub", SteamIdRet::default(), || {
        iface::report_stub(this, N, "returns an invalid CSteamID");
        SteamIdRet::default()
    })
}

/// Zeroes the caller's buffer.
#[cfg(windows)]
extern "C" fn steam_id_stub<const N: usize>(
    this: *const Iface,
    ret: *mut SteamIdRet,
) -> *mut SteamIdRet {
    guard("stub", (), || {
        iface::report_stub(this, N, "returns an invalid CSteamID");
    });
    if !ret.is_null() {
        // SAFETY: caller's return buffer.
        unsafe { ret.write_unaligned(SteamIdRet::default()) };
    }
    ret
}

/// Empty string, never NULL.
extern "C" fn str_stub<const N: usize>(this: *const Iface) -> *const c_char {
    guard("stub", c"".as_ptr(), || {
        iface::report_stub(this, N, "returns an empty string");
        c"".as_ptr()
    })
}

macro_rules! stub_table {
    ($f:ident) => {
        stub_table!(@rows $f; 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15)
    };
    (@rows $f:ident; $($r:literal)*) => {
        [$(stub_table!(@row $f, $r)),*]
    };
    (@row $f:ident, $r:literal) => {
        [
            $f::<{ $r * 16 }>,
            $f::<{ $r * 16 + 1 }>,
            $f::<{ $r * 16 + 2 }>,
            $f::<{ $r * 16 + 3 }>,
            $f::<{ $r * 16 + 4 }>,
            $f::<{ $r * 16 + 5 }>,
            $f::<{ $r * 16 + 6 }>,
            $f::<{ $r * 16 + 7 }>,
            $f::<{ $r * 16 + 8 }>,
            $f::<{ $r * 16 + 9 }>,
            $f::<{ $r * 16 + 10 }>,
            $f::<{ $r * 16 + 11 }>,
            $f::<{ $r * 16 + 12 }>,
            $f::<{ $r * 16 + 13 }>,
            $f::<{ $r * 16 + 14 }>,
            $f::<{ $r * 16 + 15 }>,
        ]
    };
}

#[cfg(not(target_arch = "x86"))]
const INT_STUBS: [[IntFn; 16]; 16] = stub_table!(int_stub);
const FLOAT_STUBS: [[FloatFn; 16]; 16] = stub_table!(float_stub);
const STEAM_ID_STUBS: [[SteamIdFn; 16]; 16] = stub_table!(steam_id_stub);
const STR_STUBS: [[StrFn; 16]; 16] = stub_table!(str_stub);

#[cfg(not(target_arch = "x86"))]
fn int_slot(index: usize) -> Slot {
    INT_STUBS[index / 16][index % 16] as Slot
}

#[cfg(target_arch = "x86")]
fn int_slot(index: usize) -> Slot {
    i386::entry(index)
}

/// Stub for slot and return class.
pub fn slot(index: usize, ret: Ret) -> Slot {
    match ret {
        Ret::Int => int_slot(index),
        Ret::Float => FLOAT_STUBS[index / 16][index % 16] as Slot,
        Ret::SteamId => STEAM_ID_STUBS[index / 16][index % 16] as Slot,
        Ret::Str => STR_STUBS[index / 16][index % 16] as Slot,
    }
}

/// i386 stubs that detect hidden sret.
#[cfg(target_arch = "x86")]
mod i386 {
    use super::*;

    // Entry N loads N, jumps common.
    // sret callers pass pointer before `this`.
    // The callee pops that pointer.
    std::arch::global_asm!(
        ".pushsection .text.aurelia_stub32,\"ax\",@progbits",
        ".globl aureliaworks_stub32_table",
        ".hidden aureliaworks_stub32_table",
        ".balign 16",
        "aureliaworks_stub32_table:",
        ".set .Laurelia_slot, 0",
        ".rept 256",
        ".balign 16",
        "movl $.Laurelia_slot, %ecx",
        "jmp .Laurelia_stub32_common",
        ".set .Laurelia_slot, .Laurelia_slot + 1",
        ".endr",
        ".Laurelia_stub32_common:",
        "pushl %ecx",
        "pushl 12(%esp)",
        "pushl 12(%esp)",
        "call {classify}",
        "addl $12, %esp",
        "testl %eax, %eax",
        "jnz .Laurelia_stub32_sret",
        "xorl %edx, %edx",
        "ret",
        ".Laurelia_stub32_sret:",
        "movl 4(%esp), %eax",
        "xorl %edx, %edx",
        "ret $4",
        ".popsection",
        classify = sym classify,
        options(att_syntax)
    );

    unsafe extern "C" {
        static aureliaworks_stub32_table: u8;
    }

    /// Bytes per entry.
    pub const ENTRY: usize = 16;

    pub fn entry(index: usize) -> Slot {
        assert!(index < STUB_SLOTS);
        let base = &raw const aureliaworks_stub32_table;
        base.wrapping_add(index * ENTRY).cast()
    }

    /// 1 when the call used sret.
    extern "C" fn classify(first: usize, second: usize, index: usize) -> u32 {
        guard("stub", 0, || {
            if iface::is_object(first) {
                iface::report_stub(first as *const Iface, index, "returns 0");
                0
            } else if iface::is_object(second) {
                iface::report_stub(
                    second as *const Iface,
                    index,
                    "returns a struct, left unwritten",
                );
                1
            } else {
                0
            }
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::ffi::c_void;

        /// Calls `f(this)`; returns eax, edx, leftover.
        fn call_plain(f: Slot, this: *mut c_void) -> (u32, u32, u32) {
            let (eax, edx, left): (u32, u32, u32);
            // SAFETY: stub with cdecl signature.
            unsafe {
                std::arch::asm!(
                    "mov edi, esp",
                    "sub esp, 12",
                    "push {this}",
                    "call {f}",
                    "lea ecx, [edi - 12]",
                    "sub ecx, esp",
                    "mov esp, edi",
                    f = in(reg) f,
                    this = in(reg) this,
                    out("edi") _,
                    lateout("eax") eax,
                    lateout("edx") edx,
                    lateout("ecx") left,
                    clobber_abi("C"),
                );
            }
            (eax, edx, left)
        }

        /// Calls with sret; returns eax, leftover.
        fn call_sret(f: Slot, out: *mut u8, this: *mut c_void) -> (u32, u32) {
            let (eax, left): (u32, u32);
            // SAFETY: stub with cdecl signature.
            unsafe {
                std::arch::asm!(
                    "mov edi, esp",
                    "sub esp, 8",
                    "push {this}",
                    "push {out}",
                    "call {f}",
                    "lea ecx, [edi - 8]",
                    "sub ecx, esp",
                    "mov esp, edi",
                    f = in(reg) f,
                    this = in(reg) this,
                    out = in(reg) out,
                    out("edi") _,
                    lateout("eax") eax,
                    lateout("ecx") left,
                    clobber_abi("C"),
                );
            }
            (eax, left)
        }

        /// Pops x87 result; returns value, status.
        fn call_float(f: Slot, this: *mut c_void) -> (f64, u16, u32) {
            let mut value = f64::NAN;
            let (status, left): (u32, u32);
            // SAFETY: stub with cdecl signature.
            unsafe {
                std::arch::asm!(
                    "fnclex",
                    "mov edi, esp",
                    "sub esp, 12",
                    "push {this}",
                    "call {f}",
                    "lea ecx, [edi - 12]",
                    "sub ecx, esp",
                    "mov esp, edi",
                    "fstp qword ptr [ebx]",
                    "fnstsw ax",
                    f = in(reg) f,
                    this = in(reg) this,
                    in("ebx") &raw mut value,
                    out("edi") _,
                    lateout("eax") status,
                    lateout("ecx") left,
                    clobber_abi("C"),
                );
            }
            (value, status as u16, left)
        }

        #[test]
        fn entries_encode_their_slot() {
            for index in [0, 1, 17, 255] {
                let ptr = entry(index).cast::<u8>();
                // SAFETY: entries are in .text.
                let bytes = unsafe { std::slice::from_raw_parts(ptr, 5) };
                assert_eq!(bytes[0], 0xb9, "mov ecx, imm32");
                assert_eq!(&bytes[1..], &(index as u32).to_le_bytes());
            }
        }

        #[test]
        fn plain_call_returns_zero() {
            let obj = iface::object("SteamFriends017", 40, 40);
            let (eax, edx, left) = call_plain(entry(3), obj);
            assert_eq!((eax, edx), (0, 0));
            assert_eq!(left, 4, "caller cleans its args");
        }

        #[test]
        fn sret_call_pops_pointer_and_keeps_buffer() {
            let obj = iface::object("SteamFriends017", 41, 41);
            let mut buf = [0xaau8; 8];
            let (eax, left) = call_sret(entry(5), buf.as_mut_ptr(), obj);
            assert_eq!(eax, buf.as_ptr() as u32);
            assert_eq!(left, 4, "callee popped sret pointer");
            assert_eq!(buf, [0xaa; 8]);
        }

        #[test]
        fn foreign_this_is_plain() {
            let mut not_ours = [0u32; 4];
            let (eax, _, left) = call_plain(entry(0), not_ours.as_mut_ptr().cast());
            assert_eq!((eax, left), (0, 4));
        }

        #[test]
        fn steam_id_stub_zeroes_and_pops() {
            let obj = iface::object("SteamUser021", 42, 42);
            let mut buf = [0xaau8; 8];
            let (eax, left) = call_sret(slot(2, Ret::SteamId), buf.as_mut_ptr(), obj);
            assert_eq!(eax, buf.as_ptr() as u32);
            assert_eq!(left, 4);
            assert_eq!(buf, [0; 8]);
        }

        #[test]
        fn float_stub_pushes_x87_zero() {
            let obj = iface::object("SteamUtils010", 43, 0);
            let (value, status, left) = call_float(slot(7, Ret::Float), obj);
            assert_eq!(value, 0.0);
            let invalid_or_stack_fault = 0x41;
            assert_eq!(status & invalid_or_stack_fault, 0, "x87 stack intact");
            assert_eq!(left, 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_are_distinct_per_class() {
        let mut seen = std::collections::HashSet::new();
        for ret in [Ret::Int, Ret::Float, Ret::SteamId, Ret::Str] {
            assert!((0..STUB_SLOTS).all(|i| seen.insert(slot(i, ret) as usize)));
        }
    }

    #[test]
    fn typed_stubs_return_zero() {
        let obj = iface::object("SteamUser023", 44, 44).cast::<Iface>();
        // SAFETY: matching stub signatures.
        let float: FloatFn = unsafe { std::mem::transmute(slot(9, Ret::Float)) };
        let id: SteamIdFn = unsafe { std::mem::transmute(slot(2, Ret::SteamId)) };
        assert_eq!(float(obj), 0.0);
        #[cfg(not(windows))]
        assert_eq!(id(obj), SteamIdRet::default());
        #[cfg(windows)]
        {
            let mut ret = SteamIdRet([7; 8]);
            assert_eq!(unsafe { *id(obj, &mut ret) }, SteamIdRet::default());
        }
        let text: StrFn = unsafe { std::mem::transmute(slot(5, Ret::Str)) };
        let ptr = text(obj);
        assert!(!ptr.is_null());
        assert_eq!(unsafe { *ptr }, 0);
    }
}
