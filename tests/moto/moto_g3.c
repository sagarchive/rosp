/*
 * Moto G (3rd generation, 2015, "osprey"): the parts of its Snapdragon 410
 * that a bootloader and a kernel touch, at their real addresses.
 *
 * It starts where the phone's own bootloader hands over to the program in the
 * boot partition: 32-bit, non-secure EL1, with the screen on.
 *
 * What the real chip forbids is an error here: memory of TrustZone and the
 * hypervisor, registers of a block whose clock is off, regulators of the power
 * chip (they belong to the "RPM" power processor). Such errors, and everything
 * worth knowing, go to standard error with "moto: " in front.
 *
 * SPDX-License-Identifier: GPL-2.0-or-later
 */
#include "qemu/osdep.h"
#include "qemu/units.h"
#include "qemu/timer.h"
#include "qemu/main-loop.h"
#include "qemu/guest-random.h"
#include "qemu/error-report.h"
#include "qapi/error.h"
#include "cpu.h"
#include "internals.h"
#include "exec/address-spaces.h"
#include "exec/exec-all.h"
#include "hw/boards.h"
#include "hw/irq.h"
#include "hw/qdev-properties.h"
#include "hw/sysbus.h"
#include "hw/arm/linux-boot-if.h"
#include "hw/intc/arm_gic.h"
#include "hw/intc/arm_gic_common.h"
#include "hw/sd/sdhci.h"
#include "hw/sd/sd.h"
#include "chardev/char-fe.h"
#include "sysemu/blockdev.h"
#include "sysemu/block-backend.h"
#include "sysemu/runstate.h"
#include "sysemu/sysemu.h"
#include "sysemu/reset.h"
#include "ui/console.h"
#include "ui/surface.h"

#define SPIS 256
#define RAM 0x80000000u
#define SMEM 0x86300000u
#define TAGS 0x81E00000u        /* aboot: DDR_START + 0x1E00000 */
#define KERNEL 0x80008000u
#define SCREEN 0x83200000u
#define WIDTH 720
#define HEIGHT 1280
#define PINS 122

#define note(...) do { fprintf(stderr, "moto: " __VA_ARGS__); \
                       fputc('\n', stderr); } while (0)
/* Something the real phone would punish with a crash or silence. */
#define wrong(...) note("WRONG: " __VA_ARGS__)

#include "moto_g3_clocks.h.inc"

typedef struct Transfer {
    uint32_t len, at;
    uint8_t data[];
} Transfer;

typedef struct Moto {
    MachineState parent;

    ARMCPU *cpu;
    DeviceState *gic;
    MemoryRegion other, imem, screen_registers, vendor;

    /* Registers nothing here models: remembered, and reported once. */
    GHashTable *unknown;

    /* Clock controller */
    uint32_t gcc[0x80000 / 4];

    /* Pins */
    uint32_t pin_config[PINS], pin_out[PINS];
    /* From the outside: 0 low, 1 high, -1 not connected. */
    int8_t pin_outside[PINS];
    uint32_t pin_irq_config[PINS];
    bool pin_irq[PINS], pin_was[PINS];

    /* Power chip */
    uint8_t *power;
    struct { uint32_t status, data[2]; int64_t done; } bank[2][256];
    uint32_t to_write[256][2];

    /* Buttons: 1 power, 2 volume down, 4 volume up */
    uint32_t keys;

    /* I2C controller 2 and the touch chip */
    struct {
        uint32_t config, state, io_mode, status, errors, control, reads;
        uint32_t out[16];
        int queued;
        uint8_t in[256];
        int in_len, in_at;
        int64_t done;
        uint32_t mode, flags, mask;
        QEMUTimer *timer;
    } qup;
    struct {
        int64_t on_since;
        bool on;
        uint8_t regs[2][256], page, at;
        int x, y;
    } touch;

    /* Memory-mapped timer, watchdog */
    uint64_t compare;
    uint32_t timer_control;
    QEMUTimer *timer, *bite;
    uint32_t wdt[8];
    bool arm_watchdog;

    /* USB */
    CharBackend usb_chr;
    uint32_t usb[0x100];
    uint32_t usb_step;
    QEMUTimer *usb_timer;
    GQueue *to_phone;
    uint8_t head[4];
    uint32_t head_len;
    Transfer *incoming;

    /* Serial port */
    CharBackend serial;
    uint32_t left;

    QemuConsole *console;
} Moto;

#define TYPE_MOTO MACHINE_TYPE_NAME("moto-g3")
DECLARE_INSTANCE_CHECKER(Moto, MOTO, TYPE_MOTO)

static Moto *the_phone;

static uint64_t counter(void)
{
    return muldiv64(qemu_clock_get_ns(QEMU_CLOCK_VIRTUAL), 19200000,
                    NANOSECONDS_PER_SECOND);
}

static int64_t now(void)
{
    return qemu_clock_get_ns(QEMU_CLOCK_VIRTUAL);
}

static uint64_t where(void)
{
    CPUARMState *env = &the_phone->cpu->env;
    return env->aarch64 ? env->pc : env->regs[15];
}

static void irq(Moto *m, int spi, bool level)
{
    qemu_set_irq(qdev_get_gpio_in(m->gic, spi), level);
}

static uint32_t load(hwaddr at)
{
    return address_space_ldl_le(&address_space_memory, at,
                                MEMTXATTRS_UNSPECIFIED, NULL);
}

static void store(hwaddr at, uint32_t value)
{
    address_space_stl_le(&address_space_memory, at, value,
                         MEMTXATTRS_UNSPECIFIED, NULL);
}

#define REGION(name, bytes)                                             \
    static const MemoryRegionOps name##_ops = {                         \
        .read = name##_read, .write = name##_write,                     \
        .endianness = DEVICE_LITTLE_ENDIAN,                             \
        .valid = { .min_access_size = 1, .max_access_size = 8 },        \
        .impl = { .min_access_size = bytes, .max_access_size = 4 },     \
    }

/* ---- Registers without a model ---- */

static uint64_t other_read(void *opaque, hwaddr at, unsigned size)
{
    Moto *m = opaque;
    gpointer key = GUINT_TO_POINTER((uint32_t)at & ~3u), value = NULL;

    if (!g_hash_table_lookup_extended(m->unknown, key, NULL, &value)) {
        note("no model: read of 0x%08x from 0x%" PRIx64, (uint32_t)at, where());
        g_hash_table_insert(m->unknown, key, NULL);
    }
    return GPOINTER_TO_UINT(value) >> (at & 3) * 8;
}

static void other_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    Moto *m = opaque;
    gpointer key = GUINT_TO_POINTER((uint32_t)at & ~3u);

    if (!g_hash_table_contains(m->unknown, key)) {
        note("no model: write of 0x%x to 0x%08x from 0x%" PRIx64,
             (uint32_t)value, (uint32_t)at, where());
    }
    g_hash_table_insert(m->unknown, key, GUINT_TO_POINTER((uint32_t)value));
}
REGION(other, 1);

/* ---- Memory of TrustZone and the hypervisor ---- */

static MemTxResult guard_read(void *opaque, hwaddr at, uint64_t *value,
                              unsigned size, MemTxAttrs attrs)
{
    wrong("read of protected memory %s+0x%x from 0x%" PRIx64,
          (char *)opaque, (uint32_t)at, where());
    *value = 0;
    return MEMTX_ERROR;
}

static MemTxResult guard_write(void *opaque, hwaddr at, uint64_t value,
                               unsigned size, MemTxAttrs attrs)
{
    wrong("write to protected memory %s+0x%x from 0x%" PRIx64,
          (char *)opaque, (uint32_t)at, where());
    return MEMTX_ERROR;
}
static const MemoryRegionOps guard_ops = {
    .read_with_attrs = guard_read, .write_with_attrs = guard_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
};

/* ---- Clock controller ---- */

static bool in_table(const uint32_t *table, int n, uint32_t at)
{
    for (int i = 0; i < n; i++) {
        if (table[i] == at) {
            return true;
        }
    }
    return false;
}

static bool clock_on(Moto *m, uint32_t branch)
{
    static const struct { uint32_t branch, vote; } voted[] = {
        { 0x01008, 1 << 10 }, { 0x01004, 1 << 9 }, { 0x1300C, 1 << 7 },
        { 0x13004, 1 << 8 }, { 0x16024, 1 }, { 0x16020, 2 }, { 0x1601C, 4 },
    };
    for (int i = 0; i < ARRAY_SIZE(voted); i++) {
        if (voted[i].branch == branch && m->gcc[0x45004 / 4] & voted[i].vote) {
            return true;
        }
    }
    return m->gcc[branch / 4] & 1;
}

