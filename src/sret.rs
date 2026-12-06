//! Struct returns per C++ ABI.
//!
//! MSVC member functions return structs
//! through a pointer after `this`.

/// Slot for a struct-returning method.
#[cfg(not(windows))]
macro_rules! sret_slot {
    ($f:path, $ty:ty $(, $arg:ident : $t:ty)*) => {
        $f as aureliaworks_abi::Slot
    };
}

/// Slot for a struct-returning method.
#[cfg(windows)]
macro_rules! sret_slot {
    ($f:path, $ty:ty $(, $arg:ident : $t:ty)*) => {{
        extern "C" fn thunk(
            this: *mut $crate::iface::Iface,
            ret: *mut $ty
            $(, $arg: $t)*
        ) -> *mut $ty {
            let value = $f(this $(, $arg)*);
            if !ret.is_null() {
                // SAFETY: caller's return buffer.
                unsafe { ret.write_unaligned(value) };
            }
            ret
        }
        thunk as aureliaworks_abi::Slot
    }};
}
