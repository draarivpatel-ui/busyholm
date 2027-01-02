//! Postcard PNG privacy and the macOS save/copy endpoints.
//!
//! The renderer canvas nominally writes a bare PNG already, but the shell is the privacy boundary:
//! every byte leaving Busyholm is rebuilt here from only IHDR, IDAT and IEND. Textual chunks, EXIF,
//! timestamps, private chunks, trailing data and even the usual colour-management chunks are not
//! carried across. No location, creation time, file name, path or person's name can survive.
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;

const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

pub fn decode_base64(s: &str) -> Result<Vec<u8>, String> {
    let mut vals = Vec::with_capacity(s.len());
    for b in s.bytes().filter(|b| !b.is_ascii_whitespace()) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => 64,
            _ => return Err("the picture data is not valid base64".into()),
        };
        vals.push(v);
    }
    if vals.len() % 4 != 0 { return Err("the picture data is truncated".into()); }
    let mut out = Vec::with_capacity(vals.len() / 4 * 3);
    for q in vals.chunks(4) {
        if q[0] == 64 || q[1] == 64 || (q[2] == 64 && q[3] != 64) { return Err("the picture data has bad padding".into()); }
        let n = ((q[0] as u32) << 18) | ((q[1] as u32) << 12) | (((q[2] as u32) & 63) << 6) | ((q[3] as u32) & 63);
        out.push((n >> 16) as u8);
        if q[2] != 64 { out.push((n >> 8) as u8); }
        if q[3] != 64 { out.push(n as u8); }
    }
    Ok(out)
}

/// Parse chunks for tests and validation. Returns (type, payload) in file order.
pub fn png_chunks(bytes: &[u8]) -> Result<Vec<([u8; 4], Vec<u8>)>, String> {
    if bytes.len() < 8 || &bytes[..8] != SIG { return Err("not a PNG".into()); }
    let mut pos = 8usize;
    let mut out = Vec::new();
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let end = pos.checked_add(12).and_then(|x| x.checked_add(len)).ok_or("PNG chunk length overflows")?;
        if end > bytes.len() { return Err("truncated PNG chunk".into()); }
        let typ: [u8; 4] = bytes[pos + 4..pos + 8].try_into().unwrap();
        out.push((typ, bytes[pos + 8..pos + 8 + len].to_vec()));
        pos = end;
        if &typ == b"IEND" { break; }
    }
    if !out.iter().any(|(t, _)| t == b"IEND") { return Err("PNG has no IEND".into()); }
    Ok(out)
}

/// Re-serialise a PNG with only the image chunks. The original CRCs are retained for those chunks;
/// ancillary chunks and anything after IEND are omitted rather than rewritten.
pub fn sanitize_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 8 || &bytes[..8] != SIG { return Err("the picture is not a PNG".into()); }
    let chunks = png_chunks(bytes)?;
    if chunks.first().map(|(t, _)| t) != Some(b"IHDR") { return Err("PNG does not start with IHDR".into()); }
    if !chunks.iter().any(|(t, _)| t == b"IDAT") { return Err("PNG has no image data".into()); }
    let mut pos = 8usize;
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(SIG);
    let mut written_iend = false;
    for (typ, payload) in chunks {
        if !matches!(&typ, b"IHDR" | b"IDAT" | b"IEND") {
            pos += 12 + payload.len();
            continue;
        }
        let len = payload.len() as u32;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&typ);
        out.extend_from_slice(&payload);
        // crc sits immediately after this payload in the input
        let crc_at = pos + 8 + payload.len();
        if crc_at + 4 > bytes.len() { return Err("truncated PNG crc".into()); }
        out.extend_from_slice(&bytes[crc_at..crc_at + 4]);
        pos += 12 + payload.len();
        if &typ == b"IEND" {
            written_iend = true;
            break;
        }
    }
    if !written_iend { return Err("PNG has no IEND".into()); }
    Ok(out)
}

