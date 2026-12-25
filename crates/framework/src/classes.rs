//! `android.*` classes.

use crate::state;
use crate::view::{self, dp, set_int};
use alloc::{format, vec::Vec};
use rosp_dalvik::{ACC_STATIC as S, ClassDecl, Kind, Ref, Static, Vm, VmResult, wide};

const OBJECT: &str = "Ljava/lang/Object;";
const CONTEXT: &str = "Landroid/content/Context;";
const RUNTIME: &str = "Ljava/lang/RuntimeException;";

const PLAIN: ClassDecl = ClassDecl {
    name: "",
    superclass: OBJECT,
    interfaces: &[],
    kind: Kind::Plain,
    fields: &[],
    statics: &[],
    methods: &[],
};

const fn named(name: &'static str, superclass: &'static str) -> ClassDecl {
    ClassDecl {
        name,
        superclass,
        ..PLAIN
    }
}

fn nothing(_: &mut Vm, _: &[u32]) -> VmResult<u64> {
    Ok(0)
}

fn set_content(vm: &mut Vm, view: Ref) -> VmResult<u64> {
    vm.globals.push(view);
    let state = state(vm)?;
    let old = core::mem::replace(&mut state.content, view);
    state.dirty = true;
    release(vm, old);
    Ok(0)
}

/// Drop one global reference to `at`.
fn release(vm: &mut Vm, at: Ref) {
    if let Some(i) = vm.globals.iter().position(|g| *g == at) {
        vm.globals.swap_remove(i);
    }
}

fn get_string(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let resources = state(vm)?.resources.clone();
    match resources.resolve(a[1]).and_then(|v| v.as_str()) {
        Some(text) => Ok(vm.string(text)? as u64),
        None => {
            let text = format!("String resource ID {:#x}", a[1]);
            Err(vm.throw("Landroid/content/res/Resources$NotFoundException;", &text))
        }
    }
}

fn dirty(vm: &mut Vm) -> VmResult<u64> {
    state(vm)?.dirty = true;
    Ok(0)
}

fn log(vm: &mut Vm, level: char, a: &[u32]) -> VmResult<u64> {
    let tag = vm.to_java_string(a[0])?;
    let text = vm.to_java_string(a[1])?;
    let [tag, text] = [tag, text].map(|t| rosp_dalvik::text::utf8(&t));
    vm.host.write(format!("{level}/{tag}: {text}\n").as_bytes());
    Ok(0)
}

fn post(vm: &mut Vm, runnable: Ref, delay: u64) -> VmResult<u64> {
    let due = vm.host.millis().saturating_add(delay);
    vm.globals.push(runnable);
    let state = state(vm)?;
    state.sequence += 1;
    let sequence = state.sequence;
    state.timers.push((due, sequence, runnable));
    Ok(1)
}

/// Run what is due now, but not messages those runs post.
pub fn run_timers(vm: &mut Vm) -> VmResult<()> {
    let now = vm.host.millis();
    let last = state(vm)?.sequence;
    loop {
        let timers = &mut state(vm)?.timers;
        let due = timers.iter().enumerate();
        let due = due.filter(|(_, t)| t.0 <= now && t.1 <= last);
        let Some((i, _)) = due.min_by_key(|(_, t)| (t.0, t.1)) else {
            return Ok(());
        };
        let runnable = timers.remove(i).2;
        let result = vm.call("run()V", &[runnable]);
        release(vm, runnable);
        result?;
    }
}

fn color_component(v: u32) -> u32 {
    v & 0xFF
}

fn parse_color(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    let text = vm.str(a[0])?;
    let hex = text
        .strip_prefix('#')
        .filter(|h| h.len() == 6 || h.len() == 8);
    match hex.and_then(|h| Some((h.len(), u32::from_str_radix(h, 16).ok()?))) {
        Some((6, rgb)) => Ok((rgb | 0xFF00_0000) as u64),
        Some((_, argb)) => Ok(argb as u64),
        None => Err(vm.throw("Ljava/lang/IllegalArgumentException;", "Unknown color")),
    }
}

/// Copy a `LayoutParams` object onto the view it is given with. Later changes
/// to the object have no effect until it is set again.
fn apply_params(vm: &mut Vm, view: Ref, params: Ref) -> VmResult<()> {
    for (from, to) in [("width", "layoutWidth"), ("height", "layoutHeight")] {
        let v = vm.field(params, from)?;
        vm.set_field(view, to, v)?;
    }
    if vm.is_instance(params, "Landroid/view/ViewGroup$MarginLayoutParams;")? {
        for side in ["Left", "Top", "Right", "Bottom"] {
            let v = vm.field(params, &format!("{}Margin", side.to_lowercase()))?;
            vm.set_field(view, &format!("margin{side}"), v)?;
        }
    }
    if vm.is_instance(params, "Landroid/widget/LinearLayout$LayoutParams;")? {
        let v = vm.field(params, "weight")?;
        vm.set_field(view, "weight", v)?;
    }
    dirty(vm)?;
    Ok(())
}

