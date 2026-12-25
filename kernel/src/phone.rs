//! Buttons and touch screens of real phones: connects the drivers in
//! `rosp-drivers` to what the device tree says this phone has.

use crate::arch::{self, Mmio};
use crate::log;
use crate::virtio::input::Pointer;
use alloc::{boxed::Box, vec::Vec};
use rosp_drivers::{
    Button, Buttons, Clock, Fault, Registers, mediatek,
    qcom::{self, Pins, PowerBus, Qup},
    rpm::PowerProcessor,
    touch::{self, Kind, Touch},
};
use rosp_kcore::fdt::{Device, Tree};

impl Registers for Mmio {
    fn read(&self, offset: usize) -> u32 {
        Mmio::read(*self, offset)
    }
    fn write(&self, offset: usize, value: u32) {
        Mmio::write(*self, offset, value);
    }
    fn fence(&self) {
        arch::fence();
    }
}

pub struct Timer;

impl Clock for Timer {
    fn micros(&self) -> u64 {
        arch::micros()
    }
}

enum Keys {
    Qualcomm {
        pins: Pins<Mmio>,
        volume_up: Option<u32>,
        power: Box<PowerBus<Mmio, Timer>>,
    },
    MediaTek {
        keypad: Mmio,
        /// `None` once the power chip stopped answering.
        wrapper: Option<Mmio>,
    },
}

/// Hardware that fails this many times in a row is not asked again.
const PATIENCE: u32 = 20;

#[derive(Default)]
pub struct Phone {
    keys: Option<Keys>,
    buttons: Buttons,
    key_faults: u32,
    touch: Option<(Qup<Mmio, Timer>, Touch)>,
    touch_faults: u32,
    finger: Option<touch::Point>,
    ticks: u32,
}

fn registers(tree: &Tree, compatible: &str, index: usize) -> Option<Mmio> {
    let at = tree.find(compatible).next()?.reg.get(index)?.0;
    // SAFETY: registers the device tree described.
    Some(unsafe { Mmio::new(at) })
}

/// Memory the main processor shares with the others of a Snapdragon.
pub fn shared_memory(tree: &Tree) -> Option<(u64, u64)> {
    tree.find("qcom,smem").next()?.reg.first().copied()
}

/// Registers of the bus to a Qualcomm power chip.
pub fn power_chip(tree: &Tree) -> Option<[Mmio; 3]> {
    let [core, channels, observer] = [0, 1, 2].map(|i| registers(tree, "qcom,spmi-pmic-arb", i));
    Some([core?, channels?, observer?])
}

fn power_bus([core, channels, observer]: [Mmio; 3]) -> PowerBus<Mmio, Timer> {
    PowerBus::new(&core, channels, observer, Timer)
}

/// Tell a Qualcomm power chip what to do when its line is let go.
pub fn prepare_release(chip: Option<[Mmio; 3]>, restart: bool) {
    if let Some(Err(fault)) = chip.map(|chip| power_bus(chip).on_release(restart)) {
        log!("power chip: {fault:?}");
    }
}

impl Phone {
    pub fn find(tree: &Tree, screen: Option<(u32, u32)>) -> Self {
        let mut phone = Phone::default();
        phone.qualcomm(tree, screen.unwrap_or((1, 1)));
        if let (Some(keypad), Some(wrapper)) = (
            registers(tree, "mediatek,kp", 0),
            registers(tree, "mediatek,mt6768-pwrap", 0),
        ) {
            log!("buttons: MediaTek keypad and power chip");
            phone.keys = Some(Keys::MediaTek {
                keypad,
                wrapper: Some(wrapper),
            });
        }
        phone
    }

    fn qualcomm(&mut self, tree: &Tree, screen: (u32, u32)) -> Option<()> {
        let pins = Pins(registers(tree, "qcom,msm8916-pinctrl", 0)?);
        let power = Box::new(power_bus(power_chip(tree)?));
        // lk2nd adds the exact panel to the entry of the phone it runs on.
        let phones = tree.devices.iter().filter(|d| d.own.contains_key("model"));
        let model = phones.into_iter().find(|d| d.compatible.len() > 1);
        let family = tree.find(&tree.loader).next();
        let known = |name: &str| {
            [model, family]
                .into_iter()
                .flatten()
                .find_map(|d| d.own.get(name))
        };
        match model {
            Some(model) => log!("phone: {}", model.compatible.join(", ")),
            None => log!("phone: not one with known wiring; {:?}", tree.loader),
        }
        let volume_up = known("volume-up").and_then(|v| v.first()).copied();
        if let Some(pin) = volume_up {
            log!("volume up: pin {pin}");
            pins.input(pin);
        }
        if let Some(model) = model {
            supply_touch(tree, model);
            let clocks = registers(tree, "qcom,gcc-msm8916", 0);
            match clocks.map(|clocks| start_touch(model, clocks, &pins, screen)) {
                Some(Ok(touch)) => self.touch = Some(touch),
                Some(Err(fault)) => log!("touch screen: {fault:?}"),
                None => {}
            }
        }
        log!("buttons: Qualcomm pins and power chip");
        self.keys = Some(Keys::Qualcomm {
            pins,
            volume_up,
            power,
        });
        Some(())
    }

