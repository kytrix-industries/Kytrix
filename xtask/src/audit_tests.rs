use std::{fs, path::Path};

use tempfile::TempDir;

use crate::audit::{self, AuditError};

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write fixture file");
}

fn minimal_clean_workspace() -> TempDir {
    let dir = TempDir::new().expect("create tempdir");
    write_file(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/ui\", \"crates/widget\"]\n[workspace.dependencies]\nthiserror = \"2.0\"\n",
    );
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(dir.path(), "crates/ui/src/lib.rs", "pub fn ok() {}\n");
    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(dir.path(), "crates/widget/src/lib.rs", "pub fn ok() {}\n");
    dir
}

#[test]
fn clean_workspace_passes_all_twenty_checks() {
    let dir = minimal_clean_workspace();
    audit::run(dir.path()).expect("clean workspace passes audit");
}

#[test]
fn upper_tokens_and_vertical_scroll_checks_enforce_rules_and_skip_cfg_test() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/widget/src/lib.rs",
        concat!(
            "pub fn clean() {\n",
            "    let _ = panel.enable_scroll(ScrollAxes::Horizontal);\n",
            "}\n",
            "#[cfg(test)]\n",
            "mod widget_tests;\n",
            "#[cfg(test)]\n",
            "fn test_only_helper() {\n",
            "    let _ = Color::hex(0x112233);\n",
            "    let _ = (venues_popover, venues_trigger, PredictionEventDialog);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/widget/src/widget_tests.rs",
        "#[test]\nfn ok() {}\n",
    );
    write_file(
        dir.path(),
        "crates/widget/tests/integration.rs",
        "#[test]\nfn ok() { let _ = (Color::hex(0x112233), venues_popover, venues_trigger, PredictionEventDialog); }\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/demo_clean/Cargo.toml",
        "[package]\nname = \"widget_demo_clean\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/demo_clean/src/lib.rs",
        "pub fn clean_ink() { let _ = (p.chart_contrast_ink, VisualStyle::default().with_border(px(1.0), p.accent)); }\n",
    );
    audit::run(dir.path())
        .expect("cfg(test), chart_contrast_ink ink usage, and Horizontal scroll should pass");

    write_file(
        dir.path(),
        "crates/widgets/demo/Cargo.toml",
        "[package]\nname = \"widget_demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/demo/src/lib.rs",
        concat!(
            "pub fn bad_ui() {\n",
            "    let _ = Color::hex(0xffffff);\n",
            "    style.font_size = 12.0;\n",
            "    let _ = GlassOverlay::new();\n",
            "    let _ = UiDensity::Compact;\n",
            "    let _ = venues_popover;\n",
            "    let _ = venues_trigger;\n",
            "    let _ = PredictionEventDialog;\n",
            "    let _ = PredictionSelector;\n",
            "    let _ = prediction_selector;\n",
            "    let _ = SelectorKind::Prediction;\n",
            "    let _ = VisualStyle::default().with_border(px(0.0), p.accent);\n",
            "    let _ = SelectTone::Ghost;\n",
            "    let _ = ButtonTone::Secondary;\n",
            "    let _ = m.press_scale;\n",
            "    let _ = (p.control_subtle, p.border_subtle, p.border_default, p.border_glass_rim_strong);\n",
            "    let _ = (p.border_glass_rim, p.border_glass_rim_floating);\n",
            "    let _ = (CANVAS_FROSTED_ALPHA, p.canvas_frosted, frosted_backdrop_active, set_frosted_backdrop_active, p.chart_canvas);\n",
            "    let _ = VisualStyle::default().with_background(p.chart_contrast_ink);\n",
            "    let _ = (p.success_border, p.warning_border, p.danger_border, p.info_border);\n",
            "    let _ = (p.market_up_border, p.market_down_border);\n",
            "    area.enable_scroll(ScrollAxes::Vertical);\n",
            "    area.enable_scroll(ScrollAxes::Both);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/widgets/demo/src/hover_card_bad.rs",
        "pub fn unused() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("upper tokens and vertical scroll must fail");
    assert!(matches!(err, AuditError::Violations { violations: 40 }));
}

#[test]
fn zero_comments_check_catches_rs_and_metal_comments_but_allows_strings_and_submodules() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "pub fn urls() -> &'static str { \"https://example.com/*not_a_comment*/\" }\npub fn raw() -> &'static str { r#\"// raw literal\"# }\n",
    );
    write_file(
        dir.path(),
        "crates/ai/llama_sys/llama.cpp/ignored.rs",
        "// submodule comment is ignored\n",
    );
    write_file(
        dir.path(),
        "crates/ui/assets/phosphor-icons/ignored.rs",
        "/* submodule block comment ignored */\n",
    );
    audit::run(dir.path()).expect("strings and excluded submodules pass");

    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "// line comment\npub fn x() {} /* nested /* block */ comment */\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/shaders/quad.metal",
        "// metal comment\nvertex void v() {}\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/linux/shaders/quad.vert",
        "#version 450\n// glsl line comment\nvoid main() {}\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/linux/shaders/common.glsl",
        "/* glsl block comment */\nvec4 f() { return vec4(0.0); }\n",
    );
    let err = audit::run(dir.path()).expect_err("comments must fail");
    assert!(matches!(err, AuditError::Violations { violations: 5 }));
}

#[test]
fn workspace_no_test_features_rejects_banned_features_and_self_dev_deps() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"widget\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "\n",
            "[dev-dependencies]\n",
            "tokio = {\n",
            "    workspace = true,\n",
            "    features = [\n",
            "        \"rt\"\n",
            "    ]\n",
            "}\n",
        ),
    );
    audit::run(dir.path()).expect("normal multiline dev-dep with features passes");

    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"widget\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "\n",
            "[features]\n",
            "test-support = []\n",
            "test_utils = []\n",
            "\n",
            "[features.testing]\n",
            "\n",
            "[dev-dependencies]\n",
            "widget = { path = \".\", features = [\"extra\"] }\n",
            "multiline_self = {\n",
            "    path = \".\",\n",
            "    features = [\n",
            "        \"extra\"\n",
            "    ]\n",
            "}\n",
            "\n",
            "[target.'cfg(windows)'.dev-dependencies]\n",
            "helper = { path = \"../helper\", features = [\"test-utils\"] }\n",
            "\n",
            "[target.'cfg(target_os = \"macos\")'.dev-dependencies.helper]\n",
            "path = \"../helper\"\n",
            "features = [\"testing\"]\n",
            "\n",
            "[target.'cfg(unix)'.dev-dependencies]\n",
            "widget = {\n",
            "    path = \".\",\n",
            "    features = [\"extra\"]\n",
            "}\n",
        ),
    );
    let err = audit::run(dir.path()).expect_err("banned test features must fail");
    assert!(matches!(err, AuditError::Violations { violations: 8 }));
}

