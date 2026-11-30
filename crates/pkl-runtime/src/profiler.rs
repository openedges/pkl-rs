//! Wasm-pure Google `perftools.profiles.Profile` (pprof) protobuf + gzip encoder
//! matching Apple Pkl 0.33.0 `PProfOutput.java` and `profile.proto` (`#1823`).

use crate::packages::zip::{compute_crc32, deflate_raw};
use std::collections::HashMap;

/// A single sampled Pkl call-stack frame.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProfileFrame {
    pub name: String,
    pub filename: Option<String>,
    pub line: i64,
}

/// Collected CPU profile data ready to serialize into gzipped pprof format.
#[derive(Clone, Debug)]
pub struct CpuProfileData {
    pub start_time_nanos: i64,
    pub sample_period_ms: i64,
    pub thread_name: String,
    /// Aggregated `(leaf_first_stack, hit_count)` samples.
    pub samples: Vec<(Vec<ProfileFrame>, i64)>,
}

/// Encodes `data` into a standard `perftools.profiles.Profile` proto3 message.
pub fn encode_pprof_protobuf(data: &CpuProfileData) -> Vec<u8> {
    let mut string_table: Vec<String> = Vec::new();
    let mut string_indices: HashMap<String, i64> = HashMap::new();
    let mut intern = |s: &str| -> i64 {
        if let Some(&idx) = string_indices.get(s) {
            return idx;
        }
        let idx = string_table.len() as i64;
        let owned = s.to_string();
        string_table.push(owned.clone());
        string_indices.insert(owned, idx);
        idx
    };

    // `string_table[0]` must always be `""` per `profile.proto`.
    intern("");

    let samples_str = intern("samples");
    let count_str = intern("count");
    let wall_str = intern("wall");
    let millis_str = intern("milliseconds");

    let mut mapping_emitted = false;
    let mut mapping_filename_id: i64 = 0;

    let mut function_ids: HashMap<(String, Option<String>, i64), u64> = HashMap::new();
    let mut functions: Vec<(u64, i64, Option<i64>, i64)> = Vec::new();
    let mut location_ids: HashMap<(String, Option<String>, i64), u64> = HashMap::new();
    let mut locations: Vec<(u64, u64, i64)> = Vec::new();
    let mut encoded_samples: Vec<(Vec<u64>, i64)> = Vec::new();

    let mut thread_label_key: Option<i64> = None;
    let mut thread_label_val: Option<i64> = None;
    let mut tier_label_key: Option<i64> = None;
    let mut tier_label_val: Option<i64> = None;

    for (stack, hits) in &data.samples {
        if *hits <= 0 || stack.is_empty() {
            continue;
        }
        if thread_label_key.is_none() {
            thread_label_key = Some(intern("thread"));
            thread_label_val = Some(intern(&data.thread_name));
            tier_label_key = Some(intern("tier"));
            tier_label_val = Some(intern("interpreted"));
        }
        if !mapping_emitted {
            mapping_emitted = true;
            mapping_filename_id = intern("pkl");
        }

        let mut loc_ids = Vec::with_capacity(stack.len());
        for frame in stack {
            let label = format!("{} (interpreted)", frame.name);
            let key = (label.clone(), frame.filename.clone(), frame.line);
            let loc_id = if let Some(&existing) = location_ids.get(&key) {
                existing
            } else {
                let func_id = if let Some(&existing_fn) = function_ids.get(&key) {
                    existing_fn
                } else {
                    let id = (function_ids.len() as u64) + 1;
                    let name_id = intern(&label);
                    let file_id = frame.filename.as_deref().map(&mut intern);
                    function_ids.insert(key.clone(), id);
                    functions.push((id, name_id, file_id, frame.line));
                    id
                };
                let id = (location_ids.len() as u64) + 1;
                location_ids.insert(key, id);
                locations.push((id, func_id, frame.line));
                id
            };
            loc_ids.push(loc_id);
        }
        encoded_samples.push((loc_ids, *hits));
    }

    let mut out = Vec::with_capacity(512);

    // field 1: repeated ValueType sample_type
    {
        let mut vt = Vec::new();
        encode_int64(&mut vt, 1, samples_str);
        encode_int64(&mut vt, 2, count_str);
        encode_bytes(&mut out, 1, &vt);
    }

    // field 2: repeated Sample sample
    if let (Some(tk), Some(tv), Some(rk), Some(rv)) = (
        thread_label_key,
        thread_label_val,
        tier_label_key,
        tier_label_val,
    ) {
        let mut thread_label_bytes = Vec::new();
        encode_int64(&mut thread_label_bytes, 1, tk);
        encode_int64(&mut thread_label_bytes, 2, tv);

        let mut tier_label_bytes = Vec::new();
        encode_int64(&mut tier_label_bytes, 1, rk);
        encode_int64(&mut tier_label_bytes, 2, rv);

        for (loc_ids, hits) in &encoded_samples {
            let mut sample = Vec::new();
            encode_packed_uint64(&mut sample, 1, loc_ids);
            encode_packed_int64(&mut sample, 2, &[*hits]);
            encode_bytes(&mut sample, 3, &thread_label_bytes);
            encode_bytes(&mut sample, 3, &tier_label_bytes);
            encode_bytes(&mut out, 2, &sample);
        }
    }

    // field 3: repeated Mapping mapping
    if mapping_emitted {
        let mut m = Vec::new();
        encode_uint64(&mut m, 1, 1);
        encode_int64(&mut m, 5, mapping_filename_id);
        encode_bool(&mut m, 7, true);
        encode_bool(&mut m, 8, true);
        encode_bool(&mut m, 9, true);
        encode_bytes(&mut out, 3, &m);
    }

    // field 4: repeated Location location
    for &(loc_id, func_id, line_num) in &locations {
        let mut line_msg = Vec::new();
        encode_uint64(&mut line_msg, 1, func_id);
        if line_num > 0 {
            encode_int64(&mut line_msg, 2, line_num);
        }
        let mut loc = Vec::new();
        encode_uint64(&mut loc, 1, loc_id);
        encode_uint64(&mut loc, 2, 1); // mapping_id = 1
        encode_bytes(&mut loc, 4, &line_msg);
        encode_bytes(&mut out, 4, &loc);
    }

    // field 5: repeated Function function
    for &(func_id, name_id, file_id, start_line) in &functions {
        let mut f = Vec::new();
        encode_uint64(&mut f, 1, func_id);
        encode_int64(&mut f, 2, name_id);
        encode_int64(&mut f, 3, name_id);
        if let Some(fid) = file_id {
            encode_int64(&mut f, 4, fid);
        }
        if start_line > 0 {
            encode_int64(&mut f, 5, start_line);
        }
        encode_bytes(&mut out, 5, &f);
    }

    // field 6: repeated string string_table
    for s in &string_table {
        encode_bytes(&mut out, 6, s.as_bytes());
    }

    // field 9: int64 time_nanos
    if data.start_time_nanos != 0 {
        encode_int64(&mut out, 9, data.start_time_nanos);
    }

    // field 11: ValueType period_type
    {
        let mut vt = Vec::new();
        encode_int64(&mut vt, 1, wall_str);
        encode_int64(&mut vt, 2, millis_str);
        encode_bytes(&mut out, 11, &vt);
    }

    // field 12: int64 period
    if data.sample_period_ms != 0 {
        encode_int64(&mut out, 12, data.sample_period_ms);
    }

    out
}