/// Write the picture. `overwrite` is false in tests and true only after NSSavePanel itself has
/// obtained the user's overwrite confirmation.
pub fn write_png(path: &Path, bytes: &[u8], overwrite: bool) -> Result<(), String> {
    let mut o = OpenOptions::new();
    o.write(true);
    if overwrite { o.create(true).truncate(true); } else { o.create_new(true); }
    let mut f = o.open(path).map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { "a file with that name already exists".into() } else { format!("could not write the postcard: {e}") })?;
    f.write_all(bytes).map_err(|e| format!("could not write the postcard: {e}"))?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub mod macos {
    use super::write_png;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2::msg_send;
    use objc2_foundation::NSString;
    use std::ffi::{c_char, CStr};
    use std::path::Path;

    unsafe fn string_arg(s: &str) -> objc2::rc::Retained<NSString> {
        NSString::from_str(s)
    }

    /// Main thread only. Shows the ordinary macOS save panel; cancellation is Ok(None).
    pub fn save_panel(bytes: &[u8]) -> Result<Option<String>, String> {
        unsafe {
            let Some(cls) = AnyClass::get(c"NSSavePanel") else { return Err("NSSavePanel is unavailable".into()) };
            let panel: *mut AnyObject = msg_send![cls, savePanel];
            if panel.is_null() { return Err("NSSavePanel could not be created".into()) };
            let title = string_arg("Save a postcard");
            let name = string_arg("busyholm-postcard.png");
            let _: () = msg_send![&*panel, setTitle: &*title];
            let _: () = msg_send![&*panel, setNameFieldStringValue: &*name];
            let _: () = msg_send![&*panel, setCanCreateDirectories: Bool::YES];
            let response: isize = msg_send![&*panel, runModal];
            if response != 1 { return Ok(None) } // NSModalResponseOK
            let url: *mut AnyObject = msg_send![&*panel, URL];
            if url.is_null() { return Err("the save panel returned no file".into()) };
            let path_obj: *mut AnyObject = msg_send![&*url, path];
            if path_obj.is_null() { return Err("the save panel returned no path".into()) };
            let utf: *const c_char = msg_send![&*path_obj, UTF8String];
            if utf.is_null() { return Err("the save panel path is not text".into()) };
            let path = CStr::from_ptr(utf).to_string_lossy().into_owned();
            write_png(Path::new(&path), bytes, true)?;
            Ok(Some(path))
        }
    }

    /// Main thread only. Copies the already-sanitised bytes as public.png.
    pub fn copy_pasteboard(bytes: &[u8]) -> Result<(), String> {
        unsafe {
            let Some(data_cls) = AnyClass::get(c"NSData") else { return Err("NSData is unavailable".into()) };
            let data: *mut AnyObject = msg_send![data_cls, dataWithBytes: bytes.as_ptr() as *const std::ffi::c_void, length: bytes.len()];
            if data.is_null() { return Err("could not make picture data".into()) };
            let Some(pb_cls) = AnyClass::get(c"NSPasteboard") else { return Err("NSPasteboard is unavailable".into()) };
            let pb: *mut AnyObject = msg_send![pb_cls, generalPasteboard];
            if pb.is_null() { return Err("the pasteboard is unavailable".into()) };
            let ty = string_arg("public.png");
            let _: isize = msg_send![&*pb, clearContents];
            let ok: Bool = msg_send![&*pb, setData: &*data, forType: &*ty];
            if !ok.as_bool() { return Err("the pasteboard refused the picture".into()) };
            Ok(())
        }
    }

    #[cfg(test)]
    pub fn read_pasteboard() -> Option<Vec<u8>> {
        unsafe {
            let pb_cls = AnyClass::get(c"NSPasteboard")?;
            let pb: *mut AnyObject = msg_send![pb_cls, generalPasteboard];
            if pb.is_null() { return None };
            let ty = string_arg("public.png");
            let data: *mut AnyObject = msg_send![&*pb, dataForType: &*ty];
            if data.is_null() { return None };
            let len: usize = msg_send![&*data, length];
            let ptr: *const u8 = msg_send![&*data, bytes];
            if ptr.is_null() { return None };
            Some(std::slice::from_raw_parts(ptr, len).to_vec())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(typ: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(typ);
        out.extend_from_slice(data);
        out.extend_from_slice(&12345u32.to_be_bytes());
        out
    }

    fn png_with_metadata() -> Vec<u8> {
        let mut out = SIG.to_vec();
        out.extend(chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]));
        out.extend(chunk(b"tEXt", b"Author\0A Person"));
        out.extend(chunk(b"iTXt", b"XML:com.adobe.xmp\0<xmp/>"));
        out.extend(chunk(b"zTXt", b"Comment\0compressed"));
        out.extend(chunk(b"eXIf", b"location and camera data"));
        out.extend(chunk(b"tIME", &[7, 232, 1, 2, 3, 4, 5]));
        out.extend(chunk(b"IDAT", &[1, 2, 3]));
        out.extend(chunk(b"IDAT", &[4, 5, 6]));
        out.extend(chunk(b"IEND", &[]));
        out.extend(chunk(b"tEXt", b"trailing\0secret"));
        out
    }

    #[test]
    fn png_privacy_boundary_keeps_only_image_chunks() {
        let clean = sanitize_png(&png_with_metadata()).unwrap();
        let types: Vec<[u8; 4]> = png_chunks(&clean).unwrap().into_iter().map(|(t, _)| t).collect();
        assert_eq!(types, vec![*b"IHDR", *b"IDAT", *b"IDAT", *b"IEND"]);
        let s = String::from_utf8_lossy(&clean);
        for forbidden in ["A Person", "location", "XML", "trailing"] {
            assert!(!s.contains(forbidden), "forbidden metadata survived: {forbidden}");
        }
    }

    #[test]
    fn saved_file_has_no_metadata_and_refuses_overwrite() {
        let dir = std::env::temp_dir().join(format!("busyholm-postcard-test-{}-{}", std::process::id(), "save"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("busyholm-postcard.png");
        let clean = sanitize_png(&png_with_metadata()).unwrap();
        write_png(&path, &clean, false).unwrap();
        let written = std::fs::read(&path).unwrap();
        let types: Vec<[u8; 4]> = png_chunks(&written).unwrap().into_iter().map(|(t, _)| t).collect();
        assert!(types.iter().all(|t| matches!(t, b"IHDR" | b"IDAT" | b"IEND")));
        assert!(write_png(&path, &clean, false).is_err());
        write_png(&path, &clean, true).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copied_picture_payload_has_no_metadata() {
        let clean = sanitize_png(&png_with_metadata()).unwrap();
        let types: Vec<[u8; 4]> = png_chunks(&clean).unwrap().into_iter().map(|(t, _)| t).collect();
        assert!(types.iter().all(|t| matches!(t, b"IHDR" | b"IDAT" | b"IEND")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_pasteboard_round_trip_has_no_metadata() {
        let clean = sanitize_png(&png_with_metadata()).unwrap();
        macos::copy_pasteboard(&clean).unwrap();
        let copied = macos::read_pasteboard().unwrap();
        let types: Vec<[u8; 4]> = png_chunks(&copied).unwrap().into_iter().map(|(t, _)| t).collect();
        assert!(types.iter().all(|t| matches!(t, b"IHDR" | b"IDAT" | b"IEND")));
    }

    #[test]
    fn base64_round_trip() {
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(decode_base64("aGVsbG8=").unwrap().len(), 5);
        assert_eq!(decode_base64("aA==").unwrap(), b"h");
        assert_eq!(decode_base64("aGU=").unwrap(), b"he");
        assert!(decode_base64("!!!!").is_err());
        assert!(decode_base64("a").is_err());
    }
}
