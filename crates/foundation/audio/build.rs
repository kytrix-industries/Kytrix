use std::{env, fmt::Write as _, fs, io::Read as _, path::PathBuf};

struct PresetEntry {
    id: String,
    display_name: String,
    file_name: String,
}

fn split_words(stem: &str) -> Vec<String> {
    let bytes = stem.as_bytes();
    let mut words = Vec::new();
    let mut current = String::new();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'_' || b == b'-' || b == b' ' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        if !current.is_empty() {
            let prev = *current.as_bytes().last().unwrap();
            let next = bytes
                .get(i + 1)
                .copied()
                .filter(|&n| n != b'_' && n != b'-' && n != b' ');
            let split = ((prev.is_ascii_lowercase() || prev.is_ascii_digit())
                && b.is_ascii_uppercase())
                || (prev.is_ascii_uppercase()
                    && b.is_ascii_uppercase()
                    && next.is_some_and(|n| n.is_ascii_lowercase()));
            if split {
                words.push(std::mem::take(&mut current));
            }
        }
        current.push(b as char);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set"));
    let assets_dir = manifest_dir.join("assets");
    println!("cargo::rerun-if-changed=assets");

    let dir_entries = fs::read_dir(&assets_dir)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", assets_dir.display()));

    let mut entries = Vec::new();
    for dir_entry in dir_entries {
        let dir_entry = dir_entry.unwrap_or_else(|err| {
            panic!("failed to read entry in {}: {err}", assets_dir.display())
        });
        let Ok(file_type) = dir_entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let path = dir_entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("flac") {
            continue;
        }

        let file_name = dir_entry
            .file_name()
            .into_string()
            .unwrap_or_else(|_| panic!("non-UTF8 FLAC file name: {}", path.display()));
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_else(|| panic!("invalid FLAC file stem: {}", path.display()));
        assert!(
            !stem.is_empty()
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b' '),
            "invalid FLAC stem `{stem}` in {}",
            path.display()
        );

        let words = split_words(stem);
        assert!(
            !words.is_empty(),
            "FLAC stem `{stem}` produced no words in {}",
            path.display()
        );

        let id = words
            .iter()
            .map(|w| w.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join("_");
        let display_name = words
            .iter()
            .map(|w| {
                if w.len() >= 2 && w.bytes().all(|b| b.is_ascii_uppercase()) {
                    w.clone()
                } else {
                    let mut chars = w.chars();
                    let first = chars.next().unwrap().to_ascii_uppercase();
                    let mut formatted = String::with_capacity(w.len());
                    formatted.push(first);
                    for ch in chars {
                        formatted.push(ch.to_ascii_lowercase());
                    }
                    formatted
                }
            })
            .collect::<Vec<_>>()
            .join(" ");

        let mut file = fs::File::open(&path)
            .unwrap_or_else(|err| panic!("failed to open {}: {err}", path.display()));
        let mut header = [0u8; 42];
        let mut filled = 0usize;
        while filled < header.len() {
            let n = file
                .read(&mut header[filled..])
                .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
            if n == 0 {
                break;
            }
            filled += n;
        }
        assert!(
            filled >= 42,
            "FLAC asset {} is truncated (< 42 bytes)",
            path.display()
        );
        assert!(
            &header[0..4] == b"fLaC",
            "FLAC asset {} has invalid magic header",
            path.display()
        );
        assert!(
            (header[4] & 0x7F) == 0,
            "FLAC asset {} first metadata block is not STREAMINFO",
            path.display()
        );
        let block_len = u32::from_be_bytes([0, header[5], header[6], header[7]]);
        assert!(
            block_len == 34,
            "FLAC asset {} STREAMINFO length is {block_len}, expected 34",
            path.display()
        );

        entries.push(PresetEntry {
            id,
            display_name,
            file_name,
        });
    }

    assert!(
        !entries.is_empty(),
        "no .flac files found in {}",
        assets_dir.display()
    );
    assert!(
        entries.len() <= usize::from(u16::MAX),
        "too many .flac presets: {}",
        entries.len()
    );

    entries.sort_by(|a, b| a.id.cmp(&b.id));
    for pair in entries.windows(2) {
        assert!(
            pair[0].id != pair[1].id,
            "duplicate preset id `{}` from `{}` and `{}`",
            pair[0].id,
            pair[0].file_name,
            pair[1].file_name
        );
    }

    for entry in &entries {
        println!("cargo::rerun-if-changed=assets/{}", entry.file_name);
    }

    let mut code = String::with_capacity(entries.len() * 220);
    code.push_str("pub const BUILTIN_PRESETS: &[PresetMeta] = &[\n");
    for entry in &entries {
        let _ = writeln!(code, "    PresetMeta {{");
        let _ = writeln!(code, "        id: SoundPresetId::new(\"{}\"),", entry.id);
        let _ = writeln!(code, "        display_name: \"{}\",", entry.display_name);
        let _ = writeln!(
            code,
            "        flac_bytes: include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/assets/{}\")),",
            entry.file_name
        );
        let _ = writeln!(code, "    }},");
    }
    code.push_str("];\n\n");
    code.push_str("pub const DEFAULT_PRESET: SoundPresetId = BUILTIN_PRESETS[0].id;\n\n");
    code.push_str("pub const ALL_PRESET_IDS: &[SoundPresetId] = &[\n");
    for entry in &entries {
        let _ = writeln!(code, "    SoundPresetId::new(\"{}\"),", entry.id);
    }
    code.push_str("];\n");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR not set"));
    fs::write(out_dir.join("generated_presets.rs"), code)
        .expect("failed to write generated_presets.rs");
}
