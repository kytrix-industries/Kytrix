use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use accesskit::ActionRequest;
use smol_str::SmolStr;

use crate::{
    animation::MotionTable,
    app::{App, Window},
    color::Color,
    context::{UiContext, WindowBackdropRoot},
    controls::{
        icon::{Icon, IconName},
        surface::GlassPanel,
    },
    error::{PlatformError, RenderError},
    event::{EditorImeSnapshot, InputKind, KeyCode, KeyState, Modifiers, WindowBackdropMode},
    headless::{
        HeadlessApp, HeadlessBackend, HeadlessRenderer, HostIsolationGuard, RenderStats, RgbaImage,
    },
    math::{LogicalPoint, LogicalSize, ScaleFactor, px},
    platform::{
        host::{is_allowed_external_url, open_external_url, open_external_url_cmd},
        types::{ChromeLayout, Clipboard, PlatformHost},
    },
    reactive::ReactiveRuntime,
    render::types::{BackendMode, RenderDamage, RendererBackend},
    runtime::{
        desktop::{DesktopApp, resolve_effective_backdrop_mode},
        types::{
            ChromeRegions, Dispatcher, HostCommand, RuntimeContext, WindowConfig, WindowDelegate,
        },
    },
    scene::DisplayList,
    style::{Cursor, LayoutStyle, VisualStyle},
    text::{
        atlas::{AtlasKind, GlyphAtlas},
        edit::TextEditor,
        shaper::{TextContent, TextShaper, TextStyle, UnitGlyphMetrics},
    },
    theme::{TextRole, Theme},
    tree::{FocusPolicy, NodeId, TextNodeId},
};

struct ScriptedHost {
    disp: Dispatcher,
    step: usize,
    size: LogicalSize,
    scale: ScaleFactor,
    minimized: bool,
    close_req: bool,
    modal_steps: u8,
}

impl PlatformHost for ScriptedHost {
    fn size(&self) -> LogicalSize {
        self.size
    }
    fn scale_factor(&self) -> ScaleFactor {
        self.scale
    }
    fn refresh_rate_hz(&self) -> f64 {
        60.0
    }
    fn is_maximized(&self) -> bool {
        false
    }
    fn is_minimized(&self) -> bool {
        self.minimized
    }
    fn close_requested(&self) -> bool {
        self.close_req
    }
    fn uses_macos_chrome(&self) -> bool {
        false
    }
    fn dispatcher(&self) -> Dispatcher {
        self.disp.clone()
    }
    fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
        Box::new(String::new())
    }
    fn set_clipboard_text(&mut self, _: &str) -> Result<(), PlatformError> {
        Ok(())
    }
    fn open_external_url(&mut self, _: &str) {}
    fn set_title(&mut self, _: &str) {}
    fn set_dark_mode(&mut self, _: bool) {}
    fn set_cursor(&mut self, _: Cursor) {}
    fn set_chrome_layout(&mut self, _: ChromeLayout) {}
    fn sync_ime_state(&mut self, _: Option<&EditorImeSnapshot>) {}
    fn sync_a11y(&mut self, _: &mut Window) {}
    fn drain_inputs(&mut self) -> Vec<InputKind> {
        self.step += 1;
        match self.step {
            1 => vec![InputKind::WindowScaleChanged {
                scale: ScaleFactor::new(1.5),
            }],
            2 => vec![
                InputKind::WindowResized {
                    size: LogicalSize::new(px(320.0), px(240.0)),
                    scale: ScaleFactor::ONE,
                },
                InputKind::WindowScaleChanged {
                    scale: ScaleFactor::new(1.25),
                },
            ],
            3 => {
                self.minimized = true;
                Vec::new()
            }
            4 => {
                self.minimized = false;
                Vec::new()
            }
            _ => {
                self.close_req = true;
                vec![InputKind::CloseRequested]
            }
        }
    }
    fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
        if self.step == 1 {
            vec![ActionRequest {
                action: accesskit::Action::Focus,
                target_tree: accesskit::TreeId::ROOT,
                target_node: accesskit::NodeId(0),
                data: None,
            }]
        } else {
            Vec::new()
        }
    }
    fn pump(&mut self) -> bool {
        true
    }
    fn pump_with_modal_step(
        &mut self,
        on_modal_step: &mut dyn FnMut(
            &mut dyn PlatformHost,
        ) -> Result<(), crate::error::EngineError>,
    ) -> Result<bool, crate::error::EngineError> {
        if self.modal_steps > 0 {
            self.modal_steps -= 1;
            if self.modal_steps == 0 {
                self.close_req = true;
            }
            on_modal_step(self)?;
        }
        Ok(self.pump())
    }
    fn minimize(&mut self) {}
    fn toggle_maximize(&mut self) {}
    fn close(&mut self) {}
    fn wait_for_next_frame(&mut self, _: bool, _: f64) {}
}

struct OkMockRenderer;

impl RendererBackend for OkMockRenderer {
    fn backend_name(&self) -> &'static str {
        "mock"
    }
    fn completed_fence(&self) -> u64 {
        1
    }
    fn render_frame(
        &mut self,
        _: &DisplayList,
        _: &MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Ok(RenderStats::default())
    }
    fn render_motion_only(
        &mut self,
        dl: &DisplayList,
        m: &MotionTable,
        a: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        self.render_frame(dl, m, a)
    }
    fn set_frame_damage(&mut self, _: RenderDamage) {}
    fn set_in_modal_loop(&mut self, _: bool) {}
    fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
        Ok(())
    }
    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::NoAdapter)
    }
}

struct ErrMockRenderer;

impl RendererBackend for ErrMockRenderer {
    fn backend_name(&self) -> &'static str {
        "mock-render-err"
    }
    fn completed_fence(&self) -> u64 {
        0
    }
    fn render_frame(
        &mut self,
        _: &DisplayList,
        _: &MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Err(RenderError::NoAdapter)
    }
    fn render_motion_only(
        &mut self,
        _: &DisplayList,
        _: &MotionTable,
        _: &mut GlyphAtlas,
    ) -> Result<RenderStats, RenderError> {
        Err(RenderError::NoAdapter)
    }
    fn set_frame_damage(&mut self, _: RenderDamage) {}
    fn set_in_modal_loop(&mut self, _: bool) {}
    fn resize_surface(&mut self, _: u32, _: u32) -> Result<(), RenderError> {
        Ok(())
    }
    fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
        Ok(())
    }
    fn readback(&mut self) -> Result<RgbaImage, RenderError> {
        Err(RenderError::NoAdapter)
    }
}

struct CmdMockDelegate {
    cmds: Vec<HostCommand>,
}

impl WindowDelegate for CmdMockDelegate {
    fn mount(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {}
    fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
        true
    }
    fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
        false
    }
    fn drain_host_commands(&mut self) -> Vec<HostCommand> {
        std::mem::take(&mut self.cmds)
    }
    fn chrome_regions(&self, _: &Window) -> ChromeRegions {
        ChromeRegions::default()
    }
    fn current_cursor(&self) -> Cursor {
        Cursor::Default
    }
    fn set_maximized(&mut self, _: bool) {}
    fn shutdown(&mut self) {}
}

#[test]
fn external_url_dispatcher_and_error_conversions() {
    let isolation = HostIsolationGuard::enter();

    assert!(!is_allowed_external_url(""));
    assert!(!is_allowed_external_url("   "));
    assert!(!is_allowed_external_url("https://example.invalid/a\nb"));
    assert!(!is_allowed_external_url("file:///etc/passwd"));
    assert!(is_allowed_external_url("http://example.invalid"));
    assert!(is_allowed_external_url("https://example.invalid"));

    let (expected_prog, expected_args) = open_external_url_cmd("https://example.invalid");
    open_external_url("");
    assert!(isolation.take_captured_spawns().is_empty());
    open_external_url("https://example.invalid");
    let captured = isolation.take_captured_spawns();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].0, expected_prog);
    assert_eq!(
        captured[0].1,
        expected_args
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>()
    );

    let clip_err = PlatformError::from(platform_clipboard::error::ClipboardError(
        SmolStr::new_static("c"),
    ));
    assert_eq!(clip_err, PlatformError::Clipboard(SmolStr::new_static("c")));
    let init_err = PlatformError::from(platform_desktop_window::error::WindowError::Init(
        SmolStr::new_static("i"),
    ));
    assert_eq!(init_err, PlatformError::Init(SmolStr::new_static("i")));
    let win_err = PlatformError::from(platform_desktop_window::error::WindowError::WindowCreate(
        SmolStr::new_static("w"),
    ));
    assert_eq!(
        win_err,
        PlatformError::WindowCreate(SmolStr::new_static("w"))
    );

    let disp = Dispatcher::new();
    let b0 = disp.has_pending();
    disp.post(|| {});
    let b1 = disp.has_pending();
    let ran = disp.run_pending();
    disp.post(|| {});
    disp.attach_waker(Arc::new(|| {}));
    let _ = disp.run_pending();
    assert!(!b0);
    assert!(b1);
    assert_eq!(ran, 1);
    assert!(!disp.has_pending());
}