#[test]
fn no_prod_verify_fns_forbids_pub_fn_verify_but_allows_pub_crate_and_cfg_test() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        concat!(
            "pub(crate) fn verify_internal_tier() {}\n",
            "fn verify_private() {}\n",
            "#[cfg(test)]\n",
            "pub fn verify_under_cfg_test() {}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/src/ui_tests.rs",
        "pub fn verify_in_test_file() {}\n",
    );
    audit::run(dir.path()).expect("pub(crate), private, cfg(test), and *_tests.rs pass");

    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "pub(crate) fn verify_ok() {}\npub fn verify_leaked_public_fn() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("pub fn verify_* in prod must fail");
    assert!(matches!(err, AuditError::Violations { violations: 1 }));
}

#[test]
fn src_test_module_hygiene_enforces_out_of_line_star_tests_modules_and_allows_test_seams() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        concat!(
            "#[cfg(test)]\n",
            "pub(crate) fn test_seam_constructor() {}\n",
            "#[cfg(test)]\n",
            "mod ui_tests;\n",
            "#[cfg(all(test, target_os = \"macos\"))]\n",
            "mod macos_tests;\n",
            "#[cfg(all(test, target_os = \"macos\"))]\n",
            "pub(crate) mod macos_extra_tests;\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/src/ui_tests.rs",
        "#[test]\nfn works() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/macos_tests.rs",
        "#[test]\nfn mac_works() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/macos_extra_tests.rs",
        "#[test]\nfn mac_extra_works() {}\n",
    );
    audit::run(dir.path()).expect("out-of-line *_tests and #[cfg(test)] seams pass");

    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        concat!(
            "#![cfg(test)]\n",
            "#[test]\n",
            "fn inline_test_fn() {}\n",
            "#[cfg(test)]\n",
            "mod inline_mod {}\n",
            "#[cfg(test)]\n",
            "mod wrong_name;\n",
            "#[cfg(all(test, target_os = \"macos\"))]\n",
            "mod bad_macos;\n",
        ),
    );
    let err = audit::run(dir.path()).expect_err("test module hygiene violations must fail");
    assert!(matches!(err, AuditError::Violations { violations: 5 }));
}

#[test]
fn ffi_shell_bounds_checks_allowlist_prefixes_and_150_non_empty_line_limit() {
    let dir = minimal_clean_workspace();
    let mut exact_150 = String::new();
    for i in 0..150 {
        exact_150.push_str(&format!("pub(crate) fn f{i}() {{}}\n\n"));
    }
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/window_ffi.rs",
        &exact_150,
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/macos/window_ffi.rs",
        "pub(crate) fn ok() {}\n",
    );
    audit::run(dir.path()).expect("allowlisted <=150 non-empty lines pass");

    let mut over_limit = exact_150;
    over_limit.push_str("pub(crate) fn f150() {}\n");
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/window_ffi.rs",
        &over_limit,
    );
    write_file(
        dir.path(),
        "crates/ui/src/platform/windows/window_ffi.rs",
        "pub(crate) fn bad_ui_platform() {}\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/d3d12_ffi.rs",
        "pub(crate) fn bad_render() {}\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/config/src/keyring_ffi.rs",
        "pub(crate) fn bad_config() {}\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/transport/src/proxy/os_windows_ffi.rs",
        "pub(crate) fn bad_transport() {}\n",
    );
    write_file(
        dir.path(),
        "crates/widget/src/forbidden_ffi.rs",
        "pub(crate) fn bad_location() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("over-limit and outside-allowlist ffi must fail");
    assert!(matches!(err, AuditError::Violations { violations: 6 }));
}

#[test]
fn single_integration_entry_enforces_one_regular_entry_with_harness_false_and_global_allocator_exemptions()
 {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"ui\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "\n",
            "[[test]]\n",
            "name = \"desktop_platform\"\n",
            "harness = false\n",
            "\n",
            "[[test]]\n",
            "name = \"custom_alias\"\n",
            "path = \"tests/custom_harness.rs\"\n",
            "harness = false\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/tests/integration/main.rs",
        "#[test]\nfn regular() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/tests/desktop_platform.rs",
        "fn main() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/tests/custom_harness.rs",
        "fn main() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/tests/zero_alloc.rs",
        "#[global_allocator]\nstatic A: () = ();\n#[test]\nfn alloc() {}\n",
    );
    audit::run(dir.path()).expect("1 regular + harness=false + global_allocator must pass");

    write_file(
        dir.path(),
        "crates/ui/tests/extra_entry.rs",
        "#[test]\nfn extra() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("2 regular integration entries must fail");
    assert!(matches!(err, AuditError::Violations { violations: 1 }));
}

#[test]
fn ui_and_platform_no_features_svg_assets_win32_and_macos_invariants_reject_forbidden_items() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = []\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/Cargo.toml",
        "[package]\nname = \"platform_desktop_window\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = []\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/Cargo.toml",
        "[package]\nname = \"platform_desktop_render\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features.metal]\n",
    );
    write_file(
        dir.path(),
        "crates/platform/keyring/Cargo.toml",
        "[package]\nname = \"platform_keyring\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\nextra = []\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "pub const BAD: &str = \"bad/path.svg\";\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/window.rs",
        "pub fn win() { let _ = (WS_EX_NOREDIRECTIONBITMAP, DwmFlush); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/windows/dcomp.rs",
        "pub fn dc() { let _ = (WS_EX_NOREDIRECTIONBITMAP, IDCompositionRectangleClip, SetClip); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/renderer.rs",
        "pub fn mac() { let _ = presentAtTime; }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/macos/window.rs",
        "pub fn mac_win() { let _ = (NSVisualEffectView, NSVisualEffectMaterial::Sidebar, NSVisualEffectState::Active, NSAppearanceNameDarkAqua, CVDisplayLink); view.setWantsLayer(true); }\n",
    );
    let err = audit::run(dir.path()).expect_err("ui/platform/svg invariants must fail");
    assert!(matches!(err, AuditError::Violations { violations: 11 }));
}

#[test]
fn icon_rs_svg_prefixes_allow_regular_fill_chart_branding_and_reject_disallowed() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/controls/icon.rs",
        concat!(
            "macro_rules! define_icons {\n",
            "    ($p:literal, $f:literal, $c:literal, $b:literal) => {\n",
            "        pub const A: &str = include_str!(concat!(\"../../assets/phosphor-icons/assets/regular/\", $p, \".svg\"));\n",
            "        pub const B: &str = include_str!(concat!(\"../../assets/phosphor-icons/assets/fill/\", $f, \".svg\"));\n",
            "        pub const C: &str = include_str!(concat!(\"../../assets/chart/\", $c, \".svg\"));\n",
            "        pub const D: &str = include_str!(concat!(\"../../assets/branding/\", $b, \".svg\"));\n",
            "    };\n",
            "}\n",
            "pub const DIRECT_FILL: &str = include_str!(\"../../assets/phosphor-icons/assets/fill/star-fill.svg\");\n",
        ),
    );
    audit::run(dir.path()).expect("regular, fill, chart, and branding icon prefixes must pass");

    write_file(
        dir.path(),
        "crates/ui/src/controls/icon.rs",
        concat!(
            "pub const BAD_PREFIX: &str = include_str!(\"../../assets/phosphor-icons/assets/bold/star-bold.svg\");\n",
            "pub const BAD_TRAVERSAL: &str = include_str!(\"../../assets/phosphor-icons/assets/fill/../bold/star-bold.svg\");\n",
            "pub const BAD_OTHER: &str = \"../../assets/other/icon.svg\";\n",
        ),
    );
    let err = audit::run(dir.path()).expect_err("disallowed icon svg prefixes must fail");
    assert!(matches!(err, AuditError::Violations { violations: 5 }));
}

