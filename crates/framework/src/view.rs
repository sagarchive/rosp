//! View tree: inflation, layout, drawing and hit testing.

use crate::{State, state};
use alloc::{format, string::String, vec::Vec};
use rosp_apk_format::{
    ApkFile,
    res::{Element, ResourceTable, Value},
};
use rosp_dalvik::{Ref, Vm, VmResult, text};
use rosp_ui::{Canvas, Rect, Text};

const TEXT_VIEW: &str = "Landroid/widget/TextView;";
const VIEW_GROUP: &str = "Landroid/view/ViewGroup;";
const LINEAR: &str = "Landroid/widget/LinearLayout;";
const BUTTON: &str = "Landroid/widget/Button;";

const MATCH_PARENT: i32 = -1;
const GONE: i32 = 8;
const INVISIBLE: i32 = 4;
const CENTER_HORIZONTAL: i32 = 1;
const CENTER_VERTICAL: i32 = 0x10;

const WINDOW: u32 = 0xFFFAFAFA;
const ACCENT: u32 = 0xFF1A73E8;

/// Framework attribute IDs, from `android.R.attr`.
mod attr {
    pub const ID: u32 = 0x0101_00d0;
    pub const TEXT_SIZE: u32 = 0x0101_0095;
    pub const TEXT_COLOR: u32 = 0x0101_0098;
    pub const GRAVITY: u32 = 0x0101_00af;
    pub const ORIENTATION: u32 = 0x0101_00c4;
    pub const BACKGROUND: u32 = 0x0101_00d4;
    pub const PADDING: u32 = 0x0101_00d5;
    pub const PADDING_LEFT: u32 = 0x0101_00d6;
    pub const VISIBILITY: u32 = 0x0101_00dc;
    pub const LAYOUT_WIDTH: u32 = 0x0101_00f4;
    pub const LAYOUT_HEIGHT: u32 = 0x0101_00f5;
    pub const LAYOUT_MARGIN: u32 = 0x0101_00f6;
    pub const LAYOUT_MARGIN_LEFT: u32 = 0x0101_00f7;
    pub const TEXT: u32 = 0x0101_014f;
    pub const LAYOUT_WEIGHT: u32 = 0x0101_0181;
    pub const ON_CLICK: u32 = 0x0101_026f;
}

const SIDES: [&str; 4] = ["Left", "Top", "Right", "Bottom"];

fn int(vm: &mut Vm, view: Ref, field: &str) -> VmResult<i32> {
    Ok(vm.field(view, field)? as i32)
}

pub fn set_int(vm: &mut Vm, view: Ref, field: &str, value: i32) -> VmResult<()> {
    vm.set_field(view, field, value as u32 as u64)
}

/// Convert dp to pixels.
pub fn dp(vm: &mut Vm, value: f32) -> VmResult<i32> {
    Ok((value * state(vm)?.density + 0.5) as i32)
}

/// Build the views of a compiled layout.
pub fn inflate(vm: &mut Vm, layout: i32) -> VmResult<Ref> {
    let State { apk, resources, .. } = state(vm)?;
    let (apk, resources) = (apk.clone(), resources.clone());
    let element = ApkFile::open(&apk).and_then(|a| a.xml_resource(&resources, layout as u32));
    let name = || match resources.name(layout as u32) {
        Some(name) => String::from(name),
        None => format!("{layout:#x}"),
    };
    match element {
        Ok(Some(element)) => build(vm, &element, &resources),
        Ok(None) => Err(vm.throw("Landroid/content/res/Resources$NotFoundException;", &name())),
        Err(e) => {
            let text = format!("{}: {e}", name());
            Err(vm.throw("Landroid/view/InflateException;", &text))
        }
    }
}

