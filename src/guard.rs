//! Keeps panics out of C callers.

use std::panic::{AssertUnwindSafe, catch_unwind};

/// Runs `f`; on panic returns `fallback`.
pub fn guard<T>(name: &str, fallback: T, f: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(value) => value,
        Err(_) => {
            crate::log::line(&format!("panic caught in {name}"));
            fallback
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_returns_fallback() {
        let value = guard("test", 7, || -> i32 { panic!("boom") });
        assert_eq!(value, 7);
        assert_eq!(guard("test", 7, || 3), 3);
    }
}