/// Wraps `input` in a standard RFC 1952 gzip stream using `pkl-runtime`'s pure-Rust DEFLATE.
pub fn gzip_compress(input: &[u8]) -> Vec<u8> {
    let deflated = deflate_raw(input);
    let crc = compute_crc32(input);
    let isize = input.len() as u32;
    let mut out = Vec::with_capacity(10 + deflated.len() + 8);
    // RFC 1952 header: ID1=0x1f, ID2=0x8b, CM=8 (DEFLATE), FLG=0, MTIME=0, XFL=0, OS=255 (unknown)
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff]);
    out.extend_from_slice(&deflated);
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&isize.to_le_bytes());
    out
}

/// Encodes `data` as a gzip-compressed pprof profile (`.pb.gz`).
pub fn encode_pprof_gzip(data: &CpuProfileData) -> Vec<u8> {
    let proto = encode_pprof_protobuf(data);
    gzip_compress(&proto)
}

fn encode_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let mut byte = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if val == 0 {
            break;
        }
    }
}

fn encode_tag(out: &mut Vec<u8>, field: u32, wire_type: u8) {
    encode_varint(out, ((field as u64) << 3) | (wire_type as u64));
}

fn encode_uint64(out: &mut Vec<u8>, field: u32, val: u64) {
    if val != 0 {
        encode_tag(out, field, 0);
        encode_varint(out, val);
    }
}