fn build(vm: &mut Vm, element: &Element, res: &ResourceTable) -> VmResult<Ref> {
    let class = match element.name.as_str() {
        custom if custom.contains('.') => format!("L{};", custom.replace('.', "/")),
        "View" | "ViewGroup" => format!("Landroid/view/{};", element.name),
        name => format!("Landroid/widget/{name};"),
    };
    let State {
        activity: context,
        density,
        ..
    } = *state(vm)?;
    let px = |value: &Value| match value {
        Value::Dimension(_) => value.dimension_px(density).map(|v| (v + 0.5) as i32),
        _ => value.as_int(),
    };
    let view = vm.construct(&class, "<init>(Landroid/content/Context;)V", &[context])?;
    vm.pin(view);
    let is_text = vm.is_instance(view, TEXT_VIEW)?;
    let is_linear = vm.is_instance(view, LINEAR)?;
    for a in &element.attributes {
        let value = res.deref(&a.value);
        let sides = |vm: &mut Vm, prefix: &str, sides: &[&str]| -> VmResult<()> {
            for side in sides {
                set_int(vm, view, &format!("{prefix}{side}"), px(value).unwrap_or(0))?;
            }
            Ok(())
        };
        match a.res_id {
            attr::ID => {
                // The ID itself, not whatever it might resolve to.
                if let Value::Reference(id) = a.value {
                    set_int(vm, view, "id", id as i32)?;
                }
            }
            attr::LAYOUT_WIDTH => set_int(vm, view, "layoutWidth", px(value).unwrap_or(-2))?,
            attr::LAYOUT_HEIGHT => set_int(vm, view, "layoutHeight", px(value).unwrap_or(-2))?,
            attr::PADDING => sides(vm, "padding", &SIDES)?,
            attr::LAYOUT_MARGIN => sides(vm, "margin", &SIDES)?,
            id if (attr::PADDING_LEFT..attr::PADDING_LEFT + 4).contains(&id) => sides(
                vm,
                "padding",
                &SIDES[(id - attr::PADDING_LEFT) as usize..][..1],
            )?,
            id if (attr::LAYOUT_MARGIN_LEFT..attr::LAYOUT_MARGIN_LEFT + 4).contains(&id) => sides(
                vm,
                "margin",
                &SIDES[(id - attr::LAYOUT_MARGIN_LEFT) as usize..][..1],
            )?,
            attr::LAYOUT_WEIGHT => {
                let weight = match value {
                    Value::Float(v) => *v,
                    v => v.as_int().unwrap_or(0) as f32,
                };
                vm.set_field(view, "weight", weight.to_bits() as u64)?;
            }
            attr::BACKGROUND => {
                if let Value::Color(color) = value {
                    set_int(vm, view, "background", *color as i32)?;
                }
            }
            attr::VISIBILITY => {
                let visibility = [0, INVISIBLE, GONE];
                let index = value.as_int().unwrap_or(0) as usize;
                set_int(
                    vm,
                    view,
                    "visibility",
                    visibility.get(index).copied().unwrap_or(0),
                )?;
            }
            attr::ON_CLICK => {
                if let Some(name) = value.as_str() {
                    let name = vm.string(name)?;
                    vm.set_field(view, "onClickName", name as u64)?;
                }
            }
            attr::GRAVITY if is_text || is_linear => {
                set_int(vm, view, "gravity", value.as_int().unwrap_or(0))?
            }
            attr::ORIENTATION if is_linear => {
                set_int(vm, view, "orientation", value.as_int().unwrap_or(0))?
            }
            attr::TEXT if is_text => {
                let text = value.as_str().unwrap_or_default();
                let text = vm.string(text)?;
                vm.set_field(view, "text", text as u64)?;
            }
            attr::TEXT_SIZE if is_text => set_int(vm, view, "textSize", px(value).unwrap_or(14))?,
            attr::TEXT_COLOR if is_text => {
                if let Value::Color(color) = value {
                    set_int(vm, view, "textColor", *color as i32)?;
                }
            }
            _ => {}
        }
    }
    if !element.children.is_empty() {
        if !vm.is_instance(view, VIEW_GROUP)? {
            let text = format!("{} cannot have children", element.name);
            return Err(vm.throw("Landroid/view/InflateException;", &text));
        }
        for child in &element.children {
            let child = build(vm, child, res)?;
            vm.list_mut(view)?.push(child);
        }
    }
    Ok(view)
}