#[test]
fn desktop_app_host_commands_modal_steps_and_timer_wake() {
    let _isolation = HostIsolationGuard::enter();
    let cfg = WindowConfig::default();

    let mut host = ScriptedHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 0,
    };
    assert!(!host.is_in_modal_loop());
    assert_eq!(host.window_backdrop_mode(), WindowBackdropMode::Opaque);
    assert!(host.pending_geometry().is_none());
    host.hold_before_input_sample(1.0, false);
    host.reveal_after_first_present();
    let _ = host.take_clipboard();

    let mut r = OkMockRenderer;
    assert!(!r.will_reconfigure_on_resize(1, 1));
    assert!(!r.supports_translucent_surface());
    assert_eq!(r.backend_name(), "mock");
    assert_eq!(r.completed_fence(), 1);
    r.set_frame_damage(RenderDamage::Full);
    r.set_in_modal_loop(false);
    assert!(r.resize_surface(1, 1).is_ok());
    assert!(r.trim_idle_resources().is_ok());
    assert!(r.readback().is_err());
    assert!(
        r.render_motion_only(
            &DisplayList::default(),
            &MotionTable::default(),
            &mut GlyphAtlas::new(64, 1),
        )
        .is_ok()
    );

    let mut del = CmdMockDelegate {
        cmds: vec![
            HostCommand::OpenUrl(SmolStr::new_static("")),
            HostCommand::CopyClipboard(SmolStr::new_static("x")),
            HostCommand::Minimize,
            HostCommand::ToggleMaximize,
            HostCommand::SetTitle(SmolStr::new_static("t")),
            HostCommand::SetDarkMode(true),
        ],
    };
    assert!(
        DesktopApp::run_with_host_trim(&mut host, &mut r, &cfg, &mut del, Duration::ZERO).is_ok()
    );

    struct WaitResizeHost {
        disp: Dispatcher,
        step: usize,
        pump_ok: bool,
    }
    impl PlatformHost for WaitResizeHost {
        fn size(&self) -> LogicalSize {
            LogicalSize::new(px(300.0), px(200.0))
        }
        fn scale_factor(&self) -> ScaleFactor {
            ScaleFactor::ONE
        }
        fn refresh_rate_hz(&self) -> f64 {
            60.0
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            false
        }
        fn close_requested(&self) -> bool {
            false
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn dispatcher(&self) -> Dispatcher {
            self.disp.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _: &str) {}
        fn set_title(&mut self, _: &str) {}
        fn set_dark_mode(&mut self, _: bool) {}
        fn set_cursor(&mut self, _: Cursor) {}
        fn set_chrome_layout(&mut self, _: ChromeLayout) {}
        fn sync_ime_state(&mut self, _: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, _: &mut Window) {}
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            self.step += 1;
            if self.step == 1 {
                vec![
                    InputKind::WindowResized {
                        size: LogicalSize::new(px(320.0), px(240.0)),
                        scale: ScaleFactor::ONE,
                    },
                    InputKind::WindowScaleChanged {
                        scale: ScaleFactor::new(1.25),
                    },
                ]
            } else if self.step == 2 {
                vec![InputKind::PointerMove {
                    position: LogicalPoint::new(px(5.0), px(5.0)),
                    modifiers: Modifiers::empty(),
                }]
            } else if self.step == 3 {
                Vec::new()
            } else {
                self.pump_ok = false;
                Vec::new()
            }
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            Vec::new()
        }
        fn pump(&mut self) -> bool {
            self.pump_ok
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {}
        fn wait_for_next_frame(&mut self, _: bool, _: f64) {}
    }

    struct TimerDel {
        box_n: Option<NodeId>,
    }
    impl WindowDelegate for TimerDel {
        fn mount(&mut self, w: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {
            let b = w
                .create_box(
                    w.root(),
                    LayoutStyle::default().size(px(100.0), px(100.0)),
                    VisualStyle::default(),
                )
                .expect("b");
            w.set_tooltip(b, Some("hover".into()));
            self.box_n = Some(b);
        }
        fn handle_input(
            &mut self,
            w: &mut Window,
            _: &mut ReactiveRuntime,
            ev: &InputKind,
        ) -> bool {
            w.handle_input(ev).handled
        }
        fn tick(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            false
        }
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn shutdown(&mut self) {}
    }

    let mut host2 = WaitResizeHost {
        disp: Dispatcher::new(),
        step: 0,
        pump_ok: true,
    };
    let mut del2 = TimerDel { box_n: None };
    assert!(
        DesktopApp::run_with_host_trim(
            &mut host2,
            &mut r,
            &cfg,
            &mut del2,
            Duration::from_millis(500)
        )
        .is_ok()
    );
    assert!(host2.set_clipboard_text("x").is_ok());
    host2.open_external_url("");
    host2.set_title("t");
    host2.minimize();
    host2.toggle_maximize();
    host2.close();

    let mut re = ErrMockRenderer;
    assert_eq!(re.backend_name(), "mock-render-err");
    assert_eq!(re.completed_fence(), 0);
    assert!(re.readback().is_err());
    re.set_frame_damage(RenderDamage::Full);
    re.set_in_modal_loop(false);
    assert!(re.resize_surface(1, 1).is_ok());
    assert!(re.trim_idle_resources().is_ok());
    assert!(
        re.render_motion_only(
            &DisplayList::default(),
            &MotionTable::default(),
            &mut GlyphAtlas::new(64, 1),
        )
        .is_err()
    );

    let mut host_re = ScriptedHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 0,
    };
    let mut del_re = CmdMockDelegate { cmds: Vec::new() };
    assert!(
        DesktopApp::run_with_host_trim(&mut host_re, &mut re, &cfg, &mut del_re, Duration::ZERO)
            .is_err()
    );

    let mut host3 = ScriptedHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 0,
    };
    let mut del3 = CmdMockDelegate {
        cmds: vec![HostCommand::CloseWindow],
    };
    assert!(
        DesktopApp::run_with_host_trim(&mut host3, &mut r, &cfg, &mut del3, Duration::ZERO).is_ok()
    );

    let mut host_modal = ScriptedHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 2,
    };
    let mut del_modal = CmdMockDelegate { cmds: Vec::new() };
    assert!(
        DesktopApp::run_with_host_trim(
            &mut host_modal,
            &mut r,
            &cfg,
            &mut del_modal,
            Duration::ZERO
        )
        .is_ok()
    );

    let mut host_modal_err = ScriptedHost {
        disp: Dispatcher::new(),
        step: 0,
        size: LogicalSize::new(px(300.0), px(200.0)),
        scale: ScaleFactor::ONE,
        minimized: false,
        close_req: false,
        modal_steps: 2,
    };
    let mut del_modal_err = CmdMockDelegate { cmds: Vec::new() };
    assert!(
        DesktopApp::run_with_host_trim(
            &mut host_modal_err,
            &mut re,
            &cfg,
            &mut del_modal_err,
            Duration::ZERO,
        )
        .is_err()
    );
}