#[test]
fn linux_vulkan_invariants_reject_wgpu_and_external_allocators_in_manifests_and_sources() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/ui\", \"crates/widget\"]\n[workspace.dependencies]\nwgpu = \"31.0\"\ngpu-allocator = \"0.27\"\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/Cargo.toml",
        "[package]\nname = \"platform_desktop_render\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[target.'cfg(target_os = \"linux\")'.dependencies]\nash = \"0.38\"\npollster = \"1.0\"\nraw-window-handle = \"0.6\"\nvk-mem = \"0.3\"\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/linux/renderer.rs",
        "pub fn bad_linux() { let _ = (WgpuRenderer, gpu_allocator, vk_mem, \"raw-window-handle\"); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/linux/vulkan_tests.rs",
        "pub fn ok_in_test() { let _ = (wgpu, WgpuRenderer, pollster); }\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "pub fn bad_ui() { let _ = raw_window_handle; }\n",
    );
    let err = audit::run(dir.path()).expect_err("linux vulkan invariants must fail");
    assert!(matches!(err, AuditError::Violations { violations: 10 }));
}

#[test]
fn os_sdk_boundary_forbids_os_sdks_outside_platform_and_llama_sys() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/platform/desktop_window/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"platform_desktop_window\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "[target.'cfg(windows)'.dependencies]\n",
            "windows = \"0.62\"\n",
            "accesskit_windows = \"0.35\"\n",
            "[target.'cfg(target_os = \"macos\")'.dependencies]\n",
            "objc2-app-kit = \"0.3\"\n",
            "accesskit_macos = \"0.27\"\n",
            "[target.'cfg(target_os = \"linux\")'.dependencies]\n",
            "accesskit_unix = \"0.24\"\n",
            "calloop = \"0.14\"\n",
            "calloop-wayland-source = \"0.4\"\n",
            "libc = \"0.2\"\n",
            "wayland-client = \"0.31\"\n",
            "wayland-protocols = \"0.32\"\n",
            "xkbcommon = \"0.9\"\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"platform_desktop_render\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "[target.'cfg(target_os = \"macos\")'.dependencies]\n",
            "block2 = \"0.6\"\n",
            "[target.'cfg(target_os = \"linux\")'.dependencies]\n",
            "ash = \"0.38.0+1.3.281\"\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/keyring/Cargo.toml",
        "[package]\nname = \"platform_keyring\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nkeyring = \"4.2\"\n",
    );
    write_file(
        dir.path(),
        "crates/platform/audio/Cargo.toml",
        "[package]\nname = \"platform_audio\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[target.'cfg(target_os = \"linux\")'.dependencies]\nalsa = \"0.11\"\nlibc = \"0.2\"\n",
    );
    write_file(
        dir.path(),
        "crates/ai/llama_sys/Cargo.toml",
        "[package]\nname = \"llama_sys\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nlibc = \"0.2\"\n",
    );
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\naccesskit = \"0.25\"\nplatform_desktop_window = { workspace = true }\n",
    );
    audit::run(dir.path()).expect("platform crates and llama_sys are exempt");

    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"ui\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "[dependencies]\n",
            "windows = \"0.62\"\n",
            "alias_cf = { package = \"core-foundation\", version = \"0.10\" }\n",
            "multiline_objc = {\n",
            "    package = \"objc2-foundation\",\n",
            "    version = \"0.3\",\n",
            "}\n",
            "[dev-dependencies]\n",
            "dispatch2 = \"0.3\"\n",
            "[build-dependencies]\n",
            "libc = \"0.2\"\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/foundation/transport/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"transport\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "[target.'cfg(target_os = \"macos\")'.dependencies]\n",
            "core-foundation-sys = \"0.8\"\n",
            "[target.'cfg(windows)'.dev-dependencies.win_alias]\n",
            "package = \"windows\"\n",
            "[dependencies.keyring]\n",
            "workspace = true\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nash = \"0.38\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/audio/Cargo.toml",
        "[package]\nname = \"audio\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nalsa = \"0.11\"\nlibloading = \"0.8\"\n",
    );
    write_file(
        dir.path(),
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nobjc2 = \"0.6\"\n",
    );
    let err = audit::run(dir.path()).expect_err("upper crates and xtask must reject OS SDK deps");
    assert!(matches!(err, AuditError::Violations { violations: 12 }));
}