fn children(vm: &mut Vm, view: Ref) -> VmResult<Vec<Ref>> {
    if vm.is_instance(view, VIEW_GROUP)? {
        vm.list(view)
    } else {
        Ok(Vec::new())
    }
}

pub fn find(vm: &mut Vm, view: Ref, id: i32) -> VmResult<Ref> {
    if view == 0 || int(vm, view, "id")? == id {
        return Ok(view);
    }
    for child in children(vm, view)? {
        let found = find(vm, child, id)?;
        if found != 0 {
            return Ok(found);
        }
    }
    Ok(0)
}

fn label(vm: &mut Vm, view: Ref) -> VmResult<String> {
    match vm.field(view, "text")? as Ref {
        0 => Ok(String::new()),
        text => Ok(text::utf8(&vm.char_sequence(text)?)),
    }
}

struct Layout<'a> {
    vm: &'a mut Vm,
    text: &'a mut Text,
}

impl Layout<'_> {
    fn sides(&mut self, view: Ref, prefix: &str) -> VmResult<[i32; 4]> {
        let mut out = [0; 4];
        for (value, side) in out.iter_mut().zip(SIDES) {
            *value = int(self.vm, view, &format!("{prefix}{side}"))?;
        }
        Ok(out)
    }

    /// Size a view would take, excluding margins, given the space available.
    fn measure(&mut self, view: Ref, space: (i32, i32)) -> VmResult<(i32, i32)> {
        let (lw, lh) = (
            int(self.vm, view, "layoutWidth")?,
            int(self.vm, view, "layoutHeight")?,
        );
        let resolve = |spec: i32, space: i32, content: i32| match spec {
            MATCH_PARENT => space,
            exact if exact >= 0 => exact,
            _ => content.min(space),
        };
        let p = self.sides(view, "padding")?;
        let inner = resolve(lw, space.0, space.0) - p[0] - p[2];
        let (mut w, mut h) = (0, 0);
        if self.vm.is_instance(view, TEXT_VIEW)? {
            let size = int(self.vm, view, "textSize")?.clamp(1, 400) as u32;
            let label = label(self.vm, view)?;
            for line in self.text.wrap(&label, size, inner.max(1)) {
                w = w.max(self.text.width(line.trim_end(), size));
                h += self.text.line_height(size);
            }
        } else if self.vm.is_instance(view, VIEW_GROUP)? {
            let vertical = self.vertical(view)?;
            for child in children(self.vm, view)? {
                if int(self.vm, child, "visibility")? == GONE {
                    continue;
                }
                let m = self.sides(child, "margin")?;
                let room = (inner - m[0] - m[2], space.1 - p[1] - p[3] - m[1] - m[3]);
                let (cw, ch) = self.measure(child, room)?;
                let (cw, ch) = (cw + m[0] + m[2], ch + m[1] + m[3]);
                match vertical {
                    Some(true) => (w, h) = (w.max(cw), h + ch),
                    Some(false) => (w, h) = (w + cw, h.max(ch)),
                    None => (w, h) = (w.max(cw), h.max(ch)),
                }
            }
        }
        Ok((
            resolve(lw, space.0, w + p[0] + p[2]).max(0),
            resolve(lh, space.1, h + p[1] + p[3]).max(0),
        ))
    }

    /// Direction of a `LinearLayout`, or `None` for overlapping children.
    fn vertical(&mut self, view: Ref) -> VmResult<Option<bool>> {
        if self.vm.is_instance(view, LINEAR)? {
            Ok(Some(int(self.vm, view, "orientation")? == 1))
        } else {
            Ok(None)
        }
    }

    fn place(&mut self, view: Ref, at: Rect) -> VmResult<()> {
        for (field, value) in [("x", at.x), ("y", at.y), ("w", at.w), ("h", at.h)] {
            set_int(self.vm, view, field, value)?;
        }
        let mut items = Vec::new();
        for child in children(self.vm, view)? {
            if int(self.vm, child, "visibility")? != GONE {
                items.push(child);
            }
        }
        if items.is_empty() {
            return Ok(());
        }
        let p = self.sides(view, "padding")?;
        let inner = Rect::new(
            at.x + p[0],
            at.y + p[1],
            at.w - p[0] - p[2],
            at.h - p[1] - p[3],
        );
        let vertical = self.vertical(view)?;
        let gravity = match vertical {
            Some(_) => int(self.vm, view, "gravity")?,
            None => 0,
        };

        // Natural sizes first; leftover space along the axis goes to weights.
        let mut sizes = Vec::with_capacity(items.len());
        let (mut used, mut weights) = (0, 0.0);
        for &child in &items {
            let m = self.sides(child, "margin")?;
            let weight = f32::from_bits(int(self.vm, child, "weight")? as u32).max(0.0);
            let taken = if vertical.is_some() { used } else { 0 };
            let (mut w, mut h) = (inner.w - m[0] - m[2], inner.h - m[1] - m[3]);
            if vertical == Some(true) {
                h -= taken;
            } else {
                w -= taken;
            }
            let (mut w, mut h) = self.measure(child, (w.max(0), h.max(0)))?;
            if weight > 0.0 {
                // Space for weighted children comes from what the rest leave.
                if vertical == Some(true) { h = 0 } else { w = 0 }
            }
            used += match vertical {
                Some(true) => h + m[1] + m[3],
                _ => w + m[0] + m[2],
            };
            weights += weight;
            sizes.push((w, h, m, weight));
        }
        let length = if vertical == Some(true) {
            inner.h
        } else {
            inner.w
        };
        let spare = (length - used).max(0);
        let mut pen = 0;
        if weights == 0.0
            && (vertical == Some(true) && gravity & 0x70 == CENTER_VERTICAL
                || vertical == Some(false) && gravity & 0x07 == CENTER_HORIZONTAL)
        {
            pen = spare / 2;
        }
        for (child, (mut w, mut h, m, weight)) in items.into_iter().zip(sizes) {
            let share = if weights > 0.0 {
                (spare as f32 * weight / weights) as i32
            } else {
                0
            };
            let (mut x, mut y) = (inner.x + m[0], inner.y + m[1]);
            match vertical {
                Some(true) => {
                    h += share;
                    y += pen;
                    if gravity & 0x07 == CENTER_HORIZONTAL {
                        x = inner.x + (inner.w - w) / 2;
                    }
                    pen += h + m[1] + m[3];
                }
                Some(false) => {
                    w += share;
                    x += pen;
                    if gravity & 0x70 == CENTER_VERTICAL {
                        y = inner.y + (inner.h - h) / 2;
                    }
                    pen += w + m[0] + m[2];
                }
                None => {}
            }
            self.place(child, Rect::new(x, y, w, h))?;
        }
        Ok(())
    }

    fn paint(&mut self, view: Ref, canvas: &mut Canvas) -> VmResult<()> {
        if int(self.vm, view, "visibility")? != 0 {
            return Ok(());
        }
        let at = rect(self.vm, view)?;
        let background = int(self.vm, view, "background")? as u32;
        let button = self.vm.is_instance(view, BUTTON)?;
        if button {
            let color = if background == 0 { ACCENT } else { background };
            let (gap, radius) = (dp(self.vm, 3.0)?, dp(self.vm, 8.0)?);
            canvas.fill_round(at.inset(gap), radius, color);
        } else if background != 0 {
            canvas.fill(at, background);
        }
        if self.vm.is_instance(view, TEXT_VIEW)? {
            let p = self.sides(view, "padding")?;
            let size = int(self.vm, view, "textSize")?.clamp(1, 400) as u32;
            let color = int(self.vm, view, "textColor")? as u32;
            let gravity = int(self.vm, view, "gravity")?;
            let label = label(self.vm, view)?;
            let inner = at.w - p[0] - p[2];
            let lines = self.text.wrap(&label, size, inner.max(1));
            let step = self.text.line_height(size);
            let mut y = at.y + p[1];
            if gravity & 0x70 == CENTER_VERTICAL {
                y += (at.h - p[1] - p[3] - step * lines.len() as i32) / 2;
            }
            for line in lines {
                let line = line.trim_end();
                let mut x = at.x + p[0];
                if gravity & 0x07 == CENTER_HORIZONTAL {
                    x += (inner - self.text.width(line, size)) / 2;
                }
                self.text.draw(canvas, line, x, y, size, color);
                y += step;
            }
        }
        for child in children(self.vm, view)? {
            self.paint(child, canvas)?;
        }
        Ok(())
    }
}

