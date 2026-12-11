// egui_glow + glutin + winit 启动实测：打印进程启动到首帧呈现耗时，用于与 softbuffer 方案对比。
use std::ffi::CString;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

use egui_winit::winit;
use winit::application::ApplicationHandler;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::raw_window_handle::HasWindowHandle as _;

struct GlWin {
    window: winit::window::Window,
    ctx: glutin::context::PossiblyCurrentContext,
    disp: glutin::display::Display,
    surf: glutin::surface::Surface<glutin::surface::WindowSurface>,
}

impl GlWin {
    unsafe fn new(el: &ActiveEventLoop) -> Self {
        use glutin::context::NotCurrentGlContext as _;
        use glutin::display::GetGlDisplay as _;
        use glutin::display::GlDisplay as _;
        use glutin::prelude::GlSurface as _;
        let wb = winit::window::WindowAttributes::default()
            .with_title("egui-stack-probe")
            .with_visible(false);
        let tmpl = glutin::config::ConfigTemplateBuilder::new()
            .prefer_hardware_accelerated(None)
            .with_depth_size(0)
            .with_stencil_size(0)
            .with_transparency(false);
        let (mut window, cfg) = glutin_winit::DisplayBuilder::new()
            .with_preference(glutin_winit::ApiPreference::FallbackEgl)
            .with_window_attributes(Some(wb.clone()))
            .build(el, tmpl, |mut it| it.next().expect("gl config"))
            .expect("create gl config");
        let disp = cfg.display();
        let rwh = window
            .as_ref()
            .map(|w| w.window_handle().expect("handle").as_raw());
        let ca = glutin::context::ContextAttributesBuilder::new().build(rwh);
        let ncc = disp.create_context(&cfg, &ca).expect("gl context");
        let window = window.take().unwrap_or_else(|| {
            glutin_winit::finalize_window(el, wb.clone(), &cfg).expect("finalize window")
        });
        let (w, h): (u32, u32) = window.inner_size().into();
        let sa = glutin::surface::SurfaceAttributesBuilder::<glutin::surface::WindowSurface>::new()
            .build(
                window.window_handle().expect("handle").as_raw(),
                NonZeroU32::new(w.max(1)).unwrap(),
                NonZeroU32::new(h.max(1)).unwrap(),
            );
        let surf = disp.create_window_surface(&cfg, &sa).expect("gl surface");
        let ctx = ncc.make_current(&surf).expect("make current");
        match surf.set_swap_interval(&ctx, glutin::surface::SwapInterval::Wait(NonZeroU32::MIN)) {
            Ok(()) => println!("[egui-probe] vsync on"),
            Err(e) => println!("[egui-probe] vsync unavailable: {e}"),
        }
        Self {
            window,
            ctx,
            disp,
            surf,
        }
    }

    fn swap(&self) {
        use glutin::surface::GlSurface as _;
        let _ = self.surf.swap_buffers(&self.ctx);
    }
}

struct App {
    t0: Instant,
    gw: Option<GlWin>,
    gl: Option<Arc<glow::Context>>,
    egui: Option<egui_glow::EguiGlow>,
    frames: u64,
    first: bool,
    quit_at: Option<Instant>,
}

fn main() {
    let t0 = Instant::now();
    let el = EventLoop::new().expect("event loop");
    el.set_control_flow(ControlFlow::Poll);
    let mut app = App {
        t0,
        gw: None,
        gl: None,
        egui: None,
        frames: 0,
        first: true,
        quit_at: None,
    };
    el.run_app(&mut app).expect("run_app");
    println!("[egui-probe] exit");
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gw.is_some() {
            return;
        }
        let gw = unsafe { GlWin::new(el) };
        println!(
            "[egui-probe] gl context ready at {} ms (inner {:?})",
            self.t0.elapsed().as_millis(),
            gw.window.inner_size()
        );
        let gl = unsafe {
            glow::Context::from_loader_function(|s| {
                let s = CString::new(s).expect("cstr");
                use glutin::display::GlDisplay as _;
                gw.disp.get_proc_address(s.as_c_str())
            })
        };
        let gl = Arc::new(gl);
        let egui = egui_glow::EguiGlow::new(el, gl.clone(), None, None, true);
        println!(
            "[egui-probe] egui init at {} ms",
            self.t0.elapsed().as_millis()
        );
        gw.window.set_visible(true);
        self.gw = Some(gw);
        self.gl = Some(gl);
        self.egui = Some(egui);
        if let Some(g) = self.gw.as_ref() {
            g.window.request_redraw();
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: winit::window::WindowId, ev: winit::event::WindowEvent) {
        if matches!(
            ev,
            winit::event::WindowEvent::CloseRequested | winit::event::WindowEvent::Destroyed
        ) {
            el.exit();
            return;
        }
        let Some(gw) = self.gw.as_mut() else { return };
        if let winit::event::WindowEvent::Resized(sz) = &ev {
            use glutin::surface::GlSurface as _;
            let _ = gw.surf.resize(
                &gw.ctx,
                NonZeroU32::new(sz.width.max(1)).unwrap(),
                NonZeroU32::new(sz.height.max(1)).unwrap(),
            );
        }
        if let (Some(eg), true) = (self.egui.as_mut(), true) {
            let r = eg.on_window_event(&gw.window, &ev);
            if r.repaint {
                gw.window.request_redraw();
            }
        }
        if matches!(ev, winit::event::WindowEvent::RedrawRequested) {
            if let (Some(eg), Some(gl)) = (self.egui.as_mut(), self.gl.as_ref()) {
                unsafe {
                    use glow::HasContext as _;
                    gl.clear_color(0.05, 0.06, 0.08, 1.0);
                    gl.clear(glow::COLOR_BUFFER_BIT);
                }
                eg.run(&gw.window, |ctx| {
                    egui::Window::new("probe").show(ctx, |ui| {
                        ui.label("egui probe");
                        let _ = ui.button("ok");
                    });
                });
                eg.paint(&gw.window);
                gw.swap();
            }
            if self.first {
                println!(
                    "[egui-probe] first frame presented at {} ms",
                    self.t0.elapsed().as_millis()
                );
                self.first = false;
                self.quit_at = Some(Instant::now() + std::time::Duration::from_secs(3));
            }
            self.frames += 1;
        }
        if let Some(q) = self.quit_at {
            if Instant::now() >= q {
                println!(
                    "[egui-probe] frames={} in 3s -> fps={:.1}",
                    self.frames,
                    self.frames as f64 / 3.0
                );
                el.exit();
            } else if let Some(g) = self.gw.as_ref() {
                g.window.request_redraw();
            }
        }
    }
}