#[test]
fn font_pipeline_invariants_passes_valid_code_and_skips_tests() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/text/atlas.rs",
        concat!(
            "pub fn check_var(normalized_coords: &[i16]) -> bool {\n",
            "    if normalized_coords.is_empty() {\n",
            "        return false;\n",
            "    }\n",
            "    let buf = vec![0u8; 4];\n",
            "    let _ = scaler.normalized_coords(normalized_coords);\n",
            "    let _ = LocationRef::new(&self.coords_scratch);\n",
            "    !buf.is_empty()\n",
            "}\n",
            "#[cfg(test)]\n",
            "fn test_only_atlas_patterns() {\n",
            "    const DARKEN_LUT: [u8; 1] = [0];\n",
            "    let _ = DARKEN_LUT;\n",
            "    let _ = scaler.normalized_coords([0i16; 0]);\n",
            "    let _ = scaler.normalized_coords(&[]);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/src/text/shaper.rs",
        concat!(
            "pub fn shape_ok() {}\n",
            "#[cfg(test)]\n",
            "fn test_only_lut() { let _ = DARKEN_LUT; }\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/windows/renderer.rs",
        concat!(
            "pub fn fmt(kind: AtlasKind) -> u32 {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => DXGI_FORMAT_R8_UNORM,\n",
            "        AtlasKind::Color => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,\n",
            "    }\n",
            "}\n",
            "#[cfg(test)]\n",
            "fn test_only_fmt(kind: AtlasKind) -> u32 {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => DXGI_FORMAT_R8G8B8A8_UNORM,\n",
            "        AtlasKind::Color => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,\n",
            "    }\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/renderer.rs",
        concat!(
            "pub fn fmt(kind: AtlasKind) -> MTLPixelFormat {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => MTLPixelFormat::R8Unorm,\n",
            "        AtlasKind::Color => MTLPixelFormat::RGBA8Unorm_sRGB,\n",
            "    }\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/linux/renderer.rs",
        concat!(
            "pub fn fmt(kind: AtlasKind) -> vk::Format {\n",
            "    let a = if kind == AtlasKind::Mask {\n",
            "        vk::Format::R8_UNORM\n",
            "    } else {\n",
            "        vk::Format::R8G8B8A8_SRGB\n",
            "    };\n",
            "    let _ = AtlasPageRef { kind: AtlasKind::Mask, size: 8, epoch: 1, revision: 1, pixels: &[] };\n",
            "    let _ = vk::Format::R8G8B8A8_UNORM;\n",
            "    a\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/render_tests.rs",
        "pub fn test_helper(kind: AtlasKind) -> vk::Format { match kind { AtlasKind::Mask => vk::Format::R8G8B8A8_UNORM, AtlasKind::Color => vk::Format::R8G8B8A8_SRGB } }\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/src/settings/modal.rs",
        concat!(
            "pub struct SettingsShell { body_scroll: u32 }\n",
            "#[cfg(test)]\n",
            "fn test_only_modal() { let detail_title_node = 0u32; let _ = detail_title_node; }\n",
        ),
    );

    audit::run(dir.path()).expect("valid font pipeline code and cfg(test) code must pass");
}

#[test]
fn font_pipeline_invariants_rejects_all_four_sub_rules() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/text/atlas.rs",
        concat!(
            "const DARKEN_LUT: [u8; 1] = [0];\n",
            "pub fn bad_atlas() {\n",
            "    let _ = DARKEN_LUT;\n",
            "    let _ = scaler.normalized_coords([0i16; 0]);\n",
            "    let _ = [0i16; 0];\n",
            "    let _ = scaler.normalized_coords(&[]);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/src/text/shaper.rs",
        "pub fn bad_shaper() -> usize { DARKEN_LUT.len() }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/windows/renderer.rs",
        concat!(
            "pub fn bad_win_a(kind: AtlasKind) -> u32 {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => DXGI_FORMAT_R8G8B8A8_UNORM,\n",
            "        AtlasKind::Color => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,\n",
            "    }\n",
            "}\n",
            "pub fn bad_win_b(kind: AtlasKind) -> u32 {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => { DXGI_FORMAT_R8G8B8A8_UNORM_SRGB }\n",
            "        AtlasKind::Color => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,\n",
            "    }\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/renderer.rs",
        concat!(
            "pub fn bad_mac_a(kind: AtlasKind) -> MTLPixelFormat {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => MTLPixelFormat::RGBA8Unorm,\n",
            "        AtlasKind::Color => MTLPixelFormat::RGBA8Unorm_sRGB,\n",
            "    }\n",
            "}\n",
            "pub fn bad_mac_b(kind: AtlasKind) -> MTLPixelFormat {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => MTLPixelFormat::RGBA8Unorm_sRGB,\n",
            "        AtlasKind::Color => MTLPixelFormat::RGBA8Unorm_sRGB,\n",
            "    }\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/linux/renderer.rs",
        concat!(
            "pub fn bad_linux_a(kind: AtlasKind) -> vk::Format {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => vk::Format::R8G8B8A8_UNORM,\n",
            "        AtlasKind::Color => vk::Format::R8G8B8A8_SRGB,\n",
            "    }\n",
            "}\n",
            "pub fn bad_linux_b(kind: AtlasKind) -> vk::Format {\n",
            "    if kind == AtlasKind::Mask {\n",
            "        vk::Format::R8G8B8A8_SRGB\n",
            "    } else {\n",
            "        vk::Format::R8G8B8A8_SRGB\n",
            "    }\n",
            "}\n",
            "pub fn bad_linux_c(kind: AtlasKind) -> Format {\n",
            "    match kind {\n",
            "        AtlasKind::Mask => Format::R8G8B8A8_UNORM,\n",
            "        AtlasKind::Color => Format::R8G8B8A8_SRGB,\n",
            "    }\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/kytrix/src/settings/modal.rs",
        "pub struct SettingsShell { detail_title_node: u32 }\n",
    );

    let err = audit::run(dir.path()).expect_err("all 4 font pipeline sub-rules must fail");
    assert!(matches!(err, AuditError::Violations { violations: 14 }));
}

#[test]
fn kytrix_protocol_alignment_allows_longbridge_prost_and_skips_tests() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/ui\", \"crates/widget\"]\n[workspace.dependencies]\nbitcode = \"0.6.9\"\nprost = \"0.14.5\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/venues/longbridge/Cargo.toml",
        "[package]\nname = \"venue_longbridge\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nprost = { workspace = true }\n",
    );
    write_file(
        dir.path(),
        "crates/data/venues/longbridge/src/lib.rs",
        "use prost::Message;\npub fn ok() { let _ = Message::encoded_len; }\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/Cargo.toml",
        "[package]\nname = \"kytrix_client\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nbitcode = \"0.6.9\"\nproptest = \"1.0\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/src/endpoints.rs",
        concat!(
            "pub fn dashboard_url(code: &str) -> String {\n",
            "    format!(\"https://account.kytrix.xyz/account#{code}\")\n",
            "}\n",
            "pub fn authorize_url() -> &'static str { \"https://account.kytrix.xyz/oauth/authorize?client_id=desktop\" }\n",
            "pub fn note() -> &'static str { \"missing resource\" }\n",
            "#[cfg(test)]\n",
            "fn test_only_legacy() {\n",
            "    let _ = \"/dashboard#abc\";\n",
            "    let _ = (\"resource\", \"x\");\n",
            "    let _ = WalletKind;\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/src/endpoints_tests.rs",
        "pub fn test_helper() { let _ = \"/dashboard#\"; let _ = (\"resource\", \"x\"); }\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_model/Cargo.toml",
        "[package]\nname = \"kytrix_model\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_model/src/lib.rs",
        "pub fn ok() {}\n#[cfg(test)]\nmod kytrix_model_tests;\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_model/src/kytrix_model_tests.rs",
        "pub fn legacy_in_test() { let _ = \"error.kytrix.financial_index_topic_limit\"; }\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/i18n_locales/Cargo.toml",
        "[package]\nname = \"i18n_locales\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/i18n_locales/tests/locale_parity.rs",
        "#[test]\nfn parity() { let _ = \"error.kytrix.financial_index_topic_limit\"; }\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/perpetual_metrics/src/sync.rs",
        "pub const REFRESH_INTERVAL: u64 = 60;\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/crypto_etf/src/crypto_etf_tests.rs",
        "pub const REFRESH_INTERVAL: u64 = 1;\n",
    );

    audit::run(dir.path()).expect("longbridge prost, non-push widget, and test code pass");
}

#[test]
fn kytrix_protocol_alignment_rejects_legacy_crates_symbols_endpoints_and_polling() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/ui\", \"crates/widget\"]\n[workspace.dependencies]\nkytrix_proto = { path = \"crates/kytrix_proto\" }\n",
    );
    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nkytrix_proto = { workspace = true }\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/Cargo.toml",
        "[package]\nname = \"kytrix_client\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nprost = { workspace = true }\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/src/endpoints.rs",
        concat!(
            "pub fn bad() {\n",
            "    let _ = \"https://account.kytrix.xyz/dashboard#code\";\n",
            "    let _ = (\"resource\", \"api\");\n",
            "    q.append_pair(\"resource\", \"api\");\n",
            "    let _ = format!(\"resource={}\", \"api\");\n",
            "    let _ = \"grant_type=refresh_token&resource=api\";\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_model/Cargo.toml",
        "[package]\nname = \"kytrix_model\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_model/src/lib.rs",
        concat!(
            "use prost::Message;\n",
            "pub enum WalletKind { Eth }\n",
            "pub enum AccountWalletKind { Eth }\n",
            "pub enum ShellAction { CopyWalletAddress }\n",
            "pub enum KytrixError { TopicLimitExceeded }\n",
            "pub fn err_key() -> &'static str { \"error.kytrix.financial_index_topic_limit\" }\n",
            "pub fn legacy_names() -> [&'static str; 7] {\n",
            "    [\n",
            "        \"entitlement_catalog\",\n",
            "        \"financial_indices\",\n",
            "        \"cryptocurrency_etf\",\n",
            "        \"financial_calendar\",\n",
            "        \"ethereum_wallet_monitoring\",\n",
            "        \"solana_wallet_monitoring\",\n",
            "        \"coin_market_cap_fear_and_greed_index\",\n",
            "    ]\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/kytrix/Cargo.toml",
        "[package]\nname = \"kytrix\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dev-dependencies]\nprost = { workspace = true }\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/src/lib.rs",
        "#[cfg(test)]\nmod kytrix_tests;\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/src/kytrix_tests.rs",
        "use prost::Message;\n#[test]\nfn t() { let _ = Message::encoded_len; }\n",
    );
    for widget in [
        "crypto_etf",
        "economic_calendar",
        "fear_and_greed",
        "market_indices",
        "x_feed",
    ] {
        write_file(
            dir.path(),
            &format!("crates/widgets/{widget}/src/service.rs"),
            "pub const REFRESH_INTERVAL: u64 = 30;\n",
        );
    }

    let err = audit::run(dir.path()).expect_err("all protocol alignment violations must fail");
    assert!(matches!(err, AuditError::Violations { violations: 28 }));
}

#[test]
fn kytrix_protocol_alignment_rejects_legacy_v1_x_search_symbols_and_skips_tests() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/data/kytrix_model/Cargo.toml",
        "[package]\nname = \"kytrix_model\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_model/src/lib.rs",
        concat!(
            "#[cfg(test)]\n",
            "mod kytrix_model_tests;\n",
            "#[cfg(test)]\n",
            "fn test_only_legacy_x_search() {\n",
            "    let _ = (\n",
            "        SearchXUsers,\n",
            "        search_x_users,\n",
            "        XUsers,\n",
            "        MAX_X_SEARCH_QUERY_LEN,\n",
            "        MAX_X_SEARCH_PROFILES,\n",
            "        validate_x_search_query,\n",
            "        InvalidSearchQuery,\n",
            "        valid_search_query,\n",
            "    );\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_model/src/kytrix_model_tests.rs",
        concat!(
            "pub fn legacy_x_search_in_tests() {\n",
            "    let _ = (SearchXUsers, search_x_users, XUsers, MAX_X_SEARCH_QUERY_LEN);\n",
            "    let _ = (MAX_X_SEARCH_PROFILES, validate_x_search_query, InvalidSearchQuery, valid_search_query);\n",
            "}\n",
        ),
    );
    audit::run(dir.path())
        .expect("legacy v1 X search symbols inside cfg(test) and *_tests.rs pass");

    write_file(
        dir.path(),
        "crates/data/kytrix_client/Cargo.toml",
        "[package]\nname = \"kytrix_client\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/src/wire.rs",
        concat!(
            "pub const A: usize = MAX_X_SEARCH_QUERY_LEN;\n",
            "pub const B: usize = MAX_X_SEARCH_PROFILES;\n",
            "pub enum Req { SearchXUsers }\n",
            "pub enum Resp { XUsers }\n",
            "pub fn validate_x_search_query() {}\n",
            "pub fn search_x_users() {}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/widgets/x_feed/Cargo.toml",
        "[package]\nname = \"widget_x_feed\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/x_feed/src/dialog.rs",
        concat!(
            "pub enum DialogErr { InvalidSearchQuery }\n",
            "pub fn valid_search_query() -> bool { false }\n",
        ),
    );

    let err = audit::run(dir.path())
        .expect_err("all 8 legacy v1 X search symbols in non-test production source must fail");
    assert!(matches!(err, AuditError::Violations { violations: 8 }));
}

#[test]
fn audio_pipeline_invariants_allows_valid_catalog_and_test_only_legacy_symbols() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/foundation/audio/Cargo.toml",
        "[package]\nname = \"audio\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nsymphonia = { version = \"0.5.5\", default-features = false, features = [\"flac\"] }\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/audio/build.rs",
        concat!(
            "use std::fmt::Write as _;\n",
            "fn main() {\n",
            "    let mut code = String::new();\n",
            "    let _ = writeln!(\n",
            "        code,\n",
            "        \"        flac_bytes: include_bytes!(concat!(env!(\\\"CARGO_MANIFEST_DIR\\\"), \\\"/assets/{}\\\")),\",\n",
            "        \"ChatCadence.flac\"\n",
            "    );\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/foundation/audio/src/catalog.rs",
        concat!(
            "include!(concat!(env!(\"OUT_DIR\"), \"/generated_presets.rs\"));\n",
            "#[cfg(test)]\n",
            "fn test_only_legacy() {\n",
            "    let _ = (NewsSoundPlayer, DefaultNewsSoundPlayer, LiquidationsSoundPlayer);\n",
            "    let _ = (DefaultLiquidationsSoundPlayer, CalendarSoundPlayer, RodioCalendarSoundPlayer);\n",
            "    let _ = (synthesize_chime_samples, synthesize_tone_samples, decode_wav_samples);\n",
            "    let _ = (AudioBus, ui_volume);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/foundation/audio/src/audio_tests.rs",
        "pub fn test_helper() { let _ = (NewsSoundPlayer, decode_wav_samples, AudioBus, ui_volume); }\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/news/Cargo.toml",
        "[package]\nname = \"widget_news\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\naudio = { workspace = true }\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/news/src/lib.rs",
        "pub fn ok() {}\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/news/tests/integration.rs",
        "#[test]\nfn ok() { let _ = (NewsSoundPlayer, synthesize_chime_samples, AudioBus, ui_volume); }\n",
    );
    write_file(
        dir.path(),
        "crates/widget_registry/Cargo.toml",
        "[package]\nname = \"widget_registry\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = []\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/Cargo.toml",
        "[package]\nname = \"kytrix\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = [\"ai\"]\nai = []\n",
    );

    audit::run(dir.path()).expect("valid catalog codegen, build.rs, and test-only symbols pass");
}

#[test]
fn audio_pipeline_invariants_rejects_banned_crates_features_includes_and_legacy_symbols() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/ui\", \"crates/widget\"]\n[workspace.dependencies]\nrodio = \"0.23.0\"\ncpal = \"0.15\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/audio/Cargo.toml",
        "[package]\nname = \"audio\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nhound = \"3.5\"\nkira = \"0.9\"\nfirewheel = \"0.4\"\noddio = \"0.8\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/audio/src/catalog.rs",
        concat!(
            "pub const BAD_FLAC: &[u8] = include_bytes!(\"../assets/bad.flac\");\n",
            "pub const BAD_WAV: &[u8] = include_bytes!(\"../assets/chime.wav\");\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/widgets/news/Cargo.toml",
        "[package]\nname = \"widget_news\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\naudio = []\n",
    );
    write_file(
        dir.path(),
        "crates/widget_registry/Cargo.toml",
        "[package]\nname = \"widget_registry\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features.audio]\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/Cargo.toml",
        "[package]\nname = \"kytrix\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = []\naudio = [\"widget_registry/audio\"]\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/news/src/sound.rs",
        concat!(
            "pub const BAD_FLAC: &[u8] = include_bytes!(\"../assets/bad.flac\");\n",
            "pub const BAD_MP3: &[u8] = include_bytes!(\"../assets/bad.mp3\");\n",
            "pub const BAD_OGG: &[u8] = include_bytes!(\"../assets/bad.ogg\");\n",
            "pub const BAD_OPUS: &[u8] = include_bytes!(\"../assets/bad.opus\");\n",
            "pub const BAD_AAC: &[u8] = include_bytes!(\"../assets/bad.aac\");\n",
            "pub const BAD_M4A: &[u8] = include_bytes!(\"../assets/bad.m4a\");\n",
            "pub fn legacy() {\n",
            "    let _ = (NewsSoundPlayer, DefaultNewsSoundPlayer);\n",
            "    let _ = (LiquidationsSoundPlayer, DefaultLiquidationsSoundPlayer);\n",
            "    let _ = (CalendarSoundPlayer, RodioCalendarSoundPlayer);\n",
            "    let _ = (synthesize_chime_samples, synthesize_tone_samples, decode_wav_samples);\n",
            "    let _ = (AudioBus::Alerts, ui_volume);\n",
            "}\n",
        ),
    );

    let err = audit::run(dir.path()).expect_err("all audio pipeline violations must fail");
    assert!(matches!(err, AuditError::Violations { violations: 30 }));
}

#[test]
fn audio_pipeline_invariants_rejects_missing_build_rs_and_missing_generated_include() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/foundation/audio/Cargo.toml",
        "[package]\nname = \"audio\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/audio/src/catalog.rs",
        "include!(concat!(env!(\"OUT_DIR\"), \"/generated_presets.rs\"));\n",
    );
    let err = audit::run(dir.path()).expect_err("missing build.rs must fail");
    assert!(matches!(err, AuditError::Violations { violations: 1 }));

    write_file(
        dir.path(),
        "crates/foundation/audio/build.rs",
        "fn main() {}\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/audio/src/catalog.rs",
        concat!(
            "#[cfg(test)]\n",
            "include!(concat!(env!(\"OUT_DIR\"), \"/generated_presets.rs\"));\n",
            "pub fn empty() {}\n",
        ),
    );
    let err = audit::run(dir.path()).expect_err("missing prod generated_presets include must fail");
    assert!(matches!(err, AuditError::Violations { violations: 1 }));

    write_file(
        dir.path(),
        "crates/foundation/audio/src/catalog.rs",
        "include!(concat!(env!(\"OUT_DIR\"), \"/generated_presets.rs\"));\n",
    );
    audit::run(dir.path()).expect("present build.rs and prod generated_presets include pass");
}

