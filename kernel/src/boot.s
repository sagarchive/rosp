// Entry with the MMU off. Builds a boot map (identity plus high half, 1 GiB
// blocks), enables the MMU and jumps to Rust in the high half.
.section .text.boot, "ax"
.global _start
_start:
    msr     daifset, #0xf
    // Run on the first core only.
    mrs     x1, mpidr_el1
    and     x1, x1, #0xff
    cbnz    x1, halt
    // Drop from EL2 if the firmware left us there.
    mrs     x1, CurrentEL
    cmp     x1, #(2 << 2)
    b.ne    1f
    mov     x1, #(1 << 31)          // EL1 is AArch64
    msr     hcr_el2, x1
    mov     x1, #3                  // EL1 may use the timers
    msr     cnthctl_el2, x1
    msr     cntvoff_el2, xzr
    mov     x1, #0x3c5              // EL1h, interrupts masked
    msr     spsr_el2, x1
    adr     x1, 1f
    msr     elr_el2, x1
    eret
1:
    adrp    x1, __bss_start
    add     x1, x1, :lo12:__bss_start
    adrp    x2, __bss_end
    add     x2, x2, :lo12:__bss_end
2:  cmp     x1, x2
    b.hs    3f
    stp     xzr, xzr, [x1], #16
    b       2b
3:
    adrp    x1, boot_l0
    adrp    x2, boot_l1
    orr     x3, x2, #3
    str     x3, [x1]
    ldr     x3, =0x0060000000000401 // 0..1 GiB: device, never executable
    str     x3, [x2]
    ldr     x3, =0x0040000040000705 // RAM: normal, inner shareable, not user
    mov     x4, #1
    mov     x5, #0x40000000
4:  str     x3, [x2, x4, lsl #3]
    add     x3, x3, x5
    add     x4, x4, #1
    cmp     x4, #5
    b.ne    4b

    mov     x3, #0xff00             // attribute 0 device, 1 write-back
    msr     mair_el1, x3
    ldr     x3, =0x00000010b5103510 // 48-bit both halves, 4 KiB, 16-bit ASID
    mrs     x4, id_aa64mmfr0_el1
    and     x4, x4, #7
    mov     x5, #5                  // at most 48-bit physical addresses
    cmp     x4, x5
    csel    x4, x4, x5, lo
    bfi     x3, x4, #32, #3
    msr     tcr_el1, x3
    msr     ttbr0_el1, x1
    msr     ttbr1_el1, x1
    dsb     sy
    tlbi    vmalle1
    dsb     sy
    isb
    mrs     x3, sctlr_el1
    mov     x4, #0x1005             // MMU, data and instruction caches
    orr     x3, x3, x4
    msr     sctlr_el1, x3
    isb
    ldr     x3, =high
    br      x3
high:
    ldr     x3, =__stack_top
    mov     sp, x3
    ldr     x3, =vectors
    msr     vbar_el1, x3
    isb
    bl      kernel_main
    // Enter the first process.
    ldr     x3, =__stack_top
    mov     sp, x3
    sub     sp, sp, #288
    mov     x0, sp
    bl      kernel_start
    b       restore
halt:
    wfe
    b       halt

.macro vector kind
    .balign 0x80
    sub     sp, sp, #288
    stp     x0, x1, [sp]
    mov     x1, #\kind
    b       save
.endm

.text
.balign 0x800
.global vectors
vectors:
    .irp kind, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
    vector \kind
    .endr

save:
    stp     x2, x3, [sp, #16]
    stp     x4, x5, [sp, #32]
    stp     x6, x7, [sp, #48]
    stp     x8, x9, [sp, #64]
    stp     x10, x11, [sp, #80]
    stp     x12, x13, [sp, #96]
    stp     x14, x15, [sp, #112]
    stp     x16, x17, [sp, #128]
    stp     x18, x19, [sp, #144]
    stp     x20, x21, [sp, #160]
    stp     x22, x23, [sp, #176]
    stp     x24, x25, [sp, #192]
    stp     x26, x27, [sp, #208]
    stp     x28, x29, [sp, #224]
    mrs     x2, sp_el0
    stp     x30, x2, [sp, #240]
    mrs     x2, elr_el1
    mrs     x3, spsr_el1
    stp     x2, x3, [sp, #256]
    mrs     x2, tpidr_el0
    str     x2, [sp, #272]
    mov     x0, sp
    bl      trap
restore:
    ldr     x2, [sp, #272]
    msr     tpidr_el0, x2
    ldp     x2, x3, [sp, #256]
    msr     elr_el1, x2
    msr     spsr_el1, x3
    ldp     x30, x2, [sp, #240]
    msr     sp_el0, x2
    ldp     x0, x1, [sp]
    ldp     x2, x3, [sp, #16]
    ldp     x4, x5, [sp, #32]
    ldp     x6, x7, [sp, #48]
    ldp     x8, x9, [sp, #64]
    ldp     x10, x11, [sp, #80]
    ldp     x12, x13, [sp, #96]
    ldp     x14, x15, [sp, #112]
    ldp     x16, x17, [sp, #128]
    ldp     x18, x19, [sp, #144]
    ldp     x20, x21, [sp, #160]
    ldp     x22, x23, [sp, #176]
    ldp     x24, x25, [sp, #192]
    ldp     x26, x27, [sp, #208]
    ldp     x28, x29, [sp, #224]
    add     sp, sp, #288
    eret

.bss
.balign 4096
boot_l0: .skip 4096
boot_l1: .skip 4096