fn encode_int64(out: &mut Vec<u8>, field: u32, val: i64) {
    if val != 0 {
        encode_tag(out, field, 0);
        encode_varint(out, val as u64);
    }
}

fn encode_bool(out: &mut Vec<u8>, field: u32, val: bool) {
    if val {
        encode_tag(out, field, 0);
        out.push(1);
    }
}

fn encode_bytes(out: &mut Vec<u8>, field: u32, bytes: &[u8]) {
    encode_tag(out, field, 2);
    encode_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn encode_packed_uint64(out: &mut Vec<u8>, field: u32, vals: &[u64]) {
    if vals.is_empty() {
        return;
    }
    let mut buf = Vec::with_capacity(vals.len() * 2);
    for &v in vals {
        encode_varint(&mut buf, v);
    }
    encode_bytes(out, field, &buf);
}

fn encode_packed_int64(out: &mut Vec<u8>, field: u32, vals: &[i64]) {
    if vals.is_empty() {
        return;
    }
    let mut buf = Vec::with_capacity(vals.len() * 2);
    for &v in vals {
        encode_varint(&mut buf, v as u64);
    }
    encode_bytes(out, field, &buf);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_varint(bytes: &[u8], pos: &mut usize) -> u64 {
        let mut shift = 0u32;
        let mut acc = 0u64;
        loop {
            let b = bytes[*pos];
            *pos += 1;
            acc |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                return acc;
            }
            shift += 7;
        }
    }

    #[test]
    fn encodes_valid_pprof_proto_and_gzip() {
        let data = CpuProfileData {
            start_time_nanos: 1_700_000_000_000_000_000,
            sample_period_ms: 10,
            thread_name: "main".to_string(),
            samples: vec![(
                vec![
                    ProfileFrame {
                        name: "fib".to_string(),
                        filename: Some("/tmp/fib.pkl".to_string()),
                        line: 1,
                    },
                    ProfileFrame {
                        name: "x".to_string(),
                        filename: Some("/tmp/fib.pkl".to_string()),
                        line: 2,
                    },
                ],
                5,
            )],
        };
        let proto = encode_pprof_protobuf(&data);
        let mut pos = 0usize;
        let mut strings = Vec::new();
        let mut sample_types = 0usize;
        let mut samples = 0usize;
        let mut functions = 0usize;
        let mut locations = 0usize;
        let mut mappings = 0usize;
        while pos < proto.len() {
            let tag = decode_varint(&proto, &mut pos);
            let field = tag >> 3;
            let wire = tag & 7;
            match wire {
                0 => {
                    let _ = decode_varint(&proto, &mut pos);
                }
                2 => {
                    let len = decode_varint(&proto, &mut pos) as usize;
                    let slice = &proto[pos..pos + len];
                    pos += len;
                    match field {
                        1 => sample_types += 1,
                        2 => samples += 1,
                        3 => mappings += 1,
                        4 => locations += 1,
                        5 => functions += 1,
                        6 => strings.push(std::str::from_utf8(slice).unwrap().to_string()),
                        _ => {}
                    }
                }
                _ => panic!("unexpected wire type {wire}"),
            }
        }
        assert_eq!(strings.first().map(String::as_str), Some(""));
        assert!(strings.iter().any(|s| s.contains("fib")));
        assert_eq!(sample_types, 1);
        assert_eq!(samples, 1);
        assert_eq!(mappings, 1);
        assert_eq!(locations, 2);
        assert_eq!(functions, 2);

        let gz = encode_pprof_gzip(&data);
        assert_eq!(&gz[..3], &[0x1f, 0x8b, 0x08]);
        let crc_trailer = u32::from_le_bytes(gz[gz.len() - 8..gz.len() - 4].try_into().unwrap());
        let len_trailer = u32::from_le_bytes(gz[gz.len() - 4..].try_into().unwrap());
        assert_eq!(crc_trailer, compute_crc32(&proto));
        assert_eq!(len_trailer, proto.len() as u32);
    }
}