static uint64_t gcc_read(void *opaque, hwaddr at, unsigned size)
{
    Moto *m = opaque;
    uint32_t value = m->gcc[at / 4];

    if (in_table(clock_branches, ARRAY_SIZE(clock_branches), at)) {
        value = (value & 0x7FFFFFFF) | (clock_on(m, at) ? 0 : 1u << 31);
    } else if (at == 0x2101C || at == 0x2001C) {
        value |= 1 << 17; /* these oscillators always run */
    } else if (at == 0x4D078) {
        value |= 1u << 31; /* the screen's power domain is on */
    }
    return value;
}

static void gcc_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    Moto *m = opaque;

    if (in_table(clock_sources, ARRAY_SIZE(clock_sources), at)) {
        value &= ~1; /* the update has happened */
    }
    m->gcc[at / 4] = value;
}
REGION(gcc, 4);

/* ---- Pins ---- */

static bool touch_powered(Moto *m);

static bool pin_level(Moto *m, int pin)
{
    uint32_t config = m->pin_config[pin];

    if (pin == 107 && m->keys & 4) {
        return false;
    }
    if (config & 1 << 9 && (config >> 2 & 15) == 0) {
        return m->pin_out[pin] & 2;
    }
    if (m->pin_outside[pin] >= 0) {
        return m->pin_outside[pin];
    }
    return (config & 3) == 3; /* pulled up, or down or floating */
}

/* The interrupt that all pins share. */
static void pins_update(Moto *m)
{
    bool any = false;

    for (int i = 0; i < PINS; i++) {
        uint32_t config = m->pin_irq_config[i];
        bool level = pin_level(m, i), high = config & 2, hit;

        if (!config) {
            continue;
        }
        switch (config >> 2 & 3) {
        case 0:
            hit = level == high;
            break;
        case 1:
            hit = level == high && m->pin_was[i] != level;
            break;
        case 2:
            hit = level != high && m->pin_was[i] != level;
            break;
        default:
            hit = m->pin_was[i] != level;
        }
        m->pin_was[i] = level;
        m->pin_irq[i] |= hit && config & 1 << 4;
        any |= m->pin_irq[i] && config & 1 && (config >> 5 & 7) == 4;
    }
    irq(m, 208, any);
}

static uint64_t pins_read(void *opaque, hwaddr at, unsigned size)
{
    Moto *m = opaque;
    int pin = at >> 12;

    if (pin < PINS && (at & 0xFFF) < 0x10) {
        switch (at & 0xFFF) {
        case 0:
            return m->pin_config[pin];
        case 4:
            return (m->pin_out[pin] & 2) | pin_level(m, pin);
        case 8:
            return m->pin_irq_config[pin];
        case 12:
            return m->pin_irq[pin];
        default:
            return 0;
        }
    }
    return 0;
}

static void pins_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    Moto *m = opaque;
    int pin = at >> 12;

    if (pin < PINS && (at & 0xFFF) < 0x10) {
        switch (at & 0xFFF) {
        case 0:
            m->pin_config[pin] = value;
            break;
        case 4:
            m->pin_out[pin] = value & 2;
            break;
        case 8:
            m->pin_irq_config[pin] = value;
            m->pin_was[pin] = pin_level(m, pin);
            break;
        case 12:
            m->pin_irq[pin] = value & 1;
            break;
        }
        touch_powered(m);
        pins_update(m);
    }
}
REGION(pins, 4);

/* ---- Power chip (PM8916) behind the bus arbiter ---- */

#define PON 0x0800
#define BANK_WRITE 0
#define BANK_OBSERVE 1

static const uint16_t *channels(int *count)
{
    static uint16_t table[128];
    static int n;

    if (!n) {
        static const uint16_t first[] = {
            0x001, 0x004, 0x005, 0x008, 0x009, 0x010, 0x012, 0x013, 0x016,
            0x024, 0x028, 0x031, 0x032, 0x034, 0x040, 0x050, 0x051, 0x052,
            0x059, 0x05A, 0x060, 0x061, 0x070, 0x0A0, 0x0A1, 0x0A2, 0x0A3,
            0x0C0, 0x0C1, 0x0C2, 0x0C3, 0x0FE, 0x101, 0x110, 0x114, 0x117,
            0x11A, 0x11D, 0x1C0, 0x1D8, 0x1BC, 0x1F0, 0x1F1,
        };
        for (int i = 0; i < ARRAY_SIZE(first); i++) {
            table[n++] = first[i];
        }
        for (int i = 0; i < 18; i++) {
            table[n++] = 0x140 + i; /* linear regulators 1 to 18 */
        }
    }
    *count = n;
    return table;
}

static uint8_t power_get(Moto *m, uint32_t address)
{
    if (address == PON + 0x10) {
        return m->keys & 3;
    }
    return m->power[address];
}

static void power_set(Moto *m, uint32_t address, uint8_t value)
{
    m->power[address] = value;
}

static uint64_t arbiter_read(void *opaque, hwaddr at, unsigned size)
{
    int count;
    const uint16_t *table = channels(&count);

    if (at == 0) {
        return 0x20010000;
    }
    if (at >= 0x800 && (at - 0x800) / 4 < count) {
        return (uint32_t)table[(at - 0x800) / 4] << 8;
    }
    return 0;
}

static void arbiter_write(void *opaque, hwaddr at, uint64_t value,
                          unsigned size)
{
    note("no model: write of 0x%x to arbiter 0x%x", (uint32_t)value,
         (uint32_t)at);
}
REGION(arbiter, 4);

static uint64_t bank_read(Moto *m, int which, hwaddr at)
{
    int channel = at >> 15;

    if (channel > 255) {
        return 0;
    }
    switch (at & 0x7FFF) {
    case 0x08:
        return now() < m->bank[which][channel].done
            ? 0 : m->bank[which][channel].status;
    case 0x18:
    case 0x1C:
        return m->bank[which][channel].data[(at & 4) / 4];
    }
    return 0;
}

static void bank_write(Moto *m, int which, hwaddr at, uint32_t value)
{
    int count, channel = at >> 15;
    const uint16_t *table = channels(&count);
    uint32_t base, len = (value & 7) + 1;

    if (channel >= count) {
        wrong("command on unused power bus channel %d", channel);
        return;
    }
    switch (at & 0x7FFF) {
    case 0x00:
        break;
    case 0x10:
    case 0x14:
        m->to_write[channel][(at & 4) / 4] = value;
        return;
    default:
        return;
    }
    if (now() < m->bank[which][channel].done) {
        wrong("power bus command while the last one runs");
    }
    base = (uint32_t)table[channel] << 8 | (value >> 4 & 0xFF);
    m->bank[which][channel].done = now() + 5000;
    m->bank[which][channel].status = 1;
    switch (value >> 27) {
    case 1:
        m->bank[which][channel].data[0] = 0;
        m->bank[which][channel].data[1] = 0;
        for (int i = 0; i < len; i++) {
            m->bank[which][channel].data[i / 4] |=
                (uint32_t)power_get(m, base + i) << i % 4 * 8;
        }
        break;
    case 0:
        if (which == BANK_OBSERVE) {
            wrong("write to the power chip through the read-only window");
            m->bank[which][channel].status = 4;
            break;
        }
        /*
         * Regulators belong to the RPM. Qualcomm's bootloader for this chip:
         * "There is no access to the regulators is LK."
         */
        if (base >> 8 >= 0x114 && base >> 8 < 0x160) {
            wrong("regulator register 0x%05x written, which belongs to the "
                  "power processor", base);
            m->bank[which][channel].status = 1 | 4;
            break;
        }
        for (int i = 0; i < len; i++) {
            power_set(m, base + i,
                      m->to_write[channel][i / 4] >> i % 4 * 8);
        }
        break;
    default:
        wrong("power bus command 0x%x", value);
        m->bank[which][channel].status = 1 | 2;
    }
}

static uint64_t chnls_read(void *opaque, hwaddr at, unsigned size)
{
    return bank_read(opaque, BANK_WRITE, at);
}
static void chnls_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    bank_write(opaque, BANK_WRITE, at, value);
}
REGION(chnls, 4);
static uint64_t obsrvr_read(void *opaque, hwaddr at, unsigned size)
{
    return bank_read(opaque, BANK_OBSERVE, at);
}
static void obsrvr_write(void *opaque, hwaddr at, uint64_t value,
                         unsigned size)
{
    bank_write(opaque, BANK_OBSERVE, at, value);
}
REGION(obsrvr, 4);