#[test]
fn desktop_app_close_resize_trim_errors_and_ewma_pacing() {
    struct DesktopMockHost {
        size: LogicalSize,
        scale: ScaleFactor,
        close_requested: bool,
        refresh_hz: f64,
        refresh_hz_steps: VecDeque<f64>,
        close_steps: VecDeque<bool>,
        dispatcher: Dispatcher,
        pump_steps: VecDeque<bool>,
        sleep_per_wait_ms: u64,
        input_batches: VecDeque<Vec<InputKind>>,
        waits: Vec<(bool, f64)>,
        hold_samples: Vec<f64>,
    }

    impl DesktopMockHost {
        fn new() -> Self {
            Self {
                size: LogicalSize::new(px(640.0), px(400.0)),
                scale: ScaleFactor::new(1.25),
                close_requested: false,
                refresh_hz: 60.0,
                refresh_hz_steps: VecDeque::new(),
                close_steps: VecDeque::new(),
                dispatcher: Dispatcher::new(),
                pump_steps: VecDeque::new(),
                sleep_per_wait_ms: 0,
                input_batches: VecDeque::new(),
                waits: Vec::new(),
                hold_samples: Vec::new(),
            }
        }
    }

    impl PlatformHost for DesktopMockHost {
        fn size(&self) -> LogicalSize {
            self.size
        }
        fn scale_factor(&self) -> ScaleFactor {
            self.scale
        }
        fn refresh_rate_hz(&self) -> f64 {
            self.refresh_hz
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            false
        }
        fn close_requested(&self) -> bool {
            self.close_requested
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn dispatcher(&self) -> Dispatcher {
            self.dispatcher.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _text: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _url: &str) {}
        fn set_title(&mut self, _title: &str) {}
        fn set_dark_mode(&mut self, _dark: bool) {}
        fn set_cursor(&mut self, _cursor: Cursor) {}
        fn set_chrome_layout(&mut self, _chrome: ChromeLayout) {}
        fn sync_ime_state(&mut self, _snapshot: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, window: &mut Window) {
            let _ = window.build_a11y_update();
        }
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            self.input_batches.pop_front().unwrap_or_default()
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            Vec::new()
        }
        fn pump(&mut self) -> bool {
            self.dispatcher.run_pending();
            if let Some(hz) = self.refresh_hz_steps.pop_front() {
                self.refresh_hz = hz;
            }
            if let Some(cr) = self.close_steps.pop_front() {
                self.close_requested = cr;
            }
            self.pump_steps.pop_front().unwrap_or(false)
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {}
        fn hold_before_input_sample(&mut self, ewma_frame_ms: f64, _will_reconfigure_resize: bool) {
            self.hold_samples.push(ewma_frame_ms);
        }
        fn wait_for_next_frame(&mut self, active: bool, wait_ms: f64) {
            self.waits.push((active, wait_ms));
            if self.sleep_per_wait_ms > 0 {
                std::thread::sleep(Duration::from_millis(self.sleep_per_wait_ms));
            }
        }
    }

    struct DesktopMockRenderer {
        renders: usize,
        fence: u64,
        fail_resize: bool,
        fail_trim: bool,
        gpu_time_us: f64,
    }

    impl DesktopMockRenderer {
        fn new() -> Self {
            Self {
                renders: 0,
                fence: 0,
                fail_resize: false,
                fail_trim: false,
                gpu_time_us: 0.0,
            }
        }
    }

    impl RendererBackend for DesktopMockRenderer {
        fn backend_name(&self) -> &'static str {
            "mock"
        }
        fn resize_surface(&mut self, _w: u32, _h: u32) -> Result<(), RenderError> {
            if self.fail_resize {
                return Err(RenderError::Surface("resize fail".into()));
            }
            Ok(())
        }
        fn trim_idle_resources(&mut self) -> Result<(), RenderError> {
            if self.fail_trim {
                return Err(RenderError::Surface("trim fail".into()));
            }
            Ok(())
        }
        fn last_gpu_time_us(&self) -> f64 {
            self.gpu_time_us
        }
        fn render_frame(
            &mut self,
            _dl: &DisplayList,
            _motion: &MotionTable,
            _atlas: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.renders += 1;
            self.fence += 1;
            Ok(RenderStats {
                draw_calls: 1,
                backend_name: "mock",
                ..Default::default()
            })
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::Readback("mock".into()))
        }
        fn completed_fence(&self) -> u64 {
            self.fence
        }
    }

    struct CloseMockDelegate {
        shutdown_called: bool,
        animating_batches: VecDeque<bool>,
        inputs_seen: usize,
    }

    impl CloseMockDelegate {
        fn new() -> Self {
            Self {
                shutdown_called: false,
                animating_batches: VecDeque::new(),
                inputs_seen: 0,
            }
        }
    }

    impl WindowDelegate for CloseMockDelegate {
        fn mount(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            ctx: &RuntimeContext,
        ) {
            assert!(!ctx.uses_macos_chrome());
            assert_eq!(std::mem::size_of_val(&ctx.canvas_capability()), 0);
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            self.inputs_seen += 1;
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            self.animating_batches.pop_front().unwrap_or(false)
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Pointer
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {
            self.shutdown_called = true;
        }
    }

    let mut host = DesktopMockHost::new();
    host.pump_steps.extend([true, true]);
    host.close_steps.extend([false, true]);
    host.input_batches.push_back(vec![]);
    host.input_batches.push_back(vec![
        InputKind::Key {
            code: KeyCode::Tab,
            state: KeyState::Down,
            modifiers: Modifiers::empty(),
            repeat: false,
            text: None,
        },
        InputKind::CloseRequested,
    ]);
    let mut delegate = CloseMockDelegate::new();
    delegate.animating_batches.push_back(true);
    let mut renderer = DesktopMockRenderer::new();
    DesktopApp::run_with_host(
        &mut host,
        &mut renderer,
        &WindowConfig::default(),
        &mut delegate,
    )
    .unwrap();
    assert!(delegate.shutdown_called);
    assert_eq!(delegate.inputs_seen, 2);
    assert!(host.hold_samples.is_empty());
    assert!(host.set_clipboard_text("x").is_ok());
    host.open_external_url("");
    host.set_title("t");
    host.set_dark_mode(true);
    host.minimize();
    host.toggle_maximize();
    host.close();
    assert_eq!(renderer.backend_name(), "mock");
    assert!(renderer.completed_fence() > 0);
    assert!(renderer.readback().is_err());
    assert!(renderer.trim_idle_resources().is_ok());
    delegate.set_maximized(false);

    let mut host_empty_close = DesktopMockHost::new();
    host_empty_close.pump_steps.push_back(true);
    host_empty_close.close_requested = true;
    let mut delegate_ec = CloseMockDelegate::new();
    let mut renderer_ec = DesktopMockRenderer::new();
    DesktopApp::run_with_host(
        &mut host_empty_close,
        &mut renderer_ec,
        &WindowConfig::default(),
        &mut delegate_ec,
    )
    .unwrap();
    assert!(delegate_ec.shutdown_called);
    assert_eq!(renderer_ec.renders, 0);

    let mut host_rs = DesktopMockHost::new();
    host_rs.pump_steps.push_back(true);
    host_rs
        .input_batches
        .push_back(vec![InputKind::WindowResized {
            size: LogicalSize::new(px(800.0), px(500.0)),
            scale: ScaleFactor::ONE,
        }]);
    let mut delegate_rs = CloseMockDelegate::new();
    let mut renderer_rs = DesktopMockRenderer::new();
    renderer_rs.fail_resize = true;
    assert!(
        DesktopApp::run_with_host(
            &mut host_rs,
            &mut renderer_rs,
            &WindowConfig::default(),
            &mut delegate_rs,
        )
        .is_err()
    );

    let mut host_tr = DesktopMockHost::new();
    host_tr.sleep_per_wait_ms = 20;
    host_tr.pump_steps.extend([true, true]);
    host_tr
        .input_batches
        .push_back(vec![InputKind::WindowResized {
            size: LogicalSize::new(px(900.0), px(500.0)),
            scale: ScaleFactor::ONE,
        }]);
    host_tr.input_batches.push_back(Vec::new());
    let mut delegate_tr = CloseMockDelegate::new();
    delegate_tr.animating_batches.push_back(true);
    let mut renderer_tr = DesktopMockRenderer::new();
    renderer_tr.fail_trim = true;
    assert!(
        DesktopApp::run_with_host_trim(
            &mut host_tr,
            &mut renderer_tr,
            &WindowConfig::default(),
            &mut delegate_tr,
            Duration::from_millis(10),
        )
        .is_err()
    );

    struct CaretAndDispatchDelegate {
        dispatcher: Option<Dispatcher>,
        tick_count: usize,
        dispatched_ran: Arc<AtomicBool>,
    }

    impl WindowDelegate for CaretAndDispatchDelegate {
        fn mount(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            ctx: &RuntimeContext,
        ) {
            self.dispatcher = Some(ctx.dispatcher().clone());
            let r = window.root();
            let ed = window
                .create_text(
                    r,
                    TextNodeId(1),
                    LayoutStyle::default().size(px(160.0), px(24.0)),
                    VisualStyle::default(),
                    TextContent::plain("abc"),
                )
                .unwrap();
            window.set_focus_policy(ed, FocusPolicy::TabStop);
            window.insert_editor(ed, TextEditor::with_text("abc"));
            window.focus_node(ed, false);
        }
        fn handle_input(
            &mut self,
            window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            input: &InputKind,
        ) -> bool {
            window.handle_input(input).handled
        }
        fn tick(
            &mut self,
            _window: &mut Window,
            _reactive: &mut ReactiveRuntime,
            _dt_s: f64,
        ) -> bool {
            self.tick_count += 1;
            if self.tick_count == 2
                && let Some(d) = self.dispatcher.as_ref()
            {
                let flag = Arc::clone(&self.dispatched_ran);
                d.post(move || {
                    flag.store(true, Ordering::SeqCst);
                });
            }
            self.tick_count <= 3
        }
        fn chrome_regions(&self, _window: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _maximized: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {}
    }

    let mut host2 = DesktopMockHost::new();
    host2
        .pump_steps
        .extend([true, true, true, true, true, false]);
    host2
        .refresh_hz_steps
        .extend([60.0, 120.0, 120.0, 120.0, 120.0]);
    host2.input_batches.push_back(vec![InputKind::PointerLeave]);
    host2.input_batches.resize(5, Vec::new());

    let flag = Arc::new(AtomicBool::new(false));
    let mut delegate2 = CaretAndDispatchDelegate {
        dispatcher: None,
        tick_count: 0,
        dispatched_ran: Arc::clone(&flag),
    };
    let mut renderer2 = DesktopMockRenderer::new();
    renderer2.gpu_time_us = 12_000.0;

    DesktopApp::run_with_host(
        &mut host2,
        &mut renderer2,
        &WindowConfig::default(),
        &mut delegate2,
    )
    .unwrap();
    delegate2.set_maximized(false);

    assert!(flag.load(Ordering::SeqCst));
    assert!(host2.hold_samples.iter().any(|&ewma| ewma > 2.5));
    assert!(
        host2
            .waits
            .iter()
            .any(|&(active, ms)| active && ms <= 1000.0 / 120.0 + 0.5)
    );
    assert!(
        host2
            .waits
            .iter()
            .any(|&(active, ms)| !active && ms <= 550.0)
    );
}

#[test]
fn deferred_renderer_startup_order_early_close_minimized_and_errors() {
    let _isolation = HostIsolationGuard::enter();
    DesktopApp::prewarm_gpu();

    struct OrderHost {
        disp: Dispatcher,
        events: Rc<RefCell<Vec<&'static str>>>,
        hold_flags: Rc<RefCell<Vec<bool>>>,
        step: u32,
        minimized_on_step: u32,
        pending_geom: Option<(LogicalSize, ScaleFactor)>,
        close_req: bool,
    }
    impl PlatformHost for OrderHost {
        fn size(&self) -> LogicalSize {
            LogicalSize::new(px(400.0), px(300.0))
        }
        fn scale_factor(&self) -> ScaleFactor {
            ScaleFactor::ONE
        }
        fn refresh_rate_hz(&self) -> f64 {
            60.0
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            self.minimized_on_step != 0 && self.step == self.minimized_on_step
        }
        fn close_requested(&self) -> bool {
            self.close_req
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn dispatcher(&self) -> Dispatcher {
            self.disp.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _: &str) {}
        fn set_title(&mut self, _: &str) {}
        fn set_dark_mode(&mut self, _: bool) {}
        fn set_cursor(&mut self, _: Cursor) {}
        fn set_chrome_layout(&mut self, _: ChromeLayout) {}
        fn sync_ime_state(&mut self, _: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, _: &mut Window) {}
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            if let Some((size, scale)) = self.pending_geom.take() {
                return vec![InputKind::WindowResized { size, scale }];
            }
            Vec::new()
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            Vec::new()
        }
        fn pump(&mut self) -> bool {
            self.step += 1;
            if self.step == 2 && self.minimized_on_step == 0 {
                self.pending_geom =
                    Some((LogicalSize::new(px(900.0), px(700.0)), ScaleFactor::ONE));
            }
            if self.step >= 4 {
                self.close_req = true;
            }
            true
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {
            self.close_req = true;
        }
        fn is_in_modal_loop(&self) -> bool {
            self.step == 2 && self.minimized_on_step == 0
        }
        fn pending_geometry(&self) -> Option<(LogicalSize, ScaleFactor)> {
            self.pending_geom
        }
        fn hold_before_input_sample(&mut self, _ewma: f64, will_reconfig: bool) {
            self.hold_flags.borrow_mut().push(will_reconfig);
        }
        fn reveal_after_first_present(&mut self) {
            self.events.borrow_mut().push("reveal");
        }
        fn wait_for_next_frame(&mut self, _: bool, _: f64) {}
    }

    struct OrderRenderer {
        events: Rc<RefCell<Vec<&'static str>>>,
        fail_first: bool,
    }
    impl RendererBackend for OrderRenderer {
        fn backend_name(&self) -> &'static str {
            "OrderMock"
        }
        fn completed_fence(&self) -> u64 {
            1
        }
        fn render_frame(
            &mut self,
            _: &DisplayList,
            _: &MotionTable,
            _: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.events.borrow_mut().push("render_frame");
            Ok(RenderStats {
                backend_name: "OrderMock",
                draw_calls: 1,
                ..Default::default()
            })
        }
        fn render_first_frame(
            &mut self,
            _: &DisplayList,
            _: &MotionTable,
            _: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.events.borrow_mut().push("render_first_frame");
            if self.fail_first {
                return Err(RenderError::Surface("injected first frame fail".into()));
            }
            Ok(RenderStats {
                backend_name: "OrderMock",
                draw_calls: 1,
                ..Default::default()
            })
        }
        fn will_reconfigure_on_resize(&self, width: u32, height: u32) -> bool {
            width > 512 || height > 512
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Ok(RgbaImage {
                width: 1,
                height: 1,
                pixels: vec![0, 0, 0, 255],
            })
        }
    }

    struct OrderDelegate {
        events: Rc<RefCell<Vec<&'static str>>>,
        layout_hits: Rc<RefCell<u32>>,
        early_close: bool,
        animating: bool,
        mutate_on_tick: bool,
    }
    impl WindowDelegate for OrderDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {
            self.events.borrow_mut().push("mount");
            let mut ctx = UiContext::new(window, Theme::dark());
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            let _ = ctx.mount_text(
                root,
                "Startup Order Gate",
                TextRole::Body,
                ctx.theme.palette.text_primary,
                LayoutStyle::default(),
            );
            let hits = Rc::clone(&self.layout_hits);
            ctx.window.on_layout_change(root, move |_, _| {
                *hits.borrow_mut() += 1;
            });
        }
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            false
        }
        fn tick(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.events.borrow_mut().push("tick");
            if self.mutate_on_tick {
                self.mutate_on_tick = false;
                window.set_clear_color(Color::hex(0x222226));
            }
            self.animating
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if self.early_close {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn shutdown(&mut self) {
            self.events.borrow_mut().push("shutdown");
        }
    }

    let cfg = WindowConfig {
        title: String::from("OrderTest"),
        size: LogicalSize::new(px(400.0), px(300.0)),
        min_size: None,
        max_size: None,
        resizable: true,
        borderless_chrome: true,
        dark_mode: true,
        frosted_backdrop: false,
    };
    let events = Rc::new(RefCell::new(Vec::new()));
    let hold_flags = Rc::new(RefCell::new(Vec::new()));
    let layout_hits = Rc::new(RefCell::new(0u32));
    let mut host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::clone(&events),
        hold_flags: Rc::clone(&hold_flags),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    assert!(host.set_clipboard_text("x").is_ok());
    host.open_external_url("https://example.invalid");
    host.set_title("t");
    host.minimize();
    host.toggle_maximize();
    let mut del = OrderDelegate {
        events: Rc::clone(&events),
        layout_hits: Rc::clone(&layout_hits),
        early_close: false,
        animating: true,
        mutate_on_tick: false,
    };
    let ev_mk = Rc::clone(&events);
    DesktopApp::run_with_deferred_renderer(
        &mut host,
        &mut |_, _| {
            ev_mk.borrow_mut().push("make_renderer");
            let mut r = OrderRenderer {
                events: Rc::clone(&ev_mk),
                fail_first: false,
            };
            assert_eq!(r.backend_name(), "OrderMock");
            assert!(!r.will_reconfigure_on_resize(100, 100));
            assert!(r.will_reconfigure_on_resize(100, 600));
            assert!(r.readback().is_ok());
            Ok(r)
        },
        &cfg,
        &mut del,
    )
    .expect("deferred run");
    let seq = events.borrow().clone();
    let idx_mount = seq.iter().position(|&e| e == "mount").expect("mount");
    let idx_mk = seq
        .iter()
        .position(|&e| e == "make_renderer")
        .expect("make_renderer");
    let idx_first = seq
        .iter()
        .position(|&e| e == "render_first_frame")
        .expect("render_first_frame");
    let idx_reveal = seq.iter().position(|&e| e == "reveal").expect("reveal");
    assert!(idx_mount < idx_mk);
    assert!(idx_mk < idx_first);
    assert!(idx_first < idx_reveal);
    assert_eq!(seq.iter().filter(|&&e| e == "reveal").count(), 1);
    assert!(hold_flags.borrow().contains(&true));

    let early_events = Rc::new(RefCell::new(Vec::new()));
    let mut early_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::clone(&early_events),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let mut early_del = OrderDelegate {
        events: Rc::clone(&early_events),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: true,
        animating: false,
        mutate_on_tick: false,
    };
    let early_ev_mk = Rc::clone(&early_events);
    DesktopApp::run_with_deferred_renderer_trim::<OrderRenderer>(
        &mut early_host,
        &mut |_, _| {
            Ok(OrderRenderer {
                events: Rc::clone(&early_ev_mk),
                fail_first: false,
            })
        },
        &cfg,
        &mut early_del,
        Duration::ZERO,
    )
    .expect("early close ok");
    assert!(early_events.borrow().contains(&"shutdown"));
    assert!(!early_events.borrow().contains(&"render_first_frame"));

    let min_events = Rc::new(RefCell::new(Vec::new()));
    let mut unmin_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::clone(&min_events),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 1,
        pending_geom: None,
        close_req: false,
    };
    let mut unmin_del = OrderDelegate {
        events: Rc::clone(&min_events),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: false,
        animating: false,
        mutate_on_tick: false,
    };
    let min_ev_r = Rc::clone(&min_events);
    DesktopApp::run_with_deferred_renderer(
        &mut unmin_host,
        &mut |_, _| {
            Ok(OrderRenderer {
                events: Rc::clone(&min_ev_r),
                fail_first: false,
            })
        },
        &cfg,
        &mut unmin_del,
    )
    .expect("unmin run");
    assert_eq!(
        min_events
            .borrow()
            .iter()
            .filter(|&&e| e == "reveal")
            .count(),
        1
    );

    let mut mk_err_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::new(RefCell::new(Vec::new())),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let mut mk_err_del = OrderDelegate {
        events: Rc::new(RefCell::new(Vec::new())),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: false,
        animating: false,
        mutate_on_tick: false,
    };
    assert!(
        DesktopApp::run_with_deferred_renderer::<OrderRenderer>(
            &mut mk_err_host,
            &mut |_, _| Err(RenderError::NoAdapter),
            &cfg,
            &mut mk_err_del,
        )
        .is_err()
    );

    let mut mut_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::new(RefCell::new(Vec::new())),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let mut_events = Rc::clone(&mut_host.events);
    let mut mut_del = OrderDelegate {
        events: Rc::clone(&mut_events),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: false,
        animating: false,
        mutate_on_tick: true,
    };
    let mut_ev_r = Rc::clone(&mut_events);
    DesktopApp::run_with_deferred_renderer(
        &mut mut_host,
        &mut |_, _| {
            Ok(OrderRenderer {
                events: Rc::clone(&mut_ev_r),
                fail_first: false,
            })
        },
        &cfg,
        &mut mut_del,
    )
    .expect("mutated before frame 1 falls back to step_window");
    assert!(mut_events.borrow().contains(&"render_frame"));

    let mut fail_host = OrderHost {
        disp: Dispatcher::new(),
        events: Rc::new(RefCell::new(Vec::new())),
        hold_flags: Rc::new(RefCell::new(Vec::new())),
        step: 0,
        minimized_on_step: 0,
        pending_geom: None,
        close_req: false,
    };
    let fail_events = Rc::clone(&fail_host.events);
    let mut fail_del = OrderDelegate {
        events: Rc::clone(&fail_events),
        layout_hits: Rc::new(RefCell::new(0)),
        early_close: false,
        animating: false,
        mutate_on_tick: false,
    };
    let fail_ev_r = Rc::clone(&fail_events);
    assert!(
        DesktopApp::run_with_deferred_renderer(
            &mut fail_host,
            &mut |_, _| {
                Ok(OrderRenderer {
                    events: Rc::clone(&fail_ev_r),
                    fail_first: true,
                })
            },
            &cfg,
            &mut fail_del,
        )
        .is_err()
    );

    let mut app_closed = App::new();
    let wid_closed = app_closed.create_window("closed", cfg.size, ScaleFactor::ONE);
    let prep_closed = app_closed
        .prepare_first_frame(wid_closed, 0.0)
        .expect("prepared");
    assert!(app_closed.close_window(wid_closed));
    assert!(app_closed.prepare_first_frame(wid_closed, 0.0).is_none());
    let mut dummy_r = OrderRenderer {
        events: Rc::new(RefCell::new(Vec::new())),
        fail_first: false,
    };
    assert!(
        app_closed
            .submit_prepared_first_frame(wid_closed, 0.0, prep_closed, &mut dummy_r)
            .is_err()
    );
}