fn rect(vm: &mut Vm, view: Ref) -> VmResult<Rect> {
    Ok(Rect::new(
        int(vm, view, "x")?,
        int(vm, view, "y")?,
        int(vm, view, "w")?,
        int(vm, view, "h")?,
    ))
}

pub fn draw(vm: &mut Vm, text: &mut Text, canvas: &mut Canvas, bounds: Rect) -> VmResult<()> {
    canvas.fill(bounds, WINDOW);
    let state = state(vm)?;
    state.dirty = false;
    let content = state.content;
    if content == 0 {
        return Ok(());
    }
    let mut layout = Layout { vm, text };
    // The window gives its content view the whole area.
    layout.place(content, bounds)?;
    layout.paint(content, canvas)
}

fn click(vm: &mut Vm, view: Ref) -> VmResult<bool> {
    let listener = vm.field(view, "onClick")? as Ref;
    if listener != 0 {
        vm.call("onClick(Landroid/view/View;)V", &[listener, view])?;
        return Ok(true);
    }
    let name = vm.field(view, "onClickName")? as Ref;
    if name != 0 {
        let selector = format!("{}(Landroid/view/View;)V", vm.str(name)?);
        let activity = state(vm)?.activity;
        vm.call(&selector, &[activity, view])?;
        return Ok(true);
    }
    Ok(false)
}

