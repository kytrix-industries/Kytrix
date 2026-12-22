use std::{collections::BTreeSet, ffi::OsStr, fs, path::Path};

use tempfile::TempDir;

use crate::spv::{
    SHADER_SPECS, SPIRV_MAGIC, ShaderStage, SpvError, find_tool_in_paths, first_diff_offset,
    inspect_spv_metadata, parse_spv_words, shader_dir, verify_spv_parity,
};

fn build_spv_bytes(generator: u32, entry_points: &[(u32, &str)]) -> Vec<u8> {
    let mut words = vec![SPIRV_MAGIC, 0x0001_0300, generator, 16, 0];
    for &(exec_model, name) in entry_points {
        let mut name_bytes = name.as_bytes().to_vec();
        name_bytes.push(0);
        while name_bytes.len() % 4 != 0 {
            name_bytes.push(0);
        }
        let name_words = name_bytes.len() / 4;
        let word_count = 3 + name_words;
        words.push(((word_count as u32) << 16) | 15);
        words.push(exec_model);
        words.push(1);
        for chunk in name_bytes.as_chunks::<4>().0 {
            words.push(u32::from_le_bytes(*chunk));
        }
    }
    let mut out = Vec::with_capacity(words.len() * 4);
    for w in words {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out
}

#[test]
fn shader_specs_cover_all_15_vulkan_stages_uniquely() {
    assert_eq!(SHADER_SPECS.len(), 15);

    let mut glsl_files = BTreeSet::new();
    let mut spv_files = BTreeSet::new();
    for spec in SHADER_SPECS {
        assert!(spec.spv_file.ends_with(".spv"));
        match spec.stage {
            ShaderStage::Vertex => {
                assert!(spec.glsl_file.ends_with(".vert"));
                assert_eq!(spec.stage.glslang_stage(), "vert");
                assert_eq!(spec.stage.execution_model(), 0);
                assert!(spec.spv_file.starts_with("vs_"));
            }
            ShaderStage::Fragment => {
                assert!(spec.glsl_file.ends_with(".frag"));
                assert_eq!(spec.stage.glslang_stage(), "frag");
                assert_eq!(spec.stage.execution_model(), 4);
                assert!(spec.spv_file.starts_with("fs_"));
            }
        }
        assert!(glsl_files.insert(spec.glsl_file));
        assert!(spv_files.insert(spec.spv_file));
    }

    assert!(!glsl_files.contains("ambient.vert"));
    assert!(!glsl_files.contains("ambient.frag"));
    assert!(!spv_files.contains("vs_ambient.spv"));
    assert!(!spv_files.contains("fs_ambient.spv"));
    assert!(glsl_files.contains("brand_loader.vert"));
    assert!(glsl_files.contains("brand_loader.frag"));
    assert!(spv_files.contains("vs_brand_loader.spv"));
    assert!(spv_files.contains("fs_brand_loader.spv"));

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().expect("workspace root");
    let dir = shader_dir(root);
    assert!(dir.join("common.glsl").is_file(), "missing common.glsl");
    for spec in SHADER_SPECS {
        assert!(
            dir.join(spec.glsl_file).is_file(),
            "missing {}",
            spec.glsl_file
        );
        let spv_path = dir.join(spec.spv_file);
        assert!(spv_path.is_file(), "missing {}", spec.spv_file);
        let bytes = fs::read(&spv_path).expect("read committed spv");
        let meta = inspect_spv_metadata(&bytes).expect("valid committed spv header");
        assert!(
            meta.entry_points
                .contains(&(spec.stage.execution_model(), "main".to_owned())),
            "committed {} missing main entry point",
            spec.spv_file
        );
    }
}

#[test]
fn find_tool_in_paths_and_first_diff_offset_behave_deterministically() {
    let dir = TempDir::new().expect("tempdir");
    let empty_bin = dir.path().join("empty");
    let tool_bin = dir.path().join("tools");
    fs::create_dir_all(&empty_bin).expect("mkdir empty");
    fs::create_dir_all(&tool_bin).expect("mkdir tools");

    let exe_name = format!("glslangValidator{}", std::env::consts::EXE_SUFFIX);
    let tool_path = tool_bin.join(&exe_name);
    fs::write(&tool_path, b"bin").expect("write mock tool");

    let joined =
        std::env::join_paths([empty_bin.as_os_str(), tool_bin.as_os_str()]).expect("paths");
    assert_eq!(
        find_tool_in_paths(Some(joined.as_os_str()), "glslangValidator")
            .expect("find glslangValidator"),
        tool_path
    );
    assert!(matches!(
        find_tool_in_paths(Some(OsStr::new("")), "spirv-val"),
        Err(SpvError::ToolNotFound { tool: "spirv-val" })
    ));
    assert!(matches!(
        find_tool_in_paths(None, "glslangValidator"),
        Err(SpvError::ToolNotFound {
            tool: "glslangValidator"
        })
    ));

    assert_eq!(first_diff_offset(b"", b""), None);
    assert_eq!(first_diff_offset(b"abcd", b"abcd"), None);
    assert_eq!(first_diff_offset(b"abcd", b"abxd"), Some(2));
    assert_eq!(first_diff_offset(b"abc", b"abcd"), Some(3));
}

#[test]
fn parse_inspect_and_verify_spv_parity_validate_headers_entry_points_and_generators() {
    assert!(parse_spv_words(&[0u8; 16]).is_err());
    assert!(parse_spv_words(&[0u8; 21]).is_err());
    assert!(parse_spv_words(&[0u8; 20]).is_err());

    let mut bad_inst = build_spv_bytes(0x0008_000b, &[]);
    bad_inst.extend_from_slice(&0u32.to_le_bytes());
    assert!(inspect_spv_metadata(&bad_inst).is_err());

    let mut trunc_entry = build_spv_bytes(0x0008_000b, &[]);
    trunc_entry.extend_from_slice(&((2u32 << 16) | 15).to_le_bytes());
    trunc_entry.extend_from_slice(&0u32.to_le_bytes());
    assert!(inspect_spv_metadata(&trunc_entry).is_err());

    let mut unterminated = build_spv_bytes(0x0008_000b, &[]);
    unterminated.extend_from_slice(&((4u32 << 16) | 15).to_le_bytes());
    unterminated.extend_from_slice(&0u32.to_le_bytes());
    unterminated.extend_from_slice(&1u32.to_le_bytes());
    unterminated.extend_from_slice(b"main");
    assert!(inspect_spv_metadata(&unterminated).is_err());

    let spec = SHADER_SPECS[0];
    let spv_a = build_spv_bytes(0x0008_000b, &[(0, "main")]);
    assert_eq!(
        verify_spv_parity(&spec, &spv_a, &spv_a).expect("identical parity"),
        None
    );

    let mut spv_diff_gen = build_spv_bytes(0x0008_000c, &[(0, "main")]);
    spv_diff_gen.extend_from_slice(&(1u32 << 16).to_le_bytes());
    assert_eq!(
        verify_spv_parity(&spec, &spv_diff_gen, &spv_a).expect("cross-generator entry parity"),
        None
    );

    let mut spv_same_gen_diff_body = spv_a.clone();
    spv_same_gen_diff_body.extend_from_slice(&(1u32 << 16).to_le_bytes());
    let byte_mismatch = verify_spv_parity(&spec, &spv_same_gen_diff_body, &spv_a)
        .expect("parity check")
        .expect("same generator byte diff");
    assert!(byte_mismatch.contains("matching generator"));

    let spv_wrong_stage = build_spv_bytes(0x0008_000b, &[(4, "main")]);
    let missing_committed = verify_spv_parity(&spec, &spv_a, &spv_wrong_stage)
        .expect("parity check")
        .expect("missing committed entry");
    assert!(missing_committed.contains("committed binary missing expected entry point"));

    let missing_compiled = verify_spv_parity(&spec, &spv_wrong_stage, &spv_a)
        .expect("parity check")
        .expect("missing compiled entry");
    assert!(missing_compiled.contains("compiled binary missing expected entry point"));

    let spv_extra_entry = build_spv_bytes(0x0008_000b, &[(0, "main"), (0, "alt")]);
    let extra_mismatch = verify_spv_parity(&spec, &spv_extra_entry, &spv_a)
        .expect("parity check")
        .expect("entry point mismatch");
    assert!(extra_mismatch.contains("entry point mismatch"));

    let err_msg = SpvError::Mismatch {
        count: 1,
        detail: "  vs_quad.spv".to_owned(),
    }
    .to_string();
    assert!(err_msg.contains("1 shader"));
    assert!(err_msg.contains("vs_quad.spv"));
}
