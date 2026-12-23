/* fuzz/proto_frame.rs
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

#![no_main]

use std::io::Cursor;

use libfuzzer_sys::fuzz_target;
use timetrack_proto::socket::{Frame, MAX_FRAME_BYTES, read_frame, write_frame};

fn check_roundtrip(frame: &Frame) {
    let mut encoded = Vec::new();
    write_frame(&mut encoded, frame).expect("decoded frame serializes");
    assert!(
        encoded.len() >= 4,
        "write_frame emits a 4-byte length prefix"
    );
    let prefix = u32::from_be_bytes([encoded[0], encoded[1], encoded[2], encoded[3]]) as usize;
    assert_eq!(
        prefix,
        encoded.len() - 4,
        "length prefix must equal body length"
    );
    assert!(
        u32::try_from(prefix).is_ok_and(|len| len <= MAX_FRAME_BYTES),
        "encoded frame exceeds MAX_FRAME_BYTES",
    );

    let mut cursor = Cursor::new(encoded.as_slice());
    let again = read_frame(&mut cursor).expect("written frame must read back cleanly");
    assert_eq!(
        again.as_ref(),
        Some(frame),
        "frame must survive write/read round-trip",
    );
}

fuzz_target!(|data: &[u8]| {
    const MAX_INPUT_BYTES: usize = 1024 * 1024;
    if data.len() > MAX_INPUT_BYTES {
        return;
    }

    // 1. Raw stream framing (length prefix supplied by the fuzzer).
    let mut raw_cursor = Cursor::new(data);
    let raw = read_frame(&mut raw_cursor);
    if data.len() < 4 {
        // `read_exact` on the 4-byte prefix hits UnexpectedEof -> Ok(None).
        assert!(
            matches!(&raw, Ok(None)),
            "fewer than 4 bytes must read as clean EOF (Ok(None))",
        );
    } else {
        let declared = u64::from(u32::from_be_bytes([data[0], data[1], data[2], data[3]]));
        let available = (data.len() - 4) as u64;
        if declared > u64::from(MAX_FRAME_BYTES) || declared > available {
            // Cap overflow or truncated body fails -> Err (never Ok(None) or Ok(Some)).
            assert!(raw.is_err(), "oversized or truncated frame must return Err");
        } else {
            // Complete in-cap body: JSON decode gives Ok(Some) or Err, never EOF.
            assert!(
                !matches!(&raw, Ok(None)),
                "complete frame must decode or error, never report clean EOF",
            );
        }
    }
    if let Ok(Some(frame)) = raw {
        check_roundtrip(&frame);
    }

    // 2. Frame `data` as the JSON body with a valid length prefix so
    //    serde_json decoding is exercised without guessing the prefix.
    let body_len = u32::try_from(data.len()).expect("input is bounded well under u32::MAX");
    let mut framed = Vec::with_capacity(4 + data.len());
    framed.extend_from_slice(&body_len.to_be_bytes());
    framed.extend_from_slice(data);
    let mut body_cursor = Cursor::new(framed.as_slice());
    if let Ok(Some(frame)) = read_frame(&mut body_cursor) {
        check_roundtrip(&frame);
    }

    // 3. Oversized length prefix must be refused before allocating a body.
    let oversize = MAX_FRAME_BYTES.saturating_add(1).to_be_bytes();
    let mut oversize_input = oversize.to_vec();
    oversize_input.extend_from_slice(&data[..data.len().min(64)]);
    let mut oversize_cursor = Cursor::new(oversize_input.as_slice());
    assert!(
        read_frame(&mut oversize_cursor).is_err(),
        "frame length above MAX_FRAME_BYTES must be refused",
    );
});