/* Dropping this line makes the power chip act as its registers say. */
static uint64_t hold_read(void *opaque, hwaddr at, unsigned size)
{
    return 1;
}
static void hold_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    Moto *m = opaque;
    uint8_t what = m->power[PON + 0x5A], enabled = m->power[PON + 0x5B];

    if (at != 0 || value & 1) {
        return;
    }
    if (!(enabled & 0x80)) {
        wrong("power line dropped while the power chip ignores it");
    } else if ((what & 15) == 4) {
        note("phone switched off");
        qemu_system_shutdown_request(SHUTDOWN_CAUSE_GUEST_SHUTDOWN);
    } else {
        note("phone restarted (%s reset)",
             (what & 15) == 1 ? "warm" : (what & 15) == 7 ? "hard" : "other");
        qemu_system_reset_request(SHUTDOWN_CAUSE_GUEST_RESET);
    }
}
REGION(hold, 4);

static uint64_t sleep_read(void *opaque, hwaddr at, unsigned size)
{
    return muldiv64(now(), 32768, NANOSECONDS_PER_SECOND);
}
static void sleep_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
}
REGION(sleep, 4);

/* ---- Power processor (RPM) and its shared memory ---- */

#define SMEM_ITEM(n) (0xD0 + (n) * 16)
#define RPM_INFO (SMEM + 0x4000)
#define RPM_FIFO (SMEM + 0x5000)
#define FIFO_LEN 0x400

/* Words of each half of a channel's description */
enum { STATE, DSR, CTS, CD, RI, HEAD, TAIL, CHANGED, BLOCK, TAIL_AT, HEAD_AT };

static uint32_t their(int word)
{
    return load(RPM_INFO + word * 4);
}
static uint32_t ours(int word)
{
    return load(RPM_INFO + 44 + word * 4);
}
static void set_ours(int word, uint32_t value)
{
    store(RPM_INFO + 44 + word * 4, value);
}

static void rpm_reply(uint32_t id, const char *error)
{
    uint32_t words[32] = { 0 }, n = 5, at = ours(HEAD_AT);

    words[n++] = 0x00716572;
    words[n++] = 0;
    words[n++] = 0x2367736D; /* msg# */
    words[n++] = 4;
    words[n++] = id;
    if (error) {
        words[n++] = 0x00727265;
        words[n++] = strlen(error) + 1;
        memcpy(&words[n], error, strlen(error) + 1);
        n += (strlen(error) + 4) / 4;
    }
    words[0] = (n - 5) * 4;
    words[6] = (n - 7) * 4;
    for (int i = 0; i < n; i++) {
        store(RPM_FIFO + FIFO_LEN + at, words[i]);
        at = (at + 4) % FIFO_LEN;
    }
    set_ours(HEAD_AT, at);
    set_ours(HEAD, 1);
}

static void rpm_request(Moto *m, uint32_t *w, uint32_t len)
{
    uint32_t id, regulator, n = len / 4;

    if (len < 28 || w[0] != 0x00716572 || w[1] != len - 8 ||
        w[6] != len - 28) {
        wrong("malformed request to the power processor");
        return;
    }
    id = w[2];
    regulator = w[5];
    if (w[4] != 0x616F646C || regulator < 1 || regulator > 18) {
        note("power processor: resource 0x%x %u", w[4], regulator);
        rpm_reply(id, w[4] == 0x616F646C ? "resource does not exist" : NULL);
        return;
    }
    for (int i = 7; i + 2 < n; i += 3) {
        uint32_t control = 0x14046 + (regulator - 1) * 0x100;
        if (w[i + 1] != 4) {
            wrong("malformed value to the power processor");
        } else if (w[i] == 0x6E657773) {
            note("regulator %u %s", regulator, w[i + 2] ? "on" : "off");
            m->power[control] = w[i + 2] ? 0x80 : 0;
        } else if (w[i] == 0x00007675) {
            note("regulator %u to %u uV", regulator, w[i + 2]);
        }
    }
    rpm_reply(id, NULL);
    touch_powered(m);
}

static void rpm_run(Moto *m)
{
    set_ours(CHANGED, 1);
    switch (their(STATE)) {
    case 0: /* closed: ready for the next user of the channel */
        set_ours(HEAD_AT, 0);
        store(RPM_INFO + TAIL_AT * 4, 0);
        /* fall through */
    default:
        set_ours(STATE, 1);
        set_ours(DSR, 0);
        set_ours(CTS, 0);
        set_ours(CD, 0);
        break;
    case 1: /* opening */
    case 2: /* open */
        set_ours(STATE, 2);
        set_ours(DSR, 1);
        set_ours(CTS, 1);
        set_ours(CD, 1);
    }
    while (ours(STATE) == 2 && their(STATE) == 2) {
        uint32_t read = their(TAIL_AT), used, words[64], len;

        used = (their(HEAD_AT) + FIFO_LEN - read) % FIFO_LEN;
        if (used < 20) {
            break;
        }
        len = load(RPM_FIFO + read);
        if (len > sizeof(words) || len % 4 || used < 20 + len) {
            wrong("bad packet to the power processor, %u of %u bytes",
                  used, len);
            break;
        }
        for (int i = 0; i < len / 4; i++) {
            words[i] = load(RPM_FIFO + (read + 20 + i * 4) % FIFO_LEN);
        }
        store(RPM_INFO + TAIL_AT * 4, (read + 20 + len) % FIFO_LEN);
        store(RPM_INFO + TAIL * 4, 1);
        rpm_request(m, words, len);
    }
    irq(m, 168, true);
    irq(m, 168, false);
}

static uint64_t apcs_read(void *opaque, hwaddr at, unsigned size)
{
    return 0;
}
static void apcs_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    if (at == 8 && value & 1) {
        rpm_run(opaque);
    } else {
        note("no model: write of 0x%x to processor block 0x%x",
             (uint32_t)value, (uint32_t)at);
    }
}
REGION(apcs, 4);

/* ---- Touch chip (Synaptics RMI4) on I2C controller 2 ---- */

static bool touch_powered(Moto *m)
{
    /* Its core through a switch on pin 114, which regulator 16 feeds. */
    bool on = m->power[0x14F46] & 0x80 && m->power[0x14546] & 0x80 &&
        m->pin_config[114] & 1 << 9 && m->pin_out[114] & 2;

    if (on != m->touch.on) {
        note("touch chip power %s", on ? "on" : "off");
        m->touch.on = on;
        m->touch.on_since = now();
        if (on) {
            static const uint8_t table[] = {
                /* query, command, control, data, interrupts, function */
                0x68, 0x6D, 0x12, 0x00, 0x01, 0x34,
                0x72, 0x6E, 0x2D, 0x13, 0x01, 0x01,
                0x88, 0x6F, 0x33, 0x15, 0x01, 0x11,
            };
            uint8_t *r = m->touch.regs[0];

            memset(m->touch.regs, 0, sizeof(m->touch.regs));
            for (int i = 0; i < 3; i++) {
                memcpy(r + 0xE9 - 6 * i, table + 6 * i, 6);
            }
            r[0x13] = 0x80; /* not configured yet */
            r[0x14] = 0x02; /* interrupt: it was reset */
            r[0x72] = 1;    /* maker: Synaptics */
            memcpy(r + 0x72 + 11, "S3202", 5);
            r[0x88] = 0;    /* queries: one sensor */
            r[0x89] = 0x15; /* positions, ten fingers */
            r[0x8A] = 15;
            r[0x8B] = 27;
            r[0x8C] = 27;
            r[0x8D] = 0;    /* five bytes for each finger */
            r[0x33] = 0;
            r[0x39] = (WIDTH - 1) & 0xFF;
            r[0x3A] = (WIDTH - 1) >> 8;
            r[0x3B] = (HEIGHT - 1) & 0xFF;
            r[0x3C] = (HEIGHT - 1) >> 8;
            m->touch.x = -1;
            m->touch.page = 0;
        }
    }
    return on && now() - m->touch.on_since > 80 * SCALE_MS;
}

static void touch_set(Moto *m, int x, int y)
{
    uint8_t *r = m->touch.regs[0];

    m->touch.x = x;
    m->touch.y = y;
    r[0x15] = x >= 0;
    if (x >= 0) {
        r[0x18] = x >> 4;
        r[0x19] = y >> 4;
        r[0x1A] = (x & 15) | (y & 15) << 4;
        r[0x1B] = 0x44;
        r[0x1C] = 60;
    }
    r[0x14] |= 4;
    m->pin_outside[21] = 0;
    pins_update(m);
}