fn add_view(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    if vm.heap.get(a[1]).is_none() {
        return Err(vm.throw(
            "Ljava/lang/IllegalArgumentException;",
            "Cannot add a null child view to a ViewGroup",
        ));
    }
    if vm.field(a[1], "parent")? != 0 {
        return Err(vm.throw(
            "Ljava/lang/IllegalStateException;",
            "The specified child already has a parent",
        ));
    }
    vm.set_field(a[1], "parent", a[0] as u64)?;
    vm.list_mut(a[0])?.push(a[1]);
    dirty(vm)
}

fn set_params(vm: &mut Vm, a: &[u32]) -> VmResult<u64> {
    for (field, value) in ["width", "height"].iter().zip(&a[1..]) {
        vm.set_field(a[0], field, *value as u64)?;
    }
    Ok(0)
}

macro_rules! setter {
    ($selector:literal, $field:literal) => {
        ($selector, 0, |vm, a| {
            vm.set_field(a[0], $field, a[1] as u64)?;
            dirty(vm)
        })
    };
}

macro_rules! getter {
    ($selector:literal, $field:literal) => {
        ($selector, 0, |vm, a| vm.field(a[0], $field))
    };
}

macro_rules! log_level {
    ($name:literal, $level:literal) => {
        (
            concat!($name, "(Ljava/lang/String;Ljava/lang/String;)I"),
            S,
            |vm, a| log(vm, $level, a),
        )
    };
}