#[test]
fn win32_dcomp_invariants_require_noredirection_and_composition_and_forbid_gdi_brushes() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/window.rs",
        "pub fn create() { let _ = WS_EX_NOREDIRECTIONBITMAP; }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/composition.rs",
        "pub fn compose() { let _ = (CreateHostBackdropBrush, CLSID_D2D1GaussianBlur, CLSID_D2D1GammaTransfer, CLSID_D2D1ColorMatrix); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/windows/dcomp.rs",
        "pub fn present() {}\n",
    );
    audit::run(dir.path()).expect("valid frosted Win32 DComp setup passes");

    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/window.rs",
        "pub fn bad_win() { let _ = (CreateSolidBrush, FillRect, KYTRIX_CANVAS_BG_COLORREF, DwmFlush); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/composition.rs",
        "pub fn bad_comp() { let _ = (CLSID_D2D1Saturation, CLSID_D2D1Flood, CLSID_D2D1Blend, D2D1_BLEND_MODE_DARKEN); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/windows/dcomp.rs",
        "pub fn bad_dc() { let _ = (WS_EX_NOREDIRECTIONBITMAP, IDCompositionRectangleClip, SetClip); }\n",
    );
    let err = audit::run(dir.path()).expect_err("win32-dcomp-invariants violations must fail");
    assert!(matches!(err, AuditError::Violations { violations: 16 }));
}