#[test]
fn desktop_app_frosted_backdrop_reconciliation_and_runtime_toggle() {
    let _isolation = HostIsolationGuard::enter();

    for requested in [false, true] {
        for supports in [false, true] {
            for host_mode in [
                WindowBackdropMode::Opaque,
                WindowBackdropMode::RawBlur,
                WindowBackdropMode::PreTintedMaterial,
            ] {
                let expected = if requested && supports {
                    host_mode
                } else {
                    WindowBackdropMode::Opaque
                };
                assert_eq!(
                    resolve_effective_backdrop_mode(requested, host_mode, supports),
                    expected
                );
            }
        }
    }

    struct FrostedHost {
        disp: Dispatcher,
        mode: WindowBackdropMode,
        batches: VecDeque<Vec<InputKind>>,
    }
    impl PlatformHost for FrostedHost {
        fn size(&self) -> LogicalSize {
            LogicalSize::new(px(400.0), px(300.0))
        }
        fn scale_factor(&self) -> ScaleFactor {
            ScaleFactor::ONE
        }
        fn refresh_rate_hz(&self) -> f64 {
            60.0
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            false
        }
        fn close_requested(&self) -> bool {
            false
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn window_backdrop_mode(&self) -> WindowBackdropMode {
            self.mode
        }
        fn dispatcher(&self) -> Dispatcher {
            self.disp.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _: &str) {}
        fn set_title(&mut self, _: &str) {}
        fn set_dark_mode(&mut self, _: bool) {}
        fn set_cursor(&mut self, _: Cursor) {}
        fn set_chrome_layout(&mut self, _: ChromeLayout) {}
        fn sync_ime_state(&mut self, _: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, _: &mut Window) {}
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            self.batches.pop_front().unwrap_or_default()
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            Vec::new()
        }
        fn pump(&mut self) -> bool {
            !self.batches.is_empty()
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {}
        fn wait_for_next_frame(&mut self, _: bool, _: f64) {}
    }

    struct FrostedRenderer {
        translucent: bool,
        clear_colors: Rc<RefCell<Vec<Color>>>,
    }
    impl RendererBackend for FrostedRenderer {
        fn backend_name(&self) -> &'static str {
            "FrostedMock"
        }
        fn supports_translucent_surface(&self) -> bool {
            self.translucent
        }
        fn completed_fence(&self) -> u64 {
            1
        }
        fn render_frame(
            &mut self,
            dl: &DisplayList,
            _: &MotionTable,
            _: &mut GlyphAtlas,
        ) -> Result<RenderStats, RenderError> {
            self.clear_colors.borrow_mut().push(dl.clear_color);
            Ok(RenderStats {
                backend_name: "FrostedMock",
                draw_calls: 1,
                ..Default::default()
            })
        }
        fn readback(&mut self) -> Result<RgbaImage, RenderError> {
            Err(RenderError::NoAdapter)
        }
    }

    struct FrostedDelegate {
        theme: Arc<Theme>,
        mount_modes: Vec<WindowBackdropMode>,
        tick_clears: Vec<(WindowBackdropMode, Color)>,
    }
    impl WindowDelegate for FrostedDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: &RuntimeContext) {
            self.mount_modes.push(window.window_backdrop_mode());
            let mut ctx = UiContext::new(window, Arc::clone(&self.theme));
            let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().column());
            GlassPanel::new().mount(&mut ctx, root);
        }
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            false
        }
        fn tick(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.tick_clears
                .push((window.window_backdrop_mode(), window.clear_color()));
            false
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            Vec::new()
        }
        fn shutdown(&mut self) {}
    }

    let theme = Theme::dark();
    let cfg = WindowConfig {
        frosted_backdrop: true,
        ..WindowConfig::default()
    };

    let mut host_ok = FrostedHost {
        disp: Dispatcher::new(),
        mode: WindowBackdropMode::PreTintedMaterial,
        batches: VecDeque::from([
            vec![InputKind::WindowFocusChanged { focused: false }],
            vec![InputKind::WindowBackdropModeChanged(
                WindowBackdropMode::Opaque,
            )],
            vec![InputKind::WindowBackdropModeChanged(
                WindowBackdropMode::RawBlur,
            )],
            vec![InputKind::WindowBackdropModeChanged(
                WindowBackdropMode::PreTintedMaterial,
            )],
            vec![InputKind::CloseRequested],
        ]),
    };
    let clears_ok = Rc::new(RefCell::new(Vec::new()));
    let mut del_ok = FrostedDelegate {
        theme: Arc::clone(&theme),
        mount_modes: Vec::new(),
        tick_clears: Vec::new(),
    };
    let clears_ok_mk = Rc::clone(&clears_ok);
    DesktopApp::run_with_deferred_renderer(
        &mut host_ok,
        &mut |_, _| {
            Ok(FrostedRenderer {
                translucent: true,
                clear_colors: Rc::clone(&clears_ok_mk),
            })
        },
        &cfg,
        &mut del_ok,
    )
    .expect("frosted ok run");
    assert_eq!(
        del_ok.mount_modes,
        vec![WindowBackdropMode::PreTintedMaterial]
    );
    assert_eq!(
        del_ok.tick_clears,
        vec![
            (WindowBackdropMode::PreTintedMaterial, Color::TRANSPARENT),
            (WindowBackdropMode::Opaque, theme.palette.window_backdrop),
            (
                WindowBackdropMode::RawBlur,
                theme.palette.window_backdrop_raw_blur
            ),
            (WindowBackdropMode::PreTintedMaterial, Color::TRANSPARENT),
        ]
    );
    assert_eq!(
        *clears_ok.borrow(),
        vec![
            Color::TRANSPARENT,
            theme.palette.window_backdrop,
            theme.palette.window_backdrop_raw_blur,
            Color::TRANSPARENT,
        ]
    );

    let mut host_downgrade = FrostedHost {
        disp: Dispatcher::new(),
        mode: WindowBackdropMode::PreTintedMaterial,
        batches: VecDeque::from([
            vec![],
            vec![InputKind::WindowBackdropModeChanged(
                WindowBackdropMode::PreTintedMaterial,
            )],
            vec![InputKind::CloseRequested],
        ]),
    };
    let clears_dg = Rc::new(RefCell::new(Vec::new()));
    let mut del_dg = FrostedDelegate {
        theme: Arc::clone(&theme),
        mount_modes: Vec::new(),
        tick_clears: Vec::new(),
    };
    let clears_dg_mk = Rc::clone(&clears_dg);
    DesktopApp::run_with_deferred_renderer(
        &mut host_downgrade,
        &mut |_, _| {
            Ok(FrostedRenderer {
                translucent: false,
                clear_colors: Rc::clone(&clears_dg_mk),
            })
        },
        &cfg,
        &mut del_dg,
    )
    .expect("frosted downgrade run");
    assert_eq!(
        del_dg.mount_modes,
        vec![WindowBackdropMode::PreTintedMaterial]
    );
    assert_eq!(
        del_dg.tick_clears,
        vec![
            (WindowBackdropMode::Opaque, theme.palette.window_backdrop),
            (WindowBackdropMode::Opaque, theme.palette.window_backdrop),
        ]
    );
    assert_eq!(clears_dg.borrow()[0], theme.palette.window_backdrop);

    let sw = HeadlessRenderer::new_headless(64, 64, BackendMode::Software).expect("sw");
    assert!(!sw.supports_translucent_surface());
}

