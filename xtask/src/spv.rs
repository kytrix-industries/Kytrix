use std::{
    ffi::OsStr,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use thiserror::Error;

pub const SPIRV_MAGIC: u32 = 0x0723_0203;
const OP_ENTRY_POINT: u16 = 15;
const EXEC_MODEL_VERTEX: u32 = 0;
const EXEC_MODEL_FRAGMENT: u32 = 4;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShaderStage {
    Vertex,
    Fragment,
}

impl ShaderStage {
    pub const fn glslang_stage(self) -> &'static str {
        match self {
            Self::Vertex => "vert",
            Self::Fragment => "frag",
        }
    }

    pub const fn execution_model(self) -> u32 {
        match self {
            Self::Vertex => EXEC_MODEL_VERTEX,
            Self::Fragment => EXEC_MODEL_FRAGMENT,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderSpec {
    pub glsl_file: &'static str,
    pub stage: ShaderStage,
    pub spv_file: &'static str,
}

impl ShaderSpec {
    pub const fn new(glsl_file: &'static str, stage: ShaderStage, spv_file: &'static str) -> Self {
        Self {
            glsl_file,
            stage,
            spv_file,
        }
    }
}

pub const SHADER_SPECS: [ShaderSpec; 17] = [
    ShaderSpec::new("quad.vert", ShaderStage::Vertex, "vs_quad.spv"),
    ShaderSpec::new("quad.frag", ShaderStage::Fragment, "fs_quad.spv"),
    ShaderSpec::new("tex.vert", ShaderStage::Vertex, "vs_tex.spv"),
    ShaderSpec::new("tex.frag", ShaderStage::Fragment, "fs_tex.spv"),
    ShaderSpec::new("chart.vert", ShaderStage::Vertex, "vs_chart.spv"),
    ShaderSpec::new("chart.frag", ShaderStage::Fragment, "fs_chart.spv"),
    ShaderSpec::new("chart_glow.vert", ShaderStage::Vertex, "vs_chart_glow.spv"),
    ShaderSpec::new(
        "chart_glow.frag",
        ShaderStage::Fragment,
        "fs_chart_glow.spv",
    ),
    ShaderSpec::new("backdrop.vert", ShaderStage::Vertex, "vs_fullscreen.spv"),
    ShaderSpec::new("layer.frag", ShaderStage::Fragment, "fs_layer.spv"),
    ShaderSpec::new(
        "kawase_down.frag",
        ShaderStage::Fragment,
        "fs_kawase_down.spv",
    ),
    ShaderSpec::new(
        "backdrop_composite.vert",
        ShaderStage::Vertex,
        "vs_backdrop_composite.spv",
    ),
    ShaderSpec::new(
        "backdrop_composite.frag",
        ShaderStage::Fragment,
        "fs_backdrop_composite.spv",
    ),
    ShaderSpec::new("ambient.vert", ShaderStage::Vertex, "vs_ambient.spv"),
    ShaderSpec::new("ambient.frag", ShaderStage::Fragment, "fs_ambient.spv"),
    ShaderSpec::new(
        "brand_loader.vert",
        ShaderStage::Vertex,
        "vs_brand_loader.spv",
    ),
    ShaderSpec::new(
        "brand_loader.frag",
        ShaderStage::Fragment,
        "fs_brand_loader.spv",
    ),
];

#[derive(Debug, Error)]
pub enum SpvError {
    #[error("could not locate `{tool}` on PATH")]
    ToolNotFound { tool: &'static str },
    #[error("failed to execute `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("glslangValidator failed for `{glsl}` ({stage}) with status {status}:\n{stderr}")]
    CompileFailed {
        glsl: String,
        stage: String,
        status: String,
        stderr: String,
    },
    #[error(
        "spirv-val failed for {kind} `{spv}` (--target-env vulkan1.3) with status {status}:\n{stderr}"
    )]
    ValidationFailed {
        spv: String,
        kind: &'static str,
        status: String,
        stderr: String,
    },
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("invalid SPIR-V binary `{spv}`: {detail}")]
    InvalidBinary { spv: String, detail: String },
    #[error("spir-v consistency check failed for {count} shader(s):\n{detail}")]
    Mismatch { count: usize, detail: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SpvMetadata {
    pub generator: u32,
    pub entry_points: Vec<(u32, String)>,
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self, SpvError> {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
        fs::create_dir_all(&path).map_err(|source| SpvError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn shader_dir(root: &Path) -> PathBuf {
    root.join("crates/platform/desktop_render/src/linux/shaders")
}

pub fn locate_glslang_validator() -> Result<PathBuf, SpvError> {
    let path_env = std::env::var_os("PATH");
    find_tool_in_paths(path_env.as_deref(), "glslangValidator")
}

pub fn locate_spirv_val() -> Result<PathBuf, SpvError> {
    let path_env = std::env::var_os("PATH");
    find_tool_in_paths(path_env.as_deref(), "spirv-val")
}

pub(crate) fn find_tool_in_paths(
    path_env: Option<&OsStr>,
    tool: &'static str,
) -> Result<PathBuf, SpvError> {
    if let Some(raw_path) = path_env {
        let exe_suffix = std::env::consts::EXE_SUFFIX;
        for dir in std::env::split_paths(raw_path) {
            let candidate = dir.join(tool);
            if candidate.is_file() {
                return Ok(candidate);
            }
            if !exe_suffix.is_empty() && !tool.ends_with(exe_suffix) {
                let with_exe = dir.join(format!("{tool}{exe_suffix}"));
                if with_exe.is_file() {
                    return Ok(with_exe);
                }
            }
        }
    }

    Err(SpvError::ToolNotFound { tool })
}

pub(crate) fn first_diff_offset(a: &[u8], b: &[u8]) -> Option<usize> {
    a.iter()
        .zip(b.iter())
        .position(|(x, y)| x != y)
        .or_else(|| (a.len() != b.len()).then_some(a.len().min(b.len())))
}

pub(crate) fn parse_spv_words(bytes: &[u8]) -> Result<Vec<u32>, String> {
    if bytes.len() < 20 || !bytes.len().is_multiple_of(4) {
        return Err(format!(
            "invalid byte length {} (must be >= 20 and divisible by 4)",
            bytes.len()
        ));
    }

    let mut words = Vec::with_capacity(bytes.len() / 4);
    for &chunk in bytes.as_chunks::<4>().0 {
        words.push(u32::from_le_bytes(chunk));
    }

    if words[0] != SPIRV_MAGIC {
        return Err(format!(
            "invalid SPIR-V magic 0x{:08x} (expected 0x{:08x})",
            words[0], SPIRV_MAGIC
        ));
    }

    Ok(words)
}

pub(crate) fn inspect_spv_metadata(bytes: &[u8]) -> Result<SpvMetadata, String> {
    let words = parse_spv_words(bytes)?;
    let generator = words[2];
    let mut entry_points = Vec::new();
    let mut idx = 5usize;

    while idx < words.len() {
        let word = words[idx];
        let word_count = (word >> 16) as usize;
        let opcode = (word & 0xFFFF) as u16;
        if word_count == 0 || idx + word_count > words.len() {
            return Err(format!(
                "invalid SPIR-V instruction at word {idx}: word_count={word_count}, total={}",
                words.len()
            ));
        }

        if opcode == OP_ENTRY_POINT {
            if word_count < 4 {
                return Err(format!(
                    "truncated OpEntryPoint instruction at word {idx}: word_count={word_count}"
                ));
            }
            let exec_model = words[idx + 1];
            let name = decode_spv_string(&words[idx + 3..idx + word_count])?;
            entry_points.push((exec_model, name));
        }

        idx += word_count;
    }

    Ok(SpvMetadata {
        generator,
        entry_points,
    })
}

fn decode_spv_string(words: &[u32]) -> Result<String, String> {
    let mut raw = Vec::with_capacity(words.len() * 4);
    let mut found_nul = false;
    for word in words {
        for byte in word.to_le_bytes() {
            if byte == 0 {
                found_nul = true;
                break;
            }
            raw.push(byte);
        }
        if found_nul {
            break;
        }
    }
    if !found_nul {
        return Err("unterminated SPIR-V OpEntryPoint name string".to_owned());
    }
    String::from_utf8(raw).map_err(|err| format!("invalid UTF-8 in OpEntryPoint name: {err}"))
}

pub(crate) fn verify_spv_parity(
    spec: &ShaderSpec,
    compiled: &[u8],
    committed: &[u8],
) -> Result<Option<String>, String> {
    let compiled_meta = inspect_spv_metadata(compiled)?;
    let committed_meta = inspect_spv_metadata(committed)?;
    let expected_entry = (spec.stage.execution_model(), "main".to_owned());

    if !committed_meta.entry_points.contains(&expected_entry) {
        return Ok(Some(format!(
            "  {} ({}): committed binary missing expected entry point (exec_model={}, name=main), found {:?}",
            spec.spv_file, spec.glsl_file, expected_entry.0, committed_meta.entry_points
        )));
    }
    if !compiled_meta.entry_points.contains(&expected_entry) {
        return Ok(Some(format!(
            "  {} ({}): compiled binary missing expected entry point (exec_model={}, name=main), found {:?}",
            spec.spv_file, spec.glsl_file, expected_entry.0, compiled_meta.entry_points
        )));
    }
    if compiled_meta.entry_points != committed_meta.entry_points {
        return Ok(Some(format!(
            "  {} ({}): entry point mismatch: compiled={:?}, committed={:?}",
            spec.spv_file, spec.glsl_file, compiled_meta.entry_points, committed_meta.entry_points
        )));
    }

    if compiled_meta.generator == committed_meta.generator
        && let Some(offset) = first_diff_offset(compiled, committed)
    {
        return Ok(Some(format!(
            "  {} ({} / {}): matching generator 0x{:08x}, compiled={} bytes, committed={} bytes, first_diff_offset={}",
            spec.spv_file,
            spec.glsl_file,
            spec.stage.glslang_stage(),
            compiled_meta.generator,
            compiled.len(),
            committed.len(),
            offset
        )));
    }

    Ok(None)
}

fn run_spirv_val(
    spirv_val: &Path,
    spv_path: &Path,
    spv_name: &str,
    kind: &'static str,
) -> Result<(), SpvError> {
    let out = Command::new(spirv_val)
        .args(["--target-env", "vulkan1.3"])
        .arg(spv_path)
        .output()
        .map_err(|source| SpvError::Spawn {
            program: spirv_val.display().to_string(),
            source,
        })?;

    if !out.status.success() {
        let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
        combined.push_str(&String::from_utf8_lossy(&out.stderr));
        return Err(SpvError::ValidationFailed {
            spv: spv_name.to_owned(),
            kind,
            status: out.status.to_string(),
            stderr: combined,
        });
    }

    Ok(())
}

pub fn run(root: &Path) -> Result<usize, SpvError> {
    let glslang = locate_glslang_validator()?;
    let spirv_val = locate_spirv_val()?;
    let dir = shader_dir(root);
    let temp = TempDirGuard::create("kytrix-verify-spv")?;
    let include_arg = format!("-I{}", dir.display());

    let mut mismatches = 0usize;
    let mut detail = String::new();

    for spec in SHADER_SPECS {
        let glsl_path = dir.join(spec.glsl_file);
        let committed_path = dir.join(spec.spv_file);
        let compiled_path = temp.path.join(spec.spv_file);

        run_spirv_val(&spirv_val, &committed_path, spec.spv_file, "committed")?;

        let out = Command::new(&glslang)
            .args(["-V", "-S", spec.stage.glslang_stage(), &include_arg, "-o"])
            .arg(&compiled_path)
            .arg(&glsl_path)
            .output()
            .map_err(|source| SpvError::Spawn {
                program: glslang.display().to_string(),
                source,
            })?;

        if !out.status.success() {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            combined.push_str(&String::from_utf8_lossy(&out.stderr));
            return Err(SpvError::CompileFailed {
                glsl: spec.glsl_file.to_owned(),
                stage: spec.stage.glslang_stage().to_owned(),
                status: out.status.to_string(),
                stderr: combined,
            });
        }

        run_spirv_val(&spirv_val, &compiled_path, spec.spv_file, "compiled")?;

        let compiled = fs::read(&compiled_path).map_err(|source| SpvError::Io {
            path: compiled_path.clone(),
            source,
        })?;
        let committed = fs::read(&committed_path).map_err(|source| SpvError::Io {
            path: committed_path.clone(),
            source,
        })?;

        match verify_spv_parity(&spec, &compiled, &committed) {
            Ok(Some(msg)) => {
                mismatches += 1;
                let _ = writeln!(detail, "{msg}");
            }
            Ok(None) => {}
            Err(err) => {
                return Err(SpvError::InvalidBinary {
                    spv: spec.spv_file.to_owned(),
                    detail: err,
                });
            }
        }
    }

    if mismatches > 0 {
        return Err(SpvError::Mismatch {
            count: mismatches,
            detail,
        });
    }

    println!(
        "Verified {} SPIR-V shader binaries via {} + {}",
        SHADER_SPECS.len(),
        glslang.display(),
        spirv_val.display()
    );
    Ok(SHADER_SPECS.len())
}