pub static CLASSES: &[ClassDecl] = &[
    named("Landroid/content/res/Resources$NotFoundException;", RUNTIME),
    named("Landroid/view/InflateException;", RUNTIME),
    named("Landroid/view/View$OnClickListener;", OBJECT),
    named("Landroid/os/Bundle;", OBJECT),
    ClassDecl {
        methods: &[
            ("<init>()V", 0, nothing),
            ("getString(I)Ljava/lang/String;", 0, get_string),
            ("getPackageName()Ljava/lang/String;", 0, |vm, _| {
                let name = state(vm)?.manifest.package.clone();
                Ok(vm.string(&name)? as u64)
            }),
            (
                "getApplicationContext()Landroid/content/Context;",
                0,
                |vm, _| Ok(state(vm)?.activity as u64),
            ),
        ],
        ..named(CONTEXT, OBJECT)
    },
    ClassDecl {
        methods: &[
            ("onCreate(Landroid/os/Bundle;)V", 0, nothing),
            ("onStart()V", 0, nothing),
            ("onResume()V", 0, nothing),
            ("onPause()V", 0, nothing),
            ("onStop()V", 0, nothing),
            ("onDestroy()V", 0, nothing),
            ("setContentView(I)V", 0, |vm, a| {
                let view = view::inflate(vm, a[1] as i32)?;
                set_content(vm, view)
            }),
            ("setContentView(Landroid/view/View;)V", 0, |vm, a| {
                set_content(vm, a[1])
            }),
            ("findViewById(I)Landroid/view/View;", 0, |vm, a| {
                let content = state(vm)?.content;
                Ok(view::find(vm, content, a[1] as i32)? as u64)
            }),
            ("finish()V", 0, |vm, _| {
                state(vm)?.finished = true;
                Ok(0)
            }),
            ("isFinishing()Z", 0, |vm, _| Ok(state(vm)?.finished as u64)),
            // Everything runs on the UI thread.
            ("runOnUiThread(Ljava/lang/Runnable;)V", 0, |vm, a| {
                vm.call("run()V", &a[1..])
            }),
        ],
        ..named("Landroid/app/Activity;", CONTEXT)
    },
    ClassDecl {
        fields: &[
            ("id", "I"),
            ("x", "I"),
            ("y", "I"),
            ("w", "I"),
            ("h", "I"),
            ("layoutWidth", "I"),
            ("layoutHeight", "I"),
            ("weight", "F"),
            ("paddingLeft", "I"),
            ("paddingTop", "I"),
            ("paddingRight", "I"),
            ("paddingBottom", "I"),
            ("marginLeft", "I"),
            ("marginTop", "I"),
            ("marginRight", "I"),
            ("marginBottom", "I"),
            ("visibility", "I"),
            ("background", "I"),
            ("parent", "Landroid/view/View;"),
            ("onClick", "Landroid/view/View$OnClickListener;"),
            ("onClickName", "Ljava/lang/String;"),
            ("tag", OBJECT),
        ],
        methods: &[
            ("<init>(Landroid/content/Context;)V", 0, |vm, a| {
                set_int(vm, a[0], "id", -1)?;
                // As a child of a vertical LinearLayout would get by default.
                set_int(vm, a[0], "layoutWidth", -1)?;
                set_int(vm, a[0], "layoutHeight", -2)?;
                Ok(0)
            }),
            setter!("setId(I)V", "id"),
            getter!("getId()I", "id"),
            setter!("setBackgroundColor(I)V", "background"),
            setter!("setVisibility(I)V", "visibility"),
            getter!("getVisibility()I", "visibility"),
            setter!("setTag(Ljava/lang/Object;)V", "tag"),
            getter!("getTag()Ljava/lang/Object;", "tag"),
            getter!("getWidth()I", "w"),
            getter!("getHeight()I", "h"),
            setter!(
                "setOnClickListener(Landroid/view/View$OnClickListener;)V",
                "onClick"
            ),
            ("performClick()Z", 0, |vm, a| view::perform_click(vm, a[0])),
            ("invalidate()V", 0, |vm, _| dirty(vm)),
            ("getContext()Landroid/content/Context;", 0, |vm, _| {
                Ok(state(vm)?.activity as u64)
            }),
            ("findViewById(I)Landroid/view/View;", 0, |vm, a| {
                Ok(view::find(vm, a[0], a[1] as i32)? as u64)
            }),
            ("setPadding(IIII)V", 0, |vm, a| {
                for (side, v) in ["Left", "Top", "Right", "Bottom"].iter().zip(&a[1..]) {
                    vm.set_field(a[0], &format!("padding{side}"), *v as u64)?;
                }
                dirty(vm)
            }),
            (
                "setLayoutParams(Landroid/view/ViewGroup$LayoutParams;)V",
                0,
                |vm, a| {
                    apply_params(vm, a[0], a[1])?;
                    Ok(0)
                },
            ),
        ],
        ..named("Landroid/view/View;", OBJECT)
    },
    ClassDecl {
        kind: Kind::List,
        methods: &[
            ("addView(Landroid/view/View;)V", 0, add_view),
            (
                "addView(Landroid/view/View;Landroid/view/ViewGroup$LayoutParams;)V",
                0,
                |vm, a| {
                    add_view(vm, a)?;
                    apply_params(vm, a[1], a[2])?;
                    Ok(0)
                },
            ),
            ("removeAllViews()V", 0, |vm, a| {
                for child in core::mem::take(vm.list_mut(a[0])?) {
                    vm.set_field(child, "parent", 0)?;
                }
                dirty(vm)
            }),
            ("getChildCount()I", 0, |vm, a| {
                Ok(vm.list(a[0])?.len() as u64)
            }),
            ("getChildAt(I)Landroid/view/View;", 0, |vm, a| {
                Ok(vm.list(a[0])?.get(a[1] as usize).copied().unwrap_or(0) as u64)
            }),
        ],
        ..named("Landroid/view/ViewGroup;", "Landroid/view/View;")
    },
    ClassDecl {
        fields: &[("orientation", "I"), ("gravity", "I")],
        methods: &[
            setter!("setOrientation(I)V", "orientation"),
            setter!("setGravity(I)V", "gravity"),
        ],
        ..named("Landroid/widget/LinearLayout;", "Landroid/view/ViewGroup;")
    },
    ClassDecl {
        fields: &[("width", "I"), ("height", "I")],
        methods: &[("<init>(II)V", 0, set_params)],
        ..named("Landroid/view/ViewGroup$LayoutParams;", OBJECT)
    },
    ClassDecl {
        fields: &[
            ("leftMargin", "I"),
            ("topMargin", "I"),
            ("rightMargin", "I"),
            ("bottomMargin", "I"),
        ],
        methods: &[("setMargins(IIII)V", 0, |vm, a| {
            let sides = ["leftMargin", "topMargin", "rightMargin", "bottomMargin"];
            for (side, v) in sides.iter().zip(&a[1..]) {
                vm.set_field(a[0], side, *v as u64)?;
            }
            Ok(0)
        })],
        ..named(
            "Landroid/view/ViewGroup$MarginLayoutParams;",
            "Landroid/view/ViewGroup$LayoutParams;",
        )
    },
    ClassDecl {
        fields: &[("weight", "F")],
        methods: &[("<init>(IIF)V", 0, |vm, a| {
            set_params(vm, &a[..3])?;
            vm.set_field(a[0], "weight", a[3] as u64)?;
            Ok(0)
        })],
        ..named(
            "Landroid/widget/LinearLayout$LayoutParams;",
            "Landroid/view/ViewGroup$MarginLayoutParams;",
        )
    },
    ClassDecl {
        fields: &[
            ("text", "Ljava/lang/CharSequence;"),
            ("textSize", "I"),
            ("textColor", "I"),
            ("gravity", "I"),
        ],
        methods: &[
            ("<init>(Landroid/content/Context;)V", 0, |vm, a| {
                vm.call_static(
                    "Landroid/view/View;",
                    "<init>(Landroid/content/Context;)V",
                    a,
                )?;
                let size = dp(vm, 14.0)?;
                set_int(vm, a[0], "textSize", size)?;
                set_int(vm, a[0], "textColor", 0xFF2A2A2Au32 as i32)?;
                Ok(0)
            }),
            ("setText(Ljava/lang/CharSequence;)V", 0, |vm, a| {
                // Copied, so later edits to a builder do not show through.
                let text = match a[1] {
                    0 => Vec::new(),
                    at => vm.char_sequence(at)?.to_vec(),
                };
                let text = vm.string16(&text)?;
                vm.set_field(a[0], "text", text as u64)?;
                dirty(vm)
            }),
            ("setText(I)V", 0, |vm, a| {
                let text = get_string(vm, a)?;
                vm.set_field(a[0], "text", text)?;
                dirty(vm)
            }),
            ("getText()Ljava/lang/CharSequence;", 0, |vm, a| {
                match vm.field(a[0], "text")? {
                    0 => Ok(vm.string("")? as u64),
                    text => Ok(text),
                }
            }),
            ("setTextSize(F)V", 0, |vm, a| {
                let size = dp(vm, f32::from_bits(a[1]))?;
                set_int(vm, a[0], "textSize", size)?;
                dirty(vm)
            }),
            setter!("setTextColor(I)V", "textColor"),
            setter!("setGravity(I)V", "gravity"),
        ],
        ..named("Landroid/widget/TextView;", "Landroid/view/View;")
    },
    ClassDecl {
        methods: &[("<init>(Landroid/content/Context;)V", 0, |vm, a| {
            let init = "<init>(Landroid/content/Context;)V";
            vm.call_static("Landroid/widget/TextView;", init, a)?;
            set_int(vm, a[0], "textColor", -1)?;
            set_int(vm, a[0], "gravity", 0x11)?;
            let padding = dp(vm, 13.0)?;
            for side in ["paddingTop", "paddingBottom", "paddingLeft", "paddingRight"] {
                set_int(vm, a[0], side, padding)?;
            }
            Ok(0)
        })],
        ..named("Landroid/widget/Button;", "Landroid/widget/TextView;")
    },
    ClassDecl {
        statics: &[
            ("BLACK", "I", Static::Int(0xFF000000u32 as i32)),
            ("WHITE", "I", Static::Int(-1)),
        ],
        methods: &[
            ("rgb(III)I", S, |_, a| {
                let [r, g, b] = [a[0], a[1], a[2]].map(color_component);
                Ok((0xFF00_0000 | r << 16 | g << 8 | b) as u64)
            }),
            ("argb(IIII)I", S, |_, a| {
                let [x, r, g, b] = [a[0], a[1], a[2], a[3]].map(color_component);
                Ok((x << 24 | r << 16 | g << 8 | b) as u64)
            }),
            ("parseColor(Ljava/lang/String;)I", S, parse_color),
        ],
        ..named("Landroid/graphics/Color;", OBJECT)
    },
    ClassDecl {
        methods: &[
            log_level!("v", 'V'),
            log_level!("d", 'D'),
            log_level!("i", 'I'),
            log_level!("w", 'W'),
            log_level!("e", 'E'),
        ],
        ..named("Landroid/util/Log;", OBJECT)
    },
    ClassDecl {
        methods: &[
            ("<init>()V", 0, nothing),
            ("post(Ljava/lang/Runnable;)Z", 0, |vm, a| post(vm, a[1], 0)),
            ("postDelayed(Ljava/lang/Runnable;J)Z", 0, |vm, a| {
                post(vm, a[1], (wide(a[2], a[3]) as i64).max(0) as u64)
            }),
            ("removeCallbacks(Ljava/lang/Runnable;)V", 0, |vm, a| {
                let timers = &mut state(vm)?.timers;
                let before = timers.len();
                timers.retain(|t| t.2 != a[1]);
                for _ in 0..before - state(vm)?.timers.len() {
                    release(vm, a[1]);
                }
                Ok(0)
            }),
        ],
        ..named("Landroid/os/Handler;", OBJECT)
    },
];