#[test]
fn startup_targeted_fonts_icon_atlas_and_30_icon_batching() {
    let mut shaper = TextShaper::new();
    let style_sans = TextStyle::default();
    let _ = shaper.shape("BTC-USDT 98,432.50 永续合约", &[], &style_sans, None);
    let style_mono = TextStyle {
        family_role: crate::style::FontFamilyRole::Mono,
        ..Default::default()
    };
    let _ = shaper.shape("12345.6789", &[], &style_mono, None);
    let metrics = UnitGlyphMetrics::from_style(&style_sans);
    assert!(metrics.measure_unit_width("BTC 永续") > 0.0);

    #[cfg(target_os = "windows")]
    {
        assert!(
            !shaper.system_fonts_loaded(),
            "core ASCII/CJK/Mono shaping must not trigger full system font scan"
        );
        let custom_style = TextStyle {
            font_family: SmolStr::new_static("Times New Roman"),
            ..Default::default()
        };
        let _ = shaper.shape("Custom serif fallback", &[], &custom_style, None);
        assert!(shaper.system_fonts_loaded());

        let mut shaper_missing = TextShaper::new();
        let _ = shaper_missing.shape("Hello", &[], &style_sans, None);
        assert!(!shaper_missing.system_fonts_loaded());
        let _ = shaper_missing.shape("مرحبا بالعالم สวัสดี", &[], &style_sans, None);
        assert!(shaper_missing.system_fonts_loaded());
    }

    let mut atlas_check = GlyphAtlas::new(1024, 2);
    assert_eq!(atlas_check.page_used_height(0), None);
    let _ = atlas_check
        .alloc_upload(AtlasKind::Mask, 16, 16, 0, 0, &[255u8; 16 * 16])
        .expect("alloc glyph");
    let used_h = atlas_check.page_used_height(0).expect("used height");
    assert!(used_h > 0 && used_h <= 64);

    let mut headless = HeadlessApp::new(HeadlessBackend::Auto);
    let icon_win = headless
        .create_window(
            "icon-atlas-gate",
            LogicalSize::new(px(640.0), px(120.0)),
            ScaleFactor::ONE,
        )
        .expect("icon win");
    {
        let w = headless.window_mut(icon_win).expect("w");
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = WindowBackdropRoot::mount(&mut ctx, LayoutStyle::default().row());
        for &name in IconName::ALL.iter().take(30) {
            let _ = Icon::new(name).size(px(16.0)).mount(&mut ctx, root);
        }
    }
    let icon_out = headless.step_window(icon_win, 16.0).expect("icon step");
    assert!(icon_out.did_render);
    assert!(icon_out.render_stats.draw_calls <= 4);
    let mut mem_clip = String::new();
    mem_clip.set_text("hello-clip").unwrap();
    assert_eq!(mem_clip.get_text().unwrap(), "hello-clip");
}