static bool touch_write(Moto *m, uint8_t address, const uint8_t *data, int n)
{
    if (address != 0x20 || !touch_powered(m)) {
        return false;
    }
    if (n) {
        m->touch.at = data[0];
    }
    for (int i = 1; i < n; i++) {
        uint8_t at = m->touch.at++;
        if (at == 0xFF) {
            m->touch.page = data[i];
        } else if (m->touch.page < 1) {
            m->touch.regs[0][at] = data[i];
            if (at == 0x2D && data[i] & 0x80) {
                m->touch.regs[0][0x13] &= ~0x80;
            }
        }
    }
    return true;
}

static bool touch_read(Moto *m, uint8_t address, uint8_t *data, int n)
{
    if (address != 0x20 || !touch_powered(m)) {
        return false;
    }
    for (int i = 0; i < n; i++) {
        uint8_t at = m->touch.at++;
        data[i] = at == 0xFF ? m->touch.page
            : m->touch.page ? 0 : m->touch.regs[0][at];
        if (at == 0x14 && !m->touch.page) {
            m->touch.regs[0][0x14] = 0;
            m->pin_outside[21] = 1;
            pins_update(m);
        }
    }
    return true;
}

static void qup_irq(Moto *m)
{
    irq(m, 96, now() >= m->qup.done &&
        (m->qup.flags & ~m->qup.mask & 0x300 || m->qup.status || m->qup.errors));
}

static void qup_done(void *opaque)
{
    qup_irq(opaque);
}

/* The newer language of the controller, which Linux speaks: bytes. */
static int qup_go_bytes(Moto *m)
{
    int n = m->qup.queued * 4, i = 0, bytes = 0;
    uint8_t out[64], *in = m->qup.in;
    static uint8_t address;
    bool answered = true;

    for (int j = 0; j < m->qup.queued; j++) {
        stl_le_p(out + j * 4, m->qup.out[j]);
    }
    m->qup.queued = 0;
    m->qup.in_len = m->qup.in_at = 0;
    while (i < n && answered) {
        uint8_t tag = out[i++];
        int count;

        if (!tag) {
            continue;
        }
        if (tag == 0x81) {
            address = out[i++];
            bytes++;
            if (i < n && !(address & 1)) {
                answered = touch_powered(m) && address >> 1 == 0x20;
            }
            continue;
        }
        if (tag < 0x82 || tag > 0x87 || tag == 0x84) {
            wrong("I2C tag 0x%x", tag);
            m->qup.status |= 1 << 24;
            break;
        }
        count = out[i++];
        bytes += count;
        if (tag <= 0x83) {
            answered = touch_write(m, address >> 1, out + i, count);
            i += count;
        } else {
            answered = touch_read(m, address >> 1, in + 2, count);
            in[0] = tag;
            in[1] = count;
            m->qup.in_len = answered ? count + 2 : 0;
        }
    }
    if (!answered) {
        m->qup.status |= 1 << 3;
    }
    m->qup.flags |= 1 << 8 | 1 << 10;
    if (m->qup.in_len) {
        m->qup.flags |= 1 << 9 | 1 << 11 | 1 << 13;
    }
    return bytes;
}

static void qup_go(Moto *m)
{
    int bytes = 0, i = 0, n = m->qup.queued;
    uint16_t entry[32];

    if (!n) {
        return;
    }
    if (!clock_on(m, 0x3010) || (m->gcc[0x3018 / 4] >> 8 & 7) != 0) {
        wrong("I2C transfer without its clock");
        return;
    }
    if (m->pin_config[6] >> 2 != (m->pin_config[7] >> 2) ||
        (m->pin_config[6] >> 2 & 15) != 3) {
        wrong("I2C pins not connected to the controller");
        m->qup.status |= 1 << 2;
        m->qup.queued = 0;
        return;
    }
    if (m->qup.control >> 8 != 3 || (m->qup.control & 0xFF) < 21) {
        wrong("I2C faster than 400 kHz: 0x%x", m->qup.control);
    }
    if (m->qup.mode & 1) {
        m->qup.done = now() + (qup_go_bytes(m) + 1) * 25000;
        timer_mod(m->qup.timer, m->qup.done + 1000);
        return;
    }
    for (int j = 0; j < n; j++) {
        entry[2 * j] = m->qup.out[j];
        entry[2 * j + 1] = m->qup.out[j] >> 16;
    }
    n *= 2;
    m->qup.queued = 0;
    m->qup.in_len = m->qup.in_at = 0;
    while (i < n) {
        uint8_t address, data[32];
        int count = 0;
        bool answered;

        if (!entry[i]) {
            i++;
            continue;
        }
        if (entry[i] >> 8 != 1) {
            wrong("I2C entry 0x%x where a start belongs", entry[i]);
            m->qup.status |= 1 << 24;
            return;
        }
        address = (entry[i] & 0xFF) >> 1;
        bytes++;
        if (entry[i++] & 1) {
            if (i >= n || entry[i] >> 8 != 4) {
                wrong("I2C read without a count");
                m->qup.status |= 1 << 24;
                return;
            }
            count = entry[i++] & 0xFF;
            count = count ? count : 256;
            if (count != m->qup.reads) {
                wrong("I2C read of %d bytes, %u announced", count,
                      m->qup.reads);
            }
            if (count > 32) {
                wrong("I2C read of %d bytes overflows the FIFO", count);
                count = 32;
            }
            answered = touch_read(m, address, m->qup.in, count);
            m->qup.in_len = answered ? count : 0;
        } else {
            while (i < n && (entry[i] >> 8 == 2 || entry[i] >> 8 == 3)) {
                bool stop = entry[i] >> 8 == 3;
                data[count++] = entry[i++];
                if (stop) {
                    break;
                }
            }
            answered = touch_write(m, address, data, count);
        }
        bytes += count;
        if (!answered) {
            m->qup.status |= 1 << 3;
            break;
        }
    }
    m->qup.done = now() + bytes * 25000;
}

static MemTxResult qup_read(void *opaque, hwaddr at, uint64_t *value,
                            unsigned size, MemTxAttrs attrs)
{
    Moto *m = opaque;
    bool busy = now() < m->qup.done;
    uint32_t v = 0;

    if (!clock_on(m, 0x1008)) {
        wrong("I2C register 0x%x read while the bus clock is off",
              (uint32_t)at);
        return MEMTX_ERROR;
    }
    switch (at) {
    case 0x000:
        v = m->qup.config;
        break;
    case 0x004:
        v = m->qup.state | 1 << 2 | 1 << 4;
        break;
    case 0x008:
        v = m->qup.io_mode | 0xA5; /* FIFOs of 64 bytes, blocks of 16 */
        break;
    case 0x018:
        v = busy ? 1 << 4 : m->qup.flags;
        v |= !busy && m->qup.in_at < m->qup.in_len ? 1 << 5 : 0;
        break;
    case 0x01C:
        v = m->qup.errors;
        break;
    case 0x028:
        v = m->qup.mask;
        break;
    case 0x408:
        v = m->qup.mode;
        break;
    case 0x030:
        v = 0x20020001;
        break;
    case 0x208:
        v = m->qup.reads;
        break;
    case 0x218 ... 0x254:
        if (busy || m->qup.in_at >= m->qup.in_len) {
            wrong("I2C input FIFO read while empty");
            m->qup.errors |= 1 << 4;
            break;
        }
        if (m->qup.mode & 1) {
            for (int i = 0; i < 4 && m->qup.in_at < m->qup.in_len; i++) {
                v |= (uint32_t)m->qup.in[m->qup.in_at++] << 8 * i;
            }
            if (m->qup.in_at % 16 == 0 && m->qup.in_at < m->qup.in_len &&
                (m->qup.io_mode >> 12 & 3) == 1) {
                m->qup.flags |= 1 << 9 | 1 << 13; /* the next block */
                qup_irq(m);
            }
            break;
        }
        for (int i = 0; i < 2; i++) {
            if (m->qup.in_at < m->qup.in_len) {
                v |= (5u << 8 | m->qup.in[m->qup.in_at++]) << 16 * i;
            }
        }
        break;
    case 0x400:
        v = m->qup.control;
        break;
    case 0x404:
        v = busy ? 1 << 8 : m->qup.status;
        break;
    default:
        note("no model: read of I2C register 0x%x", (uint32_t)at);
    }
    *value = v;
    return MEMTX_OK;
}