#[test]
fn frosted_backdrop_invariants_forbid_ambient_symbols_and_enforce_platform_and_theme_rules() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/macos/window.rs",
        "pub fn mac() { let _ = (NSVisualEffectView, NSVisualEffectMaterial::Sidebar, NSVisualEffectState::Active, NSAppearanceNameDarkAqua); view.setWantsLayer(true); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/presenter.rs",
        "pub fn pres() { let _ = (MTLPixelFormat::RGBA16Float, kCGColorSpaceLinearSRGB); l.setWantsExtendedDynamicRangeContent(false); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/linux/window.rs",
        "pub fn lin() { let _ = \"ext_background_effect_manager_v1\"; }\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/theme.rs",
        concat!(
            "pub enum SurfaceRole { WindowBackdrop = 0, GlassPanel = 1, SectionCard = 2, InputWell = 3, Control = 4, FlatRow = 5, ChromeWell = 6 }\n",
            "fn build_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 7] {\n",
            "    [\n",
            "        Arc::new(VisualStyle::default()),\n",
            "        Arc::new(VisualStyle::default().with_background(p.glass_panel).with_radius(r.base).with_border(px(1.0), p.border_glass_rim)),\n",
            "        Arc::new(VisualStyle::default().with_background(p.section_card).with_radius(r.base)),\n",
            "        Arc::new(VisualStyle::default().with_background(p.input_well).with_radius(r.base)),\n",
            "        Arc::new(VisualStyle::default().with_background(p.control).with_radius(r.base)),\n",
            "        Arc::new(VisualStyle::default().with_radius(r.base)),\n",
            "        Arc::new(VisualStyle::default().with_background(p.chrome_well).with_radius(r.base).with_border(px(1.0), p.border_glass_rim)),\n",
            "    ]\n",
            "}\n",
            "fn build_overlay_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 1] {\n",
            "    [Arc::new(VisualStyle::default().with_backdrop_blur(px(32.0)).with_background(p.glass_floating).with_border(px(1.0), p.border_glass_rim_floating))]\n",
            "}\n",
            "#[cfg(test)]\n",
            "fn test_only_legacy() {\n",
            "    let _ = (CircadianTokens, PANEL_BACKDROP_BLUR_PX, P_AMBIENT, circadian_backdrop, CANVAS_FROSTED_ALPHA, canvas_frosted, chart_canvas);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/src/theme_tests.rs",
        "pub fn test_helper() { let _ = (CircadianPreset, AmbientCache, set_canvas_backdrop, frosted_backdrop_active); }\n",
    );
    write_file(
        dir.path(),
        "crates/ui/tests/integration.rs",
        "#[test]\nfn integration() { let _ = (CircadianBackdropController, GpuAmbientBackdrop, canvas_ambient, set_frosted_backdrop_active); }\n",
    );
    audit::run(dir.path()).expect("clean frosted backdrop setup and test-only symbols pass");

    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/macos/window.rs",
        "pub fn mac_missing() { let _ = (NSVisualEffectMaterial::UnderWindowBackground, NSAppearanceNameVibrantDark); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/presenter.rs",
        "pub fn pres_missing() {}\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/linux/window.rs",
        "pub fn lin_missing() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/theme.rs",
        concat!(
            "pub enum SurfaceRole { WindowBackdrop = 0, GlassPanel = 1, SectionCard = 2, FlatRow = 5 }\n",
            "fn build_surfaces(p: &TerminalPalette, r: &RadiusTokens) -> [Arc<VisualStyle>; 4] {\n",
            "    [\n",
            "        Arc::new(VisualStyle::default()),\n",
            "        Arc::new(VisualStyle::default().with_background(p.glass_panel).with_backdrop_blur(px(20.0))),\n",
            "        Arc::new(VisualStyle::default().with_background(p.section_card).with_border(px(1.0), p.divider)),\n",
            "        Arc::new(VisualStyle::default().with_radius(r.base).with_border(px(1.0), p.divider)),\n",
            "    ]\n",
            "}\n",
            "pub fn legacy_a() {\n",
            "    let _ = (CircadianTokens, CircadianPreset, AmbientSpotlight, ProgressiveFrost);\n",
            "    let _ = (CanvasBackdrop, CircadianBackdropController, PANEL_BACKDROP_BLUR_PX, FROST_EDGE_HEIGHT_PX);\n",
            "    let _ = (BACKDROP_QUANTIZE_SECS, GpuAmbientBackdrop, P_AMBIENT, AmbientCache);\n",
            "    let _ = (circadian_backdrop, set_canvas_backdrop, ambient_backdrop, canvas_ambient);\n",
            "    let _ = (CANVAS_FROSTED_ALPHA, canvas_frosted, frosted_backdrop_active, set_frosted_backdrop_active, chart_canvas);\n",
            "}\n",
        ),
    );
    let err = audit::run(dir.path()).expect_err("frosted-backdrop-invariants violations must fail");
    assert!(matches!(err, AuditError::Violations { violations: 35 }));
}