/// Offer a tap to the topmost view under it, then to that view's ancestors.
fn hit(vm: &mut Vm, view: Ref, x: i32, y: i32) -> VmResult<bool> {
    if int(vm, view, "visibility")? != 0 || !rect(vm, view)?.contains(x, y) {
        return Ok(false);
    }
    for child in children(vm, view)?.into_iter().rev() {
        if hit(vm, child, x, y)? {
            return Ok(true);
        }
    }
    click(vm, view)
}

pub fn tap(vm: &mut Vm, x: i32, y: i32) -> VmResult<()> {
    let content = state(vm)?.content;
    if content != 0 {
        hit(vm, content, x, y)?;
    }
    Ok(())
}

/// Rectangles of the visible views that handle taps, from the top down.
pub fn targets(vm: &mut Vm) -> VmResult<Vec<Rect>> {
    fn walk(vm: &mut Vm, view: Ref, out: &mut Vec<Rect>) -> VmResult<()> {
        if int(vm, view, "visibility")? != 0 {
            return Ok(());
        }
        if vm.field(view, "onClick")? != 0 || vm.field(view, "onClickName")? != 0 {
            out.push(rect(vm, view)?);
        }
        for child in children(vm, view)? {
            walk(vm, child, out)?;
        }
        Ok(())
    }
    let mut out = Vec::new();
    let content = state(vm)?.content;
    if content != 0 {
        walk(vm, content, &mut out)?;
    }
    Ok(out)
}

pub fn perform_click(vm: &mut Vm, view: Ref) -> VmResult<u64> {
    Ok(click(vm, view)? as u64)
}

pub fn visible_text(vm: &mut Vm) -> VmResult<Vec<String>> {
    fn walk(vm: &mut Vm, view: Ref, out: &mut Vec<String>) -> VmResult<()> {
        if int(vm, view, "visibility")? != 0 {
            return Ok(());
        }
        if vm.is_instance(view, TEXT_VIEW)? {
            out.push(label(vm, view)?);
        }
        for child in children(vm, view)? {
            walk(vm, child, out)?;
        }
        Ok(())
    }
    let mut out = Vec::new();
    let content = state(vm)?.content;
    if content != 0 {
        walk(vm, content, &mut out)?;
    }
    Ok(out)
}