static MemTxResult qup_write(void *opaque, hwaddr at, uint64_t value,
                             unsigned size, MemTxAttrs attrs)
{
    Moto *m = opaque;

    if (!clock_on(m, 0x1008)) {
        wrong("I2C register 0x%x written while the bus clock is off",
              (uint32_t)at);
        return MEMTX_ERROR;
    }
    switch (at) {
    case 0x000:
        m->qup.config = value;
        break;
    case 0x004:
        if ((value & 3) == 3 && m->qup.state == 0) {
            wrong("I2C controller paused before it ran");
            break;
        }
        m->qup.state = value & 3;
        if (!m->qup.state) {
            m->qup.flags = 0;
            m->qup.queued = 0;
        }
        if (m->qup.state == 1) {
            if ((m->qup.config & 0xF1F) !=
                (2 << 8 | (m->qup.mode & 1 ? 7 : 15))) {
                wrong("I2C controller runs with configuration 0x%x",
                      m->qup.config);
            }
            qup_go(m);
        }
        break;
    case 0x008:
        m->qup.io_mode = value & 0xFC00;
        break;
    case 0x00C:
        memset(&m->qup, 0, offsetof(typeof(m->qup), timer));
        break;
    case 0x018:
        m->qup.flags &= ~(value & 0x300);
        break;
    case 0x028:
        m->qup.mask = value;
        break;
    case 0x020: /* which errors interrupt */
    case 0x100: /* how many words to expect */
    case 0x150:
    case 0x200:
        break;
    case 0x408:
        m->qup.mode = value;
        break;
    case 0x01C:
        m->qup.errors &= ~value;
        break;
    case 0x110 ... 0x14C:
        if (m->qup.state == 0) {
            wrong("I2C output FIFO written while in reset");
        } else if (m->qup.queued == ARRAY_SIZE(m->qup.out)) {
            wrong("I2C output FIFO overflows");
            m->qup.errors |= 1 << 5;
        } else {
            m->qup.out[m->qup.queued++] = value;
            if (m->qup.state == 1) {
                note("I2C output FIFO written while running");
                qup_go(m);
            }
        }
        break;
    case 0x208:
        m->qup.reads = value;
        break;
    case 0x400:
        m->qup.control = value;
        break;
    case 0x404:
        m->qup.status &= ~value;
        break;
    default:
        note("no model: write of 0x%x to I2C register 0x%x", (uint32_t)value,
             (uint32_t)at);
    }
    qup_irq(m);
    return MEMTX_OK;
}
static const MemoryRegionOps qup_ops = {
    .read_with_attrs = qup_read, .write_with_attrs = qup_write,
    .endianness = DEVICE_LITTLE_ENDIAN,
    .impl = { .min_access_size = 4, .max_access_size = 4 },
};

/* ---- Memory-mapped timer frame, which the bootloader uses ---- */

static void timer_update(Moto *m)
{
    bool due = m->timer_control & 1 && counter() >= m->compare;

    irq(m, 8, due && !(m->timer_control & 2));
    if (m->timer_control & 1 && !due) {
        uint64_t left = MIN(m->compare - counter(), 19200000ull * 1000);
        timer_mod(m->timer, now() + left * 1000 / 19 * 10 / 10 + 1000);
    } else {
        timer_del(m->timer);
    }
}

static void timer_fired(void *opaque)
{
    timer_update(opaque);
}

static uint64_t qtimer_read(void *opaque, hwaddr at, unsigned size)
{
    Moto *m = opaque;

    switch (at) {
    case 0x00:
        return (uint32_t)counter();
    case 0x04:
        return counter() >> 32;
    case 0x10:
        return 19200000;
    case 0x20:
        return (uint32_t)m->compare;
    case 0x24:
        return m->compare >> 32;
    case 0x28:
        return (uint32_t)(m->compare - counter());
    case 0x2C:
        return m->timer_control |
            (m->timer_control & 1 && counter() >= m->compare ? 4 : 0);
    }
    note("no model: read of timer register 0x%x", (uint32_t)at);
    return 0;
}

static void qtimer_write(void *opaque, hwaddr at, uint64_t value,
                         unsigned size)
{
    Moto *m = opaque;

    switch (at) {
    case 0x20:
        m->compare = deposit64(m->compare, 0, 32, value);
        break;
    case 0x24:
        m->compare = deposit64(m->compare, 32, 32, value);
        break;
    case 0x28:
        m->compare = counter() + (int32_t)value;
        break;
    case 0x2C:
        m->timer_control = value & 3;
        break;
    default:
        note("no model: write of 0x%x to timer register 0x%x",
             (uint32_t)value, (uint32_t)at);
    }
    timer_update(m);
}
REGION(qtimer, 4);

/* ---- Watchdog ---- */

static void wdt_restart(Moto *m)
{
    if (m->wdt[2] & 1) {
        timer_mod(m->bite, now() + muldiv64(m->wdt[5] & 0xFFFFF,
                                            NANOSECONDS_PER_SECOND, 32768));
    } else {
        timer_del(m->bite);
    }
}
static void wdt_bite(void *opaque)
{
    wrong("the watchdog restarted the phone");
    qemu_system_reset_request(SHUTDOWN_CAUSE_GUEST_RESET);
}
static uint64_t wdt_read(void *opaque, hwaddr at, unsigned size)
{
    Moto *m = opaque;
    return at < 0x20 ? m->wdt[at / 4] : 0;
}
static void wdt_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    Moto *m = opaque;

    if (at >= 0x20) {
        return;
    }
    if (at == 8 && (value & 1) != (m->wdt[2] & 1)) {
        note("watchdog %s", value & 1 ? "on" : "off");
    }
    m->wdt[at / 4] = value;
    wdt_restart(m);
}
REGION(wdt, 4);

/* ---- Storage: what Qualcomm put around two standard controllers ---- */

typedef struct Slot {
    Moto *m;
    int irq;
    uint32_t pending;
    uint32_t sdc[0x40], vendor[0x180];
} Slot;

static uint64_t sdc_read(void *opaque, hwaddr at, unsigned size)
{
    Slot *slot = opaque;

    switch (at) {
    case 0x50:
        return 0x10000000 | 0x2E; /* version */
    case 0xDC:
        return slot->pending;
    }
    return slot->sdc[at / 4];
}
static void sdc_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    Slot *slot = opaque;

    slot->sdc[at / 4] = value;
    if (at == 0xE0 && value) {
        slot->pending = 0xA; /* power is on, signals too */
        irq(slot->m, slot->irq, true);
    }
    if (at == 0xE4) {
        slot->pending &= ~value;
        irq(slot->m, slot->irq, slot->pending);
    }
}
REGION(sdc, 4);

static uint64_t vendor_read(void *opaque, hwaddr at, unsigned size)
{
    Slot *slot = opaque;

    return at == 0x08 ? 1 << 7 /* delay line locked */ : slot->vendor[at / 4];
}
static void vendor_write(void *opaque, hwaddr at, uint64_t value,
                         unsigned size)
{
    Slot *slot = opaque;

    slot->vendor[at / 4] = value;
}
REGION(vendor, 4);

/* ---- USB device controller (ChipIdea), with a computer plugged in ---- */

#define U(offset) m->usb[(offset) / 4]
enum {
    CMD = 0x140, STS = 0x144, INTR = 0x148, ADDRESS = 0x154, LIST = 0x158,
    ULPI = 0x170, PORT = 0x184, MODE = 0x1A8, SETUP_STATUS = 0x1AC,
    PRIME = 0x1B0, FLUSH = 0x1B4, READY = 0x1B8, COMPLETE = 0x1BC,
    CONTROL = 0x1C0,
};

static void usb_irq(Moto *m)
{
    irq(m, 134, U(STS) & U(INTR));
}

/* One transfer descriptor at a time. Returns bytes moved. */
static uint32_t descriptor(Moto *m, uint32_t item, uint8_t *data, uint32_t len,
                           bool in)
{
    uint32_t info = load(item + 4), want = info >> 16 & 0x7FFF, moved = 0;
    uint32_t page = load(item + 8);
    int index = 0;

    len = in ? want : MIN(want, len);
    while (moved < len) {
        uint32_t part = MIN(len - moved, 0x1000 - (page & 0xFFF));
        if (in) {
            cpu_physical_memory_read(page, data + moved, part);
        } else {
            cpu_physical_memory_write(page, data + moved, part);
        }
        moved += part;
        index++;
        if (index < 5) {
            page = load(item + 8 + index * 4) & ~0xFFFu;
        }
    }
    store(item + 4, (want - moved) << 16 | (info & 0x8000));
    return moved;
}

static void to_host(Moto *m, int endpoint)
{
    uint32_t head = U(LIST) + (endpoint * 2 + 1) * 64, item = load(head + 8);
    uint8_t *data = g_malloc(1 << 20);
    uint32_t len = 0;

    while (!(item & 1)) {
        len += descriptor(m, item, data + len, 0, true);
        item = load(item);
    }
    if (endpoint) {
        uint32_t frame = cpu_to_le32(len);
        qemu_chr_fe_write_all(&m->usb_chr, (uint8_t *)&frame, 4);
        qemu_chr_fe_write_all(&m->usb_chr, data, len);
    }
    g_free(data);
    U(COMPLETE) |= 1 << (16 + endpoint);
    U(STS) |= 1;
}