#[test]
fn platform_convert_cursor_assets_fonts_and_native_host_coverage() {
    use std::path::PathBuf;

    use parley::FontContext;
    use platform_clipboard::api::MemoryClipboard;
    use platform_desktop_window::types::{
        Appearance, CursorKind, ImeEvent, PointF, PointerButton, RectF,
        ScrollDelta as PlatformScrollDelta, ScrollPhase, SizeF, WindowEvent,
    };
    use platform_font::api::{CoreFontSpec, GenericFontRole, SystemFontLocator};

    #[cfg(not(target_os = "linux"))]
    use crate::platform::cursor_assets::{
        cursor_rasterizer, linear_premul_rgba_to_srgb_premul_rgba,
    };
    use crate::{
        event::ScrollDelta,
        math::LogicalRect,
        platform::{
            convert::{
                cursor_to_platform, ime_snapshot_to_platform, phys_dims_for, point_from_platform,
                rect_to_platform, scale_from_platform, scroll_delta_from_platform,
                size_from_platform, size_to_platform, window_config_to_platform,
                window_event_to_input,
            },
            native_host::{ClipboardBridge, build_a11y_sync},
        },
        text::fonts::{
            build_context_with_locator, build_targeted_font_context_from_paths,
            targeted_font_context, targeted_font_context_with,
        },
    };

    assert_eq!(
        point_from_platform(PointF::new(1.5, 2.5)),
        LogicalPoint::new(px(1.5), px(2.5))
    );
    let ls = size_from_platform(SizeF::new(100.0, 50.0));
    assert_eq!(size_to_platform(ls), SizeF::new(100.0, 50.0));
    assert_eq!(
        rect_to_platform(LogicalRect::new(px(1.0), px(2.0), px(3.0), px(4.0))),
        RectF::new(1.0, 2.0, 3.0, 4.0)
    );
    assert_eq!(scale_from_platform(1.5), ScaleFactor::new(1.5));
    assert_eq!(phys_dims_for(ls, ScaleFactor::new(1.5)), (150, 75));

    for (c, k) in [
        (Cursor::Default, CursorKind::Default),
        (Cursor::Pointer, CursorKind::Pointer),
        (Cursor::Text, CursorKind::Text),
        (Cursor::Move, CursorKind::Move),
        (Cursor::Grab, CursorKind::Grab),
        (Cursor::Grabbing, CursorKind::Grabbing),
        (Cursor::NotAllowed, CursorKind::NotAllowed),
        (Cursor::ResizeEw, CursorKind::ResizeEw),
        (Cursor::ResizeNs, CursorKind::ResizeNs),
        (Cursor::ResizeNwse, CursorKind::ResizeNwse),
        (Cursor::ResizeNesw, CursorKind::ResizeNesw),
        (Cursor::Crosshair, CursorKind::Crosshair),
        (Cursor::RowResize, CursorKind::RowResize),
    ] {
        assert_eq!(cursor_to_platform(c), k);
    }

    assert_eq!(
        scroll_delta_from_platform(PlatformScrollDelta::Pixels(PointF::new(3.0, 4.0))),
        ScrollDelta::Pixels(LogicalPoint::new(px(3.0), px(4.0)))
    );
    assert_eq!(
        scroll_delta_from_platform(PlatformScrollDelta::Lines { x: 1.0, y: -2.0 }),
        ScrollDelta::Lines { x: 1.0, y: -2.0 }
    );
    assert_eq!(
        scroll_delta_from_platform(PlatformScrollDelta::Pages { x: 0.0, y: 1.0 }),
        ScrollDelta::Pages { x: 0.0, y: 1.0 }
    );

    let snap = EditorImeSnapshot {
        editor_id: 7,
        text: String::from("abc"),
        caret_rect: LogicalRect::new(px(2.0), px(4.0), px(1.0), px(16.0)),
    };
    let psnap = ime_snapshot_to_platform(&snap);
    assert_eq!(psnap.editor_id, 7);
    assert_eq!(psnap.text, "abc");
    assert_eq!(psnap.caret_rect, RectF::new(2.0, 4.0, 1.0, 16.0));

    let wcfg = WindowConfig {
        max_size: Some(LogicalSize::new(px(1600.0), px(900.0))),
        frosted_backdrop: true,
        ..WindowConfig::default()
    };
    let pcfg = window_config_to_platform(&wcfg);
    assert_eq!(pcfg.title, wcfg.title);
    assert_eq!(pcfg.max_size, Some(SizeF::new(1600.0, 900.0)));
    assert!(pcfg.frosted_backdrop);

    let pt = PointF::new(4.0, 5.0);
    let lp = LogicalPoint::new(px(4.0), px(5.0));
    let mods = Modifiers::SHIFT;
    for (ev, expected) in [
        (
            WindowEvent::PointerMove {
                position: pt,
                modifiers: mods,
            },
            InputKind::PointerMove {
                position: lp,
                modifiers: mods,
            },
        ),
        (
            WindowEvent::PointerEnter {
                position: pt,
                modifiers: mods,
            },
            InputKind::PointerEnter {
                position: lp,
                modifiers: mods,
            },
        ),
        (WindowEvent::PointerLeave, InputKind::PointerLeave),
        (
            WindowEvent::PointerDown {
                position: pt,
                button: PointerButton::Primary,
                modifiers: mods,
            },
            InputKind::PointerDown {
                position: lp,
                button: PointerButton::Primary,
                modifiers: mods,
            },
        ),
        (
            WindowEvent::PointerUp {
                position: pt,
                button: PointerButton::Secondary,
                modifiers: mods,
            },
            InputKind::PointerUp {
                position: lp,
                button: PointerButton::Secondary,
                modifiers: mods,
            },
        ),
        (WindowEvent::PointerCancel, InputKind::PointerCancel),
        (
            WindowEvent::Scroll {
                position: pt,
                delta: PlatformScrollDelta::Lines { x: 0.0, y: 1.0 },
                phase: ScrollPhase::Update,
                modifiers: mods,
            },
            InputKind::Scroll {
                position: lp,
                delta: ScrollDelta::Lines { x: 0.0, y: 1.0 },
                phase: ScrollPhase::Update,
                modifiers: mods,
            },
        ),
        (
            WindowEvent::Key {
                code: KeyCode::Enter,
                state: KeyState::Down,
                repeat: false,
                text: None,
                modifiers: mods,
            },
            InputKind::Key {
                code: KeyCode::Enter,
                state: KeyState::Down,
                repeat: false,
                text: None,
                modifiers: mods,
            },
        ),
        (
            WindowEvent::Ime(ImeEvent::Enabled),
            InputKind::Ime(ImeEvent::Enabled),
        ),
        (
            WindowEvent::WindowResized {
                size: SizeF::new(100.0, 200.0),
                scale: 1.5,
            },
            InputKind::WindowResized {
                size: LogicalSize::new(px(100.0), px(200.0)),
                scale: ScaleFactor::new(1.5),
            },
        ),
        (
            WindowEvent::WindowScaleChanged { scale: 2.0 },
            InputKind::WindowScaleChanged {
                scale: ScaleFactor::new(2.0),
            },
        ),
        (
            WindowEvent::WindowFocusChanged { focused: true },
            InputKind::WindowFocusChanged { focused: true },
        ),
        (
            WindowEvent::AppearanceChanged(Appearance::Dark),
            InputKind::AppearanceChanged(Appearance::Dark),
        ),
        (
            WindowEvent::WindowBackdropModeChanged(WindowBackdropMode::Opaque),
            InputKind::WindowBackdropModeChanged(WindowBackdropMode::Opaque),
        ),
        (
            WindowEvent::WindowBackdropModeChanged(WindowBackdropMode::RawBlur),
            InputKind::WindowBackdropModeChanged(WindowBackdropMode::RawBlur),
        ),
        (
            WindowEvent::WindowBackdropModeChanged(WindowBackdropMode::PreTintedMaterial),
            InputKind::WindowBackdropModeChanged(WindowBackdropMode::PreTintedMaterial),
        ),
        (WindowEvent::CloseRequested, InputKind::CloseRequested),
    ] {
        assert_eq!(window_event_to_input(ev), expected);
    }

    #[cfg(not(target_os = "linux"))]
    {
        let rast = cursor_rasterizer();
        for kind in [CursorKind::Default, CursorKind::Pointer, CursorKind::Text] {
            assert!(rast(kind, 32).is_none());
        }
        for kind in [
            CursorKind::Grab,
            CursorKind::Grabbing,
            CursorKind::ResizeNwse,
            CursorKind::ResizeNesw,
            CursorKind::ResizeNs,
            CursorKind::ResizeEw,
            CursorKind::Crosshair,
            CursorKind::Move,
            CursorKind::NotAllowed,
            CursorKind::RowResize,
        ] {
            let bmp = rast(kind, 32).expect("custom cursor bitmap");
            assert_eq!(bmp.width, 32);
            assert_eq!(bmp.height, 32);
            assert_eq!(bmp.rgba_premul.len(), 32 * 32 * 4);
        }
        let src_px = [0u8, 0, 0, 0, 128, 64, 32, 255, 64, 32, 16, 128];
        let mut dst_px = [0u8; 12];
        linear_premul_rgba_to_srgb_premul_rgba(&src_px, &mut dst_px);
        assert_eq!(&dst_px[0..4], &[0, 0, 0, 0]);
        assert_eq!(&dst_px[4..8], &[128, 64, 32, 255]);
        assert_eq!(dst_px[11], 128);
    }

    assert!(build_targeted_font_context_from_paths(&[], &[]).is_none());
    assert!(
        build_targeted_font_context_from_paths(&[PathBuf::from("__nonexistent_font__.ttf")], &[])
            .is_none()
    );
    {
        use std::io::Write;
        let push_u16 = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_be_bytes());
        let push_u32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_be_bytes());
        let mut cmap = Vec::new();
        push_u16(&mut cmap, 0);
        push_u16(&mut cmap, 1);
        push_u16(&mut cmap, 3);
        push_u16(&mut cmap, 1);
        push_u32(&mut cmap, 12);
        push_u16(&mut cmap, 4);
        push_u16(&mut cmap, 38);
        push_u16(&mut cmap, 0);
        push_u16(&mut cmap, 6);
        push_u16(&mut cmap, 4);
        push_u16(&mut cmap, 1);
        push_u16(&mut cmap, 2);
        for v in [0x0020u16, 0x0041, 0xFFFF, 0, 0x0020, 0x0041, 0xFFFF] {
            push_u16(&mut cmap, v);
        }
        for v in [(-0x20i16 + 1) as u16, (-0x41i16 + 1) as u16, 1u16, 0, 0, 0] {
            push_u16(&mut cmap, v);
        }
        let mut head = vec![0u8; 56];
        head[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        head[12..16].copy_from_slice(&0x5F0F_3CF5u32.to_be_bytes());
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        let mut hhea = vec![0u8; 36];
        hhea[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        hhea[4..6].copy_from_slice(&800i16.to_be_bytes());
        hhea[6..8].copy_from_slice(&(-200i16).to_be_bytes());
        hhea[34..36].copy_from_slice(&2u16.to_be_bytes());
        let mut hmtx = Vec::new();
        for _ in 0..2 {
            push_u16(&mut hmtx, 500);
            push_u16(&mut hmtx, 0);
        }
        let mut maxp = vec![0u8; 8];
        maxp[0..4].copy_from_slice(&0x0000_5000u32.to_be_bytes());
        maxp[4..6].copy_from_slice(&2u16.to_be_bytes());
        let mut os2 = vec![0u8; 78];
        os2[4..6].copy_from_slice(&400u16.to_be_bytes());
        os2[6..8].copy_from_slice(&5u16.to_be_bytes());
        let fam_utf16: Vec<u8> = "KytrixTestFont"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        let mut name_tbl = Vec::new();
        push_u16(&mut name_tbl, 0);
        push_u16(&mut name_tbl, 1);
        push_u16(&mut name_tbl, 18);
        push_u16(&mut name_tbl, 3);
        push_u16(&mut name_tbl, 1);
        push_u16(&mut name_tbl, 0x0409);
        push_u16(&mut name_tbl, 1);
        push_u16(&mut name_tbl, fam_utf16.len() as u16);
        push_u16(&mut name_tbl, 0);
        name_tbl.extend_from_slice(&fam_utf16);
        let tables: [(&[u8; 4], &[u8]); 7] = [
            (b"OS/2", &os2),
            (b"cmap", &cmap),
            (b"head", &head),
            (b"hhea", &hhea),
            (b"hmtx", &hmtx),
            (b"maxp", &maxp),
            (b"name", &name_tbl),
        ];
        let mut ttf = Vec::new();
        push_u32(&mut ttf, 0x0001_0000);
        push_u16(&mut ttf, tables.len() as u16);
        push_u16(&mut ttf, 64);
        push_u16(&mut ttf, 2);
        push_u16(&mut ttf, 48);
        let mut off = 12u32 + (tables.len() as u32) * 16;
        for (tag, data) in tables {
            ttf.extend_from_slice(tag);
            push_u32(&mut ttf, 0);
            push_u32(&mut ttf, off);
            push_u32(&mut ttf, data.len() as u32);
            off += ((data.len() + 3) & !3) as u32;
        }
        for (_, data) in tables {
            ttf.extend_from_slice(data);
            while ttf.len() % 4 != 0 {
                ttf.push(0);
            }
        }
        let mut tmp_font = tempfile::NamedTempFile::new().expect("temp ttf");
        tmp_font.write_all(&ttf).expect("write ttf");
        let fc = build_targeted_font_context_from_paths(
            &[tmp_font.path().to_path_buf()],
            &[
                (GenericFontRole::SansSerif, &["KytrixTestFont"]),
                (GenericFontRole::SystemUi, &["KytrixTestFont"]),
                (GenericFontRole::Monospace, &["KytrixTestFont"]),
                (GenericFontRole::Emoji, &["KytrixTestFont"]),
                (GenericFontRole::SansSerif, &["__MissingFamily__"]),
            ],
        );
        assert!(fc.is_some());
    }
    struct EmptyLocator;
    impl SystemFontLocator for EmptyLocator {
        fn core_spec(&self) -> CoreFontSpec {
            CoreFontSpec {
                families: &[],
                generic_bindings: &[
                    (GenericFontRole::SansSerif, &[]),
                    (GenericFontRole::SystemUi, &[]),
                    (GenericFontRole::Monospace, &[]),
                    (GenericFontRole::Emoji, &[]),
                ],
            }
        }
        fn resolve_font_paths(&self, _: &[&str]) -> Vec<PathBuf> {
            Vec::new()
        }
    }
    assert!(build_context_with_locator(&EmptyLocator).is_none());
    let (_fc_none, fell_back) = targeted_font_context_with(None, &mut FontContext::new);
    assert!(fell_back);
    let dummy_fc = FontContext::new();
    let (_fc_some, fell_back_some) =
        targeted_font_context_with(Some(&dummy_fc), &mut FontContext::new);
    assert!(!fell_back_some);
    let _ = targeted_font_context();

    let mut clip = ClipboardBridge(MemoryClipboard::new());
    clip.set_text("bridge-ok").expect("clip set");
    assert_eq!(clip.get_text().expect("clip get"), "bridge-ok");

    let mut app = App::new();
    let wid = app.create_window(
        "a11y",
        LogicalSize::new(px(100.0), px(100.0)),
        ScaleFactor::ONE,
    );
    let w = app.window_mut(wid).expect("win");
    build_a11y_sync(w, |cbs| {
        assert!(!(cbs.is_active)());
        (cbs.activate)();
        assert!((cbs.is_active)());
        assert!((cbs.build_update)().is_some());
        (cbs.deactivate)();
        assert!(!(cbs.is_active)());
    });

    #[cfg(target_os = "windows")]
    {
        let _iso = HostIsolationGuard::enter();
        let mut bridge = crate::platform::native_host::Win32HostBridge::connect(&pcfg, false)
            .expect("win32 host bridge");
        assert!(!bridge.uses_macos_chrome());
        let _ = bridge.window_backdrop_mode();
        assert_eq!(bridge.macos_traffic_light_inset(), 0.0);
        assert!(bridge.refresh_rate_hz() >= 24.0);
        assert!(!bridge.is_maximized());
        assert!(!bridge.is_minimized());
        assert!(!bridge.close_requested());
        let _ = bridge.size();
        let _ = bridge.scale_factor();
        let _ = bridge.dispatcher();
        bridge.set_clipboard_text("iso-win").expect("iso clip");
        assert_eq!(bridge.take_clipboard().get_text().expect("get"), "iso-win");
        bridge.open_external_url("https://example.invalid");
        bridge.set_title("bridge-title");
        bridge.set_dark_mode(true);
        bridge.set_cursor(Cursor::Pointer);
        bridge.set_chrome_layout(ChromeLayout::default());
        bridge.sync_ime_state(Some(&snap));
        bridge.sync_a11y(w);
        let _ = bridge.drain_inputs();
        let _ = bridge.drain_a11y_actions();
        assert!(bridge.pump());
        assert!(bridge.pump_with_modal_step(&mut |_| Ok(())).expect("modal"));
        assert!(!bridge.is_in_modal_loop());
        let _ = bridge.pending_geometry();
        bridge.hold_before_input_sample(1.0, false);
        bridge.reveal_after_first_present();
        bridge.wait_for_next_frame(false, 0.0);
        bridge.minimize();
        bridge.toggle_maximize();
        bridge.close();
        let _ = bridge.surface_handle();
    }

    #[cfg(target_os = "macos")]
    {
        let _iso = HostIsolationGuard::enter();
        assert!(crate::platform::native_host::MacOsHostBridge::connect(&pcfg).is_err());
    }

    #[cfg(target_os = "linux")]
    {
        struct SwayEnvGuard {
            child: Option<std::process::Child>,
            dir: Option<tempfile::TempDir>,
            prev_xdg: Option<std::ffi::OsString>,
            prev_wayland: Option<std::ffi::OsString>,
        }

        impl Drop for SwayEnvGuard {
            fn drop(&mut self) {
                if let Some(mut c) = self.child.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                if let Some(v) = self.prev_xdg.take() {
                    unsafe { std::env::set_var("XDG_RUNTIME_DIR", v) };
                } else if self.dir.is_some() {
                    unsafe { std::env::remove_var("XDG_RUNTIME_DIR") };
                }
                if let Some(v) = self.prev_wayland.take() {
                    unsafe { std::env::set_var("WAYLAND_DISPLAY", v) };
                } else if self.dir.is_some() {
                    unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
                }
            }
        }

        let _iso = HostIsolationGuard::enter();
        let _guard = if std::env::var_os("WAYLAND_DISPLAY").is_none() {
            assert!(crate::platform::native_host::WaylandHostBridge::connect(&pcfg).is_err());
            if let Ok(tmp) = tempfile::tempdir() {
                if let Ok(child) = std::process::Command::new("sway")
                    .args(["-c", "/dev/null"])
                    .env("XDG_RUNTIME_DIR", tmp.path())
                    .env("WLR_BACKENDS", "headless")
                    .env("WLR_LIBINPUT_NO_DEVICES", "1")
                    .env("WLR_RENDERER", "pixman")
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    let prev_xdg = std::env::var_os("XDG_RUNTIME_DIR");
                    let prev_wayland = std::env::var_os("WAYLAND_DISPLAY");
                    let sock = tmp.path().join("wayland-1");
                    let start = std::time::Instant::now();
                    while !sock.exists() && start.elapsed() < Duration::from_secs(3) {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    if sock.exists() {
                        unsafe {
                            std::env::set_var("XDG_RUNTIME_DIR", tmp.path());
                            std::env::set_var("WAYLAND_DISPLAY", "wayland-1");
                        }
                    }
                    Some(SwayEnvGuard {
                        child: Some(child),
                        dir: Some(tmp),
                        prev_xdg,
                        prev_wayland,
                    })
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        if let Ok(mut bridge) = crate::platform::native_host::WaylandHostBridge::connect(&pcfg) {
            assert!(!bridge.uses_macos_chrome());
            assert_eq!(bridge.macos_traffic_light_inset(), 0.0);
            assert!(bridge.refresh_rate_hz() >= 24.0);
            let _ = bridge.is_maximized();
            let _ = bridge.is_minimized();
            let _ = bridge.close_requested();
            let _ = bridge.size();
            let _ = bridge.scale_factor();
            let _ = bridge.dispatcher();
            bridge.set_clipboard_text("iso-linux").expect("iso clip");
            assert_eq!(
                bridge.take_clipboard().get_text().expect("get"),
                "iso-linux"
            );
            bridge.open_external_url("https://example.invalid");
            bridge.set_title("bridge-title");
            bridge.set_dark_mode(true);
            bridge.set_cursor(Cursor::Pointer);
            bridge.set_chrome_layout(ChromeLayout::default());
            bridge.sync_ime_state(Some(&snap));
            bridge.sync_a11y(w);
            let _ = bridge.drain_inputs();
            let _ = bridge.drain_a11y_actions();
            assert!(bridge.pump());
            assert!(bridge.pump_with_modal_step(&mut |_| Ok(())).expect("modal"));
            assert!(!bridge.is_in_modal_loop());
            let _ = bridge.pending_geometry();
            bridge.hold_before_input_sample(1.0, false);
            bridge.reveal_after_first_present();
            bridge.wait_for_next_frame(false, 0.0);
            bridge.minimize();
            bridge.toggle_maximize();
            bridge.close();
            assert!(bridge.surface_handle().is_ok());
        }
    }
}

#[test]
fn desktop_app_sticky_wake_from_on_layout_change_and_post_layout_hook() {
    struct WakeAndPostLayoutHost {
        disp: Dispatcher,
        minimized_steps: VecDeque<bool>,
        minimized: bool,
        close_req: bool,
        waits: Vec<(bool, f64)>,
    }

    impl PlatformHost for WakeAndPostLayoutHost {
        fn size(&self) -> LogicalSize {
            LogicalSize::new(px(320.0), px(240.0))
        }
        fn scale_factor(&self) -> ScaleFactor {
            ScaleFactor::ONE
        }
        fn refresh_rate_hz(&self) -> f64 {
            60.0
        }
        fn is_maximized(&self) -> bool {
            false
        }
        fn is_minimized(&self) -> bool {
            self.minimized
        }
        fn close_requested(&self) -> bool {
            self.close_req
        }
        fn uses_macos_chrome(&self) -> bool {
            false
        }
        fn dispatcher(&self) -> Dispatcher {
            self.disp.clone()
        }
        fn take_clipboard(&mut self) -> Box<dyn Clipboard> {
            Box::new(String::new())
        }
        fn set_clipboard_text(&mut self, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_external_url(&mut self, _: &str) {}
        fn set_title(&mut self, _: &str) {}
        fn set_dark_mode(&mut self, _: bool) {}
        fn set_cursor(&mut self, _: Cursor) {}
        fn set_chrome_layout(&mut self, _: ChromeLayout) {}
        fn sync_ime_state(&mut self, _: Option<&EditorImeSnapshot>) {}
        fn sync_a11y(&mut self, _: &mut Window) {}
        fn drain_inputs(&mut self) -> Vec<InputKind> {
            if let Some(m) = self.minimized_steps.pop_front() {
                self.minimized = m;
            }
            Vec::new()
        }
        fn drain_a11y_actions(&mut self) -> Vec<ActionRequest> {
            Vec::new()
        }
        fn pump(&mut self) -> bool {
            let _ = self.disp.take_wake();
            self.disp.run_pending();
            true
        }
        fn minimize(&mut self) {}
        fn toggle_maximize(&mut self) {}
        fn close(&mut self) {
            self.close_req = true;
        }
        fn wait_for_next_frame(&mut self, active: bool, wait_ms: f64) {
            self.waits.push((active, wait_ms));
        }
    }

    struct WakePostLayoutDelegate {
        disp: Option<Dispatcher>,
        box_node: Option<NodeId>,
        ticks: usize,
        post_layout_calls: usize,
        saw_layout_width: f32,
        close_pending: bool,
    }

    impl WindowDelegate for WakePostLayoutDelegate {
        fn mount(&mut self, window: &mut Window, _: &mut ReactiveRuntime, ctx: &RuntimeContext) {
            let disp = ctx.dispatcher().clone();
            self.disp = Some(disp.clone());
            let b = window
                .create_box(
                    window.root(),
                    LayoutStyle::default().size(px(120.0), px(60.0)),
                    VisualStyle::default().with_background(Color::hex(0x223344)),
                )
                .expect("box");
            let fired = Rc::new(std::cell::Cell::new(false));
            window.on_layout_change(b, move |geom, _| {
                if geom.world_rect.size.width.0 > 180.0 && !fired.replace(true) {
                    disp.wake();
                }
            });
            self.box_node = Some(b);
        }
        fn handle_input(&mut self, _: &mut Window, _: &mut ReactiveRuntime, _: &InputKind) -> bool {
            false
        }
        fn tick(&mut self, window: &mut Window, _: &mut ReactiveRuntime, _: f64) -> bool {
            self.ticks += 1;
            match self.ticks {
                1 => {
                    let b = self.box_node.expect("box");
                    let _ = window
                        .set_layout_style(b, LayoutStyle::default().size(px(200.0), px(60.0)));
                    window.request_post_layout_sync();
                }
                2 => {
                    if let Some(d) = self.disp.as_ref() {
                        d.wake();
                    }
                }
                3 => {}
                _ => {
                    self.close_pending = true;
                }
            }
            false
        }
        fn post_layout(&mut self, window: &mut Window, _: &mut ReactiveRuntime) {
            self.post_layout_calls += 1;
            let b = self.box_node.expect("box");
            self.saw_layout_width = window.node_screen_rect(b).size.width.0;
        }
        fn chrome_regions(&self, _: &Window) -> ChromeRegions {
            ChromeRegions::default()
        }
        fn current_cursor(&self) -> Cursor {
            Cursor::Default
        }
        fn set_maximized(&mut self, _: bool) {}
        fn drain_host_commands(&mut self) -> Vec<HostCommand> {
            if std::mem::take(&mut self.close_pending) {
                vec![HostCommand::CloseWindow]
            } else {
                Vec::new()
            }
        }
        fn shutdown(&mut self) {}
    }

    let mut host = WakeAndPostLayoutHost {
        disp: Dispatcher::new(),
        minimized_steps: VecDeque::from([false, true, true, false]),
        minimized: false,
        close_req: false,
        waits: Vec::new(),
    };
    let mut renderer = OkMockRenderer;
    let mut del = WakePostLayoutDelegate {
        disp: None,
        box_node: None,
        ticks: 0,
        post_layout_calls: 0,
        saw_layout_width: 0.0,
        close_pending: false,
    };
    DesktopApp::run_with_host_trim(
        &mut host,
        &mut renderer,
        &WindowConfig::default(),
        &mut del,
        Duration::ZERO,
    )
    .expect("run");

    assert_eq!(del.post_layout_calls, 1);
    assert!((del.saw_layout_width - 200.0).abs() < 0.5);
    assert_eq!(del.ticks, 4);
    assert_eq!(host.waits.len(), 1);
    assert!(!host.waits[0].0);
}