#[test]
fn data_hot_parser_invariants_allows_raw_value_tokio_io_arcswap_and_skips_tests() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/data/venues/kalshi/Cargo.toml",
        "[package]\nname = \"venue_kalshi\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/venues/kalshi/src/dto.rs",
        concat!(
            "use serde_json::value::RawValue;\n",
            "use arc_swap::ArcSwap;\n",
            "use tokio::{fs, time::sleep};\n",
            "pub struct State { catalog: ArcSwap<CatalogIndex>, other: RwLock<OtherState> }\n",
            "pub fn parse(raw: &RawValue) { let _ = (raw, fs::read, sleep); }\n",
            "#[cfg(test)]\n",
            "fn test_only_allowed() {\n",
            "    let _ = serde_json::Value::Null;\n",
            "    let _ = serde_json::from_value::<u32>(serde_json::Value::Null);\n",
            "    let _: Option<RwLock<CatalogIndex>> = None;\n",
            "    let _ = std::fs::read;\n",
            "    std::thread::sleep(std::time::Duration::from_millis(1));\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/data/venues/kalshi/src/kalshi_tests.rs",
        "pub fn test_helper() { let _ = (serde_json::Value::Null, serde_json::from_value::<u32>, std::fs::read, std::thread::sleep); }\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/config/Cargo.toml",
        "[package]\nname = \"config\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/config/src/storage.rs",
        "use std::fs;\npub fn load() { let _ = fs::read; }\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/Cargo.toml",
        "[package]\nname = \"kytrix_client\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/src/ws/codec.rs",
        "use tokio::fs;\npub fn ok() { let _ = fs::read; }\n",
    );
    audit::run(dir.path())
        .expect("RawValue, ArcSwap, tokio::fs, L0 std::fs, and cfg(test) code pass");
}

#[test]
fn data_hot_parser_invariants_rejects_serde_value_rwlock_catalog_and_blocking_io() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/data/venues/kalshi/Cargo.toml",
        "[package]\nname = \"venue_kalshi\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/venues/kalshi/src/ws.rs",
        concat!(
            "use serde_json::{self, Value};\n",
            "use std::{fs, thread::{self, sleep}};\n",
            "pub struct Bad {\n",
            "    msg: Option<serde_json::Value>,\n",
            "    cat_a: RwLock<CatalogIndex>,\n",
            "    cat_b: Arc<parking_lot::RwLock<crate::catalog::CatalogIndex>>,\n",
            "}\n",
            "pub fn bad() {\n",
            "    let _ = serde_json::from_value::<u32>(Value::Null);\n",
            "    let _ = std::fs::read;\n",
            "    std::thread::sleep(d);\n",
            "    thread::sleep(d);\n",
            "    let _ = (fs::read, sleep);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/Cargo.toml",
        "[package]\nname = \"kytrix_client\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/kytrix_client/src/ws/session.rs",
        "pub fn bad_ws(v: serde_json::Value) { let _ = from_value::<u32>(v); }\n",
    );
    write_file(
        dir.path(),
        "crates/data/market_runtime/Cargo.toml",
        "[package]\nname = \"market_runtime\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/market_runtime/src/hub.rs",
        "use std::thread::sleep;\npub fn bad_rt(v: serde_json::Value) { let _ = (v, sleep); }\n",
    );

    let err = audit::run(dir.path()).expect_err("data hot parser invariants must fail");
    assert!(matches!(err, AuditError::Violations { violations: 14 }));
}