static void from_host(Moto *m)
{
    while (U(READY) & 2) {
        Transfer *t = g_queue_peek_head(m->to_phone);
        uint32_t item = load(U(LIST) + 2 * 64 + 8);
        bool finished = false;

        if (!t) {
            return;
        }
        while (!(item & 1)) {
            uint32_t want = load(item + 4) >> 16 & 0x7FFF;
            uint32_t got = descriptor(m, item, t->data + t->at, t->len - t->at,
                                      false);
            t->at += got;
            item = load(item);
            if (t->at == t->len || got < want) {
                finished = true;
                break;
            }
        }
        if (finished) {
            g_queue_pop_head(m->to_phone);
            g_free(t);
        }
        U(READY) &= ~2;
        U(COMPLETE) |= 2;
        U(STS) |= 1;
    }
}

static void setup(Moto *m, uint8_t type, uint8_t request, uint16_t value,
                  uint16_t len)
{
    store(U(LIST) + 40, type | request << 8 | (uint32_t)value << 16);
    store(U(LIST) + 44, (uint32_t)len << 16);
    U(SETUP_STATUS) |= 1;
    U(STS) |= 1;
}

/* What a computer does when a phone is plugged in, a step every 5 ms. */
static void usb_host(void *opaque)
{
    Moto *m = opaque;

    if (!(U(CMD) & 1) || (U(MODE) & 3) != 2) {
        m->usb_step = 0;
        return;
    }
    switch (m->usb_step++) {
    case 0:
        U(STS) |= 1 << 6; /* bus reset */
        break;
    case 1:
        U(PORT) = (U(PORT) & ~(3u << 26)) | 2u << 26; /* high speed */
        U(STS) |= 1 << 2;
        break;
    case 2:
        setup(m, 0x80, 6, 0x100, 18); /* device descriptor */
        break;
    case 4:
        setup(m, 0x00, 5, 7, 0); /* address */
        break;
    case 6:
        setup(m, 0x80, 6, 0x200, 255); /* configuration */
        break;
    case 8:
        setup(m, 0x00, 9, 1, 0); /* select it */
        note("USB: the computer sees the phone");
        break;
    }
    usb_irq(m);
    if (m->usb_step < 12) {
        timer_mod(m->usb_timer, now() + 5 * SCALE_MS);
    }
}

static uint64_t usb_read(void *opaque, hwaddr at, unsigned size)
{
    Moto *m = opaque;

    switch (at) {
    case ULPI:
        return (U(ULPI) & ~(1u << 30)) | 1 << 27;
    case PRIME:
    case FLUSH:
        return 0;
    }
    return at < sizeof(m->usb) ? U(at) : 0;
}

static void usb_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    Moto *m = opaque;

    switch (at) {
    case CMD:
        if (value & 2) {
            U(READY) = U(COMPLETE) = U(STS) = U(SETUP_STATUS) = 0;
            U(MODE) = 0;
            m->usb_step = 0;
            value &= ~3;
        }
        if (value & 1 && !(U(CMD) & 1)) {
            m->usb_step = 0;
            timer_mod(m->usb_timer, now() + 100 * SCALE_MS);
        }
        U(CMD) = value;
        break;
    case STS:
        U(STS) &= ~value;
        break;
    case SETUP_STATUS:
    case COMPLETE:
        U(at) &= ~value;
        break;
    case PRIME:
        for (int i = 0; i < 16; i++) {
            if (value & 1u << (16 + i)) {
                to_host(m, i);
            }
        }
        if (value & 1) { /* the status stage: nothing to receive */
            uint32_t item = load(U(LIST) + 8);
            store(item + 4, load(item + 4) & 0x7FFF8000);
            U(COMPLETE) |= 1;
            U(STS) |= 1;
        }
        U(READY) |= value & 2;
        from_host(m);
        break;
    case FLUSH:
        U(READY) &= ~value;
        break;
    default:
        if (at < sizeof(m->usb)) {
            U(at) = value;
        }
    }
    usb_irq(m);
}
REGION(usb, 4);

static int usb_can_receive(void *opaque)
{
    return 65536;
}

/* From the test: a length of four bytes, then that much data. */
static void usb_receive(void *opaque, const uint8_t *buf, int size)
{
    Moto *m = opaque;

    while (size) {
        if (!m->incoming) {
            m->head[m->head_len++] = *buf++;
            size--;
            if (m->head_len == 4) {
                uint32_t len = ldl_le_p(m->head);
                m->incoming = g_malloc(sizeof(Transfer) + len);
                m->incoming->len = len;
                m->incoming->at = 0;
                m->head_len = 0;
            }
        } else {
            int part = MIN(size, m->incoming->len - m->incoming->at);
            memcpy(m->incoming->data + m->incoming->at, buf, part);
            m->incoming->at += part;
            buf += part;
            size -= part;
        }
        if (m->incoming && m->incoming->at == m->incoming->len) {
            m->incoming->at = 0;
            g_queue_push_tail(m->to_phone, m->incoming);
            m->incoming = NULL;
            from_host(m);
            usb_irq(m);
        }
    }
}

/* ---- Serial port ---- */

static uint64_t uart_read(void *opaque, hwaddr at, unsigned size)
{
    switch (at) {
    case 0x08: /* the registers of older versions are there too */
    case 0xA4:
        return 1 << 2 | 1 << 3; /* ready, empty */
    case 0x14:
    case 0xB4:
        return 1 << 7;
    }
    return 0;
}
static void uart_write(void *opaque, hwaddr at, uint64_t value, unsigned size)
{
    Moto *m = opaque;

    if (at == 0x40) {
        m->left = value;
    }
    if ((at >= 0x100 && at < 0x140) || at == 0x70) {
        for (int i = 0; i < 4 && m->left; i++, m->left--) {
            uint8_t c = value >> 8 * i;
            qemu_chr_fe_write_all(&m->serial, &c, 1);
        }
    }
}
REGION(uart, 4);

/* ---- Screen ---- */

#define PIPE 0x15000 /* RGB_0 */

static void screen_update(void *opaque)
{
    Moto *m = opaque;
    DisplaySurface *surface = qemu_console_surface(m->console);
    uint32_t *registers = memory_region_get_ram_ptr(&m->screen_registers);
    uint32_t base = registers[(PIPE + 0x14) / 4];
    uint32_t stride = registers[(PIPE + 0x24) / 4];
    uint32_t bytes = (registers[(PIPE + 0x30) / 4] >> 9 & 3) + 1;
    uint32_t *to = surface_data(surface);
    g_autofree uint8_t *line = g_malloc(WIDTH * 4);

    for (int y = 0; y < HEIGHT; y++) {
        cpu_physical_memory_read(base + y * stride, line, WIDTH * bytes);
        for (int x = 0; x < WIDTH; x++) {
            uint8_t *p = line + x * bytes;
            if (bytes == 2) {
                uint16_t v = lduw_le_p(p);
                *to++ = (v >> 11) << 19 | (v >> 5 & 63) << 10 | (v & 31) << 3;
            } else {
                *to++ = p[0] | p[1] << 8 | p[2] << 16;
            }
        }
    }
    dpy_gfx_update_full(m->console);
}
static const GraphicHwOps screen_ops = { .gfx_update = screen_update };

/* ---- TrustZone ---- */

static void start_64bit(Moto *m, uint64_t entry, const uint64_t *x)
{
    CPUARMState *env = &m->cpu->env;

    note("TrustZone starts a 64-bit kernel at 0x%" PRIx64
         ", device tree at 0x%" PRIx64, entry, x[0]);
    env->cp15.hcr_el2 |= HCR_RW;
    env->aarch64 = true;
    memset(env->xregs, 0, sizeof(env->xregs));
    for (int i = 0; i < 32; i++) {
        env->xregs[i] = 0xDEAD0000 + i; /* nothing promises zeros */
    }
    for (int i = 0; i < 9; i++) {
        env->xregs[i] = x[i];
    }
    env->pc = entry;
    pstate_write(env, PSTATE_DAIF | PSTATE_MODE_EL1h);
    arm_rebuild_hflags(env);
    tlb_flush(CPU(m->cpu));
    if (m->arm_watchdog) {
        note("watchdog left running, 10 seconds");
        m->wdt[2] = 1;
        m->wdt[4] = 9 * 32768;
        m->wdt[5] = 10 * 32768;
        wdt_restart(m);
    }
}