    /// Call on every timer tick. Returns new presses and finger movements.
    pub fn poll(&mut self) -> (Vec<Button>, Option<Pointer>) {
        self.ticks = self.ticks.wrapping_add(1);
        if self.ticks.is_multiple_of(2) {
            (self.poll_keys(), None)
        } else {
            (Vec::new(), self.poll_touch())
        }
    }

    fn poll_keys(&mut self) -> Vec<Button> {
        let state = match &self.keys {
            None => return Vec::new(),
            Some(Keys::Qualcomm {
                pins,
                volume_up,
                power,
            }) => power.buttons().map(|(power, down)| {
                let up = volume_up.is_some_and(|pin| !pins.is_high(pin));
                [down, up, power]
            }),
            Some(Keys::MediaTek { keypad, wrapper }) => {
                let down = mediatek::volume_down(keypad);
                match wrapper {
                    Some(wrapper) => mediatek::power_chip_buttons(wrapper, &Timer)
                        .map(|(power, up)| [down, up, power]),
                    None => Ok([down, false, false]),
                }
            }
        };
        match state {
            Ok(down) => {
                self.key_faults = 0;
                self.buttons.sample(down).collect()
            }
            Err(fault) => {
                self.key_faults += 1;
                if self.key_faults == PATIENCE {
                    log!("buttons: gave up on the power chip, {fault:?}");
                    match &mut self.keys {
                        Some(Keys::MediaTek { wrapper, .. }) => *wrapper = None,
                        _ => self.keys = None,
                    }
                }
                Vec::new()
            }
        }
    }

    fn poll_touch(&mut self) -> Option<Pointer> {
        let (bus, touch) = self.touch.as_ref()?;
        match touch.read(bus) {
            Ok(None) => {
                self.touch_faults = 0;
                None
            }
            Ok(Some(finger)) => {
                self.touch_faults = 0;
                if finger == self.finger {
                    return None;
                }
                // When the finger lifts, that happens where it last was.
                let at = finger.or(self.finger)?;
                self.finger = finger;
                Some(Pointer {
                    x: at.x,
                    y: at.y,
                    down: finger.is_some(),
                })
            }
            Err(fault) => {
                self.touch_faults += 1;
                if self.touch_faults == PATIENCE {
                    log!("touch screen: gave up, {fault:?}");
                    self.touch = None;
                }
                None
            }
        }
    }
}

/// Turn on the regulators of the touch chip. If this fails, the chip may still
/// have power: some bootloaders leave it on.
fn supply_touch(tree: &Tree, model: &Device) {
    let open = || {
        let memory = registers(tree, "qcom,smem", 0).ok_or(Fault::Unsupported)?;
        let doorbell = registers(tree, "qcom,msm8916-apcs-kpss-global", 0);
        PowerProcessor::open(memory, doorbell.ok_or(Fault::Unsupported)?, Timer)
    };
    let list = model.own.get("regulators").map_or(&[][..], |v| &v[..]);
    let mut processor = match open() {
        Ok(processor) => processor,
        Err(fault) => return log!("power processor: {fault:?}"),
    };
    for [number, microvolts] in list.as_chunks::<2>().0 {
        match processor.enable_regulator(*number, *microvolts) {
            Ok(()) => log!("regulator {number}: {} mV", microvolts / 1000),
            Err(fault) => log!("regulator {number}: {fault:?}"),
        }
    }
}

/// Connect the touch chip as this model wires it, and look for it.
fn start_touch(
    model: &Device,
    clocks: Mmio,
    pins: &Pins<Mmio>,
    screen: (u32, u32),
) -> Result<(Qup<Mmio, Timer>, Touch), Fault> {
    let list = |name: &str| model.own.get(name).map_or(&[][..], |v| &v[..]);
    let [bus, engine, data, clock, function] = *list("i2c") else {
        return Err(Fault::Unsupported);
    };
    if let [pin] = *list("power-pin") {
        log!("touch screen: power through pin {pin}");
        pins.output(pin, true);
    }
    for pin in [data, clock] {
        pins.assign(pin, function);
    }
    log!("touch screen: I2C controller {engine}");
    qcom::enable_i2c_clock(&clocks, &Timer, engine as usize)?;
    if let [pin, active] = *list("reset-pin") {
        pins.output(pin, active != 0);
        Timer.sleep(10_000);
        pins.output(pin, active == 0);
    }
    // SAFETY: registers the device tree described.
    let bus = Qup::new(unsafe { Mmio::new(bus as u64) }, Timer);
    let mut last = Fault::Unsupported;
    // Some models were built with chips from different makers.
    for chip in list("touch").as_chunks::<2>().0 {
        let kind = match chip[0] {
            1 => Kind::Synaptics,
            2 => Kind::FocalTech,
            _ => Kind::Goodix,
        };
        match touch::start(&bus, &Timer, kind, chip[1] as u8, screen) {
            Ok(touch) => {
                log!("touch screen: {kind:?} at {:#x}", chip[1]);
                return Ok((bus, touch));
            }
            Err(fault) => last = fault,
        }
    }
    Err(last)
}