#[test]
fn foundation_data_hygiene_invariants_allows_parking_lot_tokio_sync_and_rejects_allow_and_std_locks()
 {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/foundation/transport/Cargo.toml",
        "[package]\nname = \"transport\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/transport/src/lib.rs",
        concat!(
            "use std::sync::Arc;\n",
            "use tokio::sync::{Mutex as AsyncMutex, RwLock as AsyncRwLock};\n",
            "use parking_lot::{Mutex, RwLock};\n",
            "pub fn ok() { let _ = (Arc::new(1), Mutex::new(1), RwLock::new(1), AsyncMutex::new(1), AsyncRwLock::new(1)); }\n",
            "#[cfg(test)]\n",
            "fn test_only_std_lock() { let _ = std::sync::Mutex::new(1); }\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/foundation/transport/src/transport_tests.rs",
        "pub fn ok_test_std_lock() { let _ = (std::sync::Mutex::new(1), std::sync::RwLock::new(1)); }\n",
    );
    audit::run(dir.path())
        .expect("parking_lot, tokio::sync, std::sync::Arc, and test-only std::sync locks pass");

    write_file(
        dir.path(),
        "crates/foundation/transport/src/lib.rs",
        concat!(
            "#![allow(dead_code)]\n",
            "use std::sync::{Arc, Mutex};\n",
            "use std::{io, sync::{RwLock}};\n",
            "#[allow(clippy::too_many_arguments)]\n",
            "pub fn bad_fn() { let _ = (std::sync::Mutex::new(1), std::sync::RwLock::new(2), Arc::new(3), Mutex::new(4), RwLock::new(5), io::ErrorKind::Other); }\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/data/data_core/Cargo.toml",
        "[package]\nname = \"data_core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/data/data_core/src/data_core_tests.rs",
        "#[cfg_attr(test, allow(unused))]\n#[test]\nfn bad_allow_in_tests() {}\n",
    );
    write_file(
        dir.path(),
        "crates/data/data_core/benches/perf_gate.rs",
        "#[allow(unused)]\nfn main() {}\n",
    );

    let err = audit::run(dir.path()).expect_err("foundation/data hygiene invariants must fail");
    assert!(matches!(err, AuditError::Violations { violations: 8 }));
}

#[test]
fn ban_legacy_canvas_backdrop_rejects_legacy_symbols_in_prod_and_tests() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/theme.rs",
        "pub fn ok() { let _ = (SurfaceRole::WindowBackdrop, WindowBackdropMode::Opaque, WindowBackdropRoot, WINDOW_BACKDROP_RAW_BLUR_ALPHA); }\n",
    );
    audit::run(dir.path()).expect("WindowBackdrop symbols pass ban-legacy-canvas-backdrop");

    write_file(
        dir.path(),
        "crates/ui/src/theme.rs",
        concat!(
            "pub fn bad_prod() {\n",
            "    let _ = (SurfaceRole::Canvas, CanvasBackdropMode::Opaque, CanvasBackdropModeChanged);\n",
            "    let _ = (CanvasRoot, resolved_canvas_color, CANVAS_RAW_BLUR_ALPHA, canvas_raw_blur);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/tests/integration.rs",
        concat!(
            "#[test]\n",
            "fn bad_test() {\n",
            "    let _ = (apply_canvas_theme, canvas_backdrop_mode, set_canvas_backdrop_mode, canvas_background_rgb);\n",
            "}\n",
        ),
    );
    let err = audit::run(dir.path()).expect_err("legacy canvas backdrop symbols must fail");
    assert!(matches!(err, AuditError::Violations { violations: 11 }));
}

#[test]
fn macos_metal_entry_parity_validates_pso_specs_against_metal_shaders() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/pipeline.rs",
        "const PSO_SPECS: [(&str, &str); 1] = [(\"vs_canvas\", \"fs_canvas\")];\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/shaders/canvas.metal",
        concat!(
            "vertex CanvasVsOut vs_canvas(uint vi [[vertex_id]]) { return CanvasVsOut{}; }\n",
            "fragment float4 fs_canvas(CanvasVsOut input [[stage_in]]) { return float4(1.0); }\n",
        ),
    );
    audit::run(dir.path()).expect("matching Metal PSO entries pass");

    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/pipeline.rs",
        "const PSO_SPECS: [(&str, &str); 1] = [(\"vs_missing\", \"fs_missing\")];\n",
    );
    let err = audit::run(dir.path()).expect_err("mismatched Metal PSO entries must fail");
    assert!(matches!(err, AuditError::Violations { violations: 2 }));
}

#[test]
fn ban_ui_kit_and_control_surfaces_invariants_reject_violations() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/theme.rs",
        concat!(
            "fn build_surfaces() -> [VisualStyle; 2] {\n",
            "    [v().with_background(p.glass_panel).with_border(px(1.0), p.rim), v().with_background(p.section_card)]\n",
            "}\n",
            "fn build_control_surfaces() -> [VisualStyle; 2] {\n",
            "    [v().with_background(p.input_well), v().with_background(p.control)]\n",
            "}\n",
        ),
    );
    audit::run(dir.path()).expect("clean control surfaces and absent ui::kit pass");

    write_file(
        dir.path(),
        "crates/ui/src/theme.rs",
        concat!(
            "fn build_control_surfaces() -> [VisualStyle; 2] {\n",
            "    [v().with_backdrop_blur(px(8.0)).with_border(px(1.0), p.rim), v()]\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/src/kit/mod.rs",
        "pub mod interactive;\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/finance/mod.rs",
        "pub mod gauge;\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/src/lib.rs",
        "use ui::kit::interactive::wire_click_handler;\nuse ui::finance::gauge::ArcGauge;\n",
    );
    let err = audit::run(dir.path())
        .expect_err("ui::kit, ui::finance, and bordered/blurred control surfaces must fail");
    assert!(matches!(err, AuditError::Violations { violations: 6 }));
}

#[test]
fn ban_upper_duplicated_primitives_enforces_capability_and_primitive_boundaries() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/kytrix/src/app/desktop.rs",
        "pub fn ok(ctx: &Ctx) { let _ = ctx.canvas_capability(); }\n",
    );
    write_file(
        dir.path(),
        "crates/widget/src/headless/harness.rs",
        "pub fn ok(h: &H, r: &mut R) { let c = h.canvas_capability(); r.register_canvas_widget(c); }\n",
    );
    write_file(
        dir.path(),
        "crates/widget/src/registry.rs",
        "pub fn register_canvas_widget() {}\n",
    );
    write_file(
        dir.path(),
        "crates/widget_registry/src/catalogue.rs",
        "pub fn build(r: &mut R, c: Cap) { r.register_canvas_widget(c); }\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/candlestick/src/overlay.rs",
        "pub fn ok(ctx: &mut Ctx, c: Cap) { let _ = ctx.mount_canvas(CanvasContent::default(), c); }\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/tests/integration/main.rs",
        "pub fn ok_test(h: &H) { let _ = (h.canvas_capability(), FixedBoxText, PARK_OFFSCREEN_Y, mount_user_silhouette, CanvasContent); }\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/src/app/shell_tests.rs",
        "pub fn ok_unit(h: &H) { let _ = (h.canvas_capability(), mount_canvas, CanvasContent); }\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/news/src/view.rs",
        "pub fn ok() {}\n#[cfg(test)]\nfn cfg_test_exempt() { let _ = (FixedBoxText, PARK_OFFSCREEN_Y, mount_user_silhouette, canvas_capability(), register_canvas_widget); }\n",
    );
    audit::run(dir.path()).expect("authorized capability sites and test scopes pass");

    write_file(
        dir.path(),
        "crates/widgets/watchlist/src/view.rs",
        "pub fn bad() { let _ = (FixedBoxText, PARK_OFFSCREEN_Y, mount_user_silhouette); }\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/src/app/shell.rs",
        "pub fn bad(h: &H, r: &mut R) { let c = h.canvas_capability(); r.register_canvas_widget(c); }\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/news/src/view.rs",
        "pub fn bad(h: &H, r: &mut R) { let c = h.canvas_capability(); r.register_canvas_widget(c); }\n",
    );
    write_file(
        dir.path(),
        "crates/kytrix/src/chrome/kytrix_popover.rs",
        "pub fn bad() { let _ = (mount_canvas, create_canvas, set_canvas, CanvasContent); }\n",
    );
    let err = audit::run(dir.path())
        .expect_err("duplicated primitives and unauthorized canvas capability usage must fail");
    assert!(matches!(err, AuditError::Violations { violations: 11 }));
}

#[test]
fn live_workspace_passes_all_audit_checks() {
    let xtask_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = xtask_dir.parent().expect("workspace root");
    audit::run(root).expect("live repository passes all 24 audit checks");
}