static void secure_call(ARMCPU *cpu)
{
    Moto *m = the_phone;
    CPUARMState *env = &cpu->env;
    uint64_t a[6];
    uint32_t function, status = 0, result = 0;

    for (int i = 0; i < 6; i++) {
        a[i] = env->aarch64 ? env->xregs[i] : env->regs[i];
    }
    function = a[0];
    switch (function & 0x3FFFFFFF) {
    case 0x02000601: /* is this call there? */
        switch (a[2] & 0xFFFF) {
        case 0x0601:
        case 0x0604:
        case 0x010F:
        case 0x0A01:
        case 0x0502:
            result = 1;
        }
        break;
    case 0x02000A01: { /* random bytes */
        uint8_t bytes[64];
        uint32_t len = MIN(a[3], sizeof(bytes));
        qemu_guest_getrandom_nofail(bytes, len);
        cpu_physical_memory_write(a[2], bytes, len);
        break;
    }
    case 0x02000604: /* are the secure boot fuses blown? */
        break;
    case 0x02000502: /* write a protected register */
        note("TrustZone writes 0x%x to 0x%x", (uint32_t)a[3], (uint32_t)a[2]);
        break;
    case 0x0200010F: { /* start a 64-bit kernel */
        uint64_t block[10];
        cpu_physical_memory_read(a[2], block, sizeof(block));
        start_64bit(m, block[9], block);
        return;
    }
    default:
        note("no model: secure call 0x%x (0x%x, 0x%x) from 0x%" PRIx64,
             function, (uint32_t)a[1], (uint32_t)a[2], where());
        status = -1;
    }
    if (env->aarch64) {
        env->xregs[0] = (int64_t)(int32_t)status;
        env->xregs[1] = result;
    } else {
        env->regs[0] = status;
        env->regs[1] = result;
    }
}

/* ---- The board ---- */

static void smem_fill(void)
{
    uint32_t at = SMEM + 0x3000;
    struct { int id; uint32_t at, len; } items[] = {
        { 137, at, 0x80 },                  /* board */
        { 402, at + 0x100, 0xF00 },         /* RAM */
        { 9, at + 0x80, 0x80 },             /* no old flash partitions */
        { 13, SMEM + 0x2800, 64 * 32 },     /* channels */
        { 14, RPM_INFO, 88 },
        { 338, RPM_FIFO, 2 * FIFO_LEN },
    };
    static const char partition[16] = "DDR";

    /* Board: format 8 */
    store(at, 8);
    store(at + 4, 206);           /* MSM8916 */
    store(at + 8, 0x10000);
    store(at + 44, 206);
    store(at + 52, 0x4A);         /* the phone's own number, from its DT */
    store(at + 56, 0x20000);
    store(at + 68, 11);           /* power chip: PM8916 */
    store(at + 72, 0x20000);
    /* RAM: one partition, version 1 */
    store(at + 0x100, 0x9DA5E0A8);
    store(at + 0x104, 0xAF9EC4E2);
    store(at + 0x108, 1);
    store(at + 0x110, 1);
    cpu_physical_memory_write(at + 0x118, partition, 16);
    store(at + 0x128, RAM);
    store(at + 0x130, 1 * GiB);
    store(at + 0x13C, 0xE);
    store(at + 0x144, 1);
    store(at + 0x148, 1);
    /* The channel to the power processor, as entry 3 */
    cpu_physical_memory_write(SMEM + 0x2800 + 3 * 32, "rpm_requests", 13);
    store(SMEM + 0x2800 + 3 * 32 + 20, 0);
    store(SMEM + 0x2800 + 3 * 32 + 24, 15 | 0x200);
    store(SMEM + 0x2800 + 3 * 32 + 28, 1);

    store(SMEM + 0x40 + 7 * 4, 11 << 16); /* layout: one heap for all */
    store(SMEM + 0xC0, 1);
    store(SMEM + 0xC4, 0x7000);
    store(SMEM + 0xC8, 0xF9000);
    for (int i = 0; i < ARRAY_SIZE(items); i++) {
        store(SMEM + SMEM_ITEM(items[i].id), 1);
        store(SMEM + SMEM_ITEM(items[i].id) + 4, items[i].at - SMEM);
        store(SMEM + SMEM_ITEM(items[i].id) + 8, items[i].len);
    }
}

static void moto_reset(void *opaque)
{
    Moto *m = opaque;
    CPUARMState *env = &m->cpu->env;
    uint32_t *screen = memory_region_get_ram_ptr(&m->screen_registers);

    cpu_reset(CPU(m->cpu));
    memset(m->gcc, 0, sizeof(m->gcc));
    memset(&m->qup, 0, offsetof(typeof(m->qup), timer));
    memset(m->pin_irq_config, 0, sizeof(m->pin_irq_config));
    memset(&m->wdt, 0, sizeof(m->wdt));
    memset(m->pin_outside, -1, sizeof(m->pin_outside));
    m->pin_outside[21] = 1;
    /* Floating pins and pull-downs, as after power on. */
    for (int i = 0; i < PINS; i++) {
        m->pin_config[i] = 1;
        m->pin_out[i] = 0;
    }

    memset(m->power, 0, 0x100000);
    m->power[0x104] = 0x51;                 /* PM8916, revision 2.0 */
    m->power[0x105] = 0x0B;
    m->power[0x103] = 0x02;
    m->power[PON + 0x04] = 0x01;            /* power-on block */
    m->power[PON + 0x05] = 0x05;
    m->power[PON + 0x08] = 0x80;            /* started with the button */
    m->power[PON + 0x5A] = 0x01;            /* dropping the line restarts */
    m->power[PON + 0x5B] = 0x80;
    for (int i = 0; i < 18; i++) {
        m->power[0x14004 + i * 0x100] = 0x03;
    }
    /* What the first bootloader left on: memory, storage, screen. */
    static const int on[] = { 2, 5, 6, 7, 8, 12, 17 };
    for (int i = 0; i < ARRAY_SIZE(on); i++) {
        m->power[0x14046 + (on[i] - 1) * 0x100] = 0x80;
    }
    m->touch.on = false;

    /* The screen shows the bootloader's logo: 24 bits a pixel. */
    memset(screen, 0, 0x100000);
    screen[0x1000 / 4] = 0x10060000;
    screen[PIPE / 4 + 0] = HEIGHT << 16 | WIDTH;
    screen[PIPE / 4 + 1] = HEIGHT << 16 | WIDTH;
    screen[PIPE / 4 + 3] = HEIGHT << 16 | WIDTH;
    screen[(PIPE + 0x14) / 4] = SCREEN;
    screen[(PIPE + 0x24) / 4] = WIDTH * 3;
    screen[(PIPE + 0x30) / 4] = 0x243F | 2 << 9;
    screen[(PIPE + 0x34) / 4] = 0x00020001;

    smem_fill();
    set_ours(STATE, 1);
    set_ours(BLOCK, 1);

    /* Secure world set the processor up; we are in 32-bit EL1. */
    env->cp15.scr_el3 |= SCR_NS | SCR_RW | SCR_HCE;
    env->cp15.nsacr |= 3 << 10;
    env->cp15.cptr_el[3] = 0;
    env->cp15.cptr_el[2] = 0x33FF;
    env->cp15.hcr_el2 &= ~HCR_RW;
    env->cp15.cntvoff_el2 = 0x0123456789ABCDEF; /* never set by firmware */
    env->aarch64 = false;
    env->uncached_cpsr = ARM_CPU_MODE_SVC;
    env->daif = PSTATE_A | PSTATE_I | PSTATE_F;
    memset(env->regs, 0, sizeof(env->regs));
    env->regs[2] = TAGS;
    env->regs[15] = KERNEL;
    env->thumb = 0;
    arm_rebuild_hflags(env);
}

static void map(Moto *m, const char *name, const MemoryRegionOps *ops,
                hwaddr at, uint64_t size)
{
    MemoryRegion *region = g_new0(MemoryRegion, 1);

    memory_region_init_io(region, OBJECT(m), ops, m, name, size);
    memory_region_add_subregion(get_system_memory(), at, region);
}

static void guard(Moto *m, const char *name, hwaddr at, uint64_t size)
{
    MemoryRegion *region = g_new0(MemoryRegion, 1);

    memory_region_init_io(region, OBJECT(m), &guard_ops, (void *)name, name,
                          size);
    memory_region_add_subregion_overlap(get_system_memory(), at, region, 10);
}

