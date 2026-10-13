//! Kumquat's C ABI for the Fruit Basket apps (prefix `fb_kumquat_`). CORE-ABI v1.4 lands at
//! M7 (docs/ffi-v1.5-draft.md adds the memory stick); until then only the version call exists,
//! so CI proves the crate builds for the iOS and Android targets from M0.

/// The core's version, as a NUL-terminated string with static lifetime.
#[unsafe(no_mangle)]
pub extern "C" fn fb_kumquat_version() -> *const std::ffi::c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast()
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_is_a_c_string() {
        let s = unsafe { std::ffi::CStr::from_ptr(super::fb_kumquat_version()) };
        assert_eq!(s.to_str().unwrap(), env!("CARGO_PKG_VERSION"));
    }
}
