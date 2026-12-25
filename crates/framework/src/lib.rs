//! Android framework subset: activity lifecycle, views, layouts and handlers.
//!
//! [`App`] owns one running application. The embedding process feeds it taps
//! and time, and asks it to draw.
//!
//! Supported views: `View`, `ViewGroup`, `LinearLayout`, `TextView`, `Button`.
//! Anything else fails with an exception that names the missing class.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod classes;
mod view;

use alloc::{boxed::Box, format, rc::Rc, string::String, vec::Vec};
use rosp_apk_format::{ApkFile, manifest::Manifest, res::ResourceTable};
use rosp_contracts::{Result, RospError};
use rosp_dalvik::{Host, Ref, Trap, Vm, VmConfig, VmResult};
use rosp_ui::{Canvas, Rect, Text};

/// The part of the screen an app gets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub bounds: Rect,
    /// Pixels per dp.
    pub density: f32,
}

/// Framework state reachable from native methods through `Vm::ext`.
pub(crate) struct State {
    pub density: f32,
    pub apk: Rc<[u8]>,
    pub resources: Rc<ResourceTable>,
    pub manifest: Manifest,
    pub activity: Ref,
    /// Root view of the activity.
    pub content: Ref,
    /// `(due time, sequence, runnable)`.
    pub timers: Vec<(u64, u64, Ref)>,
    pub sequence: u64,
    pub dirty: bool,
    pub finished: bool,
}

pub(crate) fn state(vm: &mut Vm) -> VmResult<&mut State> {
    vm.ext.downcast_mut::<State>().ok_or(Trap::Exit(134))
}

/// A running application.
pub struct App {
    vm: Vm,
    text: Text,
    bounds: Rect,
}

/// Why an application stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// It called `finish()` or `System.exit`.
    Finished,
    /// An exception was not caught. Holds its description and trace.
    Crashed(String),
}

impl App {
    /// Verify an APK, load its code and bring its launcher activity to the
    /// resumed state.
    pub fn launch(
        apk: Vec<u8>,
        host: Box<dyn Host>,
        config: VmConfig,
        window: Window,
    ) -> Result<core::result::Result<Self, Stop>> {
        let apk: Rc<[u8]> = apk.into();
        let file = ApkFile::open(&apk)?;
        file.verify()?;
        let manifest = file.manifest()?.ok_or(RospError::Invalid {
            field: "AndroidManifest.xml",
            reason: "missing",
        })?;
        let launcher = manifest.launcher.clone().ok_or(RospError::Invalid {
            field: "AndroidManifest.xml",
            reason: "no launcher activity",
        })?;
        let mut vm = Vm::new(host, config);
        vm.register(classes::CLASSES);
        for dex in file.dex_files()? {
            vm.load(dex)?;
        }
        vm.ext = Box::new(State {
            resources: Rc::new(file.resources()?),
            density: window.density,
            apk: apk.clone(),
            manifest,
            activity: 0,
            content: 0,
            timers: Vec::new(),
            sequence: 0,
            dirty: true,
            finished: false,
        });
        let mut app = App {
            vm,
            text: Text::new(),
            bounds: window.bounds,
        };
        let class = format!("L{};", launcher.replace('.', "/"));
        Ok(match app.start(&class) {
            Ok(()) => match app.stopped() {
                Some(stop) => Err(stop),
                None => Ok(app),
            },
            Err(trap) => Err(app.stop(trap)),
        })
    }

    fn start(&mut self, class: &str) -> VmResult<()> {
        let activity = self.vm.construct(class, "<init>()V", &[])?;
        self.vm.globals.push(activity);
        state(&mut self.vm)?.activity = activity;
        self.vm
            .call("onCreate(Landroid/os/Bundle;)V", &[activity, 0])?;
        self.vm.call("onStart()V", &[activity])?;
        self.vm.call("onResume()V", &[activity])?;
        Ok(())
    }

    fn stop(&mut self, trap: Trap) -> Stop {
        match trap {
            Trap::Exit(_) => Stop::Finished,
            trap => Stop::Crashed(self.vm.describe(&trap)),
        }
    }

    fn stopped(&mut self) -> Option<Stop> {
        let finished = state(&mut self.vm).is_ok_and(|s| s.finished);
        finished.then_some(Stop::Finished)
    }

    fn settle(&mut self, result: VmResult<()>) -> core::result::Result<(), Stop> {
        match result {
            Ok(()) => self.stopped().map_or(Ok(()), Err),
            Err(trap) => Err(self.stop(trap)),
        }
    }

    pub fn manifest(&mut self) -> Option<&Manifest> {
        Some(&state(&mut self.vm).ok()?.manifest)
    }

    /// Deliver a tap in window coordinates.
    pub fn tap(&mut self, x: i32, y: i32) -> core::result::Result<(), Stop> {
        let result = view::tap(&mut self.vm, x, y);
        self.settle(result)
    }

    /// Everything that reacts to a tap, in window coordinates and tree order.
    pub fn targets(&mut self) -> Vec<Rect> {
        view::targets(&mut self.vm).unwrap_or_default()
    }

    /// Run handler messages that are due.
    pub fn tick(&mut self) -> core::result::Result<(), Stop> {
        let result = classes::run_timers(&mut self.vm);
        self.settle(result)
    }

    /// Time the next handler message is due, in host milliseconds.
    pub fn next_timer(&mut self) -> Option<u64> {
        let state = state(&mut self.vm).ok()?;
        state.timers.iter().map(|t| t.0).min()
    }

    /// Whether anything visible changed since the last [`App::draw`].
    pub fn dirty(&mut self) -> bool {
        state(&mut self.vm).is_ok_and(|s| s.dirty)
    }

    /// Lay out and draw the window.
    pub fn draw(&mut self, canvas: &mut Canvas) -> core::result::Result<(), Stop> {
        let result = view::draw(&mut self.vm, &mut self.text, canvas, self.bounds);
        self.settle(result)
    }

    /// Run the activity through pause, stop and destroy.
    pub fn close(mut self) {
        if let Ok(activity) = state(&mut self.vm).map(|s| s.activity) {
            for step in ["onPause()V", "onStop()V", "onDestroy()V"] {
                if let Err(trap) = self.vm.call(step, &[activity]) {
                    let text = self.vm.describe(&trap);
                    self.vm.host.write(text.as_bytes());
                    break;
                }
            }
        }
    }

    /// Calls and backward branches executed so far.
    pub fn steps(&self) -> u64 {
        self.vm.steps
    }

    /// Text shown by every visible text view, in tree order.
    pub fn visible_text(&mut self) -> Vec<String> {
        view::visible_text(&mut self.vm).unwrap_or_default()
    }
}
