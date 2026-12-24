/// The languages the user prefers in macOS, as BCP 47 tags in their order; empty on other systems.
#[cfg(target_os = "macos")]
pub fn preferred_languages() -> Vec<String> {
    use std::ffi::{CStr, c_char, c_void};

    type Ref = *const c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> Ref;
        fn CFArrayGetCount(array: Ref) -> isize;
        fn CFArrayGetValueAtIndex(array: Ref, index: isize) -> Ref;
        fn CFStringGetCString(string: Ref, buffer: *mut c_char, capacity: isize, encoding: u32) -> u8;
        fn CFRelease(object: Ref);
    }
    const UTF8: u32 = 0x0800_0100;

    // SAFETY: the array of CFStrings is owned here (+1) and released once, after its last use; the
    // capacity bounds each write, and a buffer is read only when the call reports a NUL-terminated copy.
    unsafe {
        let array = CFLocaleCopyPreferredLanguages();
        if array.is_null() {
            return Vec::new();
        }
        let tags = (0..CFArrayGetCount(array))
            .filter_map(|index| {
                let mut buffer: [c_char; 256] = [0; 256];
                let copied = CFStringGetCString(CFArrayGetValueAtIndex(array, index), buffer.as_mut_ptr(), buffer.len() as isize, UTF8);
                (copied != 0).then(|| CStr::from_ptr(buffer.as_ptr()).to_string_lossy().into_owned())
            })
            .collect();
        CFRelease(array);
        tags
    }
}

#[cfg(not(target_os = "macos"))]
pub fn preferred_languages() -> Vec<String> {
    Vec::new()
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn macos_names_at_least_one_preferred_language() {
    let languages = preferred_languages();
    assert!(!languages.is_empty() && languages.iter().all(|tag| !tag.is_empty()), "{languages:?}");
}