/* Internal storage, or the slot for a card. */
static void add_storage(Moto *m, hwaddr at, int spi, int power_spi,
                        DriveInfo *drive)
{
    DeviceState *sdhci = qdev_new(TYPE_SYSBUS_SDHCI);
    Slot *slot = g_new0(Slot, 1);
    MemoryRegion *around = g_new0(MemoryRegion, 1);
    MemoryRegion *vendor = g_new0(MemoryRegion, 1);

    slot->m = m;
    slot->irq = power_spi;
    memory_region_init_io(around, OBJECT(m), &sdc_ops, slot, "sdc", 0x100);
    memory_region_add_subregion(get_system_memory(), at, around);
    memory_region_init_io(vendor, OBJECT(m), &vendor_ops, slot, "vendor",
                          0x600);
    memory_region_add_subregion(get_system_memory(), at + 0xA00, vendor);

    qdev_prop_set_uint8(sdhci, "sd-spec-version", 3);
    qdev_prop_set_uint64(sdhci, "capareg",
                         0x052134B4 | 1 << 19 | 1 << 22 | 1 << 25);
    sysbus_realize_and_unref(SYS_BUS_DEVICE(sdhci), &error_fatal);
    sysbus_mmio_map(SYS_BUS_DEVICE(sdhci), 0, at + 0x900);
    sysbus_connect_irq(SYS_BUS_DEVICE(sdhci), 0,
                       qdev_get_gpio_in(m->gic, spi));
    if (drive) {
        DeviceState *card = qdev_new(TYPE_SD_CARD);
        qdev_prop_set_drive_err(card, "drive", blk_by_legacy_dinfo(drive),
                                &error_fatal);
        qdev_realize_and_unref(card, qdev_get_child_bus(sdhci, "sd-bus"),
                               &error_fatal);
    }
}

static void moto_init(MachineState *machine)
{
    Moto *m = MOTO(machine);
    MemoryRegion *system = get_system_memory();
    Object *cpu = object_new(ARM_CPU_TYPE_NAME("cortex-a53"));
    DeviceState *gic;
    DriveInfo *drive = drive_get(IF_SD, 0, 0);
    static const int timers[] = {
        [GTIMER_PHYS] = 19, [GTIMER_VIRT] = 20, [GTIMER_HYP] = 17,
        [GTIMER_SEC] = 18,
    };

    if (machine->ram_size != 1 * GiB) {
        error_report("this phone has 1 GiB of RAM");
        exit(1);
    }
    the_phone = m;
    m->cpu = ARM_CPU(cpu);
    object_property_set_int(cpu, "psci-conduit", QEMU_PSCI_CONDUIT_SMC,
                            &error_fatal);
    object_property_set_int(cpu, "cntfrq", 19200000, &error_fatal);
    qdev_realize(DEVICE(cpu), NULL, &error_fatal);
    arm_secure_monitor = secure_call;

    memory_region_add_subregion(system, RAM, machine->ram);
    guard(m, "tz-apps", 0x86000000, 0x300000);
    guard(m, "hypervisor", 0x86400000, 0x100000);
    guard(m, "trustzone", 0x86500000, 0x180000);

    m->unknown = g_hash_table_new(NULL, NULL);
    memory_region_init_io(&m->other, OBJECT(m), &other_ops, m, "other",
                          0x80000000);
    memory_region_add_subregion_overlap(system, 0, &m->other, -1000);

    gic = m->gic = qdev_new(gic_class_name());
    qdev_prop_set_uint32(gic, "num-cpu", 4); /* one of which runs here */
    qdev_prop_set_uint32(gic, "num-irq", SPIS + 32);
    qdev_prop_set_uint32(gic, "revision", 2);
    qdev_prop_set_bit(gic, "has-security-extensions", true);
    sysbus_realize_and_unref(SYS_BUS_DEVICE(gic), &error_fatal);
    sysbus_mmio_map(SYS_BUS_DEVICE(gic), 0, 0x0B000000);
    sysbus_mmio_map(SYS_BUS_DEVICE(gic), 1, 0x0B002000);
    sysbus_connect_irq(SYS_BUS_DEVICE(gic), 0,
                       qdev_get_gpio_in(DEVICE(cpu), ARM_CPU_IRQ));
    sysbus_connect_irq(SYS_BUS_DEVICE(gic), 1,
                       qdev_get_gpio_in(DEVICE(cpu), ARM_CPU_FIQ));
    for (int i = 0; i < ARRAY_SIZE(timers); i++) {
        qdev_connect_gpio_out(DEVICE(cpu), i,
                              qdev_get_gpio_in(gic, SPIS + timers[i]));
    }
    ARM_LINUX_BOOT_IF_GET_CLASS(gic)->arm_linux_init(ARM_LINUX_BOOT_IF(gic),
                                                     false);

    m->power = g_malloc0(0x100000);
    m->to_phone = g_queue_new();
    m->timer = timer_new_ns(QEMU_CLOCK_VIRTUAL, timer_fired, m);
    m->qup.timer = timer_new_ns(QEMU_CLOCK_VIRTUAL, qup_done, m);
    m->bite = timer_new_ns(QEMU_CLOCK_VIRTUAL, wdt_bite, m);
    m->usb_timer = timer_new_ns(QEMU_CLOCK_VIRTUAL, usb_host, m);

    map(m, "sleep-clock", &sleep_ops, 0x004A3000, 0x1000);
    map(m, "power-hold", &hold_ops, 0x004AB000, 0x1000);
    map(m, "pins", &pins_ops, 0x01000000, 0x300000);
    map(m, "clocks", &gcc_ops, 0x01800000, 0x80000);
    map(m, "power-bus", &arbiter_ops, 0x0200F000, 0x1000);
    map(m, "power-bus-write", &chnls_ops, 0x02400000, 0x800000);
    map(m, "power-bus-read", &obsrvr_ops, 0x02C00000, 0x800000);
    map(m, "serial-1", &uart_ops, 0x078AF000, 0x1000);
    map(m, "serial-2", &uart_ops, 0x078B0000, 0x1000);
    map(m, "i2c-2", &qup_ops, 0x078B6000, 0x1000);
    map(m, "usb", &usb_ops, 0x078D9000, 0x1000);
    map(m, "processor", &apcs_ops, 0x0B011000, 0x1000);
    map(m, "watchdog", &wdt_ops, 0x0B017000, 0x1000);
    map(m, "timer", &qtimer_ops, 0x0B021000, 0x1000);

    memory_region_init_ram(&m->imem, NULL, "imem", 0x1000, &error_fatal);
    memory_region_add_subregion(system, 0x08600000, &m->imem);
    memory_region_init_ram(&m->screen_registers, NULL, "screen",
                           0x100000, &error_fatal);
    memory_region_add_subregion(system, 0x01A00000, &m->screen_registers);

    add_storage(m, 0x07824000, 123, 138, drive);
    add_storage(m, 0x07864000, 125, 221, NULL);

    qemu_chr_fe_init(&m->serial, serial_hd(0), &error_abort);
    if (serial_hd(1)) {
        qemu_chr_fe_init(&m->usb_chr, serial_hd(1), &error_abort);
        qemu_chr_fe_set_handlers(&m->usb_chr, usb_can_receive, usb_receive,
                                 NULL, NULL, m, NULL, true);
    }
    m->console = graphic_console_init(NULL, 0, &screen_ops, m);
    qemu_console_resize(m->console, WIDTH, HEIGHT);

    qemu_register_reset(moto_reset, m);
}

/* ---- For tests: qom-set /machine keys or touch ---- */

static void set_keys(Object *object, const char *value, Error **errp)
{
    MOTO(object)->keys = strtoul(value, NULL, 0);
    pins_update(MOTO(object));
}
static void set_touch(Object *object, const char *value, Error **errp)
{
    int x = -1, y = -1;

    sscanf(value, "%d,%d", &x, &y);
    touch_set(MOTO(object), x, y);
}
static void set_watchdog(Object *object, bool value, Error **errp)
{
    MOTO(object)->arm_watchdog = value;
}

static void moto_class_init(ObjectClass *class, void *data)
{
    MachineClass *machine = MACHINE_CLASS(class);

    machine->desc = "Motorola Moto G (2015), Snapdragon 410";
    machine->init = moto_init;
    machine->max_cpus = 1;
    machine->default_ram_size = 1 * GiB;
    machine->default_ram_id = "phone.ram";
    machine->block_default_type = IF_SD;
    machine->no_parallel = 1;
    object_class_property_add_str(class, "keys", NULL, set_keys);
    object_class_property_add_str(class, "touch", NULL, set_touch);
    object_class_property_add_bool(class, "watchdog", NULL, set_watchdog);
}

static const TypeInfo moto_type = {
    .name = TYPE_MOTO,
    .parent = TYPE_MACHINE,
    .instance_size = sizeof(Moto),
    .class_init = moto_class_init,
};

static void moto_register(void)
{
    type_register_static(&moto_type);
}
type_init(moto_register)
