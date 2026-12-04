use crate::chatbox_caption::{format_caption, valid_template, DEFAULT_TEMPLATES};
use std::{cell::RefCell, str};

// JS copies four length-delimited UTF-8 fields in. The result remains readable
// until the next synchronous call, including when formatting grows WASM memory.
thread_local! {
    static INPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OUTPUT: RefCell<String> = const { RefCell::new(String::new()) };
}

#[no_mangle]
pub extern "C" fn chatbox_buffer(length: usize) -> *mut u8 {
    INPUT.with_borrow_mut(|buffer| {
        let additional = length.saturating_sub(buffer.len());
        if buffer.try_reserve(additional).is_err() {
            return std::ptr::null_mut();
        }
        buffer.resize(length, 0);
        buffer.as_mut_ptr()
    })
}

fn set_output(text: Option<String>) -> usize {
    OUTPUT.with_borrow_mut(|output| {
        *output = text.unwrap_or_default();
        output.len()
    })
}

#[no_mangle]
pub extern "C" fn chatbox_output() -> *const u8 {
    OUTPUT.with_borrow(|output| output.as_ptr())
}

#[no_mangle]
pub extern "C" fn chatbox_format(
    title_len: usize,
    artist_len: usize,
    layout_len: usize,
    music_note: bool,
    elapsed: f64,
    duration: f64,
) -> usize {
    set_output(INPUT.with_borrow(|buffer| {
        let (title, rest) = buffer.split_at_checked(title_len)?;
        let (artist, rest) = rest.split_at_checked(artist_len)?;
        let (layout, template) = rest.split_at_checked(layout_len)?;
        format_caption(
            str::from_utf8(title).ok()?,
            str::from_utf8(artist).ok()?,
            str::from_utf8(layout).ok()?,
            music_note,
            str::from_utf8(template).ok()?,
            Some((elapsed, duration)),
        )
    }))
}

#[no_mangle]
pub extern "C" fn chatbox_valid_template() -> bool {
    INPUT.with_borrow(|buffer| str::from_utf8(buffer).is_ok_and(valid_template))
}

#[no_mangle]
pub extern "C" fn chatbox_default_template(slot: usize) -> usize {
    set_output(
        slot.checked_sub(1)
            .and_then(|index| DEFAULT_TEMPLATES.get(index))
            .map(|text| (*text).to_owned()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_checks_byte_ranges_utf8_and_one_based_slots() {
        assert_ne!(chatbox_default_template(1), 0);
        OUTPUT.with_borrow(|text| assert_eq!(text, DEFAULT_TEMPLATES[0]));
        assert_eq!(chatbox_default_template(0), 0);
        assert_eq!(chatbox_default_template(4), 0);
        assert!(!chatbox_buffer(10).is_null());
        INPUT.with_borrow_mut(|buffer| buffer.copy_from_slice(b"Song\xfftitle"));
        assert_eq!(chatbox_format(4, 1, 5, true, f64::NAN, f64::NAN), 0);
        assert!(!chatbox_valid_template());
        assert_eq!(chatbox_format(usize::MAX, 0, 0, false, 0.0, 10.0), 0);
        assert_eq!(chatbox_format(1, usize::MAX, 0, false, 0.0, 10.0), 0);
        assert_eq!(chatbox_format(1, 1, usize::MAX, false, 0.0, 10.0), 0);
        INPUT.with_borrow_mut(|buffer| buffer.copy_from_slice(b"SongAtitle"));
        assert_eq!(chatbox_format(4, 1, 5, true, 0.0, 10.0), "♪ Song".len());
        OUTPUT.with_borrow(|text| assert_eq!(text, "♪ Song"));
    }
}
