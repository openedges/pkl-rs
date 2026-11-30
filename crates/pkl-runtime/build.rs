use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::Path;

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn put_varint(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(((value & 0x7f) as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn compress_lz(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() / 2 + 16);
    out.extend_from_slice(
        &u32::try_from(input.len())
            .expect("lz input u32")
            .to_le_bytes(),
    );
    const HASH_BITS: usize = 15;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    let mut head = vec![u32::MAX; HASH_SIZE];
    let mut prev = vec![u32::MAX; input.len()];
    let hash3 = |i: usize| -> usize {
        let v =
            (u32::from(input[i]) << 16) | (u32::from(input[i + 1]) << 8) | u32::from(input[i + 2]);
        ((v.wrapping_mul(2_654_435_761)) >> (32 - HASH_BITS)) as usize
    };
    let mut lit_start = 0usize;
    let mut pos = 0usize;
    let flush_lits = |out: &mut Vec<u8>, mut s: usize, end: usize| {
        while s < end {
            let chunk = (end - s).min(128);
            out.push((chunk - 1) as u8);
            out.extend_from_slice(&input[s..s + chunk]);
            s += chunk;
        }
    };
    while pos < input.len() {
        let mut best_len = 0usize;
        let mut best_off = 0usize;
        if pos + 3 <= input.len() {
            let h = hash3(pos);
            let mut cand = head[h];
            let mut steps = 0usize;
            while cand != u32::MAX && steps < 96 {
                let c = cand as usize;
                let off = pos - c;
                if off > 16384 {
                    break;
                }
                if input[c] == input[pos]
                    && input[c + 1] == input[pos + 1]
                    && input[c + 2] == input[pos + 2]
                {
                    let max_len = (input.len() - pos).min(258);
                    let mut len = 3usize;
                    while len < max_len && input[c + len] == input[pos + len] {
                        len += 1;
                    }
                    // Prefer 2-byte short match when length ties and offset fits 4096.
                    if len > best_len || (len == best_len && off <= 4096 && best_off > 4096) {
                        best_len = len;
                        best_off = off;
                        if len == max_len {
                            break;
                        }
                    }
                }
                cand = prev[c];
                steps += 1;
            }
            prev[pos] = head[h];
            head[h] = pos as u32;
        }
        // Only emit 3-byte match if len >= 4 (or 2-byte match if len >= 3 && off <= 4096).
        let take_match = (best_len >= 3 && best_off <= 4096) || best_len >= 4;
        if take_match {
            flush_lits(&mut out, lit_start, pos);
            let off_enc = best_off - 1;
            if best_len <= 6 && best_off <= 4096 {
                let len_code = (best_len - 3) as u8;
                out.push(0x80 | (len_code << 4) | ((off_enc >> 8) as u8 & 0x0f));
                out.push((off_enc & 0xff) as u8);
            } else {
                out.push(0xc0 | ((off_enc >> 8) as u8 & 0x3f));
                out.push((off_enc & 0xff) as u8);
                out.push((best_len - 3) as u8);
            }
            let end = pos + best_len;
            pos += 1;
            while pos < end {
                if pos + 3 <= input.len() {
                    let h = hash3(pos);
                    prev[pos] = head[h];
                    head[h] = pos as u32;
                }
                pos += 1;
            }
            lit_start = pos;
        } else {
            pos += 1;
        }
    }
    flush_lits(&mut out, lit_start, input.len());
    out
}

fn decompress_lz(data: &[u8]) -> Vec<u8> {
    let expected = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
    let mut out = Vec::with_capacity(expected);
    let mut i = 4usize;
    while i < data.len() {
        let tag = data[i];
        i += 1;
        if tag < 128 {
            let n = usize::from(tag) + 1;
            out.extend_from_slice(&data[i..i + n]);
            i += n;
        } else if tag < 192 {
            let b1 = data[i];
            i += 1;
            let len = usize::from((tag >> 4) & 0x03) + 3;
            let off = ((usize::from(tag & 0x0f) << 8) | usize::from(b1)) + 1;
            let start = out.len() - off;
            for k in 0..len {
                let b = out[start + k];
                out.push(b);
            }
        } else {
            let b1 = data[i];
            let b2 = data[i + 1];
            i += 2;
            let off = ((usize::from(tag & 0x3f) << 8) | usize::from(b1)) + 1;
            let len = usize::from(b2) + 3;
            let start = out.len() - off;
            for k in 0..len {
                let b = out[start + k];
                out.push(b);
            }
        }
    }
    assert_eq!(out.len(), expected, "lz roundtrip length mismatch");
    out
}

fn pack_unicode_character_names(out_dir: &Path, is_wasm: bool) {
    println!("cargo:rerun-if-changed=src/java_regex/name-index.bin");
    println!("cargo:rerun-if-changed=src/java_regex/name-pool.bin");
    println!("cargo:rerun-if-changed=src/java_regex/named-codepoints.bin");

    let index = fs::read("src/java_regex/name-index.bin").expect("read name-index.bin");
    let pool = fs::read("src/java_regex/name-pool.bin").expect("read name-pool.bin");
    let codepoints =
        fs::read("src/java_regex/named-codepoints.bin").expect("read named-codepoints.bin");

    assert_eq!(index.len() % 12, 0, "name-index.bin record alignment");
    let count = index.len() / 12;
    let mut packed_names = Vec::with_capacity(400_000);
    put_varint(&mut packed_names, u32::try_from(count).expect("count u32"));
    let mut prev: &[u8] = b"";
    if is_wasm {
        // Columnar split on wasm32: pure ASCII name prefixes/suffixes first, then signed-zigzag
        // codepoint deltas second — dramatically improves LZ77 match length and density.
        let mut cps: Vec<u32> = Vec::with_capacity(count);
        for i in 0..count {
            let p = i * 12;
            let off = u32::from_be_bytes(index[p..p + 4].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(index[p + 4..p + 8].try_into().unwrap()) as usize;
            let cp = u32::from_be_bytes(index[p + 8..p + 12].try_into().unwrap());
            let name = &pool[off..off + len];
            let prefix = prev
                .iter()
                .zip(name.iter())
                .take(255)
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = &name[prefix..];
            packed_names.push(prefix as u8);
            put_varint(
                &mut packed_names,
                u32::try_from(suffix.len()).expect("suffix len u32"),
            );
            packed_names.extend_from_slice(suffix);
            cps.push(cp);
            prev = name;
        }
        let mut prev_cp = 0i64;
        for cp in cps {
            let delta = i64::from(cp) - prev_cp;
            let zz = ((delta << 1) ^ (delta >> 63)) as u32;
            put_varint(&mut packed_names, zz);
            prev_cp = i64::from(cp);
        }
        let compressed = compress_lz(&packed_names);
        assert_eq!(
            decompress_lz(&compressed),
            packed_names,
            "character_names_packed.bin lz roundtrip failed"
        );
        fs::write(out_dir.join("character_names_packed.bin"), &compressed)
            .expect("write compressed character_names_packed.bin");
    } else {
        for i in 0..count {
            let p = i * 12;
            let off = u32::from_be_bytes(index[p..p + 4].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(index[p + 4..p + 8].try_into().unwrap()) as usize;
            let cp = u32::from_be_bytes(index[p + 8..p + 12].try_into().unwrap());
            let name = &pool[off..off + len];
            let prefix = prev
                .iter()
                .zip(name.iter())
                .take(255)
                .take_while(|(a, b)| a == b)
                .count();
            let suffix = &name[prefix..];
            packed_names.push(prefix as u8);
            put_varint(
                &mut packed_names,
                u32::try_from(suffix.len()).expect("suffix len u32"),
            );
            packed_names.extend_from_slice(suffix);
            put_varint(&mut packed_names, cp);
            prev = name;
        }
        fs::write(out_dir.join("character_names_packed.bin"), &packed_names)
            .expect("write character_names_packed.bin");
    }

    assert_eq!(
        codepoints.len() % 4,
        0,
        "named-codepoints.bin record alignment"
    );
    let cp_count = codepoints.len() / 4;
    let mut values = Vec::with_capacity(cp_count);
    for &chunk in codepoints.as_chunks::<4>().0 {
        values.push(u32::from_be_bytes(chunk));
    }
    let mut runs: Vec<(u32, u32)> = Vec::new();
    let mut i = 0;
    while i < values.len() {
        let start = values[i];
        let mut j = i + 1;
        while j < values.len() && values[j] == values[j - 1] + 1 {
            j += 1;
        }
        runs.push((start, (j - i) as u32));
        i = j;
    }
    let mut packed_runs = Vec::with_capacity(runs.len() * 4);
    put_varint(
        &mut packed_runs,
        u32::try_from(runs.len()).expect("run count u32"),
    );
    let mut prev_end = 0u32;
    for (start, len) in runs {
        let gap = start
            .checked_sub(prev_end)
            .expect("named-codepoints.bin must be strictly increasing");
        put_varint(&mut packed_runs, gap);
        put_varint(&mut packed_runs, len);
        prev_end = start + len;
    }
    fs::write(out_dir.join("named_codepoints_rle.bin"), &packed_runs)
        .expect("write named_codepoints_rle.bin");
}

fn main() {
    println!("cargo:rerun-if-changed=src/stdlib/base.pkl");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ARCH");

    let out_dir = env::var("OUT_DIR").expect("OUT_DIR");
    let out_dir_path = Path::new(&out_dir);
    let is_wasm = env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32");
    pack_unicode_character_names(out_dir_path, is_wasm);
    let out_path = out_dir_path.join("base_pkl_index.rs");

    if is_wasm {
        let stdlib_out = out_dir_path.join("stdlib");
        fs::create_dir_all(&stdlib_out).expect("create OUT_DIR/stdlib");
        const STDLIB_FILES: &[&str] = &[
            "analyze.pkl",
            "base.pkl",
            "Benchmark.pkl",
            "Command.pkl",
            "DocPackageInfo.pkl",
            "DocsiteInfo.pkl",
            "EvaluatorSettings.pkl",
            "json.pkl",
            "jsonnet.pkl",
            "math.pkl",
            "net.pkl",
            "pklbinary.pkl",
            "platform.pkl",
            "Project.pkl",
            "protobuf.pkl",
            "ref.pkl",
            "reflect.pkl",
            "release.pkl",
            "semver.pkl",
            "settings.pkl",
            "shell.pkl",
            "syntax.pkl",
            "test.pkl",
            "xml.pkl",
            "yaml.pkl",
        ];
        for file in STDLIB_FILES {
            let src_path = format!("src/stdlib/{file}");
            println!("cargo:rerun-if-changed={src_path}");
            let raw = fs::read(&src_path).expect("read stdlib .pkl");
            let compressed = compress_lz(&raw);
            assert_eq!(
                decompress_lz(&compressed),
                raw,
                "stdlib/{file} lz roundtrip failed"
            );
            fs::write(stdlib_out.join(format!("{file}.lz")), &compressed)
                .expect("write compressed stdlib .pkl.lz");
        }
        let regex_out = out_dir_path.join("java_regex");
        fs::create_dir_all(&regex_out).expect("create OUT_DIR/java_regex");
        const REGEX_TABLES: &[&str] = &[
            "canon-ccc.bin",
            "canon-decomp.bin",
            "canon-comp.bin",
            "grapheme-runs.bin",
            "metadata-runs.bin",
            "case-deltas.bin",
            "character-dictionary.tsv",
            "property-aliases.tsv",
        ];
        for file in REGEX_TABLES {
            let src_path = format!("src/java_regex/{file}");
            println!("cargo:rerun-if-changed={src_path}");
            let raw = fs::read(&src_path).expect("read java_regex table");
            let compressed = compress_lz(&raw);
            assert_eq!(
                decompress_lz(&compressed),
                raw,
                "java_regex/{file} lz roundtrip failed"
            );
            fs::write(regex_out.join(format!("{file}.lz")), &compressed)
                .expect("write compressed java_regex table");
        }
        fs::write(
            &out_path,
            "// Empty on wasm32 to avoid static binary size growth.\n",
        )
        .expect("write empty base_pkl_index.rs");
        return;
    }

    let bytes = fs::read("src/stdlib/base.pkl").expect("read src/stdlib/base.pkl");
    assert!(
        bytes.len() <= u32::MAX as usize,
        "base.pkl exceeds u32 offset range"
    );

    let mut close_braces: Vec<u32> = Vec::new();
    for (i, win) in bytes.windows(2).enumerate() {
        if win == b"\n}" {
            close_braces.push(i as u32);
        }
    }

    let mut postings: BTreeMap<&[u8], Vec<u32>> = BTreeMap::new();
    let mut i = 0;
    while i < bytes.len() {
        if is_word_byte(bytes[i]) {
            let start = i;
            i += 1;
            while i < bytes.len() && is_word_byte(bytes[i]) {
                i += 1;
            }
            postings
                .entry(&bytes[start..i])
                .or_default()
                .push(start as u32);
        } else {
            i += 1;
        }
    }

    let mut flat_offsets: Vec<u32> = Vec::new();
    let mut word_entries: Vec<(u32, u16, u16, u16)> = Vec::with_capacity(postings.len());
    for (word, offs) in &postings {
        let post_start = u16::try_from(flat_offsets.len()).expect("postings start fits u16");
        let post_len = u16::try_from(offs.len()).expect("postings len fits u16");
        let word_len = u16::try_from(word.len()).expect("word len fits u16");
        let sample_off = offs[0];
        word_entries.push((sample_off, word_len, post_start, post_len));
        flat_offsets.extend_from_slice(offs);
    }

    let mut file = fs::File::create(&out_path).expect("create base_pkl_index.rs");
    writeln!(
        file,
        "pub(super) const BASE_CLOSE_BRACE_OFFSETS: &[u32] = &["
    )
    .unwrap();
    for chunk in close_braces.chunks(16) {
        write!(file, "    ").unwrap();
        for off in chunk {
            write!(file, "{off}, ").unwrap();
        }
        writeln!(file).unwrap();
    }
    writeln!(file, "];").unwrap();

    writeln!(
        file,
        "pub(super) const BASE_WORDS: &[(u32, u16, u16, u16)] = &["
    )
    .unwrap();
    for chunk in word_entries.chunks(6) {
        write!(file, "    ").unwrap();
        for (sample_off, word_len, post_start, post_len) in chunk {
            write!(
                file,
                "({sample_off}, {word_len}, {post_start}, {post_len}), "
            )
            .unwrap();
        }
        writeln!(file).unwrap();
    }
    writeln!(file, "];").unwrap();

    writeln!(file, "pub(super) const BASE_WORD_OFFSETS: &[u32] = &[").unwrap();
    for chunk in flat_offsets.chunks(16) {
        write!(file, "    ").unwrap();
        for off in chunk {
            write!(file, "{off}, ").unwrap();
        }
        writeln!(file).unwrap();
    }
    writeln!(file, "];").unwrap();
}
