// winit + softbuffer 启动与 blit 实测：打印进程启动到窗口可见耗时、blit FPS。
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

struct App {
    t0: Instant,
    win: Option<Arc<Window>>,
    surf: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    ctxt: Option<softbuffer::Context<Arc<Window>>>,
    marked: bool,
    frames: u64,
    fps_t: Instant,
    quit_at: Option<Instant>,
    w: u32,
    h: u32,
}

fn main() {
    let t0 = Instant::now();
    let ev = EventLoop::new().expect("event loop");
    ev.set_control_flow(ControlFlow::Wait);
    let mut app = App {
        t0,
        win: None,
        surf: None,
        ctxt: None,
        marked: false,
        frames: 0,
        fps_t: t0,
        quit_at: None,
        w: 0,
        h: 0,
    };
    ev.run_app(&mut app).expect("run_app");
    println!("[probe] exit");
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.win.is_some() {
            return;
        }
        let win = Arc::new(
            el.create_window(Window::default_attributes().with_title("gui-stack-probe"))
                .expect("create window"),
        );
        let ctxt = softbuffer::Context::new(win.clone()).expect("softbuffer context");
        let surf = softbuffer::Surface::new(&ctxt, win.clone()).expect("softbuffer surface");
        self.win = Some(win);
        self.ctxt = Some(ctxt);
        self.surf = Some(surf);
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, ev: WindowEvent) {
        if self.win.is_some() && !self.marked {
            self.marked = true;
            println!(
                "[probe] resumed -> first event in {} ms",
                self.t0.elapsed().as_millis()
            );
        }
        match ev {
            WindowEvent::Resized(sz) => {
                let w = NonZeroU32::new(sz.width.max(1)).unwrap();
                let h = NonZeroU32::new(sz.height.max(1)).unwrap();
                self.w = sz.width.max(1);
                self.h = sz.height.max(1);
                if let Some(s) = self.surf.as_mut() {
                    let _ = s.resize(w, h);
                }
            }
            WindowEvent::RedrawRequested => {
                let (w, h) = (self.w, self.h);
                if w == 0 || h == 0 {
                    return;
                }
                if let Some(s) = self.surf.as_mut() {
                    if let Ok(mut buf) = s.buffer_mut() {
                        let t = self.frames as u32;
                        for y in 0..h {
                            let row = &mut buf[(y * w) as usize..((y + 1) * w) as usize];
                            for (x, px) in row.iter_mut().enumerate() {
                                let r = ((x as u32 + t) & 0xff) as u32;
                                let g = ((y as u32 + t) & 0xff) as u32;
                                *px = (r << 16) | (g << 8) | 0x40;
                            }
                        }
                        let _ = buf.present();
                        if self.frames == 0 {
                            println!(
                                "[probe] first present at {} ms",
                                self.t0.elapsed().as_millis()
                            );
                            self.quit_at =
                                Some(Instant::now() + std::time::Duration::from_secs(3));
                        }
                        self.frames += 1;
                    }
                }
            }
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state == ElementState::Pressed {
                    el.exit();
                }
            }
            _ => {}
        }
        let now = Instant::now();
        if let Some(q) = self.quit_at {
            if now >= q {
                let secs = (now - self.fps_t).as_secs_f64();
                println!(
                    "[probe] frames={} elapsed={:.2}s fps={:.1}",
                    self.frames,
                    secs,
                    self.frames as f64 / secs
                );
                el.exit();
                return;
            }
            if let Some(win) = self.win.as_ref() {
                win.request_redraw();
            }
        }
    }
}
