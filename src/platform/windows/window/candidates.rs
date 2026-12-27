//! Best-effort cancellation of a TSF candidate list left alive by IMM cancellation.
use super::{discovery::ComObject, wide, GetFocus, GetModuleHandleW, GetProcAddress, Guid, Hwnd};
use std::{ffi::c_void, mem::transmute, ptr::null_mut};

// Interface IDs and vtable indices from the Windows SDK msctf.h.
const UI_ELEMENT_MGR: Guid = Guid {
    a: 0xea1ea135,
    b: 0x19df,
    c: 0x11d7,
    d: [0xa6, 0xd2, 0x00, 0x06, 0x5b, 0x84, 0x43, 0x5c],
};
const CANDIDATE_BEHAVIOR: Guid = Guid {
    a: 0x85fad185,
    b: 0x58ce,
    c: 0x497a,
    d: [0x94, 0x60, 0x35, 0x53, 0x66, 0xb6, 0x4b, 0x9a],
};
const IUNKNOWN: Guid = Guid {
    a: 0,
    b: 0,
    c: 0,
    d: [0xc0, 0, 0, 0, 0, 0, 0, 0x46],
};

type Ptr = *mut c_void;

// Each successful call returns one owned interface reference, released by ComObject
// on this UI thread even if a later step fails or the input method reenters.
unsafe fn interface(call: impl FnOnce(*mut Ptr) -> i32) -> Option<ComObject> {
    let mut ptr = null_mut();
    if call(&mut ptr) == 0 && !ptr.is_null() {
        Some(ComObject(ptr))
    } else {
        None
    }
}

unsafe fn query(object: &ComObject, iid: &Guid) -> Option<ComObject> {
    let qi: unsafe extern "system" fn(Ptr, *const Guid, *mut Ptr) -> i32 =
        transmute(object.method(0)); // IUnknown::QueryInterface
    interface(|out| qi(object.0, iid, out))
}

// PicoRun has a single Edit. Require one UI element and a clean end of
// enumeration. Extra elements and enumeration errors make ownership ambiguous.
fn sole_element<T>(mut next: impl FnMut() -> (i32, u32, Option<T>)) -> Option<T> {
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;
    match next() {
        (S_OK, 1, Some(element)) if matches!(next(), (S_FALSE, 0, None)) => Some(element),
        _ => None,
    }
}

// Borrow the loaded module and use only this UI thread's existing TSF manager.
unsafe fn focused_list() -> Option<ComObject> {
    let module = GetModuleHandleW(wide("msctf.dll").as_ptr());
    if module.is_null() {
        return None;
    }
    let address = GetProcAddress(module, c"TF_GetThreadMgr".as_ptr().cast());
    if address.is_null() {
        return None;
    }
    let thread_mgr: unsafe extern "system" fn(*mut Ptr) -> i32 = transmute(address);
    let manager = interface(|out| thread_mgr(out))?;
    let ui = query(&manager, &UI_ELEMENT_MGR)?;
    let enumerate: unsafe extern "system" fn(Ptr, *mut Ptr) -> i32 = transmute(ui.method(7)); // ITfUIElementMgr::EnumUIElements
    let elements = interface(|out| enumerate(ui.0, out))?;
    let next: unsafe extern "system" fn(Ptr, u32, *mut Ptr, *mut u32) -> i32 =
        transmute(elements.method(4)); // IEnumTfUIElements::Next

    let element = sole_element(|| {
        let mut count = 0;
        let mut ptr = null_mut();
        let status = next(elements.0, 1, &mut ptr, &mut count);
        // Own every returned reference, including a second element that we skip.
        let object = if status >= 0 && !ptr.is_null() {
            Some(ComObject(ptr))
        } else {
            None
        };
        (status, count, object)
    })?;
    query(&element, &CANDIDATE_BEHAVIOR)
}

// A local reference lasts across one IMM cancel only. COM identity can be
// compared only via IUnknown. No interface remains cached across messages.
pub(super) unsafe fn snapshot(edit: Hwnd) -> Option<ComObject> {
    if GetFocus() != edit {
        return None;
    }
    query(&focused_list()?, &IUNKNOWN)
}

pub(super) unsafe fn abort_survivor(edit: Hwnd, before: &ComObject) {
    let Some(list) = focused_list() else { return };
    let Some(after) = query(&list, &IUNKNOWN) else {
        return;
    };
    if before.0 == after.0 && super::EDIT.get() == edit && GetFocus() == edit {
        let abort: unsafe extern "system" fn(Ptr) -> i32 = transmute(list.method(17));
        abort(list.0); // ITfCandidateListUIElementBehavior::Abort
    }
}

#[cfg(test)]
mod tests {
    use super::sole_element;

    #[test]
    fn only_one_element_with_a_clean_end_can_be_cancelled() {
        let one = (0, 1, Some(42));
        let end = (1, 0, None);
        let error = (-1, 0, None);
        let run = |items: [_; 2]| {
            let mut items = items.into_iter();
            sole_element(|| items.next().unwrap())
        };
        assert_eq!(run([one, end]), Some(42));
        assert_eq!(run([end, end]), None);
        assert_eq!(run([one, one]), None);
        assert_eq!(run([error, end]), None);
        assert_eq!(run([one, error]), None);
        assert_eq!(run([(0, 1, None), end]), None);
        assert_eq!(run([one, (0, 0, None)]), None);
    }
}
