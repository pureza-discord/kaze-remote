//! Camada FFI C/JNI/Swift para o cliente Mobile (Android & iOS — Etapa 11).
//! Expõe o protocolo, geração de códigos, parsing de deep links e codificação de input touch.

use std::ffi::{CStr, CString};
use std::os::raw::c_char;

use kaze_crypto::generate_access_code;
use kaze_features::social::parse_deep_link;
use kaze_proto::{InputDatagram, InputEvent};

static VERSION_CSTR: &[u8] = b"1.0.0\0";

#[no_mangle]
pub extern "C" fn kaze_mobile_version() -> *const c_char {
    VERSION_CSTR.as_ptr() as *const c_char
}

#[no_mangle]
pub extern "C" fn kaze_mobile_generate_code() -> *mut c_char {
    let code = generate_access_code();
    CString::new(code)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn kaze_mobile_parse_deeplink_code(uri_utf8: *const c_char) -> *mut c_char {
    if uri_utf8.is_null() {
        return std::ptr::null_mut();
    }
    let Ok(uri) = CStr::from_ptr(uri_utf8).to_str() else {
        return std::ptr::null_mut();
    };
    let Some(parsed) = parse_deep_link(uri) else {
        return std::ptr::null_mut();
    };
    CString::new(parsed.code)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub unsafe extern "C" fn kaze_mobile_encode_touch_abs(
    seq: u64,
    client_ts_us: u64,
    x_norm: u16,
    y_norm: u16,
    out_buf: *mut u8,
    out_cap: usize,
) -> usize {
    if out_buf.is_null() {
        return 0;
    }
    let pkt = InputDatagram {
        seq,
        client_ts_us,
        event: InputEvent::MouseMoveAbs { x_norm, y_norm },
    };
    let bytes = pkt.encode();
    if bytes.len() > out_cap {
        return 0;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_buf, bytes.len());
    bytes.len()
}

#[no_mangle]
pub unsafe extern "C" fn kaze_mobile_free_string(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(CString::from_raw(ptr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_mobile_round_trip() {
        unsafe {
            let ver = CStr::from_ptr(kaze_mobile_version()).to_str().unwrap();
            assert_eq!(ver, "1.0.0");

            let code_ptr = kaze_mobile_generate_code();
            assert!(!code_ptr.is_null());
            let code_str = CStr::from_ptr(code_ptr).to_str().unwrap();
            assert_eq!(code_str.len(), 11);
            kaze_mobile_free_string(code_ptr);

            let uri = CString::new("kazelink://connect?code=KAZ-482-917&name=PC").unwrap();
            let parsed = kaze_mobile_parse_deeplink_code(uri.as_ptr());
            assert!(!parsed.is_null());
            assert_eq!(CStr::from_ptr(parsed).to_str().unwrap(), "KAZ-482-917");
            kaze_mobile_free_string(parsed);

            let mut buf = [0u8; 32];
            let n = kaze_mobile_encode_touch_abs(1, 500, 32768, 16384, buf.as_mut_ptr(), buf.len());
            assert_eq!(n, 23);
        }
    }
}
